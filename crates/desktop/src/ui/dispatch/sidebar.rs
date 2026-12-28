use std::time::Instant;

use rune::TextEdit;

use crate::state::prefs::clamp_sidebar_width;
use crate::state::workspace::workspace_key;

use super::{DesktopApp, RemovalDialog, RemovalTarget};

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
                app.removal_dialog = Some(RemovalDialog {
                    target: RemovalTarget::Workspace(ws),
                    submitted: false,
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
            let mut input = TextEdit::new(&current_title);
            input.set_selection(0, current_title.len());
            app.sidebar.rename = Some(crate::ui::sidebar::SessionRename {
                session_id,
                input,
                original: current_title,
                focus_requested: true,
            });
        }
        SidebarAction::CancelRename => app.sidebar.rename = None,
        SidebarAction::SubmitRename => {
            let Some(edit) = app.sidebar.rename.take() else {
                return;
            };
            let name = edit.input.text.trim();
            if !name.is_empty()
                && name != edit.original
                && let Some(bridge) = &app.bridge
                && app
                    .store
                    .begin_pending(crate::state::PendingAction::RenameSession(edit.session_id.clone()))
            {
                bridge.rename_session(edit.session_id, name.to_owned());
            }
        }
        SidebarAction::DeleteSession { session_id, title } => {
            app.dialog_enter.restart();
            app.removal_dialog = Some(RemovalDialog {
                target: RemovalTarget::Session { session_id, title },
                submitted: false,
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
        SidebarAction::HoverSearch(over) => {
            if over && !app.reduced_motion.get() {
                app.sidebar.search_motion.restart();
            } else {
                app.sidebar.search_motion.snap_settled();
            }
        }
        SidebarAction::HoverWorkspace(ws) => app.sidebar.hovered_workspace = ws,
        SidebarAction::HoverSession(sid) => app.sidebar.hovered_session = sid,
        SidebarAction::OpenWorkspaceMenu { workspace_root, x, y } => {
            app.sidebar.context_menu = Some(SidebarContextMenu::Workspace { workspace_root, x, y });
        }
        SidebarAction::OpenSessionMenu { session_id, title, x, y } => {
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

pub(in crate::ui) fn submit_removal(app: &mut DesktopApp) {
    let (Some(dialog), Some(bridge)) = (app.removal_dialog.as_mut(), app.bridge.as_ref()) else {
        return;
    };
    if !app.store.begin_pending(dialog.target.action()) {
        return;
    }
    dialog.submitted = true;
    match &dialog.target {
        RemovalTarget::Session { session_id, .. } => bridge.delete_session(session_id.clone()),
        RemovalTarget::Workspace(ws) => {
            app.store.record_workspace_removal(&ws.root);
            bridge.remove_workspace(ws.root.clone());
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
            app.store.toggle_status_panel();
            sync_right_rail_open(app);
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
