use std::time::Instant;

use crate::state::execution::SessionContext;
use crate::state::workspace::{DiffRequest, FileTab};

use super::DesktopApp;

use super::{
    DiagramViewerAction, FilePanelAction, RightRailAction, apply_diagram_action, ensure_data_loaded,
};

pub(crate) fn sync_right_rail_open(app: &mut DesktopApp) {
    let should_open =
        app.store.status_panel_open() && crate::ui::right_rail::has_right_rail_content(&app.store);
    if !should_open {
        app.right_rail.compact_confirming = false;
    }
    app.right_rail.sync_open(should_open, app.reduced_motion.get());
}

pub(crate) fn open_subagent_tab(app: &mut DesktopApp, agent_id: String) {
    let Some(view) = &app.store.backend.sync.session else {
        return;
    };
    let Some(agent) = view.subagents.iter().find(|a| a.agent_id == agent_id) else {
        return;
    };
    app.store
        .backend
        .file_tabs
        .open_subagent(&view.summary.thread_id, agent_id, agent.description.clone());
    app.store.backend.file_panel_hidden = false;
    ensure_data_loaded(app);
}

pub fn handle_right_rail(app: &mut DesktopApp, action: RightRailAction) {
    if app.right_rail.compact_confirming && !matches!(action, RightRailAction::HoverBackgroundTask(_)) {
        app.right_rail.compact_confirming = false;
        if matches!(action, RightRailAction::ToggleContextBreakdown) {
            return;
        }
    }
    match action {
        RightRailAction::ToggleContextBreakdown | RightRailAction::RetryContextLoad => {
            if matches!(action, RightRailAction::ToggleContextBreakdown) {
                app.right_rail.context_open = !app.right_rail.context_open;
            }
            if app.right_rail.context_open {
                if let Some(session) = app.store.backend.sync.session.as_mut()
                    && matches!(session.context, SessionContext::Failed(_))
                {
                    session.context = SessionContext::Missing;
                }
                ensure_data_loaded(app);
            }
        }
        RightRailAction::ToggleContextGroup(group) => app.right_rail.toggle_context_group(group),
        RightRailAction::StartCompactConfirmation => app.right_rail.compact_confirming = true,
        RightRailAction::CancelCompactConfirmation => {}
        RightRailAction::ConfirmCompact => {
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.compact_session(sid, bridge);
            }
        }
        RightRailAction::ToggleChangesList => {
            app.right_rail.changes_open = !app.right_rail.changes_open;
        }
        RightRailAction::OpenAllChanges => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                let empty_changes = app
                    .store
                    .backend
                    .workspace_changes
                    .latest_changed_files(&ws)
                    .is_some_and(<[protocol::ChangedFile]>::is_empty);
                let tabs = &mut app.store.backend.file_tabs;
                let key = crate::state::workspace::workspace_key(&ws);
                if empty_changes
                    && let Some(tab) =
                        tabs.active_tab().into_iter().chain(&tabs.tabs).find(|t| t.belongs_to_workspace(&key))
                {
                    tabs.active_id = Some(tab.id().to_owned());
                    app.store.backend.file_panel_hidden = false;
                } else {
                    app.store.open_changed_files_tab(&ws, None);
                }
                ensure_data_loaded(app);
            }
        }
        RightRailAction::OpenChangedFile(path) => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                app.store.open_changed_files_tab(&ws, Some(path));
                ensure_data_loaded(app);
            }
        }
        RightRailAction::OpenFileTab(id) => {
            app.store.backend.file_tabs.select(&id);
            app.store.backend.file_panel_hidden = false;
            ensure_data_loaded(app);
        }
        RightRailAction::ToggleTodoFold => {
            app.right_rail.todo_auto_fold_at = None;
            app.right_rail.todo_open = !app.right_rail.todo_open;
        }
        RightRailAction::ToggleSubagents => {
            app.right_rail.subagents_open = !app.right_rail.subagents_open;
        }
        RightRailAction::OpenSubagent(id) => open_subagent_tab(app, id),
        RightRailAction::StopSubagent(id) => {
            if let Some(bridge) = &app.bridge {
                app.store.stop_subagent(id, bridge);
            }
        }
        RightRailAction::ToggleBackgroundTask(id) => app.right_rail.toggle_bg_task(&id),
        RightRailAction::HoverBackgroundTask(id) => app.right_rail.hovered_bg_task = id,
        RightRailAction::StopBackgroundTask(task_id) => {
            if let Some(sid) = app.store.active_session_id().map(str::to_owned)
                && let Some(bridge) = app.bridge.as_ref()
            {
                app.store.stop_background_task(sid, task_id, bridge);
            }
        }
        RightRailAction::CopyTaskOutput { key, text } => {
            app.pending_copy = Some(text);
            app.right_rail.copied_key.set_pending(key);
        }
    }
}

pub fn handle_file_panel(app: &mut DesktopApp, action: FilePanelAction) {
    let tabs = &app.store.backend.file_tabs;
    let workspace = app.store.backend.prefs.selected_workspace_root.as_deref();
    let changes = &mut app.store.backend.workspace_changes;
    match action {
        FilePanelAction::SelectTab(id) => {
            app.store.backend.file_tabs.select(&id);
            ensure_data_loaded(app);
        }
        FilePanelAction::CloseTab(id) => {
            let skill = app.settings.selected_skill.as_ref().map(|s| s.path.as_str());
            app.store.close_file_tab(&id, skill);
            app.file_panel.markdown_source_tabs.remove(&id);
            ensure_data_loaded(app);
        }
        FilePanelAction::Subagent(action) => match action {
            super::ConversationAction::OpenDiagram { .. }
            | super::ConversationAction::OpenExternalUrl { .. }
            | super::ConversationAction::OpenFile { .. }
            | super::ConversationAction::OpenChangedFiles { .. } => super::handle_conversation(app, action),
            other => crate::ui::conversation::apply_row_action(&mut app.file_panel.subagent, other),
        },
        FilePanelAction::HidePanel => app.store.backend.file_panel_hidden = true,
        FilePanelAction::ResizeWidth(w) => {
            app.store.set_file_panel_width(w, app.stage_width(), Instant::now());
        }
        FilePanelAction::SetResizing(r) => {
            app.file_panel.resizing = r;
            if r {
                app.file_panel.resize_start_width = app.file_panel_width();
            }
        }
        FilePanelAction::RefreshChanges => {
            if let (Some(cwd), Some(bridge)) = (tabs.active_changes_cwd().or(workspace), &app.bridge) {
                changes.clear(Some(cwd));
                changes.load_files(bridge, cwd, false);
            }
        }
        FilePanelAction::PrefetchDiff(ref path) | FilePanelAction::ToggleDiffFile(ref path) => {
            let Some(cwd) = tabs.active_changes_cwd().or(workspace) else {
                return;
            };
            if matches!(action, FilePanelAction::ToggleDiffFile(_)) {
                let open = !changes.is_expanded(cwd, path);
                changes.set_expanded(cwd, path, open);
                if !open {
                    return;
                }
            }
            if let Some(bridge) = &app.bridge {
                changes.load_diff(bridge, cwd, path, DiffRequest::Explicit);
            }
        }
        FilePanelAction::ToggleMarkdownSource(id) => app.file_panel.toggle_markdown_source(&id),
        FilePanelAction::CopyPath(p) => {
            app.pending_copy = Some(p);
            app.file_panel.copied_key.set_pending("fp-copy-path".to_owned());
        }
        FilePanelAction::CopyDiff { key, text } => {
            app.pending_copy = Some(text);
            app.file_panel.copied_key.set_pending(key);
        }
        FilePanelAction::OpenMarkdownLink(url) => match crate::state::workspace::classify_markdown_href(&url)
        {
            crate::state::workspace::MarkdownLinkTarget::External(href) => app.pending_open_urls.push(href),
            crate::state::workspace::MarkdownLinkTarget::File(path) => {
                let cwd = tabs.active_tab().and_then(FileTab::cwd).or(workspace).map(str::to_owned);
                if let Some(cwd) = cwd {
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
            if let Some(key) = tabs.tab(&id).and_then(FileTab::document_key) {
                app.store.pending.file_reads.remove(&key);
            }
            ensure_data_loaded(app);
        }
        FilePanelAction::RetryDiff { cwd, path } => {
            if let Some(bridge) = &app.bridge {
                changes.load_diff(bridge, &cwd, &path, DiffRequest::Explicit);
            }
        }
    }
}
