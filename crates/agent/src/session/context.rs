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

pub(crate) enum CallLookup<'a> {
    Inline(&'a [ContentBlock]),
    Map(HashMap<&'a str, &'a ModelToolCall>),
}

impl<'a> CallLookup<'a> {
    pub(crate) fn from_message(message: &'a Message) -> Option<Self> {
        match message.tool_calls().take(INLINE_CALL_LIMIT + 1).count() {
            0 => None,
            1..=INLINE_CALL_LIMIT => Some(Self::Inline(message.content())),
            _ => Some(Self::Map(message.tool_calls().map(|c| (c.tool_call_id.as_str(), c)).collect())),
        }
    }

    pub(crate) fn find(&self, tool_call_id: &str) -> Option<&'a ModelToolCall> {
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
        let entry = self.remaining.find(|entry| context_entry(entry).is_some())?;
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
    let mut cache = session.token_cache.lock().ok();
    context_token_estimate(entries, &session.image_directory(), target, cleared, cache.as_deref_mut())
}

pub(super) fn context_token_estimate_with_dir(
    entries: &[&SessionEntry],
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
) -> u64 {
    context_token_estimate(entries, image_directory, target, cleared, None)
}

fn context_token_estimate(
    entries: &[&SessionEntry],
    image_directory: &std::path::Path,
    target: Option<(&str, &str)>,
    cleared: &HashSet<&str>,
    mut cache: Option<&mut HashMap<String, TokenEstimate>>,
) -> u64 {
    let mut estimate = |entry: &SessionEntry, call: Option<&ModelToolCall>| {
        let Some(context) = context_entry(entry) else {
            return 0;
        };
        if cleared.contains(entry.id())
            && let ContextEntry::Message(message, display) = context
            && let Some(placeholder) = cleared_entry_message(message, display, call)
        {
            return message_token_estimate_for(&placeholder, target);
        }
        let cached = cache.as_ref().and_then(|cache| cache.get(entry.id())).copied();
        let tokens = cached.unwrap_or_else(|| {
            let tokens = match context {
                ContextEntry::Message(message, _) => TokenEstimate::with_captions(message, image_directory),
                ContextEntry::Summary(summary) => TokenEstimate::new(&frame_compacted_summary(summary)),
                ContextEntry::Stopped => TokenEstimate::new(&interrupted_request()),
            };
            if let Some(cache) = cache.as_mut() {
                cache.insert(entry.id().to_owned(), tokens);
            }
            tokens
        });
        match context {
            ContextEntry::Message(message, _) => tokens.for_target(message, target),
            ContextEntry::Summary(_) | ContextEntry::Stopped => tokens.with_thinking,
        }
    };
    let mut tokens = 0u64;
    let mut missing_results = 0u64;
    for item in iter_paired_entries(entries.iter().copied()) {
        match item {
            PairedEntry::Single(entry) => tokens = tokens.saturating_add(estimate(entry, None)),
            PairedEntry::ToolBatch { assistant, assistant_message, results } => {
                tokens = tokens.saturating_add(estimate(assistant, None));
                let mut matched_ids = (results.len() > INLINE_CALL_LIMIT).then(HashSet::new);
                let mut matched_count = 0usize;
                for (idx, res) in results.iter().enumerate() {
                    tokens = tokens.saturating_add(estimate(res.entry, res.call));
                    if res.call.is_some() {
                        let is_new = match &mut matched_ids {
                            Some(set) => set.insert(res.tool_call_id),
                            None => !results[..idx].iter().any(|prev| prev.tool_call_id == res.tool_call_id),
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
    TokenEstimate::with_captions(message, image_directory).for_target(message, target)
}

pub(crate) fn message_token_estimate(message: &Message) -> u64 {
    TokenEstimate::new(message).with_thinking
}

pub(super) fn message_token_estimate_for(message: &Message, target: Option<(&str, &str)>) -> u64 {
    TokenEstimate::new(message).for_target(message, target)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TokenEstimate {
    with_thinking: u64,
    without_thinking: u64,
}

impl TokenEstimate {
    fn new(message: &Message) -> Self {
        let mut visible = 0u64;
        let mut thinking = 0u64;
        for block in message.content() {
            let tokens = match block {
                ContentBlock::Thinking { thinking: text, .. } => {
                    thinking = thinking.saturating_add(text_block_token_estimate(text));
                    continue;
                }
                ContentBlock::Text { text, .. } => text_block_token_estimate(text),
                ContentBlock::Image(image) => u64::from(image.width)
                    .div_ceil(32)
                    .saturating_mul(u64::from(image.height).div_ceil(32))
                    .saturating_add(128),
                ContentBlock::ToolCall(call) => estimate_tokens_of(&call.tool_name)
                    .saturating_add(estimate_json_tokens(&call.arguments))
                    .saturating_add(CONTENT_BLOCK_OVERHEAD_TOKENS),
            };
            visible = visible.saturating_add(tokens);
        }
        let total = |blocks: u64| {
            if matches!(message, Message::Assistant { .. }) && blocks == 0 {
                return 0;
            }
            let tokens = MESSAGE_OVERHEAD_TOKENS.saturating_add(blocks);
            if matches!(message, Message::ToolResult { .. }) {
                tokens.saturating_add(TOOL_RESULT_OVERHEAD_TOKENS)
            } else {
                tokens
            }
        };
        Self {
            with_thinking: total(visible.saturating_add(thinking)),
            without_thinking: total(visible),
        }
    }

    fn with_captions(message: &Message, directory: &std::path::Path) -> Self {
        let mut tokens = Self::new(message);
        let captions = image_captions(message, directory);
        if !captions.is_empty() {
            let extra = text_block_token_estimate(&captions);
            tokens.with_thinking = tokens.with_thinking.saturating_add(extra);
            tokens.without_thinking = tokens.without_thinking.saturating_add(extra);
        }
        tokens
    }

    fn for_target(self, message: &Message, target: Option<(&str, &str)>) -> u64 {
        if let (Some((provider, model)), Message::Assistant { provider_metadata, .. }) = (target, message)
            && !provider_metadata
                .as_ref()
                .is_some_and(|meta| meta.provider_name == provider && meta.model_name == model)
        {
            return self.without_thinking;
        }
        self.with_thinking
    }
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
    pub(crate) image_directory: std::path::PathBuf,
}

impl PreparedContext {
    pub(crate) fn new(
        session: &SessionData,
        transcript: &ActiveTranscript<'_>,
        input_tokens: u64,
        cleared: &HashSet<&str>,
    ) -> Self {
        Self {
            session_id: session.session_id().to_owned(),
            messages: project_messages(transcript.entries(), cleared),
            input_tokens,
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
