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
            app.pending_branch_switch = None;
            app.search_landing = None;
            if let Some(bridge) = app.bridge.as_ref()
                && app.store.select_session(&session_id, bridge)
                && !entry_id.is_empty()
            {
                let target = super::super::PendingBranchSwitch {
                    selection_request: app.store.selection_request(),
                    session_id,
                    entry_id,
                };
                app.pending_branch_switch = Some(target.clone());
                app.search_landing = Some((target, app.store.search_query.clone()));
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
            app.store.toggle_sidebar(app.bridge.as_ref());
            app.sidebar.tick(
                0.0,
                app.store.prefs.sidebar_collapsed,
                app.store.prefs.sidebar_width,
                app.reduced_motion.get(),
            );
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
    if matches!(action, HeaderAction::ToggleStatusPanel | HeaderAction::HoverStatusPill(true)) {
        app.header.status_motion.restart();
    }
    match action {
        HeaderAction::ToggleStatusPanel => {
            if app.right_rail.compact_confirming {
                app.right_rail.compact_confirming = false;
                return;
            }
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
