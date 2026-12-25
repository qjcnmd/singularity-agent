use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use agent::agent::{SteeringInboxHandle, UserQuestions};
use protocol::{ModelSelection, PendingQuestion, SessionPhase, ThreadHistory, TurnEvent, UserQuestionAnswer};
use tokio_util::sync::CancellationToken;

use super::activity::Activity;

pub(super) struct PendingModelSelection {
    pub(super) selection: ModelSelection,
    pub(super) context_window: u64,
}

pub(super) struct ConversationState {
    pub(super) model: ModelSelection,
    pub(super) pending_model: Option<PendingModelSelection>,
    pub(super) turn: TurnLifecycle,
    pub(super) last_context_window: Option<u64>,
    pub(super) auto_resume: bool,
    pub(super) inspect_cancel: CancellationToken,
}

impl ConversationState {
    pub(super) fn new(model: ModelSelection, last_context_window: Option<u64>) -> Self {
        Self {
            model,
            pending_model: None,
            turn: TurnLifecycle::Idle,
            last_context_window,
            auto_resume: true,
            inspect_cancel: CancellationToken::new(),
        }
    }

    pub(super) fn phase(&self) -> SessionPhase {
        self.turn.phase()
    }

    pub(super) fn cancel_inspect(&mut self) {
        self.inspect_cancel.cancel();
        self.inspect_cancel = CancellationToken::new();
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
        self.auto_resume && !steering_inbox.is_empty()
    }

    pub(super) fn pause_background_resume(&mut self, steering_inbox: &SteeringInboxHandle) {
        self.auto_resume = false;
        steering_inbox.cancel();
        self.turn.cancel();
    }
}

pub(super) enum TurnLifecycle {
    Idle,
    Turn {
        turn_id: String,
        compacting: bool,
        token: CancellationToken,
        user_stopped: Arc<AtomicBool>,
        questions: Arc<UserQuestions>,
        activity: Activity,
    },
    ManualCompaction {
        token: CancellationToken,
        user_stopped: Arc<AtomicBool>,
        activity: Activity,
    },
}

impl TurnLifecycle {
    pub(super) fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub(super) fn phase(&self) -> SessionPhase {
        match self {
            Self::Idle => SessionPhase::Idle,
            Self::Turn { token, .. } | Self::ManualCompaction { token, .. } if token.is_cancelled() => {
                SessionPhase::Stopping
            }
            Self::Turn { compacting: true, .. } | Self::ManualCompaction { .. } => SessionPhase::Compacting,
            Self::Turn { compacting: false, .. } => SessionPhase::Running,
        }
    }

    pub(super) fn turn_id(&self) -> Option<&str> {
        match self {
            Self::Turn { turn_id, .. } => Some(turn_id.as_str()),
            Self::Idle | Self::ManualCompaction { .. } => None,
        }
    }

    pub(super) fn set_compacting(&mut self, value: bool) -> bool {
        match self {
            Self::Turn { compacting, .. } if *compacting != value => {
                *compacting = value;
                true
            }
            Self::Idle | Self::Turn { .. } | Self::ManualCompaction { .. } => false,
        }
    }

    pub(super) fn pending_question(&self) -> Option<PendingQuestion> {
        match self {
            Self::Turn { token, questions, .. } if !token.is_cancelled() => questions.pending(),
            Self::Idle | Self::Turn { .. } | Self::ManualCompaction { .. } => None,
        }
    }

    pub(super) fn answer_question(
        &self,
        item_id: &str,
        answers: Vec<UserQuestionAnswer>,
    ) -> Result<(), String> {
        match self {
            Self::Turn { token, questions, .. } if !token.is_cancelled() => {
                questions.answer(item_id, answers)
            }
            Self::Idle | Self::Turn { .. } | Self::ManualCompaction { .. } => {
                Err("该任务已停止等待回答。".into())
            }
        }
    }

    pub(super) fn abort(&self) -> bool {
        match self {
            Self::Turn { token, user_stopped, .. } | Self::ManualCompaction { token, user_stopped, .. } => {
                // Publish user_stopped before cancelling so workers waking on token observe it.
                user_stopped.store(true, Ordering::Release);
                token.cancel();
                true
            }
            Self::Idle => false,
        }
    }

    pub(super) fn cancel(&self) {
        match self {
            Self::Turn { token, .. } | Self::ManualCompaction { token, .. } => token.cancel(),
            Self::Idle => {}
        }
    }

    pub(super) fn apply_event(&mut self, event: &TurnEvent) {
        match self {
            Self::Idle => {}
            Self::Turn { activity, .. } | Self::ManualCompaction { activity, .. } => activity.apply(event),
        }
    }

    pub(super) fn merge_activity(&self, page: &mut ThreadHistory) {
        match self {
            Self::Idle => {}
            Self::Turn { turn_id, activity, .. } => activity.merge_turn(page, turn_id),
            Self::ManualCompaction { activity, .. } => activity.merge_manual_compaction(page),
        }
    }
}
