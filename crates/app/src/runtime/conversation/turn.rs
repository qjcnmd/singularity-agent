use std::sync::Arc;

use agent::agent::{Agent, AgentConfig, AgentError, AgentEvent, RequestContext, UserQuestions};
use agent::session::{LedgerRecord, lock_writer, with_writer_async};
use model::ModelClient;

use protocol::{TurnErrorDetail, TurnEvent, TurnStatus};
use tokio_util::sync::CancellationToken;

use super::{Conversation, ConversationError, Operation};

impl Conversation {
    pub(super) async fn run_single_turn(
        self: &Arc<Self>,
        operation: &Operation,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<TurnStatus, TurnErrorDetail> {
        let conversation = Arc::clone(self);
        let prep_turn_id = operation.turn_id.clone();
        let prep_token = operation.token.clone();
        let prep_questions = Arc::clone(&operation.questions);
        let saved_start = operation.started_at.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            conversation.prepare_turn(prep_turn_id, &prep_token, &prep_questions, saved_start)
        })
        .await
        .expect("turn preparation completes while the runtime is running");
        let ready = match prepared {
            Ok(PreparedTurn::Ready(ready)) => *ready,
            result => {
                let error = result.err();
                let user_stopped = self.lock_inner().state.user_stopped;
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
        self.lock_inner().state.last_context_window = Some(context_window);
        sink(AgentEvent::Turn(TurnEvent::TurnStarted { started_at }));

        let run_result = {
            let mut on_event = |event: AgentEvent| match &event {
                AgentEvent::Turn(TurnEvent::ItemUpdated { item })
                    if matches!(
                        item,
                        protocol::HistoryItem::Compaction { .. }
                            | protocol::HistoryItem::CompactionResult { .. }
                    ) =>
                {
                    let active = matches!(
                        item,
                        protocol::HistoryItem::CompactionResult { status: TurnStatus::Running, .. }
                    );
                    self.set_compacting(active);
                    sink(event);
                    sink(AgentEvent::SessionStateChanged);
                }
                AgentEvent::Turn(TurnEvent::MessageDiscarded { .. }) if self.is_compacting() => {
                    self.set_compacting(false);
                    sink(event);
                    sink(AgentEvent::SessionStateChanged);
                }
                _ => sink(event),
            };
            agent.run(&mut on_event, &operation.token).await
        };
        let cancel_accepted = self.lock_inner().state.user_stopped;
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
        token: &CancellationToken,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<TurnStatus, TurnErrorDetail> {
        let conversation = Arc::clone(self);
        let prepared = tokio::task::spawn_blocking(move || conversation.prepare_request_context())
            .await
            .expect("compaction preparation completes while the runtime is running");
        let mut requests = match prepared {
            Ok(requests) => requests,
            Err(error) => return self.finish_preparation_error(error),
        };
        let result = requests.compact_manual(sink, token).await;
        let cancelled = self.lock_inner().state.user_stopped;
        match result {
            Ok(()) if cancelled => Ok(TurnStatus::Interrupted),
            Ok(()) => Ok(TurnStatus::Completed),
            Err(AgentError::Aborted) => Ok(TurnStatus::Interrupted),
            Err(error) if error.is_session_failure() => Err(error.detail()),
            Err(_) if cancelled => Ok(TurnStatus::Interrupted),
            Err(error) => Err(error.detail()),
        }
    }

    fn set_compacting(&self, active: bool) {
        self.lock_inner().state.compacting = active;
    }

    fn is_compacting(&self) -> bool {
        self.lock_inner().state.compacting
    }

    fn finish_preparation_error(&self, error: TurnErrorDetail) -> Result<TurnStatus, TurnErrorDetail> {
        if self.lock_inner().state.user_stopped {
            Ok(TurnStatus::Interrupted)
        } else {
            Err(error)
        }
    }

    fn prepare_turn(
        &self,
        turn_id: String,
        token: &CancellationToken,
        questions: &Arc<UserQuestions>,
        saved_start: Option<String>,
    ) -> Result<PreparedTurn, TurnErrorDetail> {
        if token.is_cancelled() {
            return Ok(PreparedTurn::Cancelled);
        }
        let inbox = Arc::clone(&self.lock_inner().state.steering_inbox);
        let context = self.prepare_request_context()?;
        let context_window = context.context_window();
        let agent = Agent::new(
            context,
            inbox,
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

    pub(crate) async fn inspect_context(
        self: &Arc<Self>,
        shutdown: &CancellationToken,
    ) -> Result<(), ConversationError> {
        let cancel = {
            let inner = self.lock_inner();
            if shutdown.is_cancelled() || inner.state.turn.is_busy() || inner.view.context.is_some() {
                return Ok(());
            }
            if inner.state.closing {
                return Err(ConversationError::Busy);
            }
            inner.state.inspect_cancel.clone()
        };
        let conversation = Arc::clone(self);
        let result = tokio::select! {
            biased;
            () = shutdown.cancelled() => return Ok(()),
            result = async {
                let config = tokio::task::spawn_blocking(move || conversation.load_agent_config())
                    .await
                    .expect("context preparation completes while the runtime is running")
                    .map_err(ConversationError::Message)?;
                Ok::<_, ConversationError>(
                    agent::agent::modules::inspect(
                        std::path::Path::new(&self.cwd),
                        &config,
                        Arc::clone(&self.models),
                        &self.mcp,
                        &cancel,
                    )
                    .await?,
                )
            } => result,
        };
        let mut inner = self.lock_inner();
        if shutdown.is_cancelled() || inner.state.turn.is_busy() || inner.view.context.is_some() {
            return Ok(());
        }
        if inner.state.closing || cancel.is_cancelled() {
            return Err(ConversationError::Busy);
        }
        result.map(|context| self.publish_event(&mut inner, TurnEvent::ContextLoaded { context }))
    }

    fn load_agent_config(&self) -> Result<AgentConfig, String> {
        let instruction_home = self.home.clone();
        let initial_instructions =
            app_core::load_agent_instructions(std::path::Path::new(&self.cwd), &instruction_home)?;
        Ok(AgentConfig {
            instruction_home,
            initial_instructions,
            disabled_modules: self.disabled_modules.clone(),
        })
    }

    fn prepare_request_context(&self) -> Result<RequestContext, TurnErrorDetail> {
        let selection = self.model();
        let provider = ModelClient::new(&self.models, &selection).map_err(preparation_error)?;
        let (config, preloaded) = if self.prefix_cache.is_locked() {
            (
                AgentConfig {
                    instruction_home: self.home.clone(),
                    initial_instructions: Vec::new(),
                    disabled_modules: self.disabled_modules.clone(),
                },
                false,
            )
        } else {
            (self.load_agent_config().map_err(preparation_error)?, true)
        };
        Ok(RequestContext::new(
            provider,
            Arc::clone(&self.models),
            config,
            Arc::clone(&self.writer),
            Arc::clone(&self.mcp),
            Arc::clone(&self.prefix_cache),
            Arc::clone(&self.file_reads),
            preloaded,
        ))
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
