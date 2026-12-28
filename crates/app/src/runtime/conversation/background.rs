use std::sync::Arc;

use super::ConversationError;
use super::actor::{SessionActor, WorkerKind};
use protocol::{SessionFailure, SessionOperation, StreamEvent};
use tokio::sync::oneshot;

impl SessionActor {
    pub(super) fn on_subagents_updated(&mut self) {
        self.publish(StreamEvent::SubagentsUpdated {
            session_id: self.resources.thread_id.clone(),
            phase: self.state.phase(),
            subagents: self.resources.handles.collaboration.list(),
        });
    }

    pub(super) fn read_subagent(
        &mut self,
        agent_id: &str,
        reply: oneshot::Sender<Result<super::SubagentSnapshot, ConversationError>>,
    ) {
        if !self.lifecycle.is_active() {
            let _ = reply.send(Err(ConversationError::Busy));
            return;
        }
        let target = self.resources.handles.collaboration.history_target(agent_id);
        self.workers.spawn(WorkerKind::Auxiliary, async move {
            let result = tokio::task::spawn_blocking(move || {
                let (dir, live) = target.map_err(ConversationError::Message)?;
                let session =
                    agent::agent::child_session::history(&dir).map_err(ConversationError::Message)?;
                let mut history = super::view::ConversationView::from_session(session.data(), 0)
                    .snapshot_history()
                    .map_err(ConversationError::Session)?;
                let events = live.map(|live| {
                    live.activity.merge_turn(&mut history, &live.turn_id);
                    (live.turn_id, live.events)
                });
                Ok((history, events))
            })
            .await
            .unwrap_or_else(|error| Err(ConversationError::Message(error.to_string())));
            let _ = reply.send(result);
        });
    }

    pub(super) fn stop_background_task(
        &mut self,
        task_id: String,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    ) {
        let tasks = Arc::clone(&self.resources.handles.bash_tasks);
        self.workers.spawn(WorkerKind::Auxiliary, async move {
            let result = tasks.stop(&task_id).await.map_err(ConversationError::Message);
            let _ = reply.send(result);
        });
    }

    pub(super) fn on_background_update(&mut self, update: agent::tools::BashTaskUpdate) {
        match update {
            agent::tools::BashTaskUpdate::Updated(task) => {
                let running = task.state.is_running();
                self.publish_background_task(task.into());
                if !running {
                    self.begin_pending_operation();
                }
            }
            agent::tools::BashTaskUpdate::Failed { task, error } => {
                self.set_background_failure(error);
                self.publish_background_task(task.into());
                self.publish_changed();
            }
        }
    }

    fn publish_background_task(&mut self, task: protocol::VisibleBackgroundTask) {
        let phase = self.state.phase();
        self.publish(StreamEvent::BackgroundTaskUpdated {
            session_id: self.resources.thread_id.clone(),
            payload: Box::new(protocol::BackgroundTaskUpdate { phase, task }),
        });
    }

    pub(super) fn background_error(&mut self, message: String) {
        self.set_background_failure(message);
        self.publish_changed();
    }

    fn set_background_failure(&mut self, message: String) {
        self.state.pause_background_resume(&self.resources.handles.steering_inbox);
        self.view.failure = Some(SessionFailure {
            source: SessionOperation::Turn,
            error: protocol::TurnErrorDetail { message, item_id: None },
        });
    }
}
