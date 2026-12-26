mod activity;
mod actor;
mod background;
mod lifecycle;
mod state;
#[cfg(test)]
mod tests;
mod turn;
mod view;

use self::actor::{ConversationResources, SessionActor};

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use agent::agent::{SessionHandles, SteeringInboxHandle, UserInput};
use agent::session::{SessionError, SessionWriter};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::desktop::stream_hub::StreamHub;

type Action = Box<dyn FnOnce(&mut SessionActor) + Send>;

struct InspectPermit {
    cancel: CancellationToken,
    context_window: Option<u64>,
}

enum SessionCommand {
    Status {
        reply: oneshot::Sender<protocol::SessionStatus>,
    },
    StartInitial {
        input: UserInput,
        reply: oneshot::Sender<Result<protocol::SessionStartResult, ConversationError>>,
    },
    Read {
        reply: oneshot::Sender<Result<protocol::SessionReadResult, SessionError>>,
    },
    AnswerQuestion {
        item_id: String,
        answers: Vec<protocol::UserQuestionAnswer>,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    Abort {
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    Submit {
        input: UserInput,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    Compact {
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    Rename {
        name: String,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    UpdateSettings {
        selection: protocol::ModelSelection,
        context_window: u64,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    InvalidatePrefix {
        catalog: Option<Arc<protocol::RedactedModelCatalog>>,
    },
    Rewind {
        message_id: String,
        message: protocol::MessageInput,
        keep_image_ids: Vec<String>,
        reply: oneshot::Sender<Result<Box<protocol::SessionReadResult>, ConversationError>>,
    },
    SwitchBranch {
        entry_id: String,
        reply: oneshot::Sender<Result<protocol::SessionReadResult, ConversationError>>,
    },
    ReadSubagent {
        agent_id: String,
        reply: oneshot::Sender<Result<protocol::ThreadHistory, ConversationError>>,
    },
    StopSubagent {
        agent_id: String,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    StopBackgroundTask {
        task_id: String,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    BeginInspect {
        shutdown: CancellationToken,
        reply: oneshot::Sender<Result<Option<InspectPermit>, ConversationError>>,
    },
    FinishInspect {
        shutdown: CancellationToken,
        cancel: CancellationToken,
        result: Result<Vec<protocol::ContextModule>, ConversationError>,
        reply: oneshot::Sender<Result<(), ConversationError>>,
    },
    TryMarkClosingIfIdle {
        reply: oneshot::Sender<bool>,
    },
    ClearClosing {
        reply: oneshot::Sender<()>,
    },
    Shutdown {
        exit: bool,
        reply: Option<oneshot::Sender<Result<(), String>>>,
    },
}

enum Command {
    Domain(SessionCommand),
    Internal(Action),
}

type Mailbox = mpsc::UnboundedSender<Command>;

pub(crate) struct Conversation {
    pub(crate) thread_id: String,
    pub(crate) cwd: String,
    mailbox: Mailbox,
    evictable: Arc<AtomicBool>,
    retained_bytes: Arc<AtomicUsize>,
    resources: Arc<ConversationResources>,
}

struct Operation {
    source: protocol::SessionOperation,
    turn_id: String,
    started_at: Option<String>,
    token: CancellationToken,
    user_stopped: Arc<AtomicBool>,
    questions: Arc<agent::agent::UserQuestions>,
    selection: protocol::ModelSelection,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ConversationError {
    #[error("session cannot accept this operation in its current phase")]
    Busy,
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Agent(#[from] agent::agent::AgentError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

pub(crate) struct ConversationContext {
    pub(crate) home: PathBuf,
    pub(crate) models: Arc<model::ModelConfigManager>,
    pub(crate) mcp: Arc<mcp::McpManager>,
    pub(crate) config_epoch: app_core::ConfigEpoch,
    pub(crate) hub: Arc<StreamHub>,
    pub(crate) interactive_ui: bool,
}

impl Conversation {
    pub(crate) fn new(session: agent::session::SessionManager, context: ConversationContext) -> Arc<Self> {
        let initial_revision = context.hub.revision();
        let data = session.data();
        let model = data.latest_selection().clone();
        let thread_id = data.session_id().to_owned();
        let cwd = data.cwd_string();
        let disabled_modules = data.disabled_modules();
        let context_window = context.models.context_window(&model);
        let initial_view = view::ConversationView::from_session(data, initial_revision);
        let writer = SessionWriter::new(session);
        let steering_inbox = SteeringInboxHandle::default();
        let (mailbox, receiver) = mpsc::unbounded_channel();
        let updates = mailbox.downgrade();
        let completion_inbox = steering_inbox.clone();
        let bash_tasks = agent::tools::BashTasks::new(
            writer.clone(),
            Arc::new(move |task_id| {
                completion_inbox.enqueue(agent::agent::QueuedInput::background(task_id));
            }),
            Arc::new(move |update| {
                if let Some(mailbox) = updates.upgrade() {
                    let _ = mailbox.send(Command::Internal(Box::new(move |actor| {
                        actor.on_background_update(update);
                    })));
                }
            }),
        );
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
        let handles = SessionHandles {
            collaboration,
            session: writer,
            models: context.models,
            mcp: context.mcp,
            prefix_cache: Arc::new(agent::agent::PrefixCache::new(context.config_epoch)),
            bash_tasks,
            file_reads: Arc::new(agent::tools::FileReadTracker::default()),
            steering_inbox: steering_inbox.clone(),
        };
        handles.session.with_sync(|writer| handles.sync_after_branch_change(writer));
        let resources = Arc::new(ConversationResources {
            cwd: cwd.clone(),
            disabled_modules,
            home: context.home,
            handles,
            steering_inbox,
            interactive_ui: context.interactive_ui,
        });
        let evictable = Arc::new(AtomicBool::new(true));
        let retained_bytes = Arc::new(AtomicUsize::new(initial_view.estimated_bytes()));
        let actor = SessionActor::new(
            thread_id.clone(),
            context.hub,
            Arc::clone(&resources),
            mailbox.clone(),
            Arc::clone(&evictable),
            Arc::clone(&retained_bytes),
            state::ConversationState::new(model, context_window),
            initial_view,
        );
        tokio::spawn(actor.run(receiver));
        Arc::new(Self {
            thread_id,
            cwd,
            mailbox,
            evictable,
            retained_bytes,
            resources,
        })
    }

    pub(crate) fn can_evict(&self) -> bool {
        self.evictable.load(Ordering::Acquire)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained_bytes.load(Ordering::Acquire)
    }

    pub(crate) async fn status(&self) -> Result<protocol::SessionStatus, ConversationError> {
        self.request(|reply| SessionCommand::Status { reply }).await
    }

    pub(crate) fn start_initial(
        &self,
        input: UserInput,
    ) -> oneshot::Receiver<Result<protocol::SessionStartResult, ConversationError>> {
        let (reply, response) = oneshot::channel();
        let _ = self.mailbox.send(Command::Domain(SessionCommand::StartInitial { input, reply }));
        response
    }

    pub(crate) async fn read(&self) -> Result<protocol::SessionReadResult, SessionError> {
        self.request(|reply| SessionCommand::Read { reply })
            .await
            .map_err(|error| SessionError::InvalidSession(error.to_string()))?
    }

    pub(crate) async fn pending_image_data(&self, image_id: &str) -> Option<String> {
        let image = self.resources.steering_inbox.pending_image(image_id)?;
        Some(
            tokio::task::spawn_blocking(move || image.data_url())
                .await
                .expect("pending image encoding completes while the runtime is running"),
        )
    }

    pub(crate) fn pending_image_bytes(&self, image_id: &str) -> Option<Arc<[u8]>> {
        let image = self.resources.steering_inbox.pending_image(image_id)?;
        Some(Arc::clone(image.bytes()))
    }

    pub(crate) async fn answer_question(
        &self,
        item_id: &str,
        answers: Vec<protocol::UserQuestionAnswer>,
    ) -> Result<(), ConversationError> {
        let item_id = item_id.to_owned();
        self.request(|reply| SessionCommand::AnswerQuestion { item_id, answers, reply }).await?
    }

    pub(crate) async fn abort(&self) -> Result<(), ConversationError> {
        self.request(|reply| SessionCommand::Abort { reply }).await?
    }

    pub(crate) async fn start(&self, input: UserInput) -> Result<(), ConversationError> {
        self.request(|reply| SessionCommand::Submit { input, reply }).await?
    }

    pub(crate) async fn compact(&self) -> Result<(), ConversationError> {
        self.request(|reply| SessionCommand::Compact { reply }).await?
    }

    pub(crate) async fn rename(&self, name: &str) -> Result<(), ConversationError> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(ConversationError::Message("任务名称不能为空。".into()));
        }
        self.request(|reply| SessionCommand::Rename { name, reply }).await?
    }

    pub(crate) async fn update_settings(
        &self,
        selection: &protocol::ModelSelection,
    ) -> Result<(), ConversationError> {
        let selection = selection.clone();
        let models = Arc::clone(&self.resources.handles.models);
        let (selection, context_window) = tokio::task::spawn_blocking(move || {
            models
                .validate_selection(&selection)
                .map(|context_window| (selection, context_window))
                .map_err(|error| ConversationError::Message(format!("invalid model selection: {error}")))
        })
        .await
        .expect("model validation completes while the runtime is running")?;
        self.request(|reply| SessionCommand::UpdateSettings { selection, context_window, reply })
            .await?
    }

    pub(crate) fn invalidate_prefix(&self, catalog: Option<Arc<protocol::RedactedModelCatalog>>) {
        let _ = self.mailbox.send(Command::Domain(SessionCommand::InvalidatePrefix { catalog }));
    }

    pub(crate) async fn rewind(
        &self,
        message_id: String,
        message: protocol::MessageInput,
        keep_image_ids: Vec<String>,
    ) -> Result<Box<protocol::SessionReadResult>, ConversationError> {
        self.request(|reply| SessionCommand::Rewind {
            message_id,
            message,
            keep_image_ids,
            reply,
        })
        .await?
    }

    pub(crate) async fn switch_branch(
        &self,
        entry_id: &str,
    ) -> Result<protocol::SessionReadResult, ConversationError> {
        let entry_id = entry_id.to_owned();
        self.request(|reply| SessionCommand::SwitchBranch { entry_id, reply }).await?
    }

    pub(crate) async fn read_subagent(
        &self,
        agent_id: &str,
    ) -> Result<protocol::ThreadHistory, ConversationError> {
        let agent_id = agent_id.to_owned();
        self.request(|reply| SessionCommand::ReadSubagent { agent_id, reply }).await?
    }

    pub(crate) async fn stop_subagent(&self, agent_id: &str) -> Result<(), ConversationError> {
        let agent_id = agent_id.to_owned();
        self.request(|reply| SessionCommand::StopSubagent { agent_id, reply }).await?
    }

    pub(crate) async fn stop_background_task(&self, task_id: &str) -> Result<(), ConversationError> {
        let task_id = task_id.to_owned();
        self.request(|reply| SessionCommand::StopBackgroundTask { task_id, reply }).await?
    }

    pub(crate) async fn try_mark_closing_if_idle(&self) -> bool {
        self.request(|reply| SessionCommand::TryMarkClosingIfIdle { reply })
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn clear_closing(&self) {
        let _ = self.request(|reply| SessionCommand::ClearClosing { reply }).await;
    }

    pub(crate) async fn quiesce(&self) -> Result<(), ConversationError> {
        self.shutdown(false).await
    }

    pub(crate) async fn stop(&self) -> Result<(), ConversationError> {
        let result = self.shutdown(true).await;
        self.mailbox.closed().await;
        result
    }

    async fn shutdown(&self, exit: bool) -> Result<(), ConversationError> {
        let (reply, response) = oneshot::channel();
        if self
            .mailbox
            .send(Command::Domain(SessionCommand::Shutdown { exit, reply: Some(reply) }))
            .is_err()
        {
            return Ok(());
        }
        response.await.map_err(|_| ConversationError::Busy)?.map_err(ConversationError::Message)
    }

    async fn request<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<T>) -> SessionCommand,
    ) -> Result<T, ConversationError> {
        let (reply, response) = oneshot::channel();
        self.mailbox.send(Command::Domain(build(reply))).map_err(|_| ConversationError::Busy)?;
        response.await.map_err(|_| ConversationError::Busy)
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        let _ = self.mailbox.send(Command::Domain(SessionCommand::Shutdown { exit: true, reply: None }));
    }
}
