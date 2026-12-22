use super::exec::{INLINE_COMMAND_MAX_BYTES, Outcome, Process, ProcessEvent};
use std::fmt::Write as _;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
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
            yield_time_ms: Some(0),
        }),
        ws.clone(),
        out_dir.clone(),
        crate::tools::OutputBudget::Model,
        CancellationToken::new(),
        |_| async {},
    ))
    .await;
    assert!(!exit_exec.is_error(), "background launch failed: {}", exit_exec.content());
    assert!(
        !exit_exec.yielded_to_background(),
        "intentional yield_time_ms=0 must not trip unexpected-yield barrier"
    );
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
            yield_time_ms: Some(0),
        }),
        ws.clone(),
        out_dir.clone(),
        crate::tools::OutputBudget::Model,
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
            text: "".into(),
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
            yield_time_ms: Some(10_000),
        }),
        ws,
        out_dir,
        crate::tools::OutputBudget::Model,
        CancellationToken::new(),
        |_| async {},
    ))
    .await;
    assert!(!spill_exec.is_error(), "spill foreground command failed: {}", spill_exec.content());
    let spill_path = spill_exec.spill_path().expect("large foreground output must spill to disk");
    assert!(std::path::Path::new(spill_path).is_file(), "spill file missing: {spill_path}");
}

async fn run_cmd(
    command: String,
    cwd: &Path,
    spill_dir: &Path,
    timeout_ms: Option<u64>,
    cancel: CancellationToken,
) -> (crate::tools::registry::ToolExecution, Outcome, crate::session::CommandOutputSnapshot) {
    let run = RunCommand {
        command,
        timeout_ms: timeout_ms.and_then(NonZeroU64::new),
        yield_time_ms: Some(30_000),
    };
    let mut process = Process::spawn(&run, cwd, spill_dir, crate::tools::OutputBudget::Model)
        .await
        .expect("spawn bash");
    let outcome = loop {
        if let ProcessEvent::Finished(outcome) = process.next(&cancel).await {
            break outcome;
        }
    };
    process.finish(outcome).await
}

fn assert_no_leftover_scripts(dir: &Path) {
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .expect("read spill dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "sh"))
        .collect();
    assert!(leftovers.is_empty(), "temporary script leaked: {leftovers:?}");
}

#[tokio::test]
async fn oversized_heredoc_executes_byte_exact_with_unicode_paths_and_cleans_up() {
    let root = TempDir::new("bash-oversized-测试 'q' (1)");
    let work_dir = root.0.join("工作区 'work'");
    let spill_dir = root.0.join("临时目录 'spill'");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");
    std::fs::create_dir_all(&spill_dir).expect("mkdir spill");

    let mut payload = String::new();
    for idx in 0..1000 {
        let _ = writeln!(payload, "line_{idx:04}_中文_{}", "x".repeat(60));
    }
    assert!(payload.len() > INLINE_COMMAND_MAX_BYTES);

    let command = format!(
        "cat <<'EOF' > result.txt\n{payload}EOF\nprintf 'STDIN_BYTES=%s\\n' \"$(wc -c)\"\necho DONE_OK\n"
    );
    let (execution, outcome, snapshot) =
        Box::pin(run_cmd(command, &work_dir, &spill_dir, None, CancellationToken::new())).await;

    assert!(
        matches!(outcome, Outcome::Exited(0)) && !execution.is_error(),
        "expected exit 0, got error output: {}",
        snapshot.text
    );
    assert!(!snapshot.text.contains("delimited by end-of-file"));
    assert!(snapshot.text.contains("STDIN_BYTES=0"), "stdin not /dev/null: {}", snapshot.text);
    assert!(snapshot.text.contains("DONE_OK"));
    let wire = serde_json::to_value(&snapshot).expect("serialize CommandOutputSnapshot");
    assert_eq!(wire["text"].as_str(), Some(snapshot.text.as_ref()));
    assert_eq!(
        serde_json::from_value::<CommandOutputSnapshot>(wire).expect("deserialize CommandOutputSnapshot"),
        snapshot
    );
    assert_eq!(std::fs::read_to_string(work_dir.join("result.txt")).expect("read result"), payload);
    assert_no_leftover_scripts(&spill_dir);
}

#[tokio::test]
async fn oversized_command_handles_crlf_nonzero_timeout_cancel_and_cleans_scripts() {
    let work_dir = TempDir::new("bash-oversized-edge-work");
    let spill_dir = TempDir::new("bash-oversized-edge-spill");
    let pad = format!("# {}\n", "p".repeat(INLINE_COMMAND_MAX_BYTES));

    // 1. Near-4096B inline command works cleanly
    let inline_cmd = format!("x='{}'; printf 'INLINE_LEN=%d\\n' ${{#x}}", "a".repeat(4000));
    assert!(inline_cmd.len() <= 4096);
    let (exec, outcome, snap) =
        Box::pin(run_cmd(inline_cmd, &work_dir.0, &spill_dir.0, None, CancellationToken::new())).await;
    assert!(matches!(outcome, Outcome::Exited(0)) && !exec.is_error());
    assert!(snap.text.contains("INLINE_LEN=4000"));

    // 2. Oversized CRLF heredoc + non-zero exit code 7
    #[cfg(windows)]
    let crlf_cmd = format!("{pad}cat <<'EOF'\r\nalpha\r\nbeta\r\nEOF\r\nexit 7\r\n");
    #[cfg(not(windows))]
    let crlf_cmd = format!("{pad}cat <<'EOF'\nalpha\r\nbeta\r\nEOF\nexit 7\n");
    let (exec, outcome, snap) =
        Box::pin(run_cmd(crlf_cmd, &work_dir.0, &spill_dir.0, None, CancellationToken::new())).await;
    assert!(matches!(outcome, Outcome::Exited(7)) && exec.is_error());
    assert!(snap.text.contains("alpha") && snap.text.contains("beta"));
    assert_no_leftover_scripts(&spill_dir.0);

    // 3. Oversized timeout cleanup
    let timeout_cmd = format!("{pad}sleep 5\n");
    let (exec, outcome, _) =
        Box::pin(run_cmd(timeout_cmd, &work_dir.0, &spill_dir.0, Some(300), CancellationToken::new())).await;
    assert!(matches!(outcome, Outcome::Failed(_)) && exec.is_error());
    assert_no_leftover_scripts(&spill_dir.0);

    // 4. Oversized cancellation cleanup
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        cancel_clone.cancel();
    });
    let cancel_cmd = format!("{pad}sleep 5\n");
    let (exec, outcome, _) = Box::pin(run_cmd(cancel_cmd, &work_dir.0, &spill_dir.0, None, cancel)).await;
    assert!(matches!(outcome, Outcome::Stopped) && exec.is_error());
    assert_no_leftover_scripts(&spill_dir.0);
}

fn orphan_task(id: &str, cmd: &str) -> BackgroundTask {
    BackgroundTask {
        task_id: id.into(),
        command: cmd.into(),
        description: cmd.into(),
        output: String::new(),
        model_output: CommandOutputSnapshot {
            text: "".into(),
            total_bytes: 0,
            full_output: None,
            file_error: None,
            incomplete: false,
        },
        state: BackgroundTaskState::Running,
    }
}

#[tokio::test]
async fn reconcile_interrupted_is_atomic_per_task_and_observable_on_mid_batch_failure() {
    let tmp = TempDir::new("reconcile-atomic");
    let home = tmp.0.join("home");
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&ws).expect("ws");

    let store = SessionStore::open(&home).expect("open store");
    let sel = ModelSelection {
        provider: "p".into(),
        model: "m".into(),
        reasoning: None,
    };
    let sid = uuid::Uuid::now_v7();
    let sid_str = sid.to_string();
    let mut mgr = store.create(&ws, sid, sel, Vec::new()).expect("create session");

    // Seed two orphan Running tasks (t1, t2) with no live process.
    mgr.append_record(crate::session::LedgerRecord::BackgroundTaskUpdated {
        task: orphan_task("task-1", "sleep 10"),
    })
    .expect("seed t1");
    mgr.append_record(crate::session::LedgerRecord::BackgroundTaskUpdated {
        task: orphan_task("task-2", "sleep 20"),
    })
    .expect("seed t2");

    let writer = SessionWriter::new(mgr);
    let updates: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let updates_cb = Arc::clone(&updates);
    let tasks = BashTasks::new(
        writer.clone(),
        Arc::new(|_| {}),
        Arc::new(move |update| {
            if let BashTaskUpdate::Updated(task) = update {
                updates_cb.lock().expect("updates lock").push(task.task_id);
            }
        }),
    );

    // Reject only the notification insert for task-2 (payload contains "Task task-2: interrupted").
    // task-1 (record + notification) must commit and emit Updated; task-2's record + notification must BOTH roll back.
    let conn = rusqlite::Connection::open(home.join("singularity.db")).expect("open raw db");
    conn.execute_batch(
        "CREATE TRIGGER reject_task2_notif BEFORE INSERT ON entries \
         WHEN instr(NEW.payload_json, 'Task task-2: interrupted') > 0 \
         BEGIN SELECT RAISE(ABORT, 'notif reject'); END;",
    )
    .expect("create trigger");

    let err = tasks.reconcile_interrupted().await.expect_err("task-2 notif must fail");
    assert!(err.to_string().contains("notif reject"), "unexpected err: {err}");

    // task-1 was committed & notified; task-2 was NOT notified.
    assert_eq!(*updates.lock().expect("updates lock"), vec!["task-1".to_string()]);

    // Reopening from SQLite proves task-1 has exactly 1 Interrupted + 1 Notification, and task-2 has 0 Interrupted + 0 Notification.
    let reopened = store.open_session(&sid_str).expect("reopen after partial failure");
    let count_interrupted = |data: &crate::session::SessionData, tid: &str| {
        data.entries()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    crate::session::SessionEntry::Record {
                        record: crate::session::LedgerRecord::BackgroundTaskUpdated { task },
                        ..
                    } if task.task_id == tid && matches!(task.state, BackgroundTaskState::Interrupted)
                )
            })
            .count()
    };
    let count_notif = |data: &crate::session::SessionData, tid: &str| {
        data.entries()
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    crate::session::SessionEntry::Message {
                        message: model::Message::Notification { content },
                        ..
                    } if content.iter().any(|b| matches!(b, model::ContentBlock::Text { text, .. } if text.contains(&format!("Task {tid}: interrupted"))))
                )
            })
            .count()
    };
    assert_eq!(count_interrupted(reopened.data(), "task-1"), 1);
    assert_eq!(count_notif(reopened.data(), "task-1"), 1);
    assert_eq!(count_interrupted(reopened.data(), "task-2"), 0, "task-2 terminal state must roll back");
    assert_eq!(count_notif(reopened.data(), "task-2"), 0);

    // Drop trigger and retry: only task-2 reconciles, no duplicate for task-1.
    conn.execute_batch("DROP TRIGGER reject_task2_notif;").expect("drop trigger");
    tasks.reconcile_interrupted().await.expect("retry reconciles task-2");
    assert_eq!(*updates.lock().expect("updates lock"), vec!["task-1".to_string(), "task-2".to_string()]);

    // Repeat call is a no-op (no orphans left).
    tasks.reconcile_interrupted().await.expect("repeat no-op");
    assert_eq!(updates.lock().expect("updates lock").len(), 2);

    let reopened2 = store.open_session(&sid_str).expect("reopen after retry");
    assert_eq!(count_interrupted(reopened2.data(), "task-1"), 1);
    assert_eq!(count_notif(reopened2.data(), "task-1"), 1);
    assert_eq!(count_interrupted(reopened2.data(), "task-2"), 1);
    assert_eq!(count_notif(reopened2.data(), "task-2"), 1);

    // Verify neutral wording (does not falsely claim app exited when triggered by branch switch).
    let notif_texts: Vec<String> = reopened2
        .data()
        .entries()
        .iter()
        .filter_map(|e| match e {
            crate::session::SessionEntry::Message {
                message: model::Message::Notification { content },
                ..
            } => Some(
                content
                    .iter()
                    .filter_map(|b| match b {
                        model::ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect();
    assert!(notif_texts.iter().all(|t| !t.contains("when the application exited")));
    assert!(notif_texts.iter().all(|t| t.contains("was interrupted and is no longer running")));
}
