use std::path::Path;
use std::sync::Arc;

use agent::agent::{Agent, AgentError, AgentEvent, RequestContext};
use agent::session::{LedgerRecord, SessionEntry};
use model::ModelClient;
use protocol::{ModelSelection, ThreadSummary, TurnCompletionStatus, TurnErrorDetail, TurnEvent, TurnStatus};
use tokio_util::sync::CancellationToken;

use super::actor::ConversationResources;
use super::{AfterWrite, Command, Conversation, ConversationError, Immediate, Mailbox, Operation};

pub(super) struct OperationSettlement {
    pub(super) summary_snapshot: (u64, ThreadSummary),
    pub(super) terminal: Result<Option<(SessionEntry, TurnEvent)>, TurnErrorDetail>,
}

impl ConversationResources {
    async fn without_terminal(&self, result: Result<(), TurnErrorDetail>) -> OperationSettlement {
        let summary_snapshot =
            self.handles.session.read_async(agent::session::SessionData::summary_snapshot).await;
        OperationSettlement {
            summary_snapshot,
            terminal: result.map(|()| None),
        }
    }

    pub(super) async fn run_single_turn(
        self: &Arc<Self>,
        operation: &Arc<Operation>,
        mailbox: &Mailbox,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> OperationSettlement {
        let resources = Arc::clone(self);
        let preparing = Arc::clone(operation);
        let prepared = tokio::task::spawn_blocking(move || resources.prepare_turn(&preparing))
            .await
            .expect("turn preparation completes while the runtime is running");
        let ready = match prepared {
            Ok(PreparedTurn::Ready(ready)) => *ready,
            result => {
                let outcome = match result {
                    _ if operation.user_stopped() => Ok(TurnCompletionStatus::Stopped),
                    Err(error) => Err(error),
                    Ok(_) => Ok(TurnCompletionStatus::Interrupted),
                };
                if operation.started_at.is_some() {
                    return self.finish_turn(&operation.turn_id, outcome).await;
                }
                return self.without_terminal(outcome.map(|_| ())).await;
            }
        };
        let ReadyTurn {
            mut agent,
            started_at,
            started_entry,
            context_window,
        } = ready;
        let started = Arc::clone(operation);
        let _ = mailbox.send(Command::new(Immediate, move |actor| {
            if actor.state.model == started.selection {
                actor.state.last_context_window = Some(context_window);
            }
            if let Some((entry, summary)) = started_entry {
                actor.apply_committed_entry(&entry, Some(summary));
            }
            actor.publish_event(TurnEvent::TurnStarted { started_at });
        }));

        let outcome = match agent.run(sink, &operation.token).await {
            Ok(()) | Err(AgentError::Aborted) if operation.user_stopped() => {
                Ok(TurnCompletionStatus::Stopped)
            }
            Ok(()) => Ok(TurnCompletionStatus::Completed),
            Err(AgentError::Aborted) => Ok(TurnCompletionStatus::Interrupted),
            Err(error) if error.is_session_failure() => {
                return self.without_terminal(Err(error.detail())).await;
            }
            Err(error) => Err(error.detail()),
        };
        self.finish_turn(&operation.turn_id, outcome).await
    }

    async fn finish_turn(
        &self,
        turn_id: &str,
        outcome: Result<TurnCompletionStatus, TurnErrorDetail>,
    ) -> OperationSettlement {
        let record = LedgerRecord::OperationFinished {
            turn_id: turn_id.to_owned(),
            outcome: outcome.as_ref().map_or(TurnStatus::Failed, |status| status.into_turn_status()),
            error: outcome.as_ref().err().cloned(),
        };
        let saved = self
            .handles
            .session
            .write_async(move |writer| {
                let entry = writer.append_record(record)?.clone();
                let finished_at = entry.timestamp().to_owned();
                Ok((finished_at, entry, writer.data().summary_snapshot()))
            })
            .await;
        let (finished_at, entry, summary_snapshot) = match saved {
            Ok(saved) => saved,
            Err(storage_error) => {
                let message = match outcome {
                    Err(error) => format!("{}; 保存执行结果失败：{storage_error}", error.message),
                    Ok(_) => format!("保存执行结果失败：{storage_error}"),
                };
                return self.without_terminal(Err(TurnErrorDetail { message, item_id: None })).await;
            }
        };
        let event = match outcome {
            Err(error) => TurnEvent::TurnFailed { error, finished_at, stats: None },
            Ok(status) => TurnEvent::TurnCompleted { status, finished_at, stats: None },
        };
        OperationSettlement {
            summary_snapshot,
            terminal: Ok(Some((entry, event))),
        }
    }

    pub(super) async fn compact_thread(
        self: &Arc<Self>,
        operation: &Operation,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> OperationSettlement {
        let resources = Arc::clone(self);
        let selection = operation.selection.clone();
        let prepared = tokio::task::spawn_blocking(move || resources.prepare_request_context(&selection))
            .await
            .expect("compaction preparation completes while the runtime is running");
        let result = match prepared {
            Ok(mut requests) => match requests.compact_manual(sink, &operation.token).await {
                Ok(()) | Err(AgentError::Aborted) => Ok(()),
                Err(error) if !error.is_session_failure() && operation.user_stopped() => Ok(()),
                Err(error) => Err(error.detail()),
            },
            Err(_) if operation.user_stopped() => Ok(()),
            Err(error) => Err(error),
        };
        self.without_terminal(result).await
    }

    fn prepare_turn(&self, operation: &Operation) -> Result<PreparedTurn, TurnErrorDetail> {
        if operation.token.is_cancelled() {
            return Ok(PreparedTurn::Cancelled);
        }
        let context = self.prepare_request_context(&operation.selection)?;
        let context_window = context.context_window();
        let agent = Agent::new(context, Arc::clone(&operation.questions));
        if operation.token.is_cancelled() {
            return Ok(PreparedTurn::Cancelled);
        }
        let (started_at, started_entry) = match &operation.started_at {
            Some(started_at) => (started_at.clone(), None),
            None => self
                .handles
                .session
                .with_sync(|writer| {
                    let entry = writer.append_operation_started(operation.turn_id.clone())?.clone();
                    let started_at = entry.timestamp().to_owned();
                    Ok::<_, agent::session::SessionError>((
                        started_at,
                        Some((entry, writer.data().summary_snapshot())),
                    ))
                })
                .map_err(preparation_error)?,
        };
        Ok(PreparedTurn::Ready(Box::new(ReadyTurn {
            agent,
            started_at,
            started_entry,
            context_window,
        })))
    }

    fn prepare_request_context(&self, selection: &ModelSelection) -> Result<RequestContext, TurnErrorDetail> {
        let provider = ModelClient::new(&self.handles.models, selection).map_err(preparation_error)?;
        let mut requests = RequestContext::new(provider, self.config.clone(), self.handles.clone());
        requests.preload_instructions().map_err(preparation_error)?;
        Ok(requests)
    }
}

struct InspectPermit {
    cancel: CancellationToken,
    context_window: Option<u64>,
}

impl Conversation {
    pub(crate) async fn inspect_context(
        &self,
        shutdown: &CancellationToken,
    ) -> Result<(), ConversationError> {
        let stopping = shutdown.clone();
        let Some(InspectPermit { cancel, context_window }) = self
            .call(Immediate, move |actor| {
                if actor.skip_inspect(&stopping) {
                    Ok(None)
                } else if !actor.lifecycle.is_active() {
                    Err(ConversationError::Busy)
                } else {
                    Ok(Some(InspectPermit {
                        cancel: actor.state.inspect_cancel.clone(),
                        context_window: actor.state.last_context_window,
                    }))
                }
            })
            .await??
        else {
            return Ok(());
        };

        let parent = self.resources.handles.session.read_async(|data| data.latest_selection().clone()).await;
        let collaboration = self.resources.handles.collaboration.assembly_hint(parent);
        let result = tokio::select! {
            biased;
            () = shutdown.cancelled() => return Ok(()),
            () = cancel.cancelled() => Err(ConversationError::Busy),
            result = agent::agent::modules::inspect(
                Path::new(&self.resources.cwd),
                &self.resources.config,
                Arc::clone(&self.resources.handles.models),
                &self.resources.handles.mcp,
                collaboration,
                context_window,
                &cancel,
            ) => result.map_err(ConversationError::from),
        };
        let stopping = shutdown.clone();
        self.call(AfterWrite, move |actor| {
            if actor.skip_inspect(&stopping) {
                Ok(())
            } else if !actor.lifecycle.is_active() || cancel.is_cancelled() {
                Err(ConversationError::Busy)
            } else {
                result.map(|context| actor.publish_event(protocol::TurnEvent::ContextLoaded { context }))
            }
        })
        .await?
    }
}

impl super::SessionActor {
    fn skip_inspect(&self, shutdown: &CancellationToken) -> bool {
        shutdown.is_cancelled() || self.state.turn.is_some() || self.view.context.is_some()
    }
}

struct ReadyTurn {
    agent: Agent,
    started_at: String,
    started_entry: Option<(SessionEntry, (u64, ThreadSummary))>,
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
