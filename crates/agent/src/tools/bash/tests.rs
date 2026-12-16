use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use protocol::{BackgroundTaskState, ModelSelection};
use tokio_util::sync::CancellationToken;

use super::spec::RunCommand;
use super::{BashCommand, BashTaskUpdate, BashTasks};
use crate::session::{BackgroundTask, CommandOutputSnapshot, SessionStore, SessionWriter};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-bash-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn terminal_background_updates_observe_not_busy_on_exit_stop_and_drop() {
    let tmp = TempDir::new("terminal-busy");
    let home = tmp.0.join("home");
    let ws = tmp.0.join("ws");
    let out_dir = tmp.0.join("out");
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::create_dir_all(&out_dir).expect("out");

    let store = SessionStore::open(&home).expect("open store");
    let sel = ModelSelection {
        provider: "p".into(),
        model: "m".into(),
        reasoning: None,
    };
    let mgr = store.create(&ws, uuid::Uuid::now_v7(), sel, Vec::new()).expect("create session");
    let writer = SessionWriter::new(mgr);

    let tasks_ref: Arc<OnceLock<Weak<BashTasks>>> = Arc::new(OnceLock::new());
    let observed: Arc<Mutex<Vec<(String, BackgroundTaskState, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, BackgroundTaskState, bool)>();

    let tasks_weak = Arc::clone(&tasks_ref);
    let observed_cb = Arc::clone(&observed);
    let tasks = BashTasks::new(
        writer,
        Arc::new(|_| {}),
        Arc::new(move |update| {
            let task = match update {
                BashTaskUpdate::Updated(task) | BashTaskUpdate::Failed { task, .. } => task,
            };
            if !task.state.is_running() {
                let manager = tasks_weak
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("BashTasks handle initialized before terminal updates");
                let busy = manager.is_busy();
                assert!(!busy, "is_busy() must be false during terminal on_update: {:?}", task.state);
                observed_cb.lock().expect("observed lock").push((
                    task.task_id.clone(),
                    task.state.clone(),
                    busy,
                ));
                let _ = tx.send((task.task_id, task.state, busy));
            }
        }),
    );
    tasks_ref.set(Arc::downgrade(&tasks)).expect("set tasks weak ref");

    // 1. Normal exit from backgrounded command (yield_time_ms = 0).
    let exit_exec = Box::pin(tasks.execute(
        BashCommand::Run(RunCommand {
            command: "echo bash_done".into(),
            timeout_ms: None,
            yield_time_ms: 0,
        }),
        ws.clone(),
        out_dir.clone(),
        CancellationToken::new(),
        |_| async {},
    ))
    .await;
    assert!(!exit_exec.is_error(), "background launch failed: {}", exit_exec.content());
    assert!(exit_exec.yielded_to_background());
    let exit_id = exit_exec
        .display()
        .and_then(|d| d.background_task_id.clone())
        .expect("background task id");
    let (id, state, busy) = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("exit update timeout")
        .expect("exit update");
    assert_eq!(id, exit_id);
    assert!(matches!(state, BackgroundTaskState::Exited { exit_code: 0, .. }), "got {state:?}");
    assert!(!busy);

    // 2. Explicit stop of a running background command.
    let stop_exec = Box::pin(tasks.execute(
        BashCommand::Run(RunCommand {
            command: "sleep 30".into(),
            timeout_ms: None,
            yield_time_ms: 0,
        }),
        ws.clone(),
        out_dir.clone(),
        CancellationToken::new(),
        |_| async {},
    ))
    .await;
    assert!(!stop_exec.is_error(), "stop-target launch failed: {}", stop_exec.content());
    let stop_id = stop_exec
        .display()
        .and_then(|d| d.background_task_id.clone())
        .expect("stop target task id");
    assert!(tasks.is_busy());
    tasks.stop(&stop_id).await.expect("stop background task");
    let (id, state, busy) = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("stop update timeout")
        .expect("stop update");
    assert_eq!(id, stop_id);
    assert!(matches!(state, BackgroundTaskState::Stopped { .. }), "got {state:?}");
    assert!(!busy);

    // 3. Guard drop / failure transition.
    let drop_id = uuid::Uuid::now_v7().to_string();
    tasks.simulate_guard_drop(BackgroundTask {
        task_id: drop_id.clone(),
        command: "sleep 1".into(),
        description: "sleep 1".into(),
        output: String::new(),
        model_output: CommandOutputSnapshot {
            text: String::new(),
            total_bytes: 0,
            full_output: None,
            file_error: None,
            incomplete: false,
        },
        state: BackgroundTaskState::Running,
    });
    let (id, state, busy) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("drop update timeout")
        .expect("drop update");
    assert_eq!(id, drop_id);
    assert!(matches!(state, BackgroundTaskState::Failed { .. }), "got {state:?}");
    assert!(!busy);
    assert!(!tasks.is_busy());

    // 4. Foreground command exceeding spill threshold works under single-thread #[tokio::test] (no block_in_place panic).
    let spill_exec = Box::pin(tasks.execute(
        BashCommand::Run(RunCommand {
            command: "yes 0123456789abcdef0123456789abcdef | head -n 1000".into(),
            timeout_ms: None,
            yield_time_ms: 10_000,
        }),
        ws,
        out_dir,
        CancellationToken::new(),
        |_| async {},
    ))
    .await;
    assert!(!spill_exec.is_error(), "spill foreground command failed: {}", spill_exec.content());
    let spill_path = spill_exec.spill_path().expect("large foreground output must spill to disk");
    assert!(std::path::Path::new(spill_path).is_file(), "spill file missing: {spill_path}");
}
