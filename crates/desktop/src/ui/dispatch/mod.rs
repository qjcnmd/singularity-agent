//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

mod composer;
mod panels;
mod settings;
mod sidebar;

use std::time::Instant;

use protocol::HistoryItem;
use rune::{Pixels, TextEdit};

use crate::state::drafts::{InputTriggerKind, filter_file_candidates, filter_skill_candidates};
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
use super::{DeleteDialogState, DesktopApp, ImageLightboxState, RenameDialogState};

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
    if app.last_draft_key != key
        || (draft_text.is_empty() && !app.composer.input.text.is_empty() && !app.store.drafts.is_hydrated())
    {
        app.last_draft_key = key;
        app.composer.input = TextEdit::new(draft_text);
        app.composer.suggestions_open = false;
        app.composer.suggestion_index = 0;
    } else if app.store.drafts.is_hydrated()
        && draft_text != app.composer.input.text
        && !app.store.submission_state().can_submit
        && app.composer.input.text.is_empty()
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
        if let Some(bridge) = app.bridge.as_ref()
            && !bridge.is_offline()
        {
            app.store.switch_branch(target_sid, entry_id, bridge);
        }
    }

    for (key, w, h, rgba) in std::mem::take(&mut app.store.decoded_image_queue) {
        app.pending_decode_keys.remove(&key);
        let px = Pixels::from_rgba(w, h, rgba);
        if let Some(data_url) = key.strip_prefix("draft:") {
            if app.image_lightbox.as_ref().is_some_and(|lb| lb.key == data_url)
                && let Some(lb) = app.image_lightbox.as_mut()
            {
                lb.pixels = Some(px.clone());
            }
            app.composer.decoded_images.insert(data_url.to_owned(), px);
        } else if let Some(sess_key) = key.strip_prefix("sess:") {
            if app.image_lightbox.as_ref().is_some_and(|lb| lb.key == sess_key)
                && let Some(lb) = app.image_lightbox.as_mut()
            {
                lb.pixels = Some(px.clone());
            }
            app.session_images_pixels.insert(sess_key.to_owned(), px);
        }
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
    sync_picker_effort(app, true);

    if app.store.settings_modal.open {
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
    if let Some(models) = app.store.discovered_models.take() {
        if let Some(p) = app.settings.provider_editor.as_mut() {
            p.fetching = false;
            p.failure = None;
        }
        if models.is_empty() {
            if let Some(p) = app.settings.provider_editor.as_mut() {
                p.failure = Some("未获取到任何模型。".to_owned());
            }
        } else {
            app.settings.discovered_models = Some(models);
            app.settings.discovered_picked.clear();
            app.settings.sub_dialog_enter.restart();
        }
    }
    if let Some(err) = app.store.discovered_models_error.take()
        && let Some(p) = app.settings.provider_editor.as_mut()
    {
        p.fetching = false;
        p.failure = Some(err);
    }
    if app.store.provider_saved_seq > app.settings.last_provider_saved_seq {
        app.settings.last_provider_saved_seq = app.store.provider_saved_seq;
        app.settings.protocol_picker_open = false;
        app.settings.provider_editor = None;
        refresh_context_preview(app);
    }
    if app.store.provider_removed_seq > app.settings.last_provider_removed_seq {
        app.settings.last_provider_removed_seq = app.store.provider_removed_seq;
        app.settings.provider_confirm_remove = None;
        app.settings.provider_editor = None;
        app.settings.protocol_picker_open = false;
        refresh_context_preview(app);
    }
    if app.store.web_search_saved_seq > app.settings.last_web_search_saved_seq {
        app.settings.last_web_search_saved_seq = app.store.web_search_saved_seq;
        app.settings.web_search_saved = true;
        app.settings.web_search_saved_expires_at = None;
        app.settings.web_search_key = TextEdit::new("");
        app.settings.web_search_clear_key = false;
        refresh_context_preview(app);
    }
    if app.store.mcp_saved_seq > app.settings.last_mcp_saved_seq {
        app.settings.last_mcp_saved_seq = app.store.mcp_saved_seq;
        app.settings.mcp_editor = None;
        app.settings.mcp_error = None;
        refresh_context_preview(app);
    }
    if app.store.instructions_saved_seq > app.settings.last_instructions_saved_seq {
        app.settings.last_instructions_saved_seq = app.store.instructions_saved_seq;
        app.settings.instructions_saving = false;
        app.settings.instructions_saved = true;
        app.settings.instructions_saved_timer = 2.4;
        refresh_context_preview(app);
    }
    if app.store.compaction_done_seq > app.right_rail.last_compaction_done_seq {
        app.right_rail.last_compaction_done_seq = app.store.compaction_done_seq;
        app.right_rail.compact_done = true;
        app.right_rail.compact_done_timer = 1.4;
        app.right_rail.compact_confirming = false;
    }
    // Sync non-optimistic sidebar dialogs (close only when RPC succeeded).
    if let Some(d) = app.rename_dialog.as_ref() {
        let origin = origin_rename_session(&d.session_id);
        if app.pending_rename_sid.as_deref() == Some(d.session_id.as_str())
            && !app.store.pending_actions.contains(&crate::state::pending_key("session.rename", &origin))
        {
            app.pending_rename_sid = None;
            if let Some(err) = app.store.action_errors.get(&origin) {
                app.rename_dialog_error = Some(err.clone());
            } else {
                app.rename_dialog = None;
                app.rename_dialog_error = None;
            }
        }
    }
    if let Some(d) = app.delete_dialog.as_ref() {
        let origin = origin_delete_session(&d.session_id);
        if app.pending_delete_sid.as_deref() == Some(d.session_id.as_str())
            && !app.store.pending_actions.contains(&crate::state::pending_key("session.delete", &origin))
        {
            app.pending_delete_sid = None;
            if let Some(err) = app.store.action_errors.get(&origin) {
                app.delete_dialog_error = Some(err.clone());
            } else {
                app.delete_dialog = None;
                app.delete_dialog_error = None;
            }
        }
    }
    if let Some(ws) = app.remove_workspace_dialog.as_ref() {
        let origin = origin_remove_workspace(&ws.root);
        if app.pending_remove_ws.as_deref() == Some(ws.root.as_str())
            && !app
                .store
                .pending_actions
                .contains(&crate::state::pending_key("workspace.remove", &origin))
        {
            app.pending_remove_ws = None;
            if let Some(err) = app.store.action_errors.get(&origin) {
                app.remove_ws_dialog_error = Some(err.clone());
            } else {
                app.remove_workspace_dialog = None;
                app.remove_ws_dialog_error = None;
            }
        }
    }
    if let Some(cwd) = active_changes_cwd(app) {
        let cwd_key = workspace_key(&cwd);
        for (ws, path, err) in std::mem::take(&mut app.store.failed_diffs) {
            if workspace_key(&ws) == cwd_key {
                app.file_panel.inflight_diffs.remove(&path);
                app.file_panel.diff_errors.insert(path, err);
            }
        }
        let changes = &app.store.workspace_changes;
        app.file_panel.inflight_diffs.retain(|path| changes.cached_diff(&cwd, path, "").is_none());
        app.file_panel.diff_errors.retain(|path, _| changes.cached_diff(&cwd, path, "").is_none());
    } else {
        app.store.failed_diffs.clear();
    }
    let open_docs = &app.store.open_documents;
    let failed_docs = &app.store.failed_file_tabs;
    let tabs = &app.store.file_tabs.tabs;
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
    let Some(bridge) = app.bridge.as_ref() else {
        return;
    };
    if bridge.is_offline() {
        return;
    }
    if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
        let ws_key = workspace_key(&ws);
        app.store.context_preview.retain(|k, _| k == &ws_key);
        app.store.context_preview_errors.remove(&ws_key);
        bridge.context_preview(ws);
    } else {
        app.store.context_preview.clear();
        app.store.context_preview_errors.clear();
    }
}

/// Triggers a full resync (`Ctrl+R`, per `docs/decisions.md:17`).
pub fn resync_all(app: &mut DesktopApp) {
    app.store.workspace_changes.clear(None);
    app.store.changes_version_by_ws.clear();
    app.store.context_preview.clear();
    app.store.context_preview_errors.clear();
    app.store.session_context_requested.clear();
    app.store.failed_file_tabs.clear();
    app.file_panel.inflight_diffs.clear();
    app.file_panel.diff_errors.clear();
    app.file_panel.tab_errors.clear();
    if let Some(bridge) = app.bridge.as_ref()
        && !bridge.is_offline()
    {
        app.store.resync(bridge);
    }
    ensure_data_loaded(app);
}

/// Ensures active tabs/panels lazily fetch missing backend data (changed files, diffs, files,
/// skills, MCP servers, instructions, context preview, session context, and image thumbnails).
pub fn ensure_data_loaded(app: &mut DesktopApp) {
    let Some(bridge) = app.bridge.as_ref() else {
        return;
    };
    if bridge.is_offline() {
        return;
    }

    // Decode draft image thumbnails off the UI thread.
    let draft_images: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    for data_url in draft_images {
        let decode_key = format!("draft:{data_url}");
        if !app.composer.decoded_images.contains_key(&data_url)
            && !app.pending_decode_keys.contains(&decode_key)
        {
            app.pending_decode_keys.insert(decode_key.clone());
            bridge.decode_data_url_image_async(decode_key, data_url, 256);
        }
    }

    // Fetch & decode images attached to messages or tool outputs in the active session.
    if let Some(session) = app.store.sync.session.as_ref() {
        let sid = session.summary.thread_id.clone();
        let mut needed_ids = Vec::new();
        for turn in &session.facts {
            for item in &turn.items {
                match item {
                    HistoryItem::Message { images, .. } => {
                        for img in images {
                            needed_ids.push(img.id.clone());
                        }
                    }
                    HistoryItem::Tool { result: Some(res), .. } => {
                        for img in &res.images {
                            needed_ids.push(img.id.clone());
                        }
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
            if let Some(data_url) = app.store.session_images.get(&(sid.clone(), img_id.clone())).cloned() {
                let decode_key = format!("sess:{sess_key}");
                if !app.pending_decode_keys.contains(&decode_key) {
                    app.pending_decode_keys.insert(decode_key.clone());
                    bridge.decode_data_url_image_async(decode_key, data_url, 1024);
                }
            } else if !app.store.failed_session_images.contains(&(sid.clone(), img_id.clone())) {
                bridge.session_image_read(sid.clone(), img_id);
            }
        }
        if app.store.prefs.background_open && app.store.session_context_requested.insert(sid.clone()) {
            bridge.inspect_session_context(sid);
        }
    }

    if let Some(tab) = app.store.file_tabs.active_tab().cloned() {
        match tab {
            FileTab::Changes { cwd, focus_path, .. } => {
                if app.store.workspace_changes.latest_changed_files(&cwd).is_none() {
                    let seq = app.store.workspace_changes.begin_request();
                    bridge.changed_files(cwd.clone(), String::new(), seq);
                }
                if let Some(path) = focus_path {
                    if app.file_panel.expanded_diff_files.is_empty() {
                        app.file_panel.expanded_diff_files.insert(path.clone());
                    }
                    if app.store.workspace_changes.cached_diff(&cwd, &path, "").is_none()
                        && !app.file_panel.inflight_diffs.contains(&path)
                        && !app.file_panel.diff_errors.contains_key(&path)
                    {
                        app.file_panel.inflight_diffs.insert(path.clone());
                        let seq = app.store.workspace_changes.begin_request();
                        bridge.file_diff(cwd, path, String::new(), seq);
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
                    bridge.read_text_file(cwd, norm);
                }
            }
        }
    }

    if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
        let ws_key = workspace_key(&ws);
        if (app.store.prefs.background_open || app.store.active_session_id().is_none())
            && !app.store.context_preview.contains_key(&ws_key)
            && !app.store.context_preview_errors.contains_key(&ws_key)
        {
            bridge.context_preview(ws.clone());
        }
        let ver = workspace_changes_version(app, &ws);
        let stale = app.store.changes_version_by_ws.get(&ws_key).map(String::as_str) != Some(ver.as_str());
        if stale || app.store.workspace_changes.latest_changed_files(&ws).is_none() {
            app.store.changes_version_by_ws.insert(ws_key, ver);
            if stale {
                app.file_panel.inflight_diffs.clear();
                app.file_panel.diff_errors.clear();
            }
            let seq = app.store.workspace_changes.begin_request();
            bridge.changed_files(ws.clone(), String::new(), seq);
            if stale {
                let expanded: Vec<String> = app.file_panel.expanded_diff_files.iter().cloned().collect();
                for path in expanded {
                    app.file_panel.inflight_diffs.insert(path.clone());
                    let dseq = app.store.workspace_changes.begin_request();
                    bridge.file_diff(ws.clone(), path, String::new(), dseq);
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
    app.store.settings_modal.open = true;
    app.store.settings_modal.active_tab = section.to_store_tab();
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
    if bridge.is_offline() {
        return;
    }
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
