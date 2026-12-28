use super::{
    AnnotationsUi, AppStore, BTreeMap, BackgroundTaskState, CachedTheme, ConvCb, ConvCtx, ConversationAction,
    ConversationUi, EditLens, Pixels, Rc, SessionPhase, TextEdit, render_no_session, render_timeline_row,
};
use crate::icons;
use crate::state::prefs::{SCROLL_ANCHOR_ID, ViewportAnchor};
use crate::theme::{CONVERSATION_MAX_WIDTH, RADIUS_PILL, apply_shadows};
use crate::ui::{DesktopApp, dispatch};
use rune::{Cursor, El, GrowthSpec, ScrollPos, ScrollSpec, Tx, col, el, row};
use rune_kit::{ScrollBar, ScrollBarStyle};
use std::time::Instant;

const ROW_ESTIMATE: f32 = 112.0;

pub(in crate::ui) fn desktop_view(
    app: &DesktopApp,
    theme: &CachedTheme,
    screen_reader: bool,
    rail_space: f32,
) -> El {
    let store = &app.store;
    let cb: ConvCb<DesktopApp> = Rc::new(dispatch::handle_conversation);
    let lens: EditLens<DesktopApp> = Rc::new(|app| &mut app.conversation.inline_edit);
    if store.backend.sync.session.is_none() {
        return render_no_session(store, &theme.tokens, &cb);
    }
    let ctx = desktop_context(app, theme, &cb, &lens);
    let doc = document(&ctx);
    // Screen readers need the full accessibility tree. Old absolute positions
    // need every preceding row measured for this visit.
    let initial = &ctx.ui.initial_anchor;
    let windowed = !screen_reader
        && !matches!(initial, ViewportAnchor::Anchored { anchor_item_id, .. } if anchor_item_id == SCROLL_ANCHOR_ID);
    let doc = if !windowed {
        all_rows(doc, &ctx)
    } else {
        // Continuing deltas keep their keys. A structural refresh bumps the revision.
        let build_cb = Rc::clone(&cb);
        let build_lens = Rc::clone(&lens);
        let doc = doc
            .virtual_rows(
                store.active_timeline().len(),
                ROW_ESTIMATE,
                |app: &DesktopApp, i| app.store.active_timeline()[i].key.as_str().into(),
                move |app: &DesktopApp, i| {
                    let theme = app.cached_theme();
                    let mut ctx = desktop_context(app, &theme, &build_cb, &build_lens);
                    ctx.windowed = true;
                    render_row(&ctx, i)
                },
            )
            .virtual_rows_version(store.timeline_revision());
        // A deep offset can land several rows past an unmeasured message.
        // Give that row room to mount before Rune resolves the exact anchor.
        if let ViewportAnchor::Anchored { anchor_item_id, offset } = initial
            && *offset >= f64::from(ROW_ESTIMATE)
        {
            let key = anchor_item_id.clone();
            #[expect(
                clippy::cast_possible_truncation,
                reason = "only the layout estimate uses f32, the anchor remains f64"
            )]
            let estimate = *offset as f32 + ROW_ESTIMATE;
            doc.virtual_row_estimates(move |app: &DesktopApp, i| {
                (app.store.active_timeline()[i].key == key).then_some(estimate)
            })
            .virtual_row_estimates_version((anchor_item_id, offset.to_bits()))
        } else {
            doc
        }
    };
    let sid = ctx.session_id.to_owned();
    surface(doc, &ctx, rail_space, move |app, pos, tx| save_position(app, &sid, windowed, pos, tx))
}

fn save_position(app: &mut DesktopApp, sid: &str, windowed: bool, pos: ScrollPos, tx: &mut Tx) {
    tx.live_only();
    if app.store.active_session_id() != Some(sid) || app.conversation.pending_restore.is_some() {
        return;
    }
    if at_bottom(pos) {
        app.store.set_viewport_anchor(ViewportAnchor::Following, Instant::now());
    } else if windowed {
        let session_id = sid.to_owned();
        tx.read_anchors(format!("conversation-doc-{sid}"), 1, move |app: &mut DesktopApp, rows, tx| {
            tx.live_only();
            if app.store.active_session_id() == Some(session_id.as_str())
                && let Some(row) = rows.into_iter().next()
            {
                app.store.set_viewport_anchor(
                    ViewportAnchor::Anchored {
                        anchor_item_id: row.key,
                        offset: row.local_offset,
                    },
                    Instant::now(),
                );
            }
        });
    } else {
        app.store.set_viewport_anchor(
            ViewportAnchor::Anchored {
                anchor_item_id: crate::state::prefs::SCROLL_ANCHOR_ID.to_owned(),
                offset: f64::from(pos.offset[1]),
            },
            Instant::now(),
        );
    }
}

fn desktop_context<'a>(
    app: &'a DesktopApp,
    theme: &'a CachedTheme,
    cb: &'a ConvCb<DesktopApp>,
    lens: &'a EditLens<DesktopApp>,
) -> ConvCtx<'a, DesktopApp> {
    context(
        &app.store,
        theme,
        app.reduced_motion.get(),
        &app.conversation,
        &app.annotations,
        app.images.session_pixels_map(),
        cb,
        lens,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat top-level conversation view entry parameters"
)]
pub fn conversation_view<S: 'static>(
    store: &AppStore,
    theme: &CachedTheme,
    reduced_motion: bool,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    session_images: &BTreeMap<(String, String), Pixels>,
    on_action: impl Fn(&mut S, ConversationAction) + Clone + 'static,
    on_inline_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + Clone + 'static,
) -> El {
    let tokens = &theme.tokens;
    let cb: ConvCb<S> = Rc::new(on_action);
    let inline_lens: EditLens<S> = Rc::new(on_inline_edit);
    if store.backend.sync.session.is_none() {
        return render_no_session(store, tokens, &cb);
    }
    let ctx = context(store, theme, reduced_motion, ui, annotations_ui, session_images, &cb, &inline_lens);
    let sid = ctx.session_id.to_owned();
    let cb_scr = Rc::clone(&cb);
    surface(all_rows(document(&ctx), &ctx), &ctx, 0.0, move |s, pos, _| {
        let y = if at_bottom(pos) { 0.0 } else { pos.offset[1] };
        cb_scr(s, ConversationAction::ScrollOffsetChanged { session_id: sid.clone(), y });
    })
}

#[expect(clippy::too_many_arguments, reason = "borrowed row rendering inputs")]
fn context<'a, S: 'static>(
    store: &'a AppStore,
    theme: &'a CachedTheme,
    reduced_motion: bool,
    ui: &'a ConversationUi,
    annotations_ui: &'a AnnotationsUi,
    session_images: &'a BTreeMap<(String, String), Pixels>,
    cb: &'a ConvCb<S>,
    inline_lens: &'a EditLens<S>,
) -> ConvCtx<'a, S> {
    let session = store.backend.sync.session.as_ref().expect("loaded conversation");
    let (session_id, cwd) = (session.summary.thread_id.as_str(), session.summary.cwd.as_str());
    let user_home = store.backend.sync.bootstrap.as_ref().and_then(|b| b.user_home.as_deref());
    let (tasks, annotations) = (store.active_background_tasks(), store.active_annotations());
    let can_edit = session.runtime.phase == SessionPhase::Idle
        && !session.subagents.iter().any(|agent| agent.state.is_active())
        && !tasks.iter().any(|t| matches!(t.state, BackgroundTaskState::Running));
    ConvCtx {
        store,
        theme,
        reduced_motion,
        windowed: false,
        session_id,
        cwd,
        user_home,
        tasks,
        annotations,
        can_edit,
        ui,
        annotations_ui,
        session_images: Some(session_images),
        cb,
        inline_lens: Some(inline_lens),
        timeline: store.active_timeline(),
        revision: store.timeline_revision(),
    }
}

fn document<S: 'static>(ctx: &ConvCtx<'_, S>) -> El {
    let (session_id, ui) = (ctx.session_id, ctx.ui);
    let mut doc = col()
        .key(format!("conversation-doc-{session_id}"))
        .w_full()
        .max_w(CONVERSATION_MAX_WIDTH)
        .min_w(0.0)
        .px(24.0)
        .pt(24.0)
        .pb(24.0)
        .gap(10.0);
    // Rune requires growth for virtual rows and snaps it under reduced motion.
    let mut growth = GrowthSpec::default();
    growth.edge.mask_max = 0.0;
    growth.edge.floor = 0.0;
    growth.edge.clip = false;
    growth.edge.overflow = true;
    doc = doc.growth(growth);
    if ui.session_fade.is_active() {
        doc = doc.opacity(crate::ui::motion::ease_out(f64::from(ui.session_fade.progress())));
    }
    doc
}

fn render_row<S: 'static>(ctx: &ConvCtx<'_, S>, idx: usize) -> El {
    let timeline = ctx.timeline;
    let prev_key = idx.checked_sub(1).map(|i| timeline[i].key.as_str());
    render_timeline_row(&timeline[idx], prev_key, idx == 0, ctx)
}

pub(in crate::ui) fn all_rows<S: 'static>(doc: El, ctx: &ConvCtx<'_, S>) -> El {
    doc.children((0..ctx.timeline.len()).map(|idx| render_row(ctx, idx)))
}

fn at_bottom(pos: ScrollPos) -> bool {
    pos.offset[1] >= (pos.max[1] - 4.0).max(0.0)
}

fn surface<S: 'static>(
    doc: El,
    ctx: &ConvCtx<'_, S>,
    rail_space: f32,
    on_scroll: impl Fn(&mut S, ScrollPos, &mut Tx) + 'static,
) -> El {
    let (ui, tokens, cb) = (ctx.ui, &ctx.theme.tokens, ctx.cb);
    let cb_far = std::rc::Rc::clone(cb);
    let scroll_bar = ScrollBarStyle::from_kit(&ctx.theme.kit)
        .thumb(tokens.scrollbar_thumb)
        .thumb_hover(tokens.scrollbar_thumb_hover)
        .thumb_press(tokens.ink_faint)
        .width(5.0)
        .hover_width(8.0)
        .track_inset(4.0)
        .min_thumb(32.0)
        .always_visible();
    // Pin before the asynchronous submit acknowledgement. Rune detaches on user scroll.
    let scroll = col()
        .key("conversation-scroll")
        .pr(rail_space)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .center_y()
        .scroll(ScrollSpec { stick_bottom: true })
        .on_far_from_bottom(48.0, move |s: &mut S, away: bool| {
            cb_far(s, ConversationAction::SetAwayFromLatest(away));
        })
        .on_scroll_offset_state(on_scroll)
        .child(doc)
        .scroll_bar_styled(scroll_bar);
    let mut surface = col().key("conversation-surface").w_full().grow(1.0).min_w(0.0).child(scroll);
    if ui.away_from_latest {
        let cb_j = Rc::clone(cb);
        let btn = apply_shadows(
            el().key("return-to-latest")
                .size(34.0, 34.0)
                .radius(RADIUS_PILL)
                .fill(tokens.raised)
                .border(0.75, tokens.line)
                .hover_fill(tokens.fill)
                .press_fill(tokens.fill_hover)
                .press_scale(0.94)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("回到最新消息")
                .center()
                .on_press(move |s: &mut S| cb_j(s, ConversationAction::ReturnToLatest))
                .child(icons::arrow_down(16.0, tokens.ink_soft, 1.8)),
            &tokens.shadows.soft,
        );
        surface = surface.child(row().pin(Some(0.0), None, Some(rail_space), Some(12.0)).center().child(btn));
    }
    surface
}
