use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::activity::Activity;
use super::actor::{SessionActor, WorkerKind};
use super::state::TurnLifecycle;
use super::{Command, ConversationError, Operation};
use agent::agent::{QueuedInput, UserInput, UserQuestions};
use protocol::{SessionFailure, SessionOperation, SessionPhase, StreamEvent, TurnStatus};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

impl Operation {
    fn new(source: SessionOperation, selection: protocol::ModelSelection) -> Self {
        Self {
            source,
            turn_id: uuid::Uuid::new_v4().to_string(),
            started_at: None,
            token: CancellationToken::new(),
            user_stopped: Arc::new(AtomicBool::new(false)),
            questions: Arc::new(UserQuestions::default()),
            selection,
        }
    }
}

impl SessionActor {
    fn begin_operation(&mut self, operation: &Operation) {
        self.state.cancel_inspect();
        self.state.turn = TurnLifecycle::Running {
            compacting: operation.source == SessionOperation::Compaction,
            token: operation.token.clone(),
            user_stopped: Arc::clone(&operation.user_stopped),
        };
        self.state.questions = Arc::clone(&operation.questions);
        self.view
            .begin((operation.source == SessionOperation::Turn).then(|| operation.turn_id.clone()));
        self.publish_changed();
        if self.is_shutting_down() {
            let _ = self.abort();
        }
    }

    pub(super) fn settle(
        &mut self,
        source: SessionOperation,
        result: Result<TurnStatus, protocol::TurnErrorDetail>,
        latest_context: Option<crate::runtime::history::LatestContextUsage>,
        summary_snapshot: (u64, protocol::ThreadSummary),
    ) {
        let failed = matches!(&result, Err(_) | Ok(TurnStatus::Failed));
        let failure = result.err().map(|error| SessionFailure { source, error });
        if failed {
            self.state.pause_background_resume(&self.resources.steering_inbox);
        }
        if failure.is_some() {
            self.view.failure = failure;
        }
        self.view.activity = Activity::default();
        self.state.turn = TurnLifecycle::Idle;
        let context_usage = latest_context
            .and_then(|latest| latest.resolve(&self.state.model, self.state.last_context_window));
        self.view.context_usage = context_usage.clone();
        let (summary_version, summary) = summary_snapshot;
        if summary_version >= self.view.summary_version {
            self.view.summary_version = summary_version;
            self.view.summary = summary;
        }
        let summary = self.view.summary.clone();
        let payload = self.runtime_with_context_usage(context_usage);
        self.publish(StreamEvent::SessionSettled {
            session_id: self.thread_id.clone(),
            payload,
            summary,
        });
        self.begin_pending_operation();
    }

    pub(super) fn submit(&mut self, input: UserInput, reply: oneshot::Sender<Result<(), ConversationError>>) {
        if self.state.turn.is_busy() || self.state.closing || !self.is_writing() {
            let _ = reply.send(self.start(input));
        } else {
            self.order(Box::new(move |actor| {
                let _ = reply.send(actor.start(input));
            }));
        }
    }

    pub(super) fn start(&mut self, input: UserInput) -> Result<(), ConversationError> {
        if self.state.closing {
            return Err(ConversationError::Busy);
        }
        let start = match self.state.phase() {
            SessionPhase::Idle => true,
            SessionPhase::Running | SessionPhase::Compacting => false,
            SessionPhase::Stopping => return Err(ConversationError::Busy),
        };
        self.resources.steering_inbox.enqueue(QueuedInput::new(input));
        self.state.auto_resume = true;
        if start {
            self.start_operation(SessionOperation::Turn);
        } else {
            self.publish_changed();
        }
        Ok(())
    }

    pub(super) fn compact(&mut self) -> Result<(), ConversationError> {
        if self.state.closing || self.state.turn.is_busy() {
            return Err(ConversationError::Busy);
        }
        self.start_operation(SessionOperation::Compaction);
        Ok(())
    }

    pub(super) fn abort(&mut self) -> Result<(), ConversationError> {
        let TurnLifecycle::Running { token, user_stopped, .. } = &self.state.turn else {
            return Err(ConversationError::Busy);
        };
        // Publish user_stopped before cancelling so workers waking on token observe it.
        user_stopped.store(true, Ordering::Release);
        token.cancel();
        self.resources.steering_inbox.cancel();
        self.state.auto_resume = false;
        self.publish_changed();
        Ok(())
    }

    fn start_operation(&mut self, source: SessionOperation) {
        let operation = Operation::new(source, self.state.model.clone());
        self.begin_operation(&operation);
        self.spawn_operation(operation);
    }

    fn spawn_operation(&mut self, operation: Operation) {
        let resources = Arc::clone(&self.resources);
        let mailbox = self.mailbox.clone();
        let source = operation.source;
        self.spawn_worker(WorkerKind::Operation(source), async move {
            let mut emit = |event| {
                let _ = mailbox.send(Command::Run(Box::new(move |actor| actor.on_event(source, event))));
            };
            let result = match source {
                SessionOperation::Turn => resources.run_single_turn(&operation, &mailbox, &mut emit).await,
                SessionOperation::Compaction => resources.compact_thread(&operation, &mut emit).await,
            };
            let (latest_context, summary_snapshot) = resources
                .handles
                .session
                .read_async(|data| {
                    (crate::runtime::history::latest_context_usage(data.entries()), data.summary_snapshot())
                })
                .await;
            let _ = mailbox.send(Command::Run(Box::new(move |actor| {
                actor.settle(source, result, latest_context, summary_snapshot);
            })));
        });
    }

    pub(super) fn begin_pending_operation(&mut self) {
        if !self.is_writing()
            && !self.state.turn.is_busy()
            && self.state.has_pending_resume(&self.resources.steering_inbox)
        {
            self.start_operation(SessionOperation::Turn);
        }
    }

    pub(super) fn rewind(
        &mut self,
        message_id: String,
        input: UserInput,
        reply: oneshot::Sender<Result<Box<protocol::SessionReadResult>, ConversationError>>,
    ) {
        if let Err(error) = self.check_branch_idle("编辑") {
            let _ = reply.send(Err(error));
            return;
        }
        let mut operation = Operation::new(SessionOperation::Turn, self.state.model.clone());
        let context_window = self.state.last_context_window;
        self.write(
            move |resources| -> Result<_, ConversationError> {
                resources
                    .handles
                    .models
                    .validate_selection(&operation.selection)
                    .map_err(|error| ConversationError::Message(error.to_string()))?;
                let (usage, context_usage, summary_snapshot, history) =
                    resources.handles.session.with_sync(|writer| -> Result<_, ConversationError> {
                        operation.started_at = Some(writer.rewind_before_message(
                            &message_id,
                            operation.turn_id.clone(),
                            &input,
                        )?);
                        let data = writer.data();
                        let summary_snapshot = data.summary_snapshot();
                        let usage = crate::runtime::history::session_usage(data.entries());
                        let context_usage = crate::runtime::history::context_usage(
                            data.entries(),
                            &operation.selection,
                            context_window,
                        );
                        let mut projector =
                            resources.history_cache.lock().expect("history cache lock poisoned");
                        projector.reset();
                        let history = projector.sync(data);
                        drop(projector);
                        resources.handles.file_reads.rehydrate_from_session(data);
                        Ok((usage, context_usage, summary_snapshot, history))
                    })?;
                resources.handles.bash_tasks.reload_recorded();
                Ok((operation, usage, context_usage, summary_snapshot, history))
            },
            |actor, outcome| {
                let result =
                    outcome.and_then(|(operation, usage, context_usage, (version, summary), history)| {
                        actor.reset_branch_runtime(usage);
                        actor.publish_summary(version, summary);
                        let history = history.inspect_err(|_| actor.publish_changed())?;
                        actor.state.auto_resume = true;
                        actor.begin_operation(&operation);
                        let result = actor.finish_read(context_usage, history);
                        actor.spawn_operation(operation);
                        Ok(Box::new(result))
                    });
                let _ = reply.send(result);
            },
        );
    }

    pub(super) fn switch_branch(
        &mut self,
        entry_id: String,
        reply: oneshot::Sender<Result<protocol::SessionReadResult, ConversationError>>,
    ) {
        if let Err(error) = self.check_branch_idle("切换分支") {
            let _ = reply.send(Err(error));
            return;
        }
        let old_context_window = self.state.last_context_window;
        self.write(
            move |resources| {
                let (switched, selection, summary_snapshot, usage, context_usage, context_window, history) =
                    resources.handles.session.with_sync(|writer| {
                        let switched = writer.switch_branch(&entry_id)?;
                        let data = writer.data();
                        let selection = data.latest_selection().clone();
                        let summary_snapshot = data.summary_snapshot();
                        let context_window = if switched {
                            resources.handles.models.context_window(&selection)
                        } else {
                            old_context_window
                        };
                        let usage = switched.then(|| crate::runtime::history::session_usage(data.entries()));
                        let context_usage = crate::runtime::history::context_usage(
                            data.entries(),
                            &selection,
                            context_window,
                        );
                        let mut projector =
                            resources.history_cache.lock().expect("history cache lock poisoned");
                        if switched {
                            projector.reset();
                        }
                        let history = projector.sync(data);
                        drop(projector);
                        if switched {
                            resources.handles.file_reads.rehydrate_from_session(data);
                        }
                        Ok::<_, agent::session::SessionError>((
                            switched,
                            selection,
                            summary_snapshot,
                            usage,
                            context_usage,
                            context_window,
                            history,
                        ))
                    })?;
                if switched {
                    resources.handles.bash_tasks.reload_recorded();
                }
                Ok::<_, agent::session::SessionError>((
                    selection,
                    summary_snapshot,
                    usage,
                    context_usage,
                    context_window,
                    history,
                ))
            },
            |actor, outcome| {
                let result = outcome.and_then(
                    |(selection, (version, summary), usage, context_usage, context_window, history)| {
                        if let Some(usage) = usage {
                            actor.state.model = selection;
                            actor.state.last_context_window = context_window;
                            actor.state.auto_resume = true;
                            actor.reset_branch_runtime(usage);
                            actor.publish_summary(version, summary);
                            actor.publish_changed();
                        }
                        Ok(actor.finish_read(context_usage, history?))
                    },
                );
                let _ = reply.send(result.map_err(Into::into));
            },
        );
    }

    fn reset_branch_runtime(&mut self, usage: protocol::SessionModelUsage) {
        self.view.reset(usage);
        self.state.cancel_inspect();
        self.resources.steering_inbox.clear();
        self.resources.handles.prefix_cache.invalidate();
    }

    fn check_branch_idle(&self, operation: &str) -> Result<(), ConversationError> {
        if self.state.closing {
            return Err(ConversationError::Busy);
        }
        if self.state.turn.is_busy() {
            return Err(ConversationError::Message(format!("当前任务正在运行，请先停止后再{operation}。")));
        }
        if self.resources.handles.bash_tasks.is_busy() || !self.background_tasks.is_empty() {
            return Err(ConversationError::Message(format!(
                "当前任务仍有运行中的后台命令，请先停止后再{operation}。"
            )));
        }
        if self.state.has_active_inbox(&self.resources.steering_inbox) {
            return Err(ConversationError::Message(format!("当前任务还有待处理的输入，暂无法{operation}。")));
        }
        Ok(())
    }
}
