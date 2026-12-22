//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

mod composer;
mod panels;
mod settings;
mod sidebar;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use protocol::HistoryItem;
use rune::{Pixels, TextEdit};

use crate::state::drafts::{InputTriggerKind, filter_file_candidates, filter_skill_candidates};
use crate::state::execution::SessionContext;
use crate::state::workspace::{FileTab, normalize_path, workspace_key};
use crate::state::{origin_delete_session, origin_remove_workspace, origin_rename_session};

use super::annotations::{AnnotationsAction, apply_annotations_action};
use super::composer::{ComposerAction, active_composer_trigger, insert_trigger_candidate};
use super::conversation::QuestionCardEvent;
use super::conversation::{ConversationAction, apply_conversation_action};
use super::diagram_viewer::{DiagramViewerAction, apply_diagram_action};
use super::file_panel::FilePanelAction;
use super::header::HeaderAction;
use super::model_picker::ModelPickerAction;
use super::right_rail::RightRailAction;
use super::settings::{McpTransportKind, SettingsAction, SettingsSection};
use super::sidebar::{SidebarAction, SidebarContextMenu};
use super::{
    DeleteDialogState, DesktopApp, ImageLightboxState, RemoveWorkspaceDialogState, RenameDialogState,
    image_content_hash,
};

const MAX_SESSION_IMAGE_PIXELS: usize = 32;
const MAX_DRAFT_THUMB_PIXELS: usize = 24;
const MAX_LIGHTBOX_PIXELS: usize = 8;

/// Synchronizes ephemeral UI controls (composer draft text, settings fields, candidate lists)
// after bootstrap, session switch, rewind, or failed submit restore.
pub use composer::{
    handle_annotations, handle_composer, handle_conversation, handle_diagram, handle_model_picker,
};
pub(crate) use composer::{rect_close, sync_picker_effort};
pub(crate) use panels::{active_changes_cwd, sync_right_rail_open};
pub use panels::{handle_file_panel, handle_right_rail};
pub use settings::handle_settings;
pub use sidebar::{handle_header, handle_sidebar};

fn insert_lru<K: Ord + Clone, V>(
    map: &mut BTreeMap<K, V>,
    order: &mut Vec<K>,
    key: K,
    value: V,
    limit: usize,
) {
    if let Some(pos) = order.iter().position(|k| k == &key) {
        order.remove(pos);
    } else if map.len() >= limit && !order.is_empty() {
        let oldest = order.remove(0);
        map.remove(&oldest);
    }
    order.push(key.clone());
    map.insert(key, value);
}

fn sync_dialog<T>(
    slot: &mut Option<T>,
    store: &crate::state::AppStore,
    method: &str,
    origin: impl FnOnce(&T) -> String,
    pending: impl Fn(&mut T) -> &mut bool,
    error: impl Fn(&mut T) -> &mut Option<String>,
) {
    let Some(dlg) = slot.as_mut() else {
        return;
    };
    if !*pending(dlg) {
        return;
    }
    let orig = origin(dlg);
    if store.pending_actions.contains(&crate::state::pending_key(method, &orig)) {
        return;
    }
    *pending(dlg) = false;
    if let Some(err) = store.action_errors.get(&orig) {
        *error(dlg) = Some(err.clone());
    } else {
        *slot = None;
    }
}

pub(super) fn sync_active_draft_thumbnails(app: &mut DesktopApp) {
    let active_urls: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    app.composer.decoded_images.retain(|url, _| active_urls.iter().any(|u| u == url));
    for url in active_urls {
        if !app.composer.decoded_images.contains_key(&url) {
            let hash = image_content_hash(&url);
            if let Some(px) = app.draft_thumb_pixels.get(&hash).cloned() {
                app.composer.decoded_images.insert(url, px);
            }
        }
    }
}

pub(super) fn sync_active_workspace_diff_ui(app: &mut DesktopApp) {
    let ws_key = active_changes_cwd(app).map(|cwd| workspace_key(&cwd));
    app.file_panel.diff_errors.clear();
    app.file_panel.inflight_diffs.clear();
    if let Some(ws) = ws_key.as_deref() {
        for ((k_ws, path), err) in &app.diff_errors {
            if k_ws == ws {
                app.file_panel.diff_errors.insert(path.clone(), err.clone());
            }
        }
        for (k_ws, path) in &app.inflight_diffs {
            if k_ws == ws {
                app.file_panel.inflight_diffs.insert(path.clone());
            }
        }
        if app.last_changes_ws_key.as_deref() != Some(ws) {
            app.last_changes_ws_key = Some(ws.to_owned());
            app.file_panel.expanded_diff_files =
                app.expanded_diff_files_by_ws.get(ws).cloned().unwrap_or_default();
        }
    } else {
        app.last_changes_ws_key = None;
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
pub fn sync_after_state_change(app: &mut DesktopApp) {
    let key = app.store.draft_key().map(str::to_owned);
    let draft_text = app.store.input_draft().text.clone();
    let draft_restored = app.store.restore_draft_seq != app.last_restore_draft_seq;
    if draft_restored {
        app.last_restore_draft_seq = app.store.restore_draft_seq;
    }
    if app.last_draft_key != key
        || (draft_text.is_empty() && !app.composer.input.text.is_empty() && !app.store.drafts.is_hydrated())
    {
        app.last_draft_key = key;
        app.composer.input = TextEdit::new(draft_text);
        app.composer.suggestions_open = false;
        app.composer.suggestion_index = 0;
    } else if app.composer.input.text.is_empty()
        && !draft_text.is_empty()
        && (draft_restored || (app.store.drafts.is_hydrated() && !app.store.submission_state().can_submit))
    {
        app.composer.input = TextEdit::new(draft_text);
    }

    let sid = app.store.active_session_id().map(str::to_owned);
    if app.last_session_id != sid {
        app.last_session_id = sid.clone();
        app.right_rail.reset_for_session();
        app.annotations.editor = None;
        app.annotations.selected_text = None;
        app.annotations.selected_message_id = None;
        app.conversation.editing_message_id = None;
        app.conversation.inline_edit_submitting = false;
        app.conversation.inline_edit_error = None;
        app.conversation.pending_scroll_restore_y = sid
            .as_deref()
            .and_then(|id| app.store.prefs.viewport_anchors.get(id))
            .and_then(|a| match a {
                crate::state::prefs::ViewportAnchor::Anchored { anchor_item_id, offset }
                    if anchor_item_id == "__scroll__" && *offset > 0.0 =>
                {
                    Some(*offset as f32)
                }
                _ => None,
            });
    }

    if let Some((target_sid, entry_id)) = app.pending_branch_switch.clone()
        && app.store.active_session_id() == Some(target_sid.as_str())
        && app.store.sync.session.as_ref().is_some_and(|s| s.summary.thread_id == target_sid)
    {
        app.pending_branch_switch = None;
        if let Some(bridge) = app.bridge.as_ref() {
            app.store.switch_branch(target_sid, entry_id, bridge);
        }
    }

    for (key, w, h, rgba) in std::mem::take(&mut app.store.decoded_image_queue) {
        app.pending_decode_keys.remove(&key);
        let px = Pixels::from_rgba(w, h, rgba);
        if let Some(hex) = key.strip_prefix("draft-thumb:") {
            if let Ok(hash) = u64::from_str_radix(hex, 16) {
                insert_lru(
                    &mut app.draft_thumb_pixels,
                    &mut app.draft_thumb_pixels_order,
                    hash,
                    px,
                    MAX_DRAFT_THUMB_PIXELS,
                );
            }
        } else if let Some(sess_key) = key.strip_prefix("sess-inline:") {
            insert_lru(
                &mut app.session_images_pixels,
                &mut app.session_images_pixels_order,
                sess_key.to_owned(),
                px,
                MAX_SESSION_IMAGE_PIXELS,
            );
        } else if key.starts_with("draft-full:") || key.starts_with("sess-full:") {
            if app.image_lightbox.as_ref().is_some_and(|lb| lb.key == key)
                && let Some(lb) = app.image_lightbox.as_mut()
            {
                lb.pixels = Some(px.clone());
            }
            insert_lru(
                &mut app.lightbox_pixels,
                &mut app.lightbox_pixels_order,
                key,
                px,
                MAX_LIGHTBOX_PIXELS,
            );
        }
    }
    sync_active_draft_thumbnails(app);

    if let Some(bootstrap) = app.store.sync.bootstrap.as_ref() {
        let valid_ws_keys: BTreeSet<String> =
            bootstrap.workspaces.iter().map(|w| workspace_key(&w.root)).collect();
        let valid_sessions: BTreeSet<&str> =
            bootstrap.sessions_by_workspace.values().flatten().map(|s| s.thread_id.as_str()).collect();
        app.sidebar.expanded_workspaces.retain(|r| valid_ws_keys.contains(&workspace_key(r)));
        app.inflight_diffs.retain(|(ws, _)| valid_ws_keys.contains(ws));
        app.diff_errors.retain(|(ws, _), _| valid_ws_keys.contains(ws));
        app.expanded_diff_files_by_ws.retain(|ws, _| valid_ws_keys.contains(ws));
        app.session_images_pixels
            .retain(|k, _| k.split_once('\0').is_some_and(|(s, _)| valid_sessions.contains(s)));
        app.session_images_pixels_order
            .retain(|k| k.split_once('\0').is_some_and(|(s, _)| valid_sessions.contains(s)));
    }

    if app.store.last_rewind_ok_seq > app.last_rewind_ok_seq {
        app.last_rewind_ok_seq = app.store.last_rewind_ok_seq;
        app.conversation.inline_edit_submitting = false;
        app.conversation.inline_edit_error = None;
        app.conversation.editing_message_id = None;
        app.conversation.inline_edit = TextEdit::new("");
    }
    if let Some((_rsid, err)) = app.store.last_rewind_error.take() {
        app.conversation.inline_edit_submitting = false;
        app.conversation.inline_edit_error = Some(err);
    }

    refresh_composer_candidates(app);
    app.composer.close_empty_group_popover(&app.store, app.reduced_motion.get());
    sync_picker_effort(app, true);

    if app.store.settings_modal_open {
        app.settings.sync_from_store(&app.store);
        sync_instruction_draft(app);
        if let Some(ws) = settings_workspace(app) {
            let ws_key = workspace_key(&ws);
            if app.store.skills.get(&ws, Instant::now()).is_some() {
                app.settings.skill_loading = false;
                app.settings.skill_error = None;
            } else if let Some(err) = app.store.skills_errors.get(&ws_key) {
                app.settings.skill_loading = false;
                app.settings.skill_error = Some(err.clone());
            }
        }
        let inst_key = app.settings.instructions_target.as_deref().map(workspace_key);
        if let Some(err) = app.store.instructions_errors.get(&inst_key) {
            app.settings.instructions_loading = false;
            app.settings.instructions_saving = false;
            app.settings.instructions_error = Some(err.clone());
        }
    }
    if let Some((pid, models)) = app.store.discovered_models.take()
        && let Some(p) = app.settings.provider_editor.as_mut()
        && p.provider_id.text.trim() == pid
    {
        p.fetching = false;
        p.failure = None;
        if models.is_empty() {
            p.failure = Some("未获取到任何模型。".to_owned());
        } else {
            app.settings.discovered_models = Some(models);
            app.settings.discovered_picked.clear();
            app.settings.sub_dialog_enter.restart();
        }
    }
    if let Some((pid, err)) = app.store.discovered_models_error.take()
        && let Some(p) = app.settings.provider_editor.as_mut()
        && p.provider_id.text.trim() == pid
    {
        p.fetching = false;
        p.failure = Some(err);
    }
    let mut needs_context_refresh = false;
    if app.store.provider_saved_seq > app.settings.last_provider_saved_seq {
        app.settings.last_provider_saved_seq = app.store.provider_saved_seq;
        app.settings.protocol_picker_open = false;
        app.settings.provider_editor = None;
        needs_context_refresh = true;
    }
    if app.store.provider_removed_seq > app.settings.last_provider_removed_seq {
        app.settings.last_provider_removed_seq = app.store.provider_removed_seq;
        app.settings.provider_confirm_remove = None;
        app.settings.provider_editor = None;
        app.settings.protocol_picker_open = false;
        needs_context_refresh = true;
    }
    if app.store.web_search_saved_seq > app.settings.last_web_search_saved_seq {
        app.settings.last_web_search_saved_seq = app.store.web_search_saved_seq;
        app.settings.web_search_saved.set_pending(());
        app.settings.web_search_key = TextEdit::new("");
        app.settings.web_search_clear_key = false;
        needs_context_refresh = true;
    }
    if app.store.mcp_saved_seq > app.settings.last_mcp_saved_seq {
        app.settings.last_mcp_saved_seq = app.store.mcp_saved_seq;
        app.settings.mcp_editor = None;
        app.settings.mcp_error = None;
        needs_context_refresh = true;
    }
    if app.store.instructions_saved_seq > app.settings.last_instructions_saved_seq {
        app.settings.last_instructions_saved_seq = app.store.instructions_saved_seq;
        let current_inst_key = app.settings.instructions_target.as_deref().map(workspace_key);
        if app.store.instructions_saved_target.as_ref() == Some(&current_inst_key) {
            app.settings.instructions_saving = false;
            app.settings.instructions_saved = true;
            app.settings.instructions_saved_timer = 2.4;
        }
        needs_context_refresh = true;
    }
    if needs_context_refresh {
        refresh_context_preview(app);
    }
    if let Some(session) = app.store.sync.session.as_mut()
        && std::mem::take(&mut session.compaction_committed)
    {
        app.right_rail.compact_done = true;
        app.right_rail.compact_done_timer = 1.4;
        app.right_rail.compact_confirming = false;
    }
    // Sync non-optimistic sidebar dialogs (close only when RPC succeeded).
    sync_dialog(
        &mut app.rename_dialog,
        &app.store,
        "session.rename",
        |d| origin_rename_session(&d.session_id),
        |d| &mut d.pending,
        |d| &mut d.error,
    );
    sync_dialog(
        &mut app.delete_dialog,
        &app.store,
        "session.delete",
        |d| origin_delete_session(&d.session_id),
        |d| &mut d.pending,
        |d| &mut d.error,
    );
    sync_dialog(
        &mut app.remove_workspace_dialog,
        &app.store,
        "workspace.remove",
        |d| origin_remove_workspace(&d.workspace.root),
        |d| &mut d.pending,
        |d| &mut d.error,
    );

    for (ws, path, err) in std::mem::take(&mut app.store.failed_diffs) {
        let key = (workspace_key(&ws), normalize_path(&path));
        app.inflight_diffs.remove(&key);
        app.diff_errors.insert(key, err);
    }
    let changes = &app.store.workspace_changes;
    app.inflight_diffs.retain(|(ws, path)| !changes.has_cached_diff_by_key(ws, path));
    app.diff_errors.retain(|(ws, path), _| !changes.has_cached_diff_by_key(ws, path));
    sync_active_workspace_diff_ui(app);

    let open_docs = &app.store.open_documents;
    let failed_docs = &app.store.failed_file_tabs;
    let tabs = &app.store.file_tabs.tabs;
    let open_tab_ids: BTreeSet<String> = tabs.iter().map(|t| t.id().to_owned()).collect();
    app.file_panel.prune_tabs(&open_tab_ids);
    for tab in tabs {
        if let FileTab::File { id, cwd, path, .. } = tab {
            let key = format!("{}\0{}", workspace_key(cwd), normalize_path(path));
            if let Some(err) = failed_docs.get(&key) {
                app.file_panel.loading_tabs.remove(id);
                app.file_panel.tab_errors.insert(id.clone(), err.clone());
            } else if open_docs.contains_key(&key) {
                app.file_panel.loading_tabs.remove(id);
                app.file_panel.tab_errors.remove(id);
            }
        }
    }
    app.file_panel.loading_tabs.retain(|id| {
        tabs.iter().any(|t| match t {
            FileTab::File { id: tid, cwd, path, .. } if tid == id => {
                let key = format!("{}\0{}", workspace_key(cwd), normalize_path(path));
                !open_docs.contains_key(&key) && !failed_docs.contains_key(&key)
            }
            _ => false,
        })
    });
}

pub(super) fn settings_workspace(app: &DesktopApp) -> Option<String> {
    app.store
        .active_workspace()
        .map(str::to_owned)
        .or_else(|| app.store.workspaces().first().map(|w| w.root.clone()))
}

pub(super) fn workspace_changes_version(app: &DesktopApp, ws: &str) -> String {
    let ws_key = workspace_key(ws);
    let mut mutating = 0usize;
    let mut fact_count = 0usize;
    let mut phase = "idle";
    if let Some(session) = app.store.sync.session.as_ref()
        && workspace_key(&session.summary.cwd) == ws_key
    {
        fact_count = session.facts.len();
        phase = match session.runtime.phase {
            protocol::SessionPhase::Idle => "idle",
            protocol::SessionPhase::Running => "running",
            protocol::SessionPhase::Compacting => "compacting",
            protocol::SessionPhase::Stopping => "stopping",
        };
        for turn in &session.facts {
            for item in &turn.items {
                if let HistoryItem::Tool { name, status, .. } = item
                    && *status == protocol::ToolStatus::Completed
                    && crate::state::tool_catalog::is_mutating_tool(name)
                {
                    mutating += 1;
                }
            }
        }
    }
    let bg_sig = app.store.active_background_tasks().len();
    format!("{phase}:{fact_count}:{mutating}:{bg_sig}")
}

/// Revalidates context preview in place for the active workspace without flickering capsules.
pub(super) fn refresh_context_preview(app: &mut DesktopApp) {
    app.store.refresh_context_preview(app.bridge.as_ref());
}

/// Triggers a full resync (`Ctrl+R`, per `docs/decisions.md:17`).
pub fn resync_all(app: &mut DesktopApp) {
    app.store.workspace_changes.clear(None);
    app.store.changes_version_by_ws.clear();
    app.store.context_preview.clear();
    app.store.context_preview_errors.clear();
    app.store.failed_file_tabs.clear();
    app.store.failed_session_images.clear();
    app.store.pending_session_image_reads.clear();
    app.inflight_diffs.clear();
    app.diff_errors.clear();
    app.file_panel.inflight_diffs.clear();
    app.file_panel.diff_errors.clear();
    app.file_panel.tab_errors.clear();
    if let Some(bridge) = app.bridge.as_ref() {
        app.store.resync(bridge);
    }
    ensure_data_loaded(app);
}

/// Ensures active tabs/panels lazily fetch missing backend data (changed files, diffs, files,
/// skills, MCP servers, instructions, context preview, session context, and image thumbnails).
pub fn ensure_data_loaded(app: &mut DesktopApp) {
    if app.bridge.is_none() {
        return;
    }
    ensure_images_and_session_context_loaded(app);
    ensure_active_file_tab_loaded(app);
    ensure_active_workspace_data_loaded(app);
    sync_active_workspace_diff_ui(app);
}

fn ensure_images_and_session_context_loaded(app: &mut DesktopApp) {
    // Decode draft image thumbnails off the UI thread (keyed by compact content hash).
    let draft_images: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    for data_url in draft_images {
        let hash = image_content_hash(&data_url);
        if let Some(px) = app.draft_thumb_pixels.get(&hash).cloned() {
            app.composer.decoded_images.entry(data_url).or_insert(px);
            continue;
        }
        let decode_key = format!("draft-thumb:{hash:016x}");
        if app.pending_decode_keys.insert(decode_key.clone())
            && let Some(bridge) = app.bridge.as_ref()
        {
            bridge.decode_data_url_image_async(decode_key, data_url, 256);
        }
    }

    // Fetch & decode images attached to messages or tool outputs in the active session.
    if let Some(session) = app.store.sync.session.as_mut() {
        let sid = session.summary.thread_id.clone();
        let mut needed_ids = Vec::new();
        for turn in &session.facts {
            for item in &turn.items {
                match item {
                    HistoryItem::Message { images, .. } => {
                        needed_ids.extend(images.iter().map(|img| img.id.clone()));
                    }
                    HistoryItem::Tool { result: Some(res), .. } => {
                        needed_ids.extend(res.images.iter().map(|img| img.id.clone()));
                    }
                    _ => {}
                }
            }
        }
        for img_id in needed_ids {
            let sess_key = format!("{sid}\0{img_id}");
            if app.session_images_pixels.contains_key(&sess_key) {
                continue;
            }
            let img_key = (sid.clone(), img_id.clone());
            if let Some(data_url) = app.store.session_images.get(&img_key).cloned() {
                let decode_key = format!("sess-inline:{sess_key}");
                if app.pending_decode_keys.insert(decode_key.clone())
                    && let Some(bridge) = app.bridge.as_ref()
                {
                    bridge.decode_data_url_image_async(decode_key, data_url, 1024);
                }
            } else if !app.store.failed_session_images.contains(&img_key)
                && app.store.pending_session_image_reads.insert(img_key)
                && let Some(bridge) = app.bridge.as_ref()
            {
                bridge.session_image_read(sid.clone(), img_id);
            }
        }
        if app.store.prefs.background_open
            && app.right_rail.context_open
            && session.runtime.phase == protocol::SessionPhase::Idle
            && session.context == SessionContext::Missing
            && let Some(bridge) = app.bridge.as_ref()
        {
            let request_id = bridge.next_request_id();
            session.context = SessionContext::Loading(request_id);
            bridge.inspect_session_context(sid, request_id);
        }
    }

    // If an open session-image lightbox just received its data_url, trigger crisp 1600px decode.
    if let Some(lb) = app.image_lightbox.as_ref()
        && let Some(sess_key) = lb.key.strip_prefix("sess-full:")
        && !app.lightbox_pixels.contains_key(&lb.key)
        && let Some((sid, img_id)) = sess_key.split_once('\0')
        && let Some(data_url) = app.store.session_images.get(&(sid.to_owned(), img_id.to_owned())).cloned()
        && app.pending_decode_keys.insert(lb.key.clone())
        && let Some(bridge) = app.bridge.as_ref()
    {
        bridge.decode_data_url_image_async(lb.key.clone(), data_url, 1600);
    }
}

fn ensure_active_file_tab_loaded(app: &mut DesktopApp) {
    let Some(tab) = app.store.file_tabs.active_tab().cloned() else {
        return;
    };
    match tab {
        FileTab::Changes { cwd, focus_path, .. } => {
            let ws_key = workspace_key(&cwd);
            if app.store.workspace_changes.latest_changed_files(&cwd).is_none() {
                let seq = app.store.workspace_changes.begin_request();
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.changed_files(cwd.clone(), seq);
                }
            }
            if let Some(path) = focus_path {
                // Consume one-shot focus_path so collapsing the file later never re-expands it.
                if let Some(FileTab::Changes { focus_path: fp, .. }) = app.store.file_tabs.active_tab_mut() {
                    *fp = None;
                }
                let norm_path = normalize_path(&path);
                let expanded_set = app.expanded_diff_files_by_ws.entry(ws_key.clone()).or_default();
                if expanded_set.is_empty() {
                    expanded_set.insert(path.clone());
                    app.file_panel.expanded_diff_files.insert(path.clone());
                }
                let diff_key = (ws_key, norm_path);
                if app.store.workspace_changes.cached_diff(&cwd, &path).is_none()
                    && !app.inflight_diffs.contains(&diff_key)
                    && !app.diff_errors.contains_key(&diff_key)
                {
                    app.inflight_diffs.insert(diff_key);
                    let seq = app.store.workspace_changes.begin_request();
                    if let Some(bridge) = app.bridge.as_ref() {
                        bridge.file_diff(cwd, path, seq);
                    }
                }
            }
        }
        FileTab::File { id, cwd, path, .. } => {
            let norm = normalize_path(&path);
            let doc_key = format!("{}\0{norm}", workspace_key(&cwd));
            if !app.store.open_documents.contains_key(&doc_key)
                && !app.store.failed_file_tabs.contains_key(&doc_key)
                && !app.file_panel.loading_tabs.contains(&id)
            {
                app.file_panel.loading_tabs.insert(id);
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.read_text_file(cwd, norm);
                }
            }
        }
    }
}

fn ensure_active_workspace_data_loaded(app: &mut DesktopApp) {
    let Some(ws) = app.store.active_workspace().map(str::to_owned) else {
        return;
    };
    let ws_key = workspace_key(&ws);
    if (app.store.prefs.background_open || app.store.active_session_id().is_none())
        && !app.store.context_preview.contains_key(&ws_key)
        && !app.store.context_preview_errors.contains_key(&ws_key)
    {
        let seq = app.store.begin_context_preview(&ws);
        if let Some(bridge) = app.bridge.as_ref() {
            bridge.context_preview(ws.clone(), seq);
        }
    }
    let ver = workspace_changes_version(app, &ws);
    let stale = app.store.changes_version_by_ws.get(&ws_key).map(String::as_str) != Some(ver.as_str());
    if stale || app.store.workspace_changes.latest_changed_files(&ws).is_none() {
        app.store.changes_version_by_ws.insert(ws_key.clone(), ver);
        if stale {
            app.inflight_diffs.retain(|(k_ws, _)| k_ws != &ws_key);
            app.diff_errors.retain(|(k_ws, _), _| k_ws != &ws_key);
        }
        let seq = app.store.workspace_changes.begin_request();
        if let Some(bridge) = app.bridge.as_ref() {
            bridge.changed_files(ws.clone(), seq);
        }
        if stale {
            let expanded: Vec<String> = app
                .expanded_diff_files_by_ws
                .get(&ws_key)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            for path in expanded {
                app.inflight_diffs.insert((ws_key.clone(), normalize_path(&path)));
                let dseq = app.store.workspace_changes.begin_request();
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.file_diff(ws.clone(), path, dseq);
                }
            }
        }
    }
}

pub(super) fn refresh_composer_candidates(app: &mut DesktopApp) {
    let Some(trig) = active_composer_trigger(&app.composer) else {
        app.composer.skill_candidates.clear();
        app.composer.file_candidates.clear();
        return;
    };
    let ws = app.store.active_workspace().map(str::to_owned);
    let now = Instant::now();
    match trig.kind {
        InputTriggerKind::Skill => {
            app.composer.file_candidates.clear();
            let catalog = ws.as_deref().and_then(|r| app.store.skills.get(r, now));
            app.composer.skill_candidates = catalog
                .map(|c| filter_skill_candidates(c, &trig.query).into_iter().cloned().collect())
                .unwrap_or_default();
        }
        InputTriggerKind::File => {
            app.composer.skill_candidates.clear();
            let changed: Vec<String> = ws
                .as_deref()
                .and_then(|r| app.store.workspace_changes.latest_changed_files(r))
                .map(|files| files.iter().map(|f| f.path.clone()).collect())
                .unwrap_or_default();
            app.composer.file_candidates =
                filter_file_candidates(&changed, &trig.query).into_iter().map(str::to_owned).collect();
        }
    }
}

pub(super) fn open_settings_section(app: &mut DesktopApp, section: SettingsSection) {
    app.store.settings_modal_open = true;
    app.settings.active_section = section;
    app.settings.nav_slider.snap(section.index() as f32 * 34.0);
    app.settings.modal_enter.restart();
    app.settings.pane_enter.restart();
    app.settings.sync_from_store(&app.store);
    fetch_settings_section(app, section);
}

pub(super) fn sync_instruction_draft(app: &mut DesktopApp) {
    let inst_key = app.settings.instructions_target.as_deref().map(workspace_key);
    if let Some(doc) = app.store.instructions.get(&inst_key) {
        let target_key = inst_key.unwrap_or_else(|| "global".to_owned());
        app.settings.ensure_instruction_draft(&target_key, &doc.content);
        app.settings.instructions_loading = false;
        app.settings.instructions_saving = false;
    }
}

pub(super) fn fetch_settings_section(app: &mut DesktopApp, section: SettingsSection) {
    if section == SettingsSection::Instructions {
        sync_instruction_draft(app);
    }
    let Some(bridge) = app.bridge.as_ref() else {
        return;
    };
    match section {
        SettingsSection::Models => bridge.read_models(),
        SettingsSection::Mcp => {
            let ws = app.store.active_workspace().map(str::to_owned);
            bridge.mcp_list(ws);
        }
        SettingsSection::Skills => {
            if let Some(ws) = settings_workspace(app) {
                app.settings.skill_loading = true;
                app.settings.skill_error = None;
                bridge.list_skills(ws, false);
            }
        }
        SettingsSection::Instructions => {
            let target = app.settings.instructions_target.clone();
            let inst_key = target.as_deref().map(workspace_key);
            if !app.store.instructions.contains_key(&inst_key) {
                app.settings.instructions_loading = true;
            }
            bridge.read_instructions(target);
        }
        SettingsSection::Appearance | SettingsSection::WebSearch => {}
    }
}
