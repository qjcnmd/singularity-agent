use super::actor::SessionActor;
use crate::runtime::history::HistoryProjector;
use agent::agent::AgentEvent;
use agent::session::{RequestObservation, SessionData, SessionEntry, SessionError};
use protocol::{
    ContextUsage, ModelSelection, SessionFailure, SessionReadResult, SessionRuntime, StreamEvent,
    ThreadHistory, ThreadSummary, TurnEvent, TurnEventEnvelope, TurnStatus,
};

pub(super) struct ConversationView {
    pub(super) last_event_revision: u64,
    pub(super) summary: ThreadSummary,
    pub(super) summary_version: u64,
    projector: HistoryProjector,
    projector_error: Option<String>,
    pub(super) failure: Option<SessionFailure>,
    pub(super) context_usage: Option<ContextUsage>,
    pub(super) context: Option<Vec<protocol::ContextModule>>,
}

impl ConversationView {
    pub(super) fn from_session(
        data: &SessionData,
        model: &ModelSelection,
        context_window: Option<u64>,
        initial_revision: u64,
    ) -> Self {
        let (summary_version, summary) = data.summary_snapshot();
        let (projector, projector_error) = match HistoryProjector::from_session(data) {
            Ok(projector) => (projector, None),
            Err(error) => (HistoryProjector::default(), Some(error.to_string())),
        };
        let context_usage = projector.context_usage(model, context_window);
        Self {
            last_event_revision: initial_revision,
            summary,
            summary_version,
            projector,
            projector_error,
            failure: None,
            context_usage,
            context: None,
        }
    }

    pub(super) fn reset(
        &mut self,
        projector: HistoryProjector,
        model: &ModelSelection,
        context_window: Option<u64>,
    ) {
        self.projector = projector;
        self.projector_error = None;
        self.failure = None;
        self.context = None;
        self.context_usage = self.projector.context_usage(model, context_window);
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

    pub(super) fn record_observation(
        &mut self,
        observation: &RequestObservation,
        model: &ModelSelection,
        context_window: Option<u64>,
    ) {
        self.projector.apply_observation(observation);
        self.context_usage = self.projector.context_usage(model, context_window);
    }

    pub(super) fn reset_context_usage(&mut self) -> bool {
        self.projector.reset_context_usage();
        self.context_usage.take().is_some()
    }

    pub(super) fn compute_context_usage(
        &self,
        model: &ModelSelection,
        context_window: Option<u64>,
    ) -> Option<ContextUsage> {
        self.projector.context_usage(model, context_window)
    }

    pub(super) fn refresh_context_usage(&mut self, model: &ModelSelection, context_window: Option<u64>) {
        self.context_usage = self.projector.context_usage(model, context_window);
    }

    pub(super) fn snapshot_history(&self) -> Result<ThreadHistory, SessionError> {
        if let Some(error) = &self.projector_error {
            return Err(SessionError::InvalidSession(error.clone()));
        }
        Ok(self.projector.snapshot(&self.summary))
    }

    pub(super) fn apply_committed_entry(
        &mut self,
        entry: &SessionEntry,
        model: &ModelSelection,
        context_window: Option<u64>,
    ) -> Result<(), SessionError> {
        if self.projector_error.is_some() {
            return Ok(());
        }
        let result = self.projector.apply_committed_entry(entry);
        self.context_usage = self.projector.context_usage(model, context_window);
        result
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
            context_usage: self.view.context_usage.clone(),
            model_usage: usage.has_metrics().then(|| usage.clone()),
            pending_question: self.state.turn.pending_question(),
            pending_messages: self.resources.steering_inbox.pending_messages(),
            failure: self.view.failure.clone(),
        }
    }

    pub(super) fn read(
        &mut self,
        reply: tokio::sync::oneshot::Sender<Result<SessionReadResult, SessionError>>,
    ) {
        if reply.is_closed() {
            return;
        }
        let _ = reply.send(self.snapshot_read());
    }

    pub(super) fn snapshot_read(&mut self) -> Result<SessionReadResult, SessionError> {
        self.view.refresh_context_usage(&self.state.model, self.state.last_context_window);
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
            turn.items.push(protocol::HistoryItem::CompactionResult {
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
        if let Err(error) =
            self.view.apply_committed_entry(entry, &self.state.model, self.state.last_context_window)
        {
            tracing::error!(
                thread_id = %self.thread_id,
                %error,
                "failed to project committed ledger entry"
            );
            self.view.set_projector_error(error.to_string());
        }
    }

    pub(super) fn publish(&mut self, event: StreamEvent) {
        self.view.last_event_revision = self.hub.emit(event);
    }

    pub(super) fn publish_changed(&mut self) {
        self.view.refresh_context_usage(&self.state.model, self.state.last_context_window);
        let payload = self.runtime();
        self.publish(StreamEvent::SessionChanged {
            session_id: self.thread_id.clone(),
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
            AgentEvent::ProviderAttempt { observation, summary } => {
                self.view.sync_summary(summary);
                self.view
                    .record_observation(&observation, &self.state.model, self.state.last_context_window);
                self.publish_changed();
            }
            AgentEvent::ContextUsageReset { summary } => {
                self.view.sync_summary(summary);
                if self.view.reset_context_usage() {
                    self.publish_changed();
                }
            }
            AgentEvent::CompactionStateChanged(compacting) => {
                if self.state.turn.set_compacting(compacting) {
                    self.publish_changed();
                }
            }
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
            | TurnEvent::ItemUpdated { .. }
            | TurnEvent::TextDelta { .. }
            | TurnEvent::MessageDiscarded { .. }
            | TurnEvent::ToolOutput { .. }
            | TurnEvent::ToolFinished { .. } => {}
        }
        let phase = self.state.phase();
        self.state.turn.apply_event(&event);
        let turn_id = self.state.turn.turn_id().map(str::to_owned);
        self.publish(StreamEvent::TurnEvent {
            session_id: self.thread_id.clone(),
            payload: Box::new(TurnEventEnvelope { turn_id, event, phase }),
        });
    }
}
