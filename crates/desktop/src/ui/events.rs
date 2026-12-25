use std::time::{Duration, Instant};

use protocol::McpConnectionState;
use rune::{Key, KeyEvent, Tx, Waker, WindowEvent};

use crate::bridge::Bridge;
use crate::state::prefs::{SCROLL_ANCHOR_ID, ViewportAnchor};
use crate::state::timeline::TimelineItem;
use crate::state::{LoadStatus, ToastKind};

use super::DesktopApp;
use super::dispatch;
use super::model_picker;
use super::settings;
use super::sidebar;

pub fn setup(app: &mut DesktopApp, wake: Waker) {
    app.math.set_waker(std::sync::Arc::clone(&wake));
    match Bridge::start(true, Some(wake)) {
        Ok(bridge) => {
            bridge.bootstrap();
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
        dispatch::sync_picker_effort(app, true);
    }
    if app.pending_scene_settings_open {
        app.pending_scene_settings_open = false;
        app.store.settings_modal_open = true;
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

fn update_conversation_scroll(app: &mut DesktopApp, tx: &mut Tx, now: Instant) {
    if app.conversation.scroll_to_latest_seq != app.last_scroll_to_latest_seq {
        app.last_scroll_to_latest_seq = app.conversation.scroll_to_latest_seq;
        tx.scroll_to_bottom("conversation-scroll");
    }
    if app.conversation.pending_restore.is_some()
        && app
            .store
            .sync
            .session
            .as_ref()
            .is_some_and(|s| app.store.active_session_id() == Some(s.summary.thread_id.as_str()))
        && let Some(anchor) = app.conversation.pending_restore.take()
    {
        match anchor {
            ViewportAnchor::Anchored { anchor_item_id, offset } if anchor_item_id == SCROLL_ANCHOR_ID => {
                tx.scroll_to_instant_f64("conversation-scroll", 0.0, offset);
            }
            ViewportAnchor::Anchored { anchor_item_id, offset }
                if app.store.active_timeline().iter().any(|row| row.key == anchor_item_id) =>
            {
                tx.scroll_to_anchor(rune::ScrollAnchor::new(anchor_item_id, offset));
            }
            _ => tx.scroll_to_bottom_instant("conversation-scroll"),
        }
    }
    if let Some(req) = app.annotations.jump_request.take() {
        let message_id = match req {
            crate::state::annotations::AnnotationJumpTarget::Sent { message_id, .. } => Some(message_id),
            crate::state::annotations::AnnotationJumpTarget::Draft { annotation_id } => app
                .store
                .active_annotations()
                .iter()
                .find(|a| a.id == annotation_id)
                .map(|a| a.message_id.clone()),
        };
        if let Some(id) = message_id
            && let Some(row) = app
                .store
                .active_timeline()
                .iter()
                .find(|row| matches!(&row.item, TimelineItem::History(item) if item.id() == id))
        {
            tx.scroll_into_view(row.key.clone());
        }
    }

    if let Some((sid, y)) = app.conversation.pending_scroll_save.take()
        && app.store.active_session_id() == Some(sid.as_str())
    {
        let next = if y > 0.0 {
            ViewportAnchor::Anchored {
                anchor_item_id: SCROLL_ANCHOR_ID.to_owned(),
                offset: f64::from(y),
            }
        } else {
            ViewportAnchor::Following
        };
        app.store.set_viewport_anchor(next, now);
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
    let now = Instant::now();
    if let Some(form) = app.settings.provider_editor.as_mut()
        && form.invalidate_discovery_if_changed(&mut app.store)
    {
        changed = true;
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
    }
    if app.images_deferred_while_minimized && !app.is_window_minimized() {
        app.images_deferred_while_minimized = false;
        dispatch::ensure_data_loaded(app);
        changed = true;
    }
    app.sync_math_awake();

    update_conversation_scroll(app, tx, now);
    // A newly opened changes tab may still be waiting for its file list.
    if let Some(crate::state::workspace::FileTab::Changes { cwd, focus_path, .. }) =
        app.store.file_tabs.active_tab_mut()
        && focus_path.is_some()
        && app.store.workspace_changes.latest_changed_files(cwd).is_some()
        && let Some(path) = focus_path.take()
    {
        tx.scroll_center(format!("diff-file-{path}"));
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
        if app.model_picker.open {
            dispatch::sync_picker_effort(app, false);
        }
        let sel = app.store.model_selection();
        let catalog = app.store.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
        let cur = crate::state::models::selected_model(catalog, sel.as_ref());
        let selected_row = model_picker::selected_model_row(catalog, sel.as_ref());
        if app.model_picker.open && std::mem::take(&mut app.model_picker.pending_scroll_selected) {
            let index = selected_row.map_or(0, |(index, _)| index);
            let key = format!("sg-option-{index}");
            tx.focus_when_shown_in(model_picker::LIST_KEY, &key, false);
            tx.scroll_center_in_instant(model_picker::LIST_KEY, key);
        }
        let is_max = cur.as_ref().is_some_and(|c| {
            let variants =
                crate::state::models::sort_reasoning_variants(c.model.reasoning_variants.as_deref());
            let selected_idx = c.effort.and_then(|e| variants.iter().position(|v| v == e)).unwrap_or(0);
            app.model_picker.effort.is_max(variants.len(), selected_idx)
        });
        app.model_picker.sync_chosen(
            cur.as_ref().map(|c| c.provider.provider_id.as_str()),
            cur.as_ref().map(|c| c.model.model_id.as_str()),
            selected_row.map(|(_, y)| y),
            rm,
        );
        animating |= app.model_picker.tick(dt, sky, is_max, rm);
    }

    app.conversation.copied_key.arm_if_unset(clock_sec, 1.2);
    app.file_panel.copied_key.arm_if_unset(clock_sec, 1.2);
    app.right_rail.copied_key.arm_if_unset(clock_sec, 1.2);
    app.annotations.copied_selection.arm_if_unset(clock_sec, 1.2);
    app.annotations.flash_annotation_id.arm_if_unset(clock_sec, 1.5);
    app.settings.web_search_saved.arm_if_unset(clock_sec, 2.4);

    let file_panel_open = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
    app.sidebar.sync_session_slider_from_store(&app.store);
    dispatch::sync_right_rail_open(app);
    animating |= app.conversation.tick(&app.store, dt as f32, rm);
    let prev_all_done = app.right_rail.last_todos_all_done;
    animating |= app.right_rail.tick_for_store(&app.store, dt as f32, rm);
    if !prev_all_done && app.right_rail.last_todos_all_done && app.right_rail.todo_open {
        app.right_rail.todo_auto_fold_at = Some(clock_sec + 0.30);
    }
    let composer_busy = matches!(
        crate::state::sync::selected_session_phase(&app.store.sync, app.store.active_session_id()),
        protocol::SessionPhase::Compacting | protocol::SessionPhase::Stopping
    );
    animating |= app.composer.tick_capsule(dt, rm);
    animating |= app.composer.tick_busy(dt, composer_busy, rm);
    animating |= app.sidebar.tick(dt, app.store.prefs.sidebar_collapsed, app.store.prefs.sidebar_width, rm);
    let sidebar_visible = !app.store.prefs.sidebar_collapsed || app.sidebar.is_animating();
    let any_running_session = sidebar_visible
        && app.store.sync.live_sessions.values().any(|l| l.phase != protocol::SessionPhase::Idle);
    animating |= app.sidebar.tick_effects(dt, any_running_session, rm);
    let header_running =
        crate::state::sync::running_task_count(&app.store.sync.live_sessions, app.store.active_session_id())
            > 0;
    animating |= app.header.tick(dt, header_running, rm);
    animating |= app.file_panel.tick(dt, file_panel_open, rm);
    animating |= app.settings.tick(dt, app.store.settings_modal_open, rm);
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
    {
        bridge.search_sessions(q, None);
    }

    let mcp_connecting =
        app.store.settings_modal_open && app.settings.active_section == settings::SettingsSection::Mcp && {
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
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.mcp_list(app.store.active_workspace().map(str::to_owned));
            }
        }
    } else {
        app.settings.mcp_poll_next_at = None;
    }

    let has_sessions = sidebar_visible
        && app
            .store
            .sync
            .bootstrap
            .as_ref()
            .is_some_and(|b| b.sessions_by_workspace.values().any(|list| !list.is_empty()));
    if has_sessions {
        if app.next_relative_time_at <= 0.0 {
            app.next_relative_time_at = clock_sec + 60.0;
        } else if clock_sec >= app.next_relative_time_at {
            app.next_relative_time_at = clock_sec + 60.0;
            app.sidebar.now_epoch_secs = Some(sidebar::current_epoch_secs());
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
        if app.bridge.is_some() {
            push(app.store.next_persistence_deadline().map(|due| due.saturating_duration_since(now)));
        }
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
        if app.image_lightbox.is_some() {
            app.close_lightbox();
            return true;
        }
        if app.settings.protocol_picker_open {
            app.settings.protocol_picker_open = false;
            return true;
        }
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
            app.model_picker.set_open(false, app.reduced_motion.get());
            return true;
        }
        if app.sidebar.context_menu.take().is_some() || app.header.menu_open {
            app.header.menu_open = false;
            return true;
        }
        if app.composer.open_capsule.is_some() {
            dispatch::handle_composer(app, super::composer::ComposerAction::CloseCapsulePopover);
            return true;
        }
        if app.store.settings_modal_open {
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

pub fn on_window_event(app: &mut DesktopApp, ev: &WindowEvent, _tx: &mut Tx) -> bool {
    match ev {
        WindowEvent::Resized { width: 0, height: 0 } | WindowEvent::Occluded(true) => {
            app.window_minimized = true;
        }
        WindowEvent::Resized { width, height } if *width > 0 && *height > 0 => {
            app.window_minimized = false;
            if app.images_deferred_while_minimized && !app.is_window_minimized() {
                app.images_deferred_while_minimized = false;
                dispatch::ensure_data_loaded(app);
            }
        }
        WindowEvent::Occluded(false) | WindowEvent::Focused(true) => {
            app.window_minimized = false;
            if app.images_deferred_while_minimized && !app.is_window_minimized() {
                app.images_deferred_while_minimized = false;
                dispatch::ensure_data_loaded(app);
            }
        }
        _ => {}
    }
    false
}

fn trim_app_caches(app: &mut DesktopApp, aggressive: bool) {
    let active_changes_cwd = (!app.store.file_panel_hidden)
        .then(|| app.store.file_tabs.active_tab())
        .flatten()
        .and_then(|tab| match tab {
            crate::state::workspace::FileTab::Changes { cwd, .. } => Some(cwd.clone()),
            crate::state::workspace::FileTab::File { .. } => None,
        });
    let protected_diff_paths: std::collections::BTreeSet<String> = if active_changes_cwd.is_some() {
        app.file_panel
            .expanded_diff_files
            .iter()
            .map(|p| crate::state::workspace::normalize_path(p))
            .collect()
    } else {
        std::collections::BTreeSet::new()
    };
    let evicted_diffs =
        app.store
            .trim_cold_caches(active_changes_cwd.as_deref(), &protected_diff_paths, aggressive);
    let kept_ws_key = active_changes_cwd
        .as_deref()
        .or_else(|| app.store.active_workspace())
        .map(crate::state::workspace::workspace_key);
    app.expanded_diff_files_by_ws.retain(|ws, _| Some(ws.as_str()) == kept_ws_key.as_deref());
    if !evicted_diffs.is_empty() {
        let evicted_set: std::collections::BTreeSet<&str> =
            evicted_diffs.iter().map(String::as_str).collect();
        app.file_panel
            .expanded_diff_files
            .retain(|p| !evicted_set.contains(crate::state::workspace::normalize_path(p).as_str()));
        if let Some(ws_key) = kept_ws_key
            && let Some(set) = app.expanded_diff_files_by_ws.get_mut(&ws_key)
        {
            set.retain(|p| !evicted_set.contains(crate::state::workspace::normalize_path(p).as_str()));
        }
    }
    let active_draft_hashes: std::collections::BTreeSet<u64> = app
        .store
        .input_draft()
        .images
        .iter()
        .map(|img| super::image_content_hash(&img.data_url))
        .collect();
    let active_session = app.store.active_session_id().map(str::to_owned);
    let active_lightbox = app.image_lightbox.as_ref().map(|lb| lb.key.clone());
    app.images.trim_cold(
        active_session.as_deref(),
        &active_draft_hashes,
        active_lightbox.as_ref(),
        aggressive,
    );
    if app.is_window_minimized() {
        if app.images.evict_needs_reload(&mut app.composer, &mut app.image_lightbox)
            || !app.store.reload_image_queue.is_empty()
        {
            app.images_deferred_while_minimized = true;
        }
        app.store.reload_image_queue.clear();
    }
    if !app.may_have_math() && !app.math_resting {
        app.math.rest();
        app.math_resting = true;
    }
    if let Some(bridge) = app.bridge.as_ref() {
        bridge.trim_memory(aggressive);
    }
}

pub fn on_active_trim(app: &mut DesktopApp, _tx: &mut Tx) -> bool {
    let active_draft = app.store.draft_key().map(str::to_owned);
    app.store.drafts.evict_clean_inactive(active_draft.as_deref());
    false
}

pub fn on_rest(app: &mut DesktopApp, _tx: &mut Tx) -> bool {
    trim_app_caches(app, false);
    false
}

pub fn on_memory_warning(app: &mut DesktopApp, _tx: &mut Tx) -> bool {
    trim_app_caches(app, true);
    false
}
