use super::ConvCtx;
use super::cards::tool_step_icon;
use super::thinking::thinking_tail_preview;
use super::tool_cards::read_line_range_suffix;
use crate::state::activity::tool_state;
use crate::state::copy::COMPACTION_RUNNING;
use crate::state::timeline::{ActivityRow, ActivityRowItem};
use crate::state::tool_catalog::{get_tool_spec, tool_argument, tool_step_summary};
use crate::state::workspace::display_path;
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};
use protocol::{HistoryItem, TurnStatus};
use rune::{Color, El};
pub(super) struct LiveHeaderMirror {
    pub(super) source_key: String,
    pub(super) icon_el: El,
    pub(super) title: String,
    pub(super) preview: Option<String>,
    pub(super) ticker: Option<f32>,
}

pub(super) fn latest_running_header_mirror<S: 'static>(
    rows: &[ActivityRow],
    icon_color: Color,
    ctx: &ConvCtx<'_, S>,
) -> Option<LiveHeaderMirror> {
    let time_sec = ctx.ui.anim_time_sec;
    let anim_running = !ctx.reduced_motion;
    if let Some(row) = rows.last()
        && let ActivityRowItem::Typing(Some(progress)) = &row.item
    {
        let spec = get_tool_spec(&progress.name);
        let title = spec
            .and_then(|s| s.title)
            .map_or_else(|| "正在生成工具参数".to_owned(), |title| format!("准备{title}"));
        return Some(LiveHeaderMirror {
            source_key: row.key.clone(),
            icon_el: tool_step_icon(spec.map(|s| s.icon), 14.5, icon_color, anim_running, time_sec),
            title,
            preview: Some(super::tool_cards::preparation_preview(
                progress,
                spec.is_some_and(|s| s.file_arg),
                ctx,
            )),
            ticker: None,
        });
    }
    let is_item_running = |h: &HistoryItem| -> bool {
        match h {
            HistoryItem::Thinking { status, .. } | HistoryItem::CompactionResult { status, .. } => {
                *status == TurnStatus::Running
            }
            HistoryItem::Tool { name, status, args, result, .. } => {
                tool_state(name, *status, args, result.as_ref(), ctx.tasks).0 == protocol::ToolStatus::Running
            }
            HistoryItem::Compaction { .. } | HistoryItem::Message { .. } => false,
        }
    };

    let (source_key, target) = rows
        .iter()
        .rev()
        .filter_map(|r| match &r.item {
            ActivityRowItem::History(h) => Some((r.key.as_str(), h.as_ref())),
            _ => None,
        })
        .find(|(_, h)| is_item_running(h))
        .or_else(|| {
            rows.iter().rev().find_map(|r| match &r.item {
                ActivityRowItem::History(h) => Some((r.key.as_str(), h.as_ref())),
                _ => None,
            })
        })?;

    let step = match target {
        HistoryItem::Thinking { text, .. } => {
            LiveStep::Thinking(text, Some(ctx.ui.thinking_flow.offset(source_key)))
        }
        HistoryItem::CompactionResult { .. } | HistoryItem::Compaction { .. } => LiveStep::Compaction,
        HistoryItem::Tool { name, args, result, .. } => LiveStep::Tool(name, args, result.as_ref()),
        HistoryItem::Message { .. } => return None,
    };
    Some(live_header(
        step,
        source_key,
        icon_color,
        (!ctx.reduced_motion).then_some(ctx.ui.anim_time_sec),
        Some((ctx.cwd, ctx.user_home)),
    ))
}

#[derive(Clone, Copy)]
pub(super) enum LiveStep<'a> {
    Thinking(&'a str, Option<f32>),
    Compaction,
    Tool(&'a str, &'a serde_json::Value, Option<&'a protocol::ToolResult>),
}

pub(super) fn live_header(
    step: LiveStep<'_>,
    source_key: &str,
    icon_color: Color,
    time: Option<f32>,
    paths: Option<(&str, Option<&str>)>,
) -> LiveHeaderMirror {
    let time_sec = time.unwrap_or_default();
    let anim_running = time.is_some();
    match step {
        LiveStep::Thinking(raw, ticker) => {
            let trimmed = raw.trim();
            let preview = (!trimmed.is_empty()).then(|| thinking_tail_preview(trimmed, 400));
            LiveHeaderMirror {
                source_key: source_key.to_owned(),
                icon_el: render_activity_icon(
                    ActivityIcon::Thinking,
                    14.5,
                    icon_color,
                    anim_running,
                    time_sec,
                ),
                title: "思考中".to_owned(),
                preview,
                ticker,
            }
        }
        LiveStep::Compaction => LiveHeaderMirror {
            source_key: source_key.to_owned(),
            icon_el: render_activity_icon(ActivityIcon::Compaction, 14.5, icon_color, anim_running, time_sec),
            title: COMPACTION_RUNNING.to_owned(),
            preview: None,
            ticker: None,
        },
        LiveStep::Tool(name, args, result) => {
            let spec = get_tool_spec(name);
            let argument = tool_argument(name, args);
            let file_path = spec
                .is_some_and(|s| s.file_arg)
                .then_some(argument.as_deref())
                .flatten()
                .filter(|s| !s.trim().is_empty());
            let title = spec.and_then(|s| s.title).unwrap_or(name).to_owned();
            let mut summary = file_path.map_or_else(
                || tool_step_summary(name, args, argument.as_deref(), result),
                |fp| paths.map_or_else(String::new, |(cwd, home)| display_path(fp, cwd, home)),
            );
            if spec.is_some_and(|s| s.openable_file)
                && let Some(range) = read_line_range_suffix(args, result)
            {
                summary.push_str(&range);
            }
            LiveHeaderMirror {
                source_key: source_key.to_owned(),
                icon_el: tool_step_icon(spec.map(|s| s.icon), 14.5, icon_color, anim_running, time_sec),
                title,
                preview: (paths.is_some() && !summary.is_empty()).then_some(summary),
                ticker: None,
            }
        }
    }
}
