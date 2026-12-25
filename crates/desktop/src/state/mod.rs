mod actions;
pub mod activity;
pub mod annotations;
pub mod copy;
pub mod drafts;
mod events;
pub mod execution;
pub mod models;
pub mod pending;
pub mod prefs;
pub mod sync;
pub mod timeline;
pub mod todos;
pub mod tool_catalog;
pub mod workspace;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::Instant;

use protocol::{
    ContextModule, HistoryItem, McpServerState, ModelSelection, SessionPhase, SessionReadResult,
    SessionSearchHit, StreamEnvelope, StreamEvent, TextDocument, ThreadSummary, TurnEvent,
    UserQuestionAnswer, VisibleBackgroundTask, Workspace,
};

use crate::bridge::Bridge;
use annotations::DraftAnnotation;
use copy::{
    ANSWER_QUESTION_FIRST, BOOTSTRAP_FAILED, BOOTSTRAP_LOADING, SELECT_MODEL_FIRST, SELECT_WORKSPACE_FIRST,
    SESSION_LOAD_FAILED, SESSION_LOADING, STOPPING_LABEL, SUBMITTING_LABEL,
};
use drafts::{Draft, DraftStore, SkillCandidateCache};
use events::dispatch_draft_write;
use models::selected_model;
use prefs::{PersistedView, PrefsDebouncer};
use sync::{
    CoalesceAction, PendingTextDelta, SyncState, accept_session_read, coalesce_text_delta,
    prune_stale_selection, reduce_stream, reduce_unread_phases, reduce_unread_single, reset_baseline,
    selected_session_phase,
};
use workspace::{FileTabState, WorkspaceChangesCache, workspace_key};

pub use annotations::AnnotationJumpTarget;
pub use pending::{
    DecodedImageEvent, ORIGIN_ATTACHMENTS, ORIGIN_DIRECTORY_PICKER, ORIGIN_WEB_SEARCH, PendingAction,
    RewindCompletion, SettingsCompletion, origin_control, origin_delete_session, origin_remove_provider,
    origin_remove_workspace, origin_rename_session, origin_rewind, origin_save_mcp, origin_save_provider,
    origin_session,
};
pub use timeline::{TimelineItem, TimelineRow, build_timeline, summarize_activity, tool_display};

const MAX_REMOVED_WS_SNAPSHOTS: usize = 16;

static LOCAL_UTC_OFFSET: OnceLock<time::UtcOffset> = OnceLock::new();

/// Captures the process local UTC offset once before multi-threaded runtimes spawn
/// (required on Unix where `time` 0.3 refuses to inspect timezone env vars once multi-threaded).
pub fn init_local_utc_offset() {
    let _ = LOCAL_UTC_OFFSET
        .get_or_init(|| time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC));
}

pub fn local_utc_offset() -> time::UtcOffset {
    *LOCAL_UTC_OFFSET.get_or_init(|| time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LoadStatus {
    #[default]
    Idle,
    Loading,
    Error(String),
}

impl LoadStatus {
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionDraft {
    pub item_id: String,
    pub index: usize,
    pub answers: Vec<UserQuestionAnswer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmissionState {
    pub can_submit: bool,
    pub blocked_reason: Option<&'static str>,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/sync flags on store root"
)]
pub struct AppStore {
    pub prefs: PersistedView,
    pub sync: SyncState,
    pub drafts: DraftStore,
    pub question_drafts: BTreeMap<String, QuestionDraft>,
    pub bootstrap_load: LoadStatus,
    pub session_load: LoadStatus,
    pub unread_sessions: BTreeSet<String>,
    pub pending_actions: BTreeSet<PendingAction>,
    pub action_errors: BTreeMap<String, String>,
    pub settings_modal_open: bool,
    pub file_tabs: FileTabState,
    pub file_panel_hidden: bool,
    pub workspace_changes: WorkspaceChangesCache,
    pub failed_diffs: Vec<(String, String, String)>,
    pub failed_file_tabs: BTreeMap<(String, String), String>,
    pub context_preview: BTreeMap<String, Vec<ContextModule>>,
    pub context_preview_errors: BTreeMap<String, String>,
    pub mcp_servers: BTreeMap<Option<String>, Vec<McpServerState>>,
    pub skills: SkillCandidateCache,
    pub skills_errors: BTreeMap<String, String>,
    pub instructions: BTreeMap<Option<String>, TextDocument>,
    pub instructions_errors: BTreeMap<Option<String>, String>,
    pub settings_completions: Vec<SettingsCompletion>,
    pub rewind_completions: Vec<RewindCompletion>,
    pub restore_draft_seq: u64,
    pub discovered_models_result: Option<(u64, Result<Vec<String>, String>)>,
    pub search_results: Vec<SessionSearchHit>,
    pub search_query: String,
    pub open_documents: BTreeMap<(String, String), TextDocument>,
    pub decoded_image_queue: Vec<DecodedImageEvent>,
    pub reload_image_queue: Vec<crate::bridge::ImageDecodeKey>,
    pub changes_version_by_ws: BTreeMap<String, String>,
    pub toasts: Vec<ToastMessage>,
    next_toast_id: u64,
    cached_timeline: Vec<TimelineRow>,
    timeline_summary: OnceLock<timeline::TimelineSummary>,
    timeline_revision: u64,
    timeline_changed_from: usize,
    queued_frames: Vec<StreamEnvelope>,
    pending_delta: Option<PendingTextDelta>,
    prefs_debouncer: PrefsDebouncer,
    viewport_width: f32,
    system_dark: bool,
    resyncing: bool,
    focus_seq: u64,
    selection_request: u64,
    latest_read_id: Option<u64>,
    in_flight_submits: BTreeMap<String, (String, Draft)>,
    rpc_seq: u64,
    pub(crate) context_preview_req_seq: BTreeMap<String, u64>,
    discover_models_req_seq: u64,
    instructions_save_req_seq: BTreeMap<Option<String>, u64>,
    recently_removed_ws_sessions: BTreeMap<String, Vec<String>>,
}

impl AppStore {
    pub fn selection_request(&self) -> u64 {
        self.selection_request
    }

    pub fn viewport_width(&self) -> f32 {
        self.viewport_width
    }

    pub fn set_viewport_width(&mut self, width: f32) {
        if width.is_finite() && width > 0.0 {
            self.viewport_width = width;
        }
    }

    pub fn new(system_dark: bool, viewport_width: f32) -> Self {
        Self {
            prefs: PersistedView::load(None, system_dark, viewport_width),
            sync: SyncState::default(),
            drafts: DraftStore::default(),
            question_drafts: BTreeMap::new(),
            bootstrap_load: LoadStatus::Loading,
            session_load: LoadStatus::Idle,
            unread_sessions: BTreeSet::new(),
            pending_actions: BTreeSet::new(),
            action_errors: BTreeMap::new(),
            settings_modal_open: false,
            file_tabs: FileTabState::default(),
            file_panel_hidden: false,
            workspace_changes: WorkspaceChangesCache::default(),
            failed_diffs: Vec::new(),
            failed_file_tabs: BTreeMap::new(),
            context_preview: BTreeMap::new(),
            context_preview_errors: BTreeMap::new(),
            mcp_servers: BTreeMap::new(),
            skills: SkillCandidateCache::default(),
            skills_errors: BTreeMap::new(),
            instructions: BTreeMap::new(),
            instructions_errors: BTreeMap::new(),
            settings_completions: Vec::new(),
            rewind_completions: Vec::new(),
            restore_draft_seq: 0,
            discovered_models_result: None,
            search_results: Vec::new(),
            search_query: String::new(),
            open_documents: BTreeMap::new(),
            decoded_image_queue: Vec::new(),
            reload_image_queue: Vec::new(),
            changes_version_by_ws: BTreeMap::new(),
            toasts: Vec::new(),
            next_toast_id: 1,
            cached_timeline: Vec::new(),
            timeline_summary: OnceLock::new(),
            timeline_revision: 0,
            timeline_changed_from: 0,
            queued_frames: Vec::new(),
            pending_delta: None,
            prefs_debouncer: PrefsDebouncer::default(),
            viewport_width,
            system_dark,
            resyncing: false,
            focus_seq: 0,
            selection_request: 0,
            latest_read_id: None,
            in_flight_submits: BTreeMap::new(),
            rpc_seq: 0,
            context_preview_req_seq: BTreeMap::new(),
            discover_models_req_seq: 0,
            instructions_save_req_seq: BTreeMap::new(),
            recently_removed_ws_sessions: BTreeMap::new(),
        }
    }

    pub fn workspaces(&self) -> &[Workspace] {
        self.sync.bootstrap.as_ref().map_or(&[], |b| b.workspaces.as_slice())
    }

    pub fn sessions_for_workspace(&self, root: &str) -> &[ThreadSummary] {
        let key = workspace_key(root);
        self.sync
            .bootstrap
            .as_ref()
            .and_then(|b| b.sessions_by_workspace.get(&key))
            .map_or(&[], Vec::as_slice)
    }

    pub fn active_workspace(&self) -> Option<&str> {
        self.prefs.selected_workspace_root.as_deref()
    }

    pub fn active_session_id(&self) -> Option<&str> {
        self.prefs.selected_session_id.as_deref()
    }

    pub fn active_background_tasks(&self) -> &[VisibleBackgroundTask] {
        sync::session_background_tasks(&self.sync.live_sessions, self.prefs.selected_session_id.as_deref())
    }

    pub fn active_context_modules(&self) -> &[ContextModule] {
        if let Some(session) = self.sync.session.as_ref()
            && let execution::SessionContext::Loaded(ctx) = &session.context
        {
            return ctx;
        }
        if let Some(ws) = self.prefs.selected_workspace_root.as_deref()
            && let Some(preview) = self.context_preview.get(&workspace_key(ws))
        {
            return preview.as_slice();
        }
        &[]
    }

    pub fn active_timeline(&self) -> &[TimelineRow] {
        &self.cached_timeline
    }

    pub fn timeline_revision(&self) -> u64 {
        self.timeline_revision
    }

    pub(crate) fn changed_timeline_rows(&self, previous: Option<u64>) -> &[TimelineRow] {
        if previous == Some(self.timeline_revision.wrapping_sub(1)) {
            &self.cached_timeline[self.timeline_changed_from..]
        } else {
            self.active_timeline()
        }
    }

    fn mark_timeline_changed(&mut self, start: usize) {
        self.timeline_summary.take();
        self.mark_rows_changed(start);
    }

    fn mark_rows_changed(&mut self, start: usize) {
        self.timeline_changed_from = start;
        self.timeline_revision = self.timeline_revision.wrapping_add(1);
    }

    pub(super) fn refresh_timeline_cache(&mut self) {
        self.cached_timeline = self
            .sync
            .session
            .as_ref()
            .map_or_else(Vec::new, |s| build_timeline(&s.facts, Some(&s.runtime), s.preparing.as_ref()));
        self.mark_timeline_changed(0);
    }

    pub(super) fn clear_timeline_cache(&mut self) {
        if !self.cached_timeline.is_empty() {
            self.cached_timeline.clear();
            self.mark_timeline_changed(0);
        }
    }

    pub fn active_annotations(&self) -> &[DraftAnnotation] {
        self.input_draft().annotations.as_slice()
    }

    pub fn draft_key(&self) -> Option<&str> {
        self.prefs
            .selected_session_id
            .as_deref()
            .or_else(|| self.prefs.selected_workspace_root.as_ref().map(|_| "new-task"))
    }

    pub fn input_draft(&self) -> &Draft {
        self.draft_key().map_or_else(|| self.drafts.get(""), |key| self.drafts.get(key))
    }

    pub fn model_selection(&self) -> Option<ModelSelection> {
        if self.prefs.selected_session_id.is_some()
            && let Some(session) = self.sync.session.as_ref()
        {
            return Some(
                session
                    .runtime
                    .pending_selection
                    .clone()
                    .unwrap_or_else(|| session.runtime.selection.clone()),
            );
        }
        let catalog = self.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
        if let Some(last) = self.prefs.last_model_selection.as_ref()
            && (catalog.is_none() || selected_model(catalog, Some(last)).is_some())
        {
            return Some(last.clone());
        }
        catalog.and_then(|c| c.default_selection.clone())
    }

    pub fn model_available(&self) -> bool {
        let catalog = self.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
        let selection = self.model_selection();
        selected_model(catalog, selection.as_ref()).is_some()
    }

    pub fn is_dark(&self) -> bool {
        self.prefs.theme.is_dark(self.system_dark)
    }

    pub fn submission_state(&self) -> SubmissionState {
        let draft = self.input_draft();
        let phase = selected_session_phase(&self.sync, self.prefs.selected_session_id.as_deref());
        let active = matches!(phase, SessionPhase::Running | SessionPhase::Compacting);
        let submit_pending =
            self.is_pending(&PendingAction::SubmitSession(self.active_session_id().map(str::to_owned)));
        let aborting = self.is_aborting_session(self.active_session_id());

        let blocked_reason = if self.prefs.selected_workspace_root.is_none() {
            Some(SELECT_WORKSPACE_FIRST)
        } else if !matches!(self.bootstrap_load, LoadStatus::Idle) {
            Some(if self.bootstrap_load.is_error() {
                BOOTSTRAP_FAILED
            } else {
                BOOTSTRAP_LOADING
            })
        } else if self.session_load.is_loading()
            || (self.prefs.selected_session_id.is_some()
                && self.sync.session.is_none()
                && !self.session_load.is_error())
        {
            Some(SESSION_LOADING)
        } else if self.prefs.selected_session_id.is_some() && self.sync.session.is_none() {
            Some(SESSION_LOAD_FAILED)
        } else if phase == SessionPhase::Stopping || aborting {
            Some(STOPPING_LABEL)
        } else if self.sync.session.as_ref().is_some_and(|s| s.runtime.pending_question.is_some()) {
            Some(ANSWER_QUESTION_FIRST)
        } else if submit_pending {
            Some(SUBMITTING_LABEL)
        } else if !active && !self.model_available() {
            Some(SELECT_MODEL_FIRST)
        } else {
            None
        };

        SubmissionState {
            can_submit: self.drafts.is_hydrated() && blocked_reason.is_none() && draft.has_content(),
            blocked_reason,
        }
    }

    pub fn resync(&mut self, bridge: &Bridge) {
        if self.resyncing {
            return;
        }
        self.queued_frames.clear();
        self.pending_delta = None;
        self.latest_read_id = None;
        self.bootstrap_load = LoadStatus::Loading;
        self.resyncing = true;
        bridge.bootstrap();
    }

    pub fn poll_bridge(&mut self, bridge: &Bridge, now: Instant) -> bool {
        let mut changed = false;
        for event in bridge.poll() {
            changed |= self.apply_bridge_event(event, Some(bridge), now);
        }
        changed |= self.flush_pending_delta();
        // Persistence alone does not change the view or require another data sync.
        for write in self.drafts.take_due(now) {
            dispatch_draft_write(bridge, write);
        }
        if self.prefs_debouncer.poll_due(now) {
            self.save_prefs_now(bridge);
        }
        changed
    }

    pub fn next_persistence_deadline(&self) -> Option<Instant> {
        self.drafts.next_save().into_iter().chain(self.prefs_debouncer.deadline()).min()
    }

    pub fn flush_all_persistence(&mut self, bridge: &Bridge) {
        for write in self.drafts.flush_all() {
            dispatch_draft_write(bridge, write);
        }
        if self.prefs_debouncer.cancel() {
            self.save_prefs_now(bridge);
        }
    }

    pub fn flush_pending_delta(&mut self) -> bool {
        let Some(delta) = self.pending_delta.take() else {
            return false;
        };
        self.reduce_and_prune(delta.into_envelope());
        true
    }

    pub fn apply_stream_frame(&mut self, frame: StreamEnvelope) -> bool {
        if self.bootstrap_load.is_error() {
            return false;
        }
        if self.resyncing
            || self.latest_read_id.is_some()
            || self.is_buffering_selected_session()
            || (!matches!(frame.event, StreamEvent::Ready) && self.sync.bootstrap.is_none())
        {
            self.queued_frames.push(frame);
            return false;
        }
        self.apply_stream_frame_now(frame)
    }

    fn apply_stream_frame_now(&mut self, frame: StreamEnvelope) -> bool {
        if let StreamEnvelope {
            revision,
            event: StreamEvent::TurnEvent { ref session_id, ref payload },
        } = frame
            && let TurnEvent::TextDelta { ref item_id, thinking, ref delta } = payload.event
        {
            let (action, leftover) = coalesce_text_delta(
                &self.sync,
                self.pending_delta.take(),
                revision,
                session_id,
                payload.turn_id.as_deref(),
                payload.phase,
                item_id,
                thinking,
                delta,
            );
            match action {
                CoalesceAction::Drop => {
                    self.pending_delta = leftover;
                    return false;
                }
                CoalesceAction::Merge(merged) => {
                    self.pending_delta = Some(merged);
                    return false;
                }
                CoalesceAction::Replace(next) => {
                    if let Some(prev) = leftover {
                        self.reduce_and_prune(prev.into_envelope());
                    }
                    self.pending_delta = Some(next);
                    return true;
                }
                CoalesceAction::Passthrough => self.pending_delta = leftover,
            }
        }
        self.flush_pending_delta();
        if matches!(frame.event, StreamEvent::Ready) {
            return self.sync.bootstrap.is_none() || frame.revision > self.sync.revision;
        }
        self.reduce_and_prune(frame)
    }

    fn reduce_and_prune(&mut self, frame: StreamEnvelope) -> bool {
        if let StreamEvent::AppChanged { ref payload } = frame.event
            && let Some(prev) = self.sync.bootstrap.as_ref()
        {
            let next_keys: BTreeSet<String> =
                payload.workspaces.iter().map(|w| workspace_key(&w.root)).collect();
            let dropped: Vec<(String, Vec<String>)> = prev
                .sessions_by_workspace
                .iter()
                .filter(|(k, list)| !next_keys.contains(*k) && !list.is_empty())
                .map(|(k, list)| (k.clone(), list.iter().map(|s| s.thread_id.clone()).collect()))
                .collect();
            for (k, ids) in dropped {
                self.record_removed_ws_sessions(k, ids);
            }
        }
        let preparing = matches!(&frame.event, StreamEvent::TurnEvent { payload, .. }
            if matches!(payload.event, TurnEvent::ToolPreparing(_)));
        let tail = self
            .sync
            .session
            .as_ref()
            .and_then(|session| timeline::continuing_item(&mut self.cached_timeline, session, &frame));
        let users = if tail.is_none() {
            self.sync.session.as_ref().and_then(|s| timeline::tail_user_count(s, &frame))
        } else {
            None
        };
        let outcome = reduce_stream(&mut self.sync, frame);
        // Only mirror accepted updates that preserve row grouping and status.
        if outcome.timeline_dirty
            && let Some(cached) = tail
            && let Some(session) = &self.sync.session
            && session.runtime.failure.is_none()
            && let Some(current) = session.facts.last().and_then(|turn| turn.items.last())
        {
            match (cached, current) {
                (HistoryItem::Message { text, .. }, HistoryItem::Message { text: source, .. }) => {
                    text.push_str(&source[text.len()..]);
                    if self.timeline_summary.get().is_some_and(|s| !s.has_math)
                        && rune_kit::math::may_have_math(source)
                    {
                        self.timeline_summary.take();
                    }
                }
                (HistoryItem::Thinking { text, .. }, HistoryItem::Thinking { text: source, .. }) => {
                    text.push_str(&source[text.len()..]);
                }
                (HistoryItem::Tool { result, .. }, HistoryItem::Tool { result: source, .. }) => {
                    result.clone_from(source);
                }
                _ => unreachable!("continuing items keep their kind"),
            }
            // Different background tasks may be running even when their count is unchanged.
            if !self.active_background_tasks().is_empty() {
                self.mark_rows_changed(self.cached_timeline.len());
            }
        } else if preparing
            && outcome.timeline_dirty
            && let Some(progress) = self.sync.session.as_ref().and_then(|s| s.preparing.as_ref())
            && let Some(TimelineItem::ActivityGroup { rows }) =
                self.cached_timeline.last_mut().map(|r| &mut r.item)
            && let Some(timeline::ActivityRowItem::Typing(Some(cached))) =
                rows.last_mut().map(|row| &mut row.item)
        {
            cached.clone_from(progress);
        } else if outcome.timeline_dirty {
            if let Some(count) = users
                && let Some(session) = &self.sync.session
                && let Some(start) = timeline::rebuild_tail(&mut self.cached_timeline, session, count)
            {
                self.mark_timeline_changed(start);
            } else {
                self.refresh_timeline_cache();
            }
        }
        if let Some(error) = outcome.bootstrap_failed {
            self.bootstrap_load = LoadStatus::Error(error.message);
        }
        if let Some((session_id, item_id)) = outcome.retained_question_for {
            self.retain_question_draft(&session_id, item_id.as_deref());
        }
        if outcome.accepted {
            if let Some((sid, prev_phase, next_phase)) = outcome.live_phase_change {
                reduce_unread_single(
                    &mut self.unread_sessions,
                    &sid,
                    prev_phase,
                    next_phase,
                    self.prefs.selected_session_id.as_deref(),
                );
            }
            if outcome.bootstrap_changed {
                if prune_stale_selection(
                    &mut self.sync,
                    &mut self.prefs.selected_workspace_root,
                    &mut self.prefs.selected_session_id,
                ) {
                    self.latest_read_id = None;
                    self.selection_request += 1;
                    self.session_load = LoadStatus::Idle;
                    self.file_panel_hidden = true;
                    self.clear_timeline_cache();
                }
                self.unread_sessions.retain(|id| self.sync.live_sessions.contains_key(id));
                if let Some(bootstrap) = self.sync.bootstrap.as_ref() {
                    let ws_set: BTreeSet<String> =
                        bootstrap.workspaces.iter().map(|w| workspace_key(&w.root)).collect();
                    self.file_tabs.retain_existing_workspaces(&ws_set);
                }
            }
        }
        outcome.accepted
    }

    pub fn apply_bootstrap_result(&mut self, bootstrap: protocol::AppBootstrap) {
        self.apply_bootstrap_result_with_draft_keys(bootstrap, Vec::new());
    }

    pub fn apply_bootstrap_result_with_draft_keys(
        &mut self,
        mut bootstrap: protocol::AppBootstrap,
        draft_keys: Vec<String>,
    ) {
        let drafts = bootstrap.drafts.take();
        if !self.drafts.is_hydrated() {
            self.prefs =
                PersistedView::load(bootstrap.ui_prefs.as_ref(), self.system_dark, self.viewport_width);
            self.drafts.hydrate_lazy(drafts.unwrap_or_default(), draft_keys);
        }
        let prev_phases: BTreeMap<String, SessionPhase> =
            self.sync.live_sessions.iter().map(|(id, live)| (id.clone(), live.phase)).collect();
        self.sync = reset_baseline(bootstrap);
        self.clear_timeline_cache();
        self.workspace_changes.clear(None);
        self.skills.invalidate(None);
        reduce_unread_phases(
            &mut self.unread_sessions,
            &prev_phases,
            &self.sync.live_sessions,
            self.prefs.selected_session_id.as_deref(),
        );
        if prune_stale_selection(
            &mut self.sync,
            &mut self.prefs.selected_workspace_root,
            &mut self.prefs.selected_session_id,
        ) || self.prefs.selected_session_id.is_none()
        {
            self.latest_read_id = None;
        }
    }

    pub(super) fn apply_session_read_ok(&mut self, read: SessionReadResult) -> bool {
        let id = read.history.summary.thread_id.clone();
        let prev_phase = self.sync.live_sessions.get(&id).map(|l| l.phase);
        if !accept_session_read(&mut self.sync, read) {
            return false;
        }
        self.refresh_timeline_cache();
        let pending = self.sync.session.as_ref().map(|session| {
            (
                session.summary.thread_id.clone(),
                session.runtime.pending_question.as_ref().map(|q| q.item_id.clone()),
            )
        });
        if let Some((thread_id, item_id)) = pending {
            self.retain_question_draft(&thread_id, item_id.as_deref());
        }
        if let Some(next_phase) = self.sync.live_sessions.get(&id).map(|l| l.phase) {
            reduce_unread_single(
                &mut self.unread_sessions,
                &id,
                prev_phase,
                next_phase,
                self.prefs.selected_session_id.as_deref(),
            );
        }
        true
    }

    pub(super) fn flush_queued_frames(&mut self) {
        for frame in std::mem::take(&mut self.queued_frames) {
            self.apply_stream_frame(frame);
        }
    }

    #[must_use]
    pub(crate) fn begin_pending(&mut self, action: PendingAction) -> bool {
        if self.pending_actions.contains(&action) {
            return false;
        }
        let origin = action.origin();
        self.pending_actions.insert(action);
        self.action_errors.remove(&origin);
        true
    }

    pub(super) fn finish_pending(&mut self, action: &PendingAction) {
        self.pending_actions.remove(action);
    }

    pub(super) fn finish_pending_origin(&mut self, action: &PendingAction) -> String {
        let origin = action.origin();
        self.finish_pending(action);
        origin
    }

    pub fn is_pending(&self, action: &PendingAction) -> bool {
        self.pending_actions.contains(action)
    }

    pub fn is_aborting_session(&self, session_id: Option<&str>) -> bool {
        session_id.is_some_and(|sid| self.is_pending(&PendingAction::AbortSession(sid.to_owned())))
    }

    pub fn is_compacting_session(&self, session_id: Option<&str>) -> bool {
        session_id.is_some_and(|sid| self.is_pending(&PendingAction::CompactSession(sid.to_owned())))
    }

    pub(super) fn is_buffering_selected_session(&self) -> bool {
        self.prefs.selected_session_id.as_deref().is_some_and(|sid| {
            self.is_pending(&PendingAction::RewindSession(sid.to_owned()))
                || self.is_pending(&PendingAction::SwitchBranch(sid.to_owned()))
        })
    }

    pub(super) fn clear_pending_delta_for(&mut self, session_id: &str) {
        if self.pending_delta.as_ref().is_some_and(|delta| delta.session_id == session_id) {
            self.pending_delta = None;
        }
    }

    pub fn schedule_prefs_save(&mut self, now: Instant) {
        self.prefs_debouncer.schedule(now);
    }

    pub(crate) fn save_prefs_now(&mut self, bridge: &Bridge) {
        self.prefs_debouncer.cancel();
        if !self.drafts.is_hydrated() {
            return;
        }
        bridge.save_prefs(self.prefs.to_json());
    }

    pub(super) fn next_focus_seq(&mut self) -> u64 {
        self.focus_seq += 1;
        self.focus_seq
    }

    pub fn trim_cold_caches(
        &mut self,
        keep_diff_ws: Option<&str>,
        protected_diff_paths: &BTreeSet<String>,
        aggressive: bool,
    ) -> Vec<String> {
        let active_draft = self.draft_key().map(str::to_owned);
        self.drafts.evict_clean_inactive(active_draft.as_deref());
        let active_ws = self.active_workspace().map(str::to_owned);
        let diff_ws = keep_diff_ws.or(active_ws.as_deref());
        let evicted = self.workspace_changes.trim_cold(diff_ws, protected_diff_paths, aggressive);
        if aggressive {
            let active_ws_key = active_ws.as_deref().map(workspace_key);
            self.context_preview.retain(|k, _| active_ws_key.as_deref() == Some(k.as_str()));
            self.instructions.retain(|k, _| k.is_none() || k.as_deref() == active_ws_key.as_deref());
            self.skills.invalidate(None);
            if self.queued_frames.is_empty() {
                self.queued_frames.shrink_to_fit();
            }
            if self.decoded_image_queue.is_empty() {
                self.decoded_image_queue.shrink_to_fit();
            }
        }
        evicted
    }
}
