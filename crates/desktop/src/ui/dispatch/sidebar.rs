use std::time::Instant;

use rune::TextEdit;

use crate::state::prefs::clamp_sidebar_width;
use crate::state::workspace::workspace_key;

use super::{DeleteDialogState, DesktopApp, RemoveWorkspaceDialogState, RenameDialogState};

use super::{
    HeaderAction, SettingsSection, SidebarAction, SidebarContextMenu, ensure_data_loaded,
    open_settings_section, sync_after_state_change, sync_right_rail_open,
};

pub fn handle_sidebar(app: &mut DesktopApp, action: SidebarAction) {
    let now = Instant::now();
    match action {
        SidebarAction::NewTask { workspace_root } => {
            app.store.new_task(workspace_root, app.bridge.as_ref());
            sync_after_state_change(app);
            ensure_data_loaded(app);
        }
        SidebarAction::SearchChanged | SidebarAction::ClearSearch => {
            if matches!(action, SidebarAction::ClearSearch) {
                app.sidebar.search = TextEdit::new("");
            }
            let query = app.sidebar.search.text.trim();
            if query != app.store.backend.search_query {
                app.store.backend.search_query = query.to_owned();
                app.store.backend.search_results = None;
                app.search_due = (!query.is_empty()).then_some(app.last_clock.unwrap_or(0.0) + 0.15);
            }
        }
        SidebarAction::OpenSearchHit { session_id, entry_id } => {
            app.search_landing = None;
            if let Some(bridge) = app.bridge.as_ref()
                && app.store.select_session(&session_id, bridge)
                && !entry_id.is_empty()
            {
                app.search_landing = Some(super::super::SearchLanding {
                    selection_request: app.store.selection_request(),
                    session_id,
                    entry_id,
                    query: app.store.backend.search_query.clone(),
                    branch_requested: false,
                });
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
                app.remove_workspace_dialog = Some(RemoveWorkspaceDialogState {
                    workspace: ws,
                    pending: false,
                    error: None,
                });
            }
        }
        SidebarAction::ToggleWorkspace(root) => {
            if app.store.sessions_for_workspace(&root).is_empty() {
                return;
            }
            let collapsed = &mut app.store.backend.prefs.sidebar_view.collapsed;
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
                pending: false,
                error: None,
            });
        }
        SidebarAction::DeleteSession { session_id, title } => {
            app.dialog_enter.restart();
            app.delete_dialog = Some(DeleteDialogState {
                session_id,
                title,
                pending: false,
                error: None,
            });
        }
        SidebarAction::ToggleCollapse => {
            if app.sidebar_displaced() {
                app.store.backend.file_panel_hidden = true;
                if !app.store.backend.prefs.sidebar_collapsed {
                    return;
                }
            }
            app.store.toggle_sidebar(app.bridge.as_ref());
            app.sidebar.tick(
                0.0,
                app.store.backend.prefs.sidebar_collapsed,
                app.store.backend.prefs.sidebar_width,
                app.reduced_motion.get(),
            );
        }
        SidebarAction::ResizeWidth(w) => {
            let w = if app.file_panel_open() {
                w.min(app.sidebar_limit())
            } else {
                w
            };
            app.store.set_sidebar_width(clamp_sidebar_width(w), now);
        }
        SidebarAction::SetResizing(resizing) => {
            app.sidebar.resizing = resizing;
            if resizing {
                app.sidebar.resize_start_width = app.store.backend.prefs.sidebar_width;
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

pub fn submit_rename_dialog(app: &mut DesktopApp) {
    let Some(dialog) = app.rename_dialog.as_mut() else {
        return;
    };
    if dialog.pending {
        return;
    }
    let name = dialog.input.text.trim().to_owned();
    if name.is_empty() {
        dialog.error = Some("标题不能为空。".to_owned());
        return;
    }
    let session_id = dialog.session_id.clone();
    if let Some(bridge) = app.bridge.as_ref()
        && app.store.begin_pending(crate::state::PendingAction::RenameSession(session_id.clone()))
    {
        let Some(dialog) = app.rename_dialog.as_mut() else {
            return;
        };
        dialog.pending = true;
        dialog.error = None;
        bridge.rename_session(session_id, name);
    }
}

pub fn submit_delete_session(app: &mut DesktopApp) {
    let Some(dialog) = app.delete_dialog.as_mut() else {
        return;
    };
    if dialog.pending {
        return;
    }
    let session_id = dialog.session_id.clone();
    if let Some(bridge) = app.bridge.as_ref()
        && app.store.begin_pending(crate::state::PendingAction::DeleteSession(session_id.clone()))
    {
        let Some(dialog) = app.delete_dialog.as_mut() else {
            return;
        };
        dialog.pending = true;
        dialog.error = None;
        bridge.delete_session(session_id);
    }
}

pub fn submit_remove_workspace(app: &mut DesktopApp) {
    let Some(dialog) = app.remove_workspace_dialog.as_mut() else {
        return;
    };
    if dialog.pending {
        return;
    }
    let root = dialog.workspace.root.clone();
    if let Some(bridge) = app.bridge.as_ref()
        && app.store.begin_pending(crate::state::PendingAction::RemoveWorkspace(root.clone()))
    {
        let Some(dialog) = app.remove_workspace_dialog.as_mut() else {
            return;
        };
        dialog.pending = true;
        dialog.error = None;
        app.store.record_workspace_removal(&root);
        bridge.remove_workspace(root);
    }
}

pub fn handle_header(app: &mut DesktopApp, action: HeaderAction) {
    if matches!(action, HeaderAction::ToggleStatusPanel | HeaderAction::HoverStatusPill(true)) {
        app.header.status_motion.restart();
    }
    match action {
        HeaderAction::ToggleStatusPanel => {
            if app.right_rail.compact_confirming {
                app.right_rail.compact_confirming = false;
                return;
            }
            if app.file_panel_open() {
                app.store.backend.file_panel_hidden = true;
                app.store.backend.prefs.background_open = true;
            } else {
                app.store.backend.prefs.background_open = !app.store.backend.prefs.background_open;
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
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.compact_session(sid, bridge);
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
