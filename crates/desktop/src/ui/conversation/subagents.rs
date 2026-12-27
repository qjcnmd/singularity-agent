use protocol::{BuiltinToolName, HistoryItem, SubagentActivity, SubagentState, VisibleSubagent};
use rune::{Cursor, El, el, row};

use super::cards::{render_step_texts, step_visual_colors, txt};
use super::{ConvCtx, ConversationAction};
use crate::model_icons::{find_model_icon, render_model_icon};
use crate::state::AppStore;
use crate::state::models::selected_model;
use crate::state::timeline::{ActivityRow, ActivityRowItem};
use crate::state::tool_catalog::get_tool_spec;
use crate::state::workspace::display_path;

pub(super) fn delegated<'a>(rows: &[ActivityRow], store: &'a AppStore) -> Vec<&'a VisibleSubagent> {
    let Some(session) = &store.backend.sync.session else {
        return vec![];
    };
    rows.iter()
        .filter_map(|r| {
            let ActivityRowItem::History(h) = &r.item else {
                return None;
            };
            let HistoryItem::Tool { name, result: Some(result), .. } = h.as_ref() else {
                return None;
            };
            if name != BuiltinToolName::Subagent.as_str() || result.is_error {
                return None;
            }
            let id = result.output.trim().strip_prefix("agent_id=")?;
            session.subagents.iter().find(|a| a.agent_id == id)
        })
        .collect()
}

pub(super) fn animates(agent: &VisibleSubagent) -> bool {
    agent.state == SubagentState::Running && agent.activity != Some(SubagentActivity::Background)
}

pub(super) fn avatar<S>(agent: &VisibleSubagent, size: f32, ctx: &ConvCtx<'_, S>) -> El {
    let catalog = ctx.store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let icon = selected_model(catalog, Some(&agent.selection))
        .and_then(|c| c.model.icon.as_deref())
        .and_then(find_model_icon);
    let ink = ctx.theme.tokens.ink;
    el().size(size, size)
        .shrink_by(0.0)
        .help(agent.selection.model.clone())
        .child(icon.map_or_else(
            || {
                txt(
                    agent.selection.model.chars().take(1).collect::<String>().to_uppercase(),
                    size * 0.8,
                    500.0,
                    ink,
                )
            },
            |spec| render_model_icon(spec, size, ink),
        ))
}

pub(super) fn agent_row<S: 'static>(agent: &VisibleSubagent, ctx: &ConvCtx<'_, S>) -> El {
    let tokens = &ctx.theme.tokens;
    let running = animates(agent);
    let (title, preview) = match agent.state {
        SubagentState::Running => match &agent.activity {
            Some(SubagentActivity::Tool { name, args }) => (
                get_tool_spec(name).and_then(|s| s.title).unwrap_or(name.as_str()),
                args["path"]
                    .as_str()
                    .map(|p| display_path(p, ctx.cwd, ctx.user_home))
                    .or_else(|| args["description"].as_str().map(str::to_owned)),
            ),
            Some(SubagentActivity::Thinking) => ("思考中", None),
            Some(SubagentActivity::Compacting) => ("压缩上下文", None),
            Some(SubagentActivity::Responding) => ("正在生成", None),
            Some(SubagentActivity::Background) => ("后台运行中", None),
            None => ("运行中", None),
        },
        SubagentState::Waiting => ("等待回复", None),
        SubagentState::Completed => ("已完成", None),
        SubagentState::Stopped => ("已停止", None),
        SubagentState::Interrupted => ("已中断", None),
        SubagentState::Failed => ("失败", None),
    };
    let key = format!("open-agent-{}", agent.agent_id);
    let hovered = ctx.ui.hovered_step_key.as_ref() == Some(&key);
    let (_, verb, gleam, arg) =
        step_visual_colors(running, agent.state == SubagentState::Failed, hovered, tokens);
    let size = tokens.block_font_size;
    let rendered = (agent.state != SubagentState::Completed).then(|| {
        render_step_texts(
            title,
            preview.as_deref(),
            None,
            None,
            running,
            verb,
            gleam,
            arg,
            size,
            ctx.ui.anim_time_sec,
            ctx.reduced_motion,
        )
    });
    let id = agent.agent_id.clone();
    let cb = std::rc::Rc::clone(ctx.cb);
    let hover = std::rc::Rc::clone(ctx.cb);
    el().w_full().min_w(0.0).pl(22.5).child(
        row()
            .key(key.clone())
            .w_fit()
            .max_w_full()
            .min_w(0.0)
            .min_h(28.0)
            .center_y()
            .gap(8.0)
            .px(6.0)
            .cursor(Cursor::Pointer)
            .on_hover_change(move |s: &mut S, over, _| {
                hover(s, ConversationAction::HoverStep { key: key.clone(), over });
            })
            .role("button")
            .label(format!("{} {}", agent.description, title))
            .on_press(move |s: &mut S| cb(s, ConversationAction::OpenSubagent(id.clone())))
            .child(avatar(agent, 15.0, ctx))
            .child(
                txt(
                    agent.description.clone(),
                    size,
                    450.0,
                    if hovered { tokens.ink } else { tokens.ink_soft },
                )
                .max_w(if agent.state == SubagentState::Completed {
                    500.0
                } else {
                    240.0
                })
                .min_w(0.0)
                .truncate()
                .help(agent.description.clone()),
            )
            .children(rendered.into_iter().flat_map(|r| std::iter::once(r.title_el).chain(r.preview_el))),
    )
}
