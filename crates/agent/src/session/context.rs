use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use app_core::{estimate_json_tokens, estimate_tokens_of};
use model::{ContentBlock, Message, ModelToolCall};

use super::format::{LedgerRecord, Result as SessionResult, SessionEntry};
use super::manager::{SessionData, SessionManager};

const SUMMARY_OPEN_TAG: &str = "<compacted-summary>";
const SUMMARY_CLOSE_TAG: &str = "</compacted-summary>";

const CHECKPOINT_PREAMBLE: &str = "This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat it as historical background, not as new requests—build on it without restating it or redoing completed work. If files or state on disk differ from this summary, re-read them and trust the current disk state. Continue the task directly from the messages that follow, without acknowledging this checkpoint.";

pub(crate) fn frame_compacted_summary(summary: &str) -> Message {
    let summary = summary.replace(SUMMARY_CLOSE_TAG, "<\\/compacted-summary>");
    Message::user(format!("{CHECKPOINT_PREAMBLE}\n\n{SUMMARY_OPEN_TAG}\n{summary}\n{SUMMARY_CLOSE_TAG}"))
}

const UNKNOWN_TOOL_OUTCOME: &str = "[previous execution was interrupted; outcome unknown. Inspect the current state before deciding whether to repeat an action with side effects.]";
const IDLE_CLEAR_THRESHOLD_SECS: i64 = 600;
const KEEP_RECENT_CLEARABLE_RESULTS: usize = 5;
const CLEAR_MIN_TEXT_BYTES: usize = 2048;
const CLEARED_RESULT_PLACEHOLDER: &str =
    "[Old tool result cleared to free context; re-read or re-run if needed.]";
const CLEARED_BACKGROUND_PLACEHOLDER: &str =
    "[Old background task output cleared to free context; re-run or check task output if needed.]";
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;
const CONTENT_BLOCK_OVERHEAD_TOKENS: u64 = 4;
const TOOL_RESULT_OVERHEAD_TOKENS: u64 = 4;

pub(crate) fn cleared_tool_result_ids(session: &SessionData) -> HashSet<&str> {
    let mut cleared = HashSet::new();
    for entry in session.entries() {
        if let SessionEntry::Record {
            record: LedgerRecord::ToolResultsCleared { entry_ids },
            ..
        } = entry
        {
            cleared.extend(entry_ids.iter().map(String::as_str));
        }
    }
    cleared
}

fn is_background_task_notification(message: &Message) -> bool {
    matches!(message, Message::Notification { .. })
        && message.content_text().trim_start().starts_with("<background-task>")
}

fn is_background_task_state(state: &str) -> bool {
    matches!(state, "running" | "stopped" | "interrupted")
        || state.starts_with("exited (code ")
        || state.starts_with("failed: ")
}

fn is_task_status_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("Task ") else {
        return false;
    };
    let Some((id, state)) = rest.split_once(": ") else {
        return false;
    };
    uuid::Uuid::parse_str(id).is_ok() && is_background_task_state(state)
}

fn tool_task_header(text: &str) -> Option<&str> {
    let first = text.trim_start().lines().next()?.trim_end_matches('\r');
    is_task_status_line(first).then_some(first)
}

fn background_task_header(text: &str) -> Option<&str> {
    let trimmed = text.trim_start();
    if !trimmed.starts_with("<background-task>") {
        return None;
    }
    let mut offset = 0usize;
    for line in trimmed.split_inclusive('\n') {
        offset += line.len();
        let content = line.trim_end_matches(['\r', '\n']);
        if is_task_status_line(content) {
            return Some(trimmed[..offset].trim_end_matches(['\r', '\n']));
        }
    }
    None
}

fn cleared_entry_placeholder(text: &str, is_background: bool) -> String {
    let body = match text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(crate::tools::FULL_OUTPUT_PREFIX))
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        Some(path) if is_background => format!(
            "[Old background task output cleared to free context; use read on the file if needed. {}{path}]",
            crate::tools::FULL_OUTPUT_PREFIX
        ),
        Some(path) => format!(
            "[Old tool result cleared to free context; use read on the file if needed. {}{path}]",
            crate::tools::FULL_OUTPUT_PREFIX
        ),
        None if is_background => CLEARED_BACKGROUND_PLACEHOLDER.to_string(),
        None => CLEARED_RESULT_PLACEHOLDER.to_string(),
    };
    if is_background && let Some(header) = background_task_header(text) {
        return format!("{header}\n{body}\n</background-task>");
    }
    if !is_background && let Some(header) = tool_task_header(text) {
        return format!("{header}\n{body}");
    }
    body
}

fn cleared_skill_placeholder(name: &str, path: Option<&str>) -> String {
    match path {
        Some(path) => format!(
            "[Old skill \"{name}\" instructions cleared to free context; reload via skill(\"{name}\") if available, or read {path} if still needed.]"
        ),
        None => format!(
            "[Old skill \"{name}\" instructions cleared to free context; reload via skill(\"{name}\") if still needed.]"
        ),
    }
}

fn user_injected_skill_bytes(message: &Message) -> usize {
    let Message::User { content } = message else {
        return 0;
    };
    content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::Text { text, .. }
                if index > 0 && app_core::skills::parse_injected_skill_name(text).is_some() =>
            {
                Some(text.len())
            }
            _ => None,
        })
        .sum()
}

fn format_cleared_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 10 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{}KB", bytes.div_ceil(1024))
    }
}

fn compact_preview(raw: &str, max_chars: usize) -> String {
    let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn parse_read_line_range(text: &str, args: &serde_json::Value) -> String {
    let parse_line_no = |line: &str| -> Option<u64> {
        let (num, _) = line.split_once("| ")?;
        num.parse::<u64>().ok()
    };
    let first = text.lines().find_map(parse_line_no);
    let last = text.lines().rev().find_map(parse_line_no);
    if let (Some(start), Some(end)) = (first, last) {
        return if start == end {
            format!(" L{start}")
        } else {
            format!(" L{start}-{end}")
        };
    }
    match (
        args.get("offset").and_then(serde_json::Value::as_u64),
        args.get("limit").and_then(serde_json::Value::as_u64),
    ) {
        (Some(offset), Some(limit)) => {
            format!(" L{offset}-{}", offset.saturating_add(limit).saturating_sub(1))
        }
        (Some(offset), None) => format!(" L{offset}+"),
        _ => String::new(),
    }
}

fn infer_bash_status(text: &str, is_error: bool) -> String {
    if let Some(header) = tool_task_header(text)
        && let Some((_, state)) = header.split_once(": ")
    {
        if let Some(code) = state.strip_prefix("exited (code ").and_then(|s| s.strip_suffix(')')) {
            return format!("exit {code}");
        }
        if state.starts_with("failed: ") {
            return "failed".to_string();
        }
        return state.to_string();
    }
    if !is_error {
        return "exit 0".to_string();
    }
    for line in text.lines().rev().take(6) {
        if let Some(rest) = line.trim().strip_prefix("Command exited with code ")
            && let Some(code) = rest.split_whitespace().next()
        {
            return format!("exit {code}");
        }
    }
    "error".to_string()
}

fn cleared_tool_placeholder(call: Option<&ModelToolCall>, text: &str, is_error: bool) -> String {
    let spill_path = text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(crate::tools::FULL_OUTPUT_PREFIX))
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let Some(call) = call else {
        return cleared_entry_placeholder(text, false);
    };
    let size = format_cleared_size(text.len());
    let arg_str = |key: &str| call.arguments.get(key).and_then(serde_json::Value::as_str);
    let mut body = match call.tool_name.as_str() {
        "read" => {
            let path = arg_str("path").unwrap_or("file");
            let range = parse_read_line_range(text, &call.arguments);
            format!("[Cleared read({path}{range}, {size}); re-read if needed]")
        }
        "bash" => {
            let cmd = arg_str("command").map_or_else(|| "command".to_string(), |c| compact_preview(c, 48));
            let status = infer_bash_status(text, is_error);
            if let Some(path) = spill_path {
                format!(
                    "[Cleared bash({cmd}, {status}, {size}); re-run or read file if needed. {}{path}]",
                    crate::tools::FULL_OUTPUT_PREFIX
                )
            } else {
                format!("[Cleared bash({cmd}, {status}, {size}); re-run if needed]")
            }
        }
        "grep" => {
            let pat = arg_str("pattern").map_or_else(String::new, |p| compact_preview(p, 32));
            let target = match arg_str("path") {
                Some(path) if !pat.is_empty() => format!("{pat} in {path}, "),
                None if !pat.is_empty() => format!("{pat}, "),
                Some(path) => format!("{path}, "),
                None => String::new(),
            };
            format!("[Cleared grep({target}{size}); re-run if needed]")
        }
        "glob" => {
            let pat = arg_str("pattern").map_or_else(String::new, |p| compact_preview(p, 32));
            let target = if pat.is_empty() {
                String::new()
            } else {
                format!("{pat}, ")
            };
            format!("[Cleared glob({target}{size}); re-run if needed]")
        }
        "edit" => {
            let path = arg_str("path").unwrap_or("file");
            format!("[Cleared edit({path}, {size})]")
        }
        other => {
            let hint = arg_str("path")
                .or_else(|| arg_str("url"))
                .or_else(|| arg_str("query"))
                .or_else(|| arg_str("tool"))
                .or_else(|| arg_str("task_id"))
                .map(|v| format!("{}, ", compact_preview(v, 36)))
                .unwrap_or_default();
            if let Some(path) = spill_path {
                format!(
                    "[Cleared {other}({hint}{size}); use read on file if needed. {}{path}]",
                    crate::tools::FULL_OUTPUT_PREFIX
                )
            } else {
                format!("[Cleared {other}({hint}{size}); re-run if needed]")
            }
        }
    };
    if let Some(header) = tool_task_header(text) {
        body = format!("{header}\n{body}");
    }
    body
}

fn cleared_entry_message(message: &Message, call: Option<&ModelToolCall>) -> Option<Message> {
    match message {
        Message::ToolResult { tool_call_id, is_error, .. } => {
            let text = message.content_text();
            let placeholder = if let Some((name, path)) = app_core::skills::parse_injected_skill_meta(&text) {
                cleared_skill_placeholder(name, path)
            } else {
                cleared_tool_placeholder(call, &text, *is_error)
            };
            Some(Message::ToolResult {
                content: vec![ContentBlock::text(placeholder)],
                tool_call_id: tool_call_id.clone(),
                is_error: *is_error,
            })
        }
        Message::Notification { .. } if is_background_task_notification(message) => {
            Some(Message::Notification {
                content: vec![ContentBlock::text(cleared_entry_placeholder(
                    &message.content_text(),
                    true,
                ))],
            })
        }
        Message::User { content } if user_injected_skill_bytes(message) > 0 => {
            let rewritten = content
                .iter()
                .enumerate()
                .map(|(index, block)| match block {
                    ContentBlock::Text { text, .. } if index > 0 => {
                        if let Some((name, path)) = app_core::skills::parse_injected_skill_meta(text) {
                            ContentBlock::text(cleared_skill_placeholder(name, path))
                        } else {
                            block.clone()
                        }
                    }
                    _ => block.clone(),
                })
                .collect();
            Some(Message::User { content: rewritten })
        }
        _ => None,
    }
}

pub(crate) fn is_session_idle_cold(session: &SessionData, now_iso: &str) -> bool {
    let Some(last_request) = session.entries().iter().rev().find(|entry| {
        entry.request_observation().is_some_and(|obs| {
            obs.status == protocol::ProviderAttemptStatus::Ok
                && matches!(
                    obs.purpose,
                    protocol::RequestPurpose::Generation | protocol::RequestPurpose::Compaction
                )
        })
    }) else {
        return false;
    };
    app_core::iso_elapsed_secs(last_request.timestamp(), now_iso)
        .is_some_and(|elapsed| elapsed >= IDLE_CLEAR_THRESHOLD_SECS)
}

pub(crate) fn select_pressure_clearable_entry_ids(
    active: &[&SessionEntry],
    already_cleared: &HashSet<&str>,
) -> Vec<String> {
    let mut candidates: Vec<(&str, &Message)> = Vec::new();
    let mut remaining = active.iter().copied().peekable();
    while let Some(entry) = remaining.next() {
        let SessionEntry::Message { id, message, .. } = entry else {
            continue;
        };
        if is_background_task_notification(message) || user_injected_skill_bytes(message) > 0 {
            candidates.push((id.as_str(), message));
            continue;
        }
        let mut calls = message.tool_calls().peekable();
        if calls.peek().is_none() {
            continue;
        }
        let call_names: HashMap<&str, &str> =
            calls.map(|call| (call.tool_call_id.as_str(), call.tool_name.as_str())).collect();
        while let Some(SessionEntry::Message {
            id,
            message: result @ Message::ToolResult { tool_call_id, .. },
            ..
        }) = remaining.peek().copied()
        {
            remaining.next();
            if call_names
                .get(tool_call_id.as_str())
                .is_some_and(|name| crate::tools::is_clearable_tool(name))
            {
                candidates.push((id.as_str(), result));
            }
        }
    }

    let eligible_end = candidates.len().saturating_sub(KEEP_RECENT_CLEARABLE_RESULTS);
    candidates[..eligible_end]
        .iter()
        .filter(|(id, message)| {
            if already_cleared.contains(id) {
                return false;
            }
            if matches!(message, Message::User { .. }) {
                user_injected_skill_bytes(message) >= CLEAR_MIN_TEXT_BYTES
            } else {
                message.content_text().len() >= CLEAR_MIN_TEXT_BYTES || message.images().next().is_some()
            }
        })
        .map(|(id, _)| (*id).to_owned())
        .collect()
}

pub(crate) fn select_idle_clearable_entry_ids(session: &SessionData, now_iso: &str) -> Vec<String> {
    if !is_session_idle_cold(session, now_iso) {
        return Vec::new();
    }
    let active = resolve_context_entries(session);
    let already_cleared = cleared_tool_result_ids(session);
    select_pressure_clearable_entry_ids(&active, &already_cleared)
}

pub(crate) fn estimate_tokens_after_clearing(
    session: &SessionData,
    entries: &[&SessionEntry],
    identity: (&str, &str),
    definition_tokens: u64,
    already_cleared: &HashSet<&str>,
    extra_cleared: &[String],
) -> u64 {
    let mut simulated = already_cleared.clone();
    simulated.extend(extra_cleared.iter().map(String::as_str));
    context_token_estimate_for(entries, session, Some(identity), &simulated).saturating_add(definition_tokens)
}

pub(crate) fn clear_idle_tool_results(writer: &mut SessionManager) -> SessionResult<bool> {
    let entry_ids = select_idle_clearable_entry_ids(writer.data(), &app_core::now_iso());
    if entry_ids.is_empty() {
        return Ok(false);
    }
    writer.append_record(LedgerRecord::ToolResultsCleared { entry_ids })?;
    Ok(true)
}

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
