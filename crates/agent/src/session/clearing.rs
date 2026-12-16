use std::collections::{HashMap, HashSet};

use model::{ContentBlock, Message, ModelToolCall};
use protocol::BuiltinToolName;

use super::context::{context_token_estimate_for, resolve_context_entries};
use super::format::{LedgerRecord, Result as SessionResult, SessionEntry};
use super::ledger::{ProviderAttemptStatus, RequestPurpose};
use super::manager::{SessionData, SessionManager};

const IDLE_CLEAR_THRESHOLD_SECS: i64 = 600;
const KEEP_RECENT_CLEARABLE_RESULTS: usize = 5;
const CLEAR_MIN_TEXT_BYTES: usize = 2048;
const CLEARED_RESULT_PLACEHOLDER: &str =
    "[Old tool result cleared to free context; re-read or re-run if needed.]";
const CLEARED_BACKGROUND_PLACEHOLDER: &str =
    "[Old background task output cleared to free context; re-run or check task output if needed.]";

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
    let mut body = match BuiltinToolName::from_name(&call.tool_name) {
        Some(BuiltinToolName::Read) => {
            let path = arg_str("path").unwrap_or("file");
            let range = parse_read_line_range(text, &call.arguments);
            format!("[Cleared read({path}{range}, {size}); re-read if needed]")
        }
        Some(BuiltinToolName::Bash) => {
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
            BuiltinToolName::Write
            | BuiltinToolName::Todo
            | BuiltinToolName::AskUserQuestion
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

pub(super) fn cleared_entry_message(message: &Message, call: Option<&ModelToolCall>) -> Option<Message> {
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
            obs.status == ProviderAttemptStatus::Ok
                && matches!(obs.purpose, RequestPurpose::Generation | RequestPurpose::Compaction)
        })
    }) else {
        return false;
    };
    app_core::iso_elapsed_secs(last_request.timestamp(), now_iso)
        .is_some_and(|elapsed| elapsed >= IDLE_CLEAR_THRESHOLD_SECS)
}

fn collect_clearable_candidates<'a>(entries: &[&'a SessionEntry]) -> Vec<(&'a str, &'a Message)> {
    let mut candidates: Vec<(&str, &Message)> = Vec::new();
    let mut remaining = entries.iter().copied().peekable();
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
    candidates
}

fn is_large_clearable(message: &Message) -> bool {
    if matches!(message, Message::User { .. }) {
        user_injected_skill_bytes(message) >= CLEAR_MIN_TEXT_BYTES
    } else {
        message.content_text().len() >= CLEAR_MIN_TEXT_BYTES || message.images().next().is_some()
    }
}

pub(crate) fn select_pressure_clearable_entry_ids(
    active: &[&SessionEntry],
    already_cleared: &HashSet<&str>,
) -> Vec<String> {
    let candidates = collect_clearable_candidates(active);
    let eligible_end = candidates.len().saturating_sub(KEEP_RECENT_CLEARABLE_RESULTS);
    candidates[..eligible_end]
        .iter()
        .filter(|(id, message)| !already_cleared.contains(id) && is_large_clearable(message))
        .map(|(id, _)| (*id).to_owned())
        .collect()
}

fn select_idle_clearable_entry_ids(session: &SessionData, now_iso: &str) -> Vec<String> {
    if !is_session_idle_cold(session, now_iso) {
        return Vec::new();
    }
    let active = resolve_context_entries(session);
    let already_cleared = cleared_tool_result_ids(session);
    select_pressure_clearable_entry_ids(&active, &already_cleared)
}

/// Extreme overflow fallback: when the final balanced unit alone exceeds the budget,
/// clear its largest eligible tool results in descending size order even within the recent-5 window.
pub(crate) fn select_overflow_tail_clearable_entry_ids(
    session: &SessionData,
    identity: (&str, &str),
    definition_tokens: u64,
    target_input_limit: u64,
) -> Vec<String> {
    let active = resolve_context_entries(session);
    let units = super::compaction::balanced_units(&active);
    let Some(last_unit) = units.last() else {
        return Vec::new();
    };
    let already_cleared = cleared_tool_result_ids(session);
    let current_tokens = context_token_estimate_for(&active, session, Some(identity), &already_cleared)
        .saturating_add(definition_tokens);
    if current_tokens <= target_input_limit {
        return Vec::new();
    }
    let mut candidates: Vec<(&str, usize)> = collect_clearable_candidates(&active[last_unit.clone()])
        .into_iter()
        .filter(|(id, message)| !already_cleared.contains(id) && is_large_clearable(message))
        .map(|(id, message)| {
            let image_weight = message.images().count().saturating_mul(100_000);
            let weight = if matches!(message, Message::User { .. }) {
                user_injected_skill_bytes(message)
            } else {
                message.content_text().len().saturating_add(image_weight)
            };
            (id, weight)
        })
        .collect();
    candidates.sort_by_key(|(_, weight)| std::cmp::Reverse(*weight));

    let mut selected = Vec::new();
    let mut reached_target = false;
    for (id, _) in candidates {
        selected.push(id.to_owned());
        let estimated = estimate_tokens_after_clearing(
            session,
            &active,
            identity,
            definition_tokens,
            &already_cleared,
            &selected,
        );
        if estimated <= target_input_limit {
            reached_target = true;
            break;
        }
    }
    if units.len() > 1 && !reached_target {
        return Vec::new();
    }
    selected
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
