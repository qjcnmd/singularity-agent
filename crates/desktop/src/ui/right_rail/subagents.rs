use protocol::{SubagentState, VisibleSubagent};
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};

use super::{RightRailAction, RightRailUi, disclosure_toggle};
use crate::icons;
use crate::state::execution::SessionView;
use crate::state::{AppStore, PendingAction};
use crate::theme::ThemeTokens;
use crate::ui::conversation::subagents::identity_row;
use crate::ui::primitives::lbl;

pub(super) fn section<S: 'static>(
    store: &AppStore,
    session: &SessionView,
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    time: Option<f32>,
    action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let toggle = action.clone();
    let open = !ui.subagents_folded;
    let count = session.subagents.len();
    let head = row()
        .w_full()
        .center_y()
        .child(disclosure_toggle("subagent-toggle", "子智能体", open, tokens, move |s| {
            toggle(s, RightRailAction::ToggleSubagents);
        }))
        .gap(4.0)
        .child(lbl(count.to_string(), 11.0, 400.0, 12.0, tokens.ink_faint));
    let mut list = col().w_full().gap(2.0);
    if open {
        let mut rows = col().w_full().gap(2.0);
        for agent in &session.subagents {
            let stop = PendingAction::StopSubagent {
                session_id: session.summary.thread_id.clone(),
                agent_id: agent.agent_id.clone(),
            };
            let entry = agent_row(agent, store, store.is_pending(&stop), time, tokens, action.clone());
            rows = rows.child(entry);
            if let Some(err) = store.pending.action_errors.get(&stop.origin()) {
                rows = rows.child(paragraph(err, tokens.danger_ink));
            }
        }
        list = list.child(
            rows.key(format!("subagent-rows-{}", session.summary.thread_id))
                .scroll(ScrollSpec { stick_bottom: false })
                .max_h(4.0 * 28.0 + 3.0 * 2.0),
        );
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
    store: &AppStore,
    stopping: bool,
    time: Option<f32>,
    tokens: &ThemeTokens,
    action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let id = agent.agent_id.clone();
    let toggle = action.clone();
    let status = match agent.state {
        SubagentState::Waiting => Some(("等待回复", tokens.panel_warn)),
        SubagentState::Failed => Some(("失败", tokens.danger_ink)),
        SubagentState::Interrupted => Some(("已中断", tokens.panel_warn)),
        SubagentState::Stopped => Some(("已停止", tokens.ink_faint)),
        SubagentState::Running | SubagentState::Completed => None,
    };
    let mut entry = row().key(format!("subagent-{}", agent.agent_id)).w_full().min_w(0.0).center_y().child(
        identity_row(agent, store, tokens, time, 12.0, false)
            .grow(1.0)
            .px(4.0)
            .label(agent.description.clone())
            .on_press(move |s: &mut S| toggle(s, RightRailAction::OpenSubagent(id.clone())))
            .children(status.map(|(label, color)| lbl(label, 12.0, 400.0, 16.0, color).shrink_by(0.0))),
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
