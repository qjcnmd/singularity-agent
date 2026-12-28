use protocol::{SubagentActivity, SubagentState, VisibleSubagent};
use rune::{Cursor, El, el, row};

use super::cards::typing_dots;
use super::cards::{render_step_texts, running_shimmer_text_colored, step_visual_colors, txt};
use super::live_step::{LiveStep, live_header};
use super::{ConvCtx, ConversationAction};
use crate::model_icons::{find_model_icon, render_model_icon};
use crate::state::AppStore;
use crate::state::models::selected_model;
use crate::state::timeline::ActivityRow;
use crate::theme::ThemeTokens;
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};

pub(super) fn delegated<'a>(rows: &[ActivityRow], store: &'a AppStore) -> Vec<&'a VisibleSubagent> {
    let Some(session) = &store.backend.sync.session else {
        return vec![];
    };
    rows.iter()
        .filter_map(|r| {
            let id = r.delegated_id()?;
            session.subagents.iter().find(|a| a.agent_id == id)
        })
        .collect()
}

pub(super) fn animates(agent: &VisibleSubagent) -> bool {
    agent.state == SubagentState::Running && agent.activity != Some(SubagentActivity::Background)
}

pub(super) fn avatar<S>(agent: &VisibleSubagent, size: f32, ctx: &ConvCtx<'_, S>) -> El {
    model_avatar(agent, size, ctx.store, &ctx.theme.tokens)
}

pub(in crate::ui) fn model_avatar(
    agent: &VisibleSubagent,
    size: f32,
    store: &AppStore,
    tokens: &ThemeTokens,
) -> El {
    let catalog = store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let icon = selected_model(catalog, Some(&agent.selection))
        .and_then(|c| c.model.icon.as_deref())
        .and_then(find_model_icon);
    let ink = tokens.ink;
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

pub(in crate::ui) fn identity_row(
    agent: &VisibleSubagent,
    store: &AppStore,
    tokens: &ThemeTokens,
    time: Option<f32>,
    size: f32,
    hovered: bool,
    paths: Option<(&str, Option<&str>)>,
) -> El {
    let active = agent.state.is_active();
    let (_, base, gleam, _) =
        step_visual_colors(active, agent.state == SubagentState::Failed, hovered, tokens);
    let color = if active || hovered || agent.state == SubagentState::Failed {
        base
    } else {
        tokens.ink_soft
    };
    let name = running_shimmer_text_colored(
        txt(agent.description.clone(), size, 450.0, color),
        active && time.is_some(),
        color,
        gleam,
        time.unwrap_or_default(),
    );
    let identity = row()
        .min_w(0.0)
        .min_h(28.0)
        .center_y()
        .gap(8.0)
        .cursor(Cursor::Pointer)
        .role("button")
        .child(model_avatar(agent, 15.0, store, tokens))
        .child(
            name.max_w(if matches!(agent.state, SubagentState::Completed | SubagentState::Stopped) {
                500.0
            } else {
                240.0
            })
            .min_w(0.0)
            .truncate()
            .help_when_truncated(&agent.description),
        );
    let running = animates(agent);
    let key = &agent.agent_id;
    let reduced_motion = time.is_none();
    let now = time.unwrap_or_default();
    let (color, verb, gleam, arg) =
        step_visual_colors(running, agent.state == SubagentState::Failed, hovered, tokens);
    let step = match &agent.activity {
        Some(SubagentActivity::Tool { name, args }) => Some(LiveStep::Tool(name, args, None)),
        Some(SubagentActivity::Thinking) => Some(LiveStep::Thinking("", None)),
        Some(SubagentActivity::Compacting) => Some(LiveStep::Compaction),
        _ => None,
    };
    let (icon, title, preview) = match agent.state {
        SubagentState::Running => {
            if let Some(step) = step {
                let m = live_header(step, key, color, time, paths);
                (Some(m.icon_el), m.title, m.preview)
            } else if agent.activity == Some(SubagentActivity::Background) {
                (
                    Some(render_activity_icon(ActivityIcon::Command, 14.5, color, !reduced_motion, now)),
                    "后台运行中".into(),
                    None,
                )
            } else {
                (Some(typing_dots(tokens, now, reduced_motion)), String::new(), None)
            }
        }
        SubagentState::Waiting => (None, "等待回复".into(), None),
        SubagentState::Completed | SubagentState::Stopped => (None, String::new(), None),
        SubagentState::Interrupted => (None, "已中断".into(), None),
        SubagentState::Failed => (None, "失败".into(), None),
    };
    let rendered = (!title.is_empty()).then(|| {
        render_step_texts(
            &title,
            preview.as_deref(),
            None,
            None,
            running,
            verb,
            gleam,
            arg,
            size,
            now,
            reduced_motion,
        )
    });
    identity
        .label(format!("{} {}", agent.description, title))
        .children(icon.map(|ic| el().shrink_by(0.0).child(ic)))
        .children(rendered.into_iter().flat_map(|r| std::iter::once(r.title_el).chain(r.preview_el)))
}

pub(super) fn agent_row<S: 'static>(agent: &VisibleSubagent, ctx: &ConvCtx<'_, S>) -> El {
    let tokens = &ctx.theme.tokens;
    let key = format!("open-agent-{}", agent.agent_id);
    let hovered = ctx.ui.hovered_step_key.as_ref() == Some(&key);
    let id = agent.agent_id.clone();
    let cb = std::rc::Rc::clone(ctx.cb);
    let hover = std::rc::Rc::clone(ctx.cb);
    el().w_full().min_w(0.0).child(
        identity_row(
            agent,
            ctx.store,
            tokens,
            (!ctx.reduced_motion).then_some(ctx.ui.anim_time_sec),
            tokens.block_font_size,
            hovered,
            Some((ctx.cwd, ctx.user_home)),
        )
        .key(key.clone())
        .w_fit()
        .max_w_full()
        .px(6.0)
        .on_hover_change(move |s: &mut S, over, _| {
            hover(s, ConversationAction::HoverStep { key: key.clone(), over });
        })
        .on_press(move |s: &mut S| cb(s, ConversationAction::OpenSubagent(id.clone()))),
    )
}
