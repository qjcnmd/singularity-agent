use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::{BackgroundTask, BackgroundTaskState};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::session::{
    LedgerRecord, SessionEntry, SessionError, new_entry_id, with_writer, with_writer_async,
};
use crate::tools::registry::{ABORTED_MESSAGE, ToolDisplay, ToolExecution, error_result};
use model::{ContentBlock, Message};

use super::exec::{Outcome, Process, ProcessEvent};
use super::result::{output_text, state_text, task_result, task_summary};
use super::spec::{BashArgs, TaskAction};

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
    done_tx: Option<watch::Sender<Option<Result<(), CompletionError>>>>,
}

impl BackgroundEntryGuard {
    fn finish(mut self, completion: Result<(), CompletionError>) {
        self.manager.entries.lock().expect("bash task entries lock").remove(&self.task_id);
        if let Some(done_tx) = self.done_tx.take() {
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
        if let Ok(mut entries) = self.manager.entries.lock() {
            entries.remove(&self.task_id);
        }
        let failed_task = self.manager.recorded.lock().ok().and_then(|mut recorded| {
            let task = recorded.get_mut(&self.task_id)?;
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

pub struct BashTasks {
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
    recorded: Mutex<BTreeMap<String, BackgroundTask>>,
    on_update: Arc<dyn Fn(BashTaskUpdate) + Send + Sync>,
    writer: crate::session::SessionWriter,
    inbox: crate::agent::SteeringInboxHandle,
}

impl std::fmt::Debug for BashTasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("BashTasks");
        if let Ok(entries) = self.entries.try_lock() {
            debug.field("active_entries", &entries.len());
        }
        debug.finish_non_exhaustive()
    }
}

impl BashTasks {
    pub fn new(
        writer: crate::session::SessionWriter,
        inbox: crate::agent::SteeringInboxHandle,
        on_update: Arc<dyn Fn(BashTaskUpdate) + Send + Sync>,
    ) -> Arc<Self> {
        let recorded = with_writer(&writer, |writer| load_recorded_tasks(writer.data().entries()));
        Arc::new(Self {
            entries: Mutex::new(BTreeMap::new()),
            recorded: Mutex::new(recorded),
            on_update,
            writer,
            inbox,
        })
    }

    pub fn reload_recorded(&self) {
        let snapshot = with_writer(&self.writer, |writer| load_recorded_tasks(writer.data().entries()));
        *self.recorded.lock().expect("bash task recorded lock") = snapshot;
    }

    pub fn list(&self) -> Vec<BackgroundTask> {
        self.project_tasks(clone_task)
    }

    /// 进程崩溃重启或切回旧分支后，把账本中仍标记 Running 但无活进程的任务落盘为 Interrupted 并通知模型。
    pub(crate) async fn reconcile_interrupted(self: &Arc<Self>) -> Result<(), SessionError> {
        let has_orphans = {
            let recorded = self.recorded.lock().expect("bash task recorded lock");
            let entries = self.entries.lock().expect("bash task entries lock");
            recorded
                .values()
                .any(|task| task.state.is_running() && !entries.contains_key(&task.task_id))
        };
        if !has_orphans {
            return Ok(());
        }
        let manager = Arc::clone(self);
        let reconciled = with_writer_async(&self.writer, move |writer| {
            let orphans: Vec<BackgroundTask> = {
                let recorded = manager.recorded.lock().expect("bash task recorded lock");
                let entries = manager.entries.lock().expect("bash task entries lock");
                recorded
                    .values()
                    .filter(|task| task.state.is_running() && !entries.contains_key(&task.task_id))
                    .map(|task| clone_task(task, &BackgroundTaskState::Interrupted))
                    .collect()
            };
            for task in &orphans {
                writer.append_record(LedgerRecord::BackgroundTaskUpdated { task: task.clone() })?;
                let message = Message::Notification {
                    content: vec![ContentBlock::text(interrupted_message(task))],
                };
                writer.append_message_with_id(&new_entry_id(), message, None, None)?;
                manager
                    .recorded
                    .lock()
                    .expect("bash task recorded lock")
                    .insert(task.task_id.clone(), task.clone());
            }
            Ok(orphans)
        })
        .await?;
        for task in reconciled {
            (self.on_update)(BashTaskUpdate::Updated(task));
        }
        Ok(())
    }

    fn project_tasks<T>(&self, project: impl Fn(&BackgroundTask, &BackgroundTaskState) -> T) -> Vec<T> {
        let recorded = self.recorded.lock().expect("bash task recorded lock");
        let entries = self.entries.lock().expect("bash task entries lock");
        recorded.values().map(|task| current_task(task, &entries, &project)).collect()
    }

    pub fn is_busy(&self) -> bool {
        self.entries
            .lock()
            .expect("bash task entries lock")
            .values()
            .any(|entry| entry.done.borrow().is_none())
    }

    pub(crate) fn tool_list(&self) -> ToolExecution {
        let tasks = self.project_tasks(|task, state| {
            (
                format!("{}: {} — {}\n{}", task.task_id, state_text(state), task.description, task.command),
                task_summary(task, state),
            )
        });
        let mut result = ToolExecution::text(if tasks.is_empty() {
            "(no background tasks)".into()
        } else {
            tasks.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join("\n\n")
        });
        result.display = Some(Box::new(ToolDisplay {
            output: serde_json::to_string(&tasks.into_iter().map(|(_, summary)| summary).collect::<Vec<_>>())
                .expect("task summaries serialize"),
            background_task_id: None,
        }));
        result
    }

    pub(crate) fn output(&self, task_id: &str, signal: &CancellationToken) -> ToolExecution {
        if signal.is_cancelled() {
            return error_result(ABORTED_MESSAGE);
        }
        self.take_output(task_id, false).unwrap_or_else(error_result)
    }

    pub(crate) fn completion_message(&self, task_id: &str) -> Result<String, String> {
        let task = self.task(task_id)?;
        let command = task.command.replace("</background-task>", "<\\/background-task>");
        let output = output_text(&task.model_output).replace("</background-task>", "<\\/background-task>");
        Ok(format!(
            "<background-task>\nCommand: {command}\nTask {}: {}\n{output}\n</background-task>",
            task.task_id,
            state_text(&task.state),
        ))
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
        if let Some(entry) = self.entry(task_id) {
            let mut done = entry.done.clone();
            if done.borrow().is_none() {
                entry.cancel.cancel();
                wait_done(&mut done).await;
            }
            if let Some(Err(error)) = &*done.borrow() {
                return Err(error.message().to_owned());
            }
        }
        let manager = Arc::clone(self);
        let id = task_id.to_owned();
        tokio::task::spawn_blocking(move || manager.task(&id))
            .await
            .expect("bash task lookup completes while the runtime is running")
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        let entries: Vec<_> =
            self.entries.lock().expect("bash task entries lock").values().cloned().collect();
        for entry in &entries {
            entry.cancel.cancel();
        }
        let mut failures = Vec::new();
        for entry in entries {
            let mut done = entry.done.clone();
            wait_done(&mut done).await;
            if let Some(Err(CompletionError::Cleanup(error))) = &*done.borrow() {
                failures.push(error.clone());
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
        args: BashArgs,
        cwd: PathBuf,
        output_directory: PathBuf,
        signal: CancellationToken,
        mut on_update: impl FnMut(String) -> F + Send,
    ) -> ToolExecution {
        if signal.is_cancelled() {
            return error_result(ABORTED_MESSAGE);
        }
        if let Some(action) = args.task_action {
            let task_id = args.task_id.as_deref().unwrap_or_default().to_owned();
            return match action {
                TaskAction::List => {
                    let manager = Arc::clone(self);
                    tokio::task::spawn_blocking(move || manager.tool_list())
                        .await
                        .expect("task_list worker completes")
                }
                TaskAction::Output => {
                    let manager = Arc::clone(self);
                    tokio::task::spawn_blocking(move || manager.output(&task_id, &signal))
                        .await
                        .expect("task_output worker completes")
                }
                TaskAction::Stop => self.tool_stop(&task_id).await,
            };
        }
        let yield_ms = args.yield_time_ms();
        let mut process = match Process::spawn(&args, &cwd, &output_directory).await {
            Ok(process) => process,
            Err(error) => return error_result(error),
        };
        if yield_ms > 0 {
            let yield_at = tokio::time::sleep(Duration::from_millis(yield_ms));
            tokio::pin!(yield_at);
            loop {
                tokio::select! {
                    biased;
                    event = process.next(&signal) => match event {
                        ProcessEvent::Progress(display) => on_update(display).await,
                        ProcessEvent::Finished(outcome) => return process.finish(outcome).await.0,
                    },
                    () = &mut yield_at => break,
                }
            }
        }
        if signal.is_cancelled() {
            return process.finish(Outcome::Stopped).await.0;
        }
        process.persist_output();
        let description = args.effective_description();
        let command = args.command_str().to_owned();
        let task = BackgroundTask {
            task_id: Uuid::now_v7().to_string(),
            command,
            description,
            output: process.display_output(),
            model_output: process.model_output(),
            state: BackgroundTaskState::Running,
        };
        let task_id = task.task_id.clone();
        let (done_tx, done) = watch::channel(None);
        let entry = Arc::new(Entry {
            task: Mutex::new(task.clone()),
            cancel: CancellationToken::new(),
            done,
        });
        let manager = Arc::clone(self);
        let started_task = task.clone();
        let started_task_id = task_id.clone();
        let started_entry = Arc::clone(&entry);
        let started = crate::session::with_writer_async(&self.writer, move |writer| {
            writer.append_record(LedgerRecord::BackgroundTaskUpdated { task: started_task.clone() })?;
            manager
                .recorded
                .lock()
                .expect("bash task recorded lock")
                .insert(started_task_id.clone(), started_task);
            manager
                .entries
                .lock()
                .expect("bash task entries lock")
                .insert(started_task_id, started_entry);
            Ok(())
        })
        .await;
        if let Err(error) = started {
            return process.finish(Outcome::Failed(error.to_string())).await.0;
        }
        (self.on_update)(BashTaskUpdate::Updated(task));
        let guard = BackgroundEntryGuard {
            manager: Arc::clone(self),
            task_id: task_id.clone(),
            done_tx: Some(done_tx),
        };
        if signal.is_cancelled() || entry.cancel.is_cancelled() {
            entry.cancel.cancel();
            self.clone().run_background(entry, guard, process).await;
            let manager = Arc::clone(self);
            let id = task_id.clone();
            let mut result = tokio::task::spawn_blocking(move || manager.take_output(&id, true))
                .await
                .expect("bash output read completes while the runtime is running")
                .unwrap_or_else(error_result);
            result.is_error = true;
            return result;
        }
        let manager = Arc::clone(self);
        let id = task_id.clone();
        let mut result = tokio::task::spawn_blocking(move || manager.take_output(&id, true))
            .await
            .expect("bash output read completes while the runtime is running")
            .expect("background command was registered");
        result.content.push_str("\n\nThe command continues in the background. Completion delivers its status and final output automatically via <background-task>. Continue independent work, or give a brief status note and end your turn to resume on completion. Do not poll, sleep, or repeatedly read its log; use bash with task_action=\"output\" only when current output helps you act now.");
        result.yielded_to_background = true;
        let manager = self.clone();
        tokio::spawn(async move {
            manager.run_background(entry, guard, process).await;
        });
        result
    }

    fn entry(&self, task_id: &str) -> Option<Arc<Entry>> {
        self.entries.lock().expect("bash task entries lock").get(task_id).cloned()
    }

    fn task(&self, task_id: &str) -> Result<BackgroundTask, String> {
        let recorded = self.recorded.lock().expect("bash task recorded lock");
        let entries = self.entries.lock().expect("bash task entries lock");
        recorded
            .get(task_id)
            .map(|task| current_task(task, &entries, clone_task))
            .ok_or_else(|| format!("Unknown background task: {task_id}"))
    }

    async fn run_background(
        self: Arc<Self>,
        entry: Arc<Entry>,
        guard: BackgroundEntryGuard,
        mut process: Process,
    ) {
        let task_id = guard.task_id.clone();
        let outcome = loop {
            match process.next(&entry.cancel).await {
                ProcessEvent::Progress(display) => {
                    let model = process.model_output();
                    let task = {
                        let mut task = entry.task.lock().expect("bash task lock");
                        task.output = display;
                        task.model_output = model;
                        task.clone()
                    };
                    (self.on_update)(BashTaskUpdate::Updated(task));
                }
                ProcessEvent::Finished(outcome) => break outcome,
            }
        };
        let (result, outcome, model_output) = process.finish(outcome).await;
        let mut task = entry.task.lock().expect("bash task lock").clone();
        task.output = result.display.map_or(result.content, |display| display.output);
        task.model_output = model_output;
        task.state = outcome.state(result.duration_ms.expect("process duration"));
        let saved_task = task.clone();
        let saved = crate::session::with_writer_async(&self.writer, move |writer| {
            writer.append_record(LedgerRecord::BackgroundTaskUpdated { task: saved_task })
        })
        .await;
        let completion = match (&outcome, &saved) {
            (Outcome::CleanupFailed(message), _) => Err(CompletionError::Cleanup(message.clone())),
            (_, Err(error)) => Err(CompletionError::Store(error.to_string())),
            _ => Ok(()),
        };
        match saved {
            Ok(_) => {
                self.recorded.lock().expect("bash task recorded lock").insert(task_id, task.clone());
                if matches!(
                    task.state,
                    BackgroundTaskState::Exited { .. } | BackgroundTaskState::Failed { .. }
                ) {
                    self.inbox
                        .lock()
                        .expect("turn inbox lock poisoned")
                        .enqueue(crate::agent::QueuedInput::background(task.task_id.clone()));
                }
                *entry.task.lock().expect("bash task lock") = task.clone();
                (self.on_update)(BashTaskUpdate::Updated(task));
                guard.finish(completion);
            }
            Err(error) => {
                let error = error.to_string();
                task.state = BackgroundTaskState::Failed {
                    message: format!("保存后台命令结果失败：{error}"),
                    duration_ms: result.duration_ms.expect("process duration"),
                };
                self.recorded.lock().expect("bash task recorded lock").insert(task_id, task.clone());
                *entry.task.lock().expect("bash task lock") = task.clone();
                (self.on_update)(BashTaskUpdate::Failed { task, error });
                guard.finish(completion);
            }
        }
    }
}

async fn wait_done(done: &mut watch::Receiver<Option<Result<(), CompletionError>>>) {
    while done.borrow().is_none() {
        if done.changed().await.is_err() {
            break;
        }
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

fn interrupted_message(task: &BackgroundTask) -> String {
    let command = task.command.replace("</background-task>", "<\\/background-task>");
    format!(
        "<background-task>\nCommand: {command}\nTask {}: {}\n[previous background command was interrupted when the application exited; it is no longer running.]\n</background-task>",
        task.task_id,
        state_text(&task.state),
    )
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
