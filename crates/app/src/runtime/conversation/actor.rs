use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agent::agent::{PrefixCache, SteeringInboxHandle};
use agent::session::{SessionMetadata, SessionWriter, lock_writer};
use agent::tools::{BashTasks, FileReadTracker};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::state::ConversationState;
use super::view::ConversationView;
use super::{Action, Command, ConversationError, Mailbox};
use crate::desktop::stream_hub::StreamHub;

pub(super) struct ConversationResources {
    pub(super) cwd: String,
    pub(super) disabled_modules: Vec<String>,
    pub(super) home: PathBuf,
    pub(super) models: Arc<model::ModelConfigManager>,
    pub(super) mcp: Arc<mcp::McpManager>,
    pub(super) writer: SessionWriter,
    pub(super) history_cache: Mutex<crate::runtime::history::HistoryProjector>,
    pub(super) steering_inbox: SteeringInboxHandle,
    pub(super) bash_tasks: Arc<BashTasks>,
    pub(super) file_reads: Arc<FileReadTracker>,
    pub(super) prefix_cache: Arc<PrefixCache>,
    pub(super) interactive_ui: bool,
}

struct Shutdown {
    exit: bool,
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
    BackgroundShutdown,
}

pub(super) struct SessionActor {
    pub(super) thread_id: String,
    pub(super) state: ConversationState,
    pub(super) view: ConversationView,
    pub(super) resources: Arc<ConversationResources>,
    pub(super) hub: Arc<StreamHub>,
    pub(super) mailbox: Mailbox,
    pub(super) workers: JoinSet<()>,
    worker_kinds: HashMap<tokio::task::Id, WorkerKind>,
    pub(super) background_tasks: HashSet<String>,
    writing: bool,
    deferred: VecDeque<Action>,
    evictable: Arc<AtomicBool>,
    shutdown: Option<Shutdown>,
}

impl SessionActor {
    pub(super) fn new(
        thread_id: String,
        hub: Arc<StreamHub>,
        resources: Arc<ConversationResources>,
        mailbox: Mailbox,
        evictable: Arc<AtomicBool>,
        state: ConversationState,
        view: ConversationView,
    ) -> Self {
        Self {
            thread_id,
            state,
            view,
            resources,
            hub,
            mailbox,
            workers: JoinSet::new(),
            worker_kinds: HashMap::new(),
            evictable,
            background_tasks: HashSet::new(),
            writing: false,
            deferred: VecDeque::new(),
            shutdown: None,
        }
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
                        }
                        Err(error) => {
                            let kind = self.worker_kinds.remove(&error.id());
                            self.recover_worker_failure(kind, &error);
                            if self.advance_shutdown() {
                                break;
                            }
                            self.evictable.store(
                                !self.state.closing && self.view.failure.is_none() && !self.has_work(),
                                Ordering::Release,
                            );
                        }
                    }
                    continue;
                }
            };
            self.evictable.store(false, Ordering::Release);
            match command {
                Command::Run(action) => action(&mut self),
                Command::Ordered(action) => self.order(action),
            }
            while !self.writing
                && let Some(action) = self.deferred.pop_front()
            {
                action(&mut self);
            }
            self.begin_pending_operation();
            if self.advance_shutdown() {
                break;
            }
            self.evictable.store(
                !self.state.closing && self.view.failure.is_none() && !self.has_work(),
                Ordering::Release,
            );
        }
        while let Some(worker) = self.workers.join_next().await {
            if let Err(error) = worker {
                tracing::error!(thread_id = %self.thread_id, %error, "session worker failed during shutdown");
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
        tracing::error!(thread_id = %self.thread_id, %error, "session worker failed");
        match kind {
            Some(WorkerKind::Write) => {
                self.writing = false;
                while !self.writing
                    && let Some(action) = self.deferred.pop_front()
                {
                    action(self);
                }
                self.begin_pending_operation();
            }
            Some(WorkerKind::Operation(source)) => {
                if let super::state::TurnLifecycle::Running { token, .. } = &self.state.turn {
                    token.cancel();
                }
                let summary = self.view.summary.clone();
                let summary_version = self.view.summary_version;
                self.settle(
                    source,
                    Err(protocol::TurnErrorDetail {
                        message: "内部工作任务异常中断，请重试。".into(),
                        item_id: None,
                    }),
                    None,
                    (summary_version, summary),
                );
            }
            Some(WorkerKind::BackgroundShutdown) => {
                self.background_tasks.clear();
                if let Some(shutdown) = &mut self.shutdown {
                    shutdown.background =
                        BackgroundShutdown::Finished(Err(format!("后台任务清理异常中断：{error}")));
                }
            }
            None => {}
        }
    }

    pub(super) fn order(&mut self, action: Action) {
        if self.writing {
            self.deferred.push_back(action);
        } else {
            action(self);
        }
    }

    pub(super) fn write<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&ConversationResources) -> T + Send + 'static,
        complete: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.writing = true;
        let resources = Arc::clone(&self.resources);
        let mailbox = self.mailbox.clone();
        self.spawn_worker(WorkerKind::Write, async move {
            let result = tokio::task::spawn_blocking(move || work(&resources))
                .await
                .expect("session write completes while the runtime is running");
            let _ = mailbox.send(Command::Run(Box::new(move |actor| {
                actor.writing = false;
                complete(actor, result);
            })));
        });
    }

    pub(super) fn rename(&mut self, name: String, reply: oneshot::Sender<Result<(), ConversationError>>) {
        if self.state.closing {
            let _ = reply.send(Err(ConversationError::Busy));
            return;
        }
        self.write(
            move |resources| {
                let mut writer = lock_writer(&resources.writer);
                writer.append_metadata(SessionMetadata::ThreadName { name })?;
                Ok::<_, agent::session::SessionError>(writer.data().summary_snapshot())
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

    pub(super) fn update_settings(
        &mut self,
        selection: protocol::ModelSelection,
        context_window: u64,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    ) {
        if self.state.closing || self.state.turn.is_busy() {
            let _ = reply.send(Err(ConversationError::Busy));
            return;
        }
        if self.state.model == selection {
            let _ = reply.send(Ok(()));
            return;
        }
        let saved = selection.clone();
        self.write(
            move |resources| {
                lock_writer(&resources.writer)
                    .append_metadata(SessionMetadata::ThreadSettings { selection: saved })
            },
            move |actor, result| {
                if result.is_ok() {
                    actor.state.model = selection;
                    actor.state.last_context_window = Some(context_window);
                    actor.view.context = None;
                    actor.state.cancel_inspect();
                    actor.resources.prefix_cache.invalidate();
                    actor.publish_changed();
                }
                let _ = reply.send(result.map(|_| ()).map_err(Into::into));
            },
        );
    }

    pub(super) fn try_mark_closing_if_idle(&mut self) -> bool {
        if self.state.closing || self.has_work() {
            return false;
        }
        self.state.mark_closing();
        true
    }

    fn has_work(&self) -> bool {
        self.writing
            || !self.background_tasks.is_empty()
            || self.state.has_work(&self.resources.bash_tasks, &self.resources.steering_inbox)
    }

    pub(super) fn is_shutting_down(&self) -> bool {
        self.shutdown.is_some()
    }

    pub(super) fn is_writing(&self) -> bool {
        self.writing
    }

    pub(super) fn request_shutdown(
        &mut self,
        exit: bool,
        reply: Option<oneshot::Sender<Result<(), String>>>,
    ) {
        self.state.mark_closing();
        if matches!(self.state.phase(), protocol::SessionPhase::Running | protocol::SessionPhase::Compacting)
        {
            let _ = self.abort();
        }
        let shutdown = self.shutdown.get_or_insert_with(|| Shutdown {
            exit: false,
            background: BackgroundShutdown::Pending,
            replies: Vec::new(),
        });
        shutdown.exit |= exit;
        shutdown.replies.extend(reply);
    }

    fn advance_shutdown(&mut self) -> bool {
        if self.state.turn.is_busy() || self.writing {
            return false;
        }
        let Some(shutdown) = &mut self.shutdown else {
            return false;
        };
        match &shutdown.background {
            BackgroundShutdown::Pending => {
                shutdown.background = BackgroundShutdown::Waiting;
                let tasks = Arc::clone(&self.resources.bash_tasks);
                let mailbox = self.mailbox.clone();
                self.spawn_worker(WorkerKind::BackgroundShutdown, async move {
                    let result = tasks.shutdown().await;
                    let _ = mailbox.send(Command::Run(Box::new(move |actor| {
                        actor
                            .shutdown
                            .as_mut()
                            .expect("background cleanup has a shutdown request")
                            .background = BackgroundShutdown::Finished(result);
                    })));
                });
                false
            }
            BackgroundShutdown::Waiting => false,
            BackgroundShutdown::Finished(Ok(()))
                if !self.background_tasks.is_empty() && self.resources.bash_tasks.is_busy() =>
            {
                false
            }
            BackgroundShutdown::Finished(_) => {
                self.background_tasks.clear();
                let shutdown = self.shutdown.take().expect("shutdown request awaiting completion");
                let BackgroundShutdown::Finished(result) = shutdown.background else {
                    unreachable!("background shutdown already finished")
                };
                if let Err(message) = &result {
                    self.background_error(message.clone());
                }
                if shutdown.exit {
                    self.resources.prefix_cache.invalidate();
                }
                for reply in shutdown.replies {
                    let _ = reply.send(result.clone());
                }
                shutdown.exit
            }
        }
    }
}
