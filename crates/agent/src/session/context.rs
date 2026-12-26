use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use app_core::{estimate_json_tokens, estimate_tokens_of};
use model::{ContentBlock, Message, ModelToolCall};

use super::clearing::cleared_entry_message;
pub(crate) use super::clearing::{
    clear_idle_tool_results, cleared_tool_result_ids, is_session_idle_cold,
    select_overflow_tail_clearable_entry_ids,
};
use super::format::{LedgerRecord, MessageDisplay, SessionEntry};
use super::manager::SessionData;

const SUMMARY_OPEN_TAG: &str = "<compacted-summary>";
const SUMMARY_CLOSE_TAG: &str = "</compacted-summary>";

fn interrupted_request() -> Message {
    Message::assistant("[Request interrupted by user.]".into(), String::new(), Vec::new(), None)
}

const CHECKPOINT_PREAMBLE: &str = "This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat it as historical background, not as new requests—build on it without restating it or redoing completed work. If files or state on disk differ from this summary, re-read them and trust the current disk state. Continue the task directly from the messages that follow, without acknowledging this checkpoint.";

pub(crate) fn frame_compacted_summary(summary: &str) -> Message {
    let summary = summary.replace(SUMMARY_CLOSE_TAG, "<\\/compacted-summary>");
    Message::user(format!("{CHECKPOINT_PREAMBLE}\n\n{SUMMARY_OPEN_TAG}\n{summary}\n{SUMMARY_CLOSE_TAG}"))
}

const UNKNOWN_TOOL_OUTCOME: &str = "[previous execution was interrupted; outcome unknown. Inspect the current state before deciding whether to repeat an action with side effects.]";
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;
const CONTENT_BLOCK_OVERHEAD_TOKENS: u64 = 4;
const TOOL_RESULT_OVERHEAD_TOKENS: u64 = 4;

#[derive(Debug, Clone)]
pub(crate) struct ActiveTranscript<'a> {
    entries: Vec<&'a SessionEntry>,
}

impl<'a> ActiveTranscript<'a> {
    pub(crate) fn from_session(session: &'a SessionData) -> Self {
        Self::from_entries(session.entries())
    }

    fn from_entries(entries: &'a [SessionEntry]) -> Self {
        let latest_compact =
            entries.iter().rposition(|entry| matches!(entry, SessionEntry::Compaction { .. }));
        let mut active = Vec::new();
        let mut start = 0;
        if let Some(index) = latest_compact
            && let SessionEntry::Compaction { compaction, .. } = &entries[index]
        {
            active.push(&entries[index]);
            start = entries[..index]
                .iter()
                .rposition(|e| e.id() == compaction.first_kept_entry_id)
                .unwrap_or(index + 1);
        }
        active.extend(transcript_entries(entries, start));
        Self { entries: active }
    }

    pub(crate) fn entries(&self) -> &[&'a SessionEntry] {
        &self.entries
    }
}

pub(crate) fn messages_before(data: &SessionData, entry_id: &str) -> Option<Vec<Message>> {
    let end = data.entries().iter().position(|entry| entry.id() == entry_id)?;
    let prefix = &data.entries()[..end];
    let transcript = ActiveTranscript::from_entries(prefix);
    Some(project_messages(transcript.entries(), &super::clearing::cleared_ids_in(prefix)))
}

pub(super) fn transcript_entries(
    entries: &[SessionEntry],
    start: usize,
) -> impl Iterator<Item = &SessionEntry> {
    entries
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(|(index, entry)| match context_entry(entry) {
            Some(ContextEntry::Message(..)) => Some(entry),
            // A stop can race the first user message, or follow a checkpoint inside the turn.
            Some(ContextEntry::Stopped) if has_user_input(&entries[..index]) => Some(entry),
            _ => None,
        })
}

fn has_user_input(prefix: &[SessionEntry]) -> bool {
    prefix
        .iter()
        .rev()
        .take_while(|entry| {
            !matches!(
                entry,
                SessionEntry::Record {
                    record: LedgerRecord::OperationStarted | LedgerRecord::OperationFinished { .. },
                    ..
                }
            )
        })
        .any(|entry| matches!(entry, SessionEntry::Message { message: Message::User { .. }, .. }))
}

#[derive(Clone, Copy)]
pub(super) struct ToolResultEntry<'a> {
    pub(super) entry: &'a SessionEntry,
    pub(super) message: &'a Message,
    pub(super) tool_call_id: &'a str,
    pub(super) is_error: bool,
    pub(super) call: Option<&'a ModelToolCall>,
}

pub(super) enum PairedEntry<'a> {
    Single(&'a SessionEntry),
    ToolBatch {
        assistant: &'a SessionEntry,
        assistant_message: &'a Message,
        results: Vec<ToolResultEntry<'a>>,
    },
}

pub(super) struct PairedEntryIter<'a, I: Iterator<Item = &'a SessionEntry>> {
    remaining: std::iter::Peekable<I>,
}

pub(super) fn iter_paired_entries<'a>(
    entries: impl IntoIterator<Item = &'a SessionEntry>,
) -> PairedEntryIter<'a, impl Iterator<Item = &'a SessionEntry>> {
    PairedEntryIter {
        remaining: entries.into_iter().peekable(),
    }
}

const INLINE_CALL_LIMIT: usize = 8;

enum CallLookup<'a> {
    Inline(&'a [ContentBlock]),
    Map(HashMap<&'a str, &'a ModelToolCall>),
}

impl<'a> CallLookup<'a> {
    fn from_message(message: &'a Message) -> Option<Self> {
        let mut count = 0usize;
        for _ in message.tool_calls() {
            count += 1;
            if count > INLINE_CALL_LIMIT {
                return Some(Self::Map(message.tool_calls().map(|c| (c.tool_call_id.as_str(), c)).collect()));
            }
        }
        (count > 0).then(|| Self::Inline(message.content()))
    }

    fn find(&self, tool_call_id: &str) -> Option<&'a ModelToolCall> {
        match self {
            Self::Inline(blocks) => blocks.iter().rev().find_map(|block| match block {
                ContentBlock::ToolCall(call) if call.tool_call_id == tool_call_id => Some(call),
                _ => None,
            }),
            Self::Map(map) => map.get(tool_call_id).copied(),
        }
    }
}

impl<'a, I: Iterator<Item = &'a SessionEntry>> Iterator for PairedEntryIter<'a, I> {
    type Item = PairedEntry<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = loop {
            let candidate = self.remaining.next()?;
            if context_entry(candidate).is_some() {
                break candidate;
            }
        };
        let Some(ContextEntry::Message(message @ Message::Assistant { .. }, _)) = context_entry(entry) else {
            return Some(PairedEntry::Single(entry));
        };
        let Some(calls) = CallLookup::from_message(message) else {
            return Some(PairedEntry::Single(entry));
        };
        let mut results = Vec::new();
        while let Some(&next_entry) = self.remaining.peek() {
            match context_entry(next_entry) {
                None => {
                    self.remaining.next();
                }
                Some(ContextEntry::Message(
                    result_msg @ Message::ToolResult { tool_call_id, is_error, .. },
                    _,
                )) => {
                    self.remaining.next();
                    results.push(ToolResultEntry {
                        entry: next_entry,
                        message: result_msg,
                        tool_call_id: tool_call_id.as_str(),
                        is_error: *is_error,
                        call: calls.find(tool_call_id.as_str()),
                    });
                }
                Some(_) => break,
            }
        }
        Some(PairedEntry::ToolBatch {
            assistant: entry,
            assistant_message: message,
            results,
        })
    }
}

pub(crate) fn project_messages(entries: &[&SessionEntry], cleared: &HashSet<&str>) -> Vec<Message> {
    let mut messages = Vec::with_capacity(entries.len());
    for item in iter_paired_entries(entries.iter().copied()) {
        match item {
            PairedEntry::Single(entry) => messages.push(model_message(entry, None, cleared)),
            PairedEntry::ToolBatch { assistant, assistant_message, results } => {
                messages.push(model_message(assistant, None, cleared));
                let mut by_call_id: HashMap<&str, &SessionEntry> =
                    results.into_iter().map(|r| (r.tool_call_id, r.entry)).collect();
                for call in assistant_message.tool_calls() {
                    messages.push(match by_call_id.remove(call.tool_call_id.as_str()) {
                        Some(entry) => model_message(entry, Some(call), cleared),
                        None => Message::ToolResult {
                            content: vec![ContentBlock::text(UNKNOWN_TOOL_OUTCOME)],
                            tool_call_id: call.tool_call_id.clone(),
                            is_error: true,
                        },
                    });
                }
            }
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
    let image_directory = session.image_directory();
    context_token_estimate_cached(entries, &image_directory, target, cleared, Some(&session.token_cache))
}

pub(super) fn context_token_estimate_with_dir(
    entries: &[&SessionEntry],
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
) -> u64 {
    context_token_estimate_cached(entries, image_directory, target, cleared, None)
}

fn keep_thinking_for_entry(entry: &SessionEntry, target: Option<(&str, &str)>) -> bool {
    match (target, context_entry(entry)) {
        (Some((p, m)), Some(ContextEntry::Message(Message::Assistant { provider_metadata, .. }, _))) => {
            provider_metadata
                .as_ref()
                .is_some_and(|meta| meta.provider_name == p && meta.model_name == m)
        }
        _ => true,
    }
}

fn compute_unclear_pair(entry: &SessionEntry, image_directory: &std::path::Path) -> (u64, u64) {
    match context_entry(entry) {
        Some(ContextEntry::Message(message, _)) => {
            let with_thinking = message_with_captions_tokens(message, image_directory, None);
            let without_thinking = if matches!(message, Message::Assistant { .. })
                && message.content().iter().any(|b| matches!(b, ContentBlock::Thinking { .. }))
            {
                let captions = image_captions(message, image_directory);
                let base = message_token_estimate_with_thinking(message, false);
                if captions.is_empty() {
                    base
                } else {
                    base.saturating_add(text_block_token_estimate(&captions))
                }
            } else {
                with_thinking
            };
            (with_thinking, without_thinking)
        }
        Some(ContextEntry::Summary(summary)) => {
            let t = message_token_estimate(&frame_compacted_summary(summary));
            (t, t)
        }
        Some(ContextEntry::Stopped) => {
            let t = message_token_estimate(&interrupted_request());
            (t, t)
        }
        None => (0, 0),
    }
}

fn cached_entry_tokens(
    entry: &SessionEntry,
    call: Option<&ModelToolCall>,
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
    cache_read: Option<&HashMap<String, (u64, u64)>>,
    misses: &mut Vec<(String, (u64, u64))>,
) -> u64 {
    if cleared.contains(entry.id()) {
        return entry_token_estimate_for(entry, call, image_directory, target, cleared);
    }
    let keep_thinking = keep_thinking_for_entry(entry, target);
    if let Some(map) = cache_read
        && let Some(&(with_th, without_th)) = map.get(entry.id())
    {
        return if keep_thinking { with_th } else { without_th };
    }
    let pair = compute_unclear_pair(entry, image_directory);
    if cache_read.is_some() {
        misses.push((entry.id().to_owned(), pair));
    }
    if keep_thinking { pair.0 } else { pair.1 }
}

fn context_token_estimate_cached(
    entries: &[&SessionEntry],
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
    token_cache: Option<&std::sync::RwLock<HashMap<String, (u64, u64)>>>,
) -> u64 {
    let mut tokens = 0u64;
    let mut missing_results = 0u64;
    let mut misses: Vec<(String, (u64, u64))> = Vec::new();
    {
        let read_guard = token_cache.and_then(|c| c.read().ok());
        let cache_read = read_guard.as_deref();
        for item in iter_paired_entries(entries.iter().copied()) {
            match item {
                PairedEntry::Single(entry) => {
                    tokens = tokens.saturating_add(cached_entry_tokens(
                        entry,
                        None,
                        image_directory,
                        target,
                        cleared,
                        cache_read,
                        &mut misses,
                    ));
                }
                PairedEntry::ToolBatch { assistant, assistant_message, results } => {
                    tokens = tokens.saturating_add(cached_entry_tokens(
                        assistant,
                        None,
                        image_directory,
                        target,
                        cleared,
                        cache_read,
                        &mut misses,
                    ));
                    let mut matched_ids = (results.len() > INLINE_CALL_LIMIT).then(HashSet::new);
                    let mut matched_count = 0usize;
                    for (idx, res) in results.iter().enumerate() {
                        tokens = tokens.saturating_add(cached_entry_tokens(
                            res.entry,
                            res.call,
                            image_directory,
                            target,
                            cleared,
                            cache_read,
                            &mut misses,
                        ));
                        if res.call.is_some() {
                            let is_new = match &mut matched_ids {
                                Some(set) => set.insert(res.tool_call_id),
                                None => {
                                    !results[..idx].iter().any(|prev| prev.tool_call_id == res.tool_call_id)
                                }
                            };
                            matched_count += usize::from(is_new);
                        }
                    }
                    let calls = assistant_message.tool_calls().count();
                    let missing = u64::try_from(calls.saturating_sub(matched_count)).unwrap_or(u64::MAX);
                    missing_results = missing_results.saturating_add(missing);
                }
            }
        }
    }
    if !misses.is_empty()
        && let Some(cache) = token_cache
        && let Ok(mut write_guard) = cache.write()
    {
        for (id, pair) in misses {
            write_guard.insert(id, pair);
        }
    }
    let unknown_result_tokens = MESSAGE_OVERHEAD_TOKENS
        .saturating_add(text_block_token_estimate(UNKNOWN_TOOL_OUTCOME))
        .saturating_add(TOOL_RESULT_OVERHEAD_TOKENS);
    tokens.saturating_add(missing_results.saturating_mul(unknown_result_tokens))
}

pub(super) enum ContextEntry<'a> {
    Stopped,
    Message(&'a Message, Option<&'a MessageDisplay>),
    Summary(&'a str),
}

pub(super) fn context_entry(entry: &SessionEntry) -> Option<ContextEntry<'_>> {
    match entry {
        SessionEntry::Message { observation: Some(observation), .. }
            if observation.status != super::ledger::ProviderAttemptStatus::Ok =>
        {
            None
        }
        SessionEntry::Message { message, display, .. } => {
            Some(ContextEntry::Message(message, display.as_ref()))
        }
        SessionEntry::Compaction { compaction, .. } => Some(ContextEntry::Summary(&compaction.summary)),
        SessionEntry::Record {
            record:
                LedgerRecord::OperationFinished {
                    outcome: protocol::TurnStatus::Stopped, ..
                },
            ..
        } => Some(ContextEntry::Stopped),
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

pub(super) fn entry_token_estimate_for(
    entry: &SessionEntry,
    call: Option<&ModelToolCall>,
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
) -> u64 {
    match context_entry(entry) {
        Some(ContextEntry::Message(message, display)) if cleared.contains(entry.id()) => {
            if let Some(cleared_msg) = cleared_entry_message(message, display, call) {
                message_token_estimate_for(&cleared_msg, target)
            } else {
                message_with_captions_tokens(message, image_directory, target)
            }
        }
        Some(ContextEntry::Message(message, _)) => {
            message_with_captions_tokens(message, image_directory, target)
        }
        Some(ContextEntry::Summary(summary)) => message_token_estimate(&frame_compacted_summary(summary)),
        Some(ContextEntry::Stopped) => message_token_estimate(&interrupted_request()),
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
    message_token_estimate_with_thinking(message, keep_thinking)
}

fn message_token_estimate_with_thinking(message: &Message, keep_thinking: bool) -> u64 {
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
    transcript: &ActiveTranscript<'_>,
    cleared: &HashSet<&str>,
) -> Option<(&'a str, &'a str, u64, u64, Option<u64>)> {
    let entries = transcript.entries();
    let latest =
        session
            .entries()
            .iter()
            .rev()
            .take_while(|entry| !entry.resets_context_usage())
            .find(|entry| {
                matches!(context_entry(entry), Some(ContextEntry::Message(Message::Assistant { .. }, _)))
            });
    let Some(SessionEntry::Message { id, observation: Some(obs), .. }) = latest else {
        return None;
    };
    let usage = obs.usage.as_ref()?;
    if usage.input_tokens == 0 {
        return None;
    }
    let reply_pos = entries.iter().rposition(|e| e.id() == id).expect("latest assistant in active context");
    let id_pair = (obs.provider.as_str(), obs.model.as_str());
    let tail = context_token_estimate_for(&entries[reply_pos + 1..], session, Some(id_pair), cleared);
    Some((id_pair.0, id_pair.1, usage.total_tokens, tail, obs.definition_tokens))
}

pub(crate) fn input_tokens(
    session: &SessionData,
    transcript: &ActiveTranscript<'_>,
    identity: (&str, &str),
    definition_tokens: u64,
    cleared: &HashSet<&str>,
) -> u64 {
    if let Some((provider, model, usage_total, tail, recorded_definition_tokens)) =
        latest_reply_usage(session, transcript, cleared)
        && (provider, model) == identity
    {
        let calibrated_usage = match recorded_definition_tokens {
            Some(recorded) if definition_tokens >= recorded => {
                usage_total.saturating_add(definition_tokens - recorded)
            }
            Some(recorded) => usage_total.saturating_sub(recorded - definition_tokens),
            None => usage_total,
        };
        return calibrated_usage.saturating_add(tail);
    }
    context_token_estimate_for(transcript.entries(), session, Some(identity), cleared)
        .saturating_add(definition_tokens)
}

pub(crate) struct PreparedContext {
    pub(crate) session_id: String,
    pub(crate) messages: Vec<Message>,
    pub(crate) input_tokens: u64,
    pub(crate) definition_tokens: u64,
    pub(crate) image_directory: std::path::PathBuf,
}

impl PreparedContext {
    pub(crate) fn new(
        session: &SessionData,
        transcript: &ActiveTranscript<'_>,
        input_tokens: u64,
        definition_tokens: u64,
        cleared: &HashSet<&str>,
    ) -> Self {
        Self {
            session_id: session.session_id().to_owned(),
            messages: project_messages(transcript.entries(), cleared),
            input_tokens,
            definition_tokens,
            image_directory: session.image_directory(),
        }
    }
}

fn model_message(entry: &SessionEntry, call: Option<&ModelToolCall>, cleared: &HashSet<&str>) -> Message {
    match context_entry(entry).expect("context contains messages and compaction summaries") {
        ContextEntry::Message(message, display) if cleared.contains(entry.id()) => {
            cleared_entry_message(message, display, call).unwrap_or_else(|| message.clone())
        }
        ContextEntry::Message(message, _) => message.clone(),
        ContextEntry::Summary(summary) => frame_compacted_summary(summary),
        ContextEntry::Stopped => interrupted_request(),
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
    messages: &[Message],
    directory: &std::path::Path,
    cache: &mut HashMap<String, Arc<str>>,
) -> std::io::Result<HashMap<String, Arc<str>>> {
    let mut active = HashMap::<String, Arc<str>>::new();
    for message in messages {
        for image in message.images() {
            if active.contains_key(&image.id) {
                continue;
            }
            let data_url = if let Some(cached) = cache.get(&image.id) {
                Arc::clone(cached)
            } else {
                let loaded: Arc<str> = Arc::from(crate::image::load_image(directory, image)?);
                cache.insert(image.id.clone(), Arc::clone(&loaded));
                loaded
            };
            active.insert(image.id.clone(), data_url);
        }
    }
    Ok(active)
}

pub(crate) fn attach_image_captions(messages: &mut [Message], directory: &std::path::Path) {
    for message in messages {
        let captions = image_captions(message, directory);
        if !captions.is_empty() {
            message_content_mut(message).push(ContentBlock::text(captions));
        }
    }
}
