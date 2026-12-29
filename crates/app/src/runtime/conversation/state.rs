use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use agent::agent::{SessionHandles, SteeringInboxHandle, UserQuestions};
use protocol::{ModelSelection, SessionOperation, SessionPhase, ThreadHistory, TurnEvent};
use tokio_util::sync::CancellationToken;

use super::activity::Activity;

pub(super) struct PendingModelSelection {
    pub(super) selection: ModelSelection,
    pub(super) context_window: u64,
}

pub(super) struct ConversationState {
    pub(super) model: ModelSelection,
    pub(super) pending_model: Option<PendingModelSelection>,
    pub(super) turn: Option<TurnLifecycle>,
    pub(super) last_context_window: Option<u64>,
    pub(super) auto_resume: bool,
    pub(super) inspect_cancel: CancellationToken,
}

impl ConversationState {
    pub(super) fn new(model: ModelSelection, last_context_window: Option<u64>) -> Self {
        Self {
            model,
            pending_model: None,
            turn: None,
            last_context_window,
            auto_resume: true,
            inspect_cancel: CancellationToken::new(),
        }
    }

    pub(super) fn phase(&self) -> SessionPhase {
        match &self.turn {
            None => SessionPhase::Idle,
            Some(active) if active.operation.token.is_cancelled() => SessionPhase::Stopping,
            Some(active) if active.compacting => SessionPhase::Compacting,
            Some(_) => SessionPhase::Running,
        }
    }

    pub(super) fn cancel_inspect(&mut self) {
        self.inspect_cancel.cancel();
        self.inspect_cancel = CancellationToken::new();
    }

    pub(super) fn has_work(&self, handles: &SessionHandles) -> bool {
        self.turn.is_some() || handles.bash_tasks.is_busy() || self.has_active_inbox(&handles.steering_inbox)
    }

    pub(super) fn has_active_inbox(&self, steering_inbox: &SteeringInboxHandle) -> bool {
        if self.auto_resume {
            !steering_inbox.is_empty()
        } else {
            steering_inbox.has_user_input()
        }
    }

    pub(super) fn has_pending_resume(&self, steering_inbox: &SteeringInboxHandle) -> bool {
        self.auto_resume && !steering_inbox.is_empty()
    }

    pub(super) fn pause_background_resume(&mut self, steering_inbox: &SteeringInboxHandle) {
        self.auto_resume = false;
        steering_inbox.cancel();
        self.cancel_operation();
    }

    pub(super) fn cancel_operation(&self) {
        if let Some(active) = &self.turn {
            active.operation.token.cancel();
        }
    }

    pub(super) fn abort(&self) -> Option<SessionOperation> {
        let operation = &self.turn.as_ref()?.operation;
        // Workers waking on cancellation must already see the user's stop request.
        operation.user_stopped.store(true, Ordering::Release);
        operation.token.cancel();
        Some(operation.source)
    }

    pub(super) fn questions(&self) -> Option<&UserQuestions> {
        let operation = &self.turn.as_ref()?.operation;
        (operation.source == SessionOperation::Turn && !operation.token.is_cancelled())
            .then_some(&operation.questions)
    }

    pub(super) fn set_compacting(&mut self, value: bool) -> bool {
        let Some(active) = &mut self.turn else {
            return false;
        };
        if active.operation.source != SessionOperation::Turn || active.compacting == value {
            return false;
        }
        active.compacting = value;
        true
    }

    pub(super) fn apply_event(&mut self, event: &TurnEvent) -> Option<&str> {
        let active = self.turn.as_mut()?;
        active.activity.apply(event);
        let operation = &active.operation;
        (operation.source == SessionOperation::Turn).then_some(operation.turn_id.as_str())
    }

    pub(super) fn merge_activity(&self, page: &mut ThreadHistory) {
        if let Some(active) = &self.turn {
            match active.operation.source {
                SessionOperation::Turn => active.activity.merge_turn(page, &active.operation.turn_id),
                SessionOperation::Compaction => active.activity.merge_manual_compaction(page),
            }
        }
    }
}

pub(super) struct Operation {
    pub(super) source: SessionOperation,
    pub(super) turn_id: String,
    pub(super) started_at: Option<String>,
    pub(super) token: CancellationToken,
    pub(super) questions: Arc<UserQuestions>,
    pub(super) selection: ModelSelection,
    user_stopped: AtomicBool,
}

impl Operation {
    pub(super) fn new(source: SessionOperation, selection: ModelSelection) -> Self {
        Self {
            source,
            turn_id: uuid::Uuid::new_v4().to_string(),
            started_at: None,
            token: CancellationToken::new(),
            questions: Arc::default(),
            selection,
            user_stopped: AtomicBool::new(false),
        }
    }

    pub(super) fn user_stopped(&self) -> bool {
        self.user_stopped.load(Ordering::Acquire)
    }
}

pub(super) struct TurnLifecycle {
    operation: Arc<Operation>,
    compacting: bool,
    activity: Activity,
}

impl TurnLifecycle {
    pub(super) fn new(operation: Arc<Operation>) -> Self {
        Self {
            compacting: operation.source == SessionOperation::Compaction,
            operation,
            activity: Activity::default(),
        }
    }
}
