//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

use std::time::Instant;

use crate::state::origin_control;
use crate::state::workspace::{FileTab, normalize_path, workspace_key};

use super::DesktopApp;

use super::{
    DiagramViewerAction, FilePanelAction, RightRailAction, apply_diagram_action, ensure_data_loaded,
};

pub(crate) fn sync_right_rail_open(app: &mut DesktopApp) {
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
            app.right_rail.copied_key = Some(key);
            app.right_rail.copied_expires_at = None;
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
