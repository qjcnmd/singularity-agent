use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::activity::Activity;
use super::actor::{SessionActor, WorkerKind};
use super::state::TurnLifecycle;
use super::turn::OperationSettlement;
use super::{Command, ConversationError, Operation};
use crate::runtime::history::HistoryProjector;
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
        self.state.turn = match operation.source {
            SessionOperation::Turn => TurnLifecycle::Turn {
                turn_id: operation.turn_id.clone(),
                compacting: false,
                token: operation.token.clone(),
                user_stopped: Arc::clone(&operation.user_stopped),
                questions: Arc::clone(&operation.questions),
                activity: Activity::default(),
            },
            SessionOperation::Compaction => TurnLifecycle::ManualCompaction {
                token: operation.token.clone(),
                user_stopped: Arc::clone(&operation.user_stopped),
                activity: Activity::default(),
            },
        };
        self.view.failure = None;
        self.publish_changed();
        if self.lifecycle.is_shutting_down() {
            self.interrupt_for_shutdown();
        }
    }

    pub(super) fn settle(
        &mut self,
        source: SessionOperation,
        settlement: OperationSettlement,
        summary_snapshot: (u64, protocol::ThreadSummary),
    ) {
        if let Some(terminal) = settlement.terminal {
            self.apply_committed_entry(&terminal.entry, Some(terminal.summary_snapshot));
            self.publish_event(terminal.event);
        }
        let failed = matches!(&settlement.result, Err(_) | Ok(TurnStatus::Failed));
        let failure = settlement.result.err().map(|error| SessionFailure { source, error });
        // Input queued while a manual compaction runs belongs to the next turn. Only a failed
        // turn discards it; a failed compaction leaves the queue intact.
        if failed && source != SessionOperation::Compaction {
            self.resources.handles.collaboration.stop_waiting();
            self.state.pause_background_resume(&self.resources.steering_inbox);
        }
        if failure.is_some() {
            self.view.failure = failure;
        }
        if !self.lifecycle.is_active() {
            self.state.pending_model = None;
        }
        self.state.turn = TurnLifecycle::Idle;
        self.view.sync_summary(summary_snapshot);
        let summary = self.view.summary.clone();
        let payload = self.runtime();
        self.publish(StreamEvent::SessionSettled {
            session_id: self.thread_id.clone(),
            payload,
            summary,
        });
        self.apply_pending_model();
        self.begin_pending_operation();
    }

    pub(super) fn start(&mut self, input: UserInput) -> Result<(), ConversationError> {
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
        if self.state.turn.is_busy() {
            return Err(ConversationError::Busy);
        }
        self.start_operation(SessionOperation::Compaction);
        Ok(())
    }

    pub(super) fn interrupt_for_shutdown(&mut self) {
        self.state.pause_background_resume(&self.resources.steering_inbox);
        self.publish_changed();
    }

    pub(super) fn abort(&mut self) -> Result<(), ConversationError> {
        let manual_compaction = matches!(self.state.turn, TurnLifecycle::ManualCompaction { .. });
        if !self.state.turn.abort() && !self.resources.handles.collaboration.busy() {
            return Err(ConversationError::Busy);
        }
        if !manual_compaction {
            self.resources.handles.collaboration.stop_all();
            self.resources.steering_inbox.cancel();
            self.state.auto_resume = false;
        }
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
                let _ = mailbox.send(Command::Internal(Box::new(move |actor| actor.on_event(event))));
            };
            let settlement = match source {
                SessionOperation::Turn => resources.run_single_turn(&operation, &mailbox, &mut emit).await,
                SessionOperation::Compaction => resources.compact_thread(&operation, &mut emit).await,
            };
            let summary_snapshot = match &settlement.terminal {
                Some(terminal) => terminal.summary_snapshot.clone(),
                None => {
                    resources.handles.session.read_async(agent::session::SessionData::summary_snapshot).await
                }
            };
            let _ = mailbox.send(Command::Internal(Box::new(move |actor| {
                actor.settle(source, settlement, summary_snapshot);
            })));
        });
    }

    pub(super) fn begin_pending_operation(&mut self) {
        if self.lifecycle.is_active()
            && !self.is_writing()
            && !self.state.turn.is_busy()
            && self.state.has_pending_resume(&self.resources.steering_inbox)
        {
            self.start_operation(SessionOperation::Turn);
        }
    }

    pub(super) fn rewind(
        &mut self,
        message_id: String,
        message: protocol::MessageInput,
        keep_image_ids: Vec<String>,
        reply: oneshot::Sender<Result<Box<protocol::SessionReadResult>, ConversationError>>,
    ) {
        if let Err(error) = self.check_branch_idle("编辑").and_then(|()| {
            let history = self.view.snapshot_history()?;
            if protocol::editable_message_ids(&history.turns)
                .any(|id| agent::session::is_streaming_item_of(id, &message_id))
            {
                Ok(())
            } else {
                Err(ConversationError::Message("无法编辑该消息，编辑不能撤销后续操作。".into()))
            }
        }) {
            let _ = reply.send(Err(error));
            return;
        }
        let mut operation = Operation::new(SessionOperation::Turn, self.state.model.clone());
        self.write(
            move |resources| -> Result<_, ConversationError> {
                resources
                    .handles
                    .models
                    .validate_selection(&operation.selection)
                    .map_err(|error| ConversationError::Message(error.to_string()))?;
                let saved_images = if keep_image_ids.is_empty() {
                    Vec::new()
                } else {
                    resources.handles.session.with_sync(|writer| {
                        let data = writer.data();
                        keep_image_ids
                            .iter()
                            .map(|id| data.image_attachment(id))
                            .collect::<Result<Vec<_>, _>>()
                    })?
                };
                let retained_images = saved_images
                    .iter()
                    .map(agent::session::SavedImage::to_input_image)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(ConversationError::Message)?;
                let input = UserInput::from_uploads_with_retained(
                    message.text,
                    retained_images,
                    message.images,
                    message.files,
                    message.annotations,
                    std::path::Path::new(&resources.cwd),
                    &resources.home,
                )
                .map_err(ConversationError::Message)?;
                let disabled = &resources.disabled_modules;
                app_core::load_agent_instructions_selected(
                    std::path::Path::new(&resources.cwd),
                    &resources.home,
                    !disabled.iter().any(|id| id == "global-instructions"),
                    !disabled.iter().any(|id| id == "project-instructions"),
                )
                .map_err(ConversationError::Message)?;
                let (summary_snapshot, projector) =
                    resources.handles.session.with_sync(|writer| -> Result<_, ConversationError> {
                        operation.started_at = Some(writer.rewind_before_message(
                            &message_id,
                            operation.turn_id.clone(),
                            input.into_rewind_message(),
                        )?);
                        let data = writer.data();
                        let summary_snapshot = data.summary_snapshot();
                        let projector = HistoryProjector::from_session(data);
                        resources.handles.sync_after_branch_change(writer);
                        Ok((summary_snapshot, projector))
                    })?;
                Ok((operation, summary_snapshot, projector))
            },
            |actor, outcome| {
                let result = outcome.and_then(|(operation, (version, summary), projector)| {
                    let projector_error = actor.apply_branch_projector(projector);
                    actor.publish_summary(version, summary);
                    if let Some(error) = projector_error {
                        actor.publish_changed();
                        return Err(error.into());
                    }
                    actor.state.auto_resume = true;
                    actor.begin_operation(&operation);
                    let result = actor.snapshot_read()?;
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
        self.write(
            move |resources| {
                resources.handles.session.with_sync(|writer| {
                    let switched = writer.switch_branch(&entry_id)?;
                    if !switched {
                        return Ok::<_, agent::session::SessionError>(None);
                    }
                    let data = writer.data();
                    let selection = data.latest_selection().clone();
                    let summary_snapshot = data.summary_snapshot();
                    let context_window = resources.handles.models.context_window(&selection);
                    let projector = HistoryProjector::from_session(data);
                    resources.handles.sync_after_branch_change(writer);
                    Ok(Some((selection, summary_snapshot, context_window, projector)))
                })
            },
            |actor, outcome| {
                let result = outcome.and_then(|switched| {
                    if let Some((selection, (version, summary), context_window, projector)) = switched {
                        actor.state.model = selection;
                        actor.state.last_context_window = context_window;
                        actor.state.auto_resume = true;
                        let _ = actor.apply_branch_projector(projector);
                        actor.publish_summary(version, summary);
                        actor.publish_changed();
                    }
                    actor.snapshot_read()
                });
                let _ = reply.send(result.map_err(Into::into));
            },
        );
    }

    fn apply_branch_projector(
        &mut self,
        projector: Result<HistoryProjector, agent::session::SessionError>,
    ) -> Option<agent::session::SessionError> {
        match projector {
            Ok(projector) => {
                self.reset_branch_runtime(projector);
                None
            }
            Err(error) => {
                self.reset_branch_runtime(HistoryProjector::default());
                self.view.set_projector_error(error.to_string());
                Some(error)
            }
        }
    }

    fn reset_branch_runtime(&mut self, projector: HistoryProjector) {
        self.view.reset(projector);
        self.state.cancel_inspect();
    }

    fn check_branch_idle(&self, operation: &str) -> Result<(), ConversationError> {
        if self.state.turn.is_busy() {
            return Err(ConversationError::Message(format!("当前任务正在运行，请先停止后再{operation}。")));
        }
        if self.resources.handles.collaboration.busy() {
            return Err(ConversationError::Message(format!("子代理仍在运行，请先停止后再{operation}。")));
        }
        if self.resources.handles.bash_tasks.is_busy() {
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
