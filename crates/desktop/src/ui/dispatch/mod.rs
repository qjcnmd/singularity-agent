mod composer;
mod images;
mod panels;
mod settings;
mod sidebar;
#[cfg(test)]
mod tests;

use std::time::Instant;

use protocol::{HistoryItem, HistoryMessageRole};
use rune::TextEdit;

use crate::state::drafts::{InputTriggerKind, filter_file_candidates, filter_skill_candidates};
use crate::state::prefs::ViewportAnchor;
use crate::state::workspace::workspace_key;
use crate::state::{PendingAction, TimelineItem, TimelineRow};

use super::annotations::{AnnotationsAction, apply_annotations_action};
use super::composer::{ComposerAction, active_composer_trigger, insert_trigger_candidate};
use super::conversation::QuestionCardEvent;
use super::conversation::{ConversationAction, apply_conversation_action};
use super::diagram_viewer::{DiagramViewerAction, apply_diagram_action};
use super::file_panel::FilePanelAction;
use super::header::HeaderAction;
use super::model_picker::ModelPickerAction;
use super::right_rail::RightRailAction;
use super::settings::{SettingsAction, SettingsSection};
use super::sidebar::{SidebarAction, SidebarContextMenu};
use super::{DesktopApp, ImageLightboxState, RemovalDialog, RemovalTarget};

pub use images::ImageCacheUi;
use images::{ensure_images_loaded, sync_active_draft_thumbnails, sync_decoded_images};

pub use composer::{
    handle_annotations, handle_composer, handle_conversation, handle_diagram, handle_model_picker,
};
pub(crate) use composer::{rect_close, sync_picker_effort};
pub use panels::{handle_file_panel, handle_right_rail};
pub(crate) use panels::{open_subagent_tab, sync_right_rail_open};
pub use settings::handle_settings;
use settings::open_settings_section;
pub(super) use sidebar::submit_removal;
pub use sidebar::{handle_header, handle_sidebar};

fn search_row<'a>(rows: &'a [TimelineRow], entry_id: &str, query: &str) -> Option<(&'a str, bool)> {
    // The search index combines text blocks. History gives each block its own row.
    let prefix = format!("{entry_id}:text:");
    let needle = query.to_lowercase();
    let mut first = None;
    for row in rows {
        if let TimelineItem::History(item) = &row.item
            && let HistoryItem::Message { id, text, role, .. } = item.as_ref()
            && id.starts_with(&prefix)
        {
            first.get_or_insert((row.key.as_str(), false));
            let folded = text.to_lowercase();
            if let Some(pos) = folded.find(&needle) {
                let hidden = *role == HistoryMessageRole::User
                    && folded[..pos].bytes().filter(|&b| b == b'\n').count()
                        >= super::conversation::USER_PREVIEW_LINE_COUNT;
                return Some((&row.key, hidden));
            }
        }
    }
    first
}

fn sync_search_landing(app: &mut DesktopApp) {
    let Some(target) = app.search_landing.as_mut() else {
        return;
    };
    if target.selection_request != app.store.selection_request()
        || app.store.active_session_id() != Some(target.session_id.as_str())
        || app.store.pending.session_load.is_error()
    {
        app.search_landing = None;
        return;
    }
    let action = PendingAction::SwitchBranch(target.session_id.clone());
    if app.store.is_pending(&action)
        || app.store.pending.session_load.is_loading()
        || app
            .store
            .backend
            .sync
            .session
            .as_ref()
            .is_none_or(|s| s.summary.thread_id != target.session_id)
    {
        return;
    }
    // Switching at a shared ancestor would select its newest descendant and leave the active branch.
    if let Some((key, hidden)) = search_row(app.store.active_timeline(), &target.entry_id, &target.query) {
        if hidden {
            app.conversation.expanded_keys.insert(key.to_owned());
        }
        app.conversation.pending_restore = Some(ViewportAnchor::Anchored {
            anchor_item_id: key.to_owned(),
            offset: -24.0,
        });
    } else if !target.branch_requested
        && let Some(bridge) = app.bridge.as_ref()
        && app.store.switch_branch(target.session_id.clone(), target.entry_id.clone(), bridge)
    {
        target.branch_requested = true;
        return;
    }
    app.search_landing = None;
}

pub fn sync_after_state_change(app: &mut DesktopApp) {
    let key = app.store.draft_key();
    if app.last_draft_key.as_deref() != key
        || (app.composer.input.text.is_empty() && !app.store.input_draft().text.is_empty())
    {
        app.last_draft_key = key.map(str::to_owned);
        app.composer.input = TextEdit::new(app.store.input_draft().text.clone());
        app.composer.suggestions_open = false;
        app.composer.suggestion_index = 0;
    }

    let sid = app.store.active_session_id().map(str::to_owned);
    let selection_changed = app.last_session_id != sid;
    if selection_changed {
        app.last_session_id = sid.clone();
        app.store.backend.file_tabs.close_subagents();
        app.right_rail.reset_for_session();
        app.annotations.editor = None;
        app.annotations.selected_text = None;
        app.annotations.selected_message_id = None;
        app.conversation.editing_message_id = None;
        app.conversation.inline_edit_request_seq = None;
        app.conversation.inline_edit_error = None;
        app.images.reset_for_session(sid.as_deref());
    }
    // A refresh can unmount the document while the selection stays the same.
    if app.store.backend.sync.session.is_none() || selection_changed {
        app.conversation.pending_scroll_save = None;
        app.conversation.pending_restore = sid
            .as_deref()
            .map(|id| app.store.backend.prefs.viewport_anchors.get(id).cloned().unwrap_or_default());
        app.conversation.initial_anchor = app.conversation.pending_restore.clone().unwrap_or_default();
    }
    sync_search_landing(app);

    sync_decoded_images(app);
    app.sync_math_awake();

    if let Some(bootstrap) = app.store.backend.sync.bootstrap.as_ref() {
        app.sidebar
            .expanded_workspaces
            .retain(|root| bootstrap.sessions_by_workspace.contains_key(&workspace_key(root)));
    }

    for comp in std::mem::take(&mut app.store.pending.rewind_completions) {
        let matches_editor = app.store.active_session_id() == Some(comp.session_id.as_str())
            && app.conversation.editing_message_id.as_deref() == Some(comp.message_id.as_str())
            && app.conversation.inline_edit_request_seq == Some(comp.edit_seq);
        if matches_editor {
            app.conversation.inline_edit_request_seq = None;
            if let Some(err) = comp.error {
                app.conversation.inline_edit_error = Some(err);
            } else {
                app.conversation.inline_edit_error = None;
                app.conversation.editing_message_id = None;
                app.conversation.inline_edit = TextEdit::new("");
            }
        }
    }

    refresh_composer_candidates(app);
    app.composer.close_empty_group_popover(&app.store, app.reduced_motion.get());
    sync_picker_effort(app, true);

    if settings::sync_settings_after_state_change(app) {
        app.store.refresh_context_preview(app.bridge.as_ref());
    }
    if let Some(session) = app.store.backend.sync.session.as_mut()
        && std::mem::take(&mut session.compaction_committed)
    {
        app.right_rail.compact_confirming = false;
    }
    if let Some(dialog) = app.removal_dialog.as_ref()
        && dialog.submitted
    {
        let action = dialog.target.action();
        if !app.store.is_pending(&action) && !app.store.pending.action_errors.contains_key(&action) {
            app.removal_dialog = None;
        }
    }
}

pub fn resync_all(app: &mut DesktopApp) {
    app.store.backend.workspace_changes.clear(None);
    app.store.backend.context_preview.clear();
    app.store.pending.context_previews.clear();
    app.store.pending.file_reads.retain(|_, status| status.is_loading());
    app.images.clear_all_failures();
    if let Some(bridge) = app.bridge.as_ref() {
        app.store.resync(bridge);
    }
    ensure_data_loaded(app);
}

pub(super) fn retry_active_session(app: &mut DesktopApp) {
    if let Some(sid) = app.store.active_session_id().map(str::to_owned) {
        app.images.clear_session_failures(&sid);
    }
    if let Some(bridge) = app.bridge.as_ref() {
        app.store.retry_session(bridge);
    }
}

pub fn ensure_data_loaded(app: &mut DesktopApp) {
    let Some(bridge) = &app.bridge else {
        return;
    };
    app.store.sync_subagent_detail(bridge);
    if app.right_rail.context_open {
        app.store.ensure_session_context(bridge);
    }
    app.store.ensure_workspace_data(bridge);
    app.store.ensure_file_tab(bridge);
    ensure_images_loaded(app);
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
            let catalog = ws.as_deref().and_then(|r| app.store.backend.skills.get(r, now));
            app.composer.skill_candidates = catalog
                .map(|c| filter_skill_candidates(c, &trig.query).into_iter().cloned().collect())
                .unwrap_or_default();
        }
        InputTriggerKind::File => {
            app.composer.skill_candidates.clear();
            let changed: Vec<String> = ws
                .as_deref()
                .and_then(|r| app.store.backend.workspace_changes.latest_changed_files(r))
                .map(|files| files.iter().map(|f| f.path.clone()).collect())
                .unwrap_or_default();
            app.composer.file_candidates =
                filter_file_candidates(&changed, &trig.query).into_iter().map(str::to_owned).collect();
        }
    }
}
