use std::rc::Rc;

use rune::{El, col, el};

use super::FilePanelAction;
use crate::state::AppStore;
use crate::state::copy::format_token_count;
use crate::theme::ThemeTokens;
use crate::ui::CachedTheme;
use crate::ui::conversation::{ConvCb, ConvCtx, ConversationUi, all_rows};
use crate::ui::primitives::lbl;

pub(super) fn toolbar(bar: El, store: &AppStore, agent_id: &str, tokens: &ThemeTokens) -> El {
    let Some(agent) = store
        .backend
        .sync
        .session
        .as_ref()
        .and_then(|s| s.subagents.iter().find(|a| a.agent_id == agent_id))
    else {
        return bar;
    };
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
    bar.child(lbl(info, 12.0, 460.0, 16.0, tokens.ink_soft).help(id).min_w(0.0).grow(1.0).truncate())
}

pub(super) fn history<S: 'static>(
    store: &AppStore,
    agent_id: &str,
    ui: &ConversationUi,
    theme: &CachedTheme,
    reduced_motion: bool,
    action: impl Fn(&mut S, FilePanelAction) + 'static,
) -> El {
    let Some(session) = &store.backend.sync.session else {
        return el();
    };
    let Some(detail) = session.subagent_detail.as_ref().filter(|d| d.agent_id == agent_id) else {
        return el();
    };
    let error = |msg: &str| {
        lbl(msg, 13.0, 400.0, 20.0, theme.tokens.danger_ink)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere()
            .selectable(true)
    };
    let mut history = col().w_full().min_w(0.0).px(16.0).pb(20.0).gap(10.0).selection_group(true);
    let mut agent_error =
        session.subagents.iter().find(|a| a.agent_id == agent_id).and_then(|a| a.error.as_deref());
    match &detail.history {
        Some(Err(err)) => history = history.child(error(&err.message)),
        Some(Ok(record)) => {
            let cb: ConvCb<S> = Rc::new(move |s, a| action(s, FilePanelAction::Subagent(a)));
            let ctx = ConvCtx {
                store,
                theme,
                reduced_motion,
                windowed: false,
                session_id: &record.summary.thread_id,
                cwd: &record.summary.cwd,
                user_home: store.backend.sync.bootstrap.as_ref().and_then(|b| b.user_home.as_deref()),
                tasks: &[],
                annotations: &[],
                can_edit: false,
                ui,
                annotations_ui: &Default::default(),
                session_images: None,
                cb: &cb,
                inline_lens: None,
                timeline: &detail.timeline,
                revision: detail.revision,
            };
            history = all_rows(history, &ctx);
            agent_error = agent_error.filter(|msg| {
                !record.turns.iter().any(|t| t.error.as_ref().is_some_and(|e| e.message == *msg))
            });
        }
        None => {}
    }
    history.children(agent_error.map(error))
}
