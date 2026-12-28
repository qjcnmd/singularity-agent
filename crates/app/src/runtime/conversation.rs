mod actor;
mod background;
mod lifecycle;
mod state;
#[cfg(test)]
mod tests;
mod turn;
mod view;

use self::actor::{ConversationResources, SessionActor};
use self::state::Operation;
use Timing::{AfterWrite, AllowDuringTurn, Immediate};

use std::sync::Arc;
use std::sync::atomic::Ordering;

use agent::agent::{UserInput, activity};
use agent::session::SessionError;
use tokio::sync::{mpsc, oneshot};

use crate::startup::AppServices;

type Action = Box<dyn FnOnce(&mut SessionActor) + Send>;

pub(crate) type SubagentSnapshot = (
    protocol::ThreadHistory,
    Option<(String, tokio::sync::broadcast::Receiver<protocol::TurnEvent>)>,
);

type Reply<T = ()> = oneshot::Sender<Result<T, ConversationError>>;

enum Timing {
    Immediate,
    AfterWrite,
    AllowDuringTurn,
    InvalidatePrefix,
}

struct Command {
    timing: Timing,
    action: Action,
}

impl Command {
    fn new(timing: Timing, action: impl FnOnce(&mut SessionActor) + Send + 'static) -> Self {
        Self { timing, action: Box::new(action) }
    }

    fn active<T: Send + 'static>(
        timing: Timing,
        reply: Reply<T>,
        action: impl FnOnce(&mut SessionActor, Reply<T>) + Send + 'static,
    ) -> Self {
        // Shutdown can begin while the command waits behind a write.
        Self::new(timing, move |actor| {
            if actor.lifecycle.is_active() {
                action(actor, reply);
            } else {
                let _ = reply.send(Err(ConversationError::Busy));
            }
        })
    }

    fn invalidate_prefix(catalog: Option<Arc<protocol::RedactedModelCatalog>>) -> Self {
        Self::new(Timing::InvalidatePrefix, move |actor| actor.invalidate_prefix(catalog.as_deref()))
    }

    fn update_settings(selection: protocol::ModelSelection, context_window: u64, reply: Reply) -> Self {
        Self::active(AllowDuringTurn, reply, move |actor, reply| {
            actor.update_settings(selection, context_window, reply);
        })
    }

    fn rename(name: String, reply: Reply) -> Self {
        Self::active(AfterWrite, reply, move |actor, reply| actor.rename(name, reply))
    }

    fn shutdown(exit: bool, reply: Option<oneshot::Sender<Result<(), String>>>) -> Self {
        Self::new(Immediate, move |actor| actor.request_shutdown(exit, reply))
    }
}

type Mailbox = mpsc::UnboundedSender<Command>;

pub(crate) struct Conversation {
    mailbox: Mailbox,
    resources: Arc<ConversationResources>,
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
    pub(crate) fn new(session: agent::session::SessionManager, services: &AppServices) -> Arc<Self> {
        let (actor, receiver) = SessionActor::prepare(session, services);
        let handle = Arc::new(Self {
            mailbox: actor.mailbox.clone(),
            resources: Arc::clone(&actor.resources),
        });
        tokio::spawn(actor.run(receiver));
        handle
    }

    pub(crate) fn thread_id(&self) -> &str {
        &self.resources.thread_id
    }

    pub(crate) fn cwd(&self) -> &str {
        &self.resources.cwd
    }

    pub(crate) fn can_evict(&self) -> bool {
        self.resources.evictable.load(Ordering::Acquire)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.resources.retained_bytes.load(Ordering::Acquire)
    }

    pub(crate) async fn status(&self) -> Result<protocol::SessionStatus, ConversationError> {
        self.call(Immediate, |actor| actor.status()).await
    }

    pub(crate) fn start_initial(
        &self,
        input: UserInput,
    ) -> oneshot::Receiver<Result<protocol::SessionStartResult, ConversationError>> {
        let (reply, response) = oneshot::channel();
        let _ = self.mailbox.send(Command::active(Immediate, reply, move |actor, reply| {
            let _ = reply.send(actor.start(input).map(|()| actor.start_result()));
        }));
        response
    }

    pub(crate) async fn read(&self) -> Result<protocol::SessionReadResult, SessionError> {
        self.request(|reply| Command::new(AfterWrite, move |actor| actor.read(reply)))
            .await
            .map_err(|error| SessionError::InvalidSession(error.to_string()))?
    }

    pub(crate) fn pending_image(&self, image_id: &str) -> Option<agent::image::InputImage> {
        self.resources.handles.steering_inbox.pending_image(image_id)
    }

    pub(crate) async fn answer_question(
        &self,
        item_id: &str,
        answers: Vec<protocol::UserQuestionAnswer>,
    ) -> Result<(), ConversationError> {
        let item_id = item_id.to_owned();
        self.call(Immediate, move |actor| {
            let questions = actor
                .state
                .questions()
                .ok_or_else(|| ConversationError::Message("该任务已停止等待回答。".into()))?;
            questions.answer(&item_id, answers).map_err(ConversationError::Message)
        })
        .await?
    }

    pub(crate) async fn abort(&self) -> Result<(), ConversationError> {
        self.call(Immediate, SessionActor::abort).await?
    }

    pub(crate) async fn start(&self, input: UserInput) -> Result<(), ConversationError> {
        self.request_active(AllowDuringTurn, move |actor, reply| {
            let _ = reply.send(actor.start(input));
        })
        .await
    }

    pub(crate) async fn compact(&self) -> Result<(), ConversationError> {
        self.request_active(AfterWrite, |actor, reply| {
            let _ = reply.send(actor.compact());
        })
        .await
    }

    pub(crate) async fn rename(&self, name: &str) -> Result<(), ConversationError> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(ConversationError::Message("任务名称不能为空。".into()));
        }
        self.request(|reply| Command::rename(name, reply)).await?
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
        self.request(|reply| Command::update_settings(selection, context_window, reply)).await?
    }

    pub(crate) fn invalidate_prefix(&self, catalog: Option<Arc<protocol::RedactedModelCatalog>>) {
        let _ = self.mailbox.send(Command::invalidate_prefix(catalog));
    }

    pub(crate) async fn rewind(
        &self,
        message_id: String,
        message: protocol::MessageInput,
        keep_image_ids: Vec<String>,
    ) -> Result<Box<protocol::SessionReadResult>, ConversationError> {
        self.request_active(AfterWrite, move |actor, reply| {
            actor.rewind(message_id, message, keep_image_ids, reply);
        })
        .await
    }

    pub(crate) async fn switch_branch(
        &self,
        entry_id: &str,
    ) -> Result<protocol::SessionReadResult, ConversationError> {
        let entry_id = entry_id.to_owned();
        self.request_active(AfterWrite, move |actor, reply| actor.switch_branch(entry_id, reply))
            .await
    }

    pub(crate) async fn read_subagent(&self, agent_id: &str) -> Result<SubagentSnapshot, ConversationError> {
        let agent_id = agent_id.to_owned();
        self.request_active(AfterWrite, move |actor, reply| actor.read_subagent(&agent_id, reply))
            .await
    }

    pub(crate) async fn stop_subagent(&self, agent_id: &str) -> Result<(), ConversationError> {
        let agent_id = agent_id.to_owned();
        self.request_active(Immediate, move |actor, reply| {
            let result = actor
                .resources
                .handles
                .collaboration
                .stop_by_user(&agent_id)
                .map_err(ConversationError::Message);
            let _ = reply.send(result);
        })
        .await
    }

    pub(crate) async fn stop_background_task(&self, task_id: &str) -> Result<(), ConversationError> {
        let task_id = task_id.to_owned();
        self.request_active(Immediate, move |actor, reply| actor.stop_background_task(task_id, reply))
            .await
    }

    pub(crate) async fn try_mark_closing_if_idle(&self) -> bool {
        self.call(Immediate, SessionActor::try_mark_closing_if_idle).await.unwrap_or(false)
    }

    pub(crate) async fn clear_closing(&self) {
        let _ = self.call(Immediate, SessionActor::clear_closing).await;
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
        if self.mailbox.send(Command::shutdown(exit, Some(reply))).is_err() {
            return Ok(());
        }
        response.await.map_err(|_| ConversationError::Busy)?.map_err(ConversationError::Message)
    }

    async fn call<T: Send + 'static>(
        &self,
        timing: Timing,
        action: impl FnOnce(&mut SessionActor) -> T + Send + 'static,
    ) -> Result<T, ConversationError> {
        self.request(|reply| {
            Command::new(timing, move |actor| {
                let _ = reply.send(action(actor));
            })
        })
        .await
    }

    async fn request_active<T: Send + 'static>(
        &self,
        timing: Timing,
        action: impl FnOnce(&mut SessionActor, Reply<T>) + Send + 'static,
    ) -> Result<T, ConversationError> {
        self.request(|reply| Command::active(timing, reply, action)).await?
    }

    async fn request<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, ConversationError> {
        let (reply, response) = oneshot::channel();
        self.mailbox.send(build(reply)).map_err(|_| ConversationError::Busy)?;
        response.await.map_err(|_| ConversationError::Busy)
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        let _ = self.mailbox.send(Command::shutdown(true, None));
    }
}
