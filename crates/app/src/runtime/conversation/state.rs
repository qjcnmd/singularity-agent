use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use agent::agent::SteeringInboxHandle;
use protocol::{ModelSelection, SessionPhase};
use tokio_util::sync::CancellationToken;

pub(super) struct ConversationState {
    pub(super) model: ModelSelection,
    pub(super) turn: TurnLifecycle,
    pub(super) questions: Arc<agent::agent::UserQuestions>,
    pub(super) last_context_window: Option<u64>,
    pub(super) auto_resume: bool,
    pub(super) closing: bool,
    pub(super) inspect_cancel: CancellationToken,
}

impl ConversationState {
    pub(super) fn new(model: ModelSelection, last_context_window: Option<u64>) -> Self {
        Self {
            model,
            turn: TurnLifecycle::Idle,
            questions: Arc::new(agent::agent::UserQuestions::default()),
            last_context_window,
            auto_resume: true,
            closing: false,
            inspect_cancel: CancellationToken::new(),
        }
    }

    pub(super) fn phase(&self) -> SessionPhase {
        match &self.turn {
            TurnLifecycle::Idle => SessionPhase::Idle,
            TurnLifecycle::Running { token, .. } if token.is_cancelled() => SessionPhase::Stopping,
            TurnLifecycle::Running { compacting: true, .. } => SessionPhase::Compacting,
            TurnLifecycle::Running { compacting: false, .. } => SessionPhase::Running,
        }
    }

    pub(super) fn set_compacting(&mut self, value: bool) -> bool {
        if let TurnLifecycle::Running { compacting, .. } = &mut self.turn
            && *compacting != value
        {
            *compacting = value;
            return true;
        }
        false
    }

    pub(super) fn cancel_inspect(&mut self) {
        self.inspect_cancel.cancel();
        self.inspect_cancel = CancellationToken::new();
    }

    pub(super) fn mark_closing(&mut self) {
        self.closing = true;
        self.inspect_cancel.cancel();
    }

    pub(super) fn has_work(
        &self,
        bash_tasks: &agent::tools::BashTasks,
        steering_inbox: &SteeringInboxHandle,
    ) -> bool {
        self.turn.is_busy() || bash_tasks.is_busy() || self.has_active_inbox(steering_inbox)
    }

    pub(super) fn has_active_inbox(&self, steering_inbox: &SteeringInboxHandle) -> bool {
        if self.auto_resume {
            !steering_inbox.is_empty()
        } else {
            steering_inbox.has_user_input()
        }
    }

    pub(super) fn has_pending_resume(&self, steering_inbox: &SteeringInboxHandle) -> bool {
        self.auto_resume && !self.closing && !steering_inbox.is_empty()
    }

    pub(super) fn pause_background_resume(&mut self, steering_inbox: &SteeringInboxHandle) {
        self.auto_resume = false;
        steering_inbox.cancel();
        if let TurnLifecycle::Running { token, .. } = &self.turn {
            token.cancel();
        }
    }
}

pub(super) enum TurnLifecycle {
    Idle,
    Running {
        compacting: bool,
        token: CancellationToken,
        user_stopped: Arc<AtomicBool>,
    },
}

impl TurnLifecycle {
    pub(super) fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}
