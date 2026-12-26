use std::time::Instant;

use protocol::{
    MessageAnnotation, MessageInput, ModelSelection, SessionRewindParams, SessionStartParams,
    SessionTextParams, UserQuestionAnswer,
};

use crate::bridge::Bridge;
use crate::state::annotations::{DraftAnnotation, active_message_annotations};
use crate::state::copy::{SELECT_MODEL_FIRST, UNKNOWN_ERROR_MESSAGE};
use crate::state::drafts::Draft;
use crate::state::events::dispatch_draft_write;
use crate::state::prefs::{
    AccentId, ModelPickerStyle, ThemeMode, ViewportAnchor, clamp_file_panel_width, clamp_sidebar_width,
    normalize_message_font_size,
};
use crate::state::workspace::workspace_key;
use crate::state::{AppStore, LoadStatus, PendingAction, ToastMessage};

impl AppStore {
    pub(super) fn request_session_read(&mut self, session_id: String, bridge: &Bridge, set_loading: bool) {
        self.pending.latest_read_id = Some(bridge.read_session(session_id, Some(self.next_focus_seq())));
        if set_loading {
            self.pending.session_load = LoadStatus::Loading;
        }
    }

    pub fn retry_session(&mut self, bridge: &Bridge) -> bool {
        let Some(session_id) = self.backend.prefs.selected_session_id.clone() else {
            return false;
        };
        self.flush_pending_delta();
        self.request_session_read(session_id, bridge, true);
        true
    }

    pub fn select_session(&mut self, session_id: &str, bridge: &Bridge) -> bool {
        self.flush_pending_delta();
        let workspace_root = self.backend.sync.bootstrap.as_ref().and_then(|b| {
            b.sessions_by_workspace
                .iter()
                .find(|(_, list)| list.iter().any(|s| s.thread_id == session_id))
                .map(|(ws, _)| ws.clone())
        });
        let Some(workspace_root) = workspace_root else {
            return false;
        };
        self.pending.selection_request += 1;
        if self.backend.prefs.selected_session_id.as_deref() == Some(session_id) {
            if self.backend.sync.session.is_none() {
                self.request_session_read(session_id.to_owned(), bridge, true);
            }
            return true;
        }
        let ws_changed =
            self.backend.prefs.selected_workspace_root.as_deref() != Some(workspace_root.as_str());
        self.backend.prefs.selected_workspace_root = Some(workspace_root);
        self.backend.prefs.selected_session_id = Some(session_id.to_owned());
        self.backend.sync.session = None;
        self.clear_timeline_cache();
        self.ui.unread_sessions.remove(session_id);
        self.backend.drafts.evict_clean_inactive(Some(session_id));
        if ws_changed {
            self.backend.file_panel_hidden = true;
        }
        self.save_prefs_now(bridge);
        self.request_session_read(session_id.to_owned(), bridge, true);
        true
    }

    pub fn new_task(&mut self, workspace_root: Option<String>, bridge: Option<&Bridge>) {
        self.flush_pending_delta();
        let Some(root) = workspace_root.or_else(|| self.backend.prefs.selected_workspace_root.clone()) else {
            return;
        };
        self.pending.selection_request += 1;
        self.pending.latest_read_id = None;
        let ws_changed = self.backend.prefs.selected_workspace_root.as_deref() != Some(root.as_str());
        self.backend.prefs.selected_workspace_root = Some(root.clone());
        self.backend.prefs.selected_session_id = None;
        self.backend.sync.session = None;
        self.clear_timeline_cache();
        self.pending.session_load = LoadStatus::Idle;
        self.backend.drafts.evict_clean_inactive(Some("new-task"));
        if ws_changed {
            self.backend.file_panel_hidden = true;
        }
        let root_key = workspace_key(&root);
        self.backend
            .prefs
            .sidebar_view
            .collapsed
            .retain(|id| id != &root && workspace_key(id) != root_key);
        if let Some(b) = bridge {
            self.save_prefs_now(b);
            b.set_focused_session(None, Some(self.next_focus_seq()));
        }
    }

    pub fn submit_draft(&mut self, bridge: &Bridge, now: Instant) -> bool {
        if !self.submission_state().can_submit {
            return false;
        }
        let (Some(workspace_root), Some(key)) =
            (self.backend.prefs.selected_workspace_root.clone(), self.draft_key().map(str::to_owned))
        else {
            return false;
        };
        let draft = self.backend.drafts.get(&key).clone();
        let session_id = self.backend.prefs.selected_session_id.clone();
        let selection = self.model_selection();
        let pending = PendingAction::SubmitSession(session_id.clone());
        let origin = pending.origin();
        if !self.begin_pending(pending.clone()) {
            return false;
        }
        self.set_viewport_anchor(ViewportAnchor::Following, now);
        dispatch_draft_write(bridge, self.backend.drafts.remove(vec![key.clone()]));
        self.pending.in_flight_submits.insert(origin.clone(), (key, draft.clone()));
        match session_id {
            None => {
                let Some(selection) = selection else {
                    self.finish_pending(&pending);
                    self.restore_failed_submit(&origin, now);
                    self.push_toast(SELECT_MODEL_FIRST);
                    return false;
                };
                bridge.start_session(
                    SessionStartParams {
                        workspace_root,
                        selection,
                        input: MessageInput {
                            text: draft.text,
                            images: draft.images,
                            files: draft.files,
                            annotations: active_message_annotations(&draft.annotations),
                        },
                        disabled_modules: self.backend.prefs.disabled_modules.clone(),
                    },
                    self.pending.selection_request,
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

    pub(crate) fn edit_draft(&mut self, now: Instant, f: impl FnOnce(&mut Draft) -> bool) {
        if let Some(key) = self.ready_draft_key().map(str::to_owned) {
            self.backend.drafts.edit(&key, now, f);
        }
    }

    pub fn set_draft_text(&mut self, text: String, now: Instant) {
        self.edit_draft(now, |draft| {
            if draft.text == text {
                return false;
            }
            draft.text = text;
            true
        });
    }

    pub fn add_annotation(&mut self, annotation: DraftAnnotation, now: Instant) {
        if self.backend.prefs.selected_session_id.is_some() {
            self.edit_draft(now, |draft| {
                draft.annotations.push(annotation);
                true
            });
        }
    }

    pub fn update_annotation(&mut self, id: &str, comment: String, now: Instant) {
        self.edit_draft(now, |draft| {
            let Some(item) = draft.annotations.iter_mut().find(|a| a.id == id) else {
                return false;
            };
            item.comment = comment;
            true
        });
    }

    pub fn set_annotation_resolved(&mut self, id: &str, resolved: bool, now: Instant) {
        self.edit_draft(now, |draft| {
            let Some(item) = draft.annotations.iter_mut().find(|a| a.id == id) else {
                return false;
            };
            item.resolved = resolved;
            true
        });
    }

    pub fn remove_annotation(&mut self, id: &str, now: Instant) {
        self.edit_draft(now, |draft| {
            let before = draft.annotations.len();
            draft.annotations.retain(|a| a.id != id);
            draft.annotations.len() != before
        });
    }

    pub fn abort_session(&mut self, session_id: String, bridge: &Bridge) -> bool {
        if !self.begin_pending(PendingAction::AbortSession(session_id.clone())) {
            return false;
        }
        bridge.abort_session(session_id);
        true
    }

    pub fn compact_session(&mut self, session_id: String, bridge: &Bridge) -> bool {
        if !self.begin_pending(PendingAction::CompactSession(session_id.clone())) {
            return false;
        }
        bridge.compact_session(session_id);
        true
    }

    pub fn toggle_subagent(&mut self, agent_id: String, bridge: &Bridge) {
        let Some(view) = self.backend.sync.session.as_mut() else {
            return;
        };
        view.subagent_detail = if view.subagent_detail.as_ref().is_some_and(|d| d.agent_id == agent_id) {
            None
        } else {
            Some(super::execution::SubagentDetail { agent_id, seq: None, history: None })
        };
        self.refresh_subagent(bridge);
    }

    pub(super) fn sync_subagent_detail(&mut self, bridge: &Bridge) {
        let selected = self.backend.sync.session.as_ref().and_then(|s| s.subagent_detail.as_ref());
        if selected.is_some_and(|detail| detail.seq.is_none()) {
            self.refresh_subagent(bridge);
        }
    }

    pub fn refresh_subagent(&mut self, bridge: &Bridge) {
        let seq = self.next_rpc_seq();
        if let Some(view) = self.backend.sync.session.as_mut()
            && let Some(detail) = view.subagent_detail.as_mut()
        {
            detail.seq = Some(seq);
            bridge.read_subagent(view.summary.thread_id.clone(), detail.agent_id.clone(), seq);
        }
    }

    pub fn stop_subagent(&mut self, agent_id: String, bridge: &Bridge) {
        if let Some(session_id) = self.active_session_id().map(str::to_owned)
            && self.begin_pending(PendingAction::StopSubagent {
                session_id: session_id.clone(),
                agent_id: agent_id.clone(),
            })
        {
            bridge.stop_subagent(session_id, agent_id);
        }
    }

    pub fn stop_background_task(&mut self, session_id: String, task_id: String, bridge: &Bridge) -> bool {
        if !self.begin_pending(PendingAction::StopBackgroundTask {
            session_id: session_id.clone(),
            task_id: task_id.clone(),
        }) {
            return false;
        }
        bridge.stop_background_task(session_id, task_id);
        true
    }

    pub fn answer_question(
        &mut self,
        session_id: String,
        item_id: String,
        answers: Vec<UserQuestionAnswer>,
        bridge: &Bridge,
    ) -> bool {
        if !self.begin_pending(PendingAction::AnswerQuestion {
            session_id: session_id.clone(),
            item_id: item_id.clone(),
        }) {
            return false;
        }
        bridge.answer_question(session_id, item_id, answers);
        true
    }

    pub fn update_session_settings(
        &mut self,
        session_id: String,
        selection: ModelSelection,
        bridge: &Bridge,
    ) -> bool {
        if !self.begin_pending(PendingAction::UpdateSessionSettings(session_id.clone())) {
            return false;
        }
        bridge.update_session_settings(session_id, selection);
        true
    }

    pub fn rewind_session(&mut self, params: SessionRewindParams, bridge: &Bridge) -> Option<u64> {
        let session_id = params.session_id.clone();
        if !self.begin_pending(PendingAction::RewindSession(session_id.clone())) {
            return None;
        }
        let edit_seq = self.next_rpc_seq();
        self.clear_pending_delta_for(&session_id);
        bridge.rewind_session(params, edit_seq);
        Some(edit_seq)
    }

    pub fn switch_branch(&mut self, session_id: String, entry_id: String, bridge: &Bridge) -> bool {
        if !self.begin_pending(PendingAction::SwitchBranch(session_id.clone())) {
            return false;
        }
        self.clear_pending_delta_for(&session_id);
        bridge.switch_branch(session_id, entry_id);
        true
    }

    pub fn set_theme(&mut self, theme: ThemeMode, bridge: Option<&Bridge>) {
        self.backend.prefs.theme = theme;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_accent_color(&mut self, accent: AccentId, bridge: Option<&Bridge>) {
        self.backend.prefs.accent_color = accent;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_model_picker_style(&mut self, style: ModelPickerStyle, bridge: Option<&Bridge>) {
        self.backend.prefs.model_picker_style = style;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_message_font_size(&mut self, size: f32, bridge: Option<&Bridge>) -> f32 {
        let normalized = normalize_message_font_size(size);
        self.backend.prefs.message_font_size = normalized;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
        normalized
    }

    pub fn set_sidebar_width(&mut self, width: f32, now: Instant) {
        self.backend.prefs.sidebar_width = clamp_sidebar_width(width);
        self.ui.prefs_debouncer.schedule(now);
    }

    pub fn set_file_panel_width(&mut self, width: f32, now: Instant) {
        self.backend.prefs.file_panel_width = clamp_file_panel_width(width, self.ui.viewport_width);
        self.ui.prefs_debouncer.schedule(now);
    }

    pub fn toggle_sidebar(&mut self, bridge: Option<&Bridge>) {
        self.backend.prefs.sidebar_collapsed = !self.backend.prefs.sidebar_collapsed;
        if let Some(b) = bridge {
            self.save_prefs_now(b);
        }
    }

    pub fn set_viewport_anchor(&mut self, anchor: ViewportAnchor, now: Instant) {
        let Some(id) = self.backend.prefs.selected_session_id.clone() else {
            return;
        };
        if self.backend.prefs.viewport_anchors.get(&id).is_some_and(|prev| *prev == anchor) {
            return;
        }
        match anchor {
            ViewportAnchor::Following => {
                if self.backend.prefs.viewport_anchors.remove(&id).is_none() {
                    return;
                }
            }
            anchored @ ViewportAnchor::Anchored { .. } => {
                self.backend.prefs.viewport_anchors.insert(id, anchored);
            }
        }
        self.ui.prefs_debouncer.schedule(now);
    }

    pub fn open_file_tab(&mut self, path: &str, cwd: &str, title: Option<&str>) {
        let user_home = self.backend.sync.bootstrap.as_ref().and_then(|b| b.user_home.as_deref());
        if self.backend.file_tabs.open_file(path, cwd, user_home, title) {
            self.backend.file_panel_hidden = false;
            self.ui.settings_modal_open = false;
        }
    }

    pub fn open_changed_files_tab(&mut self, cwd: &str, focus_path: Option<String>) {
        self.backend.file_tabs.open_changed_files(cwd, focus_path);
        self.backend.file_panel_hidden = false;
        self.ui.settings_modal_open = false;
    }

    pub fn push_toast(&mut self, message: impl Into<String>) {
        let msg = message.into();
        let display = if msg.is_empty() {
            UNKNOWN_ERROR_MESSAGE.to_owned()
        } else {
            msg
        };
        let id = self.ui.next_toast_id;
        self.ui.next_toast_id += 1;
        self.ui.toasts.push(ToastMessage { id, message: display });
    }

    pub fn dismiss_toast(&mut self, id: u64) {
        self.ui.toasts.retain(|t| t.id != id);
    }

    pub fn report_error(&mut self, message: impl Into<String>, origin: String) {
        let msg = message.into();
        let display = if msg.is_empty() {
            UNKNOWN_ERROR_MESSAGE.to_owned()
        } else {
            msg
        };
        self.pending.action_errors.insert(origin, display);
    }

    fn next_rpc_seq(&mut self) -> u64 {
        self.pending.rpc_seq += 1;
        self.pending.rpc_seq
    }

    pub fn begin_context_preview(&mut self, workspace_root: &str) -> u64 {
        let seq = self.next_rpc_seq();
        self.pending.context_preview_req_seq.insert(workspace_key(workspace_root), seq);
        seq
    }

    pub fn refresh_context_preview(&mut self, bridge: Option<&Bridge>) {
        let Some(ws) = self.active_workspace().map(str::to_owned) else {
            self.backend.context_preview.clear();
            self.pending.context_preview_req_seq.clear();
            self.pending.context_preview_errors.clear();
            return;
        };
        let ws_key = workspace_key(&ws);
        self.backend.context_preview.retain(|k, _| k == &ws_key);
        self.pending.context_preview_errors.remove(&ws_key);
        if let Some(b) = bridge {
            let seq = self.begin_context_preview(&ws);
            b.context_preview(ws, seq);
        }
    }

    pub fn begin_discover_models(&mut self) -> u64 {
        let seq = self.next_rpc_seq();
        self.pending.discover_models_req_seq = seq;
        self.pending.discovered_models_result = None;
        seq
    }

    pub fn cancel_discover_models(&mut self) {
        let _ = self.begin_discover_models();
    }

    pub(crate) fn subagent_settings_to_save(&self) -> Option<&protocol::SubagentSettings> {
        let options = self.backend.subagent_options.as_ref()?;
        let draft = self.ui.subagent_draft.as_ref().unwrap_or(&options.settings);
        (!self.pending.subagent_settings_busy && (options.notice.is_some() || draft != &options.settings))
            .then_some(draft)
    }

    pub fn begin_save_web_search(&mut self) -> u64 {
        self.next_rpc_seq()
    }

    pub fn begin_save_instructions(&mut self, workspace_root: Option<&str>) -> u64 {
        let seq = self.next_rpc_seq();
        let key = workspace_root.map(workspace_key);
        self.pending.instructions_save_req_seq.insert(key, seq);
        seq
    }

    pub fn record_workspace_removal(&mut self, root: &str) {
        let key = workspace_key(root);
        let ids: Vec<String> =
            self.sessions_for_workspace(root).iter().map(|s| s.thread_id.clone()).collect();
        if !ids.is_empty() {
            self.record_removed_ws_sessions(key, ids);
        }
    }

    pub(super) fn record_removed_ws_sessions(&mut self, key: String, ids: Vec<String>) {
        if self.ui.recently_removed_ws_sessions.len() >= crate::state::MAX_REMOVED_WS_SNAPSHOTS
            && !self.ui.recently_removed_ws_sessions.contains_key(&key)
            && let Some(oldest) = self.ui.recently_removed_ws_sessions.keys().next().cloned()
        {
            self.ui.recently_removed_ws_sessions.remove(&oldest);
        }
        self.ui.recently_removed_ws_sessions.insert(key, ids);
    }
}
