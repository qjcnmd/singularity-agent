use std::borrow::Cow;
use std::collections::HashSet;

use model::{ContentBlock, Message, ModelToolCall};
use protocol::BuiltinToolName;

use super::context::{
    ActiveTranscript, PairedEntry, context_token_estimate_with_dir, entry_token_estimate_for,
    iter_paired_entries, message_token_estimate_for,
};
use super::format::{LedgerRecord, MessageDisplay, Result as SessionResult, SessionEntry};
use super::ledger::{ProviderAttemptStatus, RequestPurpose};
use super::manager::{SessionData, SessionManager};
use crate::shared::{FULL_OUTPUT_PREFIX, is_clearable_tool};

const IDLE_CLEAR_THRESHOLD_SECS: i64 = 600;
const IDLE_CLEAR_MIN_CONTEXT_TOKENS: u64 = 200_000;
const KEEP_RECENT_CLEARABLE_RESULTS: usize = 5;
const CLEAR_MIN_TEXT_BYTES: usize = 2048;
const CLEARED_RESULT_PLACEHOLDER: &str =
    "[Old tool result cleared to free context; re-read or re-run if needed.]";
const CLEARED_BACKGROUND_PLACEHOLDER: &str =
    "[Old background task output cleared to free context; re-run or check task output if needed.]";

pub(crate) fn cleared_tool_result_ids(session: &SessionData) -> HashSet<&str> {
    cleared_ids_in(session.entries())
}

pub(super) fn cleared_ids_in(entries: &[SessionEntry]) -> HashSet<&str> {
    let mut cleared = HashSet::new();
    for entry in entries {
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

fn is_background_task_notification(message: &Message, display: Option<&MessageDisplay>) -> bool {
    matches!(
        (message, display),
        (Message::Notification { .. }, Some(MessageDisplay::Notification { .. }))
    )
}

fn cleared_notification_placeholder(header: &str, spill_path: Option<&str>) -> String {
    let body = match spill_path.filter(|path| !path.is_empty()) {
        Some(path) => format!(
            "[Old background task output cleared to free context; use read on the file if needed. {FULL_OUTPUT_PREFIX}{path}]",
        ),
        None => CLEARED_BACKGROUND_PLACEHOLDER.to_string(),
    };
    format!("{header}\n{body}\n</background-task>")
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

pub(super) fn content_text_len(message: &Message) -> usize {
    let mut len = 0usize;
    for block in message.content() {
        if let ContentBlock::Text { text, .. } = block
            && !text.is_empty()
        {
            if len > 0 {
                len += 1;
            }
            len += text.len();
        }
    }
    len
}

pub(super) fn first_or_joined_text(message: &Message) -> Cow<'_, str> {
    let mut single: Option<&str> = None;
    for block in message.content() {
        if let ContentBlock::Text { text, .. } = block
            && !text.is_empty()
        {
            if single.is_some() {
                return Cow::Owned(message.content_text());
            }
            single = Some(text.as_str());
        }
    }
    Cow::Borrowed(single.unwrap_or(""))
}

fn compact_preview(raw: &str, max_chars: usize) -> String {
    let mut prefix = String::new();
    let mut count = 0usize;
    for word in raw.split_whitespace() {
        if count > 0 {
            if count == max_chars {
                prefix.push('…');
                return prefix;
            }
            prefix.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count == max_chars {
                prefix.push('…');
                return prefix;
            }
            prefix.push(ch);
            count += 1;
        }
    }
    prefix
}

fn format_read_range(read_source: Option<protocol::ReadSource>) -> String {
    let Some(source) = read_source.filter(|source| source.line_count > 0) else {
        return String::new();
    };
    let start = source.start_line;
    let end = start.saturating_add(source.line_count).saturating_sub(1);
    if start == end {
        format!(" L{start}")
    } else {
        format!(" L{start}-{end}")
    }
}

fn cleared_tool_placeholder(
    call: Option<&ModelToolCall>,
    display: Option<&MessageDisplay>,
    text_bytes: usize,
    is_error: bool,
) -> String {
    let (read_source, spill_path, bash_status, task_header) = match display {
        Some(MessageDisplay::Tool(record)) => (
            record.read_source,
            record.spill_path.as_deref().filter(|path| !path.is_empty()),
            record.bash_status,
            record.task_header.as_deref().filter(|header| !header.is_empty()),
        ),
        _ => (None, None, None, None),
    };
    let Some(call) = call else {
        let body = match spill_path {
            Some(path) => format!(
                "[Old tool result cleared to free context; use read on the file if needed. {FULL_OUTPUT_PREFIX}{path}]",
            ),
            None => CLEARED_RESULT_PLACEHOLDER.to_string(),
        };
        return match task_header {
            Some(header) => format!("{header}\n{body}"),
            None => body,
        };
    };
    let size = format_cleared_size(text_bytes);
    let arg_str = |key: &str| call.arguments.get(key).and_then(serde_json::Value::as_str);
    let mut body = match BuiltinToolName::from_name(&call.tool_name) {
        Some(BuiltinToolName::Read) => {
            let path = arg_str("path").unwrap_or("file");
            let range = format_read_range(read_source);
            format!("[Cleared read({path}{range}, {size}); re-read if needed]")
        }
        Some(BuiltinToolName::Bash) => {
            let cmd = arg_str("command").map_or_else(|| "command".to_string(), |c| compact_preview(c, 48));
            let status = match bash_status {
                Some(status) => status.label(),
                None if is_error => "error".to_string(),
                None => "exit 0".to_string(),
            };
            if let Some(path) = spill_path {
                format!(
                    "[Cleared bash({cmd}, {status}, {size}); re-run or read file if needed. {FULL_OUTPUT_PREFIX}{path}]",
                )
            } else {
                format!("[Cleared bash({cmd}, {status}, {size}); re-run if needed]")
            }
        }
        Some(BuiltinToolName::Grep) => {
            let pat = arg_str("pattern").map_or_else(String::new, |p| compact_preview(p, 32));
            let target = match arg_str("path") {
                Some(path) if !pat.is_empty() => format!("{pat} in {path}, "),
                None if !pat.is_empty() => format!("{pat}, "),
                Some(path) => format!("{path}, "),
                None => String::new(),
            };
            format!("[Cleared grep({target}{size}); re-run if needed]")
        }
        Some(BuiltinToolName::Glob) => {
            let pat = arg_str("pattern").map_or_else(String::new, |p| compact_preview(p, 32));
            let target = if pat.is_empty() {
                String::new()
            } else {
                format!("{pat}, ")
            };
            format!("[Cleared glob({target}{size}); re-run if needed]")
        }
        Some(BuiltinToolName::Edit) => {
            let path = arg_str("path").unwrap_or("file");
            format!("[Cleared edit({path}, {size})]")
        }
        Some(
            BuiltinToolName::CodeExec
            | BuiltinToolName::Write
            | BuiltinToolName::Todo
            | BuiltinToolName::AskUserQuestion
            | BuiltinToolName::Subagent
            | BuiltinToolName::SendMessage
            | BuiltinToolName::WaitAgent
            | BuiltinToolName::StopAgent
            | BuiltinToolName::Skill
            | BuiltinToolName::WebSearch
            | BuiltinToolName::WebFetch
            | BuiltinToolName::McpSchema
            | BuiltinToolName::McpCall,
        )
        | None => {
            let other = call.tool_name.as_str();
            let hint = arg_str("path")
                .or_else(|| arg_str("url"))
                .or_else(|| arg_str("query"))
                .or_else(|| arg_str("tool"))
                .or_else(|| arg_str("task_id"))
                .map(|v| format!("{}, ", compact_preview(v, 36)))
                .unwrap_or_default();
            if let Some(path) = spill_path {
                format!(
                    "[Cleared {other}({hint}{size}); use read on file if needed. {FULL_OUTPUT_PREFIX}{path}]",
                )
            } else {
                format!("[Cleared {other}({hint}{size}); re-run if needed]")
            }
        }
    };
    if let Some(header) = task_header {
        body = format!("{header}\n{body}");
    }
    body
}

pub(super) fn cleared_entry_message(
    message: &Message,
    display: Option<&MessageDisplay>,
    call: Option<&ModelToolCall>,
) -> Option<Message> {
    match message {
        Message::ToolResult { tool_call_id, is_error, .. } => {
            let text = first_or_joined_text(message);
            let placeholder = if let Some((name, path)) = app_core::skills::parse_injected_skill_meta(&text) {
                cleared_skill_placeholder(name, path)
            } else {
                cleared_tool_placeholder(call, display, text.len(), *is_error)
            };
            Some(Message::ToolResult {
                content: vec![ContentBlock::text(placeholder)],
                tool_call_id: tool_call_id.clone(),
                is_error: *is_error,
            })
        }
        Message::Notification { .. } => {
            let Some(MessageDisplay::Notification { header, spill_path }) = display else {
                return None;
            };
            Some(Message::Notification {
                content: vec![ContentBlock::text(cleared_notification_placeholder(
                    header,
                    spill_path.as_deref(),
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
            obs.status == ProviderAttemptStatus::Ok
                && matches!(obs.purpose, RequestPurpose::Generation | RequestPurpose::Compaction)
        })
    }) else {
        return false;
    };
    app_core::iso_elapsed_secs(last_request.timestamp(), now_iso)
        .is_some_and(|elapsed| elapsed >= IDLE_CLEAR_THRESHOLD_SECS)
}

fn collect_clearable_candidates<'a>(
    entries: &[&'a SessionEntry],
    include_skills: bool,
) -> Vec<(&'a SessionEntry, &'a Message, Option<&'a ModelToolCall>)> {
    let mut candidates = Vec::new();
    for item in iter_paired_entries(entries.iter().copied()) {
        match item {
            PairedEntry::Single(entry @ SessionEntry::Message { message, display, .. })
                if is_background_task_notification(message, display.as_ref())
                    || (include_skills && user_injected_skill_bytes(message) > 0) =>
            {
                candidates.push((entry, message, None));
            }
            PairedEntry::Single(_) => {}
            PairedEntry::ToolBatch { results, .. } => {
                for res in results {
                    if res.call.is_some_and(|call| {
                        is_clearable_tool(&call.tool_name)
                            && (include_skills || call.tool_name != BuiltinToolName::Skill.as_str())
                    }) {
                        candidates.push((res.entry, res.message, res.call));
                    }
                }
            }
        }
    }
    candidates
}

fn is_large_clearable(message: &Message) -> bool {
    if matches!(message, Message::User { .. }) {
        user_injected_skill_bytes(message) >= CLEAR_MIN_TEXT_BYTES
    } else {
        content_text_len(message) >= CLEAR_MIN_TEXT_BYTES || message.images().next().is_some()
    }
}

pub(crate) fn select_clearable_entry_ids(
    transcript: &ActiveTranscript<'_>,
    already_cleared: &HashSet<&str>,
) -> Vec<String> {
    let candidates = collect_clearable_candidates(transcript.entries(), false);
    let eligible_end = candidates.len().saturating_sub(KEEP_RECENT_CLEARABLE_RESULTS);
    candidates[..eligible_end]
        .iter()
        .filter(|(entry, message, _)| !already_cleared.contains(entry.id()) && is_large_clearable(message))
        .map(|(entry, _, _)| entry.id().to_owned())
        .collect()
}

fn idle_context_tokens(
    session: &SessionData,
    transcript: &ActiveTranscript<'_>,
    already_cleared: &HashSet<&str>,
) -> u64 {
    let last_reported = session
        .entries()
        .iter()
        .rev()
        .take_while(|entry| !entry.resets_context_usage())
        .find_map(|entry| {
            entry.request_observation().filter(|obs| {
                obs.status == ProviderAttemptStatus::Ok && obs.purpose == RequestPurpose::Generation
            })
        })
        .and_then(|obs| obs.usage.as_ref().map(|usage| usage.input_tokens))
        .unwrap_or(0);
    if last_reported >= IDLE_CLEAR_MIN_CONTEXT_TOKENS {
        return last_reported;
    }
    let estimated =
        super::context::context_token_estimate_for(transcript.entries(), session, None, already_cleared);
    estimated.max(last_reported)
}

pub(super) fn select_idle_clearable_entry_ids(session: &SessionData, now_iso: &str) -> Vec<String> {
    if !is_session_idle_cold(session, now_iso) {
        return Vec::new();
    }
    let transcript = ActiveTranscript::from_session(session);
    let already_cleared = cleared_tool_result_ids(session);
    if idle_context_tokens(session, &transcript, &already_cleared) < IDLE_CLEAR_MIN_CONTEXT_TOKENS {
        return Vec::new();
    }
    select_clearable_entry_ids(&transcript, &already_cleared)
}

pub(crate) fn select_overflow_tail_clearable_entry_ids(
    session: &SessionData,
    identity: (&str, &str),
    target_message_tokens: u64,
) -> Vec<String> {
    let transcript = ActiveTranscript::from_session(session);
    let active = transcript.entries();
    let units = super::compaction::balanced_units(&transcript);
    let Some(last_unit) = units.last() else {
        return Vec::new();
    };
    let already_cleared = cleared_tool_result_ids(session);
    let image_directory = session.image_directory();
    let (prefix, tail) = active.split_at(last_unit.start);
    let tail_tokens =
        context_token_estimate_with_dir(tail, &image_directory, Some(identity), &already_cleared);
    let mut current_tokens = tail_tokens.saturating_add(context_token_estimate_with_dir(
        prefix,
        &image_directory,
        Some(identity),
        &already_cleared,
    ));
    let mut candidates: Vec<(&SessionEntry, &Message, Option<&ModelToolCall>, usize)> =
        collect_clearable_candidates(tail, true)
            .into_iter()
            .filter(|(entry, message, _)| {
                !already_cleared.contains(entry.id()) && is_large_clearable(message)
            })
            .map(|(entry, message, call)| {
                let image_weight = message.images().count().saturating_mul(100_000);
                let weight = if matches!(message, Message::User { .. }) {
                    user_injected_skill_bytes(message)
                } else {
                    content_text_len(message).saturating_add(image_weight)
                };
                (entry, message, call, weight)
            })
            .collect();
    candidates.sort_by_key(|(_, _, _, weight)| std::cmp::Reverse(*weight));

    let empty_cleared = HashSet::new();
    let mut selected = Vec::new();
    let mut reached_target = false;
    for (entry, message, call, _) in candidates {
        selected.push(entry.id().to_owned());
        let display = match entry {
            SessionEntry::Message { display, .. } => display.as_ref(),
            _ => None,
        };
        if let Some(cleared_msg) = cleared_entry_message(message, display, call) {
            let before =
                entry_token_estimate_for(entry, call, &image_directory, Some(identity), &empty_cleared);
            let after = message_token_estimate_for(&cleared_msg, Some(identity));
            let delta = i128::from(after) - i128::from(before);
            current_tokens = u64::try_from((i128::from(current_tokens) + delta).max(0)).unwrap_or(u64::MAX);
        }
        if current_tokens <= target_message_tokens {
            reached_target = true;
            break;
        }
    }
    // Local token estimates can understate the provider's count; the target, not the tail
    // estimate alone, decides whether the final unit should be cleared. With an earlier
    // unit still present, keep protection unless clearing the tail actually reaches the target.
    if units.len() > 1 && !reached_target {
        return Vec::new();
    }
    selected
}

pub(crate) fn clear_idle_tool_results(writer: &mut SessionManager) -> SessionResult<bool> {
    let entry_ids = select_idle_clearable_entry_ids(writer.data(), &app_core::now_iso());
    if entry_ids.is_empty() {
        return Ok(false);
    }
    writer.append_record(LedgerRecord::ToolResultsCleared { entry_ids })?;
    Ok(true)
}
