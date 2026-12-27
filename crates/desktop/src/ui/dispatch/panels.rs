use std::collections::BTreeSet;
use std::time::Instant;

use crate::state::execution::SessionContext;
use crate::state::workspace::{FileTab, workspace_doc_key};

use super::DesktopApp;

use super::{
    DiagramViewerAction, FilePanelAction, RightRailAction, apply_diagram_action, ensure_data_loaded,
    settings_workspace,
};

pub(crate) fn sync_right_rail_open(app: &mut DesktopApp) {
    let should_open = app.store.backend.prefs.background_open
        && !app.file_panel_open()
        && crate::ui::right_rail::has_right_rail_content(&app.store);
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
    app.store.backend.prefs.background_open = false;
    sync_right_rail_open(app);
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
                app.store.backend.prefs.background_open = false;
                sync_right_rail_open(app);
                ensure_data_loaded(app);
            }
        }
        RightRailAction::OpenChangedFile(path) => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                app.store.open_changed_files_tab(&ws, Some(path));
                app.store.backend.prefs.background_open = false;
                sync_right_rail_open(app);
                ensure_data_loaded(app);
            }
        }
        RightRailAction::OpenFileTab(id) => {
            app.store.backend.file_tabs.select(&id);
            app.store.backend.file_panel_hidden = false;
            app.store.backend.prefs.background_open = false;
            sync_right_rail_open(app);
            ensure_data_loaded(app);
        }
        RightRailAction::ToggleTodoFold => {
            app.right_rail.todo_auto_fold_at = None;
            app.right_rail.todo_open = !app.right_rail.todo_open;
        }
        RightRailAction::ToggleSubagents => {
            app.right_rail.subagents_folded = !app.right_rail.subagents_folded;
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

fn active_changes_cwd(app: &DesktopApp) -> Option<String> {
    match app.store.backend.file_tabs.active_tab() {
        Some(FileTab::Changes { cwd, .. }) => Some(cwd.clone()),
        _ => app.store.active_workspace().map(str::to_owned),
    }
}

pub(super) fn request_diff(app: &mut DesktopApp, cwd: String, path: String, refresh: bool) {
    if let Some(bridge) = app.bridge.as_ref()
        && let Some(seq) = app.store.backend.workspace_changes.request_diff(&cwd, &path, refresh)
    {
        bridge.file_diff(cwd, path, seq);
    }
}

pub(super) fn request_changes(app: &mut DesktopApp, cwd: &str, refresh: bool) {
    if let Some(bridge) = app.bridge.as_ref()
        && let Some(seq) = app.store.backend.workspace_changes.request_files(cwd, refresh)
    {
        bridge.changed_files(cwd.to_owned(), seq);
        if let Some(paths) = app.store.backend.workspace_changes.expanded_paths(cwd).cloned() {
            for path in paths {
                // Failed list and diff reads must not keep reissuing one another.
                if app.store.backend.workspace_changes.diff_error(cwd, &path).is_none() {
                    request_diff(app, cwd.to_owned(), path, refresh);
                }
            }
        }
    }
}

pub fn handle_file_panel(app: &mut DesktopApp, action: FilePanelAction) {
    let now = Instant::now();
    match action {
        FilePanelAction::SelectTab(id) => {
            app.store.backend.file_tabs.select(&id);
            ensure_data_loaded(app);
        }
        FilePanelAction::CloseTab(id) => {
            let closed_doc_key = app.store.backend.file_tabs.tabs.iter().find_map(|tab| match tab {
                FileTab::File { id: tid, cwd, path, .. } if tid == &id => Some(workspace_doc_key(cwd, path)),
                _ => None,
            });
            app.store.backend.file_tabs.close(&id);
            let open_ids: BTreeSet<String> =
                app.store.backend.file_tabs.tabs.iter().map(|t| t.id().to_owned()).collect();
            app.file_panel.prune_tabs(&open_ids);
            if let Some(doc_key) = closed_doc_key {
                let skill_doc_key = app
                    .settings
                    .selected_skill
                    .as_ref()
                    .and_then(|sk| settings_workspace(app).map(|ws| workspace_doc_key(&ws, &sk.path)));
                let still_open = app.store.backend.file_tabs.tabs.iter().any(|tab| match tab {
                    FileTab::File { cwd, path, .. } => workspace_doc_key(cwd, path) == doc_key,
                    FileTab::Changes { .. } | FileTab::Subagent { .. } => false,
                });
                if !still_open && skill_doc_key.as_ref() != Some(&doc_key) {
                    app.store.backend.open_documents.remove(&doc_key);
                    app.store.pending.failed_file_tabs.remove(&doc_key);
                }
            }
            if app.store.backend.file_tabs.tabs.is_empty() {
                app.store.backend.file_panel_hidden = true;
            }
            ensure_data_loaded(app);
        }
        FilePanelAction::ToggleSubagentActivity(id) => {
            if let Some(FileTab::Subagent { expanded_item, .. }) =
                app.store.backend.file_tabs.active_tab_mut()
            {
                *expanded_item = (expanded_item.as_ref() != Some(&id)).then_some(id);
            }
        }
        FilePanelAction::RefreshSubagent => {
            if let Some(bridge) = &app.bridge {
                app.store.refresh_subagent(bridge);
            }
        }
        FilePanelAction::HidePanel => app.store.backend.file_panel_hidden = true,
        FilePanelAction::ResizeWidth(w) => {
            app.store.set_file_panel_width(w, app.stage_width(), now);
        }
        FilePanelAction::SetResizing(r) => {
            app.file_panel.resizing = r;
            if r {
                app.file_panel.resize_start_width = app.file_panel_width();
            }
        }
        FilePanelAction::RefreshChanges => {
            if let Some(cwd) = active_changes_cwd(app)
                && app.bridge.is_some()
            {
                app.store.backend.workspace_changes.clear(Some(&cwd));
                request_changes(app, &cwd, false);
            }
        }
        FilePanelAction::PrefetchDiff(path) => {
            if let Some(cwd) = active_changes_cwd(app) {
                request_diff(app, cwd, path, false);
            }
        }
        FilePanelAction::ToggleDiffFile(path) => {
            if let Some(cwd) = active_changes_cwd(app) {
                let changes = &mut app.store.backend.workspace_changes;
                let open = !changes.is_expanded(&cwd, &path);
                changes.set_expanded(&cwd, &path, open);
                if open {
                    request_diff(app, cwd, path, false);
                }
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
                let cwd = match app.store.backend.file_tabs.active_tab() {
                    Some(FileTab::File { cwd, .. }) => Some(cwd.clone()),
                    _ => active_changes_cwd(app),
                };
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
            if let Some(FileTab::File { cwd, path, .. }) =
                app.store.backend.file_tabs.tabs.iter().find(|t| t.id() == id).cloned()
            {
                let key = workspace_doc_key(&cwd, &path);
                app.store.pending.failed_file_tabs.remove(&key);
                app.file_panel.tab_errors.remove(&id);
            }
            ensure_data_loaded(app);
        }
        FilePanelAction::RetryDiff { cwd, path } => {
            request_diff(app, cwd, path, false);
        }
    }
}
