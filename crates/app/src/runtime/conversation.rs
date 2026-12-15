mod activity;
mod actor;
mod background;
mod lifecycle;
mod state;
mod turn;
mod view;

use self::actor::{ConversationResources, SessionActor};
use self::state::TurnLifecycle;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agent::agent::{QueuedInput, UserInput};
use agent::session::{SavedImage, SessionError, lock_writer};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::desktop::stream_hub::StreamHub;

type Action = Box<dyn FnOnce(&mut SessionActor) + Send>;

enum Command {
    Run(Action),
    Ordered(Action),
}

type Mailbox = mpsc::UnboundedSender<Command>;

pub(crate) struct Conversation {
    pub(crate) thread_id: String,
    pub(crate) cwd: String,
    mailbox: Mailbox,
    evictable: Arc<AtomicBool>,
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

impl Conversation {
    #[expect(
        clippy::too_many_arguments,
        reason = "conversation bootstrap wires session and runtime handles directly"
    )]
    pub(crate) fn new(
        session: agent::session::SessionManager,
        file_reads: agent::tools::FileReadTracker,
        home: PathBuf,
        models: Arc<model::ModelConfigManager>,
        mcp: Arc<mcp::McpManager>,
        initial_revision: u64,
        hub: Arc<StreamHub>,
        interactive_ui: bool,
    ) -> Arc<Self> {
        let data = session.data();
        let model = data.latest_selection().clone();
        let summary = data.summary().clone();
        let thread_id = data.session_id().to_owned();
        let cwd = data.cwd_string();
        let disabled_modules = data.disabled_modules();
        let usage = crate::runtime::history::session_usage(data.entries());
        let context_window = models.context_window(&model);
        let context_usage = crate::runtime::history::context_usage(data.entries(), &model, context_window);
        let writer = Arc::new(Mutex::new(session));
        let steering_inbox = Arc::new(Mutex::new(agent::agent::SteeringInbox::default()));
        let (mailbox, receiver) = mpsc::unbounded_channel();
        let updates = mailbox.downgrade();
        let bash_tasks = agent::tools::BashTasks::new(
            Arc::clone(&writer),
            Arc::clone(&steering_inbox),
            Arc::new(move |update| {
                if let Some(mailbox) = updates.upgrade() {
                    let _ =
                        mailbox.send(Command::Run(Box::new(move |actor| actor.on_background_update(update))));
                }
            }),
        );
        let resources = Arc::new(ConversationResources {
            cwd: cwd.clone(),
            disabled_modules,
            home,
            models,
            mcp,
            writer,
            history_cache: Mutex::new(crate::runtime::history::HistoryProjector::default()),
            steering_inbox,
            bash_tasks,
            file_reads: Arc::new(file_reads),
            prefix_cache: Arc::new(agent::agent::PrefixCache::default()),
            interactive_ui,
        });
        let evictable = Arc::new(AtomicBool::new(true));
        let actor = SessionActor::new(
            thread_id.clone(),
            hub,
            Arc::clone(&resources),
            mailbox.clone(),
            Arc::clone(&evictable),
            state::ConversationState::new(model, context_window),
            view::ConversationView::new(summary, usage, context_usage, initial_revision),
        );
        tokio::spawn(actor.run(receiver));
        Arc::new(Self {
            thread_id,
            cwd,
            mailbox,
            evictable,
            resources,
        })
    }

    pub(crate) fn can_evict(&self) -> bool {
        self.evictable.load(Ordering::Acquire)
    }

    pub(crate) async fn status(&self) -> Result<protocol::SessionStatus, ConversationError> {
        self.call(|actor| actor.status()).await
    }

    pub(crate) fn start_initial(
        &self,
        input: UserInput,
    ) -> oneshot::Receiver<Result<protocol::SessionStartResult, ConversationError>> {
        let (reply, response) = oneshot::channel();
        let _ = self.mailbox.send(Command::Run(Box::new(move |actor| {
            let result = actor.start(input).map(|()| actor.start_result());
            let _ = reply.send(result);
        })));
        response
    }

    pub(crate) async fn read(&self) -> Result<protocol::SessionReadResult, SessionError> {
        self.ordered(SessionActor::read)
            .await
            .map_err(|error| SessionError::InvalidSession(error.to_string()))?
    }

    pub(crate) async fn pending_image_data(&self, image_id: &str) -> Option<String> {
        let image = {
            let inbox = self.resources.steering_inbox.lock().expect("turn inbox lock poisoned");
            inbox
                .pending()
                .iter()
                .filter_map(QueuedInput::user_input)
                .flat_map(|input| &input.images)
                .find(|image| image.attachment.id == image_id)
                .cloned()
        }?;
        Some(
            tokio::task::spawn_blocking(move || image.data_url())
                .await
                .expect("pending image encoding completes while the runtime is running"),
        )
    }

    pub(crate) async fn saved_images(&self, image_ids: &[String]) -> Result<Vec<SavedImage>, SessionError> {
        if image_ids.is_empty() {
            return Ok(Vec::new());
        }
        let image_ids = image_ids.to_vec();
        let writer = Arc::clone(&self.resources.writer);
        tokio::task::spawn_blocking(move || {
            let writer = lock_writer(&writer);
            image_ids.iter().map(|id| writer.data().image_attachment(id)).collect()
        })
        .await
        .expect("saved image lookup completes while the runtime is running")
    }

    pub(crate) async fn answer_question(
        &self,
        item_id: &str,
        answers: Vec<protocol::UserQuestionAnswer>,
    ) -> Result<(), ConversationError> {
        let item_id = item_id.to_owned();
        self.call(move |actor| match &actor.state.turn {
            TurnLifecycle::Running { token, .. } if !token.is_cancelled() => {
                actor.state.questions.answer(&item_id, answers).map_err(ConversationError::Message)
            }
            _ => Err(ConversationError::Message("该任务已停止等待回答。".into())),
        })
        .await?
    }

    pub(crate) async fn abort(&self) -> Result<(), ConversationError> {
        self.call(SessionActor::abort).await?
    }

    pub(crate) async fn start(&self, input: UserInput) -> Result<(), ConversationError> {
        let (reply, response) = oneshot::channel();
        self.mailbox
            .send(Command::Run(Box::new(move |actor| actor.submit(input, reply))))
            .map_err(|_| ConversationError::Busy)?;
        response.await.map_err(|_| ConversationError::Busy)?
    }

    pub(crate) async fn compact(&self) -> Result<(), ConversationError> {
        self.ordered(|actor, reply| {
            let _ = reply.send(actor.compact());
        })
        .await?
    }

    pub(crate) async fn rename(&self, name: &str) -> Result<(), ConversationError> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(ConversationError::Message("任务名称不能为空。".into()));
        }
        self.ordered(move |actor, reply| actor.rename(name, reply)).await?
    }

    pub(crate) async fn update_settings(
        &self,
        selection: &protocol::ModelSelection,
    ) -> Result<(), ConversationError> {
        let selection = selection.clone();
        let models = Arc::clone(&self.resources.models);
        let (selection, context_window) = tokio::task::spawn_blocking(move || {
            models
                .validate_selection(&selection)
                .map(|context_window| (selection, context_window))
                .map_err(|error| ConversationError::Message(format!("invalid model selection: {error}")))
        })
        .await
        .expect("model validation completes while the runtime is running")?;
        self.ordered(move |actor, reply| actor.update_settings(selection, context_window, reply))
            .await?
    }

    pub(crate) fn invalidate_prefix(&self) {
        self.resources.prefix_cache.invalidate();
        let _ = self.mailbox.send(Command::Run(Box::new(|actor| {
            actor.view.context = None;
            actor.state.cancel_inspect();
        })));
    }

    pub(crate) async fn rewind(
        &self,
        message_id: &str,
        input: &UserInput,
    ) -> Result<Box<protocol::SessionReadResult>, ConversationError> {
        let message_id = message_id.to_owned();
        let input = input.clone();
        self.ordered(move |actor, reply| actor.rewind(message_id, input, reply)).await?
    }

    pub(crate) async fn switch_branch(
        &self,
        entry_id: &str,
    ) -> Result<protocol::SessionReadResult, ConversationError> {
        let entry_id = entry_id.to_owned();
        self.ordered(move |actor, reply| actor.switch_branch(entry_id, reply)).await?
    }

    pub(crate) async fn try_mark_closing_if_idle(&self) -> bool {
        self.call(SessionActor::try_mark_closing_if_idle).await.unwrap_or(false)
    }

    pub(crate) async fn clear_closing(&self) {
        let _ = self
            .call(|actor| {
                actor.state.closing = false;
                actor.state.inspect_cancel = CancellationToken::new();
            })
            .await;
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
            .send(Command::Run(Box::new(move |actor| {
                actor.request_shutdown(exit, Some(reply));
            })))
            .is_err()
        {
            return Ok(());
        }
        response.await.map_err(|_| ConversationError::Busy)?.map_err(ConversationError::Message)
    }

    pub(crate) fn bash_tasks(&self) -> &Arc<agent::tools::BashTasks> {
        &self.resources.bash_tasks
    }

    async fn call<T: Send + 'static>(
        &self,
        apply: impl FnOnce(&mut SessionActor) -> T + Send + 'static,
    ) -> Result<T, ConversationError> {
        let (reply, response) = oneshot::channel();
        self.mailbox
            .send(Command::Run(Box::new(move |actor| {
                let _ = reply.send(apply(actor));
            })))
            .map_err(|_| ConversationError::Busy)?;
        response.await.map_err(|_| ConversationError::Busy)
    }

    async fn ordered<T: Send + 'static>(
        &self,
        apply: impl FnOnce(&mut SessionActor, oneshot::Sender<T>) + Send + 'static,
    ) -> Result<T, ConversationError> {
        let (reply, response) = oneshot::channel();
        self.mailbox
            .send(Command::Ordered(Box::new(move |actor| apply(actor, reply))))
            .map_err(|_| ConversationError::Busy)?;
        response.await.map_err(|_| ConversationError::Busy)
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        let _ = self.mailbox.send(Command::Run(Box::new(|actor| actor.request_shutdown(true, None))));
    }
}
