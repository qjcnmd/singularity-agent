use std::collections::BTreeSet;
use std::sync::Arc;

use protocol::{
    HistoryItem, HistoryMessageRole, SessionModelUsage, SessionOperation, SessionRuntime, ThreadTurn,
    ToolStatus, TurnEvent, TurnStatus,
};

use crate::state::copy::{
    COMPACTION_FAILED, COMPACTION_RUNNING, COMPACTION_UNCHANGED, COMPACTION_UNFINISHED, INTERRUPTED_LABEL,
    SESSION_FAILED_LABEL, format_token_count,
};
use crate::state::execution::has_error_item;
use crate::state::tool_catalog::get_tool_spec;

#[derive(Debug, Default)]
pub struct TimelineSummary {
    pub todos: Vec<super::todos::TodoItem>,
    pub completed_mutations: usize,
    pub has_message_images: bool,
    pub has_math: bool,
}

impl super::AppStore {
    pub fn timeline_summary(&self) -> &TimelineSummary {
        self.timeline_summary.get_or_init(|| {
            self.sync
                .session
                .as_ref()
                .map_or_else(Default::default, |s| TimelineSummary::from_facts(&s.facts))
        })
    }
}

impl TimelineSummary {
    fn from_facts(facts: &[Arc<ThreadTurn>]) -> Self {
        let mut summary = Self {
            todos: super::todos::latest_todos(facts),
            ..Self::default()
        };
        for item in facts.iter().flat_map(|turn| &turn.items) {
            match item {
                HistoryItem::Tool { name, status: ToolStatus::Completed, .. }
                    if super::tool_catalog::is_mutating_tool(name) =>
                {
                    summary.completed_mutations += 1;
                }
                HistoryItem::Message { images, text, .. } => {
                    summary.has_message_images |= !images.is_empty();
                    if !summary.has_math {
                        summary.has_math = rune_kit::math::may_have_math(text);
                    }
                }
                HistoryItem::Compaction { summary: text, .. } if !summary.has_math => {
                    summary.has_math = rune_kit::math::may_have_math(text);
                }
                _ => {}
            }
        }
        summary
    }
}

pub use crate::state::activity::{
    ActivityIconKind, ActivitySummary, ToolDisplayView, plain_command_output, summarize_activity,
    tool_display,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFileEdit {
    pub path: String,
    pub added: u32,
    pub deleted: u32,
    pub created: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStatus {
    Failed,
    Interrupted,
}

#[derive(Debug, Clone)]
pub enum SharedHistoryItem {
    Borrowed {
        turn: Arc<ThreadTurn>,
        index: usize,
        hide_end_time: bool,
    },
    Owned {
        item: Box<HistoryItem>,
        hide_end_time: bool,
    },
}

impl SharedHistoryItem {
    pub fn borrowed(turn: &Arc<ThreadTurn>, index: usize) -> Self {
        Self::Borrowed {
            turn: Arc::clone(turn),
            index,
            hide_end_time: false,
        }
    }

    pub fn owned(item: HistoryItem) -> Self {
        Self::Owned {
            item: Box::new(item),
            hide_end_time: false,
        }
    }

    pub fn hides_end_time(&self) -> bool {
        match self {
            Self::Borrowed { hide_end_time, .. } | Self::Owned { hide_end_time, .. } => *hide_end_time,
        }
    }

    pub fn set_hide_end_time(&mut self, hide: bool) {
        match self {
            Self::Borrowed { hide_end_time, .. } | Self::Owned { hide_end_time, .. } => {
                *hide_end_time = hide;
            }
        }
    }

    pub fn make_mut(&mut self) -> &mut HistoryItem {
        if let Self::Borrowed { turn, index, hide_end_time } = self {
            let owned = turn.items[*index].clone();
            let hide = *hide_end_time;
            *self = Self::Owned {
                item: Box::new(owned),
                hide_end_time: hide,
            };
        }
        match self {
            Self::Owned { item, .. } => item,
            Self::Borrowed { .. } => unreachable!("converted to Owned above"),
        }
    }
}

impl std::ops::Deref for SharedHistoryItem {
    type Target = HistoryItem;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed { turn, index, .. } => &turn.items[*index],
            Self::Owned { item, .. } => item,
        }
    }
}

impl AsRef<HistoryItem> for SharedHistoryItem {
    fn as_ref(&self) -> &HistoryItem {
        self
    }
}

impl PartialEq for SharedHistoryItem {
    fn eq(&self, other: &Self) -> bool {
        self.hides_end_time() == other.hides_end_time() && self.as_ref() == other.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActivityRowItem {
    History(SharedHistoryItem),
    Terminal {
        status: TerminalStatus,
        text: String,
        at: Option<String>,
    },
    Typing(Option<protocol::ToolPreparation>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityRow {
    pub key: String,
    pub item: ActivityRowItem,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TimelineItem {
    History(SharedHistoryItem),
    ActivityGroup { rows: Vec<ActivityRow> },
    TurnChanges { edits: Vec<TurnFileEdit> },
    Stats { at: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimelineRow {
    pub key: String,
    pub stable: bool,
    pub item: TimelineItem,
}

enum RawContent {
    History(SharedHistoryItem),
    Terminal {
        status: TerminalStatus,
        text: String,
        at: Option<String>,
    },
    Typing(Option<protocol::ToolPreparation>),
    TurnChanges {
        edits: Vec<TurnFileEdit>,
    },
    Stats {
        at: String,
    },
}

struct RawTimelineRow {
    key: String,
    stable: bool,
    item: RawContent,
}

impl RawContent {
    fn is_activity(&self) -> bool {
        match self {
            Self::History(item) => matches!(
                item.as_ref(),
                HistoryItem::Thinking { .. }
                    | HistoryItem::Tool { .. }
                    | HistoryItem::Compaction { .. }
                    | HistoryItem::CompactionResult { .. }
            ),
            Self::Terminal { .. } | Self::Typing(_) => true,
            _ => false,
        }
    }

    fn into_activity(self) -> Option<ActivityRowItem> {
        match self {
            Self::History(item) => Some(ActivityRowItem::History(item)),
            Self::Terminal { status, text, at } => Some(ActivityRowItem::Terminal { status, text, at }),
            Self::Typing(progress) => Some(ActivityRowItem::Typing(progress)),
            _ => None,
        }
    }

    fn into_timeline_item(self) -> TimelineItem {
        match self {
            Self::History(item) => TimelineItem::History(item),
            Self::TurnChanges { edits } => TimelineItem::TurnChanges { edits },
            Self::Stats { at } => TimelineItem::Stats { at },
            Self::Terminal { status, text, at } => TimelineItem::ActivityGroup {
                rows: vec![ActivityRow {
                    key: "terminal".to_owned(),
                    item: ActivityRowItem::Terminal { status, text, at },
                }],
            },
            Self::Typing(progress) => TimelineItem::ActivityGroup {
                rows: vec![ActivityRow {
                    key: "typing".to_owned(),
                    item: ActivityRowItem::Typing(progress),
                }],
            },
        }
    }
}

// A leading user message separates activity groups across turns. Without that
// boundary, or when runtime rows depend on earlier turns, regroup the full history.
pub(super) fn tail_user_count(
    session: &super::execution::SessionView,
    frame: &protocol::StreamEnvelope,
) -> Option<usize> {
    let protocol::StreamEvent::TurnEvent { payload, .. } = &frame.event else {
        return None;
    };
    let turn = session.facts.last()?;
    if session.runtime.failure.is_some()
        || !session.runtime.pending_messages.is_empty()
        || payload.turn_id.as_ref().is_some_and(|id| id != &turn.turn_id)
    {
        return None;
    }
    if !is_user(turn.items.first()?) {
        return None;
    }
    Some(turn.items.iter().filter(|item| is_user(item)).count())
}

fn is_user(item: &HistoryItem) -> bool {
    matches!(item, HistoryItem::Message { role: HistoryMessageRole::User, .. })
}

pub(super) fn rebuild_tail(
    rows: &mut Vec<TimelineRow>,
    session: &super::execution::SessionView,
    user_count: usize,
) -> Option<usize> {
    let turn = session.facts.last()?;
    if session.runtime.failure.is_some() || !is_user(turn.items.first()?) {
        return None;
    }
    let (start, _) = rows
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, row)| matches!(&row.item, TimelineItem::History(item) if is_user(item)))
        .nth(user_count - 1)?;
    rows.truncate(start);
    rows.extend(group_activity_runs(turn_rows(turn, false, session.preparing.as_ref())));
    Some(start)
}

// Only a continuation of the visible running tail preserves row keys, grouping and activity.
// A new item, a hidden blank message or merged thinking must go through build_timeline.
pub(super) fn continuing_item<'a>(
    rows: &'a mut [TimelineRow],
    session: &super::execution::SessionView,
    frame: &protocol::StreamEnvelope,
) -> Option<&'a mut HistoryItem> {
    let protocol::StreamEvent::TurnEvent { payload, .. } = &frame.event else {
        return None;
    };
    let (TurnEvent::TextDelta { item_id, .. } | TurnEvent::ToolOutput { item_id, .. }) = &payload.event
    else {
        return None;
    };
    let turn = session.facts.last()?;
    if session.runtime.failure.is_some()
        || turn.status != TurnStatus::Running
        || payload.turn_id.as_ref().is_some_and(|id| id != &turn.turn_id)
    {
        return None;
    }
    let current = turn.items.last()?;
    // Queued user messages sit after the active turn and survive both events.
    let tail = rows.iter_mut().rev().find(|row| {
        !matches!(&row.item, TimelineItem::History(item)
            if !row.stable && matches!(item.as_ref(), HistoryItem::Message { role: HistoryMessageRole::User, .. }))
    })?;
    let cached = match &mut tail.item {
        TimelineItem::History(item) => item,
        TimelineItem::ActivityGroup { rows } => {
            let ActivityRowItem::History(item) = &mut rows.last_mut()?.item else {
                return None;
            };
            item
        }
        _ => return None,
    };
    if current.id() != item_id || cached.id() != item_id {
        return None;
    }
    match (&payload.event, current, cached.as_ref()) {
        (
            TurnEvent::TextDelta { thinking: false, .. },
            HistoryItem::Message {
                status: TurnStatus::Running,
                role: HistoryMessageRole::Assistant,
                text: original,
                ..
            },
            HistoryItem::Message { text, .. },
        )
        | (
            TurnEvent::TextDelta { thinking: true, .. },
            HistoryItem::Thinking {
                status: TurnStatus::Running,
                text: original,
                ..
            },
            HistoryItem::Thinking { text, .. },
        ) if text.len() == original.len() => Some(cached.make_mut()),
        (
            TurnEvent::ToolOutput { .. },
            HistoryItem::Tool { status: ToolStatus::Running, .. },
            HistoryItem::Tool { .. },
        ) => Some(cached.make_mut()),
        _ => None,
    }
}

pub fn build_timeline(
    turns: &[Arc<ThreadTurn>],
    runtime: Option<&SessionRuntime>,
    preparing: Option<&protocol::ToolPreparation>,
) -> Vec<TimelineRow> {
    let failure_from_runtime = runtime.is_some_and(|r| r.failure.is_some());
    let mut raw = Vec::new();
    for (idx, turn) in turns.iter().enumerate() {
        let last = idx + 1 == turns.len();
        raw.extend(turn_rows(turn, failure_from_runtime && last, preparing.filter(|_| last)));
    }
    let Some(runtime) = runtime else {
        return group_activity_runs(raw);
    };

    if let Some(failure) = runtime.failure.as_ref()
        && !turns.iter().any(|turn| has_error_item(turn, Some(&failure.error)))
    {
        let text = match failure.source {
            SessionOperation::Compaction => format!("{COMPACTION_FAILED}：{}", failure.error.message),
            SessionOperation::Turn => failure.error.message.clone(),
        };
        raw.push(RawTimelineRow {
            key: "terminal:failed".to_owned(),
            stable: false,
            item: RawContent::Terminal {
                status: TerminalStatus::Failed,
                text,
                at: None,
            },
        });
    }

    if !runtime.pending_messages.is_empty() {
        let saved: BTreeSet<String> = raw
            .iter()
            .filter_map(|row| match &row.item {
                RawContent::History(item) => match item.as_ref() {
                    HistoryItem::Message { id, role: HistoryMessageRole::User, .. } => Some(id.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        for message in &runtime.pending_messages {
            if saved.contains(&message.item_id) {
                continue;
            }
            raw.push(RawTimelineRow {
                key: format!("user:{}", message.item_id),
                stable: false,
                item: RawContent::History(SharedHistoryItem::owned(HistoryItem::Message {
                    id: message.item_id.clone(),
                    status: TurnStatus::Completed,
                    role: HistoryMessageRole::User,
                    text: message.text.clone(),
                    branch: None,
                    at: None,
                    stats: None,
                    images: message.images.clone(),
                    files: message.files.clone(),
                    annotations: message.annotations.clone(),
                    skills: message.skills.clone(),
                })),
            });
        }
    }

    group_activity_runs(raw)
}

fn turn_rows(
    turn: &Arc<ThreadTurn>,
    failure_from_runtime: bool,
    preparing: Option<&protocol::ToolPreparation>,
) -> Vec<RawTimelineRow> {
    let mut items: Vec<SharedHistoryItem> = Vec::with_capacity(turn.items.len());
    let mut turn_edits: Vec<TurnFileEdit> = Vec::new();
    let mut prev_was_thinking = false;

    for (idx, item) in turn.items.iter().enumerate() {
        if turn.status != TurnStatus::Running
            && let Some(edit) = extract_tool_edit(item)
        {
            turn_edits.push(edit);
        }
        let is_thinking = matches!(item, HistoryItem::Thinking { .. });
        if is_thinking
            && prev_was_thinking
            && let Some(prev_shared) = items.last_mut()
            && let HistoryItem::Thinking { status, text, .. } = item
            && let HistoryItem::Thinking { status: prev_status, text: prev_text, .. } = prev_shared.make_mut()
        {
            *prev_status = *status;
            if !prev_text.is_empty() && !text.is_empty() {
                prev_text.push_str("\n\n");
                prev_text.push_str(text);
            } else if prev_text.is_empty() {
                *prev_text = text.clone();
            }
            continue;
        }
        prev_was_thinking = is_thinking;
        if let HistoryItem::Message {
            role: HistoryMessageRole::Assistant,
            text,
            images,
            files,
            status,
            ..
        } = item
            && text.trim().is_empty()
            && images.is_empty()
            && files.is_empty()
            && *status != TurnStatus::Failed
        {
            continue;
        }
        items.push(SharedHistoryItem::borrowed(turn, idx));
    }

    let has_turn_changes = !turn_edits.is_empty();
    let last_step_index = items.iter().rposition(|item| {
        !matches!(item.as_ref(), HistoryItem::Compaction { .. } | HistoryItem::CompactionResult { .. })
    });
    let last_assistant =
        last_step_index.and_then(|idx| items.get(idx)).and_then(|item| match item.as_ref() {
            HistoryItem::Message {
                role: HistoryMessageRole::Assistant,
                at,
                stats,
                ..
            } => Some((at.as_deref(), stats.as_ref())),
            _ => None,
        });
    let has_turn_stats =
        last_assistant.and_then(|(_, stats)| stats).is_some_and(SessionModelUsage::has_metrics)
            || turn.stats.as_ref().is_some_and(SessionModelUsage::has_metrics);
    let keep_inline = !has_turn_changes && last_assistant.and_then(|(at, _)| at).is_some();
    let trailing_at =
        last_assistant.and_then(|(at, _)| at).or(turn.finished_at.as_deref()).map(str::to_owned);
    let has_trailing_end_time = turn.status != TurnStatus::Running
        && !keep_inline
        && trailing_at.is_some()
        && (has_turn_stats || has_turn_changes || last_assistant.is_some());
    let terminal_at = if keep_inline || has_trailing_end_time {
        None
    } else {
        turn.finished_at.clone()
    };

    let working = items.iter().any(|item| {
        matches!(
            item.as_ref(),
            HistoryItem::Message { status: TurnStatus::Running, .. }
                | HistoryItem::Thinking { status: TurnStatus::Running, .. }
                | HistoryItem::CompactionResult { status: TurnStatus::Running, .. }
                | HistoryItem::Tool {
                    status: ToolStatus::Running | ToolStatus::Pending,
                    ..
                }
        )
    });

    let total_items = items.len();
    let mut result = Vec::with_capacity(total_items + 2);
    for (i, mut item) in items.into_iter().enumerate() {
        if (i + 1 < total_items || preparing.is_some())
            && matches!(item.as_ref(), HistoryItem::Thinking { status: TurnStatus::Running, .. })
            && let HistoryItem::Thinking { status: s @ TurnStatus::Running, .. } = item.make_mut()
        {
            *s = TurnStatus::Completed;
        }
        let strip_end_time = last_step_index.is_some_and(|last| i < last) || has_turn_changes;
        let stable = match item.as_ref() {
            HistoryItem::Message { status, .. }
            | HistoryItem::Thinking { status, .. }
            | HistoryItem::CompactionResult { status, .. } => *status != TurnStatus::Running,
            HistoryItem::Tool { .. } | HistoryItem::Compaction { .. } => true,
        };
        let key = match item.as_ref() {
            HistoryItem::Compaction { id, .. } | HistoryItem::CompactionResult { id, .. } => {
                format!("compaction:{id}")
            }
            HistoryItem::Message { id, role: HistoryMessageRole::User, .. } => format!("user:{id}"),
            other => format!("content:{}:{}", turn.turn_id, other.id()),
        };
        if matches!(item.as_ref(), HistoryItem::Message { role: HistoryMessageRole::Assistant, .. })
            && strip_end_time
        {
            item.set_hide_end_time(true);
        }
        result.push(RawTimelineRow {
            key,
            stable,
            item: RawContent::History(item),
        });
    }

    // A new tool call belongs after any compaction that preceded this request.
    let trailing_compactions = if preparing.is_some() {
        Vec::new()
    } else {
        result.split_off(last_step_index.map_or(0, |idx| idx + 1))
    };

    if turn.status == TurnStatus::Running && (!working || preparing.is_some()) {
        result.push(RawTimelineRow {
            key: format!("content:{}:typing", turn.turn_id),
            stable: false,
            item: RawContent::Typing(preparing.cloned()),
        });
    }
    if turn.status == TurnStatus::Interrupted {
        result.push(RawTimelineRow {
            key: format!("content:{}:terminal", turn.turn_id),
            stable: true,
            item: RawContent::Terminal {
                status: TerminalStatus::Interrupted,
                text: INTERRUPTED_LABEL.to_owned(),
                at: terminal_at.clone(),
            },
        });
    }
    if turn.status == TurnStatus::Failed
        && !has_error_item(turn, turn.error.as_ref())
        && (turn.error.is_some() || !failure_from_runtime)
    {
        result.push(RawTimelineRow {
            key: format!("content:{}:terminal", turn.turn_id),
            stable: true,
            item: RawContent::Terminal {
                status: TerminalStatus::Failed,
                text: turn
                    .error
                    .as_ref()
                    .map_or_else(|| SESSION_FAILED_LABEL.to_owned(), |e| e.message.clone()),
                at: terminal_at,
            },
        });
    }
    if has_turn_changes {
        result.push(RawTimelineRow {
            key: format!("content:{}:changes", turn.turn_id),
            stable: true,
            item: RawContent::TurnChanges { edits: turn_edits },
        });
    }
    if has_trailing_end_time && let Some(at) = trailing_at {
        result.push(RawTimelineRow {
            key: format!("content:{}:stats", turn.turn_id),
            stable: true,
            item: RawContent::Stats { at },
        });
    }
    result.extend(trailing_compactions);
    result
}

fn group_activity_runs(raw: Vec<RawTimelineRow>) -> Vec<TimelineRow> {
    let mut grouped = Vec::new();
    let mut iter = raw.into_iter().peekable();
    while let Some(first) = iter.next() {
        if !first.item.is_activity() {
            grouped.push(TimelineRow {
                key: first.key,
                stable: first.stable,
                item: first.item.into_timeline_item(),
            });
            continue;
        }
        let group_key = format!("activity:{}", first.key);
        let mut stable = first.stable;
        let mut rows = Vec::new();
        if let Some(item) = first.item.into_activity() {
            rows.push(ActivityRow { key: first.key, item });
        }
        while iter.peek().is_some_and(|next| next.item.is_activity()) {
            let Some(next) = iter.next() else {
                break;
            };
            stable &= next.stable;
            if let Some(item) = next.item.into_activity() {
                rows.push(ActivityRow { key: next.key, item });
            }
        }
        grouped.push(TimelineRow {
            key: group_key,
            stable,
            item: TimelineItem::ActivityGroup { rows },
        });
    }
    grouped
}

fn extract_tool_edit(item: &HistoryItem) -> Option<TurnFileEdit> {
    let HistoryItem::Tool {
        status: ToolStatus::Completed,
        name,
        args,
        result: Some(res),
        ..
    } = item
    else {
        return None;
    };
    if res.is_error || !get_tool_spec(name).is_some_and(|spec| spec.diff_output) {
        return None;
    }
    let path = args
        .as_object()
        .and_then(|obj| obj.get("path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let added = res.diff_stats.map_or(0, |s| s.added);
    let deleted = res.diff_stats.map_or(0, |s| s.deleted);
    let created = res.file_created == Some(true);
    if created || added != 0 || deleted != 0 {
        Some(TurnFileEdit {
            path: path.to_owned(),
            added,
            deleted,
            created,
        })
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKey {
    Ttft,
    Tps,
    Tokens,
    Cache,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMetricItem {
    pub key: MetricKey,
    pub short_label: &'static str,
    pub value: String,
    pub title: &'static str,
}

pub fn session_metrics_items(stats: Option<&SessionModelUsage>) -> Vec<SessionMetricItem> {
    let Some(stats) = stats.filter(|s| s.has_metrics()) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    if stats.ttft_requests > 0 {
        let secs = stats.ttft_ms as f64 / stats.ttft_requests as f64 / 1_000.0;
        items.push(SessionMetricItem {
            key: MetricKey::Ttft,
            short_label: "首字",
            value: format!("{secs:.1}s"),
            title: "平均首 token 时间",
        });
    }
    if stats.decode_ms > 0 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "positive rounded decode rate fits u64"
        )]
        let tps = (stats.decode_tokens as f64 * 1_000.0 / stats.decode_ms as f64).round() as u64;
        items.push(SessionMetricItem {
            key: MetricKey::Tps,
            short_label: "速度",
            value: format!("{tps}/s"),
            title: "平均输出速度 (tok/s)",
        });
    }
    if let Some(tokens) = stats.tokens {
        items.push(SessionMetricItem {
            key: MetricKey::Tokens,
            short_label: "用量",
            value: format_token_count(tokens.total_tokens).to_ascii_lowercase(),
            title: "会话总 token 用量",
        });
        if let Some(cached) = tokens.cached_input_tokens
            && tokens.input_tokens > 0
        {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "clamped cache hit ratio percentage"
            )]
            let pct = ((cached as f64 / tokens.input_tokens as f64) * 100.0).floor().clamp(0.0, 100.0) as u64;
            items.push(SessionMetricItem {
                key: MetricKey::Cache,
                short_label: "缓存",
                value: format!("{pct}%"),
                title: "缓存命中率",
            });
        }
    }
    items
}

pub fn compaction_result_text(status: TurnStatus, message: Option<&str>) -> String {
    if let Some(msg) = message {
        return msg.to_owned();
    }
    match status {
        TurnStatus::Running => COMPACTION_RUNNING.to_owned(),
        TurnStatus::Completed => COMPACTION_UNCHANGED.to_owned(),
        TurnStatus::Interrupted | TurnStatus::Stopped => COMPACTION_UNFINISHED.to_owned(),
        TurnStatus::Failed => COMPACTION_FAILED.to_owned(),
    }
}
