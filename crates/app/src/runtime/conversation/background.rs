use super::actor::SessionActor;
use protocol::{SessionFailure, SessionOperation, StreamEvent};

impl SessionActor {
    pub(super) fn on_background_update(&mut self, update: agent::tools::BashTaskUpdate) {
        match update {
            agent::tools::BashTaskUpdate::Updated(task) => {
                let running = task.state.is_running();
                if running {
                    self.background_tasks.insert(task.task_id.clone());
                } else {
                    self.background_tasks.remove(&task.task_id);
                }
                self.publish_background_task(task.into());
                if !running {
                    self.begin_pending_operation();
                }
            }
            agent::tools::BashTaskUpdate::Failed { task, error } => {
                self.background_tasks.remove(&task.task_id);
                self.set_background_failure(error);
                self.publish_background_task(task.into());
                self.publish_changed();
            }
        }
    }

    fn publish_background_task(&mut self, task: protocol::VisibleBackgroundTask) {
        let phase = self.state.phase();
        self.publish(StreamEvent::BackgroundTaskUpdated {
            session_id: self.thread_id.clone(),
            payload: Box::new(protocol::BackgroundTaskUpdate { phase, task }),
        });
    }

    pub(super) fn background_error(&mut self, message: String) {
        self.set_background_failure(message);
        self.publish_changed();
    }

    fn set_background_failure(&mut self, message: String) {
        self.state.pause_background_resume(&self.resources.steering_inbox);
        self.view.failure = Some(SessionFailure {
            source: SessionOperation::Turn,
            error: protocol::TurnErrorDetail { message, item_id: None },
        });
    }
}
