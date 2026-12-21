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

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use protocol::{McpConnectionState, ModelSelection, RedactedModelCatalog};
use rune::{
    Color, Cursor, Cx, El, Key, KeyEvent, Pixels, SurfaceFit, TextEdit, TextStyle, Tx, Waker, col, el, row,
    text, text_input,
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

pub struct ImageLightboxState {
    pub key: String,
    pub name: String,
    pub dimensions: Option<(u32, u32)>,
    pub pixels: Option<Pixels>,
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
    pub image_lightbox: Option<ImageLightboxState>,
    pub pending_rename_sid: Option<String>,
    pub pending_delete_sid: Option<String>,
    pub pending_remove_ws: Option<String>,
    pub rename_dialog_error: Option<String>,
    pub delete_dialog_error: Option<String>,
    pub remove_ws_dialog_error: Option<String>,
    pub dialog_enter: motion::EnterAnim,
    pub toast_enter: motion::EnterAnim,
    pub last_toast_id: u64,
    pub last_draft_key: Option<String>,
    pub last_session_id: Option<String>,
    pub last_scroll_to_latest_seq: u64,
    pub last_rewind_ok_seq: u64,
    pub pending_copy: Option<String>,
    pub pending_open_urls: Vec<String>,
    pub pending_branch_switch: Option<(String, String)>,
    pub pending_search_query: Option<(String, f64)>,
    pub session_images_pixels: BTreeMap<String, Pixels>,
    pub pending_decode_keys: BTreeSet<String>,
    pub next_relative_time_at: f64,
    pub reduced_motion: std::cell::Cell<bool>,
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
            image_lightbox: None,
            pending_rename_sid: None,
            pending_delete_sid: None,
            pending_remove_ws: None,
            rename_dialog_error: None,
            delete_dialog_error: None,
            remove_ws_dialog_error: None,
            dialog_enter: motion::EnterAnim::settled(motion::DUR_SPRING),
            toast_enter: motion::EnterAnim::settled(motion::DUR_FADE),
            last_toast_id: 0,
            last_draft_key: None,
            last_session_id: None,
            last_scroll_to_latest_seq: 0,
            last_rewind_ok_seq: 0,
            pending_copy: None,
            pending_open_urls: Vec::new(),
            pending_branch_switch: None,
            pending_search_query: None,
            session_images_pixels: BTreeMap::new(),
            pending_decode_keys: BTreeSet::new(),
            next_relative_time_at: 0.0,
            reduced_motion: std::cell::Cell::new(false),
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

    let rm = app.reduced_motion.get();
    app.model_picker.reduced_motion = rm;
    app.model_picker.effort.reduced_motion = rm;
    app.composer.capsule_reduced_motion = rm;
    app.right_rail.reduced_motion = rm;
    app.settings.reduced_motion = rm;
    app.sidebar.reduced_motion = rm;
    app.file_panel.reduced_motion = rm;
    app.conversation.reduced_motion = rm;

    if let Some(text_to_copy) = app.pending_copy.take() {
        tx.copy(text_to_copy);
    }
    for url in std::mem::take(&mut app.pending_open_urls) {
        if let Err(err) = tx.open_url(&url) {
            app.store.push_toast(ToastKind::Error, format!("无法打开链接：{err}"));
            changed = true;
        }
    }
    if let Some(key) = app.conversation.pending_focus_key.take() {
        tx.focus_when_shown(key, false);
    }
    if app.composer.pending_focus_input {
        app.composer.pending_focus_input = false;
        tx.focus("composer-input", false);
    }
    if app.conversation.scroll_to_latest_seq != app.last_scroll_to_latest_seq {
        app.last_scroll_to_latest_seq = app.conversation.scroll_to_latest_seq;
        tx.scroll_to_bottom("conversation-scroll");
    }
    if let Some(y) = app.conversation.pending_scroll_restore_y.take() {
        tx.scroll_to_y("conversation-scroll", y);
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
    if let Some((sid, y)) = app.conversation.pending_scroll_save.take()
        && app.store.active_session_id() == Some(sid.as_str())
    {
        let next = if y > 0.0 {
            crate::state::prefs::ViewportAnchor::Anchored {
                anchor_item_id: "__scroll__".to_owned(),
                offset: f64::from(y),
            }
        } else {
            crate::state::prefs::ViewportAnchor::Following
        };
        app.store.set_viewport_anchor(next, now);
    }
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

    if app.conversation.copied_key.is_some() && app.conversation.copied_expires_at.is_none() {
        app.conversation.copied_expires_at = Some(clock_sec + 1.2);
    }
    if app.file_panel.copied_key.is_some() && app.file_panel.copied_expires_at.is_none() {
        app.file_panel.copied_expires_at = Some(clock_sec + 1.2);
    }
    if app.right_rail.copied_key.is_some() && app.right_rail.copied_expires_at.is_none() {
        app.right_rail.copied_expires_at = Some(clock_sec + 1.2);
    }
    if app.annotations.copied_selection && app.annotations.copied_selection_expires_at.is_none() {
        app.annotations.copied_selection_expires_at = Some(clock_sec + 1.2);
    }
    if app.annotations.flash_annotation_id.is_some() && app.annotations.flash_expires_at.is_none() {
        app.annotations.flash_expires_at = Some(clock_sec + 1.5);
    }
    if app.settings.web_search_saved && app.settings.web_search_saved_expires_at.is_none() {
        app.settings.web_search_saved_expires_at = Some(clock_sec + 2.4);
    }

    let file_panel_open = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
    app.sidebar.sync_session_slider_from_store(&app.store);
    dispatch::sync_right_rail_open(app);
    animating |= app.conversation.tick(&app.store, dt as f32);
    let prev_all_done = app.right_rail.last_todos_all_done;
    animating |= app.right_rail.tick_for_store(&app.store, dt as f32);
    if !prev_all_done && app.right_rail.last_todos_all_done && app.right_rail.todo_open {
        app.right_rail.todo_auto_fold_at = Some(clock_sec + 0.30);
    }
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
    let newest_toast = app.store.toasts.last().map_or(0, |t| t.id);
    if newest_toast != app.last_toast_id {
        app.last_toast_id = newest_toast;
        if newest_toast != 0 {
            app.toast_enter.restart();
        }
    }
    animating |= app.toast_enter.tick_with_reduced(dt, rm);
    animating |= app.dialog_enter.tick_with_reduced(dt, rm);

    changed |= app.conversation.clear_expired(clock_sec);
    changed |= app.file_panel.clear_expired(clock_sec);
    changed |= app.right_rail.clear_expired(clock_sec);
    changed |= app.annotations.clear_expired(clock_sec);
    changed |= app.settings.clear_expired(clock_sec);

    if let Some((_, due)) = app.pending_search_query.as_ref()
        && clock_sec >= *due
        && let Some((q, _)) = app.pending_search_query.take()
        && let Some(bridge) = app.bridge.as_ref()
        && !bridge.is_offline()
    {
        bridge.search_sessions(q, None);
    }

    let mcp_connecting =
        app.store.settings_modal.open && app.settings.active_section == settings::SettingsSection::Mcp && {
            let ws_key = app.store.active_workspace().map(crate::state::workspace::workspace_key);
            app.store
                .mcp_servers
                .get(&ws_key)
                .or_else(|| app.store.mcp_servers.get(&None))
                .is_some_and(|list| list.iter().any(|s| s.connection == McpConnectionState::Connecting))
        };
    if mcp_connecting {
        let due = app.settings.mcp_poll_next_at.get_or_insert(clock_sec + 1.0);
        if clock_sec >= *due {
            *due = clock_sec + 1.0;
            if let Some(bridge) = app.bridge.as_ref()
                && !bridge.is_offline()
            {
                bridge.mcp_list(app.store.active_workspace().map(str::to_owned));
            }
        }
    } else {
        app.settings.mcp_poll_next_at = None;
    }

    let has_sessions = app
        .store
        .workspaces()
        .iter()
        .any(|w| !app.store.sessions_for_workspace(&w.root).is_empty());
    if has_sessions {
        if app.next_relative_time_at <= 0.0 {
            app.next_relative_time_at = clock_sec + 60.0;
        } else if clock_sec >= app.next_relative_time_at {
            app.next_relative_time_at = clock_sec + 60.0;
            app.sidebar.now_epoch_secs = Some(sidebar::current_epoch_secs());
            app.sidebar.relative_time_tick = app.sidebar.relative_time_tick.wrapping_add(1);
            changed = true;
        }
    } else {
        app.next_relative_time_at = 0.0;
    }

    if animating {
        // Returning `true` from `poll` rebuilds the current frame, while `wake_after(ZERO)`
        // schedules the next display-rate vsync frame so continuous animations glide smoothly.
        tx.wake_after(Duration::ZERO);
    } else {
        let mut min_delay: Option<Duration> = None;
        let mut push = |d: Option<Duration>| {
            if let Some(d) = d {
                min_delay = Some(min_delay.map_or(d, |cur| cur.min(d)));
            }
        };
        push(app.conversation.next_timer_delay(clock_sec));
        push(app.file_panel.next_timer_delay(clock_sec));
        push(app.right_rail.next_timer_delay(clock_sec));
        push(app.annotations.next_timer_delay(clock_sec));
        push(app.settings.next_timer_delay(clock_sec));
        if let Some((_, due)) = app.pending_search_query.as_ref() {
            push(Some(Duration::from_secs_f64((due - clock_sec).max(0.0))));
        }
        if app.next_relative_time_at > 0.0 {
            push(Some(Duration::from_secs_f64((app.next_relative_time_at - clock_sec).max(0.0))));
        }
        if let Some(delay) = min_delay {
            tx.wake_after(delay);
        }
    }
    changed |= animating;
    changed |= app.math.changed();
    changed
}

pub fn on_key(app: &mut DesktopApp, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        if app.image_lightbox.take().is_some() {
            return true;
        }
        if app.settings.protocol_picker_open {
            app.settings.protocol_picker_open = false;
            return true;
        }
        if app.rename_dialog.take().is_some() {
            app.pending_rename_sid = None;
            app.rename_dialog_error = None;
            return true;
        }
        if app.delete_dialog.take().is_some() {
            app.pending_delete_sid = None;
            app.delete_dialog_error = None;
            return true;
        }
        if app.remove_workspace_dialog.take().is_some() {
            app.pending_remove_ws = None;
            app.remove_ws_dialog_error = None;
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
            app.settings.protocol_picker_open = false;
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
        if file_panel_visible {
            app.store.file_panel_hidden = true;
            return true;
        }
        if app.store.prefs.background_open {
            app.store.prefs.background_open = false;
            dispatch::sync_right_rail_open(app);
            app.store.schedule_prefs_save(Instant::now());
            return true;
        }
    }
    if ev.is_command('b') || (ev.mods.ctrl && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("b")))
    {
        dispatch::handle_sidebar(app, sidebar::SidebarAction::ToggleCollapse);
        return true;
    }
    if ev.is_command(',') || (ev.mods.ctrl && matches!(&ev.key, Key::Text(t) if t == ",")) {
        dispatch::handle_sidebar(app, sidebar::SidebarAction::OpenSettings);
        return true;
    }
    if ev.is_command('r') || (ev.mods.ctrl && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("r")))
    {
        dispatch::resync_all(app);
        return true;
    }
    false
}

pub fn root_view(app: &DesktopApp, cx: &mut Cx<DesktopApp>) -> El {
    app.reduced_motion.set(cx.system_reduced_motion());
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
        &app.session_images_pixels,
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

    let shell = row()
        .key("main-shell")
        .w_full()
        .h_full()
        .child(sidebar_el)
        .child(resize_el)
        .child(center_col);

    // Always anchor FilePanel as a right-edge overlay drawer so sliding in/out causes 0 conversation reflow.
    let file_panel_overlay = win_size.0 < 960.0;
    let clamped_fp_w = if file_panel_overlay {
        app.store.prefs.file_panel_width.min((win_size.0 - 48.0).max(240.0))
    } else {
        app.store.prefs.file_panel_width.min((win_size.0 - 420.0).max(280.0))
    };
    let mut root = el().key("root").w_full().h_full().fill(tokens.canvas).child(shell);

    if app.file_panel.is_visible(file_panel_visible) {
        let factor = app.file_panel.slide_factor(file_panel_visible).clamp(0.0, 1.0);
        let panel = file_panel_view(
            &app.store,
            &tokens,
            &kit,
            &app.file_panel,
            clamped_fp_w,
            dispatch::handle_file_panel,
        );
        let drawer = apply_shadows(
            panel
                .offset(clamped_fp_w * (1.0 - factor), 0.0)
                .offset_motion(rune::Spring::NONE)
                .pixel_snap_offset(false),
            &tokens.shadows.floating,
        );
        if file_panel_overlay && file_panel_visible {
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

    if app.store.prefs.sidebar_collapsed && !app.sidebar.is_animating() {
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
        let pop_w = app.composer.capsule_popover_size.map_or(116.0, |s| s[0]);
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
                .on_press(|s: &mut DesktopApp, tx: &mut Tx| {
                    let hit = tx.press_point().and_then(|pt| {
                        s.composer.capsule_rects.iter().find_map(|(k, r)| {
                            let inside = pt.window_x >= r[0]
                                && pt.window_x <= r[0] + r[2]
                                && pt.window_y >= r[1]
                                && pt.window_y <= r[1] + r[3];
                            inside.then_some(*k)
                        })
                    });
                    if let Some(target) = hit {
                        dispatch::handle_composer(s, composer::ComposerAction::ToggleCapsulePopover(target));
                    } else {
                        s.composer.set_capsule_open(None);
                    }
                });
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

    if let Some(lb) = app.image_lightbox.as_ref() {
        root = root.child(image_lightbox_view(lb, app.dialog_enter.progress(), win_size, &tokens));
    }

    if let Some(dlg) = app.rename_dialog.as_ref() {
        let pending = app.pending_rename_sid.as_deref() == Some(dlg.session_id.as_str());
        root = root.child(rename_session_dialog(
            dlg,
            pending,
            app.rename_dialog_error.as_deref(),
            app.dialog_enter.progress(),
            win_size,
            &tokens,
        ));
    }
    if let Some(dlg) = app.delete_dialog.as_ref() {
        let pending = app.pending_delete_sid.as_deref() == Some(dlg.session_id.as_str());
        let msg = format!("删除“{}”？已保存的任务记录将一并删除。", dlg.title);
        root = root.child(confirm_dialog_view(
            "删除任务",
            &msg,
            "删除",
            true,
            pending,
            app.delete_dialog_error.as_deref(),
            app.dialog_enter.progress(),
            win_size,
            &tokens,
            |s: &mut DesktopApp| {
                s.delete_dialog = None;
                s.pending_delete_sid = None;
                s.delete_dialog_error = None;
            },
            |s: &mut DesktopApp| {
                if let Some(d) = s.delete_dialog.as_ref()
                    && s.pending_delete_sid.is_none()
                    && let Some(bridge) = s.bridge.as_ref()
                {
                    let sid = d.session_id.clone();
                    s.pending_delete_sid = Some(sid.clone());
                    s.delete_dialog_error = None;
                    s.store.begin_pending("session.delete", &crate::state::origin_delete_session(&sid));
                    bridge.delete_session(sid);
                }
            },
        ));
    }
    if let Some(ws) = app.remove_workspace_dialog.as_ref() {
        let pending = app.pending_remove_ws.as_deref() == Some(ws.root.as_str());
        let msg =
            format!("从列表中移除项目“{}”？磁盘文件不会被删除。", crate::state::copy::workspace_name(ws));
        root = root.child(confirm_dialog_view(
            "移除项目",
            &msg,
            "移除",
            true,
            pending,
            app.remove_ws_dialog_error.as_deref(),
            app.dialog_enter.progress(),
            win_size,
            &tokens,
            |s: &mut DesktopApp| {
                s.remove_workspace_dialog = None;
                s.pending_remove_ws = None;
                s.remove_ws_dialog_error = None;
            },
            |s: &mut DesktopApp| {
                if let Some(w) = s.remove_workspace_dialog.as_ref()
                    && s.pending_remove_ws.is_none()
                    && let Some(bridge) = s.bridge.as_ref()
                {
                    let root = w.root.clone();
                    s.pending_remove_ws = Some(root.clone());
                    s.remove_ws_dialog_error = None;
                    s.store.begin_pending("workspace.remove", &crate::state::origin_remove_workspace(&root));
                    bridge.remove_workspace(root);
                }
            },
        ));
    }

    for overlay in status_banner_and_toasts(app, &tokens) {
        root = root.child(overlay);
    }

    root
}

fn image_lightbox_view(
    lb: &ImageLightboxState,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
) -> El {
    let max_w = (viewport_size.0 - 96.0).max(240.0);
    let max_h = (viewport_size.1 - 140.0).max(200.0);
    let content = if let Some(px) = lb.pixels.as_ref() {
        el().key("image-lightbox-img")
            .max_w(max_w)
            .max_h(max_h)
            .size(max_w.min(960.0), max_h.min(680.0))
            .pixels_fit(px, SurfaceFit::Fit)
    } else {
        el().key("image-lightbox-loading")
            .px(24.0)
            .py(24.0)
            .center()
            .child(text("图片加载中…").font(TextStyle::new(13.0, 400.0)).color(Color::WHITE.alpha(0.8)))
    };
    let meta = match lb.dimensions {
        Some((w, h)) => format!("{} ({w}×{h})", lb.name),
        None => lb.name.clone(),
    };
    let header = row()
        .w_full()
        .h(44.0)
        .px(16.0)
        .center_y()
        .child(text(meta).font(TextStyle::new(13.0, 500.0)).color(Color::WHITE).max_w(max_w).truncate())
        .child(el().grow(1.0))
        .child(
            el().role("button")
                .label("关闭")
                .size(30.0, 30.0)
                .radius(RADIUS_MD)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(Color::WHITE.alpha(0.14))
                .on_press(|s: &mut DesktopApp| s.image_lightbox = None)
                .child(icons::x(16.0, Color::WHITE, 1.8)),
        );
    let card = motion::apply_modal_enter(col().gap(10.0).center().child(content), enter_progress);
    let _ = tokens;
    el().key("image-lightbox-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.82 * motion::backdrop_alpha(enter_progress)))
        .on_press(|s: &mut DesktopApp| s.image_lightbox = None)
        .child(col().w_full().h_full().child(header).child(el().grow(1.0).w_full().center().child(card)))
}

fn submit_rename_dialog(s: &mut DesktopApp) {
    if s.pending_rename_sid.is_some() {
        return;
    }
    let Some(d) = s.rename_dialog.as_ref() else {
        return;
    };
    let name = d.input.text.trim().to_owned();
    if name.is_empty() {
        s.rename_dialog_error = Some("标题不能为空。".to_owned());
        return;
    }
    let sid = d.session_id.clone();
    if let Some(bridge) = s.bridge.as_ref() {
        s.pending_rename_sid = Some(sid.clone());
        s.rename_dialog_error = None;
        s.store.begin_pending("session.rename", &crate::state::origin_rename_session(&sid));
        bridge.rename_session(sid, name);
    }
}

fn rename_session_dialog(
    dlg: &RenameDialogState,
    pending: bool,
    error: Option<&str>,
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
        .on_edit(|s: &mut DesktopApp| &mut s.rename_dialog.as_mut().expect("rename dialog open").input)
        .on_key(|s: &mut DesktopApp, ev, _tx| {
            if ev.key == Key::Enter
                && !ev.mods.shift
                && s.rename_dialog.as_ref().is_some_and(|d| d.input.preedit().is_none())
            {
                submit_rename_dialog(s);
                return true;
            }
            false
        });
    let mut body = col().w_full().gap(10.0).child(input);
    if let Some(err) = error {
        body = body.child(text(err).font(TextStyle::new(12.5, 400.0).lh(17.0)).color(tokens.danger_ink));
    }
    body = body.child(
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
                    .cursor(if pending { Cursor::Default } else { Cursor::Pointer })
                    .on_press(|s: &mut DesktopApp| {
                        s.rename_dialog = None;
                        s.pending_rename_sid = None;
                        s.rename_dialog_error = None;
                    })
                    .child(text("取消").font(TextStyle::new(12.5, 500.0)).color(tokens.ink_soft)),
            )
            .child(
                el().role("button")
                    .h(30.0)
                    .px(14.0)
                    .radius(RADIUS_MD)
                    .fill(tokens.accent)
                    .opacity(if pending { 0.65 } else { 1.0 })
                    .center()
                    .cursor(if pending { Cursor::Default } else { Cursor::Pointer })
                    .on_press(|s: &mut DesktopApp| submit_rename_dialog(s))
                    .child(
                        text(if pending { "保存中…" } else { "保存" })
                            .font(TextStyle::new(12.5, 500.0))
                            .color(Color::WHITE),
                    ),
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
        |s: &mut DesktopApp| {
            s.rename_dialog = None;
            s.pending_rename_sid = None;
            s.rename_dialog_error = None;
        },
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
        let card = apply_shadows(card, &tokens.shadows.floating);
        let animated = if tid == app.last_toast_id {
            motion::apply_slide_y_enter(card, app.toast_enter.progress(), 8.0)
        } else {
            card
        };
        toast_items.push(animated);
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
