pub mod activity;
pub mod child_session;
pub(crate) mod collaboration;
pub use collaboration::Collaboration;
mod compaction;
mod dispatch;
mod inbox;
pub mod modules;
mod questions;
pub(crate) mod request;
pub mod subagent_config;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;

use model::{ModelClient, ProviderError};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use self::inbox::{QueuedInput, SteeringInboxHandle, UserInput};
pub use self::questions::UserQuestions;
pub use self::request::PrefixCache;
use protocol::TurnEvent;

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Turn(TurnEvent),
    ContextLoaded {
        generation: u64,
        context: Vec<protocol::ContextModule>,
    },
    ContextInvalidated,
    TurnCommitted {
        entry: Box<crate::session::SessionEntry>,
        summary: Option<(u64, protocol::ThreadSummary)>,
        event: TurnEvent,
    },
    SessionSummaryChanged {
        version: u64,
        summary: protocol::ThreadSummary,
    },
    ProviderAttempt {
        entry_id: String,
        observation: crate::session::RequestObservation,
        summary: (u64, protocol::ThreadSummary),
    },
    ContextUsageReset {
        summary: (u64, protocol::ThreadSummary),
    },
    CompactionStateChanged(bool),
    SessionStateChanged,
}

use self::inbox::QueuedInputKind;
use crate::message::public_items;
use crate::session::{SessionError, SessionWriter};
use model::Message;

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub instruction_home: std::path::PathBuf,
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

#[derive(Clone)]
pub struct SessionHandles {
    pub collaboration: Collaboration,
    pub session: SessionWriter,
    pub models: Arc<model::ModelConfigManager>,
    pub mcp: Arc<mcp::McpManager>,
    pub prefix_cache: Arc<PrefixCache>,
    pub bash_tasks: Arc<crate::tools::BashTasks>,
    pub file_reads: Arc<crate::tools::FileReadTracker>,
    pub steering_inbox: SteeringInboxHandle,
}

impl SessionHandles {
    pub fn new(
        session: SessionWriter,
        models: Arc<model::ModelConfigManager>,
        mcp: Arc<mcp::McpManager>,
        epoch: app_core::ConfigEpoch,
        steering_inbox: SteeringInboxHandle,
        collaboration: Collaboration,
        on_background: impl Fn(crate::tools::BashTaskUpdate) + Send + Sync + 'static,
    ) -> Self {
        let inbox = steering_inbox.clone();
        let bash_tasks = crate::tools::BashTasks::new(
            session.clone(),
            Arc::new(move |id| inbox.enqueue(QueuedInput::background(id))),
            Arc::new(on_background),
        );
        let file_reads = Arc::new(crate::tools::FileReadTracker::default());
        session.with_sync(|writer| {
            let data = writer.data();
            file_reads.rehydrate_from_session(data);
            collaboration.restore(writer);
        });
        Self {
            session,
            models,
            mcp,
            prefix_cache: Arc::new(PrefixCache::new(epoch)),
            file_reads,
            steering_inbox,
            collaboration,
            bash_tasks,
        }
    }

    pub fn sync_after_branch_change(&self, session: &crate::session::SessionManager) {
        let data = session.data();
        self.file_reads.rehydrate_from_session(data);
        self.bash_tasks.reload_recorded(data);
        self.steering_inbox.on_branch_change();
        self.prefix_cache.invalidate();
    }
}

pub struct RequestContext {
    handles: SessionHandles,
    image_cache: HashMap<String, Arc<str>>,
    provider: ModelClient,
    config: AgentConfig,
    preloaded_instructions: Option<(u64, Vec<app_core::InstructionFile>)>,
    last_reported_generation: Option<u64>,
}

impl std::fmt::Debug for RequestContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestContext")
            .field("provider", &self.provider)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}
impl RequestContext {
    pub fn new(provider: ModelClient, config: AgentConfig, handles: SessionHandles) -> Self {
        Self {
            handles,
            image_cache: HashMap::new(),
            provider,
            config,
            preloaded_instructions: None,
            last_reported_generation: None,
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
    questions: Arc<UserQuestions>,
    final_answer: String,
}
impl Agent {
    pub fn new(requests: RequestContext, questions: Arc<UserQuestions>) -> Self {
        Self {
            requests,
            questions,
            final_answer: String::new(),
        }
    }

    pub async fn run(
        &mut self,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.inbox().restore_deferred();
        self.requests.handles.bash_tasks.reconcile_interrupted().await?;

        const MAX_LENGTH_CONTINUATIONS: usize = 3;
        let mut consecutive_length_truncations = 0usize;

        loop {
            let request::GeneratedResponse {
                executed: crate::request_execution::ExecutedRequest { turn, entry },
                loaded,
            } = self.generate_response(on_event, cancellation).await?;
            let length_truncated = turn.stop == model::ModelStopKind::Length;
            let assistant = turn.assistant_message;
            let assistant_result_entry_id = entry.id().to_owned();

            let tool_calls = assistant.tool_calls().cloned().collect::<Vec<_>>();
            let public_items = public_items(
                &assistant,
                None,
                &assistant_result_entry_id,
                protocol::TurnStatus::Completed,
                protocol::ToolStatus::Pending,
                entry.timestamp(),
            );
            on_event(AgentEvent::TurnCommitted {
                entry: Box::new(entry),
                summary: None,
                event: TurnEvent::MessageFinished {
                    message_id: assistant_result_entry_id.clone(),
                    items: public_items,
                },
            });
            let has_tool_calls = !tool_calls.is_empty();
            if self.requests.handles.collaboration.is_child() {
                if has_tool_calls || consecutive_length_truncations == 0 {
                    self.final_answer.clear();
                }
                if !has_tool_calls {
                    self.final_answer.push_str(&assistant.content_text());
                }
            }
            if has_tool_calls {
                self.dispatch_tools(
                    &loaded,
                    tool_calls,
                    &assistant_result_entry_id,
                    length_truncated,
                    cancellation,
                    on_event,
                )
                .await?;
            }
            if cancellation.is_cancelled() {
                return Err(AgentError::Aborted);
            }
            if length_truncated {
                consecutive_length_truncations += 1;
                if consecutive_length_truncations > MAX_LENGTH_CONTINUATIONS {
                    return Err(AgentError::OutputTruncated);
                }
                if !has_tool_calls && self.inbox().is_empty() {
                    let message = Message::Notification {
                        content: vec![model::ContentBlock::text(
                            "Output token limit reached before finishing the previous response. Continue directly from where you stopped.",
                        )],
                    };
                    self.requests
                        .handles
                        .session
                        .write_async(move |writer| {
                            writer.append_message_with_id(
                                &crate::session::new_entry_id(),
                                message,
                                None,
                                None,
                            )?;
                            Ok(())
                        })
                        .await?;
                }
                continue;
            }
            consecutive_length_truncations = 0;
            if !has_tool_calls && self.inbox().is_empty() {
                return Ok(());
            }
        }
    }

    fn inbox(&self) -> &SteeringInboxHandle {
        &self.requests.handles.steering_inbox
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
            let Some(request) = self.inbox().next() else { break };
            self.append_user_input(request, on_event).await?;
        }
        Ok(())
    }

    async fn append_user_input(
        &mut self,
        request: QueuedInput,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<()> {
        let QueuedInput { message_id, input } = request;
        let notification = |text: String| Message::Notification {
            content: vec![model::ContentBlock::text(text)],
        };
        let (message, display, images, delivery) = match input {
            QueuedInputKind::User(input) => {
                let (message, display, images) = input.message();
                (message, display, images, None)
            }
            QueuedInputKind::Agent { sender, text } => (
                notification(text),
                None,
                Vec::new(),
                Some((self.requests.handles.collaboration.clone(), sender)),
            ),
            QueuedInputKind::Background { task_id } => {
                let tasks = Arc::clone(&self.requests.handles.bash_tasks);
                let (text, display) =
                    tokio::task::spawn_blocking(move || tasks.completion_notification(&task_id))
                        .await
                        .expect("bash completion lookup completes while the runtime is running")
                        .map_err(std::io::Error::other)?;
                (notification(text), Some(display), Vec::new(), None)
            }
        };
        let item = matches!(message, Message::User { .. }).then(|| {
            public_items(
                &message,
                display.as_ref(),
                &message_id,
                protocol::TurnStatus::Completed,
                protocol::ToolStatus::Completed,
                "",
            )
            .into_iter()
            .next()
            .expect("user input produces a history item")
        });
        let inbox = self.inbox().clone();
        let saved = self
            .requests
            .handles
            .session
            .write_async(move |writer| {
                let entry =
                    writer.append_message_with_images(&message_id, message, None, display, &images)?;
                let committed = if let Some(item) = item {
                    let entry = entry.clone();
                    Some((entry, item, writer.data().summary_snapshot()))
                } else {
                    if let Some((collaboration, sender)) = delivery {
                        collaboration.mark_delivered(writer, &sender, &message_id);
                    }
                    None
                };
                inbox.confirm_saved(&message_id);
                Ok(committed)
            })
            .await?;
        let Some((entry, mut item, (version, summary))) = saved else {
            return Ok(());
        };
        if let protocol::HistoryItem::Message { at, .. } = &mut item {
            *at = Some(entry.timestamp().to_owned());
        }
        on_event(AgentEvent::SessionSummaryChanged { version, summary });
        on_event(AgentEvent::TurnCommitted {
            entry: Box::new(entry),
            summary: None,
            event: TurnEvent::ItemUpdated { item },
        });
        Ok(())
    }
}
