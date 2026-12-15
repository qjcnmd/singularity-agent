use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use agent::agent::SteeringInboxHandle;
use protocol::{ModelSelection, SessionPhase};
use tokio_util::sync::CancellationToken;

pub(super) struct ConversationState {
    pub(super) model: ModelSelection,
    pub(super) turn: TurnLifecycle,
    pub(super) compacting: bool,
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
            compacting: false,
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
            TurnLifecycle::Running { .. } if self.compacting => SessionPhase::Compacting,
            TurnLifecycle::Running { .. } => SessionPhase::Running,
        }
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
        let inbox = steering_inbox.lock().expect("turn inbox lock poisoned");
        if self.auto_resume {
            !inbox.pending().is_empty()
        } else {
            inbox.pending().iter().any(|entry| entry.user_input().is_some())
        }
    }

    pub(super) fn has_pending_resume(&self, steering_inbox: &SteeringInboxHandle) -> bool {
        self.auto_resume
            && !self.closing
            && !steering_inbox.lock().expect("turn inbox lock poisoned").pending().is_empty()
    }

    pub(super) fn pause_background_resume(&mut self, steering_inbox: &SteeringInboxHandle) {
        self.auto_resume = false;
        steering_inbox.lock().expect("turn inbox lock poisoned").cancel();
        if let TurnLifecycle::Running { token, .. } = &self.turn {
            token.cancel();
        }
    }
}

pub(super) enum TurnLifecycle {
    Idle,
    Running {
        token: CancellationToken,
        user_stopped: Arc<AtomicBool>,
    },
}

impl TurnLifecycle {
    pub(super) fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}
