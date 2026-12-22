//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

use std::collections::BTreeSet;
use std::time::Instant;

use crate::state::execution::SessionContext;
use crate::state::origin_control;
use crate::state::workspace::{FileTab, normalize_path, workspace_key};

use super::DesktopApp;

use super::{
    DiagramViewerAction, FilePanelAction, RightRailAction, apply_diagram_action, ensure_data_loaded,
    settings_workspace, sync_active_workspace_diff_ui,
};

pub(crate) fn sync_right_rail_open(app: &mut DesktopApp) {
    let file_panel_visible = !app.store.file_tabs.tabs.is_empty() && !app.store.file_panel_hidden;
    let should_open = app.store.prefs.background_open
        && !file_panel_visible
        && crate::ui::right_rail::has_right_rail_content(&app.store);
    if !should_open {
        app.right_rail.compact_confirming = false;
    }
    app.right_rail.sync_open(should_open, app.reduced_motion.get());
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
                if let Some(session) = app.store.sync.session.as_mut()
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
            if let (Some(sid), Some(bridge)) = (app.store.active_session_id(), app.bridge.as_ref()) {
                bridge.compact_session(sid.to_owned());
            }
        }
        RightRailAction::ToggleChangesList => {
            app.right_rail.changes_open = !app.right_rail.changes_open;
        }
        RightRailAction::OpenAllChanges => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                let empty_changes = app
                    .store
                    .workspace_changes
                    .latest_changed_files(&ws)
                    .is_some_and(<[protocol::ChangedFile]>::is_empty);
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
            app.right_rail.copied_key.set_pending(key);
        }
    }
}

pub(crate) fn active_changes_cwd(app: &DesktopApp) -> Option<String> {
    match app.store.file_tabs.active_tab() {
        Some(FileTab::Changes { cwd, .. }) => Some(cwd.clone()),
        _ => app.store.active_workspace().map(str::to_owned),
    }
}

fn request_diff(app: &mut DesktopApp, cwd: String, path: String) {
    let key = (workspace_key(&cwd), normalize_path(&path));
    if app.bridge.is_none()
        || app.store.workspace_changes.cached_diff(&cwd, &path).is_some()
        || app.inflight_diffs.contains(&key)
    {
        return;
    }
    app.diff_errors.remove(&key);
    app.inflight_diffs.insert(key);
    let seq = app.store.workspace_changes.begin_request();
    if let Some(bridge) = app.bridge.as_ref() {
        bridge.file_diff(cwd, path, seq);
    }
    sync_active_workspace_diff_ui(app);
}

pub fn handle_file_panel(app: &mut DesktopApp, action: FilePanelAction) {
    let now = Instant::now();
    match action {
        FilePanelAction::SelectTab(id) => {
            app.store.file_tabs.select(&id);
            sync_active_workspace_diff_ui(app);
            ensure_data_loaded(app);
        }
        FilePanelAction::CloseTab(id) => {
            let closed_doc_key = app.store.file_tabs.tabs.iter().find_map(|tab| match tab {
                FileTab::File { id: tid, cwd, path, .. } if tid == &id => {
                    Some(format!("{}\0{}", workspace_key(cwd), normalize_path(path)))
                }
                _ => None,
            });
            app.store.file_tabs.close(&id);
            let open_ids: BTreeSet<String> =
                app.store.file_tabs.tabs.iter().map(|t| t.id().to_owned()).collect();
            app.file_panel.prune_tabs(&open_ids);
            if let Some(doc_key) = closed_doc_key {
                let skill_doc_key = app
                    .settings
                    .selected_skill
                    .as_ref()
                    .and_then(|sk| settings_workspace(app).map(|ws| (ws, sk.path.as_str())))
                    .map(|(ws, p)| format!("{}\0{}", workspace_key(&ws), normalize_path(p)));
                let still_open = app.store.file_tabs.tabs.iter().any(|tab| match tab {
                    FileTab::File { cwd, path, .. } => {
                        format!("{}\0{}", workspace_key(cwd), normalize_path(path)) == doc_key
                    }
                    FileTab::Changes { .. } => false,
                });
                if !still_open && skill_doc_key.as_deref() != Some(doc_key.as_str()) {
                    app.store.open_documents.remove(&doc_key);
                    app.store.failed_file_tabs.remove(&doc_key);
                }
            }
            if app.store.file_tabs.tabs.is_empty() {
                app.store.file_panel_hidden = true;
            }
            sync_active_workspace_diff_ui(app);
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
                && app.bridge.is_some()
            {
                let ws_key = workspace_key(&cwd);
                app.store.workspace_changes.clear(Some(&cwd));
                app.inflight_diffs.retain(|(k_ws, _)| k_ws != &ws_key);
                app.diff_errors.retain(|(k_ws, _), _| k_ws != &ws_key);
                let seq = app.store.workspace_changes.begin_request();
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.changed_files(cwd.clone(), seq);
                }
                let expanded: Vec<String> = app
                    .expanded_diff_files_by_ws
                    .get(&ws_key)
                    .map(|set| set.iter().cloned().collect())
                    .unwrap_or_default();
                for path in expanded {
                    app.inflight_diffs.insert((ws_key.clone(), normalize_path(&path)));
                    let dseq = app.store.workspace_changes.begin_request();
                    if let Some(bridge) = app.bridge.as_ref() {
                        bridge.file_diff(cwd.clone(), path, dseq);
                    }
                }
                sync_active_workspace_diff_ui(app);
            }
        }
        FilePanelAction::PrefetchDiff(path) => {
            if let Some(cwd) = active_changes_cwd(app) {
                request_diff(app, cwd, path);
            }
        }
        FilePanelAction::ToggleDiffFile(path) => {
            app.file_panel.toggle_diff_file(&path);
            let expanded = app.file_panel.expanded_diff_files.contains(&path);
            if let Some(cwd) = active_changes_cwd(app) {
                let ws_key = workspace_key(&cwd);
                let entry = app.expanded_diff_files_by_ws.entry(ws_key).or_default();
                if expanded {
                    entry.insert(path.clone());
                    request_diff(app, cwd, path);
                } else {
                    entry.remove(&path);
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
                let cwd = match app.store.file_tabs.active_tab() {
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
                app.store.file_tabs.tabs.iter().find(|t| t.id() == id).cloned()
            {
                let key = format!("{}\0{}", workspace_key(&cwd), normalize_path(&path));
                app.store.failed_file_tabs.remove(&key);
                app.file_panel.tab_errors.remove(&id);
            }
            ensure_data_loaded(app);
        }
        FilePanelAction::RetryDiff { cwd, path } => {
            let key = (workspace_key(&cwd), normalize_path(&path));
            app.diff_errors.remove(&key);
            app.inflight_diffs.remove(&key);
            request_diff(app, cwd, path);
        }
    }
}
