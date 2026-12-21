use std::time::Instant;

use protocol::{
    ImageUpload, MessageAnnotation, MessageInput, SessionRewindParams, SessionStartParams, SessionTextParams,
};

use crate::bridge::Bridge;
use crate::state::annotations::DraftAnnotation;
use crate::state::annotations::active_message_annotations;
use crate::state::copy::{SELECT_MODEL_FIRST, UNKNOWN_ERROR_MESSAGE};
use crate::state::events::dispatch_draft_write;
use crate::state::prefs::{
    AccentId, ModelPickerStyle, RightRailTab, ThemeMode, ViewportAnchor, clamp_file_panel_width,
    clamp_sidebar_width, normalize_message_font_size,
};
use crate::state::{AppStore, LoadStatus, ToastKind, ToastMessage, origin_rewind, origin_session};

impl AppStore {
    pub fn select_session(&mut self, session_id: &str, bridge: &Bridge) {
        self.flush_pending_delta();
        let workspace_root = self.sync.bootstrap.as_ref().and_then(|b| {
            b.sessions_by_workspace
                .iter()
                .find(|(_, list)| list.iter().any(|s| s.thread_id == session_id))
                .map(|(ws, _)| ws.clone())
        });
        let Some(workspace_root) = workspace_root else {
            return;
        };
        self.selection_request += 1;
        if self.prefs.selected_session_id.as_deref() == Some(session_id) {
            if self.sync.session.is_none() {
                self.latest_read_id =
                    Some(bridge.read_session(session_id.to_owned(), Some(self.next_focus_seq())));
                self.session_load = LoadStatus::Loading;
            }
            return;
        }
        let ws_changed = self.prefs.selected_workspace_root.as_deref() != Some(workspace_root.as_str());
        self.prefs.selected_workspace_root = Some(workspace_root);
        self.prefs.selected_session_id = Some(session_id.to_owned());
        self.sync.session = None;
        self.session_load = LoadStatus::Loading;
        self.unread_sessions.remove(session_id);
        if ws_changed {
            self.file_panel_hidden = true;
        }
        self.save_prefs_now(bridge);
        self.latest_read_id = Some(bridge.read_session(session_id.to_owned(), Some(self.next_focus_seq())));
    }

    pub fn new_task(&mut self, workspace_root: Option<String>, bridge: Option<&Bridge>) {
        self.flush_pending_delta();
        let Some(root) = workspace_root.or_else(|| self.prefs.selected_workspace_root.clone()) else {
            return;
        };
        self.selection_request += 1;
        self.latest_read_id = None;
        let ws_changed = self.prefs.selected_workspace_root.as_deref() != Some(root.as_str());
        self.prefs.selected_workspace_root = Some(root.clone());
        self.prefs.selected_session_id = None;
        self.sync.session = None;
        self.session_load = LoadStatus::Idle;
        if ws_changed {
            self.file_panel_hidden = true;
        }
        self.prefs.sidebar_view.collapsed.retain(|id| id != &root);
        if let Some(b) = bridge {
            self.save_prefs_now(b);
            b.set_focused_session(None, Some(self.next_focus_seq()));
        }
        self.flush_queued_frames();
    }

    pub fn submit_draft(&mut self, bridge: &Bridge, now: Instant) -> bool {
        if !self.submission_state().can_submit {
            return false;
        }
        let (Some(workspace_root), Some(key)) =
            (self.prefs.selected_workspace_root.clone(), self.draft_key().map(str::to_owned))
        else {
            return false;
        };
        let draft = self.drafts.get(&key).clone();
        let session_id = self.prefs.selected_session_id.clone();
        let selection = self.model_selection();
        let origin = origin_session(session_id.as_deref());
        if !self.begin_pending("session.submit", &origin) {
            return false;
        }
        self.set_viewport_anchor(ViewportAnchor::Following, now);
        if let Some(write) = self.drafts.clear_if_unchanged(&key, &draft, now) {
            dispatch_draft_write(bridge, write);
        }
        self.in_flight_submit = Some((key, draft.clone()));
        match session_id {
            None => {
                let Some(selection) = selection else {
                    self.finish_pending("session.submit", &origin);
                    self.restore_failed_submit(now);
                    self.report_error(SELECT_MODEL_FIRST, origin);
                    return false;
                };
                bridge.start_session(
                    SessionStartParams {
                        workspace_root,
                        selection,
                        text: draft.text,
                        images: draft.images,
                        files: draft.files,
                        disabled_modules: self.prefs.disabled_modules.clone(),
                    },
                    self.selection_request,
                );
            }
            Some(id) => {
                let annotations: Vec<MessageAnnotation> = active_message_annotations(&draft.annotations);
                bridge.submit_session(SessionTextParams {
                    session_id: id,
                    message: MessageInput {
                        text: draft.text,
                        images: draft.images,
                        files: draft.files,
                        annotations,
                    },
                });
            }
        }
        true
    }

    pub fn set_draft_text(&mut self, text: String, now: Instant) {
        if let Some(key) = self.draft_key().map(str::to_owned) {
            let mut draft = self.drafts.get(&key).clone();
            draft.text = text;
            self.drafts.set(&key, draft, now);
        }
    }

    pub fn add_draft_image(&mut self, image: ImageUpload, now: Instant) {
        if let Some(key) = self.draft_key().map(str::to_owned) {
            let mut draft = self.drafts.get(&key).clone();
            draft.images.push(image);
            self.drafts.set(&key, draft, now);
        }
    }

    pub fn add_annotation(&mut self, annotation: DraftAnnotation, now: Instant) {
        if self.prefs.selected_session_id.is_some()
            && let Some(key) = self.draft_key().map(str::to_owned)
        {
            let mut draft = self.drafts.get(&key).clone();
            draft.annotations.push(annotation);
            self.drafts.set(&key, draft, now);
        }
    }

    pub fn update_annotation(&mut self, id: &str, comment: String, now: Instant) {
        if let Some(key) = self.draft_key().map(str::to_owned) {
            let mut draft = self.drafts.get(&key).clone();
            if let Some(item) = draft.annotations.iter_mut().find(|a| a.id == id) {
                item.comment = comment;
                self.drafts.set(&key, draft, now);
            }
        }
    }

    pub fn set_annotation_resolved(&mut self, id: &str, resolved: bool, now: Instant) {
        if let Some(key) = self.draft_key().map(str::to_owned) {
            let mut draft = self.drafts.get(&key).clone();
            if let Some(item) = draft.annotations.iter_mut().find(|a| a.id == id) {
                item.resolved = resolved;
                self.drafts.set(&key, draft, now);
            }
        }
    }

    pub fn remove_annotation(&mut self, id: &str, now: Instant) {
        if let Some(key) = self.draft_key().map(str::to_owned) {
            let mut draft = self.drafts.get(&key).clone();
            let before = draft.annotations.len();
            draft.annotations.retain(|a| a.id != id);
            if draft.annotations.len() != before {
                self.drafts.set(&key, draft, now);
            }
        }
    }

    pub fn rewind_session(&mut self, params: SessionRewindParams, bridge: &Bridge) -> bool {
        let session_id = params.session_id.clone();
        let origin = origin_rewind(&session_id);
        if !self.begin_pending("session.rewind", &origin) {
            return false;
        }
        if self.prefs.selected_session_id.as_deref() == Some(session_id.as_str()) {
            self.pending_delta = None;
            self.buffering_session_frames += 1;
        }
        bridge.rewind_session(params);
        true
    }

    pub fn switch_branch(&mut self, session_id: String, entry_id: String, bridge: &Bridge) -> bool {
        let origin = origin_session(Some(&session_id));
        if !self.begin_pending("session.switchBranch", &origin) {
            return false;
        }
        if self.prefs.selected_session_id.as_deref() == Some(session_id.as_str()) {
            self.pending_delta = None;
            self.buffering_session_frames += 1;
        }
        bridge.switch_branch(session_id, entry_id);
        true
    }

    pub fn set_theme(&mut self, theme: ThemeMode, bridge: Option<&Bridge>) {
        self.prefs.theme = theme;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_accent_color(&mut self, accent: AccentId, bridge: Option<&Bridge>) {
        self.prefs.accent_color = accent;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_model_picker_style(&mut self, style: ModelPickerStyle, bridge: Option<&Bridge>) {
        self.prefs.model_picker_style = style;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_message_font_size(&mut self, size: f32, bridge: Option<&Bridge>) -> f32 {
        let normalized = normalize_message_font_size(size);
        self.prefs.message_font_size = normalized;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
        normalized
    }

    pub fn set_sidebar_width(&mut self, width: f32, now: Instant) {
        self.prefs.sidebar_width = clamp_sidebar_width(width);
        self.prefs_debouncer.schedule(now);
    }

    pub fn set_file_panel_width(&mut self, width: f32, now: Instant) {
        self.prefs.file_panel_width = clamp_file_panel_width(width, self.viewport_width);
        self.prefs_debouncer.schedule(now);
    }

    pub fn toggle_sidebar(&mut self, bridge: Option<&Bridge>) {
        self.prefs.sidebar_collapsed = !self.prefs.sidebar_collapsed;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_right_rail(&mut self, open: bool, tab: RightRailTab, bridge: Option<&Bridge>) {
        self.prefs.right_rail_open = open;
        self.prefs.right_rail_tab = tab;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_viewport_anchor(&mut self, anchor: ViewportAnchor, now: Instant) {
        let Some(id) = self.prefs.selected_session_id.clone() else {
            return;
        };
        self.anchor_revision += 1;
        if self.prefs.viewport_anchors.get(&id).is_some_and(|prev| *prev == anchor) {
            return;
        }
        match anchor {
            ViewportAnchor::Following => {
                self.prefs.viewport_anchors.remove(&id);
            }
            anchored @ ViewportAnchor::Anchored { .. } => {
                self.prefs.viewport_anchors.insert(id, anchored);
            }
        }
        self.prefs_debouncer.schedule(now);
    }

    pub fn open_file_tab(&mut self, path: &str, cwd: &str, title: Option<&str>) {
        let user_home = self.sync.bootstrap.as_ref().and_then(|b| b.user_home.as_deref());
        if self.file_tabs.open_file(path, cwd, user_home, title) {
            self.file_panel_hidden = false;
            self.prefs.right_rail_open = true;
            self.prefs.right_rail_tab = RightRailTab::Files;
            self.settings_modal.open = false;
        }
    }

    pub fn open_changed_files_tab(&mut self, cwd: &str, focus_path: Option<String>) {
        self.file_tabs.open_changed_files(cwd, focus_path);
        self.file_panel_hidden = false;
        self.prefs.right_rail_open = true;
        self.prefs.right_rail_tab = RightRailTab::Files;
        self.settings_modal.open = false;
    }

    pub fn push_toast(&mut self, kind: ToastKind, message: impl Into<String>) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(ToastMessage { id, kind, message: message.into() });
    }

    pub fn dismiss_toast(&mut self, id: u64) {
        self.toasts.retain(|t| t.id != id);
    }

    pub fn report_error(&mut self, message: impl Into<String>, origin: String) {
        let msg = message.into();
        let display = if msg.is_empty() {
            UNKNOWN_ERROR_MESSAGE.to_owned()
        } else {
            msg
        };
        self.action_errors.insert(origin.clone(), display);
        self.action_error_origin = Some(origin);
    }

    pub fn clear_error(&mut self, origin: &str) {
        self.action_errors.remove(origin);
        if self.action_error_origin.as_deref() == Some(origin) {
            self.action_error_origin = None;
        }
    }
}
