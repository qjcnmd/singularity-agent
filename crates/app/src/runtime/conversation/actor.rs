use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use agent::agent::{AgentConfig, SessionHandles, SteeringInboxHandle};
use agent::session::{SessionManager, SessionMetadata, SessionWriter};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::state::{ConversationState, PendingModelSelection};
use super::turn::OperationSettlement;
use super::view::ConversationView;
use super::{AppServices, Command, ConversationError, InspectPermit, Mailbox, SessionCommand};
use crate::desktop::stream_hub::StreamHub;

pub(super) struct ConversationResources {
    pub(super) thread_id: String,
    pub(super) cwd: String,
    pub(super) config: AgentConfig,
    pub(super) handles: SessionHandles,
    pub(super) evictable: AtomicBool,
    pub(super) retained_bytes: AtomicUsize,
}

pub(super) enum LifecyclePhase {
    Active,
    Quiescing(ShutdownState),
    Quiesced,
    Exiting(ShutdownState),
}

impl LifecyclePhase {
    pub(super) fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }

    pub(super) fn is_shutting_down(&self) -> bool {
        matches!(self, Self::Quiescing(_) | Self::Exiting(_))
    }

    fn shutdown_state_mut(&mut self) -> Option<&mut ShutdownState> {
        match self {
            Self::Quiescing(state) | Self::Exiting(state) => Some(state),
            Self::Active | Self::Quiesced => None,
        }
    }
}

pub(super) struct ShutdownState {
    background: BackgroundShutdown,
    replies: Vec<oneshot::Sender<Result<(), String>>>,
}

enum BackgroundShutdown {
    Pending,
    Waiting,
    Finished(Result<(), String>),
}

#[derive(Clone, Copy)]
pub(super) enum WorkerKind {
    Write,
    Operation(protocol::SessionOperation),
    Auxiliary,
    BackgroundShutdown,
}

pub(super) struct SessionActor {
    pub(super) state: ConversationState,
    pub(super) view: ConversationView,
    pub(super) resources: Arc<ConversationResources>,
    pub(super) hub: Arc<StreamHub>,
    pub(super) mailbox: Mailbox,
    workers: JoinSet<()>,
    worker_kinds: HashMap<tokio::task::Id, WorkerKind>,
    writing: bool,
    deferred: VecDeque<SessionCommand>,
    pub(super) lifecycle: LifecyclePhase,
}

impl SessionActor {
    pub(super) fn prepare(
        session: SessionManager,
        services: &AppServices,
    ) -> (Self, mpsc::UnboundedReceiver<Command>) {
        let initial_revision = services.hub.revision();
        let data = session.data();
        let model = data.latest_selection().clone();
        let thread_id = data.session_id().to_owned();
        let cwd = data.cwd_string();
        let disabled_modules = data.disabled_modules();
        let context_window = services.models.context_window(&model);
        let view = ConversationView::from_session(data, initial_revision);
        let writer = SessionWriter::new(session);
        let steering_inbox = SteeringInboxHandle::default();
        let (mailbox, receiver) = mpsc::unbounded_channel();
        let updates = mailbox.downgrade();
        let changes = mailbox.downgrade();
        let collaboration =
            agent::agent::Collaboration::root(steering_inbox.clone(), writer.clone(), move || {
                if let Some(mailbox) = changes.upgrade() {
                    let _ = mailbox.send(Command::Internal(Box::new(|actor| {
                        actor.on_subagents_updated();
                        actor.begin_pending_operation();
                    })));
                }
            });
        let handles = SessionHandles::new(
            writer,
            Arc::clone(&services.models),
            Arc::clone(&services.mcp),
            services.config_epoch.clone(),
            steering_inbox,
            collaboration,
            move |update| {
                if let Some(mailbox) = updates.upgrade() {
                    let _ = mailbox.send(Command::Internal(Box::new(move |actor| {
                        actor.on_background_update(update);
                    })));
                }
            },
        );
        let resources = Arc::new(ConversationResources {
            thread_id,
            cwd,
            config: AgentConfig {
                instruction_home: services.home.clone(),
                disabled_modules,
                interactive_ui: services.interactive_ui,
            },
            handles,
            evictable: AtomicBool::new(true),
            retained_bytes: AtomicUsize::new(view.estimated_bytes()),
        });
        let actor = Self {
            state: ConversationState::new(model, context_window),
            view,
            resources,
            hub: Arc::clone(&services.hub),
            mailbox,
            workers: JoinSet::new(),
            worker_kinds: HashMap::new(),
            writing: false,
            deferred: VecDeque::new(),
            lifecycle: LifecyclePhase::Active,
        };
        (actor, receiver)
    }

    pub(super) async fn run(mut self, mut receiver: mpsc::UnboundedReceiver<Command>) {
        loop {
            let command = tokio::select! {
                biased;
                command = receiver.recv() => {
                    let Some(command) = command else { break };
                    command
                }
                Some(worker) = self.workers.join_next_with_id() => {
                    match worker {
                        Ok((id, ())) => {
                            self.worker_kinds.remove(&id);
                            if self.advance_shutdown() {
                                break;
                            }
                            self.advance_idle_work();
                            self.refresh_evictable();
                        }
                        Err(error) => {
                            let kind = self.worker_kinds.remove(&error.id());
                            self.recover_worker_failure(kind, &error);
                            if self.advance_shutdown() {
                                break;
                            }
                            self.refresh_evictable();
                        }
                    }
                    continue;
                }
            };
            self.resources.evictable.store(false, Ordering::Release);
            match command {
                Command::Domain(command) => self.handle_command(command),
                Command::Internal(action) => action(&mut self),
            }
            self.advance_idle_work();
            if self.advance_shutdown() {
                break;
            }
            self.refresh_evictable();
        }
        while let Some(worker) = self.workers.join_next().await {
            if let Err(error) = worker {
                tracing::error!(thread_id = %self.resources.thread_id, %error, "session worker failed during shutdown");
            }
        }
    }

    fn refresh_evictable(&self) {
        let can_evict = self.lifecycle.is_active() && !self.has_work();
        if can_evict {
            self.resources.retained_bytes.store(self.view.estimated_bytes(), Ordering::Release);
        }
        // Failure is transient status, not work: it must not pin a session past the LRU cap.
        self.resources.evictable.store(can_evict, Ordering::Release);
    }

    fn advance_idle_work(&mut self) {
        self.apply_pending_model();
        self.drain_deferred();
        self.begin_pending_operation();
    }

    fn drain_deferred(&mut self) {
        while !self.writing
            && let Some(command) = self.deferred.pop_front()
        {
            self.dispatch_command(command);
        }
    }

    pub(super) fn handle_command(&mut self, command: SessionCommand) {
        let defer = self.writing
            && match &command {
                SessionCommand::Read { .. }
                | SessionCommand::ReadSubagent { .. }
                | SessionCommand::Compact { .. }
                | SessionCommand::Rename { .. }
                | SessionCommand::Rewind { .. }
                | SessionCommand::SwitchBranch { .. }
                | SessionCommand::FinishInspect { .. } => true,
                // Validate the queue before a concurrent rename finishes and drains it,
                // even when the turn has already settled.
                SessionCommand::InvalidatePrefix { .. } => {
                    self.state.pending_model.is_none() && self.state.turn.is_none()
                }
                SessionCommand::UpdateSettings { .. } | SessionCommand::Submit { .. } => {
                    self.state.turn.is_none() && self.lifecycle.is_active()
                }
                SessionCommand::Status { .. }
                | SessionCommand::StartInitial { .. }
                | SessionCommand::AnswerQuestion { .. }
                | SessionCommand::Abort { .. }
                | SessionCommand::StopSubagent { .. }
                | SessionCommand::StopBackgroundTask { .. }
                | SessionCommand::BeginInspect { .. }
                | SessionCommand::TryMarkClosingIfIdle { .. }
                | SessionCommand::ClearClosing { .. }
                | SessionCommand::Shutdown { .. } => false,
            };
        if defer {
            self.deferred.push_back(command);
        } else {
            self.dispatch_command(command);
        }
    }

    fn dispatch_command(&mut self, command: SessionCommand) {
        match command {
            SessionCommand::Status { reply } => {
                let _ = reply.send(self.status());
            }
            SessionCommand::Read { reply } => self.read(reply),
            SessionCommand::AnswerQuestion { item_id, answers, reply } => {
                let result = self
                    .state
                    .questions()
                    .ok_or_else(|| ConversationError::Message("该任务已停止等待回答。".into()))
                    .and_then(|questions| {
                        questions.answer(&item_id, answers).map_err(ConversationError::Message)
                    });
                let _ = reply.send(result);
            }
            SessionCommand::Abort { reply } => {
                let _ = reply.send(self.abort());
            }
            SessionCommand::InvalidatePrefix { catalog } => {
                self.resources.handles.prefix_cache.invalidate();
                self.state.cancel_inspect();
                self.invalidate_context_view();
                if let Some(catalog) = catalog {
                    let mut changed = false;
                    let next_window = catalog.context_window(&self.state.model);
                    if self.state.last_context_window != next_window {
                        let old_usage =
                            self.view.context_usage(&self.state.model, self.state.last_context_window);
                        self.state.last_context_window = next_window;
                        let next_usage = self.view.context_usage(&self.state.model, next_window);
                        changed |= old_usage != next_usage;
                    }
                    if let Some(pending) = self.state.pending_model.as_mut() {
                        if let Some(window) = catalog.context_window(&pending.selection) {
                            pending.context_window = window;
                        } else {
                            self.state.pending_model = None;
                            changed = true;
                        }
                    }
                    if changed {
                        self.publish_changed();
                    }
                }
            }
            SessionCommand::BeginInspect { shutdown, reply } => {
                let result =
                    if shutdown.is_cancelled() || self.state.turn.is_some() || self.view.context.is_some() {
                        Ok(None)
                    } else if !self.lifecycle.is_active() {
                        Err(ConversationError::Busy)
                    } else {
                        Ok(Some(InspectPermit {
                            cancel: self.state.inspect_cancel.clone(),
                            context_window: self.state.last_context_window,
                        }))
                    };
                let _ = reply.send(result);
            }
            SessionCommand::FinishInspect { shutdown, cancel, result, reply } => {
                let outcome =
                    if shutdown.is_cancelled() || self.state.turn.is_some() || self.view.context.is_some() {
                        Ok(())
                    } else if !self.lifecycle.is_active() || cancel.is_cancelled() {
                        Err(ConversationError::Busy)
                    } else {
                        result
                            .map(|context| self.publish_event(protocol::TurnEvent::ContextLoaded { context }))
                    };
                let _ = reply.send(outcome);
            }
            SessionCommand::TryMarkClosingIfIdle { reply } => {
                let _ = reply.send(self.try_mark_closing_if_idle());
            }
            SessionCommand::ClearClosing { reply } => {
                self.clear_closing();
                let _ = reply.send(());
            }
            SessionCommand::Shutdown { exit, reply } => {
                self.request_shutdown(exit, reply);
            }

            SessionCommand::StartInitial { reply, .. } if !self.lifecycle.is_active() => {
                let _ = reply.send(Err(ConversationError::Busy));
            }
            SessionCommand::Submit { reply, .. }
            | SessionCommand::Compact { reply }
            | SessionCommand::Rename { reply, .. }
            | SessionCommand::UpdateSettings { reply, .. }
            | SessionCommand::StopSubagent { reply, .. }
            | SessionCommand::StopBackgroundTask { reply, .. }
                if !self.lifecycle.is_active() =>
            {
                let _ = reply.send(Err(ConversationError::Busy));
            }
            SessionCommand::Rewind { reply, .. } if !self.lifecycle.is_active() => {
                let _ = reply.send(Err(ConversationError::Busy));
            }
            SessionCommand::SwitchBranch { reply, .. } if !self.lifecycle.is_active() => {
                let _ = reply.send(Err(ConversationError::Busy));
            }

            SessionCommand::StartInitial { input, reply } => {
                let result = self.start(input).map(|()| self.start_result());
                let _ = reply.send(result);
            }
            SessionCommand::Submit { input, reply } => {
                let _ = reply.send(self.start(input));
            }
            SessionCommand::Compact { reply } => {
                let _ = reply.send(self.compact());
            }
            SessionCommand::Rename { name, reply } => self.rename(name, reply),
            SessionCommand::UpdateSettings { selection, context_window, reply } => {
                self.update_settings(selection, context_window, reply);
            }
            SessionCommand::Rewind {
                message_id,
                message,
                keep_image_ids,
                reply,
            } => {
                self.rewind(message_id, message, keep_image_ids, reply);
            }
            SessionCommand::SwitchBranch { entry_id, reply } => self.switch_branch(entry_id, reply),
            SessionCommand::ReadSubagent { agent_id, reply } => self.read_subagent(&agent_id, reply),
            SessionCommand::StopSubagent { agent_id, reply } => {
                let result = self
                    .resources
                    .handles
                    .collaboration
                    .stop_by_user(&agent_id)
                    .map_err(ConversationError::Message);
                let _ = reply.send(result);
            }
            SessionCommand::StopBackgroundTask { task_id, reply } => {
                self.stop_background_task(task_id, reply);
            }
        }
    }

    pub(super) fn spawn_worker(
        &mut self,
        kind: WorkerKind,
        future: impl Future<Output = ()> + Send + 'static,
    ) {
        let handle = self.workers.spawn(future);
        self.worker_kinds.insert(handle.id(), kind);
    }

    fn recover_worker_failure(&mut self, kind: Option<WorkerKind>, error: &tokio::task::JoinError) {
        tracing::error!(thread_id = %self.resources.thread_id, %error, "session worker failed");
        match kind {
            Some(WorkerKind::Write) => {
                self.writing = false;
                self.advance_idle_work();
            }
            Some(WorkerKind::Operation(source)) => {
                self.state.cancel_operation();
                let summary = self.view.summary.clone();
                let summary_version = self.view.summary_version;
                self.settle(
                    source,
                    OperationSettlement::without_terminal(Err(protocol::TurnErrorDetail {
                        message: "内部工作任务异常中断，请重试。".into(),
                        item_id: None,
                    })),
                    (summary_version, summary),
                );
            }
            Some(WorkerKind::BackgroundShutdown) => {
                if let Some(state) = self.lifecycle.shutdown_state_mut() {
                    state.background =
                        BackgroundShutdown::Finished(Err(format!("后台任务清理异常中断：{error}")));
                }
            }
            Some(WorkerKind::Auxiliary) | None => {}
        }
    }

    pub(super) fn write<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&ConversationResources) -> T + Send + 'static,
        complete: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        debug_assert!(!self.writing, "concurrent session write");
        self.writing = true;
        let resources = Arc::clone(&self.resources);
        let mailbox = self.mailbox.clone();
        self.spawn_worker(WorkerKind::Write, async move {
            let result = tokio::task::spawn_blocking(move || work(&resources))
                .await
                .expect("session write completes while the runtime is running");
            let _ = mailbox.send(Command::Internal(Box::new(move |actor| {
                actor.writing = false;
                complete(actor, result);
            })));
        });
    }

    fn rename(&mut self, name: String, reply: oneshot::Sender<Result<(), ConversationError>>) {
        self.write(
            move |resources| {
                resources.handles.session.with_sync(|writer| {
                    writer.append_metadata(SessionMetadata::ThreadName { name })?;
                    Ok::<_, agent::session::SessionError>(writer.data().summary_snapshot())
                })
            },
            |actor, result| match result {
                Ok((version, summary)) => {
                    actor.publish_summary(version, summary);
                    let _ = reply.send(Ok(()));
                }
                Err(error) => {
                    let _ = reply.send(Err(error.into()));
                }
            },
        );
    }

    fn update_settings(
        &mut self,
        selection: protocol::ModelSelection,
        context_window: u64,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    ) {
        if self.state.turn.is_some() {
            if self.state.model == selection {
                if self.state.pending_model.take().is_some() {
                    self.publish_changed();
                }
                let _ = reply.send(Ok(()));
                return;
            }
            let changed = self.state.pending_model.as_ref().is_none_or(|p| p.selection != selection);
            self.state.pending_model = Some(PendingModelSelection { selection, context_window });
            if changed {
                self.publish_changed();
            }
            let _ = reply.send(Ok(()));
            return;
        }
        self.state.pending_model = None;
        if self.state.model == selection {
            let _ = reply.send(Ok(()));
            return;
        }
        self.commit_model_selection(selection, context_window, Some(reply));
    }

    pub(super) fn apply_pending_model(&mut self) {
        if self.writing || self.state.turn.is_some() {
            return;
        }
        let Some(pending) = self.state.pending_model.take() else {
            return;
        };
        if !self.lifecycle.is_active() || self.state.model == pending.selection {
            return;
        }
        self.commit_model_selection(pending.selection, pending.context_window, None);
    }

    fn commit_model_selection(
        &mut self,
        selection: protocol::ModelSelection,
        context_window: u64,
        reply: Option<oneshot::Sender<Result<(), ConversationError>>>,
    ) {
        let saved = selection.clone();
        self.write(
            move |resources| {
                resources.handles.session.with_sync(|writer| {
                    writer.append_metadata(SessionMetadata::ThreadSettings { selection: saved })?;
                    Ok::<_, agent::session::SessionError>(writer.data().summary_snapshot())
                })
            },
            move |actor, result| {
                let outcome = match result {
                    Ok(summary_snapshot) => {
                        actor.view.sync_summary(summary_snapshot);
                        actor.state.model = selection;
                        actor.state.last_context_window = Some(context_window);
                        actor.state.cancel_inspect();
                        actor.resources.handles.prefix_cache.invalidate();
                        actor.invalidate_context_view();
                        actor.publish_changed();
                        Ok(())
                    }
                    Err(error) => {
                        if reply.is_none() {
                            tracing::error!(
                                thread_id = %actor.resources.thread_id,
                                %error,
                                "failed to apply queued model selection"
                            );
                            actor.publish_changed();
                        }
                        Err(error.into())
                    }
                };
                if let Some(reply) = reply {
                    let _ = reply.send(outcome);
                }
            },
        );
    }

    fn try_mark_closing_if_idle(&mut self) -> bool {
        if !self.lifecycle.is_active() || self.has_work() {
            return false;
        }
        self.lifecycle = LifecyclePhase::Quiesced;
        self.state.inspect_cancel.cancel();
        true
    }

    fn clear_closing(&mut self) {
        if matches!(self.lifecycle, LifecyclePhase::Quiesced) {
            self.lifecycle = LifecyclePhase::Active;
            self.state.inspect_cancel = CancellationToken::new();
        }
    }

    fn has_work(&self) -> bool {
        self.writing
            || self.has_auxiliary_workers()
            || self.resources.handles.collaboration.busy()
            || self.state.pending_model.is_some()
            || self.state.has_work(&self.resources.handles)
    }

    fn has_auxiliary_workers(&self) -> bool {
        self.worker_kinds.values().any(|kind| matches!(kind, WorkerKind::Auxiliary))
    }

    pub(super) fn is_writing(&self) -> bool {
        self.writing
    }

    fn request_shutdown(&mut self, exit: bool, reply: Option<oneshot::Sender<Result<(), String>>>) {
        self.state.inspect_cancel.cancel();
        if matches!(self.state.phase(), protocol::SessionPhase::Running | protocol::SessionPhase::Compacting)
        {
            self.interrupt_for_shutdown();
        }
        let (was_exiting, mut state) = match std::mem::replace(&mut self.lifecycle, LifecyclePhase::Quiesced)
        {
            LifecyclePhase::Exiting(state) => (true, state),
            LifecyclePhase::Quiescing(state) => (false, state),
            LifecyclePhase::Active | LifecyclePhase::Quiesced => (
                false,
                ShutdownState {
                    background: BackgroundShutdown::Pending,
                    replies: Vec::new(),
                },
            ),
        };
        state.replies.extend(reply);
        self.lifecycle = if exit || was_exiting {
            LifecyclePhase::Exiting(state)
        } else {
            LifecyclePhase::Quiescing(state)
        };
    }

    fn advance_shutdown(&mut self) -> bool {
        if self.state.turn.is_some() || self.writing || self.has_auxiliary_workers() {
            return false;
        }
        let Some(state) = self.lifecycle.shutdown_state_mut() else {
            return false;
        };
        match &state.background {
            BackgroundShutdown::Pending => {
                state.background = BackgroundShutdown::Waiting;
                let children = self.resources.handles.collaboration.clone();
                let tasks = Arc::clone(&self.resources.handles.bash_tasks);
                let mailbox = self.mailbox.clone();
                self.spawn_worker(WorkerKind::BackgroundShutdown, async move {
                    let child_result = children.shutdown().await;
                    let result = match (child_result, tasks.shutdown().await) {
                        (Err(child), Err(parent)) => Err(format!("{child}; {parent}")),
                        (children, parent) => children.and(parent),
                    };
                    let _ = mailbox.send(Command::Internal(Box::new(move |actor| {
                        if let Some(state) = actor.lifecycle.shutdown_state_mut() {
                            state.background = BackgroundShutdown::Finished(result);
                        }
                    })));
                });
                false
            }
            BackgroundShutdown::Waiting => false,
            BackgroundShutdown::Finished(_) => {
                let phase = std::mem::replace(&mut self.lifecycle, LifecyclePhase::Quiesced);
                let (exit, state) = match phase {
                    LifecyclePhase::Exiting(state) => (true, state),
                    LifecyclePhase::Quiescing(state) => (false, state),
                    LifecyclePhase::Active | LifecyclePhase::Quiesced => {
                        unreachable!("shutdown state already checked")
                    }
                };
                let BackgroundShutdown::Finished(result) = state.background else {
                    unreachable!("background shutdown already finished")
                };
                if let Err(message) = &result {
                    self.background_error(message.clone());
                }
                if exit {
                    self.resources.handles.prefix_cache.invalidate();
                }
                for reply in state.replies {
                    let _ = reply.send(result.clone());
                }
                exit
            }
        }
    }
}
