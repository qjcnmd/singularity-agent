use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::BackgroundTaskState;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::session::{
    BackgroundTask, LedgerRecord, MessageDisplay, SessionData, SessionEntry, SessionError, new_entry_id,
};
use crate::tools::registry::{ABORTED_MESSAGE, OutputBudget, ToolExecution, error_result};
use model::{ContentBlock, Message};

use super::exec::{Outcome, Process, ProcessEvent};
use super::result::{output_text, state_text, task_result, task_summary};
use super::spec::BashCommand;

#[derive(Debug)]
pub enum BashTaskUpdate {
    Updated(BackgroundTask),
    Failed { task: BackgroundTask, error: String },
}

struct Entry {
    task: Mutex<BackgroundTask>,
    cancel: CancellationToken,
    done: watch::Receiver<Option<Result<(), CompletionError>>>,
}

struct BackgroundEntryGuard {
    manager: Arc<BashTasks>,
    task_id: String,
    entry: Arc<Entry>,
    done_tx: Option<watch::Sender<Option<Result<(), CompletionError>>>>,
}

impl BackgroundEntryGuard {
    async fn run(self, mut process: Process) {
        let outcome = loop {
            match process.next(&self.entry.cancel).await {
                ProcessEvent::Progress(display) => {
                    let model = process.model_output();
                    let task = {
                        let mut task = self.entry.task.lock().expect("bash task lock");
                        task.output = display;
                        task.model_output = model;
                        task.clone()
                    };
                    (self.manager.on_update)(BashTaskUpdate::Updated(task));
                }
                ProcessEvent::Finished(outcome) => break outcome,
            }
        };
        let (result, outcome, model_output) = process.finish(outcome).await;
        let duration_ms = result.duration_ms().expect("process duration");
        let mut task = self.entry.task.lock().expect("bash task lock").clone();
        task.output = result.into_display_or_content();
        task.model_output = model_output;
        task.state = outcome.state(duration_ms);
        let saved_task = task.clone();
        let saved = self
            .manager
            .writer
            .write_async(move |writer| {
                writer.append_record(LedgerRecord::BackgroundTaskUpdated { task: saved_task })?;
                Ok(())
            })
            .await;
        let save_error = saved.err().map(|error| error.to_string());
        let completion = match (outcome, &save_error) {
            (Outcome::CleanupFailed(message), _) => Err(CompletionError::Cleanup(message)),
            (_, Some(error)) => Err(CompletionError::Store(error.clone())),
            _ => Ok(()),
        };
        let update = match save_error {
            None => BashTaskUpdate::Updated(task),
            Some(error) => {
                task.state = BackgroundTaskState::Failed {
                    message: format!("保存后台命令结果失败：{error}"),
                    duration_ms,
                };
                BashTaskUpdate::Failed { task, error }
            }
        };
        self.finish(update, completion);
    }

    fn finish(mut self, update: BashTaskUpdate, completion: Result<(), CompletionError>) {
        let task = match &update {
            BashTaskUpdate::Updated(task) | BashTaskUpdate::Failed { task, .. } => task,
        };
        let notify_completed = matches!(update, BashTaskUpdate::Updated(_))
            && matches!(task.state, BackgroundTaskState::Exited { .. } | BackgroundTaskState::Failed { .. });
        let done_tx = self.done_tx.take();
        {
            let mut table = self.manager.lock_table();
            table.recorded.insert(self.task_id.clone(), task.clone());
            if let Err(error) = &completion
                && (table.completion_error.is_none() || matches!(error, CompletionError::Cleanup(_)))
            {
                table.completion_error = Some(error.clone());
            }
        }
        if notify_completed {
            (self.manager.on_completed)(self.task_id.clone());
        }
        // Publish the inbox item before the owning session can observe an idle task table.
        self.manager.lock_table().entries.remove(&self.task_id);
        (self.manager.on_update)(update);
        if let Some(done_tx) = done_tx {
            done_tx.send_replace(Some(completion));
        }
    }
}

impl Drop for BackgroundEntryGuard {
    fn drop(&mut self) {
        let Some(done_tx) = self.done_tx.take() else {
            return;
        };
        let message = "后台任务监控异常中断".to_owned();
        let failed_task = self.manager.table.lock().ok().and_then(|mut table| {
            table.completion_error = Some(CompletionError::Cleanup(message.clone()));
            table.entries.remove(&self.task_id);
            let task = table.recorded.get_mut(&self.task_id)?;
            if task.state.is_running() {
                task.state = BackgroundTaskState::Failed { message: message.clone(), duration_ms: 0 };
            }
            Some(task.clone())
        });
        if let Some(task) = failed_task {
            (self.manager.on_update)(BashTaskUpdate::Failed { task, error: message.clone() });
        }
        done_tx.send_replace(Some(Err(CompletionError::Cleanup(message))));
    }
}

#[derive(Clone)]
enum CompletionError {
    Cleanup(String),
    Store(String),
}

impl CompletionError {
    fn message(&self) -> &str {
        match self {
            Self::Cleanup(message) | Self::Store(message) => message,
        }
    }
}

struct BashTaskTable {
    entries: BTreeMap<String, Arc<Entry>>,
    recorded: BTreeMap<String, BackgroundTask>,
    // A child can finish after a monitor or storage failure but before the UI callback.
    completion_error: Option<CompletionError>,
}

impl BashTaskTable {
    fn orphans(&self) -> impl Iterator<Item = &BackgroundTask> {
        self.recorded
            .values()
            .filter(|task| task.state.is_running() && !self.entries.contains_key(&task.task_id))
    }
}

pub struct BashTasks {
    table: Mutex<BashTaskTable>,
    on_update: Arc<dyn Fn(BashTaskUpdate) + Send + Sync>,
    writer: crate::session::SessionWriter,
    on_completed: Arc<dyn Fn(String) + Send + Sync>,
}

impl std::fmt::Debug for BashTasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("BashTasks");
        if let Ok(table) = self.table.try_lock() {
            debug.field("active_entries", &table.entries.len());
        }
        debug.finish_non_exhaustive()
    }
}

impl BashTasks {
    pub fn new(
        writer: crate::session::SessionWriter,
        on_completed: Arc<dyn Fn(String) + Send + Sync>,
        on_update: Arc<dyn Fn(BashTaskUpdate) + Send + Sync>,
    ) -> Arc<Self> {
        let recorded = writer.with_sync(|writer| load_recorded_tasks(writer.data().entries()));
        Arc::new(Self {
            table: Mutex::new(BashTaskTable {
                entries: BTreeMap::new(),
                recorded,
                completion_error: None,
            }),
            on_update,
            writer,
            on_completed,
        })
    }

    fn lock_table(&self) -> std::sync::MutexGuard<'_, BashTaskTable> {
        self.table.lock().expect("bash task table lock poisoned")
    }

    pub(crate) fn reload_recorded(&self, data: &SessionData) {
        let snapshot = load_recorded_tasks(data.entries());
        self.lock_table().recorded = snapshot;
    }

    pub fn list(&self) -> Vec<BackgroundTask> {
        self.project_tasks(clone_task)
    }

    pub(crate) async fn reconcile_interrupted(self: &Arc<Self>) -> Result<(), SessionError> {
        if self.lock_table().orphans().next().is_none() {
            return Ok(());
        }
        let manager = Arc::clone(self);
        let (committed, failure) = self
            .writer
            .write_async(move |writer| {
                let orphans: Vec<_> = manager
                    .lock_table()
                    .orphans()
                    .map(|task| clone_task(task, &BackgroundTaskState::Interrupted))
                    .collect();
                let mut committed = Vec::with_capacity(orphans.len());
                for task in orphans {
                    let timestamp = app_core::now_iso();
                    let (text, display) = interrupted_notification(&task);
                    let entries = vec![
                        SessionEntry::Record {
                            id: new_entry_id(),
                            timestamp: timestamp.clone(),
                            record: LedgerRecord::BackgroundTaskUpdated { task: task.clone() },
                        },
                        SessionEntry::Message {
                            id: new_entry_id(),
                            timestamp,
                            message: Message::Notification { content: vec![ContentBlock::text(text)] },
                            observation: None,
                            display: Some(display),
                        },
                    ];
                    if let Err(error) = writer.append_entries(entries) {
                        return Ok((committed, Some(error)));
                    }
                    manager.lock_table().recorded.insert(task.task_id.clone(), task.clone());
                    committed.push(task);
                }
                Ok((committed, None))
            })
            .await?;
        for task in committed {
            (self.on_update)(BashTaskUpdate::Updated(task));
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }

    fn project_tasks<T>(&self, project: impl Fn(&BackgroundTask, &BackgroundTaskState) -> T) -> Vec<T> {
        let table = self.lock_table();
        table.recorded.values().map(|task| current_task(task, &table.entries, &project)).collect()
    }

    pub fn is_busy(&self) -> bool {
        !self.lock_table().entries.is_empty()
    }

    pub(crate) fn tool_list(&self) -> ToolExecution {
        let tasks = self.project_tasks(|task, state| {
            (
                format!("{}: {} — {}\n{}", task.task_id, state_text(state), task.description, task.command),
                task_summary(task, state),
            )
        });
        ToolExecution::text(if tasks.is_empty() {
            "(no background tasks)".into()
        } else {
            tasks.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join("\n\n")
        })
        .with_display(
            serde_json::to_string(&tasks.into_iter().map(|(_, summary)| summary).collect::<Vec<_>>())
                .expect("task summaries serialize"),
            None,
        )
    }

    pub(crate) fn output(&self, task_id: &str, signal: &CancellationToken) -> ToolExecution {
        if signal.is_cancelled() {
            return error_result(ABORTED_MESSAGE);
        }
        self.take_output(task_id, false).unwrap_or_else(error_result)
    }

    pub(crate) fn completion_notification(&self, task_id: &str) -> Result<(String, MessageDisplay), String> {
        let task = self.task(task_id)?;
        let header = notification_header(&task);
        let output = output_text(&task.model_output).replace("</background-task>", "<\\/background-task>");
        let text = format!("{header}\n{output}\n</background-task>");
        let display = MessageDisplay::Notification {
            header,
            spill_path: task.model_output.full_output,
        };
        Ok((text, display))
    }

    fn take_output(&self, task_id: &str, track_live_task: bool) -> Result<ToolExecution, String> {
        Ok(task_result(&self.task(task_id)?, true, track_live_task))
    }

    pub async fn stop(self: &Arc<Self>, task_id: &str) -> Result<(), String> {
        self.stop_task(task_id).await.map(|_| ())
    }

    pub(crate) async fn tool_stop(self: &Arc<Self>, task_id: &str) -> ToolExecution {
        match self.stop_task(task_id).await {
            Ok(task) => task_result(&task, false, false),
            Err(error) => error_result(error),
        }
    }

    async fn stop_task(self: &Arc<Self>, task_id: &str) -> Result<BackgroundTask, String> {
        let entry = self.lock_table().entries.get(task_id).cloned();
        if let Some(entry) = entry {
            entry.cancel.cancel();
            if let Err(error) = entry.wait().await {
                return Err(error.message().to_owned());
            }
        }
        let manager = Arc::clone(self);
        let id = task_id.to_owned();
        tokio::task::spawn_blocking(move || manager.task(&id))
            .await
            .expect("bash task lookup completes while the runtime is running")
    }

    pub(crate) fn completion_error(&self) -> Option<String> {
        self.lock_table().completion_error.as_ref().map(|error| error.message().to_owned())
    }

    pub(crate) fn cleanup_error(&self) -> Option<String> {
        match self.lock_table().completion_error.as_ref() {
            Some(CompletionError::Cleanup(message)) => Some(message.clone()),
            _ => None,
        }
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        let entries: Vec<_> = self.lock_table().entries.values().cloned().collect();
        for entry in &entries {
            entry.cancel.cancel();
        }
        let mut failures = Vec::new();
        for entry in entries {
            if let Err(CompletionError::Cleanup(error)) = entry.wait().await {
                failures.push(error);
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }

    pub(crate) async fn execute<F: Future<Output = ()> + Send>(
        self: &Arc<Self>,
        command: BashCommand,
        cwd: PathBuf,
        output_directory: PathBuf,
        output_budget: OutputBudget,
        signal: CancellationToken,
        mut on_update: impl FnMut(String) -> F + Send,
    ) -> ToolExecution {
        if signal.is_cancelled() {
            return error_result(ABORTED_MESSAGE);
        }
        let run = match command {
            BashCommand::ListTasks => {
                let manager = Arc::clone(self);
                return tokio::task::spawn_blocking(move || manager.tool_list())
                    .await
                    .expect("task_list worker completes");
            }
            BashCommand::TaskOutput { task_id } => {
                let manager = Arc::clone(self);
                return tokio::task::spawn_blocking(move || manager.output(&task_id, &signal))
                    .await
                    .expect("task_output worker completes");
            }
            BashCommand::StopTask { task_id } => return self.tool_stop(&task_id).await,
            BashCommand::Run(run) => run,
        };
        let yield_ms = match output_budget {
            OutputBudget::Model => Some(run.yield_time_ms.unwrap_or(super::spec::DEFAULT_WAIT_MS)),
            OutputBudget::Sandbox { .. } => run.yield_time_ms,
        };
        let mut process =
            match Process::spawn(&run, &cwd, &output_directory, output_budget, signal.clone()).await {
                Ok(process) => process,
                Err(error) => return error_result(error),
            };
        if yield_ms != Some(0) {
            let mut yield_at = yield_ms.map(|ms| Box::pin(tokio::time::sleep(Duration::from_millis(ms))));
            loop {
                tokio::select! {
                    biased;
                    event = process.next(&signal) => match event {
                        ProcessEvent::Progress(display) => on_update(display).await,
                        ProcessEvent::Finished(outcome) => return process.finish(outcome).await.0,
                    },
                    () = async {
                        match yield_at.as_mut() {
                            Some(sleep) => sleep.as_mut().await,
                            None => std::future::pending().await,
                        }
                    } => break,
                }
            }
        }
        if signal.is_cancelled() {
            return process.finish(Outcome::Stopped).await.0;
        }
        process.discard_sandbox_raw();
        process.persist_output();
        let description = run.effective_description();
        let command = run.command;
        let task = BackgroundTask {
            task_id: Uuid::now_v7().to_string(),
            command,
            description,
            output: process.display_output(),
            model_output: process.model_output(),
            state: BackgroundTaskState::Running,
        };
        let manager = Arc::clone(self);
        let started_task = task.clone();
        let started = self
            .writer
            .write_async(move |writer| {
                writer.append_record(LedgerRecord::BackgroundTaskUpdated { task: started_task.clone() })?;
                // Cancellation can drop the writer's return value before the monitor starts.
                Ok(manager.register(started_task))
            })
            .await;
        let guard = match started {
            Ok(guard) => guard,
            Err(error) => return process.finish(Outcome::Failed(error.to_string())).await.0,
        };
        (self.on_update)(BashTaskUpdate::Updated(task));
        let manager = Arc::clone(self);
        let id = guard.task_id.clone();
        let read_output = move || manager.take_output(&id, true);
        if signal.is_cancelled() || guard.entry.cancel.is_cancelled() {
            guard.entry.cancel.cancel();
            Box::pin(guard.run(process)).await;
            let mut result = tokio::task::spawn_blocking(read_output)
                .await
                .expect("bash output read completes while the runtime is running")
                .unwrap_or_else(error_result);
            result.mark_error();
            return result;
        }
        let mut result = tokio::task::spawn_blocking(read_output)
            .await
            .expect("bash output read completes while the runtime is running")
            .expect("background command was registered");
        result.append_content(
            "\n\nCompletion arrives via <background-task>. Use task_action=\"output\" for live output.",
        );
        let result = if yield_ms.is_some_and(|ms| ms > 0) {
            result.with_background_yield()
        } else {
            result
        };
        tokio::spawn(Box::pin(guard.run(process)));
        result
    }

    fn register(self: &Arc<Self>, task: BackgroundTask) -> BackgroundEntryGuard {
        let task_id = task.task_id.clone();
        let (done_tx, done) = watch::channel(None);
        let entry = Arc::new(Entry {
            task: Mutex::new(task.clone()),
            cancel: CancellationToken::new(),
            done,
        });
        let mut table = self.lock_table();
        table.recorded.insert(task_id.clone(), task);
        table.entries.insert(task_id.clone(), Arc::clone(&entry));
        BackgroundEntryGuard {
            manager: Arc::clone(self),
            task_id,
            entry,
            done_tx: Some(done_tx),
        }
    }

    #[cfg(test)]
    pub(super) fn simulate_guard_drop(self: &Arc<Self>, task: BackgroundTask) {
        drop(self.register(task));
    }

    fn task(&self, task_id: &str) -> Result<BackgroundTask, String> {
        let table = self.lock_table();
        table
            .recorded
            .get(task_id)
            .map(|task| current_task(task, &table.entries, clone_task))
            .ok_or_else(|| format!("Unknown background task: {task_id}"))
    }
}

impl Entry {
    async fn wait(&self) -> Result<(), CompletionError> {
        let mut done = self.done.clone();
        while done.borrow().is_none() {
            if done.changed().await.is_err() {
                break;
            }
        }
        done.borrow().clone().unwrap_or(Ok(()))
    }
}

fn load_recorded_tasks(entries: &[SessionEntry]) -> BTreeMap<String, BackgroundTask> {
    let mut tasks = BTreeMap::new();
    for record in entries {
        if let Some(task) = recorded_task(record) {
            tasks.insert(task.task_id.clone(), task.clone());
        }
    }
    tasks
}

fn recorded_task(entry: &SessionEntry) -> Option<&BackgroundTask> {
    match entry {
        SessionEntry::Record {
            record: LedgerRecord::BackgroundTaskUpdated { task },
            ..
        } => Some(task),
        _ => None,
    }
}

fn notification_header(task: &BackgroundTask) -> String {
    let command = task.command.replace("</background-task>", "<\\/background-task>");
    format!(
        "<background-task>\nCommand: {command}\nTask {}: {}",
        task.task_id,
        state_text(&task.state)
    )
}

fn interrupted_notification(task: &BackgroundTask) -> (String, MessageDisplay) {
    let header = notification_header(task);
    let text = format!(
        "{header}\n[previous background command was interrupted and is no longer running. Earlier output is a snapshot and may be incomplete.]\n</background-task>",
    );
    (text, MessageDisplay::Notification { header, spill_path: None })
}

fn clone_task(task: &BackgroundTask, state: &BackgroundTaskState) -> BackgroundTask {
    BackgroundTask { state: state.clone(), ..task.clone() }
}

fn current_task<T>(
    task: &BackgroundTask,
    entries: &BTreeMap<String, Arc<Entry>>,
    project: impl FnOnce(&BackgroundTask, &BackgroundTaskState) -> T,
) -> T {
    if task.state.is_running() {
        if let Some(entry) = entries.get(&task.task_id) {
            let task = entry.task.lock().expect("bash task lock");
            return project(&task, &task.state);
        }
        return project(task, &BackgroundTaskState::Interrupted);
    }
    project(task, &task.state)
}
