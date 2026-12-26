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
mod store_parts;
pub mod sync;
pub mod timeline;
pub mod todo_view;
pub mod tool_catalog;
pub mod workspace;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::Instant;

use protocol::{
    ContextModule, HistoryItem, ModelSelection, SessionPhase, SessionReadResult, StreamEnvelope, StreamEvent,
    ThreadSummary, TurnEvent, UserQuestionAnswer, VisibleBackgroundTask, Workspace,
};

use crate::bridge::Bridge;
use annotations::DraftAnnotation;
use copy::{
    ANSWER_QUESTION_FIRST, BOOTSTRAP_FAILED, BOOTSTRAP_LOADING, SELECT_MODEL_FIRST, SELECT_WORKSPACE_FIRST,
    SESSION_LOAD_FAILED, SESSION_LOADING, STOPPING_LABEL, SUBMITTING_LABEL,
};
use drafts::Draft;
use events::dispatch_draft_write;
use models::selected_model;
use prefs::PersistedView;
use sync::{
    CoalesceAction, accept_session_read, coalesce_text_delta, prune_stale_selection, reduce_stream,
    reduce_unread_phases, reduce_unread_single, reset_baseline, selected_session_phase,
};
use workspace::workspace_key;

use store_parts::{BackendMirror, PendingRequests, UiViewState};

pub use annotations::AnnotationJumpTarget;
pub use pending::{
    DecodedImageEvent, ORIGIN_WEB_SEARCH, PendingAction, RewindCompletion, SettingsCompletion,
    origin_control, origin_remove_provider, origin_save_provider, origin_session,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub id: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmissionState {
    pub can_submit: bool,
    pub blocked_reason: Option<&'static str>,
}

pub struct AppStore {
    pub(crate) backend: BackendMirror,
    pub(crate) ui: UiViewState,
    pub(crate) pending: PendingRequests,
}

impl AppStore {
    pub fn selection_request(&self) -> u64 {
        self.pending.selection_request
    }

    pub fn viewport_width(&self) -> f32 {
        self.ui.viewport_width
    }

    pub fn set_viewport_width(&mut self, width: f32) {
        if width.is_finite() && width > 0.0 {
            self.ui.viewport_width = width;
        }
    }

    pub fn new(system_dark: bool, viewport_width: f32) -> Self {
        Self {
            backend: BackendMirror::new(system_dark, viewport_width),
            ui: UiViewState::new(system_dark, viewport_width),
            pending: PendingRequests::new(),
        }
    }

    pub fn set_background_open(&mut self, open: bool) {
        self.backend.prefs.background_open = open;
    }

    pub fn open_settings(&mut self) {
        self.ui.settings_modal_open = true;
    }

    pub fn workspaces(&self) -> &[Workspace] {
        self.backend.sync.bootstrap.as_ref().map_or(&[], |b| b.workspaces.as_slice())
    }

    pub fn sessions_for_workspace(&self, root: &str) -> &[ThreadSummary] {
        let key = workspace_key(root);
        self.backend
            .sync
            .bootstrap
            .as_ref()
            .and_then(|b| b.sessions_by_workspace.get(&key))
            .map_or(&[], Vec::as_slice)
    }

    pub fn active_workspace(&self) -> Option<&str> {
        self.backend.prefs.selected_workspace_root.as_deref()
    }

    pub fn active_session_id(&self) -> Option<&str> {
        self.backend.prefs.selected_session_id.as_deref()
    }

    pub fn active_background_tasks(&self) -> &[VisibleBackgroundTask] {
        sync::session_background_tasks(
            &self.backend.sync.live_sessions,
            self.backend.prefs.selected_session_id.as_deref(),
        )
    }

    pub fn active_context_modules(&self) -> &[ContextModule] {
        if let Some(session) = self.backend.sync.session.as_ref()
            && let execution::SessionContext::Loaded(ctx) = &session.context
        {
            return ctx;
        }
        if let Some(ws) = self.backend.prefs.selected_workspace_root.as_deref()
            && let Some(preview) = self.backend.context_preview.get(&workspace_key(ws))
        {
            return preview.as_slice();
        }
        &[]
    }

    pub fn active_timeline(&self) -> &[TimelineRow] {
        &self.ui.cached_timeline
    }

    pub fn timeline_revision(&self) -> u64 {
        self.ui.timeline_revision
    }

    pub(crate) fn changed_timeline_rows(&self, previous: Option<u64>) -> &[TimelineRow] {
        if previous == Some(self.ui.timeline_revision.wrapping_sub(1)) {
            &self.ui.cached_timeline[self.ui.timeline_changed_from..]
        } else {
            self.active_timeline()
        }
    }

    fn mark_timeline_changed(&mut self, start: usize) {
        self.ui.timeline_summary.take();
        self.mark_rows_changed(start);
    }

    fn mark_rows_changed(&mut self, start: usize) {
        self.ui.timeline_changed_from = start;
        self.ui.timeline_revision = self.ui.timeline_revision.wrapping_add(1);
    }

    pub(super) fn refresh_timeline_cache(&mut self) {
        self.ui.cached_timeline = self
            .backend
            .sync
            .session
            .as_ref()
            .map_or_else(Vec::new, |s| build_timeline(&s.facts, Some(&s.runtime), s.preparing.as_ref()));
        self.mark_timeline_changed(0);
    }

    pub(super) fn clear_timeline_cache(&mut self) {
        if !self.ui.cached_timeline.is_empty() {
            self.ui.cached_timeline.clear();
            self.mark_timeline_changed(0);
        }
    }

    pub fn active_annotations(&self) -> &[DraftAnnotation] {
        self.input_draft().annotations.as_slice()
    }

    pub fn draft_key(&self) -> Option<&str> {
        self.backend
            .prefs
            .selected_session_id
            .as_deref()
            .or_else(|| self.backend.prefs.selected_workspace_root.as_ref().map(|_| "new-task"))
    }

    pub(crate) fn ready_draft_key(&self) -> Option<&str> {
        self.draft_key().filter(|key| self.backend.drafts.is_ready(key))
    }

    pub fn input_draft(&self) -> &Draft {
        self.draft_key()
            .map_or_else(|| self.backend.drafts.get(""), |key| self.backend.drafts.get(key))
    }

    pub fn model_selection(&self) -> Option<ModelSelection> {
        if self.backend.prefs.selected_session_id.is_some()
            && let Some(session) = self.backend.sync.session.as_ref()
        {
            return Some(
                session
                    .runtime
                    .pending_selection
                    .clone()
                    .unwrap_or_else(|| session.runtime.selection.clone()),
            );
        }
        let catalog = self.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
        if let Some(last) = self.backend.prefs.last_model_selection.as_ref()
            && (catalog.is_none() || selected_model(catalog, Some(last)).is_some())
        {
            return Some(last.clone());
        }
        catalog.and_then(|c| c.default_selection.clone())
    }

    pub fn model_available(&self) -> bool {
        let catalog = self.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
        let selection = self.model_selection();
        selected_model(catalog, selection.as_ref()).is_some()
    }

    pub fn is_dark(&self) -> bool {
        self.backend.prefs.theme.is_dark(self.ui.system_dark)
    }

    pub fn submission_state(&self) -> SubmissionState {
        let draft = self.input_draft();
        let phase =
            selected_session_phase(&self.backend.sync, self.backend.prefs.selected_session_id.as_deref());
        let active = matches!(phase, SessionPhase::Running | SessionPhase::Compacting);
        let submit_pending =
            self.is_pending(&PendingAction::SubmitSession(self.active_session_id().map(str::to_owned)));
        let aborting = self.is_aborting_session(self.active_session_id());

        let blocked_reason = if self.backend.prefs.selected_workspace_root.is_none() {
            Some(SELECT_WORKSPACE_FIRST)
        } else if !matches!(self.pending.bootstrap_load, LoadStatus::Idle) {
            Some(if self.pending.bootstrap_load.is_error() {
                BOOTSTRAP_FAILED
            } else {
                BOOTSTRAP_LOADING
            })
        } else if self.pending.session_load.is_loading()
            || (self.backend.prefs.selected_session_id.is_some()
                && self.backend.sync.session.is_none()
                && !self.pending.session_load.is_error())
        {
            Some(SESSION_LOADING)
        } else if self.backend.prefs.selected_session_id.is_some() && self.backend.sync.session.is_none() {
            Some(SESSION_LOAD_FAILED)
        } else if phase == SessionPhase::Stopping || aborting {
            Some(STOPPING_LABEL)
        } else if self.backend.sync.session.as_ref().is_some_and(|s| s.runtime.pending_question.is_some()) {
            Some(ANSWER_QUESTION_FIRST)
        } else if submit_pending {
            Some(SUBMITTING_LABEL)
        } else if !active && !self.model_available() {
            Some(SELECT_MODEL_FIRST)
        } else {
            None
        };

        SubmissionState {
            can_submit: self.ready_draft_key().is_some() && blocked_reason.is_none() && draft.has_content(),
            blocked_reason,
        }
    }

    pub fn resync(&mut self, bridge: &Bridge) {
        if self.pending.resyncing {
            return;
        }
        self.ui.pending_delta = None;
        self.pending.latest_read_id = None;
        self.pending.bootstrap_load = LoadStatus::Loading;
        self.pending.resyncing = true;
        bridge.bootstrap();
    }

    pub fn poll_bridge(&mut self, bridge: &Bridge, now: Instant) -> bool {
        let mut changed = false;
        for event in bridge.poll_rpc() {
            changed |= self.apply_bridge_event(event, Some(bridge), now);
        }
        // Snapshot replies arrive independently of the stream. Keep frames in the bounded
        // channel until the matching baseline has been installed.
        if self.can_consume_stream() {
            for event in bridge.poll_stream() {
                changed |= self.apply_bridge_event(event, Some(bridge), now);
                if self.pending.resyncing || self.pending.bootstrap_load.is_error() {
                    break;
                }
            }
        }
        changed |= self.flush_pending_delta();
        self.sync_subagent_detail(bridge);
        // Persistence alone does not change the view or require another data sync.
        for write in self.backend.drafts.take_due(now) {
            dispatch_draft_write(bridge, write);
        }
        if self.ui.prefs_debouncer.poll_due(now) {
            self.save_prefs_now(bridge);
        }
        changed
    }

    pub fn next_persistence_deadline(&self) -> Option<Instant> {
        self.backend
            .drafts
            .next_save()
            .into_iter()
            .chain(self.ui.prefs_debouncer.deadline())
            .min()
    }

    pub fn flush_all_persistence(&mut self, bridge: &Bridge) {
        for write in self.backend.drafts.flush_all() {
            dispatch_draft_write(bridge, write);
        }
        if self.ui.prefs_debouncer.cancel() {
            self.save_prefs_now(bridge);
        }
    }

    pub fn flush_pending_delta(&mut self) -> bool {
        let Some(delta) = self.ui.pending_delta.take() else {
            return false;
        };
        self.reduce_and_prune(delta.into_envelope());
        true
    }

    fn can_consume_stream(&self) -> bool {
        !self.pending.bootstrap_load.is_error()
            && !self.pending.resyncing
            && self.pending.latest_read_id.is_none()
            && self.backend.sync.bootstrap.is_some()
            && !self.is_buffering_selected_session()
    }

    pub fn apply_stream_frame(&mut self, frame: StreamEnvelope) -> bool {
        if !self.can_consume_stream() {
            return false;
        }
        if let StreamEnvelope {
            revision,
            event: StreamEvent::TurnEvent { ref session_id, ref payload },
        } = frame
            && let TurnEvent::TextDelta { ref item_id, thinking, ref delta } = payload.event
        {
            let (action, leftover) = coalesce_text_delta(
                &self.backend.sync,
                self.ui.pending_delta.take(),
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
                    self.ui.pending_delta = leftover;
                    return false;
                }
                CoalesceAction::Merge(merged) => {
                    self.ui.pending_delta = Some(merged);
                    return false;
                }
                CoalesceAction::Replace(next) => {
                    if let Some(prev) = leftover {
                        self.reduce_and_prune(prev.into_envelope());
                    }
                    self.ui.pending_delta = Some(next);
                    return true;
                }
                CoalesceAction::Passthrough => self.ui.pending_delta = leftover,
            }
        }
        self.flush_pending_delta();
        if matches!(frame.event, StreamEvent::Ready) {
            return self.backend.sync.bootstrap.is_none() || frame.revision > self.backend.sync.revision;
        }
        self.reduce_and_prune(frame)
    }

    fn reduce_and_prune(&mut self, frame: StreamEnvelope) -> bool {
        if let StreamEvent::AppChanged { ref payload } = frame.event
            && let Some(prev) = self.backend.sync.bootstrap.as_ref()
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
            .backend
            .sync
            .session
            .as_ref()
            .and_then(|session| timeline::continuing_item(&mut self.ui.cached_timeline, session, &frame));
        let users = if tail.is_none() {
            self.backend.sync.session.as_ref().and_then(|s| timeline::tail_user_count(s, &frame))
        } else {
            None
        };
        let outcome = reduce_stream(&mut self.backend.sync, frame);
        if outcome.timeline_dirty
            && let Some(cached) = tail
            && let Some(session) = &self.backend.sync.session
            && session.runtime.failure.is_none()
            && let Some(current) = session.facts.last().and_then(|turn| turn.items.last())
        {
            match (cached, current) {
                (HistoryItem::Message { text, .. }, HistoryItem::Message { text: source, .. }) => {
                    text.push_str(&source[text.len()..]);
                    if self.ui.timeline_summary.get().is_some_and(|s| !s.has_math)
                        && rune_kit::math::may_have_math(source)
                    {
                        self.ui.timeline_summary.take();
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
                self.mark_rows_changed(self.ui.cached_timeline.len());
            }
        } else if preparing
            && outcome.timeline_dirty
            && let Some(progress) = self.backend.sync.session.as_ref().and_then(|s| s.preparing.as_ref())
            && let Some(TimelineItem::ActivityGroup { rows }) =
                self.ui.cached_timeline.last_mut().map(|r| &mut r.item)
            && let Some(timeline::ActivityRowItem::Typing(Some(cached))) =
                rows.last_mut().map(|row| &mut row.item)
        {
            cached.clone_from(progress);
        } else if outcome.timeline_dirty {
            if let Some(count) = users
                && let Some(session) = &self.backend.sync.session
                && let Some(start) = timeline::rebuild_tail(&mut self.ui.cached_timeline, session, count)
            {
                self.mark_timeline_changed(start);
            } else {
                self.refresh_timeline_cache();
            }
        }
        if let Some(error) = outcome.bootstrap_failed {
            self.pending.bootstrap_load = LoadStatus::Error(error.message);
        }
        if let Some((session_id, item_id)) = outcome.retained_question_for {
            self.retain_question_draft(&session_id, item_id.as_deref());
        }
        if outcome.accepted {
            if let Some((sid, prev_phase, next_phase)) = outcome.live_phase_change {
                reduce_unread_single(
                    &mut self.ui.unread_sessions,
                    &sid,
                    prev_phase,
                    next_phase,
                    self.backend.prefs.selected_session_id.as_deref(),
                );
            }
            if outcome.bootstrap_changed {
                if prune_stale_selection(
                    &mut self.backend.sync,
                    &mut self.backend.prefs.selected_workspace_root,
                    &mut self.backend.prefs.selected_session_id,
                ) {
                    self.pending.latest_read_id = None;
                    self.pending.selection_request += 1;
                    self.pending.session_load = LoadStatus::Idle;
                    self.backend.file_panel_hidden = true;
                    self.clear_timeline_cache();
                }
                self.ui.unread_sessions.retain(|id| self.backend.sync.live_sessions.contains_key(id));
                if let Some(bootstrap) = self.backend.sync.bootstrap.as_ref() {
                    let ws_set: BTreeSet<String> =
                        bootstrap.workspaces.iter().map(|w| workspace_key(&w.root)).collect();
                    self.backend.file_tabs.retain_existing_workspaces(&ws_set);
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
        if !self.backend.drafts.is_hydrated() {
            self.backend.prefs =
                PersistedView::load(bootstrap.ui_prefs.as_ref(), self.ui.system_dark, self.ui.viewport_width);
            self.backend.drafts.hydrate_lazy(drafts.unwrap_or_default(), draft_keys);
        }
        let prev_phases: BTreeMap<String, SessionPhase> = self
            .backend
            .sync
            .live_sessions
            .iter()
            .map(|(id, live)| (id.clone(), live.phase))
            .collect();
        self.backend.sync = reset_baseline(bootstrap);
        self.clear_timeline_cache();
        self.backend.workspace_changes.clear(None);
        self.backend.skills.invalidate(None);
        reduce_unread_phases(
            &mut self.ui.unread_sessions,
            &prev_phases,
            &self.backend.sync.live_sessions,
            self.backend.prefs.selected_session_id.as_deref(),
        );
        if prune_stale_selection(
            &mut self.backend.sync,
            &mut self.backend.prefs.selected_workspace_root,
            &mut self.backend.prefs.selected_session_id,
        ) || self.backend.prefs.selected_session_id.is_none()
        {
            self.pending.latest_read_id = None;
        }
    }

    pub(super) fn apply_session_read_ok(&mut self, read: SessionReadResult) -> bool {
        let id = read.history.summary.thread_id.clone();
        let prev_phase = self.backend.sync.live_sessions.get(&id).map(|l| l.phase);
        if !accept_session_read(&mut self.backend.sync, read) {
            return false;
        }
        self.refresh_timeline_cache();
        let pending = self.backend.sync.session.as_ref().map(|session| {
            (
                session.summary.thread_id.clone(),
                session.runtime.pending_question.as_ref().map(|q| q.item_id.clone()),
            )
        });
        if let Some((thread_id, item_id)) = pending {
            self.retain_question_draft(&thread_id, item_id.as_deref());
        }
        if let Some(next_phase) = self.backend.sync.live_sessions.get(&id).map(|l| l.phase) {
            reduce_unread_single(
                &mut self.ui.unread_sessions,
                &id,
                prev_phase,
                next_phase,
                self.backend.prefs.selected_session_id.as_deref(),
            );
        }
        true
    }

    #[must_use]
    pub(crate) fn begin_pending(&mut self, action: PendingAction) -> bool {
        self.pending.begin_action(action)
    }

    pub(super) fn finish_pending(&mut self, action: &PendingAction) {
        self.pending.finish_action(action);
    }

    pub(super) fn finish_pending_origin(&mut self, action: &PendingAction) -> String {
        self.pending.finish_action_origin(action)
    }

    pub fn is_pending(&self, action: &PendingAction) -> bool {
        self.pending.is_pending(action)
    }

    pub fn is_aborting_session(&self, session_id: Option<&str>) -> bool {
        session_id.is_some_and(|sid| self.is_pending(&PendingAction::AbortSession(sid.to_owned())))
    }

    pub fn is_compacting_session(&self, session_id: Option<&str>) -> bool {
        session_id.is_some_and(|sid| self.is_pending(&PendingAction::CompactSession(sid.to_owned())))
    }

    pub(super) fn is_buffering_selected_session(&self) -> bool {
        self.backend.prefs.selected_session_id.as_deref().is_some_and(|sid| {
            self.pending.pending_actions.iter().any(|action| {
                matches!(action, PendingAction::RewindSession(id) | PendingAction::SwitchBranch(id) if id == sid)
            })
        })
    }

    pub(super) fn clear_pending_delta_for(&mut self, session_id: &str) {
        if self.ui.pending_delta.as_ref().is_some_and(|delta| delta.session_id == session_id) {
            self.ui.pending_delta = None;
        }
    }

    pub fn schedule_prefs_save(&mut self, now: Instant) {
        self.ui.prefs_debouncer.schedule(now);
    }

    pub(crate) fn save_prefs_now(&mut self, bridge: &Bridge) {
        self.ui.prefs_debouncer.cancel();
        if !self.backend.drafts.is_hydrated() {
            return;
        }
        bridge.save_prefs(self.backend.prefs.to_json());
    }

    pub(super) fn next_focus_seq(&mut self) -> u64 {
        self.ui.focus_seq += 1;
        self.ui.focus_seq
    }

    pub fn trim_cold_caches(&mut self, keep_diff_ws: Option<&str>, aggressive: bool) {
        let active_draft = self.draft_key().map(str::to_owned);
        self.backend.drafts.evict_clean_inactive(active_draft.as_deref());
        let active_ws = self.active_workspace().map(str::to_owned);
        self.backend.workspace_changes.trim_cold(keep_diff_ws, active_ws.as_deref(), aggressive);
        if aggressive {
            let active_ws_key = active_ws.as_deref().map(workspace_key);
            self.backend.context_preview.retain(|k, _| active_ws_key.as_deref() == Some(k.as_str()));
            self.backend
                .instructions
                .retain(|k, _| k.is_none() || k.as_deref() == active_ws_key.as_deref());
            self.backend.skills.invalidate(None);
            if self.ui.decoded_image_queue.is_empty() {
                self.ui.decoded_image_queue.shrink_to_fit();
            }
        }
    }
}
