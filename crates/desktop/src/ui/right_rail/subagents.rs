use protocol::{SubagentState, VisibleSubagent};
use rune::{Color, Cursor, El, col, el, row};

use super::{RightRailAction, RightRailUi, disclosure_toggle, hover_tint};
use crate::icons;
use crate::state::execution::SessionView;
use crate::state::{AppStore, PendingAction};
use crate::theme::ThemeTokens;
use crate::ui::primitives::lbl;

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
            let stop = PendingAction::StopSubagent {
                session_id: session.summary.thread_id.clone(),
                agent_id: agent.agent_id.clone(),
            };
            let entry = agent_row(agent, store.is_pending(&stop), tokens, action.clone());
            list = list.child(entry);
            if let Some(err) = store.pending.action_errors.get(&stop.origin()) {
                list = list.child(paragraph(err, tokens.danger_ink));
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
                .grow(1.0)
                .min_w(0.0)
                .min_h(28.0)
                .px(4.0)
                .gap(5.0)
                .cursor(Cursor::Pointer)
                .center_y()
                .on_press(move |s: &mut S| toggle(s, RightRailAction::OpenSubagent(id.clone())))
                .child(title.truncate())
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
