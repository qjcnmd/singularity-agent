use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use model::ModelClient;
use protocol::{ModelSelection, TurnErrorDetail, TurnStatus};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    Agent, AgentConfig, AgentError, AgentEvent, Collaboration, RequestContext, SessionHandles,
    SteeringInboxHandle,
};
use crate::session::{LedgerRecord, SessionManager, SessionStore, SessionWriter};

pub struct LiveHistory {
    pub turn_id: String,
    pub activity: super::activity::Activity,
    pub events: tokio::sync::broadcast::Receiver<protocol::TurnEvent>,
}

pub(super) enum RunResult {
    Completed(String),
    Background(String),
    Failed(String),
    CleanupFailed(String),
    Stopped,
    Interrupted,
}

pub(super) struct ChildRun {
    pub(super) dir: PathBuf,
    pub(super) parent: SessionHandles,
    pub(super) config: AgentConfig,
    pub(super) selection: ModelSelection,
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

fn open_session(input: &ChildRun, resume: bool) -> Result<SessionManager, String> {
    if resume {
        return history(&input.dir);
    }
    let id = child_id(&input.dir)?;
    let cwd = input.parent.session.with_sync(|writer| writer.data().cwd().to_owned());
    SessionStore::open(&input.dir)
        .and_then(|store| {
            store.create(&cwd, id, input.selection.clone(), input.config.disabled_modules.clone())
        })
        .map_err(|error| error.to_string())
}

fn prepare(input: &ChildRun, resume: bool, turn_id: String) -> Result<Agent, String> {
    if input.cancel.is_cancelled() {
        return Err(AgentError::Aborted.to_string());
    }
    let mut session = open_session(input, resume)?;
    let provider =
        ModelClient::new(&input.parent.models, &input.selection).map_err(|error| error.to_string())?;
    session.append_operation_started(turn_id).map_err(|error| error.to_string())?;
    let inbox = input.inbox.clone();
    let handles = SessionHandles::new(
        SessionWriter::new(session),
        Arc::clone(&input.parent.models),
        Arc::clone(&input.parent.mcp),
        input.parent.prefix_cache.config_epoch(),
        input.inbox.clone(),
        input.collaboration.clone(),
        move |update| {
            if let crate::tools::BashTaskUpdate::Failed { task, .. } = update {
                inbox.enqueue(super::QueuedInput::background(task.task_id));
            }
        },
    );
    let requests = RequestContext::new(provider, input.config.clone(), handles);
    Ok(Agent::new(requests, Default::default()))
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
    input: Arc<ChildRun>,
    resume: bool,
    turn_id: String,
    resident: Option<Agent>,
    mut on_event: impl FnMut(AgentEvent) + Send + 'static,
) -> Result<(RunResult, Option<Agent>), String> {
    let cancel = input.cancel.clone();
    let continuing = resident.is_some();
    let mut agent = match resident {
        Some(agent) => agent,
        None => {
            let start = turn_id.clone();
            tokio::task::spawn_blocking(move || prepare(&input, resume, start))
                .await
                .map_err(|error| error.to_string())??
        }
    };
    let tasks = Arc::clone(&agent.requests.handles.bash_tasks);
    let outcome = tokio::spawn(async move {
        let result = run_turn(&mut agent, &cancel, turn_id, continuing, &mut on_event).await?;
        if let RunResult::Completed(answer) = result {
            if agent.requests.handles.bash_tasks.is_busy() || !agent.inbox().is_empty() {
                return Ok((RunResult::Background(answer), Some(agent)));
            }
            return Ok((RunResult::Completed(answer), None));
        }
        Ok((result, None))
    })
    .await;
    if !matches!(outcome, Ok(Ok((_, Some(_))))) {
        if let Err(error) = tasks.shutdown().await {
            tracing::warn!(%error, "subagent background cleanup failed");
            return Ok((RunResult::CleanupFailed(error), None));
        }
        // A monitor may have removed its entry before shutdown took its snapshot.
        if let Some(error) = tasks.cleanup_error() {
            return Ok((RunResult::CleanupFailed(error), None));
        }
        if let Some(error) = tasks.completion_error() {
            return Ok((RunResult::Failed(error), None));
        }
    }
    match outcome {
        Ok(result) => result,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(error) => Err(error.to_string()),
    }
}

async fn run_turn(
    agent: &mut Agent,
    cancel: &CancellationToken,
    turn_id: String,
    continuing: bool,
    on_event: &mut (dyn FnMut(AgentEvent) + Send),
) -> Result<RunResult, String> {
    if continuing {
        let handles = &agent.requests.handles;
        tokio::select! {
            () = cancel.cancelled() => return Ok(RunResult::Stopped),
            () = agent.inbox().wait(false) => {}
        }
        if let Some(error) = handles.bash_tasks.completion_error() {
            return Err(error);
        }
        let start = turn_id.clone();
        handles
            .session
            .write_async(move |writer| {
                writer.append_operation_started(start)?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
    }
    let mut result = agent.run(on_event, cancel).await.map_err(|e| failure(&e));
    let handles = &agent.requests.handles;
    if result.is_ok()
        && let Some(error) = handles.bash_tasks.completion_error()
    {
        result = Err(error);
    }
    let (outcome, error, result) = if cancel.is_cancelled() {
        (TurnStatus::Stopped, None, RunResult::Stopped)
    } else if let Err(message) = result {
        (
            TurnStatus::Failed,
            Some(TurnErrorDetail { message: message.clone(), item_id: None }),
            RunResult::Failed(message),
        )
    } else {
        (TurnStatus::Completed, None, RunResult::Completed(std::mem::take(&mut agent.final_answer)))
    };
    handles
        .session
        .write_async(move |writer| {
            writer.append_record(LedgerRecord::OperationFinished { turn_id, outcome, error })?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;

    Ok(result)
}
