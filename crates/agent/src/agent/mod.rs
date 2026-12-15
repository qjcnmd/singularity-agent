mod compaction;
mod dispatch;
mod inbox;
pub mod modules;
mod questions;
pub(crate) mod request;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use model::{ModelClient, ProviderError};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use self::inbox::{LoadedSkill, QueuedInput, SteeringInbox, SteeringInboxHandle, UserInput};
pub use self::questions::UserQuestions;
pub use self::request::PrefixCache;
pub use crate::image::InputImage;
use protocol::TurnEvent;

#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    Turn(TurnEvent),
    SessionSummaryChanged {
        version: u64,
        summary: protocol::ThreadSummary,
    },
    ProviderAttempt {
        observation: protocol::RequestObservation,
    },
    SessionStateChanged,
}

use self::inbox::{QueuedInputKind, lock_inbox};
use crate::message::public_items;
use crate::session::{MessageDisplay, SessionError, SessionWriter, with_writer};
use crate::tools::ToolRegistrySnapshot;
use model::Message;

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub instruction_home: std::path::PathBuf,
    pub initial_instructions: Vec<app_core::InstructionFile>,
    pub disabled_modules: Vec<String>,
    pub interactive_ui: bool,
}

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("session error: {0}")]
    Session(#[from] SessionError),
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("{0}")]
    Context(#[from] std::io::Error),
    #[error("agent operation aborted")]
    Aborted,
    #[error("模型回复达到输出上限，内容未完成。请发送消息继续。")]
    OutputTruncated,
    #[error("{0}")]
    InvalidCompaction(String),
    #[error("{source}")]
    Compaction { item_id: String, source: Box<Self> },
}

impl AgentError {
    pub fn is_session_failure(&self) -> bool {
        match self {
            Self::Session(_) => true,
            Self::Compaction { source, .. } => source.is_session_failure(),
            _ => false,
        }
    }

    pub fn detail(&self) -> protocol::TurnErrorDetail {
        let item_id = match self {
            Self::Compaction { item_id, .. } => Some(item_id.clone()),
            _ => None,
        };
        protocol::TurnErrorDetail { message: self.to_string(), item_id }
    }
}

pub(crate) type Result<T> = std::result::Result<T, AgentError>;

pub struct RequestContext {
    session: SessionWriter,
    registry: ToolRegistrySnapshot,
    mcp: Arc<mcp::McpManager>,
    definitions: Option<request::RequestDefinitions>,
    prefix_cache: Arc<PrefixCache>,
    image_cache: Arc<Mutex<HashMap<String, Arc<str>>>>,
    bash_tasks: Arc<crate::tools::BashTasks>,
    file_reads: Arc<crate::tools::FileReadTracker>,
    provider: ModelClient,
    models: Arc<model::ModelConfigManager>,
    config: AgentConfig,
    preloaded_generation: Option<u64>,
}

impl std::fmt::Debug for RequestContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestContext")
            .field("provider", &self.provider)
            .field("config", &self.config)
            .field("definitions_loaded", &self.definitions.is_some())
            .finish_non_exhaustive()
    }
}
impl RequestContext {
    #[expect(
        clippy::too_many_arguments,
        reason = "constructor wires owned runtime collaborators explicitly"
    )]
    pub fn new(
        provider: ModelClient,
        models: Arc<model::ModelConfigManager>,
        config: AgentConfig,
        session: SessionWriter,
        mcp: Arc<mcp::McpManager>,
        prefix_cache: Arc<PrefixCache>,
        bash_tasks: Arc<crate::tools::BashTasks>,
        file_reads: Arc<crate::tools::FileReadTracker>,
        preloaded_generation: Option<u64>,
    ) -> Self {
        Self {
            session,
            registry: ToolRegistrySnapshot::default(),
            mcp,
            definitions: None,
            prefix_cache,
            image_cache: Arc::default(),
            bash_tasks,
            file_reads,
            provider,
            models,
            config,
            preloaded_generation,
        }
    }

    pub fn context_window(&self) -> u64 {
        self.provider.model_configuration().context_window()
    }

    pub(super) fn model_identity(&self) -> (String, String) {
        (self.provider.provider_name().to_owned(), self.provider.model_name().to_owned())
    }
}

#[derive(Debug)]
pub struct Agent {
    requests: RequestContext,
    bash_tasks: Arc<crate::tools::BashTasks>,
    file_reads: Arc<crate::tools::FileReadTracker>,
    questions: Arc<UserQuestions>,
    inbox: SteeringInboxHandle,
}
impl Agent {
    pub fn new(
        requests: RequestContext,
        inbox: SteeringInboxHandle,
        questions: Arc<UserQuestions>,
        bash_tasks: Arc<crate::tools::BashTasks>,
        file_reads: Arc<crate::tools::FileReadTracker>,
    ) -> Self {
        Self {
            requests,
            bash_tasks,
            file_reads,
            questions,
            inbox,
        }
    }

    pub async fn run(
        &mut self,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.bash_tasks.reconcile_interrupted().await?;
        self.drain_inputs(on_event, cancellation).await?;

        self.requests.ensure_definitions(on_event, cancellation).await?;

        loop {
            self.drain_inputs(on_event, cancellation).await?;
            let (response, assistant_result_entry_id, saved_at) =
                self.generate_response(on_event, cancellation).await?;
            let length_truncated = response.is_length_truncated();
            let assistant = response.assistant_message;

            let tool_calls = assistant.tool_calls().cloned().collect::<Vec<_>>();
            let public_items = public_items(
                &assistant,
                None,
                &assistant_result_entry_id,
                protocol::TurnStatus::Completed,
                protocol::ToolStatus::Pending,
                &saved_at,
            );
            on_event(AgentEvent::Turn(TurnEvent::MessageFinished {
                message_id: assistant_result_entry_id.clone(),
                items: public_items,
            }));
            let has_tool_calls = !tool_calls.is_empty();
            if has_tool_calls {
                self.dispatch_tools(
                    tool_calls,
                    &assistant_result_entry_id,
                    length_truncated,
                    cancellation,
                    on_event,
                )
                .await?;
            }
            if length_truncated {
                return Err(AgentError::OutputTruncated);
            }
            if cancellation.is_cancelled() {
                return Err(AgentError::Aborted);
            }
            if !has_tool_calls && lock_inbox(&self.inbox).pending().is_empty() {
                return Ok(());
            }
        }
    }

    pub(super) fn has_pending_inputs(&self) -> bool {
        !lock_inbox(&self.inbox).pending().is_empty()
    }

    async fn drain_inputs(
        &mut self,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<()> {
        loop {
            if cancellation.is_cancelled() {
                return Err(AgentError::Aborted);
            }
            let next = lock_inbox(&self.inbox).next();
            let Some(request) = next else { break };
            self.append_user_input(&request, on_event).await?;
        }
        Ok(())
    }

    async fn append_user_input(
        &mut self,
        request: &QueuedInput,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<()> {
        let input = match &request.input {
            QueuedInputKind::User(input) => input,
            QueuedInputKind::Background { task_id } => {
                let tasks = Arc::clone(&self.bash_tasks);
                let id = task_id.clone();
                let text = tokio::task::spawn_blocking(move || tasks.completion_message(&id))
                    .await
                    .expect("bash completion lookup completes while the runtime is running")
                    .map_err(std::io::Error::other)?;
                let message = Message::Notification {
                    content: vec![model::ContentBlock::text(text)],
                };
                self.append_message(&request.message_id, message, None, &[]).await?;
                lock_inbox(&self.inbox).confirm_saved(&request.message_id);
                return Ok(());
            }
        };
        let (message, display) = input.message();
        let mut item = public_items(
            &message,
            display.as_ref(),
            &request.message_id,
            protocol::TurnStatus::Completed,
            protocol::ToolStatus::Completed,
            "",
        )
        .into_iter()
        .next()
        .expect("user input produces a history item");
        let (saved_at, version, summary) =
            self.append_message(&request.message_id, message, display, &input.images).await?;
        lock_inbox(&self.inbox).confirm_saved(&request.message_id);
        if let protocol::HistoryItem::Message { at, .. } = &mut item {
            *at = Some(saved_at);
        }
        on_event(AgentEvent::SessionSummaryChanged { version, summary });
        on_event(AgentEvent::Turn(TurnEvent::ItemUpdated { item }));
        Ok(())
    }

    async fn append_message(
        &self,
        id: &str,
        message: Message,
        display: Option<MessageDisplay>,
        images: &[crate::image::InputImage],
    ) -> Result<(String, u64, protocol::ThreadSummary)> {
        let session = Arc::clone(&self.requests.session);
        let id = id.to_string();
        let images = images.to_vec();
        Ok(tokio::task::spawn_blocking(move || {
            if !images.is_empty() {
                let directory = with_writer(&session, |writer| writer.data().image_directory());
                for image in images {
                    image.save(&directory)?;
                }
            }
            with_writer(&session, |writer| {
                let saved_at = writer.append_message_with_id(&id, message, None, display)?;
                let (version, summary) = writer.data().summary_snapshot();
                Ok::<_, SessionError>((saved_at, version, summary))
            })
        })
        .await
        .expect("message writer completes while the runtime is running")?)
    }
}
