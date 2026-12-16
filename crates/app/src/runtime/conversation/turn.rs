use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use agent::agent::{Agent, AgentConfig, AgentError, AgentEvent, RequestContext, UserQuestions};
use agent::session::LedgerRecord;
use model::ModelClient;
use protocol::{ModelSelection, TurnCompletionStatus, TurnErrorDetail, TurnEvent, TurnStatus};
use tokio_util::sync::CancellationToken;

use super::actor::ConversationResources;
use super::{Command, Conversation, ConversationError, InspectPermit, Mailbox, Operation, SessionCommand};

impl ConversationResources {
    pub(super) async fn run_single_turn(
        self: &Arc<Self>,
        operation: &Operation,
        mailbox: &Mailbox,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<TurnStatus, TurnErrorDetail> {
        let resources = Arc::clone(self);
        let prep_turn_id = operation.turn_id.clone();
        let prep_token = operation.token.clone();
        let prep_questions = Arc::clone(&operation.questions);
        let saved_start = operation.started_at.clone();
        let selection = operation.selection.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            resources.prepare_turn(prep_turn_id, &prep_token, &prep_questions, saved_start, &selection)
        })
        .await
        .expect("turn preparation completes while the runtime is running");
        let ready = match prepared {
            Ok(PreparedTurn::Ready(ready)) => *ready,
            result => {
                let error = result.err();
                let user_stopped = operation.user_stopped.load(Ordering::Acquire);
                let outcome = match error {
                    Some(error) if !user_stopped => TurnOutcome::Failed(error),
                    _ if user_stopped => TurnOutcome::Completed(TurnCompletionStatus::Stopped),
                    _ => TurnOutcome::Completed(TurnCompletionStatus::Interrupted),
                };
                if operation.started_at.is_some() {
                    return self.finish_turn(&operation.turn_id, outcome, sink).await;
                }
                return match outcome {
                    TurnOutcome::Completed(status) => Ok(status.into_turn_status()),
                    TurnOutcome::Failed(error) => Err(error),
                };
            }
        };
        let ReadyTurn { mut agent, started_at, context_window } = ready;
        let selection = operation.selection.clone();
        let _ = mailbox.send(Command::Internal(Box::new(move |actor| {
            if actor.state.model == selection {
                actor.state.last_context_window = Some(context_window);
            }
            actor.publish_event(TurnEvent::TurnStarted { started_at });
        })));

        let run_result = agent.run(sink, &operation.token).await;
        let cancel_accepted = operation.user_stopped.load(Ordering::Acquire);
        let outcome = match run_result {
            Ok(()) if cancel_accepted => TurnOutcome::Completed(TurnCompletionStatus::Stopped),
            Ok(()) => TurnOutcome::Completed(TurnCompletionStatus::Completed),
            Err(AgentError::Aborted) if cancel_accepted => {
                TurnOutcome::Completed(TurnCompletionStatus::Stopped)
            }
            Err(AgentError::Aborted) => TurnOutcome::Completed(TurnCompletionStatus::Interrupted),
            Err(error) => {
                if error.is_session_failure() {
                    return Err(error.detail());
                }
                TurnOutcome::Failed(error.detail())
            }
        };
        self.finish_turn(&operation.turn_id, outcome, sink).await
    }

    async fn finish_turn(
        &self,
        turn_id: &str,
        outcome: TurnOutcome,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<TurnStatus, TurnErrorDetail> {
        let (turn_status, error) = match &outcome {
            TurnOutcome::Completed(status) => (status.into_turn_status(), None),
            TurnOutcome::Failed(error) => (TurnStatus::Failed, Some(error.clone())),
        };
        let record = LedgerRecord::OperationFinished {
            turn_id: turn_id.to_owned(),
            outcome: turn_status,
            error: error.clone(),
        };
        let finished_at =
            match self.handles.session.write_async(move |writer| writer.append_record(record)).await {
                Ok(timestamp) => timestamp,
                Err(storage_error) => {
                    let message = match error {
                        Some(error) => format!("{}; 保存执行结果失败：{storage_error}", error.message),
                        None => format!("保存执行结果失败：{storage_error}"),
                    };
                    return Err(TurnErrorDetail { message, item_id: None });
                }
            };
        match outcome {
            TurnOutcome::Failed(error) => {
                sink(AgentEvent::Turn(TurnEvent::TurnFailed { error, finished_at, stats: None }));
            }
            TurnOutcome::Completed(status) => {
                sink(AgentEvent::Turn(TurnEvent::TurnCompleted { status, finished_at, stats: None }));
            }
        }
        Ok(turn_status)
    }

    pub(super) async fn compact_thread(
        self: &Arc<Self>,
        operation: &Operation,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<TurnStatus, TurnErrorDetail> {
        let resources = Arc::clone(self);
        let selection = operation.selection.clone();
        let prepared = tokio::task::spawn_blocking(move || resources.prepare_request_context(&selection))
            .await
            .expect("compaction preparation completes while the runtime is running");
        let mut requests = match prepared {
            Ok(requests) => requests,
            Err(_) if operation.user_stopped.load(Ordering::Acquire) => return Ok(TurnStatus::Stopped),
            Err(error) => return Err(error),
        };
        let result = requests.compact_manual(sink, &operation.token).await;
        let cancelled = operation.user_stopped.load(Ordering::Acquire);
        match result {
            Ok(()) if cancelled => Ok(TurnStatus::Stopped),
            Ok(()) => Ok(TurnStatus::Completed),
            Err(AgentError::Aborted) if cancelled => Ok(TurnStatus::Stopped),
            Err(AgentError::Aborted) => Ok(TurnStatus::Interrupted),
            Err(error) if error.is_session_failure() => Err(error.detail()),
            Err(_) if cancelled => Ok(TurnStatus::Stopped),
            Err(error) => Err(error.detail()),
        }
    }

    fn prepare_turn(
        &self,
        turn_id: String,
        token: &CancellationToken,
        questions: &Arc<UserQuestions>,
        saved_start: Option<String>,
        selection: &ModelSelection,
    ) -> Result<PreparedTurn, TurnErrorDetail> {
        if token.is_cancelled() {
            return Ok(PreparedTurn::Cancelled);
        }
        let context = self.prepare_request_context(selection)?;
        let context_window = context.context_window();
        let agent = Agent::new(context, self.steering_inbox.clone(), Arc::clone(questions));
        if token.is_cancelled() {
            return Ok(PreparedTurn::Cancelled);
        }
        let started_at = match saved_start {
            Some(started_at) => started_at,
            None => self
                .handles
                .session
                .with_sync(|writer| writer.append_operation_started(turn_id))
                .map_err(preparation_error)?,
        };
        Ok(PreparedTurn::Ready(Box::new(ReadyTurn { agent, started_at, context_window })))
    }

    fn load_agent_config(&self) -> Result<AgentConfig, String> {
        let instruction_home = self.home.clone();
        let initial_instructions =
            app_core::load_agent_instructions(Path::new(&self.cwd), &instruction_home)?;
        Ok(AgentConfig {
            instruction_home,
            initial_instructions,
            disabled_modules: self.disabled_modules.clone(),
            interactive_ui: self.interactive_ui,
        })
    }

    fn prepare_request_context(&self, selection: &ModelSelection) -> Result<RequestContext, TurnErrorDetail> {
        let provider = ModelClient::new(&self.handles.models, selection).map_err(preparation_error)?;
        let (config, preloaded_generation) = if self.handles.prefix_cache.is_locked() {
            (
                AgentConfig {
                    instruction_home: self.home.clone(),
                    initial_instructions: Vec::new(),
                    disabled_modules: self.disabled_modules.clone(),
                    interactive_ui: self.interactive_ui,
                },
                None,
            )
        } else {
            let generation = self.handles.prefix_cache.generation();
            (self.load_agent_config().map_err(preparation_error)?, Some(generation))
        };
        Ok(RequestContext::new(provider, config, self.handles.clone(), preloaded_generation))
    }
}

impl Conversation {
    pub(crate) async fn inspect_context(
        &self,
        shutdown: &CancellationToken,
    ) -> Result<(), ConversationError> {
        let Some(InspectPermit { cancel, context_window }) = self
            .request(|reply| SessionCommand::BeginInspect { shutdown: shutdown.clone(), reply })
            .await??
        else {
            return Ok(());
        };

        let resources = Arc::clone(&self.resources);
        let result = tokio::select! {
            biased;
            () = shutdown.cancelled() => return Ok(()),
            () = cancel.cancelled() => Err(ConversationError::Busy),
            result = async {
                let config = tokio::task::spawn_blocking(move || resources.load_agent_config())
                    .await
                    .expect("context preparation completes while the runtime is running")
                    .map_err(ConversationError::Message)?;
                Ok::<_, ConversationError>(
                    agent::agent::modules::inspect(
                        Path::new(&self.resources.cwd),
                        &config,
                        Arc::clone(&self.resources.handles.models),
                        &self.resources.handles.mcp,
                        context_window,
                        &cancel,
                    ).await?,
                )
            } => result,
        };
        self.request(|reply| SessionCommand::FinishInspect {
            shutdown: shutdown.clone(),
            cancel,
            result,
            reply,
        })
        .await?
    }
}

struct ReadyTurn {
    agent: Agent,
    started_at: String,
    context_window: u64,
}

enum PreparedTurn {
    Ready(Box<ReadyTurn>),
    Cancelled,
}

enum TurnOutcome {
    Completed(TurnCompletionStatus),
    Failed(TurnErrorDetail),
}

fn preparation_error(error: impl std::fmt::Display) -> TurnErrorDetail {
    TurnErrorDetail {
        message: error.to_string(),
        item_id: None,
    }
}
