use protocol::{BuiltinToolName, HistoryItem, ToolStatus};

use super::{ActivityRow, ActivityRowItem, RawContent, RawTimelineRow, TimelineItem, TimelineRow};

fn is_agent_control(name: &str) -> bool {
    matches!(
        BuiltinToolName::from_name(name),
        Some(
            BuiltinToolName::SendMessage
                | BuiltinToolName::WaitAgent
                | BuiltinToolName::ListAgents
                | BuiltinToolName::StopAgent
        )
    )
}

fn hidden_control(item: &RawContent) -> bool {
    match item {
        RawContent::Typing(Some(progress)) => is_agent_control(&progress.name),
        RawContent::History(h) => matches!(h.as_ref(), HistoryItem::Tool {
            name, status: ToolStatus::Pending | ToolStatus::Running | ToolStatus::Completed, result, ..
        } if is_agent_control(name) && !result.as_ref().is_some_and(|r| r.is_error)),
        _ => false,
    }
}

impl ActivityRow {
    pub(crate) fn delegated_id(&self) -> Option<&str> {
        let ActivityRowItem::History(h) = &self.item else {
            return None;
        };
        let HistoryItem::Tool {
            name,
            status: ToolStatus::Completed,
            result: Some(result),
            ..
        } = h.as_ref()
        else {
            return None;
        };
        if name != BuiltinToolName::Subagent.as_str() || result.is_error {
            return None;
        }
        result.output.trim().strip_prefix("agent_id=")
    }
}

fn push_group(grouped: &mut Vec<TimelineRow>, rows: Vec<ActivityRow>, stable: bool) {
    if let Some(first) = rows.first() {
        grouped.push(TimelineRow {
            key: format!("activity:{}", first.key),
            stable,
            item: TimelineItem::ActivityGroup { rows },
        });
    }
}

pub(super) fn group_activity_runs(raw: Vec<RawTimelineRow>, main_chat: bool) -> Vec<TimelineRow> {
    let mut grouped = Vec::new();
    let mut stable = true;
    let mut rows = Vec::new();
    for next in raw {
        if main_chat && hidden_control(&next.item) {
            continue;
        }
        if !next.item.is_activity() {
            push_group(&mut grouped, std::mem::take(&mut rows), stable);
            stable = true;
            grouped.push(TimelineRow {
                key: next.key,
                stable: next.stable,
                item: next.item.into_timeline_item(),
            });
            continue;
        }
        if let Some(item) = next.item.into_activity() {
            stable &= next.stable;
            rows.push(ActivityRow { key: next.key, item });
        }
    }
    push_group(&mut grouped, rows, stable);
    grouped
}
