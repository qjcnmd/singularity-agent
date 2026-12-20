//! Root native Rune desktop shell assembling all 13 ported UI modules and `AppStore`/`Bridge`.

pub mod annotations;
pub mod composer;
pub mod conversation;
mod conversation_cards;
pub mod diagram_viewer;
pub mod dispatch;
pub mod effort_slider;
pub mod file_panel;
pub mod header;
pub mod model_picker;
pub mod motion;
pub mod right_rail;
pub mod settings;
pub mod settings_tabs;
pub mod sidebar;

use std::time::Instant;

use protocol::{ModelSelection, RedactedModelCatalog};
use rune::{
    Color, Cursor, Cx, El, Key, KeyEvent, TextEdit, TextStyle, Tx, Waker, col, el, row, text, text_input,
};
use rune_kit::{Kit, math};

use crate::bridge::Bridge;
use crate::icons;
use crate::state::{AppStore, LoadStatus, ToastKind};
use crate::theme::{
    HEADER_HEIGHT, RADIUS_LG, RADIUS_MD, RADIUS_XL, ThemeTokens, apply_shadows, build_kit, color_mix_srgb,
};

const APP_TITLE: &str = "Singularity";

use annotations::{AnnotationsUi, selection_toolbar_view};
use composer::{ComposerUi, composer_view};
use conversation::{ConversationUi, conversation_view};
use diagram_viewer::{DiagramViewerUi, diagram_viewer_view};
use file_panel::file_panel_view;
use header::{HeaderUi, header_actions_menu, header_view};
use model_picker::{ModelPickerUi, model_picker_popover, selected_model_row_y};
use right_rail::{RightRailUi, right_rail_view};
use settings::{SettingsUi, settings_modal_view};
use settings_tabs::{confirm_dialog_view, dialog_shell};
use sidebar::{SidebarUi, sidebar_context_menu, sidebar_fixed_toggle, sidebar_resize_handle, sidebar_view};

pub const DEFAULT_WIN_WIDTH: f32 = 1280.0;
pub const DEFAULT_WIN_HEIGHT: f32 = 820.0;
pub const MIN_WIN_WIDTH: f32 = 820.0;
pub const MIN_WIN_HEIGHT: f32 = 540.0;

pub struct RenameDialogState {
    pub session_id: String,
    pub input: TextEdit,
}

pub struct DeleteDialogState {
    pub session_id: String,
    pub title: String,
}

pub struct DesktopApp {
    pub store: AppStore,
    pub bridge: Option<Bridge>,
    pub math: math::Client,
    pub sidebar: SidebarUi,
    pub header: HeaderUi,
    pub composer: ComposerUi,
    pub conversation: ConversationUi,
    pub annotations: AnnotationsUi,
    pub diagram_viewer: DiagramViewerUi,
    pub model_picker: ModelPickerUi,
    pub right_rail: RightRailUi,
    pub file_panel: file_panel::FilePanelUi,
    pub settings: SettingsUi,
    pub rename_dialog: Option<RenameDialogState>,
    pub delete_dialog: Option<DeleteDialogState>,
    pub remove_workspace_dialog: Option<protocol::Workspace>,
    pub dialog_enter: motion::EnterAnim,
    pub last_draft_key: Option<String>,
    pub last_session_id: Option<String>,
    pub last_scroll_to_latest_seq: u64,
    pub pending_copy: Option<String>,
    pub viewport_size: std::cell::Cell<(f32, f32)>,
    pub system_dark: bool,
    pub started_at: Instant,
    pub last_clock: Option<f64>,
    pub ready_reported: bool,
    pub startup_error: Option<String>,
    pub pending_scene_picker_open: bool,
    pub pending_scene_settings_open: bool,
    pub pending_scene_dark: Option<bool>,
    pub pending_scene_rail_open: Option<bool>,
    pub last_selection_rect: std::cell::Cell<Option<[f32; 4]>>,
    pub shutdown_done: bool,
}

impl Default for DesktopApp {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopApp {
    pub fn new() -> Self {
        let system_dark = false;
        Self {
            store: AppStore::new(system_dark, DEFAULT_WIN_WIDTH),
            bridge: None,
            math: math::Client::default(),
            sidebar: SidebarUi::default(),
            header: HeaderUi::default(),
            composer: ComposerUi::default(),
            conversation: ConversationUi::default(),
            annotations: AnnotationsUi::default(),
            diagram_viewer: DiagramViewerUi::default(),
            model_picker: ModelPickerUi::default(),
            right_rail: RightRailUi::default(),
            file_panel: file_panel::FilePanelUi::default(),
            settings: SettingsUi::default(),
            rename_dialog: None,
            delete_dialog: None,
            remove_workspace_dialog: None,
            dialog_enter: motion::EnterAnim::settled(motion::DUR_SPRING),
            last_draft_key: None,
            last_session_id: None,
            last_scroll_to_latest_seq: 0,
            pending_copy: None,
            viewport_size: std::cell::Cell::new((DEFAULT_WIN_WIDTH, DEFAULT_WIN_HEIGHT)),
            system_dark,
            started_at: Instant::now(),
            last_clock: None,
            ready_reported: false,
            startup_error: None,
            pending_scene_picker_open: false,
            pending_scene_settings_open: false,
            pending_scene_dark: None,
            pending_scene_rail_open: None,
            last_selection_rect: std::cell::Cell::new(None),
            shutdown_done: false,
        }
    }

    pub fn is_dark(&self) -> bool {
        self.store.prefs.theme.is_dark(self.system_dark)
    }

    pub fn tokens(&self) -> ThemeTokens {
        ThemeTokens::with_font_size(
            self.is_dark(),
            self.store.prefs.accent_color,
            self.store.prefs.message_font_size,
        )
    }

    pub fn model_catalog(&self) -> Option<&RedactedModelCatalog> {
        self.store.sync.bootstrap.as_ref().map(|b| &b.model_catalog)
    }

    pub fn current_selection(&self) -> Option<ModelSelection> {
        self.store.model_selection()
    }

    pub fn shutdown(&mut self) {
        if self.shutdown_done {
            return;
        }
        self.shutdown_done = true;
        if let Some(bridge) = self.bridge.take() {
            self.store.flush_all_persistence(&bridge);
            bridge.shutdown();
        }
    }
}

pub fn setup(app: &mut DesktopApp, wake: Waker) {
    app.math.set_waker(wake.clone());
    match Bridge::from_env(true, Some(wake)) {
        Ok(bridge) => {
            if bridge.is_offline() {
                app.store.load_offline_fixture(Instant::now());
                dispatch::sync_after_state_change(app);
            } else {
                bridge.bootstrap();
            }
            app.bridge = Some(bridge);
        }
        Err(err) => {
            app.store.bootstrap_load = LoadStatus::Error(err.clone());
            app.startup_error = Some(err);
        }
    }
    if let Some(dark) = app.pending_scene_dark.take() {
        app.store.set_theme(
            if dark {
                crate::state::prefs::ThemeMode::Dark
            } else {
                crate::state::prefs::ThemeMode::Light
            },
            app.bridge.as_ref(),
        );
    }
    if app.pending_scene_picker_open {
        app.pending_scene_picker_open = false;
        app.model_picker.snap_open();
        app.composer.model_picker_open = true;
        dispatch::sync_picker_effort(app, true);
    }
    if app.pending_scene_settings_open {
        app.pending_scene_settings_open = false;
        app.store.settings_modal.open = true;
        app.settings.nav_slider.snap(app.settings.active_section.index() as f32 * 34.0);
        app.settings.modal_enter.snap_settled();
        app.settings.pane_enter.snap_settled();
        app.settings.sync_from_store(&app.store);
    }
    if let Some(open) = app.pending_scene_rail_open.take() {
        app.store.prefs.background_open = open;
        app.right_rail.snap_open(open);
    }
}

pub fn poll(app: &mut DesktopApp, clock_sec: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if !app.ready_reported {
        app.ready_reported = true;
        eprintln!("[rune-ready] {} ms", app.started_at.elapsed().as_millis());
        changed = true;
    }

    if let Some(text_to_copy) = app.pending_copy.take() {
        tx.copy(text_to_copy);
    }
    if app.conversation.scroll_to_latest_seq != app.last_scroll_to_latest_seq {
        app.last_scroll_to_latest_seq = app.conversation.scroll_to_latest_seq;
        tx.scroll_to_bottom("conversation-scroll");
    }
    if let Some(req) = app.annotations.jump_request.take() {
        let target_key = match req {
            crate::state::annotations::AnnotationJumpTarget::Sent { message_id, .. } => {
                Some(format!("md-{message_id}"))
            }
            crate::state::annotations::AnnotationJumpTarget::Draft { annotation_id } => app
                .store
                .active_annotations()
                .iter()
                .find(|a| a.id == annotation_id)
                .map(|a| format!("md-{}", a.message_id)),
        };
        if let Some(key) = target_key {
            tx.scroll_into_view(key);
        }
    }

    let now = Instant::now();
    let bridge_changed = if let Some(bridge) = app.bridge.take() {
        let c = app.store.poll_bridge(&bridge, now);
        app.bridge = Some(bridge);
        c
    } else {
        false
    };
    if bridge_changed {
        dispatch::sync_after_state_change(app);
        dispatch::ensure_data_loaded(app);
        changed = true;
    } else if let Some(bridge) = app.bridge.take() {
        let flushed = app.store.flush_due_timers(&bridge, now);
        app.bridge = Some(bridge);
        if flushed {
            changed = true;
        }
    }

    let live_w = app.viewport_size.get().0;
    if (app.store.viewport_width() - live_w).abs() > 0.5 {
        app.store.set_viewport_width(live_w);
    }

    let dt = match app.last_clock {
        Some(prev) if clock_sec >= prev => (clock_sec - prev).min(0.25),
        _ => 0.0,
    };
    app.last_clock = Some(clock_sec);

    let mut animating = false;
    if app.model_picker.is_visible() {
        let sky = app.store.prefs.model_picker_style.resolve_sky(app.is_dark());
        let (provider_id, model_id, row_y, is_max) = {
            let catalog = app.model_catalog();
            let sel = app.current_selection();
            let cur = crate::state::models::selected_model(catalog, sel.as_ref());
            let row_y = selected_model_row_y(catalog, sel.as_ref());
            let is_max = cur.as_ref().is_some_and(|c| {
                let variants =
                    crate::state::models::sort_reasoning_variants(c.model.reasoning_variants.as_deref());
                let selected_idx = c.effort.and_then(|e| variants.iter().position(|v| v == e)).unwrap_or(0);
                app.model_picker.effort.is_max(variants.len(), selected_idx)
            });
            (
                cur.as_ref().map(|c| c.provider.provider_id.clone()),
                cur.as_ref().map(|c| c.model.model_id.clone()),
                row_y,
                is_max,
            )
        };
        if app.model_picker.open {
            dispatch::sync_picker_effort(app, false);
        }
        app.model_picker.sync_chosen(provider_id.as_deref(), model_id.as_deref(), row_y);
        animating |= app.model_picker.tick(dt, sky, is_max);
    }

    if app.model_picker.open && app.model_picker.pending_scroll_selected {
        app.model_picker.pending_scroll_selected = false;
        if let Some(idx) =
            model_picker::selected_model_flat_index(app.model_catalog(), app.current_selection().as_ref())
        {
            tx.scroll_into_view(format!("sg-option-{idx}"));
        }
    }

    let file_panel_open = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
    app.sidebar.sync_session_slider_from_store(&app.store);
    dispatch::sync_right_rail_open(app);
    animating |= app.conversation.tick(&app.store, dt as f32);
    animating |= app.right_rail.tick_for_store(&app.store, dt as f32);
    let composer_busy = matches!(
        crate::state::sync::selected_session_phase(&app.store.sync, app.store.active_session_id()),
        protocol::SessionPhase::Compacting | protocol::SessionPhase::Stopping
    );
    animating |= app.composer.tick_capsule(dt);
    animating |= app.composer.tick_busy(dt, composer_busy);
    animating |= app.sidebar.tick(dt, app.store.prefs.sidebar_collapsed, app.store.prefs.sidebar_width);
    let any_running_session =
        app.store.sync.live_sessions.values().any(|l| l.phase != protocol::SessionPhase::Idle);
    animating |= app.sidebar.tick_effects(dt, any_running_session);
    let header_running =
        crate::state::sync::running_task_count(&app.store.sync.live_sessions, app.store.active_session_id())
            > 0;
    animating |= app.header.tick(dt, header_running);
    animating |= app.file_panel.tick(dt, file_panel_open);
    animating |= app.settings.tick(dt, app.store.settings_modal.open);
    animating |= app.diagram_viewer.tick(dt);
    animating |= app.dialog_enter.tick(dt);
    if animating {
        // Returning `true` from `poll` rebuilds the current frame, while `wake_after(ZERO)`
        // schedules the next display-rate vsync frame so continuous animations glide smoothly.
        tx.wake_after(std::time::Duration::ZERO);
    }
    changed |= animating;
    changed |= app.math.changed();
    changed
}

pub fn on_key(app: &mut DesktopApp, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        if app.rename_dialog.take().is_some()
            || app.delete_dialog.take().is_some()
            || app.remove_workspace_dialog.take().is_some()
        {
            return true;
        }
        if app.diagram_viewer.open {
            app.diagram_viewer.open = false;
            return true;
        }
        if app.model_picker.open {
            app.model_picker.set_open(false);
            app.composer.model_picker_open = false;
            return true;
        }
        if app.sidebar.context_menu.take().is_some() || app.header.menu_open {
            app.header.menu_open = false;
            return true;
        }
        if app.composer.open_capsule.is_some() {
            app.composer.set_capsule_open(None);
            return true;
        }
        if app.store.settings_modal.open {
            app.store.settings_modal.open = false;
            return true;
        }
        if app.annotations.editor.take().is_some() {
            return true;
        }
        if app.right_rail.compact_confirming {
            app.right_rail.compact_confirming = false;
            return true;
        }
        let file_panel_visible = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
        if app.store.prefs.background_open && !file_panel_visible {
            app.store.prefs.background_open = false;
            dispatch::sync_right_rail_open(app);
            app.store.schedule_prefs_save(Instant::now());
            return true;
        }
    }
    if ev.mods.ctrl && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("b")) {
        dispatch::handle_sidebar(app, sidebar::SidebarAction::ToggleCollapse);
        return true;
    }
    if ev.mods.ctrl && matches!(&ev.key, Key::Text(t) if t == ",") {
        dispatch::handle_sidebar(app, sidebar::SidebarAction::OpenSettings);
        return true;
    }
    false
}

pub fn root_view(app: &DesktopApp, cx: &mut Cx<DesktopApp>) -> El {
    let tokens = app.tokens();
    let kit: Kit = build_kit(app.is_dark(), &tokens);
    let win_size = cx.window_size();
    app.viewport_size.set(win_size);
    let selection_rects = cx.selection_rects();
    let file_panel_visible = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
    let right_rail_visible = app.right_rail.is_visible();
    if app.annotations.editor.is_none() {
        app.last_selection_rect.set(selection_rects.first().copied());
    }

    let sidebar_el = sidebar_view(
        &app.store,
        &tokens,
        &kit,
        &app.sidebar,
        dispatch::handle_sidebar,
        |s: &mut DesktopApp| &mut s.sidebar.search,
    );
    let resize_el = sidebar_resize_handle(&app.store, &tokens, &app.sidebar, dispatch::handle_sidebar);

    let header_el = header_view(&app.store, &tokens, &kit, &app.header, dispatch::handle_header);
    let conv_el = conversation_view(
        &app.store,
        &tokens,
        &kit,
        &app.math,
        &app.conversation,
        &app.annotations,
        &selection_rects,
        dispatch::handle_conversation,
        |s: &mut DesktopApp| &mut s.conversation.inline_edit,
        |s: &mut DesktopApp| &mut s.conversation.question_custom_edit,
    );
    let composer_el = composer_view(
        &app.store,
        &tokens,
        &kit,
        &app.composer,
        win_size,
        dispatch::handle_composer,
        |s: &mut DesktopApp| &mut s.composer.input,
    );

    let is_empty_task = app.store.active_session_id().is_none() && app.store.sync.session.is_none();
    let mut center_col = col()
        .key("center-column")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(header_el);
    if is_empty_task {
        center_col = center_col.child(el().grow(1.0)).child(composer_el).child(el().grow(1.25));
    } else {
        center_col = center_col.child(conv_el).child(composer_el);
    }

    let mut shell = row()
        .key("main-shell")
        .w_full()
        .h_full()
        .child(sidebar_el)
        .child(resize_el)
        .child(center_col);

    let file_panel_overlay = win_size.0 < 960.0;
    let clamped_fp_w = if file_panel_overlay {
        app.store.prefs.file_panel_width.min((win_size.0 - 48.0).max(240.0))
    } else {
        app.store.prefs.file_panel_width.min((win_size.0 - 420.0).max(280.0))
    };
    let mut overlay_fp = None;
    if app.file_panel.is_visible(file_panel_visible) {
        let factor = app.file_panel.slide_factor(file_panel_visible);
        let panel = file_panel_view(
            &app.store,
            &tokens,
            &kit,
            &app.file_panel,
            clamped_fp_w,
            dispatch::handle_file_panel,
        );
        let drawer = if factor < 1.0 {
            el().key("file-panel-slide-clip")
                .w(clamped_fp_w * factor.max(0.0))
                .h_full()
                .clip_soft(0.0)
                .child(panel.absolute(0.0, 0.0))
        } else {
            panel
        };
        if file_panel_overlay {
            overlay_fp = Some(apply_shadows(drawer, &tokens.shadows.floating));
        } else {
            shell = shell.child(drawer);
        }
    }

    let mut root = el().key("root").w_full().h_full().fill(tokens.canvas).child(shell);

    if let Some(drawer) = overlay_fp {
        if file_panel_visible {
            root = root.child(
                el().key("file-panel-backdrop")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(Color::BLACK.alpha(if app.is_dark() { 0.48 } else { 0.16 }))
                    .on_press(|s: &mut DesktopApp| s.store.file_panel_hidden = true),
            );
        }
        root = root.child(
            el().key("file-panel-overlay-anchor")
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .child(drawer),
        );
    }

    if app.store.prefs.sidebar_collapsed {
        root = root.child(sidebar_fixed_toggle(&tokens, dispatch::handle_sidebar));
    }

    if right_rail_visible {
        if app.store.prefs.background_open {
            let bd = el()
                .key("right-rail-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_press(|s: &mut DesktopApp| {
                    if s.right_rail.compact_confirming {
                        s.right_rail.compact_confirming = false;
                    } else {
                        s.store.prefs.background_open = false;
                        dispatch::sync_right_rail_open(s);
                        s.store.schedule_prefs_save(Instant::now());
                    }
                });
            root = root.child(bd);
        }
        let (opacity, dx, dy, scale) = app.right_rail.panel_motion();
        let rail_max_w = crate::theme::INSPECTOR_WIDTH.min((win_size.0 - 32.0).max(200.0));
        let rail_max_h = (win_size.1 - 68.0).max(200.0);
        let rail = right_rail_view(
            &app.store,
            &tokens,
            &kit,
            &app.right_rail,
            rail_max_w,
            rail_max_h,
            dispatch::handle_right_rail,
        )
        .origin(1.0, 0.0)
        .scale(scale)
        .opacity(opacity);
        // `background-tasks.css`: position: absolute; top: 52px; right: 16px (HEADER_HEIGHT + 4.0 == 52.0).
        root = root.child(
            el().key("right-rail-anchor")
                .pin(None, Some(HEADER_HEIGHT + 4.0 + dy), Some(16.0 - dx), None)
                .child(rail),
        );
    }

    if app.composer.is_capsule_visible()
        && app.store.active_session_id().is_none()
        && let Some((kind, pop)) =
            composer::capsule_popover_view(&app.store, &tokens, &app.composer, dispatch::handle_composer)
    {
        let (opacity, dy, scale) = app.composer.capsule_motion();
        let pop_w = app.composer.capsule_popover_size.map_or(168.0, |s| s[0]);
        let (left, bottom) = if let Some(r) = app.composer.capsule_rect(kind) {
            let centered = r[0] + r[2] * 0.5 - pop_w * 0.5;
            let l = centered.clamp(8.0, (win_size.0 - pop_w - 8.0).max(8.0));
            let b = (win_size.1 - r[1] + 8.0).max(8.0);
            (l, b)
        } else {
            let sidebar_w = if app.store.prefs.sidebar_collapsed {
                0.0
            } else {
                crate::state::prefs::clamp_sidebar_width(app.store.prefs.sidebar_width)
            };
            (sidebar_w + 34.0, (win_size.1 * 0.5).max(120.0))
        };
        if app.composer.open_capsule.is_some() {
            let bd = el()
                .key("capsule-popover-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_press(|s: &mut DesktopApp| s.composer.set_capsule_open(None));
            root = root.child(bd);
        }
        root = root.child(
            el().key("capsule-popover-anchor")
                .pin(Some(left), None, None, Some((bottom - dy).max(0.0)))
                .child(pop.origin(0.5, 1.0).scale(scale).opacity(opacity)),
        );
    }

    if app.model_picker.is_visible() {
        let sky = app.store.prefs.model_picker_style.resolve_sky(app.is_dark());
        let catalog = app.model_catalog();
        let sel = app.current_selection();
        let disabled = app.store.active_session_id().is_some_and(|_| {
            app.store
                .sync
                .session
                .as_ref()
                .is_some_and(|s| s.runtime.phase != protocol::SessionPhase::Idle)
        });
        let (opacity, dy, scale) = app.model_picker.popover_motion();
        let popover = model_picker_popover(
            catalog,
            sel.as_ref(),
            disabled,
            sky,
            &tokens,
            &app.model_picker,
            |s: &mut DesktopApp| &mut s.model_picker,
            dispatch::handle_model_picker,
        )
        .origin(1.0, 1.0)
        .scale(scale)
        .opacity(opacity);
        if app.model_picker.open {
            let backdrop = el()
                .key("model-picker-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_press(|s: &mut DesktopApp| {
                    s.model_picker.set_open(false);
                    s.composer.model_picker_open = false;
                });
            root = root.child(backdrop);
        }
        // `ModelPicker.tsx`: width = min(measured, innerWidth - 16);
        // left = clamp(rect.right - width, 8, innerWidth - width - 8); bottom = innerHeight - rect.top + 8.
        let pop_w = app.model_picker.popover_size.map_or(crate::theme::MODEL_PICKER_WIDTH, |s| s[0]);
        let width = pop_w.min((win_size.0 - 16.0).max(0.0));
        let (left, bottom) = if let Some(trig) = app.composer.model_trigger_rect {
            let l = (trig[0] + trig[2] - width).clamp(8.0, (win_size.0 - width - 8.0).max(8.0));
            let b = (win_size.1 - trig[1] + 8.0).max(8.0);
            (l, b)
        } else {
            let sidebar_w = if app.store.prefs.sidebar_collapsed {
                0.0
            } else {
                crate::state::prefs::clamp_sidebar_width(app.store.prefs.sidebar_width)
            };
            let main_w = (win_size.0 - sidebar_w).max(400.0);
            let composer_w = (main_w - 48.0).min(crate::theme::CONVERSATION_MAX_WIDTH);
            let right = ((main_w - composer_w) * 0.5 + 14.0).max(8.0);
            let b = if is_empty_task {
                (win_size.1 * 0.42).max(112.0)
            } else {
                106.0
            };
            ((win_size.0 - right - width).max(8.0), b)
        };
        root = root.child(
            el().key("model-picker-anchor")
                .pin(Some(left), None, None, Some((bottom - dy).max(0.0)))
                .child(popover),
        );
    }

    if let Some(toolbar) = selection_toolbar_view(
        &app.store,
        &tokens,
        &kit,
        &app.math,
        &app.annotations,
        win_size,
        &selection_rects,
        dispatch::handle_annotations,
        |s: &mut DesktopApp| &mut s.annotations.comment,
    ) {
        root = root.child(toolbar);
    }

    if let Some(ctx_menu) = sidebar_context_menu(&tokens, &app.sidebar, win_size, dispatch::handle_sidebar) {
        root = root.child(ctx_menu);
    }
    if let Some(h_menu) =
        header_actions_menu(&app.store, &tokens, &app.header, win_size, dispatch::handle_header)
    {
        root = root.child(h_menu);
    }

    if let Some(lightbox) = diagram_viewer_view(
        &app.store,
        &tokens,
        &kit,
        &app.math,
        &app.diagram_viewer,
        win_size,
        &selection_rects,
        dispatch::handle_diagram,
    ) {
        root = root.child(lightbox);
    }

    if app.store.settings_modal.open {
        let modal = settings_modal_view(
            &app.store,
            &tokens,
            &kit,
            &app.settings,
            win_size,
            dispatch::handle_settings,
            |s: &mut DesktopApp| &mut s.settings,
        );
        root = root.child(modal);
    }

    if let Some(dlg) = app.rename_dialog.as_ref() {
        root = root.child(rename_session_dialog(dlg, app.dialog_enter.progress(), win_size, &tokens));
    }
    if let Some(dlg) = app.delete_dialog.as_ref() {
        let msg = format!("删除“{}”？已保存的任务记录将一并删除。", dlg.title);
        root = root.child(confirm_dialog_view(
            "删除任务",
            &msg,
            "删除",
            true,
            false,
            None,
            app.dialog_enter.progress(),
            win_size,
            &tokens,
            |s: &mut DesktopApp| s.delete_dialog = None,
            |s: &mut DesktopApp| {
                if let Some(d) = s.delete_dialog.take()
                    && let Some(bridge) = s.bridge.as_ref()
                {
                    bridge.delete_session(d.session_id);
                }
            },
        ));
    }
    if let Some(ws) = app.remove_workspace_dialog.as_ref() {
        let msg =
            format!("从列表中移除项目“{}”？磁盘文件不会被删除。", crate::state::copy::workspace_name(ws));
        root = root.child(confirm_dialog_view(
            "移除项目",
            &msg,
            "移除",
            true,
            false,
            None,
            app.dialog_enter.progress(),
            win_size,
            &tokens,
            |s: &mut DesktopApp| s.remove_workspace_dialog = None,
            |s: &mut DesktopApp| {
                if let Some(w) = s.remove_workspace_dialog.take()
                    && let Some(bridge) = s.bridge.as_ref()
                {
                    bridge.remove_workspace(w.root);
                }
            },
        ));
    }

    for overlay in status_banner_and_toasts(app, &tokens) {
        root = root.child(overlay);
    }

    root
}

fn rename_session_dialog(
    dlg: &RenameDialogState,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
) -> El {
    let input = text_input(&dlg.input, TextStyle::new(13.5, 400.0).lh(20.0))
        .key("rename-session-input")
        .w_full()
        .h(34.0)
        .px(10.0)
        .radius(RADIUS_MD)
        .fill(tokens.fill_subtle)
        .border(1.0, tokens.line_strong)
        .color(tokens.ink)
        .label("新标题")
        .placeholder("输入新标题", tokens.ink_faint)
        .on_edit(|s: &mut DesktopApp| &mut s.rename_dialog.as_mut().expect("rename dialog open").input);
    let sid = dlg.session_id.clone();
    let body = col().w_full().gap(14.0).child(input).child(
        row()
            .w_full()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(
                el().role("button")
                    .h(30.0)
                    .px(12.0)
                    .radius(RADIUS_MD)
                    .border(1.0, tokens.line)
                    .center()
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut DesktopApp| s.rename_dialog = None)
                    .child(text("取消").font(TextStyle::new(12.5, 500.0)).color(tokens.ink_soft)),
            )
            .child(
                el().role("button")
                    .h(30.0)
                    .px(14.0)
                    .radius(RADIUS_MD)
                    .fill(tokens.accent)
                    .center()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut DesktopApp| {
                        if let Some(d) = s.rename_dialog.take() {
                            let name = d.input.text.trim().to_owned();
                            if !name.is_empty()
                                && let Some(bridge) = s.bridge.as_ref()
                            {
                                bridge.rename_session(sid.clone(), name);
                            }
                        }
                    })
                    .child(text("保存").font(TextStyle::new(12.5, 500.0)).color(Color::WHITE)),
            ),
    );
    dialog_shell(
        "rename-session-dialog",
        380.0,
        "重命名会话",
        enter_progress,
        viewport_size,
        body,
        None,
        tokens,
        |s: &mut DesktopApp| s.rename_dialog = None,
    )
}

fn status_banner_and_toasts(app: &DesktopApp, tokens: &ThemeTokens) -> Vec<El> {
    let mut overlays = Vec::new();
    let danger_bg = color_mix_srgb(tokens.danger, tokens.canvas, 0.12);
    if let LoadStatus::Error(err) = &app.store.bootstrap_load {
        let banner = row()
            .key("bootstrap-error-banner")
            .px(14.0)
            .py(10.0)
            .gap(10.0)
            .radius(RADIUS_XL)
            .fill(danger_bg)
            .border(1.0, tokens.danger.alpha(0.32))
            .center_y()
            .child(icons::help_circle(15.0, tokens.danger, 1.8))
            .child(
                text(format!("{APP_TITLE} 初始化失败：{err}"))
                    .font(TextStyle::new(12.5, 500.0).lh(17.0))
                    .color(tokens.danger_ink)
                    .max_w(480.0)
                    .wrap_anywhere(),
            )
            .child(
                el().role("button")
                    .px(10.0)
                    .h(26.0)
                    .shrink_by(0.0)
                    .radius(RADIUS_MD)
                    .fill(tokens.canvas)
                    .border(1.0, tokens.line)
                    .center()
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut DesktopApp| {
                        if let Some(bridge) = s.bridge.as_ref() {
                            s.store.resync(bridge);
                        }
                    })
                    .child(text("重试").font(TextStyle::new(12.0, 500.0)).color(tokens.ink)),
            );
        overlays.push(
            el().key("overlay-bootstrap-banner")
                .pin(Some(0.0), Some(12.0), Some(0.0), None)
                .child(row().w_full().center().child(apply_shadows(banner, &tokens.shadows.floating))),
        );
    }
    let mut toast_items = Vec::new();
    for toast in app.store.toasts.iter().rev().take(3) {
        let (bg, fg, border) = match toast.kind {
            ToastKind::Error => {
                (Color::srgba_u8(196, 41, 31, 240), Color::WHITE, Color::srgba_u8(196, 41, 31, 240))
            }
            ToastKind::Success => (tokens.canvas, tokens.ink, tokens.line_strong),
            ToastKind::Info => (tokens.canvas, tokens.ink_soft, tokens.line),
        };
        let tid = toast.id;
        let card = row()
            .key(format!("toast-{tid}"))
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .radius(RADIUS_LG)
            .fill(bg)
            .border(1.0, border)
            .center_y()
            .child(
                text(toast.message.clone())
                    .font(TextStyle::new(12.5, 450.0))
                    .color(fg)
                    .max_w(420.0)
                    .wrap_anywhere(),
            )
            .child(
                el().role("button")
                    .size(18.0, 18.0)
                    .shrink_by(0.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut DesktopApp| s.store.dismiss_toast(tid))
                    .child(icons::x(12.0, fg, 1.8)),
            );
        toast_items.push(apply_shadows(card, &tokens.shadows.floating));
    }
    if !toast_items.is_empty() {
        overlays.push(
            col()
                .key("overlay-toasts")
                .pin(Some(0.0), None, Some(0.0), Some(124.0))
                .gap(8.0)
                .children(toast_items.into_iter().map(|item| row().w_full().center().child(item))),
        );
    }
    overlays
}
