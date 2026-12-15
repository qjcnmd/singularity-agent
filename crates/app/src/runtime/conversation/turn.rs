use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use agent::agent::{Agent, AgentConfig, AgentError, AgentEvent, RequestContext, UserQuestions};
use agent::session::{LedgerRecord, lock_writer, with_writer_async};
use model::ModelClient;
use protocol::{ModelSelection, TurnErrorDetail, TurnEvent, TurnStatus};
use tokio_util::sync::CancellationToken;

use super::actor::ConversationResources;
use super::{Command, Conversation, ConversationError, Mailbox, Operation};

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
                let (status, error) = match error {
                    Some(error) if !user_stopped => (TurnStatus::Failed, Some(error)),
                    _ => (TurnStatus::Interrupted, None),
                };
                if operation.started_at.is_some() {
                    return self.finish_turn(&operation.turn_id, status, error, user_stopped, sink).await;
                }
                return error.map_or(Ok(status), Err);
            }
        };
        let ReadyTurn { mut agent, started_at, context_window } = ready;
        let selection = operation.selection.clone();
        let _ = mailbox.send(Command::Run(Box::new(move |actor| {
            if actor.state.model == selection {
                actor.state.last_context_window = Some(context_window);
            }
            actor.publish_event(TurnEvent::TurnStarted { started_at });
        })));

        let run_result = agent.run(sink, &operation.token).await;
        let cancel_accepted = operation.user_stopped.load(Ordering::Acquire);
        let (turn_status, error) = match run_result {
            Ok(()) if cancel_accepted => (TurnStatus::Interrupted, None),
            Ok(()) => (TurnStatus::Completed, None),
            Err(AgentError::Aborted) => (TurnStatus::Interrupted, None),
            Err(error) => {
                if error.is_session_failure() {
                    return Err(error.detail());
                }
                (TurnStatus::Failed, Some(error.detail()))
            }
        };
        self.finish_turn(&operation.turn_id, turn_status, error, cancel_accepted, sink).await
    }

    async fn finish_turn(
        &self,
        turn_id: &str,
        turn_status: TurnStatus,
        error: Option<TurnErrorDetail>,
        user_stopped: bool,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<TurnStatus, TurnErrorDetail> {
        let record = LedgerRecord::OperationFinished {
            turn_id: turn_id.to_owned(),
            outcome: turn_status,
            error: error.clone(),
            user_stopped,
        };
        let finished_at =
            match with_writer_async(&self.writer, move |writer| writer.append_record(record)).await {
                Ok(timestamp) => timestamp,
                Err(storage_error) => {
                    let message = match error {
                        Some(error) => format!("{}; 保存执行结果失败：{storage_error}", error.message),
                        None => format!("保存执行结果失败：{storage_error}"),
                    };
                    return Err(TurnErrorDetail { message, item_id: None });
                }
            };
        let manually_stopped = crate::runtime::history::is_manually_stopped(turn_status, user_stopped);
        if let Some(error) = &error {
            sink(AgentEvent::Turn(TurnEvent::TurnFailed {
                error: error.clone(),
                finished_at,
                stats: None,
            }));
        } else {
            sink(AgentEvent::Turn(TurnEvent::TurnCompleted {
                status: turn_status,
                manually_stopped,
                finished_at,
                stats: None,
            }));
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
            Err(_) if operation.user_stopped.load(Ordering::Acquire) => return Ok(TurnStatus::Interrupted),
            Err(error) => return Err(error),
        };
        let result = requests.compact_manual(sink, &operation.token).await;
        let cancelled = operation.user_stopped.load(Ordering::Acquire);
        match result {
            Ok(()) if cancelled => Ok(TurnStatus::Interrupted),
            Ok(()) => Ok(TurnStatus::Completed),
            Err(AgentError::Aborted) => Ok(TurnStatus::Interrupted),
            Err(error) if error.is_session_failure() => Err(error.detail()),
            Err(_) if cancelled => Ok(TurnStatus::Interrupted),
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
        let agent = Agent::new(
            context,
            Arc::clone(&self.steering_inbox),
            Arc::clone(questions),
            Arc::clone(&self.bash_tasks),
            Arc::clone(&self.file_reads),
        );
        if token.is_cancelled() {
            return Ok(PreparedTurn::Cancelled);
        }
        let started_at = match saved_start {
            Some(started_at) => started_at,
            None => lock_writer(&self.writer).append_operation_started(turn_id).map_err(preparation_error)?,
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
        let provider = ModelClient::new(&self.models, selection).map_err(preparation_error)?;
        let (config, preloaded_generation) = if self.prefix_cache.is_locked() {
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
            let generation = self.prefix_cache.generation();
            (self.load_agent_config().map_err(preparation_error)?, Some(generation))
        };
        Ok(RequestContext::new(
            provider,
            Arc::clone(&self.models),
            config,
            Arc::clone(&self.writer),
            Arc::clone(&self.mcp),
            Arc::clone(&self.prefix_cache),
            Arc::clone(&self.bash_tasks),
            Arc::clone(&self.file_reads),
            preloaded_generation,
        ))
    }
}

impl Conversation {
    pub(crate) async fn inspect_context(
        &self,
        shutdown: &CancellationToken,
    ) -> Result<(), ConversationError> {
        let cancelled = shutdown.clone();
        let Some((cancel, context_window)) = self
            .call(move |actor| {
                if cancelled.is_cancelled() || actor.state.turn.is_busy() || actor.view.context.is_some() {
                    return Ok(None);
                }
                if actor.state.closing {
                    return Err(ConversationError::Busy);
                }
                Ok(Some((actor.state.inspect_cancel.clone(), actor.state.last_context_window)))
            })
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
                        Arc::clone(&self.resources.models),
                        &self.resources.mcp,
                        context_window,
                        &cancel,
                    ).await?,
                )
            } => result,
        };
        let shutdown = shutdown.clone();
        self.ordered(move |actor, reply| {
            let outcome =
                if shutdown.is_cancelled() || actor.state.turn.is_busy() || actor.view.context.is_some() {
                    Ok(())
                } else if actor.state.closing || cancel.is_cancelled() {
                    Err(ConversationError::Busy)
                } else {
                    result.map(|context| actor.publish_event(TurnEvent::ContextLoaded { context }))
                };
            let _ = reply.send(outcome);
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

fn preparation_error(error: impl std::fmt::Display) -> TurnErrorDetail {
    TurnErrorDetail {
        message: error.to_string(),
        item_id: None,
    }
}
