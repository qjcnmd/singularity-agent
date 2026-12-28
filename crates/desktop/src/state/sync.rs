use std::collections::{BTreeMap, BTreeSet};

use protocol::{
    AppBootstrap, ContextUsage, ModelCatalogResult, SessionFailure, SessionOperation, SessionPhase,
    SessionReadResult, SessionRuntime, SessionStartResult, StreamEnvelope, StreamEvent, ThreadSummary,
    TurnEvent, TurnEventEnvelope, TurnStatus, VisibleBackgroundTask,
};

use crate::state::copy::{SESSION_FAILED_LABEL, SESSION_READY_LABEL, phase_text, turn_status_text};
use crate::state::execution::{
    SessionContext, SessionView, accept_execution_event, finish_turn, read_execution,
};
use crate::state::workspace::workspace_key;

pub use crate::state::execution::{SessionView as ExecutionSessionView, has_error_item};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSessionState {
    pub phase: SessionPhase,
    pub failure: Option<SessionFailure>,
    pub background_tasks: Vec<VisibleBackgroundTask>,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingTextDelta {
    pub revision: u64,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub phase: SessionPhase,
    pub item_id: String,
    pub thinking: bool,
    pub delta: String,
}

impl PendingTextDelta {
    pub fn into_envelope(self) -> StreamEnvelope {
        StreamEnvelope {
            revision: self.revision,
            event: StreamEvent::TurnEvent {
                session_id: self.session_id,
                payload: Box::new(TurnEventEnvelope {
                    turn_id: self.turn_id,
                    phase: self.phase,
                    event: TurnEvent::TextDelta {
                        item_id: self.item_id,
                        thinking: self.thinking,
                        delta: self.delta,
                    },
                }),
            },
        }
    }
}

pub enum CoalesceAction {
    Drop,
    Merge(PendingTextDelta),
    Replace(PendingTextDelta),
    Passthrough,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncState {
    pub revision: u64,
    pub bootstrap: Option<AppBootstrap>,
    pub session: Option<SessionView>,
    pub live_sessions: BTreeMap<String, LiveSessionState>,
    pub model_catalog_revision: u64,
    pub summary_revisions: BTreeMap<String, u64>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub fn coalesce_text_delta(
    state: &SyncState,
    pending: Option<PendingTextDelta>,
    revision: u64,
    session_id: &str,
    turn_id: Option<&str>,
    phase: SessionPhase,
    item_id: &str,
    thinking: bool,
    delta: &str,
) -> (CoalesceAction, Option<PendingTextDelta>) {
    let base_revision = pending
        .as_ref()
        .map_or(0, |p| p.revision)
        .max(state.revision)
        .max(state.live_sessions.get(session_id).map_or(0, |l| l.revision));
    if revision <= base_revision {
        return (CoalesceAction::Drop, pending);
    }
    if state.live_sessions.get(session_id).map(|l| l.phase) != Some(phase) {
        return (CoalesceAction::Passthrough, pending);
    }
    if let Some(ref prev) = pending
        && prev.session_id == session_id
        && prev.turn_id.as_deref() == turn_id
        && prev.phase == phase
        && prev.item_id == item_id
        && prev.thinking == thinking
        && let Some(mut merged) = pending
    {
        merged.revision = revision;
        merged.delta.push_str(delta);
        return (CoalesceAction::Merge(merged), None);
    }
    let next = PendingTextDelta {
        revision,
        session_id: session_id.to_owned(),
        turn_id: turn_id.map(str::to_owned),
        phase,
        item_id: item_id.to_owned(),
        thinking,
        delta: delta.to_owned(),
    };
    (CoalesceAction::Replace(next), pending)
}

pub fn reset_baseline(bootstrap: AppBootstrap) -> SyncState {
    let live_sessions = bootstrap
        .session_states
        .iter()
        .map(|(id, status)| {
            (
                id.clone(),
                LiveSessionState {
                    phase: status.phase,
                    failure: status.failure.clone(),
                    background_tasks: Vec::new(),
                    revision: 0,
                },
            )
        })
        .collect();
    let revision = bootstrap.revision;
    SyncState {
        revision,
        bootstrap: Some(bootstrap),
        session: None,
        live_sessions,
        model_catalog_revision: revision,
        summary_revisions: BTreeMap::new(),
    }
}

pub fn accept_model_catalog(state: &mut SyncState, result: ModelCatalogResult) -> bool {
    let Some(bootstrap) = state.bootstrap.as_mut() else {
        return false;
    };
    if result.revision < bootstrap.revision || result.revision < state.model_catalog_revision {
        return false;
    }
    state.model_catalog_revision = result.revision;
    bootstrap.model_catalog = result.catalog;
    true
}

fn sort_sessions(sessions: &mut [ThreadSummary]) {
    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.thread_id.cmp(&b.thread_id)));
}

pub fn accept_summary(state: &mut SyncState, summary: ThreadSummary, revision: u64) -> bool {
    let Some(bootstrap) = state.bootstrap.as_mut() else {
        return false;
    };
    if revision <= bootstrap.revision {
        return false;
    }
    if let Some(prev_rev) = state.summary_revisions.get(&summary.thread_id)
        && revision < *prev_rev
    {
        return false;
    }
    let ws_key = workspace_key(&summary.cwd);
    let Some(sessions) = bootstrap.sessions_by_workspace.get_mut(&ws_key) else {
        return false;
    };
    state.summary_revisions.insert(summary.thread_id.clone(), revision);
    if let Some(active) = state.session.as_mut()
        && active.summary.thread_id == summary.thread_id
    {
        active.summary = summary.clone();
    }
    sessions.retain(|item| item.thread_id != summary.thread_id);
    sessions.push(summary);
    sort_sessions(sessions);
    true
}

// The revision gate covers both the sidebar and the selected conversation.
fn advance_session<'a>(
    state: &'a mut SyncState,
    id: &str,
    revision: u64,
    phase: SessionPhase,
) -> Option<(&'a mut LiveSessionState, Option<&'a mut SessionView>)> {
    let live = match state.live_sessions.entry(id.to_owned()) {
        std::collections::btree_map::Entry::Occupied(entry) => {
            let live = entry.into_mut();
            if revision <= live.revision {
                return None;
            }
            live.revision = revision;
            live.phase = phase;
            live
        }
        std::collections::btree_map::Entry::Vacant(entry) => entry.insert(LiveSessionState {
            phase,
            failure: None,
            background_tasks: Vec::new(),
            revision,
        }),
    };
    let mut selected = state.session.as_mut().filter(|view| view.summary.thread_id == id);
    if let Some(view) = &mut selected {
        if phase != SessionPhase::Idle && !matches!(view.context, SessionContext::Loaded(_)) {
            view.context = SessionContext::Missing;
        }
        if phase != SessionPhase::Running {
            view.preparing = None;
        }
        view.runtime.phase = phase;
    }
    Some((live, selected))
}

pub fn accept_bootstrap(state: &mut SyncState, mut incoming: AppBootstrap) -> bool {
    if let Some(prev) = state.bootstrap.as_ref() {
        if incoming.revision < prev.revision {
            return false;
        }
        if state.model_catalog_revision > incoming.revision {
            incoming.model_catalog = prev.model_catalog.clone();
        } else {
            state.model_catalog_revision = incoming.revision;
        }
        let mut next_summary_revs = BTreeMap::new();
        for (ws_key, incoming_list) in &mut incoming.sessions_by_workspace {
            let Some(prev_list) = prev.sessions_by_workspace.get(ws_key) else {
                continue;
            };
            let mut merged = None;
            for prev_item in prev_list {
                if let Some(prev_rev) = state.summary_revisions.get(&prev_item.thread_id).copied()
                    && prev_rev > incoming.revision
                {
                    let by_id = merged.get_or_insert_with(|| {
                        std::mem::take(incoming_list)
                            .into_iter()
                            .map(|item| (item.thread_id.clone(), item))
                            .collect::<BTreeMap<_, _>>()
                    });
                    by_id.insert(prev_item.thread_id.clone(), prev_item.clone());
                    next_summary_revs.insert(prev_item.thread_id.clone(), prev_rev);
                }
            }
            if let Some(by_id) = merged {
                let mut merged: Vec<ThreadSummary> = by_id.into_values().collect();
                sort_sessions(&mut merged);
                *incoming_list = merged;
            }
        }
        state.summary_revisions = next_summary_revs;
    } else {
        state.model_catalog_revision = incoming.revision;
        state.summary_revisions.clear();
    }

    if let Some(active) = state.session.as_mut()
        && let Some(found) = incoming
            .sessions_by_workspace
            .values()
            .flatten()
            .find(|item| item.thread_id == active.summary.thread_id)
    {
        active.summary = found.clone();
    }
    state.bootstrap = Some(incoming);
    true
}

pub fn accept_session_start(state: &mut SyncState, started: SessionStartResult) -> bool {
    if state.bootstrap.as_ref().is_some_and(|b| b.revision >= started.revision) {
        return false;
    }
    if let Some((live, selected)) =
        advance_session(state, &started.summary.thread_id, started.revision, started.status.phase)
    {
        live.failure = started.status.failure;
        if let Some(view) = selected {
            view.runtime.failure.clone_from(&live.failure);
        }
    }
    accept_summary(state, started.summary, started.revision);
    true
}

pub fn accept_session_read(state: &mut SyncState, source: SessionReadResult) -> bool {
    let id = source.history.summary.thread_id.clone();
    let prev_rev = state.live_sessions.get(&id).map_or(0, |l| l.revision);
    if source.revision < prev_rev {
        return false;
    }
    accept_summary(state, source.history.summary.clone(), source.revision);
    let (view, background_tasks, revision) = read_execution(source);
    let phase = view.runtime.phase;
    let failure = view.runtime.failure.clone();
    state.session = Some(view);
    if revision >= prev_rev {
        state.live_sessions.insert(
            id,
            LiveSessionState {
                phase,
                failure,
                background_tasks,
                revision,
            },
        );
    }
    true
}

pub struct StreamReduceOutcome {
    pub accepted: bool,
    pub timeline_dirty: bool,
    pub bootstrap_changed: bool,
    pub live_phase_change: Option<(String, Option<SessionPhase>, SessionPhase)>,
    pub bootstrap_failed: Option<protocol::RpcError>,
    pub retained_question_for: Option<(String, Option<String>)>,
}

pub fn reduce_stream(state: &mut SyncState, frame: StreamEnvelope) -> StreamReduceOutcome {
    let mut outcome = StreamReduceOutcome {
        accepted: false,
        timeline_dirty: false,
        bootstrap_changed: false,
        live_phase_change: None,
        bootstrap_failed: None,
        retained_question_for: None,
    };
    if frame.revision <= state.revision {
        return outcome;
    }
    state.revision = frame.revision;
    outcome.accepted = true;

    match frame.event {
        StreamEvent::Ready => {}
        StreamEvent::AppReadFailed { error } => outcome.bootstrap_failed = Some(error),
        StreamEvent::AppChanged { payload } => {
            outcome.bootstrap_changed = accept_bootstrap(state, payload);
        }
        StreamEvent::SessionSummaryChanged { summary } => {
            accept_summary(state, summary, frame.revision);
        }
        StreamEvent::SessionChanged { session_id, payload } => {
            accept_runtime(state, session_id, frame.revision, payload, None, &mut outcome);
        }
        StreamEvent::SessionSettled { session_id, payload, summary } => {
            accept_runtime(state, session_id, frame.revision, payload, Some(summary), &mut outcome);
        }
        StreamEvent::TurnEvent { session_id, payload } => {
            let phase = payload.phase;
            let prev = state.live_sessions.get(&session_id).map(|l| l.phase);
            let Some((live, selected)) = advance_session(state, &session_id, frame.revision, phase) else {
                return outcome;
            };
            outcome.live_phase_change = Some((session_id, prev, phase));
            if let Some(view) = selected {
                view.runtime.failure.clone_from(&live.failure);
                match payload.event {
                    TurnEvent::ContextLoaded { context } => view.context = SessionContext::Loaded(context),
                    TurnEvent::ContextInvalidated => view.context = SessionContext::Missing,
                    _ => {
                        view.compaction_committed |= matches!(
                            payload.event,
                            TurnEvent::ItemUpdated {
                                item: protocol::HistoryItem::Compaction { .. }
                            }
                        );
                        accept_execution_event(view, *payload);
                        outcome.timeline_dirty = true;
                    }
                }
            }
        }
        StreamEvent::SubagentsUpdated { session_id, phase, subagents } => {
            let prev = state.live_sessions.get(&session_id).map(|l| l.phase);
            let Some((_, selected)) = advance_session(state, &session_id, frame.revision, phase) else {
                return outcome;
            };
            outcome.live_phase_change = Some((session_id, prev, phase));
            if let Some(view) = selected {
                if let Some(detail) = &mut view.subagent_detail {
                    let same = |s: &&protocol::VisibleSubagent| s.agent_id == detail.agent_id;
                    match subagents.iter().find(same) {
                        None => view.subagent_detail = None,
                        Some(next)
                            if view
                                .subagents
                                .iter()
                                .find(same)
                                .is_none_or(|prev| prev.state != next.state)
                                || detail.history.as_ref().is_some_and(Result::is_err) =>
                        {
                            detail.seq = None;
                        }
                        _ => {}
                    }
                }
                view.subagents = subagents;
            }
        }
        StreamEvent::BackgroundTaskUpdated { session_id, payload } => {
            let prev = state.live_sessions.get(&session_id).map(|l| l.phase);
            let phase = payload.phase;
            let Some((live, selected)) = advance_session(state, &session_id, frame.revision, phase) else {
                return outcome;
            };
            outcome.live_phase_change = Some((session_id, prev, phase));
            if let Some(view) = selected {
                view.runtime.failure.clone_from(&live.failure);
                outcome.timeline_dirty = prev != Some(phase);
            }
            let tasks = &mut live.background_tasks;
            if let Some(existing) = tasks.iter_mut().find(|t| t.task_id == payload.task.task_id) {
                *existing = payload.task;
            } else {
                tasks.push(payload.task);
            }
        }
    }
    outcome
}

fn accept_runtime(
    state: &mut SyncState,
    session_id: String,
    revision: u64,
    runtime: SessionRuntime,
    summary: Option<ThreadSummary>,
    outcome: &mut StreamReduceOutcome,
) {
    let phase = runtime.phase;
    let prev = state.live_sessions.get(&session_id).map(|l| l.phase);
    let Some((live, selected)) = advance_session(state, &session_id, revision, phase) else {
        return;
    };
    live.failure.clone_from(&runtime.failure);
    outcome.live_phase_change = Some((session_id.clone(), prev, phase));
    if let Some(view) = selected {
        if view.runtime.selection != runtime.selection && !matches!(view.context, SessionContext::Loaded(_)) {
            view.context = SessionContext::Missing;
        }
        if summary.is_some()
            && runtime.failure.as_ref().is_some_and(|f| f.source == SessionOperation::Turn)
            && let Some(last) = view.facts.last_mut()
            && last.status == TurnStatus::Running
        {
            finish_turn(std::sync::Arc::make_mut(last), TurnStatus::Failed);
        }
        view.runtime = runtime;
        outcome.timeline_dirty = true;
    } else {
        outcome.retained_question_for = Some((session_id, runtime.pending_question.map(|q| q.item_id)));
    }
    if let Some(summary) = summary {
        accept_summary(state, summary, revision);
    }
}

pub fn prune_stale_selection(
    state: &mut SyncState,
    selected_workspace_root: &mut Option<String>,
    selected_session_id: &mut Option<String>,
) -> bool {
    let Some(bootstrap) = state.bootstrap.as_ref() else {
        return false;
    };
    let workspaces: BTreeSet<String> = bootstrap.workspaces.iter().map(|w| workspace_key(&w.root)).collect();
    let sessions: BTreeSet<String> =
        bootstrap.sessions_by_workspace.values().flatten().map(|s| s.thread_id.clone()).collect();
    state.live_sessions.retain(|id, _| sessions.contains(id));
    if state.session.as_ref().is_some_and(|s| !sessions.contains(&s.summary.thread_id)) {
        state.session = None;
    }
    let workspace_removed = selected_workspace_root
        .as_deref()
        .is_some_and(|root| !workspaces.contains(&workspace_key(root)));
    let session_removed = selected_session_id.as_deref().is_some_and(|id| !sessions.contains(id));
    let dropped = workspace_removed || session_removed;
    if workspace_removed {
        *selected_workspace_root = None;
    }
    if dropped {
        *selected_session_id = None;
        state.session = None;
    }
    dropped
}

pub fn reduce_unread_single(
    unread: &mut BTreeSet<String>,
    session_id: &str,
    prev_phase: Option<SessionPhase>,
    next_phase: SessionPhase,
    selected: Option<&str>,
) {
    if next_phase != SessionPhase::Idle {
        unread.remove(session_id);
    } else if prev_phase.is_some_and(|phase| phase != SessionPhase::Idle) && selected != Some(session_id) {
        unread.insert(session_id.to_owned());
    }
    if let Some(sel) = selected {
        unread.remove(sel);
    }
}

pub fn reduce_unread_phases(
    unread: &mut BTreeSet<String>,
    previous: &BTreeMap<String, SessionPhase>,
    next: &BTreeMap<String, LiveSessionState>,
    selected: Option<&str>,
) {
    for (id, current) in next {
        if current.phase != SessionPhase::Idle {
            unread.remove(id);
        } else if previous.get(id).is_some_and(|&phase| phase != SessionPhase::Idle)
            && selected != Some(id.as_str())
        {
            unread.insert(id.clone());
        }
    }
    unread.retain(|id| next.contains_key(id));
    if let Some(sel) = selected {
        unread.remove(sel);
    }
}

pub fn session_background_tasks<'a>(
    live_sessions: &'a BTreeMap<String, LiveSessionState>,
    session_id: Option<&str>,
) -> &'a [VisibleBackgroundTask] {
    session_id
        .and_then(|id| live_sessions.get(id))
        .map_or(&[], |live| live.background_tasks.as_slice())
}

pub fn running_task_count(
    live_sessions: &BTreeMap<String, LiveSessionState>,
    session_id: Option<&str>,
) -> usize {
    session_background_tasks(live_sessions, session_id)
        .iter()
        .filter(|task| task.state.is_running())
        .count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextUsageTone {
    Normal,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUsageStats {
    pub percent: u32,
    pub tone: ContextUsageTone,
}

pub fn context_usage_stats(usage: Option<&ContextUsage>) -> ContextUsageStats {
    let percent = match usage {
        Some(u) if u.capacity > 0 => {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "clamped to 0.0..=100.0 integer percentage"
            )]
            let pct = ((u.used as f64 / u.capacity as f64) * 100.0).round().clamp(0.0, 100.0) as u32;
            pct
        }
        _ => 0,
    };
    let tone = if percent >= 90 {
        ContextUsageTone::Danger
    } else if percent >= 75 {
        ContextUsageTone::Warning
    } else {
        ContextUsageTone::Normal
    };
    ContextUsageStats { percent, tone }
}

pub fn selected_session_phase(state: &SyncState, selected_session_id: Option<&str>) -> SessionPhase {
    if let Some(session) = state.session.as_ref() {
        return session.runtime.phase;
    }
    if let Some(id) = selected_session_id
        && let Some(live) = state.live_sessions.get(id)
    {
        return live.phase;
    }
    SessionPhase::Idle
}

pub struct SessionBadge {
    pub class_name: &'static str,
    pub label: &'static str,
}

pub fn session_state_badge(summary: &ThreadSummary, live: Option<&LiveSessionState>) -> SessionBadge {
    if let Some(live) = live {
        if live.phase != SessionPhase::Idle {
            let class_name = match live.phase {
                SessionPhase::Idle => "idle",
                SessionPhase::Running => "running",
                SessionPhase::Compacting => "compacting",
                SessionPhase::Stopping => "stopping",
            };
            return SessionBadge {
                class_name,
                label: phase_text(live.phase),
            };
        }
        if live.failure.as_ref().is_some_and(|f| f.source == SessionOperation::Turn) {
            return SessionBadge {
                class_name: "failed",
                label: SESSION_FAILED_LABEL,
            };
        }
    }
    match summary.status {
        None => SessionBadge {
            class_name: "idle",
            label: SESSION_READY_LABEL,
        },
        Some(status) => {
            let class_name = match status {
                TurnStatus::Running => "running",
                TurnStatus::Completed => "completed",
                TurnStatus::Failed => "failed",
                TurnStatus::Stopped => "stopped",
                TurnStatus::Interrupted => "interrupted",
            };
            SessionBadge {
                class_name,
                label: turn_status_text(status),
            }
        }
    }
}
