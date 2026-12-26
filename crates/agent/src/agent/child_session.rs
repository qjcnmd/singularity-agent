use std::path::{Path, PathBuf};
use std::sync::Arc;

use model::ModelClient;
use protocol::{ModelSelection, TurnErrorDetail, TurnStatus};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    Agent, AgentConfig, AgentError, AgentEvent, Collaboration, QueuedInput, RequestContext, SessionHandles,
    SteeringInboxHandle,
};
use crate::session::{
    LedgerRecord, SessionEntry, SessionManager, SessionStore, SessionWriter, context, new_entry_id,
};
use crate::tools::{BashTasks, FileReadTracker};

pub(super) enum RunResult {
    Completed(String),
    Failed(String),
    Stopped,
    Interrupted,
}

#[derive(Clone)]
pub(super) struct ChildRun {
    pub(super) dir: PathBuf,
    pub(super) parent: SessionHandles,
    pub(super) config: AgentConfig,
    pub(super) selection: ModelSelection,
    pub(super) resume: bool,
    pub(super) fork_context: Option<String>,
    pub(super) inbox: SteeringInboxHandle,
    pub(super) collaboration: Collaboration,
    pub(super) cancel: CancellationToken,
}

fn child_id(dir: &Path) -> Result<Uuid, String> {
    dir.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| Uuid::try_parse(name).ok())
        .ok_or_else(|| "子代理目录无效".to_owned())
}

pub fn history(dir: &Path) -> Result<SessionManager, String> {
    let id = child_id(dir)?;
    if !dir.join("singularity.db").is_file() {
        return Err("子代理尚无历史记录".to_owned());
    }
    SessionStore::open(dir)
        .and_then(|store| store.open_session(&id.to_string()))
        .map_err(|error| error.to_string())
}

fn fork_messages(child: &mut SessionManager, parent: &SessionWriter, anchor: &str) -> Result<(), String> {
    let (messages, source) = parent.with_sync(|writer| {
        let data = writer.data();
        (context::messages_before(data, anchor), data.image_directory())
    });
    let messages = messages.ok_or("父会话已切换分支，无法复制指定上下文")?;
    let target = child.data().image_directory();
    let mut entries = Vec::with_capacity(messages.len());
    let timestamp = app_core::now_iso();
    // Parent messages precede the first child turn. They inform the model without contributing
    // parent turns, usage, background jobs or file access to the child's own history.
    for message in messages {
        for image in message.images() {
            let id = Uuid::try_parse(&image.id).map_err(|error| error.to_string())?.to_string();
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            std::fs::copy(source.join(&id), target.join(id)).map_err(|error| error.to_string())?;
        }
        entries.push(SessionEntry::Message {
            id: new_entry_id(),
            timestamp: timestamp.clone(),
            message,
            observation: None,
            display: None,
        });
    }
    child.append_entries(entries).map_err(|error| error.to_string())
}

fn open_session(input: &ChildRun) -> Result<SessionManager, String> {
    if input.resume {
        return history(&input.dir);
    }
    let id = child_id(&input.dir)?;
    let cwd = input.parent.session.with_sync(|writer| writer.data().cwd().to_owned());
    let mut session = SessionStore::open(&input.dir)
        .and_then(|store| {
            store.create(&cwd, id, input.selection.clone(), input.config.disabled_modules.clone())
        })
        .map_err(|error| error.to_string())?;
    if let Some(anchor) = &input.fork_context
        && let Err(error) = fork_messages(&mut session, &input.parent.session, anchor)
    {
        drop(session);
        let _ = std::fs::remove_dir_all(&input.dir);
        return Err(error);
    }
    Ok(session)
}

fn prepare(input: ChildRun, turn_id: String) -> Result<Agent, String> {
    if input.cancel.is_cancelled() {
        return Err(AgentError::Aborted.to_string());
    }
    let mut session = open_session(&input)?;
    let provider =
        ModelClient::new(&input.parent.models, &input.selection).map_err(|error| error.to_string())?;
    let file_reads = Arc::new(FileReadTracker::default());
    let data = session.data();
    if let Some(index) = data.entries().iter().position(|entry| {
        matches!(
            entry,
            SessionEntry::Record {
                record: LedgerRecord::OperationStarted,
                ..
            }
        )
    }) {
        file_reads.rehydrate_from_entries(data.cwd(), &data.entries()[index..]);
    }
    session.append_operation_started(turn_id).map_err(|error| error.to_string())?;
    let writer = SessionWriter::new(session);
    let inbox = input.inbox.clone();
    let bash_tasks = BashTasks::new(
        writer.clone(),
        Arc::new(move |id| inbox.enqueue(QueuedInput::background(id))),
        Arc::new(|_| {}),
    );
    let handles = SessionHandles {
        session: writer,
        models: input.parent.models,
        mcp: input.parent.mcp,
        prefix_cache: Arc::new(super::PrefixCache::new(input.parent.prefix_cache.config_epoch())),
        file_reads,
        bash_tasks,
        steering_inbox: input.inbox.clone(),
        collaboration: input.collaboration,
    };
    let requests = RequestContext::new(provider, input.config, handles);
    Ok(Agent::new(requests, input.inbox, Arc::default()))
}

fn failure(error: &AgentError) -> String {
    match error {
        AgentError::Compaction { source, .. } => failure(source),
        AgentError::Provider(provider) if let Some(delay) = provider.retry_after => {
            format!("{error} (retry_after={}s)", delay.as_secs_f64())
        }
        _ => error.to_string(),
    }
}

pub(super) async fn run(
    input: ChildRun,
    turn_id: String,
    mut on_event: impl FnMut(AgentEvent) + Send + 'static,
) -> Result<(RunResult, String), String> {
    let cancel = input.cancel.clone();
    let start = turn_id.clone();
    let mut agent = tokio::task::spawn_blocking(move || prepare(input, start))
        .await
        .map_err(|error| error.to_string())??;
    let handles = agent.requests.handles.clone();
    let signal = cancel.clone();
    let result = tokio::spawn(async move {
        agent.run(&mut on_event, &signal).await.map_err(|e| failure(&e))?;
        Ok(agent.final_answer)
    })
    .await;
    let cleanup = handles.bash_tasks.shutdown().await;
    let mut result = match result {
        Ok(value) => value,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => Err(e.to_string()),
    };
    if let Err(error) = cleanup {
        result = Err(match result {
            Ok(_) => error,
            Err(previous) => format!("{previous}; {error}"),
        });
    }
    let (outcome, error, result) = if cancel.is_cancelled() {
        (TurnStatus::Stopped, None, RunResult::Stopped)
    } else {
        match result {
            Err(message) => (
                TurnStatus::Failed,
                Some(TurnErrorDetail { message: message.clone(), item_id: None }),
                RunResult::Failed(message),
            ),
            Ok(answer) => (TurnStatus::Completed, None, RunResult::Completed(answer)),
        }
    };
    let leaf = handles
        .session
        .write_async(move |writer| {
            let entry = writer.append_record(LedgerRecord::OperationFinished { turn_id, outcome, error })?;
            Ok(entry.id().to_owned())
        })
        .await
        .map_err(|error| error.to_string())?;
    Ok((result, leaf))
}
