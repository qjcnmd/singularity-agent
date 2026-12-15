use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use app_core::{estimate_json_tokens, estimate_tokens_of};
use model::{ContentBlock, Message, ModelToolCall};

use super::clearing::cleared_entry_message;
pub(crate) use super::clearing::{
    clear_idle_tool_results, cleared_tool_result_ids, estimate_tokens_after_clearing, is_session_idle_cold,
    select_overflow_tail_clearable_entry_ids, select_pressure_clearable_entry_ids,
};
use super::format::SessionEntry;
use super::manager::SessionData;

const SUMMARY_OPEN_TAG: &str = "<compacted-summary>";
const SUMMARY_CLOSE_TAG: &str = "</compacted-summary>";

const CHECKPOINT_PREAMBLE: &str = "This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat it as historical background, not as new requests—build on it without restating it or redoing completed work. If files or state on disk differ from this summary, re-read them and trust the current disk state. Continue the task directly from the messages that follow, without acknowledging this checkpoint.";

pub(crate) fn frame_compacted_summary(summary: &str) -> Message {
    let summary = summary.replace(SUMMARY_CLOSE_TAG, "<\\/compacted-summary>");
    Message::user(format!("{CHECKPOINT_PREAMBLE}\n\n{SUMMARY_OPEN_TAG}\n{summary}\n{SUMMARY_CLOSE_TAG}"))
}

const UNKNOWN_TOOL_OUTCOME: &str = "[previous execution was interrupted; outcome unknown. Inspect the current state before deciding whether to repeat an action with side effects.]";
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;
const CONTENT_BLOCK_OVERHEAD_TOKENS: u64 = 4;
const TOOL_RESULT_OVERHEAD_TOKENS: u64 = 4;

pub(crate) fn project_messages(entries: &[&SessionEntry], cleared: &HashSet<&str>) -> Vec<Message> {
    let mut messages = Vec::new();
    let mut remaining = entries.iter().copied().peekable();
    while let Some(entry) = remaining.next() {
        messages.push(model_message(entry, None, cleared));
        let SessionEntry::Message { message, .. } = entry else {
            continue;
        };
        let mut calls = message.tool_calls().peekable();
        if calls.peek().is_none() {
            continue;
        }
        let mut results = HashMap::new();
        while let Some(SessionEntry::Message {
            message: Message::ToolResult { tool_call_id, .. },
            ..
        }) = remaining.peek()
        {
            let entry = remaining.next().expect("peeked result exists");
            results.insert(tool_call_id.as_str(), entry);
        }
        for call in calls {
            messages.push(if let Some(entry) = results.remove(call.tool_call_id.as_str()) {
                model_message(entry, Some(call), cleared)
            } else {
                Message::ToolResult {
                    content: vec![ContentBlock::text(UNKNOWN_TOOL_OUTCOME)],
                    tool_call_id: call.tool_call_id.clone(),
                    is_error: true,
                }
            });
        }
    }
    messages
}

pub(super) fn context_token_estimate_for(
    entries: &[&SessionEntry],
    session: &SessionData,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
) -> u64 {
    let mut tokens = 0u64;
    let mut calls = 0usize;
    let mut results = 0usize;
    let mut call_map: HashMap<&str, &ModelToolCall> = HashMap::new();
    let image_directory = session.image_directory();
    for entry in entries {
        let call = match entry {
            SessionEntry::Message {
                message: Message::ToolResult { tool_call_id, .. },
                ..
            } => call_map.get(tool_call_id.as_str()).copied(),
            _ => None,
        };
        tokens =
            tokens.saturating_add(entry_token_estimate_for(entry, call, &image_directory, target, cleared));
        if let SessionEntry::Message { message, .. } = entry {
            for tc in message.tool_calls() {
                call_map.insert(tc.tool_call_id.as_str(), tc);
                calls = calls.saturating_add(1);
            }
            if matches!(message, Message::ToolResult { .. }) {
                results = results.saturating_add(1);
            }
        }
    }
    let unknown_result_tokens = MESSAGE_OVERHEAD_TOKENS
        .saturating_add(text_block_token_estimate(UNKNOWN_TOOL_OUTCOME))
        .saturating_add(TOOL_RESULT_OVERHEAD_TOKENS);
    let missing_results = u64::try_from(calls.saturating_sub(results)).unwrap_or(u64::MAX);
    tokens.saturating_add(missing_results.saturating_mul(unknown_result_tokens))
}

pub(super) enum ContextEntry<'a> {
    Message(&'a Message),
    Summary(&'a str),
}

pub(super) fn context_entry(entry: &SessionEntry) -> Option<ContextEntry<'_>> {
    match entry {
        SessionEntry::Message { observation: Some(observation), .. }
            if observation.status != protocol::ProviderAttemptStatus::Ok =>
        {
            None
        }
        SessionEntry::Message { message, .. } => Some(ContextEntry::Message(message)),
        SessionEntry::Compaction { compaction, .. } => Some(ContextEntry::Summary(&compaction.summary)),
        SessionEntry::Metadata { .. } | SessionEntry::Record { .. } => None,
    }
}

pub(super) fn message_with_captions_tokens(
    message: &Message,
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
) -> u64 {
    let captions = image_captions(message, image_directory);
    let mut tokens = message_token_estimate_for(message, target);
    if !captions.is_empty() {
        tokens = tokens.saturating_add(text_block_token_estimate(&captions));
    }
    tokens
}

fn entry_token_estimate_for(
    entry: &SessionEntry,
    call: Option<&ModelToolCall>,
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
) -> u64 {
    match context_entry(entry) {
        Some(ContextEntry::Message(message)) if cleared.contains(entry.id()) => {
            if let Some(cleared_msg) = cleared_entry_message(message, call) {
                message_token_estimate_for(&cleared_msg, target)
            } else {
                message_with_captions_tokens(message, image_directory, target)
            }
        }
        Some(ContextEntry::Message(message)) => {
            message_with_captions_tokens(message, image_directory, target)
        }
        Some(ContextEntry::Summary(summary)) => message_token_estimate(&frame_compacted_summary(summary)),
        None => 0,
    }
}

pub(crate) fn message_token_estimate(message: &Message) -> u64 {
    message_token_estimate_for(message, None)
}

pub(crate) fn message_token_estimate_for(message: &Message, target: Option<(&str, &str)>) -> u64 {
    let keep_thinking = match (target, message) {
        (Some((p, m)), Message::Assistant { provider_metadata, .. }) => provider_metadata
            .as_ref()
            .is_some_and(|meta| meta.provider_name == p && meta.model_name == m),
        _ => true,
    };
    let mut block_tokens = 0u64;
    let mut kept_blocks = 0usize;
    for block in message.content() {
        if !keep_thinking && matches!(block, ContentBlock::Thinking { .. }) {
            continue;
        }
        kept_blocks += 1;
        block_tokens = block_tokens.saturating_add(match block {
            ContentBlock::Text { text, .. } | ContentBlock::Thinking { thinking: text, .. } => {
                text_block_token_estimate(text)
            }
            ContentBlock::Image(image) => u64::from(image.width)
                .div_ceil(32)
                .saturating_mul(u64::from(image.height).div_ceil(32))
                .saturating_add(128),
            ContentBlock::ToolCall(call) => estimate_tokens_of(&call.tool_name)
                .saturating_add(estimate_json_tokens(&call.arguments))
                .saturating_add(CONTENT_BLOCK_OVERHEAD_TOKENS),
        });
    }
    if matches!(message, Message::Assistant { .. }) && kept_blocks == 0 {
        return 0;
    }
    let mut tokens = MESSAGE_OVERHEAD_TOKENS.saturating_add(block_tokens);
    if matches!(message, Message::ToolResult { .. }) {
        tokens = tokens.saturating_add(TOOL_RESULT_OVERHEAD_TOKENS);
    }
    tokens
}

fn text_block_token_estimate(text: &str) -> u64 {
    estimate_tokens_of(text).saturating_add(CONTENT_BLOCK_OVERHEAD_TOKENS)
}

fn latest_reply_usage<'a>(
    session: &'a SessionData,
    entries: &[&SessionEntry],
    cleared: &HashSet<&str>,
) -> Option<(&'a str, &'a str, u64)> {
    let latest = session
        .entries()
        .iter()
        .rev()
        .take_while(|entry| !entry.resets_context_usage())
        .find(|entry| matches!(context_entry(entry), Some(ContextEntry::Message(Message::Assistant { .. }))));
    let Some(SessionEntry::Message { id, observation: Some(obs), .. }) = latest else {
        return None;
    };
    let usage = obs.usage.as_ref()?;
    if usage.input_tokens == 0 {
        return None;
    }
    let reply_pos = entries.iter().position(|e| e.id() == id).expect("latest assistant in active context");
    let id_pair = (obs.provider.as_str(), obs.model.as_str());
    let tail = context_token_estimate_for(&entries[reply_pos + 1..], session, Some(id_pair), cleared);
    Some((id_pair.0, id_pair.1, usage.total_tokens.saturating_add(tail)))
}

pub(crate) fn input_tokens(
    session: &SessionData,
    entries: &[&SessionEntry],
    identity: (&str, &str),
    definition_tokens: u64,
    cleared: &HashSet<&str>,
) -> u64 {
    if let Some((provider, model, total)) = latest_reply_usage(session, entries, cleared)
        && (provider, model) == identity
    {
        return total;
    }
    context_token_estimate_for(entries, session, Some(identity), cleared).saturating_add(definition_tokens)
}

pub(crate) struct PreparedContext {
    pub(crate) session_id: String,
    pub(crate) messages: Vec<Message>,
    pub(crate) input_tokens: u64,
    pub(crate) image_directory: std::path::PathBuf,
}

impl PreparedContext {
    pub(crate) fn new(
        session: &SessionData,
        entries: &[&SessionEntry],
        input_tokens: u64,
        cleared: &HashSet<&str>,
    ) -> Self {
        Self {
            session_id: session.session_id().to_owned(),
            messages: project_messages(entries, cleared),
            input_tokens,
            image_directory: session.image_directory(),
        }
    }
}

fn model_message(entry: &SessionEntry, call: Option<&ModelToolCall>, cleared: &HashSet<&str>) -> Message {
    match context_entry(entry).expect("context contains messages and compaction summaries") {
        ContextEntry::Message(message) if cleared.contains(entry.id()) => {
            cleared_entry_message(message, call).unwrap_or_else(|| message.clone())
        }
        ContextEntry::Message(message) => message.clone(),
        ContextEntry::Summary(summary) => frame_compacted_summary(summary),
    }
}

pub(crate) fn image_captions(message: &Message, directory: &std::path::Path) -> String {
    let mut captions = String::new();
    for (index, image) in message.images().enumerate() {
        let _ = write!(
            captions,
            "\n[Image #{}: {}; {} × {}; saved copy: {}]",
            index + 1,
            image.name,
            image.width,
            image.height,
            directory.join(&image.id).display()
        );
    }
    captions
}

pub(super) fn message_content_mut(message: &mut Message) -> &mut Vec<ContentBlock> {
    match message {
        Message::Developer { content }
        | Message::Notification { content }
        | Message::User { content }
        | Message::Assistant { content, .. }
        | Message::ToolResult { content, .. } => content,
    }
}

pub(crate) fn load_images(
    messages: &mut [Message],
    directory: &std::path::Path,
    cache: &Mutex<HashMap<String, Arc<str>>>,
) -> std::io::Result<HashMap<String, String>> {
    let mut seen = HashSet::new();
    let mut cached = HashMap::<String, Arc<str>>::new();
    let mut missing = Vec::new();
    {
        let guard = cache.lock().expect("image cache lock poisoned");
        for message in messages.iter() {
            for image in message.images() {
                if !seen.insert(image.id.clone()) {
                    continue;
                }
                if let Some(data_url) = guard.get(&image.id) {
                    cached.insert(image.id.clone(), Arc::clone(data_url));
                } else {
                    missing.push(image.clone());
                }
            }
        }
    }
    if seen.is_empty() {
        return Ok(HashMap::new());
    }
    if !missing.is_empty() {
        let mut loaded = Vec::with_capacity(missing.len());
        for image in &missing {
            let data_url: Arc<str> = Arc::from(crate::image::load_image(directory, image)?);
            loaded.push((image.id.clone(), data_url));
        }
        let mut guard = cache.lock().expect("image cache lock poisoned");
        for (id, data_url) in loaded {
            cached.insert(id.clone(), Arc::clone(&data_url));
            guard.insert(id, data_url);
        }
    }
    for message in messages.iter_mut() {
        let captions = image_captions(message, directory);
        if !captions.is_empty() {
            message_content_mut(message).push(ContentBlock::text(captions));
        }
    }
    Ok(cached.into_iter().map(|(id, data_url)| (id, data_url.to_string())).collect())
}

pub(crate) fn resolve_context_entries(session: &SessionData) -> Vec<&SessionEntry> {
    let entries = session.entries();
    let latest_compact = entries.iter().rposition(|entry| matches!(entry, SessionEntry::Compaction { .. }));
    match latest_compact {
        None => entries.iter().filter(|entry| context_entry(entry).is_some()).collect(),
        Some(compact_idx) => {
            let mut active = vec![&entries[compact_idx]];
            if let SessionEntry::Compaction { compaction, .. } = &entries[compact_idx]
                && let Some(first_kept_id) = &compaction.first_kept_entry_id
                && let Some(kept_idx) = entries[..compact_idx].iter().rposition(|e| e.id() == first_kept_id)
            {
                active.extend(entries[kept_idx..compact_idx].iter().filter(|entry| {
                    matches!(entry, SessionEntry::Message { .. }) && context_entry(entry).is_some()
                }));
            }
            active.extend(entries[compact_idx + 1..].iter().filter(|entry| {
                matches!(entry, SessionEntry::Message { .. }) && context_entry(entry).is_some()
            }));
            active
        }
    }
}
