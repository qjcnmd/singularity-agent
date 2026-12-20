//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

use std::time::Instant;

use protocol::{
    McpServerInput, McpTransportConfig, MessageInput, ModelConfigurationInput, ModelSelection,
    ProviderConfigurationInput, SessionRewindParams, UserQuestionAnswer,
};
use rune::TextEdit;

use crate::state::SettingsTab;
use crate::state::annotations::AnnotationJumpTarget;
use crate::state::drafts::{
    InputTriggerKind, filter_file_candidates, filter_skill_candidates, input_trigger,
};
use crate::state::models::{parse_capacity, selected_model};
use crate::state::prefs::clamp_sidebar_width;
use crate::state::workspace::{FileTab, workspace_key};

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
        app.last_session_id = sid;
        app.right_rail.reset_for_session();
        app.annotations.editor = None;
        app.annotations.selected_text = None;
        app.conversation.editing_message_id = None;
    }

    refresh_composer_candidates(app);
    sync_picker_effort(app, true);

    if app.store.settings_modal.open {
        app.settings.sync_from_store(&app.store);
        sync_instruction_draft(app);
        if let Some(ws) = app.store.active_workspace()
            && app.store.skills.get(ws, Instant::now()).is_some()
        {
            app.settings.skill_loading = false;
        }
    }
    if let Some(models) = app.store.discovered_models.take() {
        app.settings.discovered_models = Some(models);
        app.settings.discovered_picked.clear();
        app.settings.sub_dialog_enter.restart();
        if let Some(p) = app.settings.provider_editor.as_mut() {
            p.fetching = false;
        }
    }
    if app.store.instructions_saved_seq > app.settings.last_instructions_saved_seq {
        app.settings.last_instructions_saved_seq = app.store.instructions_saved_seq;
        app.settings.instructions_saving = false;
        app.settings.instructions_saved = true;
        app.settings.instructions_saved_timer = 2.4;
    }
    if app.store.compaction_done_seq > app.right_rail.last_compaction_done_seq {
        app.right_rail.last_compaction_done_seq = app.store.compaction_done_seq;
        app.right_rail.compact_done = true;
        app.right_rail.compact_done_timer = 1.4;
        app.right_rail.compact_confirming = false;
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
    let tabs = &app.store.file_tabs.tabs;
    app.file_panel.loading_tabs.retain(|id| {
        tabs.iter().any(|t| match t {
            FileTab::File { id: tid, cwd, path, .. } if tid == id => {
                !open_docs.contains_key(&format!("{}\0{path}", workspace_key(cwd)))
            }
            _ => false,
        })
    });
}

/// Ensures active tabs/panels lazily fetch missing backend data (changed files, diffs, files,
/// skills, MCP servers, instructions, context preview).
pub fn ensure_data_loaded(app: &mut DesktopApp) {
    let Some(bridge) = app.bridge.as_ref() else {
        return;
    };
    if bridge.is_offline() {
        return;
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
                    {
                        app.file_panel.inflight_diffs.insert(path.clone());
                        let seq = app.store.workspace_changes.begin_request();
                        bridge.file_diff(cwd, path, String::new(), seq);
                    }
                }
            }
            FileTab::File { id, cwd, path, .. } => {
                let doc_key = format!("{}\0{path}", workspace_key(&cwd));
                if !app.store.open_documents.contains_key(&doc_key)
                    && !app.file_panel.loading_tabs.contains(&id)
                {
                    app.file_panel.loading_tabs.insert(id);
                    bridge.read_text_file(cwd, path);
                }
            }
        }
    }

    if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
        if (app.store.prefs.background_open || app.store.active_session_id().is_none())
            && !app.store.context_preview.contains_key(&workspace_key(&ws))
        {
            bridge.context_preview(ws.clone());
        }
        if app.store.prefs.background_open && app.store.workspace_changes.latest_changed_files(&ws).is_none()
        {
            let seq = app.store.workspace_changes.begin_request();
            bridge.changed_files(ws, String::new(), seq);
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
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                app.settings.skill_loading = true;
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
                app.store.search_results.clear();
            } else if let Some(bridge) = app.bridge.as_ref()
                && !bridge.is_offline()
            {
                bridge.search_sessions(q, None);
            }
        }
        SidebarAction::ClearSearch => {
            app.sidebar.search = TextEdit::new("");
            app.store.search_query.clear();
            app.store.search_results.clear();
        }
        SidebarAction::OpenSearchHit { session_id, .. } => {
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.select_session(&session_id, bridge);
            }
            sync_after_state_change(app);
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
            let collapsed = &mut app.store.prefs.sidebar_view.collapsed;
            if let Some(pos) = collapsed.iter().position(|w| w == &root) {
                collapsed.remove(pos);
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
            app.annotations.jump_request = Some(AnnotationJumpTarget::Draft { annotation_id: id.clone() });
            app.annotations.flash_annotation_id = Some(id);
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
            app.composer.record_capsule_toggle(&module_id);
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
        ConversationAction::CopyDiffText { key, text } => {
            app.pending_copy = Some(text);
            app.conversation.copied_key = Some(key);
        }
        ConversationAction::OpenExternalUrl { url } => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.open_local_path_async(String::new(), url);
            }
        }
        ConversationAction::SwitchBranch { session_id, entry_id } => {
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.switch_branch(session_id, entry_id, bridge);
            }
        }
        ConversationAction::SubmitEditMessage { message_id, text } => {
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.rewind_session(
                    SessionRewindParams {
                        session_id: sid,
                        message_id,
                        message: MessageInput {
                            text,
                            images: Vec::new(),
                            files: Vec::new(),
                            annotations: Vec::new(),
                        },
                        keep_image_ids: Vec::new(),
                    },
                    bridge,
                );
            }
            app.conversation.editing_message_id = None;
        }
        ConversationAction::RetrySession => {
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                bridge.read_session(sid, None);
            }
        }
        ConversationAction::Question(QuestionCardEvent::Submit { item_id }) => {
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                let answers: Vec<UserQuestionAnswer> =
                    app.store.question_drafts.get(&sid).map(|q| q.answers.clone()).unwrap_or_default();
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
                app.store.open_changed_files_tab(&ws, None);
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
        RightRailAction::ToggleTodoFold => app.right_rail.todo_open = !app.right_rail.todo_open,
        RightRailAction::ToggleBackgroundTask(id) => app.right_rail.toggle_bg_task(&id),
        RightRailAction::HoverBackgroundTask(id) => app.right_rail.hovered_bg_task = id,
        RightRailAction::StopBackgroundTask(task_id) => {
            if let (Some(sid), Some(bridge)) = (app.store.active_session_id(), app.bridge.as_ref()) {
                bridge.stop_background_task(sid.to_owned(), task_id);
            }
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
        FilePanelAction::CopyPath(p) | FilePanelAction::CopyDiff(p) => app.pending_copy = Some(p),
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
        FilePanelAction::RetryTab(_) => ensure_data_loaded(app),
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
        SettingsAction::Close => app.store.settings_modal.open = false,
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
        SettingsAction::DiscoverModels => {
            app.settings.sub_dialog_enter.restart();
            if let (Some(form), Some(bridge)) = (app.settings.provider_editor.as_ref(), app.bridge.as_ref()) {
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
                (app.settings.model_editor.take(), app.settings.provider_editor.as_mut())
            {
                let cfg = ModelConfigurationInput {
                    model_id: m_form.model_id.text.trim().to_owned(),
                    max_context_tokens: parse_capacity(&m_form.context_text.text),
                    max_output_tokens: parse_capacity(&m_form.output_text.text),
                    reasoning_variants: (!m_form.reasoning_variants.is_empty())
                        .then_some(m_form.reasoning_variants),
                };
                if let Some(idx) = m_form.index
                    && idx < p_form.models.len()
                {
                    p_form.models[idx] = cfg;
                } else {
                    p_form.models.push(cfg);
                }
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
            if let (Some(form), Some(bridge)) = (app.settings.provider_editor.as_ref(), app.bridge.as_ref()) {
                let display_name = {
                    let t = form.display_name.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                let provider = ProviderConfigurationInput {
                    provider_id: form.provider_id.text.trim().to_owned(),
                    display_name,
                    api_protocol: form.protocol,
                    base_url: form.base_url.text.trim().to_owned(),
                    models: form.models.clone(),
                };
                let key = {
                    let t = form.api_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                bridge.save_provider(provider, key);
            }
        }
        SettingsAction::RequestRemoveProvider(p) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.provider_confirm_remove = Some(p);
        }
        SettingsAction::ConfirmRemoveProvider => {
            if let (Some(p), Some(bridge)) =
                (app.settings.provider_confirm_remove.take(), app.bridge.as_ref())
            {
                bridge.remove_provider(p.provider_id);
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
                bridge.save_web_search(app.settings.web_search_url.text.trim().to_owned(), key);
                app.settings.web_search_saved = true;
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
            if let (Some(form), Some(bridge)) = (app.settings.mcp_editor.as_ref(), app.bridge.as_ref()) {
                let transport = match form.transport_kind {
                    McpTransportKind::Stdio => McpTransportConfig::Stdio {
                        command: form.command.text.trim().to_owned(),
                        args: serde_json::from_str(&form.args_json.text).unwrap_or_default(),
                        cwd: {
                            let t = form.cwd.text.trim();
                            (!t.is_empty()).then(|| t.to_owned())
                        },
                        env: serde_json::from_str(&form.env_json.text).unwrap_or_default(),
                    },
                    McpTransportKind::Http => McpTransportConfig::Http {
                        url: form.url.text.trim().to_owned(),
                        headers: serde_json::from_str(&form.headers_json.text).unwrap_or_default(),
                    },
                };
                let server = McpServerInput {
                    server_id: form.server_id.text.trim().to_owned(),
                    transport,
                    startup_timeout_sec: form.startup_timeout.text.trim().parse().unwrap_or(30),
                    tool_timeout_sec: form.tool_timeout.text.trim().parse().unwrap_or(120),
                };
                bridge.mcp_save(app.store.active_workspace().map(str::to_owned), server);
                app.settings.mcp_editor = None;
            }
        }
        SettingsAction::CloseMcpEditor => app.settings.mcp_editor = None,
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
            if let (Some(ws), Some(bridge)) =
                (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
            {
                app.settings.skill_loading = true;
                bridge.list_skills(ws, true);
            }
        }
        SettingsAction::SelectSkill(skill) => {
            app.settings.skill_detail_enter.restart();
            if let (Some(ws), Some(bridge)) =
                (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
                && !bridge.is_offline()
            {
                bridge.read_text_file(ws, skill.path.clone());
            }
            app.settings.selected_skill = Some(skill);
        }
        SettingsAction::BackToSkills => app.settings.selected_skill = None,
        SettingsAction::ToggleSkillSource => {
            app.settings.skill_show_source = !app.settings.skill_show_source;
        }
        SettingsAction::RetrySkillDetail => {
            if let (Some(skill), Some(ws), Some(bridge)) = (
                app.settings.selected_skill.as_ref(),
                app.store.active_workspace().map(str::to_owned),
                app.bridge.as_ref(),
            ) && !bridge.is_offline()
            {
                bridge.read_text_file(ws, skill.path.clone());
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
