use std::time::{Duration, Instant};

use protocol::McpConnectionState;
use rune::{Key, KeyEvent, Tx, Waker};

use crate::bridge::Bridge;
use crate::state::{LoadStatus, ToastKind};

use super::DesktopApp;
use super::dispatch;
use super::model_picker::{self, selected_model_row_y};
use super::settings;
use super::sidebar;

pub fn setup(app: &mut DesktopApp, wake: Waker) {
    app.math.set_waker(std::sync::Arc::clone(&wake));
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

#[expect(
    clippy::cognitive_complexity,
    reason = "flat sequential event/action router kept together for readability"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn poll(app: &mut DesktopApp, clock_sec: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if !app.ready_reported {
        app.ready_reported = true;
        tracing::info!(elapsed_ms = app.started_at.elapsed().as_millis(), "[desktop-ready]");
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
            dispatch::handle_settings(app, settings::SettingsAction::Close);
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
