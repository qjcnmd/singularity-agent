//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

use std::time::Instant;

use protocol::{
    HistoryItem, ImageUpload, McpServerInput, McpTransportConfig, MessageInput, ModelConfigurationInput,
    ModelSelection, ProviderConfigurationInput, SessionRewindParams,
};
use rune::{Pixels, TextEdit};

use crate::state::SettingsTab;
use crate::state::annotations::AnnotationJumpTarget;
use crate::state::drafts::{
    InputTriggerKind, filter_file_candidates, filter_skill_candidates, input_trigger,
};
use crate::state::models::{parse_capacity, selected_model};
use crate::state::prefs::clamp_sidebar_width;
use crate::state::workspace::{FileTab, normalize_path, workspace_key};
use crate::state::{
    ORIGIN_WEB_SEARCH, origin_control, origin_delete_session, origin_remove_provider,
    origin_remove_workspace, origin_rename_session, origin_save_provider,
};

use super::annotations::{AnnotationsAction, apply_annotations_action};
use super::composer::{ComposerAction, active_composer_trigger, insert_trigger_candidate};
use super::conversation::{ConversationAction, apply_conversation_action};
use super::conversation_cards::QuestionCardEvent;
use super::diagram_viewer::{DiagramViewerAction, apply_diagram_action};
use super::file_panel::FilePanelAction;
use super::header::HeaderAction;
use super::model_picker::ModelPickerAction;
use super::right_rail::RightRailAction;
use super::settings::{McpTransportKind, SettingsAction, SettingsSection};
use super::sidebar::{SidebarAction, SidebarContextMenu};
use super::{DeleteDialogState, DesktopApp, RenameDialogState};

/// Synchronizes ephemeral UI controls (composer draft text, settings fields, candidate lists)
/// after bootstrap, session switch, rewind, or failed submit restore.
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
        app.store.context_preview.clear();
    }
    if app.store.provider_removed_seq > app.settings.last_provider_removed_seq {
        app.settings.last_provider_removed_seq = app.store.provider_removed_seq;
        app.settings.provider_confirm_remove = None;
        app.settings.provider_editor = None;
        app.settings.protocol_picker_open = false;
        app.store.context_preview.clear();
    }
    if app.store.web_search_saved_seq > app.settings.last_web_search_saved_seq {
        app.settings.last_web_search_saved_seq = app.store.web_search_saved_seq;
        app.settings.web_search_saved = true;
        app.settings.web_search_saved_expires_at = None;
        app.settings.web_search_key = TextEdit::new("");
        app.settings.web_search_clear_key = false;
        app.store.context_preview.clear();
    }
    if app.store.mcp_saved_seq > app.settings.last_mcp_saved_seq {
        app.settings.last_mcp_saved_seq = app.store.mcp_saved_seq;
        app.settings.mcp_editor = None;
        app.settings.mcp_error = None;
        app.store.context_preview.clear();
    }
    if app.store.instructions_saved_seq > app.settings.last_instructions_saved_seq {
        app.settings.last_instructions_saved_seq = app.store.instructions_saved_seq;
        app.settings.instructions_saving = false;
        app.settings.instructions_saved = true;
        app.settings.instructions_saved_timer = 2.4;
        app.store.context_preview.clear();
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

fn settings_workspace(app: &DesktopApp) -> Option<String> {
    app.store
        .active_workspace()
        .map(str::to_owned)
        .or_else(|| app.store.workspaces().first().map(|w| w.root.clone()))
}

fn workspace_changes_version(app: &DesktopApp, ws: &str) -> String {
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

fn refresh_composer_candidates(app: &mut DesktopApp) {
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

fn open_settings_section(app: &mut DesktopApp, section: SettingsSection) {
    app.store.settings_modal.open = true;
    app.store.settings_modal.active_tab = section.to_store_tab();
    app.settings.active_section = section;
    app.settings.nav_slider.snap(section.index() as f32 * 34.0);
    app.settings.modal_enter.restart();
    app.settings.pane_enter.restart();
    app.settings.sync_from_store(&app.store);
    fetch_settings_section(app, section);
}

fn sync_instruction_draft(app: &mut DesktopApp) {
    let inst_key = app.settings.instructions_target.as_deref().map(workspace_key);
    if let Some(doc) = app.store.instructions.get(&inst_key) {
        let target_key = inst_key.unwrap_or_else(|| "global".to_owned());
        app.settings.ensure_instruction_draft(&target_key, &doc.content);
        app.settings.instructions_loading = false;
        app.settings.instructions_saving = false;
    }
}

fn fetch_settings_section(app: &mut DesktopApp, section: SettingsSection) {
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

pub fn handle_sidebar(app: &mut DesktopApp, action: SidebarAction) {
    let now = Instant::now();
    match action {
        SidebarAction::NewTask { workspace_root } => {
            app.store.new_task(workspace_root, app.bridge.as_ref());
            sync_after_state_change(app);
        }
        SidebarAction::SearchChanged => {
            let q = app.sidebar.search.text.trim().to_owned();
            app.store.search_query = q.clone();
            if q.is_empty() {
                app.pending_search_query = None;
                app.store.search_results.clear();
            } else {
                app.pending_search_query = Some((q, app.last_clock.unwrap_or(0.0) + 0.15));
            }
        }
        SidebarAction::ClearSearch => {
            app.sidebar.search = TextEdit::new("");
            app.pending_search_query = None;
            app.store.search_query.clear();
            app.store.search_results.clear();
        }
        SidebarAction::OpenSearchHit { session_id, entry_id } => {
            if !entry_id.is_empty() {
                app.pending_branch_switch = Some((session_id.clone(), entry_id));
            }
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.select_session(&session_id, bridge);
            }
            sync_after_state_change(app);
            ensure_data_loaded(app);
        }
        SidebarAction::AddWorkspace => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.pick_directory();
            }
        }
        SidebarAction::RemoveWorkspace(root) => {
            let key = workspace_key(&root);
            if let Some(ws) = app.store.workspaces().iter().find(|w| workspace_key(&w.root) == key).cloned() {
                app.dialog_enter.restart();
                app.remove_workspace_dialog = Some(ws);
            }
        }
        SidebarAction::ToggleWorkspace(root) => {
            if app.store.sessions_for_workspace(&root).is_empty() {
                return;
            }
            let collapsed = &mut app.store.prefs.sidebar_view.collapsed;
            if let Some(pos) = collapsed.iter().position(|w| w == &root) {
                collapsed.remove(pos);
                app.sidebar.expanded_workspaces.remove(&root);
            } else {
                collapsed.push(root);
            }
            app.store.schedule_prefs_save(now);
        }
        SidebarAction::ToggleShowAllSessions(root) => {
            if !app.sidebar.expanded_workspaces.remove(&root) {
                app.sidebar.expanded_workspaces.insert(root);
            }
        }
        SidebarAction::SelectSession(session_id) => {
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.select_session(&session_id, bridge);
            }
            sync_after_state_change(app);
            ensure_data_loaded(app);
        }
        SidebarAction::RenameSession { session_id, current_title } => {
            app.dialog_enter.restart();
            app.rename_dialog = Some(RenameDialogState {
                session_id,
                input: TextEdit::new(current_title),
            });
        }
        SidebarAction::DeleteSession { session_id, title } => {
            app.dialog_enter.restart();
            app.delete_dialog = Some(DeleteDialogState { session_id, title });
        }
        SidebarAction::ToggleCollapse => {
            app.store.toggle_sidebar(app.bridge.as_ref());
            app.sidebar.tick(0.0, app.store.prefs.sidebar_collapsed, app.store.prefs.sidebar_width);
        }
        SidebarAction::ResizeWidth(w) => {
            app.store.set_sidebar_width(clamp_sidebar_width(w), now);
        }
        SidebarAction::SetResizing(resizing) => {
            app.sidebar.resizing = resizing;
            if resizing {
                app.sidebar.resize_start_width = app.store.prefs.sidebar_width;
            }
        }
        SidebarAction::HoverWorkspace(ws) => app.sidebar.hovered_workspace = ws,
        SidebarAction::HoverSession(sid) => app.sidebar.hovered_session = sid,
        SidebarAction::OpenWorkspaceMenu { workspace_root, x, y } => {
            app.sidebar.menu_enter.restart();
            app.sidebar.context_menu = Some(SidebarContextMenu::Workspace { workspace_root, x, y });
        }
        SidebarAction::OpenSessionMenu { session_id, title, x, y } => {
            app.sidebar.menu_enter.restart();
            app.sidebar.context_menu = Some(SidebarContextMenu::Session { session_id, title, x, y });
        }
        SidebarAction::CloseContextMenu => app.sidebar.context_menu = None,
        SidebarAction::OpenSettings => open_settings_section(app, SettingsSection::Appearance),
        SidebarAction::ToggleTheme => {
            let next = if app.is_dark() {
                crate::state::prefs::ThemeMode::Light
            } else {
                crate::state::prefs::ThemeMode::Dark
            };
            app.store.set_theme(next, app.bridge.as_ref());
        }
    }
}

pub fn handle_header(app: &mut DesktopApp, action: HeaderAction) {
    match action {
        HeaderAction::ToggleSidebar => {
            app.store.toggle_sidebar(app.bridge.as_ref());
            app.sidebar.tick(0.0, app.store.prefs.sidebar_collapsed, app.store.prefs.sidebar_width);
        }
        HeaderAction::ToggleStatusPanel | HeaderAction::ToggleRightRail => {
            let file_panel_visible = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
            if file_panel_visible {
                app.store.file_panel_hidden = true;
                app.store.prefs.background_open = true;
            } else {
                app.store.prefs.background_open = !app.store.prefs.background_open;
            }
            sync_right_rail_open(app);
            app.store.schedule_prefs_save(Instant::now());
            ensure_data_loaded(app);
        }
        HeaderAction::OpenRightRailFiles => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                app.store.open_changed_files_tab(&ws, None);
                ensure_data_loaded(app);
            }
        }
        HeaderAction::CompactContext => {
            if let (Some(sid), Some(bridge)) = (app.store.active_session_id(), app.bridge.as_ref()) {
                bridge.compact_session(sid.to_owned());
            }
        }
        HeaderAction::ToggleTheme => handle_sidebar(app, SidebarAction::ToggleTheme),
        HeaderAction::OpenSettings => open_settings_section(app, SettingsSection::Appearance),
        HeaderAction::ToggleHeaderMenu => {
            app.header.menu_open = !app.header.menu_open;
            if app.header.menu_open {
                app.header.menu_enter.restart();
            }
        }
        HeaderAction::CloseHeaderMenu => app.header.menu_open = false,
        HeaderAction::HoverStatusPill(h) => app.header.status_hovered = h,
    }
}

pub fn handle_composer(app: &mut DesktopApp, action: ComposerAction) {
    let now = Instant::now();
    match action {
        ComposerAction::DraftChanged => {
            let text = app.composer.input.text.clone();
            app.store.set_draft_text(text, now);
            app.composer.suggestions_open = active_composer_trigger(&app.composer).is_some();
            app.composer.suggestion_index = 0;
            refresh_composer_candidates(app);
            sync_picker_effort(app, true);
            if let Some(trig) = active_composer_trigger(&app.composer)
                && trig.kind == InputTriggerKind::Skill
                && let (Some(ws), Some(bridge)) =
                    (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
                && !bridge.is_offline()
                && app.store.skills.get(&ws, now).is_none()
            {
                bridge.list_skills(ws, false);
            }
        }
        ComposerAction::Submit => {
            let text = app.composer.input.text.clone();
            app.store.set_draft_text(text, now);
            if let Some(bridge) = app.bridge.as_ref()
                && app.store.submit_draft(bridge, now)
            {
                app.composer.input = TextEdit::new("");
                app.composer.suggestions_open = false;
                app.composer.suggestion_index = 0;
            }
        }
        ComposerAction::Abort => {
            if let (Some(sid), Some(bridge)) = (app.store.active_session_id(), app.bridge.as_ref()) {
                bridge.abort_session(sid.to_owned());
            }
        }
        ComposerAction::Attach => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.pick_files();
            }
        }
        ComposerAction::DropFiles(paths) => {
            if let Some(bridge) = app.bridge.as_ref() {
                for p in paths {
                    bridge.read_attachment_image_async(p);
                }
            }
        }
        ComposerAction::PasteImagePng { png, width: _, height: _ } => {
            let data_url = format!("data:image/png;base64,{}", crate::bridge::encode_base64(&png));
            let upload = ImageUpload {
                name: format!("pasted-{}.png", uuid::Uuid::now_v7()),
                data_url: data_url.clone(),
            };
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                draft.images.push(upload);
                app.store.drafts.set(&key, draft, now);
            }
            if let Some(bridge) = app.bridge.as_ref() {
                let dk = format!("draft:{data_url}");
                app.pending_decode_keys.insert(dk.clone());
                bridge.decode_data_url_image_async(dk, data_url, 256);
            }
        }
        ComposerAction::SetDropHover(hover) => app.composer.drop_hovered = hover,
        ComposerAction::OpenImage { name, data_url } => {
            let pixels = app.composer.decoded_images.get(&data_url).cloned();
            if pixels.is_none()
                && let Some(bridge) = app.bridge.as_ref()
            {
                let dk = format!("draft:{data_url}");
                if app.pending_decode_keys.insert(dk.clone()) {
                    bridge.decode_data_url_image_async(dk, data_url.clone(), 1600);
                }
            }
            app.dialog_enter.restart();
            app.image_lightbox = Some(super::ImageLightboxState {
                key: data_url,
                name,
                dimensions: None,
                pixels,
            });
        }
        ComposerAction::RetrySkills => {
            if let (Some(ws), Some(bridge)) =
                (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.skills_errors.remove(&workspace_key(&ws));
                bridge.list_skills(ws, true);
            }
        }
        ComposerAction::RetryContextPreview => {
            if let (Some(ws), Some(bridge)) =
                (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.context_preview_errors.remove(&workspace_key(&ws));
                bridge.context_preview(ws);
            }
        }
        ComposerAction::RemoveImage(idx) => {
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                if idx < draft.images.len() {
                    draft.images.remove(idx);
                    app.store.drafts.set(&key, draft, now);
                }
            }
        }
        ComposerAction::RemoveFile(idx) => {
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                if idx < draft.files.len() {
                    draft.files.remove(idx);
                    app.store.drafts.set(&key, draft, now);
                }
            }
        }
        ComposerAction::ToggleAnnotationsTray => {
            app.composer.annotations_expanded = !app.composer.annotations_expanded;
        }
        ComposerAction::ClearAnnotations => {
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                draft.annotations.clear();
                app.store.drafts.set(&key, draft, now);
            }
        }
        ComposerAction::JumpToAnnotation(id) => {
            handle_annotations(
                app,
                AnnotationsAction::JumpTo(AnnotationJumpTarget::Draft { annotation_id: id }),
            );
        }
        ComposerAction::RemoveAnnotation(id) => {
            app.store.remove_annotation(&id, now);
        }
        ComposerAction::SelectSkillCandidate { name, start, end } => {
            insert_trigger_candidate(&mut app.composer.input, start, end, &format!("/{name} "));
            app.store.set_draft_text(app.composer.input.text.clone(), now);
            app.composer.suggestions_open = false;
        }
        ComposerAction::SelectFileCandidate { path, start, end } => {
            insert_trigger_candidate(&mut app.composer.input, start, end, &format!("@{path} "));
            app.store.set_draft_text(app.composer.input.text.clone(), now);
            app.composer.suggestions_open = false;
        }
        ComposerAction::MoveSuggestion(delta) => {
            let count = app.composer.skill_candidates.len().max(app.composer.file_candidates.len());
            if count > 0 {
                let next = (app.composer.suggestion_index as isize + delta).rem_euclid(count as isize);
                app.composer.suggestion_index = next as usize;
            }
        }
        ComposerAction::AcceptActiveSuggestion => {
            if let Some(trig) = input_trigger(&app.composer.input.text, app.composer.input.focus) {
                match trig.kind {
                    InputTriggerKind::Skill => {
                        if let Some(skill) = app.composer.skill_candidates.get(app.composer.suggestion_index)
                        {
                            let name = skill.name.clone();
                            handle_composer(
                                app,
                                ComposerAction::SelectSkillCandidate {
                                    name,
                                    start: trig.start,
                                    end: trig.end,
                                },
                            );
                        }
                    }
                    InputTriggerKind::File => {
                        if let Some(path) = app.composer.file_candidates.get(app.composer.suggestion_index) {
                            let path = path.clone();
                            handle_composer(
                                app,
                                ComposerAction::SelectFileCandidate {
                                    path,
                                    start: trig.start,
                                    end: trig.end,
                                },
                            );
                        }
                    }
                }
            }
        }
        ComposerAction::DismissSuggestions => app.composer.suggestions_open = false,
        ComposerAction::ToggleModelPicker => {
            let next = !app.model_picker.open;
            app.model_picker.set_open(next);
            app.composer.model_picker_open = next;
            if next {
                app.composer.set_capsule_open(None);
                sync_picker_effort(app, true);
            }
        }
        ComposerAction::ToggleCapsulePopover(p) => {
            let next = if app.composer.open_capsule == Some(p) {
                None
            } else {
                Some(p)
            };
            app.composer.set_capsule_open(next);
            if next.is_some() {
                app.model_picker.set_open(false);
                app.composer.model_picker_open = false;
            }
        }
        ComposerAction::CloseCapsulePopover => app.composer.set_capsule_open(None),
        ComposerAction::SelectWorkspace(root) => {
            app.composer.set_capsule_open(None);
            app.store.new_task(Some(root), app.bridge.as_ref());
            sync_after_state_change(app);
        }
        ComposerAction::AddWorkspace => {
            app.composer.set_capsule_open(None);
            handle_sidebar(app, SidebarAction::AddWorkspace);
        }
        ComposerAction::ToggleContextModule { module_id, enabled } => {
            let disabled = &mut app.store.prefs.disabled_modules;
            if enabled {
                disabled.retain(|id| id != &module_id);
            } else if !disabled.contains(&module_id) {
                disabled.push(module_id.clone());
            }
            app.composer.record_capsule_toggle(&module_id, enabled);
            app.store.schedule_prefs_save(now);
        }
        ComposerAction::ModelTriggerLayout(rect) => {
            if !rect_close(app.composer.model_trigger_rect, rect) {
                app.composer.model_trigger_rect = Some(rect);
            }
        }
        ComposerAction::CapsuleLayout { capsule, rect } => {
            let prev = app.composer.capsule_rect(capsule);
            if !rect_close(prev, rect) {
                if let Some((_, slot)) = app.composer.capsule_rects.iter_mut().find(|(k, _)| *k == capsule) {
                    *slot = rect;
                } else {
                    app.composer.capsule_rects.push((capsule, rect));
                }
            }
        }
        ComposerAction::CapsulePopoverSize(size) => {
            let changed = app
                .composer
                .capsule_popover_size
                .is_none_or(|p| (p[0] - size[0]).abs() > 0.5 || (p[1] - size[1]).abs() > 0.5);
            if changed {
                app.composer.capsule_popover_size = Some(size);
            }
        }
    }
}

pub fn handle_conversation(app: &mut DesktopApp, action: ConversationAction) {
    let now = Instant::now();
    match action {
        ConversationAction::OpenDiagram { source } => {
            apply_diagram_action(&mut app.diagram_viewer, DiagramViewerAction::Open { source });
        }
        ConversationAction::OpenImage { session_id, image } => {
            let sess_key = format!("{session_id}\0{}", image.id);
            let pixels = app.session_images_pixels.get(&sess_key).cloned();
            if pixels.is_none()
                && let Some(bridge) = app.bridge.as_ref()
            {
                if let Some(data_url) = app.store.session_images.get(&(session_id.clone(), image.id.clone()))
                {
                    let dk = format!("sess:{sess_key}");
                    if app.pending_decode_keys.insert(dk.clone()) {
                        bridge.decode_data_url_image_async(dk, data_url.clone(), 1600);
                    }
                } else {
                    bridge.session_image_read(session_id, image.id.clone());
                }
            }
            app.dialog_enter.restart();
            app.image_lightbox = Some(super::ImageLightboxState {
                key: sess_key,
                name: image.name,
                dimensions: Some((image.width, image.height)),
                pixels,
            });
        }
        ConversationAction::CopyDiffText { key, text } => {
            app.pending_copy = Some(text);
            app.conversation.copied_key = Some(key);
            app.conversation.copied_expires_at = None;
        }
        ConversationAction::OpenExternalUrl { url } => {
            app.pending_open_urls.push(url);
        }
        ConversationAction::SwitchBranch { session_id, entry_id } => {
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.switch_branch(session_id, entry_id, bridge);
            }
        }
        ConversationAction::SubmitEditMessage { message_id, text } => {
            if app.conversation.inline_edit_submitting {
                return;
            }
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                // Preserve original attachments and annotations on rewind (`appStore.ts:210-217`).
                let (orig_files, orig_anns, keep_ids) = app
                    .store
                    .sync
                    .session
                    .as_ref()
                    .and_then(|s| {
                        s.facts.iter().flat_map(|t| t.items.iter()).find_map(|item| match item {
                            HistoryItem::Message { id, files, annotations, images, .. }
                                if id == &message_id =>
                            {
                                Some((
                                    files.clone(),
                                    annotations.clone(),
                                    images.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                                ))
                            }
                            _ => None,
                        })
                    })
                    .unwrap_or_default();
                app.conversation.inline_edit_submitting = true;
                app.conversation.inline_edit_error = None;
                app.store.rewind_session(
                    SessionRewindParams {
                        session_id: sid,
                        message_id,
                        message: MessageInput {
                            text,
                            images: Vec::new(),
                            files: orig_files,
                            annotations: orig_anns,
                        },
                        keep_image_ids: keep_ids,
                    },
                    bridge,
                );
            }
        }
        ConversationAction::RetrySession => {
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                bridge.read_session(sid, None);
            }
        }
        ConversationAction::Question(ev) => {
            if let Some(answers) =
                super::conversation::apply_question_event(&mut app.store, &mut app.conversation, ev.clone())
                && let (Some(sid), Some(bridge)) =
                    (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                let item_id = match ev {
                    QuestionCardEvent::Skip { item_id, .. } | QuestionCardEvent::Submit { item_id } => {
                        item_id
                    }
                    _ => return,
                };
                bridge.answer_question(sid, item_id, answers);
            }
        }
        ConversationAction::Annotation(ann) => {
            handle_annotations(app, ann);
        }
        other => {
            apply_conversation_action(
                &mut app.store,
                &mut app.conversation,
                &mut app.annotations,
                other,
                now,
            );
            ensure_data_loaded(app);
        }
    }
}

pub fn handle_annotations(app: &mut DesktopApp, action: AnnotationsAction) {
    let now = Instant::now();
    match &action {
        AnnotationsAction::OpenCreate | AnnotationsAction::OpenEdit { .. } => {
            if let Some(rect) = app.last_selection_rect.get() {
                app.annotations.anchor_rect = Some(rect);
            }
        }
        AnnotationsAction::CopySelection => {
            if let Some(sel) = app.annotations.selected_text.clone() {
                app.pending_copy = Some(sel);
            }
        }
        _ => {}
    }
    apply_annotations_action(&mut app.store, &mut app.annotations, action, now);
}

pub fn handle_diagram(app: &mut DesktopApp, action: DiagramViewerAction) {
    apply_diagram_action(&mut app.diagram_viewer, action);
}

pub fn handle_model_picker(app: &mut DesktopApp, action: ModelPickerAction) {
    match action {
        ModelPickerAction::SelectModel { provider_id, model_id } => {
            let effort = app
                .model_catalog()
                .and_then(|c| c.providers.iter().find(|p| p.provider_id == provider_id))
                .and_then(|p| p.models.iter().find(|m| m.model_id == model_id))
                .and_then(|m| m.reasoning_variants.as_ref())
                .and_then(|vs| {
                    let prev = app.current_selection().and_then(|s| s.reasoning);
                    prev.filter(|p| vs.contains(p))
                        .or_else(|| vs.iter().find(|v| v.as_str() == "high").cloned())
                        .or_else(|| vs.iter().find(|v| v.as_str() == "medium").cloned())
                        .or_else(|| vs.first().cloned())
                });
            let next = ModelSelection {
                provider: provider_id,
                model: model_id,
                reasoning: effort,
            };
            apply_model_selection(app, next);
        }
        ModelPickerAction::SetEffort(effort) => {
            if let Some(mut sel) = app.current_selection() {
                sel.reasoning = Some(effort);
                apply_model_selection(app, sel);
            }
        }
        ModelPickerAction::ToggleEffort => {
            if let Some(mut sel) = app.current_selection() {
                sel.reasoning = Some(match sel.reasoning.as_deref() {
                    Some("off") => "on".to_owned(),
                    _ => "off".to_owned(),
                });
                apply_model_selection(app, sel);
            }
        }
        ModelPickerAction::Close => {
            app.model_picker.set_open(false);
            app.composer.model_picker_open = false;
        }
        ModelPickerAction::OpenSettingsModels => {
            app.model_picker.set_open(false);
            app.composer.model_picker_open = false;
            open_settings_section(app, SettingsSection::Models);
        }
        ModelPickerAction::PopoverSize(size) => {
            let changed = app
                .model_picker
                .popover_size
                .is_none_or(|p| (p[0] - size[0]).abs() > 0.5 || (p[1] - size[1]).abs() > 0.5);
            if changed {
                app.model_picker.popover_size = Some(size);
            }
        }
    }
}

fn rect_close(prev: Option<[f32; 4]>, next: [f32; 4]) -> bool {
    prev.is_some_and(|p| (0..4).all(|i| (p[i] - next[i]).abs() <= 0.5))
}

pub(super) fn sync_picker_effort(app: &mut DesktopApp, instant: bool) {
    let sel = app.current_selection();
    let update = selected_model(app.model_catalog(), sel.as_ref()).map(|cur| {
        let variants = crate::state::models::sort_reasoning_variants(cur.model.reasoning_variants.as_deref());
        let idx = cur.effort.and_then(|e| variants.iter().position(|v| v == e)).unwrap_or(0);
        (variants.len(), idx, cur.effort.map(str::to_owned))
    });
    if let Some((len, idx, label)) = update {
        app.model_picker.effort.sync_target(len, idx, instant);
        app.model_picker.effort.sync_label(label.as_deref());
    }
}

fn apply_model_selection(app: &mut DesktopApp, selection: ModelSelection) {
    app.store.prefs.last_model_selection = Some(selection.clone());
    if let (Some(sid), Some(bridge)) = (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
    {
        if !bridge.is_offline() {
            bridge.update_session_settings(sid, selection);
        }
    } else if let Some(b) = app.bridge.as_ref() {
        b.save_prefs(app.store.prefs.to_json());
    }
    sync_picker_effort(app, false);
    app.store.schedule_prefs_save(Instant::now());
}

pub(super) fn sync_right_rail_open(app: &mut DesktopApp) {
    let file_panel_visible = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
    let should_open = app.store.prefs.background_open && !file_panel_visible;
    app.right_rail.sync_open(should_open);
}

pub fn handle_right_rail(app: &mut DesktopApp, action: RightRailAction) {
    match action {
        RightRailAction::Close => {
            app.store.prefs.background_open = false;
            sync_right_rail_open(app);
            app.store.schedule_prefs_save(Instant::now());
        }
        RightRailAction::ToggleContextBreakdown => {
            app.right_rail.context_open = !app.right_rail.context_open;
        }
        RightRailAction::ToggleContextGroup(group) => app.right_rail.toggle_context_group(group),
        RightRailAction::CompactClick => {
            if app.right_rail.handle_compact_click()
                && let (Some(sid), Some(bridge)) = (app.store.active_session_id(), app.bridge.as_ref())
            {
                bridge.compact_session(sid.to_owned());
            }
        }
        RightRailAction::ConfirmCompact => {
            app.right_rail.compact_confirming = false;
            if let (Some(sid), Some(bridge)) = (app.store.active_session_id(), app.bridge.as_ref()) {
                bridge.compact_session(sid.to_owned());
            }
        }
        RightRailAction::CancelCompact => app.right_rail.compact_confirming = false,
        RightRailAction::RetryContextLoad => ensure_data_loaded(app),
        RightRailAction::ToggleChangesList => {
            app.right_rail.changes_open = !app.right_rail.changes_open;
        }
        RightRailAction::OpenAllChanges => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                let empty_changes =
                    app.store.workspace_changes.latest_changed_files(&ws).is_some_and(|f| f.is_empty());
                if empty_changes && !app.store.file_tabs.tabs.is_empty() {
                    app.store.file_panel_hidden = false;
                } else {
                    app.store.open_changed_files_tab(&ws, None);
                }
                app.store.prefs.background_open = false;
                sync_right_rail_open(app);
                ensure_data_loaded(app);
            }
        }
        RightRailAction::OpenChangedFile(path) => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                app.store.open_changed_files_tab(&ws, Some(path));
                app.store.prefs.background_open = false;
                sync_right_rail_open(app);
                ensure_data_loaded(app);
            }
        }
        RightRailAction::OpenFileTab(id) => {
            app.store.file_tabs.select(&id);
            app.store.file_panel_hidden = false;
            app.store.prefs.background_open = false;
            sync_right_rail_open(app);
            ensure_data_loaded(app);
        }
        RightRailAction::ToggleTodoFold => {
            app.right_rail.todo_auto_fold_at = None;
            app.right_rail.todo_open = !app.right_rail.todo_open;
        }
        RightRailAction::ToggleBackgroundTask(id) => app.right_rail.toggle_bg_task(&id),
        RightRailAction::HoverBackgroundTask(id) => app.right_rail.hovered_bg_task = id,
        RightRailAction::StopBackgroundTask(task_id) => {
            if let Some(sid) = app.store.active_session_id().map(str::to_owned)
                && let Some(bridge) = app.bridge.as_ref()
            {
                let origin = origin_control(Some(&sid), &task_id);
                let pk = crate::state::pending_key("session.stopBackgroundTask", &origin);
                if app.store.pending_actions.insert(pk) {
                    bridge.stop_background_task(sid, task_id);
                }
            }
        }
        RightRailAction::CopyTaskOutput { key, text } => {
            app.pending_copy = Some(text);
            app.right_rail.copied_key = Some(key);
            app.right_rail.copied_expires_at = None;
        }
    }
}

fn active_changes_cwd(app: &DesktopApp) -> Option<String> {
    match app.store.file_tabs.active_tab() {
        Some(FileTab::Changes { cwd, .. }) => Some(cwd.clone()),
        _ => app.store.active_workspace().map(str::to_owned),
    }
}

fn request_diff(app: &mut DesktopApp, cwd: String, path: String) {
    let Some(bridge) = app.bridge.as_ref() else {
        return;
    };
    if bridge.is_offline()
        || app.store.workspace_changes.cached_diff(&cwd, &path, "").is_some()
        || app.file_panel.inflight_diffs.contains(&path)
    {
        return;
    }
    app.file_panel.diff_errors.remove(&path);
    app.file_panel.inflight_diffs.insert(path.clone());
    let seq = app.store.workspace_changes.begin_request();
    bridge.file_diff(cwd, path, String::new(), seq);
}

pub fn handle_file_panel(app: &mut DesktopApp, action: FilePanelAction) {
    let now = Instant::now();
    match action {
        FilePanelAction::SelectTab(id) => {
            app.store.file_tabs.select(&id);
            ensure_data_loaded(app);
        }
        FilePanelAction::CloseTab(id) => {
            app.store.file_tabs.close(&id);
            if app.store.file_tabs.tabs.is_empty() {
                app.store.file_panel_hidden = true;
            }
        }
        FilePanelAction::HidePanel => app.store.file_panel_hidden = true,
        FilePanelAction::ResizeWidth(w) => {
            app.store.set_file_panel_width(w, now);
        }
        FilePanelAction::SetResizing(r) => {
            app.file_panel.resizing = r;
            if r {
                app.file_panel.resize_start_width = app.store.prefs.file_panel_width;
            }
        }
        FilePanelAction::RefreshChanges => {
            if let Some(cwd) = active_changes_cwd(app)
                && let Some(bridge) = app.bridge.as_ref()
                && !bridge.is_offline()
            {
                app.store.workspace_changes.clear(Some(&cwd));
                app.file_panel.inflight_diffs.clear();
                app.file_panel.diff_errors.clear();
                let seq = app.store.workspace_changes.begin_request();
                bridge.changed_files(cwd, String::new(), seq);
            }
        }
        FilePanelAction::PrefetchDiff(path) => {
            if let Some(cwd) = active_changes_cwd(app) {
                request_diff(app, cwd, path);
            }
        }
        FilePanelAction::ToggleDiffFile(path) => {
            app.file_panel.toggle_diff_file(&path);
            if app.file_panel.expanded_diff_files.contains(&path)
                && let Some(cwd) = active_changes_cwd(app)
            {
                request_diff(app, cwd, path);
            }
        }
        FilePanelAction::ToggleMarkdownSource(id) => app.file_panel.toggle_markdown_source(&id),
        FilePanelAction::CopyPath(p) => {
            app.pending_copy = Some(p);
            app.file_panel.copied_key = Some("fp-copy-path".to_owned());
            app.file_panel.copied_expires_at = None;
        }
        FilePanelAction::CopyDiff { key, text } => {
            app.pending_copy = Some(text);
            app.file_panel.copied_key = Some(key);
            app.file_panel.copied_expires_at = None;
        }
        FilePanelAction::OpenMarkdownLink(url) => match crate::state::workspace::classify_markdown_href(&url)
        {
            crate::state::workspace::MarkdownLinkTarget::External(href) => app.pending_open_urls.push(href),
            crate::state::workspace::MarkdownLinkTarget::File(path) => {
                if let Some(cwd) = active_changes_cwd(app) {
                    app.store.open_file_tab(&path, &cwd, None);
                    ensure_data_loaded(app);
                }
            }
            crate::state::workspace::MarkdownLinkTarget::None => {}
        },
        FilePanelAction::OpenDiagram(source) => {
            apply_diagram_action(&mut app.diagram_viewer, DiagramViewerAction::Open { source });
        }
        FilePanelAction::RevealLocalPath { cwd, path } => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.reveal_local_path_async(cwd, path);
            }
        }
        FilePanelAction::OpenLocalPath { cwd, path } => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.open_local_path_async(cwd, path);
            }
        }
        FilePanelAction::RetryTab(id) => {
            if let Some(FileTab::File { cwd, path, .. }) =
                app.store.file_tabs.tabs.iter().find(|t| t.id() == id).cloned()
            {
                let key = format!("{}\0{}", workspace_key(&cwd), normalize_path(&path));
                app.store.failed_file_tabs.remove(&key);
                app.file_panel.tab_errors.remove(&id);
            }
            ensure_data_loaded(app);
        }
        FilePanelAction::RetryDiff { cwd, path } => {
            app.file_panel.diff_errors.remove(&path);
            app.file_panel.inflight_diffs.remove(&path);
            request_diff(app, cwd, path);
        }
        FilePanelAction::OpenFileFromDiff { cwd, path } => {
            app.store.open_file_tab(&path, &cwd, None);
            ensure_data_loaded(app);
        }
    }
}

pub fn handle_settings(app: &mut DesktopApp, action: SettingsAction) {
    match action {
        SettingsAction::Close => {
            app.settings.protocol_picker_open = false;
            app.store.settings_modal.open = false;
            app.store.context_preview.clear();
        }
        SettingsAction::SelectSection(section) => {
            if app.settings.active_section != section {
                app.settings.active_section = section;
                app.settings.nav_slider.move_to(section.index() as f32 * 34.0);
                app.settings.pane_enter.restart();
            }
            app.store.settings_modal.active_tab = section.to_store_tab();
            fetch_settings_section(app, section);
        }
        SettingsAction::SetTheme(theme) => app.store.set_theme(theme, app.bridge.as_ref()),
        SettingsAction::SetModelPickerStyle(style) => {
            app.store.set_model_picker_style(style, app.bridge.as_ref());
        }
        SettingsAction::SetAccent(accent) => app.store.set_accent_color(accent, app.bridge.as_ref()),
        SettingsAction::SetMessageFontSize(size) => {
            let n = app.store.set_message_font_size(size, app.bridge.as_ref());
            app.settings.last_synced_font_size = n;
            app.settings.font_size_edit = TextEdit::new(super::settings::format_font_size(n));
        }
        SettingsAction::CommitFontSize => {
            if let Ok(parsed) = app.settings.font_size_edit.text.trim().parse::<f32>() {
                let n = app.store.set_message_font_size(parsed, app.bridge.as_ref());
                app.settings.last_synced_font_size = n;
                app.settings.font_size_edit = TextEdit::new(super::settings::format_font_size(n));
            }
        }
        SettingsAction::SetStepsDefaultExpanded(expanded) => {
            app.store.prefs.steps_default_expanded = expanded;
            app.store.schedule_prefs_save(Instant::now());
        }
        SettingsAction::RefreshModels => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.read_models();
            }
        }
        SettingsAction::OpenNewProvider => {
            app.settings.protocol_picker_open = false;
            app.settings.provider_editor = Some(super::settings::ProviderFormState::new_blank());
        }
        SettingsAction::ToggleProvider(id) => {
            app.settings.protocol_picker_open = false;
            if app
                .settings
                .provider_editor
                .as_ref()
                .is_some_and(|e| e.original_id.as_deref() == Some(id.as_str()))
            {
                app.settings.provider_editor = None;
            } else if let Some(p) = app
                .model_catalog()
                .and_then(|c| c.providers.iter().find(|p| p.provider_id == id))
                .cloned()
            {
                app.settings.provider_editor = Some(super::settings::ProviderFormState::from_provider(&p));
            }
        }
        SettingsAction::CloseProviderEditor => {
            app.settings.protocol_picker_open = false;
            app.settings.provider_editor = None;
        }
        SettingsAction::SetProviderProtocol(proto) => {
            if let Some(form) = app.settings.provider_editor.as_mut() {
                form.protocol = proto;
            }
            app.settings.protocol_picker_open = false;
        }
        SettingsAction::ToggleProtocolPicker => {
            app.settings.protocol_picker_open = !app.settings.protocol_picker_open;
        }
        SettingsAction::ProtocolTriggerLayout(rect) => {
            if !rect_close(app.settings.protocol_trigger_rect, rect) {
                app.settings.protocol_trigger_rect = Some(rect);
            }
        }
        SettingsAction::DiscoverModels => {
            if let (Some(form), Some(bridge)) = (app.settings.provider_editor.as_mut(), app.bridge.as_ref()) {
                form.fetching = true;
                form.failure = None;
                let key = {
                    let t = form.api_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                bridge.discover_models(
                    form.provider_id.text.trim().to_owned(),
                    form.protocol,
                    form.base_url.text.trim().to_owned(),
                    key,
                );
            }
        }
        SettingsAction::ToggleDiscoveredModel(id) => app.settings.toggle_discovered(&id),
        SettingsAction::AdoptDiscoveredModels => app.settings.adopt_discovered(),
        SettingsAction::CloseDiscoveredModels => {
            app.settings.discovered_models = None;
            app.settings.discovered_picked.clear();
        }
        SettingsAction::OpenNewModel => {
            app.settings.sub_dialog_enter.restart();
            app.settings.model_editor = Some(super::settings::ModelFormState::new_blank());
        }
        SettingsAction::EditModel(idx) => {
            if let Some(m) = app.settings.provider_editor.as_ref().and_then(|f| f.models.get(idx)).cloned() {
                app.settings.sub_dialog_enter.restart();
                app.settings.model_editor = Some(super::settings::ModelFormState::from_model(idx, &m));
            }
        }
        SettingsAction::ToggleModelReasoning(tier) => {
            if let Some(m) = app.settings.model_editor.as_mut() {
                if let Some(pos) = m.reasoning_variants.iter().position(|v| v == &tier) {
                    m.reasoning_variants.remove(pos);
                } else {
                    m.reasoning_variants.push(tier);
                }
            }
        }
        SettingsAction::ConfirmModelEditor => {
            if let (Some(m_form), Some(p_form)) =
                (app.settings.model_editor.as_mut(), app.settings.provider_editor.as_mut())
            {
                let id = m_form.model_id.text.trim().to_owned();
                if id.is_empty() {
                    m_form.error = Some("请输入模型 ID。".to_owned());
                    return;
                }
                let dup = p_form
                    .models
                    .iter()
                    .enumerate()
                    .any(|(i, m)| Some(i) != m_form.index && m.model_id == id);
                if dup {
                    m_form.error = Some(format!("模型 ID “{id}” 已存在。"));
                    return;
                }
                let max_ctx = parse_capacity(&m_form.context_text.text);
                let max_out = parse_capacity(&m_form.output_text.text);
                if max_ctx.is_none() || max_out.is_none() {
                    m_form.error = Some("请填写有效的上下文窗口与最大输出（例如 200K / 16K）。".to_owned());
                    return;
                }
                if let (Some(c), Some(o)) = (max_ctx, max_out)
                    && o >= c
                {
                    m_form.error = Some("最大输出须小于上下文窗口。".to_owned());
                    return;
                }
                let cfg = ModelConfigurationInput {
                    model_id: id,
                    max_context_tokens: max_ctx,
                    max_output_tokens: max_out,
                    reasoning_variants: (!m_form.reasoning_variants.is_empty())
                        .then_some(m_form.reasoning_variants.clone()),
                };
                let idx = m_form.index;
                if let Some(idx) = idx
                    && idx < p_form.models.len()
                {
                    p_form.models[idx] = cfg;
                } else {
                    p_form.models.push(cfg);
                }
                app.settings.model_editor = None;
            }
        }
        SettingsAction::CloseModelEditor => app.settings.model_editor = None,
        SettingsAction::RemoveModel(idx) => {
            if let Some(p_form) = app.settings.provider_editor.as_mut()
                && idx < p_form.models.len()
            {
                p_form.models.remove(idx);
            }
        }
        SettingsAction::SaveProvider => {
            let existing_ids: Vec<String> = app
                .model_catalog()
                .map(|c| c.providers.iter().map(|p| p.provider_id.clone()).collect())
                .unwrap_or_default();
            if let (Some(form), Some(bridge)) = (app.settings.provider_editor.as_mut(), app.bridge.as_ref()) {
                let pid = form.provider_id.text.trim().to_owned();
                if pid.is_empty() {
                    form.failure = Some("请输入提供方 ID。".to_owned());
                    return;
                }
                if form.is_new && existing_ids.iter().any(|x| x == &pid) {
                    form.failure = Some(format!("提供方 ID “{pid}” 已存在。"));
                    return;
                }
                if form.base_url.text.trim().is_empty() {
                    form.failure = Some("请输入 API 地址。".to_owned());
                    return;
                }
                form.failure = None;
                let display_name = {
                    let t = form.display_name.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                let provider = ProviderConfigurationInput {
                    provider_id: pid.clone(),
                    display_name,
                    api_protocol: form.protocol,
                    base_url: form.base_url.text.trim().to_owned(),
                    models: form.models.clone(),
                };
                let key = {
                    let t = form.api_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                app.store.begin_pending("model.saveProvider", &origin_save_provider(&pid));
                bridge.save_provider(provider, key);
            }
        }
        SettingsAction::RequestRemoveProvider(p) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.provider_confirm_remove = Some(p);
        }
        SettingsAction::ConfirmRemoveProvider => {
            if let (Some(p), Some(bridge)) =
                (app.settings.provider_confirm_remove.as_ref(), app.bridge.as_ref())
            {
                app.store.begin_pending("model.removeProvider", &origin_remove_provider(&p.provider_id));
                bridge.remove_provider(p.provider_id.clone());
            }
        }
        SettingsAction::CancelRemoveProvider => app.settings.provider_confirm_remove = None,
        SettingsAction::ToggleClearWebSearchKey => {
            app.settings.web_search_clear_key = !app.settings.web_search_clear_key;
        }
        SettingsAction::SaveWebSearch => {
            if let Some(bridge) = app.bridge.as_ref() {
                let key = if app.settings.web_search_clear_key {
                    Some(String::new())
                } else {
                    let t = app.settings.web_search_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                app.store.begin_pending("model.saveWebSearch", ORIGIN_WEB_SEARCH);
                bridge.save_web_search(app.settings.web_search_url.text.trim().to_owned(), key);
            }
        }
        SettingsAction::ToggleMcpServer(id) => app.settings.toggle_mcp_expanded(&id),
        SettingsAction::OpenNewMcp => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_editor = Some(super::settings::McpFormState::new_blank());
        }
        SettingsAction::EditMcp(input) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_editor = Some(super::settings::McpFormState::from_server(&input));
        }
        SettingsAction::SetMcpTransportKind(kind) => {
            if let Some(f) = app.settings.mcp_editor.as_mut() {
                f.transport_kind = kind;
            }
        }
        SettingsAction::SaveMcp => {
            let ws_key = app.store.active_workspace().map(workspace_key);
            let existing_ids: Vec<String> = app
                .store
                .mcp_servers
                .get(&ws_key)
                .map(|list| list.iter().map(|s| s.server.server_id.clone()).collect())
                .unwrap_or_default();
            if let (Some(form), Some(bridge)) = (app.settings.mcp_editor.as_ref(), app.bridge.as_ref()) {
                let sid = form.server_id.text.trim().to_owned();
                if sid.is_empty() {
                    app.settings.mcp_error = Some("请输入 MCP 服务 ID。".to_owned());
                    return;
                }
                if form.is_new && existing_ids.iter().any(|x| x == &sid) {
                    app.settings.mcp_error = Some(format!("MCP 服务 ID “{sid}” 已存在。"));
                    return;
                }
                let startup_timeout_sec: u64 = match form.startup_timeout.text.trim().parse() {
                    Ok(v) if v > 0 => v,
                    _ => {
                        app.settings.mcp_error = Some("启动超时须为正整数秒。".to_owned());
                        return;
                    }
                };
                let tool_timeout_sec: u64 = match form.tool_timeout.text.trim().parse() {
                    Ok(v) if v > 0 => v,
                    _ => {
                        app.settings.mcp_error = Some("工具超时须为正整数秒。".to_owned());
                        return;
                    }
                };
                let transport = match form.transport_kind {
                    McpTransportKind::Stdio => {
                        let args: Vec<String> = match serde_json::from_str(&form.args_json.text) {
                            Ok(v) => v,
                            Err(e) => {
                                app.settings.mcp_error = Some(format!("参数 JSON 无效：{e}"));
                                return;
                            }
                        };
                        let env = match serde_json::from_str(&form.env_json.text) {
                            Ok(v) => v,
                            Err(e) => {
                                app.settings.mcp_error = Some(format!("环境变量 JSON 无效：{e}"));
                                return;
                            }
                        };
                        McpTransportConfig::Stdio {
                            command: form.command.text.trim().to_owned(),
                            args,
                            cwd: {
                                let t = form.cwd.text.trim();
                                (!t.is_empty()).then(|| t.to_owned())
                            },
                            env,
                        }
                    }
                    McpTransportKind::Http => {
                        let headers = match serde_json::from_str(&form.headers_json.text) {
                            Ok(v) => v,
                            Err(e) => {
                                app.settings.mcp_error = Some(format!("请求头 JSON 无效：{e}"));
                                return;
                            }
                        };
                        McpTransportConfig::Http {
                            url: form.url.text.trim().to_owned(),
                            headers,
                        }
                    }
                };
                app.settings.mcp_error = None;
                let server = McpServerInput {
                    server_id: sid,
                    transport,
                    startup_timeout_sec,
                    tool_timeout_sec,
                };
                bridge.mcp_save(app.store.active_workspace().map(str::to_owned), server);
            }
        }
        SettingsAction::CloseMcpEditor => {
            app.settings.mcp_error = None;
            app.settings.mcp_editor = None;
        }
        SettingsAction::RequestRemoveMcp(s) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_confirm_remove = Some(s);
        }
        SettingsAction::ConfirmRemoveMcp => {
            if let (Some(s), Some(bridge)) = (app.settings.mcp_confirm_remove.take(), app.bridge.as_ref()) {
                bridge.mcp_remove(app.store.active_workspace().map(str::to_owned), s.server_id);
            }
        }
        SettingsAction::CancelRemoveMcp => app.settings.mcp_confirm_remove = None,
        SettingsAction::ReconnectMcp(id) => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.mcp_reconnect(app.store.active_workspace().map(str::to_owned), id);
            }
        }
        SettingsAction::RetryLoadMcp => fetch_settings_section(app, SettingsSection::Mcp),
        SettingsAction::RefreshSkills => {
            if let (Some(ws), Some(bridge)) = (settings_workspace(app), app.bridge.as_ref()) {
                app.settings.skill_loading = true;
                app.settings.skill_error = None;
                bridge.list_skills(ws, true);
            }
        }
        SettingsAction::SelectSkill(skill) => {
            app.settings.skill_detail_enter.restart();
            if let (Some(ws), Some(bridge)) = (settings_workspace(app), app.bridge.as_ref())
                && !bridge.is_offline()
            {
                bridge.read_text_file(ws, normalize_path(&skill.path));
            }
            app.settings.selected_skill = Some(skill);
        }
        SettingsAction::BackToSkills => app.settings.selected_skill = None,
        SettingsAction::ToggleSkillSource => {
            app.settings.skill_show_source = !app.settings.skill_show_source;
        }
        SettingsAction::RetrySkillDetail => {
            if let (Some(skill), Some(ws), Some(bridge)) =
                (app.settings.selected_skill.as_ref(), settings_workspace(app), app.bridge.as_ref())
                && !bridge.is_offline()
            {
                let key = format!("{}\0{}", workspace_key(&ws), normalize_path(&skill.path));
                app.store.failed_file_tabs.remove(&key);
                bridge.read_text_file(ws, normalize_path(&skill.path));
            }
        }
        SettingsAction::SelectInstructionsTarget(target) => {
            app.settings.instructions_saved = false;
            app.settings.instructions_error = None;
            app.settings.instructions_target = target.clone();
            app.settings.instructions_enter.restart();
            sync_instruction_draft(app);
            if let Some(bridge) = app.bridge.as_ref()
                && !bridge.is_offline()
            {
                let inst_key = target.as_deref().map(workspace_key);
                if !app.store.instructions.contains_key(&inst_key) {
                    app.settings.instructions_loading = true;
                }
                bridge.read_instructions(target);
            }
        }
        SettingsAction::SaveInstructions => {
            let target = app.settings.instructions_target.clone();
            let key = target.as_deref().map(workspace_key).unwrap_or_else(|| "global".to_owned());
            if let (Some(draft), Some(bridge)) =
                (app.settings.instructions_drafts.get(&key), app.bridge.as_ref())
            {
                app.settings.instructions_saving = true;
                app.settings.instructions_saved = false;
                app.settings.instructions_saved_timer = 0.0;
                bridge.save_instructions(target, draft.text.clone());
            }
        }
        SettingsAction::RetryInstructions => fetch_settings_section(app, SettingsSection::Instructions),
    }
    let _ = SettingsTab::General;
}
