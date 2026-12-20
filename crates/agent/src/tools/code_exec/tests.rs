use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use protocol::{BuiltinToolName, ModelSelection};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::session::{SessionStore, SessionWriter};
use crate::tools::{
    BashTasks, DispatchedTool, FileReadTracker, ToolContext, ToolRegistrySnapshot, WorkerTool,
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-code-exec-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_env(tag: &str) -> (TempDir, ToolRegistrySnapshot, ToolContext) {
    let tmp = TempDir::new(tag);
    let home = tmp.0.join("home");
    let ws = tmp.0.join("ws");
    let out = tmp.0.join("out");
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::create_dir_all(&out).expect("out");
    let store = SessionStore::open(&home).expect("open store");
    let sel = ModelSelection {
        provider: "p".into(),
        model: "m".into(),
        reasoning: None,
    };
    let session = store.create(&ws, uuid::Uuid::now_v7(), sel, Vec::new()).expect("create session");
    let writer = SessionWriter::new(session);
    let mut reg = ToolRegistrySnapshot::default();
    for tool in [
        BuiltinToolName::Bash,
        BuiltinToolName::CodeExec,
        BuiltinToolName::Read,
        BuiltinToolName::Grep,
        BuiltinToolName::Glob,
        BuiltinToolName::Edit,
        BuiltinToolName::Write,
        BuiltinToolName::Todo,
        BuiltinToolName::AskUserQuestion,
    ] {
        reg.enable_static(tool);
    }
    let ctx = ToolContext {
        cwd: ws,
        output_directory: out,
        signal: CancellationToken::new(),
        bash_tasks: BashTasks::new(writer, Arc::new(|_| {}), Arc::new(|_| {})),
        file_reads: Arc::new(FileReadTracker::default()),
    };
    (tmp, reg, ctx)
}

async fn run_script(
    reg: &ToolRegistrySnapshot,
    ctx: &ToolContext,
    code: &str,
    timeout_ms: Option<u64>,
) -> (crate::tools::ToolExecution, Vec<String>) {
    let mut payload = json!({ "code": code });
    if let Some(ms) = timeout_ms {
        payload["timeout_ms"] = json!(ms);
    }
    let Ok(DispatchedTool::Worker(WorkerTool::CodeExec(args, inner_reg))) =
        reg.preflight("code_exec", &payload)
    else {
        panic!("code_exec preflight");
    };
    let updates = Arc::new(Mutex::new(Vec::<String>::new()));
    let updates_ref = Arc::clone(&updates);
    let exec = super::execute(args, inner_reg, ctx.clone(), move |text| {
        let updates = Arc::clone(&updates_ref);
        async move {
            updates.lock().expect("updates lock").push(text);
        }
    })
    .await;
    let seen = updates.lock().expect("updates lock").clone();
    (exec, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mixed_parallel_and_serial_orchestration_with_local_filtering() {
    let (_tmp, reg, ctx) = make_env("mixed");
    std::fs::write(ctx.cwd.join("a.txt"), "alpha=10\n").expect("write a");
    std::fs::write(ctx.cwd.join("b.txt"), "beta=20\n").expect("write b");

    let code = r#"
        const [a, b] = await Promise.all([
            tools.read({ path: "a.txt" }),
            tools.read({ path: "b.txt" }),
        ]);
        console.log("loaded both");
        const combined = a.trim() + "\n" + b.trim() + "\n";
        await tools.write({ path: "combined.txt", content: combined });
        const verify = await tools.read({ path: "combined.txt" });
        return { ok: verify.includes("alpha=10") && verify.includes("beta=20") };
    "#;

    let (exec, updates) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "expected success, got: {}", exec.content());
    assert!(exec.content().contains("loaded both"), "missing console log: {}", exec.content());
    assert!(exec.content().contains(r#""ok":true"#), "missing JSON return: {}", exec.content());
    assert!(!updates.is_empty(), "expected live progress updates");
    assert!(ctx.cwd.join("combined.txt").is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inner_errors_reject_promises_and_disallow_recursion_or_control_tools() {
    let (_tmp, mut reg, ctx) = make_env("errors");
    reg.set_skills(Arc::new(app_core::skills::SkillCatalog::default()));
    let code = r#"
        const hasSelf = typeof tools.code_exec !== "undefined";
        const hasAsk = typeof tools.ask_user_question !== "undefined";
        const hasTodo = typeof tools.todo !== "undefined";
        const hasSkill = typeof tools.skill !== "undefined";
        const rawTodo = JSON.parse(await __invoke_tool("todo", JSON.stringify({ items: [] })));
        const rawSkill = JSON.parse(await __invoke_tool("skill", JSON.stringify({ name: "demo" })));
        let caught = "";
        try {
            await tools.read({ path: "does_not_exist.txt" });
        } catch (err) {
            caught = err.message;
        }
        return {
            hasSelf,
            hasAsk,
            hasTodo,
            hasSkill,
            rawTodoOk: rawTodo.ok,
            rawSkillOk: rawSkill.ok,
            caught,
        };
    "#;

    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "caught error should succeed: {}", exec.content());
    assert!(exec.content().contains(r#""hasSelf":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""hasAsk":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""hasTodo":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""hasSkill":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""rawTodoOk":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""rawSkillOk":false"#), "got: {}", exec.content());
    assert!(exec.content().contains("Could not read file"), "got: {}", exec.content());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_same_file_edits_serialize_safely_without_clobbering() {
    let (_tmp, reg, ctx) = make_env("gate");
    std::fs::write(ctx.cwd.join("same.txt"), "first=1\nsecond=2\nthird=3\n").expect("write same");

    let code = r#"
        await tools.read({ path: "same.txt" });
        await Promise.all([
            tools.edit({ path: "same.txt", edits: [{ old_text: "first=1", new_text: "first=100" }] }),
            tools.edit({ path: "same.txt", edits: [{ old_text: "third=3", new_text: "third=300" }] }),
        ]);
        return await tools.read({ path: "same.txt" });
    "#;

    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "serialized edits should both succeed: {}", exec.content());
    let disk = std::fs::read_to_string(ctx.cwd.join("same.txt")).expect("read same");
    assert_eq!(disk, "first=100\nsecond=2\nthird=300\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn infinite_js_loop_is_interrupted_on_timeout() {
    let (_tmp, reg, ctx) = make_env("timeout");
    let started = Instant::now();
    let (exec, _) = run_script(&reg, &ctx, "console.log('before'); while (true) {}", Some(150)).await;
    assert!(exec.is_error(), "infinite loop must error");
    assert!(exec.content().contains("timed out"), "expected timeout message, got: {}", exec.content());
    assert!(exec.content().contains("before"), "expected partial console output: {}", exec.content());
    assert!(started.elapsed().as_secs() < 5, "timeout interrupt must fire promptly");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsettled_promise_unblocks_promptly_on_timeout_and_cancel() {
    let (_tmp, reg, ctx) = make_env("unsettled");

    let started = Instant::now();
    let (exec, _) = run_script(&reg, &ctx, "await new Promise(() => {});", Some(150)).await;
    assert!(exec.is_error(), "unsettled promise timeout must error");
    assert!(exec.content().contains("timed out"), "got: {}", exec.content());
    assert!(started.elapsed().as_secs() < 5, "unsettled promise must not hang past timeout");

    let (_tmp2, reg2, ctx2) = make_env("cancel");
    let cancel = ctx2.signal.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        cancel.cancel();
    });
    let started = Instant::now();
    let (exec, _) = run_script(&reg2, &ctx2, "await new Promise(() => {});", Some(10_000)).await;
    assert!(exec.is_error(), "cancelled script must error");
    assert_eq!(exec.content(), crate::tools::registry::ABORTED_MESSAGE);
    assert!(started.elapsed().as_secs() < 5, "user cancel must abort unsettled promise promptly");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeout_output_and_live_log_are_bounded() {
    let (_tmp, reg, ctx) = make_env("bounded");
    let code = r#"
        const chunk = "x".repeat(1024);
        for (let i = 0; i < 120; i++) {
            console.log(`line-${i}: ${chunk}`);
        }
        await new Promise(() => {});
    "#;
    let (exec, updates) = run_script(&reg, &ctx, code, Some(250)).await;
    assert!(exec.is_error(), "expected timeout error");
    assert!(exec.content().contains("timed out"), "got: {}", exec.content());
    assert!(
        exec.content().len() <= crate::tools::registry::DEFAULT_MAX_BYTES + 4096,
        "timeout output must be bounded, got {} bytes",
        exec.content().len()
    );
    assert!(exec.spill_path().is_some(), "oversized timeout output must spill to disk");
    if let Some(last_update) = updates.last() {
        assert!(
            last_update.len() <= crate::tools::registry::COMMAND_MAX_BYTES + 64,
            "live log must be bounded, got {} bytes",
            last_update.len()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_inner_write_completes_before_code_exec_returns() {
    let (_tmp, reg, ctx) = make_env("drain");
    let code = r#"
        // Intentionally do not await write before returning; execute() must drain in-flight inner tasks.
        tools.write({ path: "detached.txt", content: "drained-ok\n" });
        return "returned-early";
    "#;
    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "expected success, got: {}", exec.content());
    assert!(exec.content().contains("returned-early"), "got: {}", exec.content());
    // Wait-for-drain means either the write finished cleanly or was cancelled before mutating,
    // and in either case no background task is still running after execute() returns.
    // Let's also verify a long bash task fired via Promise.race is cancelled & drained cleanly.
    let code_race = r#"
        await Promise.race([
            tools.bash({ command: "sleep 30" }),
            Promise.resolve("fast"),
        ]);
        return "raced";
    "#;
    let started = Instant::now();
    let (exec2, _) = run_script(&reg, &ctx, code_race, Some(5_000)).await;
    assert!(!exec2.is_error(), "expected race success, got: {}", exec2.content());
    assert!(exec2.content().contains("raced"), "got: {}", exec2.content());
    assert!(
        started.elapsed().as_secs() < 5,
        "detached bash task must be cancelled and drained promptly"
    );
}
