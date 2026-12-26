use protocol::{HistoryItem, HistoryMessageRole, SubagentState, ToolStatus, VisibleSubagent};
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};

use super::{RightRailAction, RightRailUi, chevron_glyph, disclosure_toggle, hover_tint};
use crate::icons;
use crate::state::copy::{format_token_count, format_turn_duration};
use crate::state::execution::{SessionView, SubagentDetail};
use crate::state::tool_catalog::{tool_argument, tool_summary};
use crate::state::{AppStore, PendingAction};
use crate::theme::ThemeTokens;
use crate::ui::primitives::{hline, lbl};

pub(super) fn section<S: 'static>(
    store: &AppStore,
    session: &SessionView,
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let toggle = action.clone();
    let open = !ui.subagents_folded;
    let count = session.subagents.len();
    let head = row()
        .w_full()
        .center_y()
        .child(disclosure_toggle("subagent-toggle", "子代理", open, tokens, move |s| {
            toggle(s, RightRailAction::ToggleSubagents);
        }))
        .child(el().grow(1.0))
        .child(lbl(count.to_string(), 11.0, 400.0, 12.0, tokens.ink_faint));
    let mut list = col().w_full().gap(2.0);
    if open {
        for agent in &session.subagents {
            let detail = session.subagent_detail.as_ref().filter(|d| d.agent_id == agent.agent_id);
            let stop = PendingAction::StopSubagent {
                session_id: session.summary.thread_id.clone(),
                agent_id: agent.agent_id.clone(),
            };
            let entry = agent_row(agent, detail.is_some(), store.is_pending(&stop), tokens, action.clone());
            list = list.child(entry);
            if let Some(err) = store.pending.action_errors.get(&stop.origin()) {
                list = list.child(paragraph(err, tokens.danger_ink));
            }
            if let Some(detail) = detail {
                list = list.child(detail_body(agent, detail, tokens, ui, action.clone()));
            }
        }
    }
    col()
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(9.0)
        .gap(4.0)
        .child(head)
        .child(list.key("subagent-list").animated_height_auto(open, crate::ui::motion::disclosure_anim()))
}

fn agent_row<S: 'static>(
    agent: &VisibleSubagent,
    expanded: bool,
    stopping: bool,
    tokens: &ThemeTokens,
    action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let (label, icon) = match agent.state {
        SubagentState::Running => ("运行中", icons::loader_circle(14.0, tokens.accent_ink, 1.8)),
        SubagentState::Waiting => ("等待回复", icons::help_circle(14.0, tokens.panel_warn, 1.8)),
        SubagentState::Completed => ("已完成", icons::step_check_icon(14.0, tokens.positive)),
        SubagentState::Failed => ("失败", icons::circle_alert(14.0, tokens.danger_ink, 1.8)),
        SubagentState::Interrupted => ("中断", icons::circle_alert(14.0, tokens.panel_warn, 1.8)),
        SubagentState::Stopped => ("已停止", icons::stop_square_icon(8.0, tokens.ink_faint)),
    };
    let id = agent.agent_id.clone();
    let toggle = action.clone();
    let title = lbl(agent.description.as_str(), 12.0, 470.0, 16.0, tokens.ink).grow(1.0).min_w(0.0);
    let mut entry = row()
        .key(format!("subagent-{}", agent.agent_id))
        .w_full()
        .min_w(0.0)
        .center_y()
        .radius(7.0)
        .hover_fill(hover_tint(tokens))
        .child(
            row()
                .role("button")
                .expanded(expanded)
                .grow(1.0)
                .min_w(0.0)
                .min_h(28.0)
                .px(4.0)
                .gap(5.0)
                .cursor(Cursor::Pointer)
                .center_y()
                .on_press(move |s: &mut S| toggle(s, RightRailAction::ToggleSubagent(id.clone())))
                .child(chevron_glyph(expanded, 11.5, tokens.ink_faint))
                .child(if expanded {
                    title.wrap_anywhere()
                } else {
                    title.truncate()
                })
                .child(el().size(16.0, 16.0).center().role("img").label(label).child(icon)),
        );
    if agent.state.is_active() {
        let id = agent.agent_id.clone();
        entry = entry.child(
            el().key(format!("stop-agent-{id}"))
                .role("button")
                .label("停止子代理")
                .size(22.0, 22.0)
                .radius(6.0)
                .center()
                .disabled(stopping)
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.danger_soft)
                .on_press(move |s: &mut S| action(s, RightRailAction::StopSubagent(id.clone())))
                .child(icons::stop_square_icon(9.0, tokens.ink_soft)),
        );
    }
    entry
}

fn paragraph(body: &str, color: Color) -> El {
    lbl(body, 11.5, 400.0, 17.0, color).w_full().min_w(0.0).wrap_anywhere().selectable(true)
}

fn detail_body<S: 'static>(
    agent: &VisibleSubagent,
    detail: &SubagentDetail,
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let model = &agent.selection;
    let id = agent.agent_id.as_str();
    let short_id = id.get(id.len().saturating_sub(8)..).unwrap_or(id);
    let mut info = format!("{short_id} · {}/{}", model.provider, model.model);
    if let Some(effort) = &model.reasoning {
        info.push_str(" · ");
        info.push_str(effort);
    }
    if let Some(usage) = agent.usage.as_ref().and_then(|u| u.tokens) {
        info.push_str(" · ");
        info.push_str(&format_token_count(usage.total_tokens));
        info.push_str(" tokens");
    }
    let refresh = action.clone();
    let header = row()
        .w_full()
        .gap(5.0)
        .center_y()
        .child(
            lbl(info, 11.0, 460.0, 15.0, tokens.ink_soft)
                .help(id)
                .min_w(0.0)
                .grow(1.0)
                .wrap_anywhere(),
        )
        .child(
            el().role("button")
                .label("刷新执行记录")
                .size(22.0, 22.0)
                .radius(6.0)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .on_press(move |s: &mut S| refresh(s, RightRailAction::RefreshSubagent))
                .child(icons::refresh_cw(12.0, tokens.ink_soft, 1.8)),
        );
    let mut history = col()
        .key(format!("agent-history-{}", agent.agent_id))
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .max_h(285.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .selection_group(true);
    if let Some(data) = &detail.history {
        match data {
            Err(err) => history = history.child(paragraph(&err.message, tokens.danger_ink)),
            Ok(record) => {
                for turn in &record.turns {
                    for item in &turn.items {
                        history = history.child(history_item(item, tokens, ui, action.clone()));
                    }
                    if let Some(error) = &turn.error
                        && agent.error.as_ref() != Some(&error.message)
                    {
                        history = history.child(paragraph(&error.message, tokens.danger_ink));
                    }
                }
            }
        }
    }
    if let Some(error) = &agent.error {
        history = history.child(paragraph(error, tokens.danger_ink));
    }
    col()
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .pb(6.0)
        .gap(5.0)
        .child(header)
        .child(hline(tokens.line))
        .child(history)
}

fn history_item<S: 'static>(
    item: &HistoryItem,
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    action: impl Fn(&mut S, RightRailAction) + 'static,
) -> El {
    let expanded = ui.subagent_activity.as_deref() == Some(item.id());
    let (title, color, content) = match item {
        HistoryItem::Message { role, text, .. } => {
            let label = match role {
                HistoryMessageRole::Assistant => "子代理",
                HistoryMessageRole::User => "主代理",
            };
            return col()
                .w_full()
                .gap(2.0)
                .child(lbl(label, 11.0, 550.0, 14.0, tokens.ink_faint))
                .child(paragraph(text, tokens.ink));
        }
        HistoryItem::Thinking { text, .. } => {
            ("思考".into(), tokens.ink_faint, expanded.then(|| text.clone()))
        }
        HistoryItem::Compaction { summary, .. } => {
            ("压缩摘要".into(), tokens.ink_soft, expanded.then(|| summary.clone()))
        }
        HistoryItem::CompactionResult { message, .. } => {
            return message.as_deref().map_or_else(el, |msg| paragraph(msg, tokens.ink_soft));
        }
        HistoryItem::Tool { name, args, result, status, .. } => {
            let color = if *status == ToolStatus::Failed {
                tokens.danger_ink
            } else {
                tokens.ink_soft
            };
            let mut title = name.clone();
            if let Some(arg) = tool_argument(name, args).or_else(|| tool_summary(name, args)) {
                title.push_str(" · ");
                title.push_str(&arg);
            }
            let output = expanded.then(|| {
                let mut body = args.to_string();
                if let Some(result) = result {
                    if let Some(ms) = result.duration_ms {
                        body.push_str(" · ");
                        body.push_str(&format_turn_duration(ms));
                    }
                    body.push('\n');
                    body.push_str(&result.output);
                }
                body
            });
            (title, color, output)
        }
    };
    let id = item.id().to_owned();
    let head = row()
        .key(format!("agent-item-{id}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .h(22.0)
        .role("button")
        .expanded(expanded)
        .cursor(Cursor::Pointer)
        .radius(5.0)
        .hover_fill(hover_tint(tokens))
        .on_press(move |s: &mut S| action(s, RightRailAction::ToggleSubagentActivity(id.clone())))
        .child(chevron_glyph(expanded, 10.0, color))
        .child(lbl(title, 11.5, 450.0, 15.0, color).grow(1.0).min_w(0.0).truncate());
    col()
        .w_full()
        .min_w(0.0)
        .child(head)
        .children(content.map(|body| paragraph(&body, tokens.ink_soft)))
}
