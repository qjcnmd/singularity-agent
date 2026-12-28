use super::actor::SessionActor;
use crate::runtime::history::HistoryProjector;
use agent::agent::AgentEvent;
use agent::session::{RequestObservation, SessionData, SessionEntry, SessionError};
use protocol::{
    ContextUsage, ModelSelection, SessionFailure, SessionReadResult, SessionRuntime, StreamEvent,
    ThreadHistory, ThreadSummary, TurnEvent, TurnStatus,
};

pub(super) struct ConversationView {
    pub(super) last_event_revision: u64,
    pub(super) summary: ThreadSummary,
    pub(super) summary_version: u64,
    projector: HistoryProjector,
    projector_error: Option<String>,
    pub(super) failure: Option<SessionFailure>,
    pub(super) context: Option<Vec<protocol::ContextModule>>,
}

impl ConversationView {
    pub(super) fn from_session(data: &SessionData, initial_revision: u64) -> Self {
        let (summary_version, summary) = data.summary_snapshot();
        let (projector, projector_error) = match HistoryProjector::from_session(data) {
            Ok(projector) => (projector, None),
            Err(error) => (HistoryProjector::default(), Some(error.to_string())),
        };
        Self {
            last_event_revision: initial_revision,
            summary,
            summary_version,
            projector,
            projector_error,
            failure: None,
            context: None,
        }
    }

    pub(super) fn reset(&mut self, projector: HistoryProjector) {
        self.projector = projector;
        self.projector_error = None;
        self.failure = None;
        self.context = None;
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        self.projector.estimated_bytes().saturating_mul(2)
    }

    pub(super) fn set_projector_error(&mut self, error: String) {
        self.projector_error = Some(error);
    }

    pub(super) fn sync_summary(&mut self, (version, summary): (u64, ThreadSummary)) {
        if version >= self.summary_version {
            self.summary_version = version;
            self.summary = summary;
        }
    }

    pub(super) fn record_observation(&mut self, entry_id: &str, observation: &RequestObservation) {
        self.projector.apply_observation(entry_id, observation);
    }

    pub(super) fn reset_context_usage(
        &mut self,
        model: &ModelSelection,
        context_window: Option<u64>,
    ) -> bool {
        let had_usage = self.projector.context_usage(model, context_window).is_some();
        self.projector.reset_context_usage();
        had_usage
    }

    pub(super) fn context_usage(
        &self,
        model: &ModelSelection,
        context_window: Option<u64>,
    ) -> Option<ContextUsage> {
        self.projector.context_usage(model, context_window)
    }

    pub(super) fn snapshot_history(&self) -> Result<ThreadHistory, SessionError> {
        if let Some(error) = &self.projector_error {
            return Err(SessionError::InvalidSession(error.clone()));
        }
        Ok(self.projector.snapshot(&self.summary))
    }

    pub(super) fn apply_committed_entry(&mut self, entry: &SessionEntry) -> Result<bool, SessionError> {
        if self.projector_error.is_some() {
            return Ok(false);
        }
        self.projector.apply_committed_entry(entry)
    }
}

impl SessionActor {
    pub(super) fn start_result(&self) -> protocol::SessionStartResult {
        protocol::SessionStartResult {
            summary: self.view.summary.clone(),
            status: self.status(),
            revision: self.view.last_event_revision,
        }
    }

    pub(super) fn status(&self) -> protocol::SessionStatus {
        protocol::SessionStatus {
            phase: self.state.phase(),
            failure: self.view.failure.clone(),
        }
    }

    pub(super) fn runtime(&self) -> SessionRuntime {
        let usage = self.view.projector.usage();
        SessionRuntime {
            phase: self.state.phase(),
            selection: self.state.model.clone(),
            pending_selection: self.state.pending_model.as_ref().map(|pending| pending.selection.clone()),
            context_usage: self.view.context_usage(&self.state.model, self.state.last_context_window),
            model_usage: usage.has_metrics().then(|| usage.clone()),
            pending_question: self.state.turn.pending_question(),
            pending_messages: self.resources.handles.steering_inbox.pending_messages(),
            failure: self.view.failure.clone(),
            todos: self.view.projector.todos().to_vec(),
        }
    }

    pub(super) fn read(&self, reply: tokio::sync::oneshot::Sender<Result<SessionReadResult, SessionError>>) {
        if reply.is_closed() {
            return;
        }
        let _ = reply.send(self.snapshot_read());
    }

    pub(super) fn snapshot_read(&self) -> Result<SessionReadResult, SessionError> {
        let history = self.view.snapshot_history()?;
        Ok(self.finish_read(history))
    }

    fn finish_read(&self, mut history: ThreadHistory) -> SessionReadResult {
        let background_tasks = self.resources.handles.bash_tasks.list().into_iter().map(Into::into).collect();
        let runtime = self.runtime();
        self.state.turn.merge_activity(&mut history);
        if let Some(failure) = &self.view.failure
            && let Some(item_id) = &failure.error.item_id
            && let Some(turn) = history.turns.last_mut()
            && !turn.items.iter().any(|item| item.id() == item_id)
        {
            std::sync::Arc::make_mut(turn).items.push(protocol::HistoryItem::CompactionResult {
                id: item_id.clone(),
                status: TurnStatus::Failed,
                message: Some(failure.error.message.clone()),
            });
        }
        SessionReadResult {
            revision: self.view.last_event_revision,
            history,
            runtime,
            background_tasks,
            subagents: self.resources.handles.collaboration.list(),
            context: self.view.context.clone(),
        }
    }

    pub(super) fn apply_committed_entry(
        &mut self,
        entry: &SessionEntry,
        summary: Option<(u64, ThreadSummary)>,
    ) {
        if let Some(summary) = summary {
            self.view.sync_summary(summary);
        }
        match self.view.apply_committed_entry(entry) {
            Ok(true) => self.publish_changed(),
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    thread_id = %self.resources.thread_id,
                    %error,
                    "failed to project committed ledger entry"
                );
                self.view.set_projector_error(error.to_string());
            }
        }
    }

    pub(super) fn publish(&mut self, event: StreamEvent) {
        self.view.last_event_revision = self.hub.emit(event);
    }

    pub(super) fn publish_changed(&mut self) {
        let payload = self.runtime();
        self.publish(StreamEvent::SessionChanged {
            session_id: self.resources.thread_id.clone(),
            payload,
        });
    }

    pub(super) fn publish_summary(&mut self, version: u64, summary: ThreadSummary) {
        if version < self.view.summary_version {
            return;
        }
        self.view.summary_version = version;
        self.view.summary = summary.clone();
        self.publish(StreamEvent::SessionSummaryChanged { summary });
    }

    pub(super) fn invalidate_context_view(&mut self) {
        if self.view.context.take().is_some() {
            self.publish_event(TurnEvent::ContextInvalidated);
        }
    }

    pub(super) fn on_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::SessionStateChanged => self.publish_changed(),
            AgentEvent::SessionSummaryChanged { version, summary } => {
                self.publish_summary(version, summary);
            }
            AgentEvent::ProviderAttempt { entry_id, observation, summary } => {
                self.view.sync_summary(summary);
                self.view.record_observation(&entry_id, &observation);
                self.publish_changed();
            }
            AgentEvent::ContextUsageReset { summary } => {
                self.view.sync_summary(summary);
                if self.view.reset_context_usage(&self.state.model, self.state.last_context_window) {
                    self.publish_changed();
                }
            }
            AgentEvent::CompactionStateChanged(compacting) => {
                if self.state.turn.set_compacting(compacting) {
                    self.publish_changed();
                }
            }
            AgentEvent::ContextLoaded { generation, context } => {
                if self.resources.handles.prefix_cache.generation() == generation {
                    self.publish_event(TurnEvent::ContextLoaded { context });
                }
            }
            AgentEvent::ContextInvalidated => self.invalidate_context_view(),
            AgentEvent::TurnCommitted { entry, summary, event } => {
                self.apply_committed_entry(&entry, summary);
                self.publish_event(event);
            }
            AgentEvent::Turn(event) => self.publish_event(event),
        }
    }

    pub(super) fn publish_event(&mut self, mut event: TurnEvent) {
        let usage = self.view.projector.usage();
        match &mut event {
            TurnEvent::MessageFinished { items, .. } => {
                agent::message::attach_usage(items, usage);
            }
            TurnEvent::TurnCompleted { stats, .. } | TurnEvent::TurnFailed { stats, .. } => {
                *stats = Some(usage.clone());
            }
            TurnEvent::ContextLoaded { context } => {
                self.view.context = Some(context.clone());
            }
            TurnEvent::ContextInvalidated => {
                self.view.context = None;
            }
            TurnEvent::TurnStarted { .. }
            | TurnEvent::ToolPreparing(_)
            | TurnEvent::ItemUpdated { .. }
            | TurnEvent::TextDelta { .. }
            | TurnEvent::MessageDiscarded { .. }
            | TurnEvent::ToolOutput { .. }
            | TurnEvent::ToolFinished { .. } => {}
        }
        let phase = self.state.phase();
        self.state.turn.apply_event(&event);
        let turn_id = self.state.turn.turn_id();
        self.view.last_event_revision =
            self.hub.emit_turn_event(&self.resources.thread_id, turn_id, phase, event);
    }
}
