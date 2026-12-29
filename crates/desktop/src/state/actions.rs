use std::time::Instant;

use protocol::{
    MessageInput, ModelSelection, SessionRewindParams, SessionStartParams, SessionTextParams,
    UserQuestionAnswer,
};

use crate::bridge::Bridge;
use crate::state::annotations::{DraftAnnotation, active_message_annotations};
use crate::state::copy::{SELECT_MODEL_FIRST, display_error};
use crate::state::drafts::Draft;
use crate::state::execution::SessionContext;
use crate::state::pending::ReadStatus;
use crate::state::prefs::{
    AccentId, ModelPickerStyle, ThemeMode, ViewportAnchor, clamp_file_panel_width, clamp_sidebar_width,
    normalize_message_font_size,
};
use crate::state::workspace::{DiffRequest, FileTab, SkillDetail, workspace_doc_key, workspace_key};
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
        self.set_viewport_anchor(ViewportAnchor::Following, now);
        if let Some(session_id) = self.backend.prefs.selected_session_id.clone() {
            let message = self.take_submission(&session_id);
            bridge.submit_session(SessionTextParams { session_id, message });
        } else {
            let Some(selection) = self.model_selection().cloned() else {
                self.push_toast(SELECT_MODEL_FIRST);
                return false;
            };
            let Some(workspace_root) = self.backend.prefs.selected_workspace_root.clone() else {
                return false;
            };
            bridge.start_session(
                SessionStartParams {
                    workspace_root,
                    selection,
                    input: self.take_submission(super::NEW_TASK_DRAFT),
                    disabled_modules: self.backend.prefs.disabled_modules.clone(),
                },
                self.pending.selection_request,
            );
        }
        true
    }

    fn take_submission(&mut self, key: &str) -> MessageInput {
        let draft = self.ui.drafts.remove(key).expect("submittable draft");
        let message = MessageInput {
            text: draft.text.clone(),
            images: draft.images.iter().map(|image| image.upload().as_ref().clone()).collect(),
            files: draft.files.clone(),
            annotations: active_message_annotations(&draft.annotations),
        };
        self.pending.in_flight_submits.insert(key.to_owned(), draft);
        message
    }

    pub(crate) fn edit_draft(&mut self, f: impl FnOnce(&mut Draft)) {
        if let Some(key) = self.draft_key().map(str::to_owned) {
            self.ui.drafts.edit(&key, f);
        }
    }

    pub fn set_draft_text(&mut self, text: String) {
        self.edit_draft(|draft| draft.text = text);
    }

    pub fn add_annotation(&mut self, annotation: DraftAnnotation) {
        if self.backend.prefs.selected_session_id.is_some() {
            self.edit_draft(|draft| draft.annotations.push(annotation));
        }
    }

    pub fn update_annotation(&mut self, id: &str, comment: String) {
        self.edit_draft(|draft| {
            if let Some(item) = draft.annotations.iter_mut().find(|a| a.id == id) {
                item.comment = comment;
            }
        });
    }

    pub fn set_annotation_resolved(&mut self, id: &str, resolved: bool) {
        self.edit_draft(|draft| {
            if let Some(item) = draft.annotations.iter_mut().find(|a| a.id == id) {
                item.resolved = resolved;
            }
        });
    }

    pub fn remove_annotation(&mut self, id: &str) {
        self.edit_draft(|draft| draft.annotations.retain(|a| a.id != id));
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

    pub(crate) fn sync_subagent_detail(&mut self, bridge: &Bridge) {
        let Some(view) = self.backend.sync.session.as_mut() else {
            bridge.stop_subagent_reader();
            return;
        };
        let target = match self.backend.file_tabs.active_tab() {
            Some(FileTab::Subagent { agent_id, .. }) if !self.backend.file_panel_hidden => Some(agent_id),
            _ => None,
        };
        let Some(agent_id) = target.filter(|id| view.subagents.iter().any(|a| &a.agent_id == *id)) else {
            view.subagent_detail = None;
            bridge.stop_subagent_reader();
            return;
        };
        let detail = &mut view.subagent_detail;
        detail.take_if(|d| &d.agent_id != agent_id);
        let detail = detail.get_or_insert_with(|| super::execution::SubagentDetail::new(agent_id.clone()));
        if detail.seq.is_none() {
            let seq = bridge.next_request_id();
            detail.seq = Some(seq);
            bridge.read_subagent(view.summary.thread_id.clone(), agent_id.clone(), seq);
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

    pub fn set_file_panel_width(&mut self, width: f32, stage_width: f32, now: Instant) {
        self.backend.prefs.file_panel_width = clamp_file_panel_width(width, stage_width);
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

    pub(crate) fn ensure_session_context(&mut self, bridge: &Bridge) {
        if self.status_panel_open()
            && let Some(session) = self.backend.sync.session.as_mut()
            && session.runtime.phase == protocol::SessionPhase::Idle
            && session.context == SessionContext::Missing
        {
            let request_id = bridge.next_request_id();
            session.context = SessionContext::Loading(request_id);
            bridge.inspect_session_context(session.summary.thread_id.clone(), request_id);
        }
    }

    pub(crate) fn ensure_workspace_data(&mut self, bridge: &Bridge) {
        let Some(ws) = self.active_workspace().map(str::to_owned) else {
            return;
        };
        let key = workspace_key(&ws);
        if (self.status_panel_open() || self.active_session_id().is_none())
            && !self.pending.context_previews.contains_key(&key)
            && !self.backend.context_preview.contains_key(&key)
        {
            self.request_context_preview(&ws, Some(bridge));
        }
        let stale = self.update_changes_version(key);
        self.backend.workspace_changes.load_files(bridge, &ws, stale);
    }

    pub(crate) fn ensure_file_tab(&mut self, bridge: &Bridge) {
        let Some(tab) = self.backend.file_tabs.active_tab() else {
            return;
        };
        match tab {
            FileTab::Subagent { .. } => {}
            FileTab::Changes { cwd, focus_path, .. } => {
                let changes = &mut self.backend.workspace_changes;
                changes.load_files(bridge, cwd, false);
                if let Some(path) = focus_path {
                    changes.set_expanded(cwd, path, true);
                    changes.load_diff(bridge, cwd, path, DiffRequest::Automatic);
                }
            }
            FileTab::File { cwd, path, .. } => {
                let key = workspace_doc_key(cwd, path);
                if !self.backend.open_documents.contains_key(&key)
                    && !self.pending.file_reads.contains_key(&key)
                {
                    self.read_document(bridge, cwd.clone(), path.clone());
                }
            }
        }
    }

    pub(crate) fn read_document(&mut self, bridge: &Bridge, cwd: String, path: String) {
        let seq = bridge.next_request_id();
        self.pending.file_reads.insert(workspace_doc_key(&cwd, &path), ReadStatus::Loading(seq));
        bridge.read_text_file(cwd, path, seq);
    }

    pub(crate) fn select_skill(&mut self, skill: Option<protocol::SkillMetadata>) {
        if let Some(skill) = self.ui.selected_skill.take() {
            let key = (skill.workspace, skill.path);
            if matches!(self.pending.file_reads.get(&key), Some(ReadStatus::Loading(_)))
                && !self.backend.file_tabs.has_document(&key)
            {
                self.pending.file_reads.remove(&key);
            }
        }
        if let Some((skill, root)) = skill.zip(self.settings_workspace()) {
            let (workspace, path) = workspace_doc_key(root, &skill.path);
            self.ui.selected_skill = Some(SkillDetail { workspace, path, name: skill.name });
        }
    }

    pub(crate) fn close_file_tab(&mut self, id: &str) {
        let tabs = &mut self.backend.file_tabs;
        let document = tabs.tab(id).and_then(FileTab::document_key);
        tabs.close(id);
        if tabs.tabs.is_empty() {
            self.backend.file_panel_hidden = true;
        }
        let Some(key) = document else { return };
        let skill = self.ui.selected_skill.as_ref();
        if !tabs.has_document(&key) && skill.is_none_or(|s| s.workspace != key.0 || s.path != key.1) {
            self.backend.open_documents.remove(&key);
            self.pending.file_reads.remove(&key);
        }
    }

    pub fn open_file_tab(&mut self, path: &str, cwd: &str, title: Option<&str>) {
        let user_home = self.backend.sync.user_home();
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
        let id = self.ui.next_toast_id;
        self.ui.next_toast_id += 1;
        self.ui.toasts.push(ToastMessage {
            id,
            message: display_error(message.into()),
        });
    }

    pub fn dismiss_toast(&mut self, id: u64) {
        self.ui.toasts.retain(|t| t.id != id);
    }

    fn next_rpc_seq(&mut self) -> u64 {
        self.pending.rpc_seq += 1;
        self.pending.rpc_seq
    }

    pub(crate) fn request_context_preview(&mut self, root: &str, bridge: Option<&Bridge>) -> u64 {
        let seq = self.next_rpc_seq();
        self.pending.context_previews.insert(workspace_key(root), ReadStatus::Loading(seq));
        if let Some(bridge) = bridge {
            bridge.context_preview(root.to_owned(), seq);
        }
        seq
    }

    pub fn refresh_context_preview(&mut self, bridge: Option<&Bridge>) {
        let Some(ws) = self.active_workspace().map(str::to_owned) else {
            self.backend.context_preview.clear();
            self.pending.context_previews.clear();
            return;
        };
        let key = workspace_key(&ws);
        self.backend.context_preview.retain(|k, _| k == &key);
        if bridge.is_some() {
            self.request_context_preview(&ws, bridge);
        } else if matches!(self.pending.context_previews.get(&key), Some(ReadStatus::Failed(_))) {
            self.pending.context_previews.remove(&key);
        }
    }

    pub(crate) fn discover_models(
        &mut self,
        provider_id: &str,
        protocol: protocol::ProviderApiProtocol,
        base_url: &str,
        api_key: Option<String>,
        bridge: Option<&Bridge>,
    ) {
        let seq = self.next_rpc_seq();
        self.pending.discovery = Some(super::pending::ModelDiscovery {
            seq,
            provider_id: provider_id.to_owned(),
            protocol,
            base_url: base_url.to_owned(),
            api_key_hash: super::content_hash(api_key.as_deref().unwrap_or_default()),
            result: None,
        });
        if let Some(bridge) = bridge {
            bridge.discover_models(provider_id.to_owned(), protocol, base_url.to_owned(), api_key, seq);
        }
    }

    pub(crate) fn sync_subagent_settings(
        &mut self,
        bridge: &Bridge,
        change: Option<protocol::SubagentSettings>,
    ) {
        if change.is_none()
            && (self.pending.subagent_settings_seq.is_some() || self.ui.subagent_draft.is_some())
        {
            return;
        }
        if let Some(draft) = &change
            && self.pending.subagent_settings_error.is_none()
            && self.backend.subagent_options.as_ref().is_some_and(|o| {
                o.notice.is_none() && self.ui.subagent_draft.as_ref().unwrap_or(&o.settings) == draft
            })
        {
            return;
        }
        let seq = self.next_rpc_seq();
        self.pending.subagent_settings_seq = Some(seq);
        self.pending.subagent_settings_error = None;
        self.ui.subagent_draft = change.clone();
        bridge.subagent_settings(change, seq);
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
        if let Some(sessions) =
            self.backend.sync.bootstrap.as_ref().and_then(|b| b.sessions_by_workspace.get(&key))
        {
            self.pending.record_workspace_removal(&key, sessions);
        }
    }
}
