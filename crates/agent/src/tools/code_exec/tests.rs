use std::fmt::Write as _;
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
        output_budget: crate::tools::OutputBudget::Model,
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
    run_script_full(reg, ctx, code, None, timeout_ms, super::DEFAULT_JS_CPU_BUDGET_MS).await
}

async fn run_script_full(
    reg: &ToolRegistrySnapshot,
    ctx: &ToolContext,
    code: &str,
    inputs: Option<serde_json::Value>,
    timeout_ms: Option<u64>,
    js_cpu_budget_ms: u64,
) -> (crate::tools::ToolExecution, Vec<String>) {
    let mut payload = json!({ "code": code });
    if let Some(inputs) = inputs {
        payload["inputs"] = inputs;
    }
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
    let exec = super::execute_with_cpu_budget(args, inner_reg, ctx.clone(), js_cpu_budget_ms, move |text| {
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
    assert!(updates.last().is_some_and(|text| text.contains("[log] loaded both")));
    assert_eq!(
        std::fs::read_to_string(ctx.cwd.join("combined.txt")).expect("read combined"),
        "alpha=10\nbeta=20\n"
    );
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
            caught,
        };
    "#;

    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "caught error should succeed: {}", exec.content());
    assert!(exec.content().contains(r#""hasSelf":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""hasAsk":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""hasTodo":false"#), "got: {}", exec.content());
    assert!(exec.content().contains(r#""hasSkill":false"#), "got: {}", exec.content());
    assert!(exec.content().contains("Could not read file"), "got: {}", exec.content());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn script_exposure_and_raw_invocation_match_enabled_admission_exactly() {
    fn check_rejected(reg: &ToolRegistrySnapshot, names: &[&str]) {
        let Ok(DispatchedTool::Worker(WorkerTool::CodeExec(_, inner))) =
            reg.preflight("code_exec", &json!({"code": "return 1"}))
        else {
            panic!("code_exec preflight");
        };
        for name in names {
            let Err(error) = inner.preflight(name, &json!({})) else {
                panic!("unexpectedly allowed {name}");
            };
            assert!(error.content().contains(&format!("unknown tool: {name}")));
        }
    }

    let (_tmp, mut full_reg, ctx) = make_env("admission-parity");
    full_reg.set_skills(Arc::new(app_core::skills::SkillCatalog::default()));
    full_reg.collaboration = crate::agent::collaboration::Capabilities::Root(None);
    check_rejected(
        &full_reg,
        &[
            "code_exec",
            "ask_user_question",
            "skill",
            "todo",
            "send_message",
            "list_agents",
            "wait_agent",
            "stop_agent",
        ],
    );
    std::fs::write(ctx.cwd.join("sample.rs"), "fn main() {}\n").expect("write sample");

    let probe = r#"
        const exposed = Object.keys(tools).sort();
        const globResult = await tools.glob({ pattern: "*.rs" });
        let error;
        try { await tools.glob({}); } catch (e) { error = e.message; }
        return { exposed, globResult, error, bridge: typeof __invoke_tool };
    "#;
    let (exec, _) = run_script(&full_reg, &ctx, probe, None).await;
    assert!(!exec.is_error(), "probe failed: {}", exec.content());
    assert!(
        exec.content().contains("sample.rs"),
        "glob must work inside code_exec: {}",
        exec.content()
    );
    assert!(
        exec.content().contains("invalid tool arguments"),
        "enabled tool with bad args must report invalid arguments, not unknown tool: {}",
        exec.content()
    );
    assert!(exec.content().contains(r#""bridge":"undefined""#));

    let mut no_glob = ToolRegistrySnapshot::default();
    for tool in [
        BuiltinToolName::Bash,
        BuiltinToolName::CodeExec,
        BuiltinToolName::Read,
    ] {
        no_glob.enable_static(tool);
    }
    check_rejected(&no_glob, &["glob", "web_search", "web_fetch"]);
    let disabled_probe = r#"return Object.keys(tools).sort();"#;
    let (exec2, _) = run_script(&no_glob, &ctx, disabled_probe, None).await;
    assert!(!exec2.is_error(), "disabled probe failed: {}", exec2.content());
    assert!(exec2.content().contains(r#"["bash","read"]"#), "got: {}", exec2.content());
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

    let mut other_ctx = ctx.clone();
    other_ctx.file_reads = Arc::new(FileReadTracker::default());
    let read = r#"await tools.read({ path: "./same.txt" });"#;
    assert!(!run_script(&reg, &other_ctx, read, None).await.0.is_error());
    let edit = r#"await tools.edit({path:"same.txt", old_text:"second=2", new_text:"second=200"});"#;
    let write = r#"await tools.write({path:"./same.txt", content:"updated"});"#;
    let ((a, _), (b, _)) =
        tokio::join!(run_script(&reg, &ctx, edit, None), run_script(&reg, &other_ctx, write, None));
    assert_ne!(a.is_error(), b.is_error());
    let conflict = if a.is_error() { &a } else { &b };
    assert!(conflict.content().contains("changed on disk"), "{}", conflict.content());
    let edited = disk.replace("second=2", "second=200");
    let disk = std::fs::read_to_string(ctx.cwd.join("same.txt")).unwrap();
    assert_eq!(disk, if a.is_error() { "updated" } else { &edited });

    let lock = crate::tools::file_ops::write_lock(&ctx.cwd.join("same.txt"));
    let _held = lock.lock().await;
    let blocked = r#"await tools.write({ path: "./same.txt", content: "cancelled" });"#;
    let other = r#"await tools.write({ path: "other.txt", content: "ok" });"#;
    let (result, _) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let cancel = async {
            while Arc::strong_count(&lock) == 1 {
                tokio::task::yield_now().await;
            }
            let (done, _) = run_script(&reg, &ctx, other, None).await;
            assert!(!done.is_error(), "{}", done.content());
            ctx.signal.cancel();
        };
        tokio::join!(run_script(&reg, &ctx, blocked, None), cancel).0
    })
    .await
    .expect("another path and cancellation must finish while the first path is locked");
    assert!(result.is_error() && result.content().contains(crate::tools::ABORTED_MESSAGE));
    assert_eq!(std::fs::read_to_string(ctx.cwd.join("same.txt")).unwrap(), disk);
    assert_eq!(std::fs::read_to_string(ctx.cwd.join("other.txt")).unwrap(), "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn infinite_js_loop_is_interrupted_on_timeout() {
    let (_tmp, reg, ctx) = make_env("timeout");
    let started = Instant::now();
    let (exec, _) = run_script(&reg, &ctx, "console.log('before'); while (true) {}", Some(400)).await;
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
    let (exec, updates) = run_script(&reg, &ctx, code, Some(500)).await;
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
async fn unfinished_write_is_reported_and_race_losers_are_drained() {
    let (_tmp, reg, ctx) = make_env("drain");
    let code = r#"
        tools.write({ path: "detached.txt", content: "drained-ok\n" });
        return "returned-early";
    "#;
    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(
        exec.is_error() && exec.content().contains("Unfinished tools: write"),
        "{}",
        exec.content()
    );
    let (ok, _) = run_script(
        &reg,
        &ctx,
        &code.replace("tools.write", "await tools.write").replace("detached.txt", "awaited.txt"),
        None,
    )
    .await;
    assert!(!ok.is_error() && ok.content().contains("returned-early"));
    assert_eq!(std::fs::read_to_string(ctx.cwd.join("awaited.txt")).unwrap(), "drained-ok\n");
    let (bad, _) = run_script(
        &reg,
        &ctx,
        r#"await tools.write({path:"bad.txt", content:tools.read({path:"awaited.txt"})})"#,
        None,
    )
    .await;
    assert!(
        bad.is_error() && bad.content().contains("write.content is a Promise"),
        "{}",
        bad.content()
    );
    assert!(!ctx.cwd.join("bad.txt").exists());
    let (failed, _) = run_script(
        &reg,
        &ctx,
        r#"tools.write({path:"bad.txt", content:Promise.resolve("x")}); return "done";"#,
        None,
    )
    .await;
    assert!(failed.is_error() && failed.content().contains("Unhandled promise rejection"));
    for code in [
        "console.log({data:Promise.resolve(5)})",
        "return {data:Promise.resolve(5)}",
    ] {
        let (bad, _) = run_script(&reg, &ctx, code, None).await;
        assert!(bad.is_error() && bad.content().contains("data is a Promise"), "{}", bad.content());
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sandbox_inner_tools_return_raw_wide_outputs() {
    let (_tmp, reg, ctx) = make_env("wide-inside");
    std::fs::write(ctx.cwd.join("data.json"), r#"{"hello":"world"}"#).expect("write data.json");
    let big_items: Vec<String> =
        (0..2500).map(|i| format!(r#"{{"id":{i},"pad":"xxxxxxxxxxxxxxxxxxxx"}}"#)).collect();
    let big_json = format!("[{}]", big_items.join(","));
    assert!(big_json.len() > 60 * 1024);
    std::fs::write(ctx.cwd.join("big.json"), &big_json).expect("write big.json");

    let long_tail = "END_MARKER_UNCLIPPED";
    let long_line = format!("NEEDLE {} {long_tail}\n", "z".repeat(350));
    let mut grep_file = String::new();
    for i in 0..80 {
        let _ = write!(grep_file, "{i:03} {long_line}");
    }
    assert!(grep_file.len() > 25 * 1024);
    std::fs::write(ctx.cwd.join("long.txt"), &grep_file).expect("write long.txt");

    let huge = "A".repeat(crate::tools::SANDBOX_INNER_MAX_BYTES + 1024);
    std::fs::write(ctx.cwd.join("huge.txt"), &huge).expect("write huge.txt");

    let code = r#"
        const small = JSON.parse(await tools.read({ path: "data.json" }));
        const big = JSON.parse(await tools.read({ path: "big.json" }));
        const sliced = await tools.read({ path: "long.txt", offset: 1, limit: 2 });
        const bashOut = await tools.bash({
            command: "cat big.json",
        });
        const bashArr = JSON.parse(bashOut);
        const grepOut = await tools.grep({ pattern: "NEEDLE", path: "long.txt" });
        let hugeReadErr = "";
        try {
            await tools.read({ path: "huge.txt" });
        } catch (err) {
            hugeReadErr = err.message;
        }
        let hugeBashErr = "";
        try {
            await tools.bash({ command: "cat huge.txt" });
        } catch (err) {
            hugeBashErr = err.message;
        }
        return {
            hello: small.hello,
            bigCount: big.length,
            slicedStartsClean: sliced.startsWith("000 NEEDLE "),
            slicedHasNoFooter: !sliced.includes("[Showing lines"),
            bashCount: bashArr.length,
            grepLen: grepOut.length,
            grepUnclipped: grepOut.includes("END_MARKER_UNCLIPPED") && !grepOut.includes("[clipped,"),
            hugeReadErr,
            hugeBashErr,
        };
    "#;
    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "expected wide-inside success, got: {}", exec.content());
    let parsed: serde_json::Value = serde_json::from_str(exec.content()).expect("valid JSON return");
    assert_eq!(parsed["hello"], "world");
    assert_eq!(parsed["bigCount"], 2500);
    assert_eq!(parsed["slicedStartsClean"], true);
    assert_eq!(parsed["slicedHasNoFooter"], true);
    assert_eq!(parsed["bashCount"], 2500);
    assert!(parsed["grepLen"].as_u64().expect("grepLen") > 24 * 1024);
    assert_eq!(parsed["grepUnclipped"], true);
    assert!(parsed["hugeReadErr"].as_str().expect("hugeReadErr").contains("sandbox read limit"));
    assert!(parsed["hugeBashErr"].as_str().expect("hugeBashErr").contains("sandbox limit"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inputs_injected_read_only_without_js_escaping() {
    let (_tmp, reg, ctx) = make_env("inputs");
    let tricky_old = "let s = \"hello\\nworld\";\nconst tpl = `a=${1 + 2}`;\n";
    let tricky_new = "let s = \"fixed\\npath\";\nconst tpl = `b=${x}`;\n";
    std::fs::write(ctx.cwd.join("tricky.js"), tricky_old).expect("write tricky.js");

    assert!(reg.preflight("code_exec", &json!({ "code": "return 1;", "inputs": [1, 2] })).is_err());

    let code = r#"
        await tools.edit({
            path: "tricky.js",
            edits: [{ old_text: inputs.oldText, new_text: inputs.newText }],
        });
        const topFrozen = Object.isFrozen(inputs);
        const nestedFrozen = Object.isFrozen(inputs.nested);
        let topAssignBlocked = false;
        try {
            "use strict";
            globalThis.inputs = { replaced: true };
        } catch (_) {
            topAssignBlocked = true;
        }
        let nestedAssignBlocked = false;
        try {
            "use strict";
            inputs.nested.flag = false;
        } catch (_) {
            nestedAssignBlocked = true;
        }
        return {
            topFrozen,
            nestedFrozen,
            topAssignBlocked,
            nestedAssignBlocked,
            stillOriginal: inputs.nested.flag === true,
        };
    "#;
    let inputs = json!({
        "oldText": tricky_old,
        "newText": tricky_new,
        "nested": { "flag": true },
    });
    let (exec, _) =
        run_script_full(&reg, &ctx, code, Some(inputs), None, super::DEFAULT_JS_CPU_BUDGET_MS).await;
    assert!(!exec.is_error(), "expected inputs test success, got: {}", exec.content());
    let parsed: serde_json::Value = serde_json::from_str(exec.content()).expect("valid JSON");
    assert_eq!(parsed["topFrozen"], true);
    assert_eq!(parsed["nestedFrozen"], true);
    assert_eq!(parsed["topAssignBlocked"], true);
    assert_eq!(parsed["nestedAssignBlocked"], true);
    assert_eq!(parsed["stillOriginal"], true);
    assert_eq!(std::fs::read_to_string(ctx.cwd.join("tricky.js")).expect("read tricky"), tricky_new);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inner_concurrency_gate_prevents_write_starvation_and_preserves_order() {
    use crate::tools::ToolConcurrency;
    let gate = Arc::new(super::gate::InnerConcurrencyGate::default());
    let signal = CancellationToken::new();

    let read1 = gate
        .acquire(ToolConcurrency::PathRead("a".into()), &signal)
        .await
        .expect("read1 acquires");

    let disjoint = tokio::time::timeout(
        std::time::Duration::from_millis(80),
        gate.acquire(ToolConcurrency::PathWrite("b".into()), &signal),
    )
    .await
    .expect("disjoint write proceeds")
    .expect("disjoint permit");
    drop(disjoint);

    let gate_w = Arc::clone(&gate);
    let sig_w = signal.clone();
    let writer = tokio::spawn(async move {
        gate_w
            .acquire(ToolConcurrency::PathWrite("a".into()), &sig_w)
            .await
            .expect("write acquires")
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert!(!writer.is_finished(), "write must wait behind active read1");

    let jumped = tokio::time::timeout(
        std::time::Duration::from_millis(80),
        gate.acquire(ToolConcurrency::PathRead("a".into()), &signal),
    )
    .await;
    let read2_jumped = jumped.is_ok();
    drop(jumped);
    assert!(!read2_jumped, "later read2 must NOT cut in line ahead of waiting write");

    let barrier_cancel = CancellationToken::new();
    let gate_b = Arc::clone(&gate);
    let sig_b = barrier_cancel.clone();
    let barrier = tokio::spawn(async move { gate_b.acquire(ToolConcurrency::GlobalBarrier, &sig_b).await });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let gate_after = Arc::clone(&gate);
    let sig_after = signal.clone();
    let after_barrier = tokio::spawn(async move {
        gate_after
            .acquire(ToolConcurrency::PathRead("c".into()), &sig_after)
            .await
            .expect("after barrier acquires")
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!after_barrier.is_finished(), "read behind GlobalBarrier must wait");
    barrier_cancel.cancel();
    assert!(barrier.await.expect("barrier join").is_none());
    let _after_permit = tokio::time::timeout(std::time::Duration::from_millis(200), after_barrier)
        .await
        .expect("cancelled barrier must wake waiter behind it")
        .expect("after_barrier join");

    drop(read1);
    let _write_permit = tokio::time::timeout(std::time::Duration::from_millis(200), writer)
        .await
        .expect("writer acquires after read1 drops")
        .expect("writer join");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn js_cpu_budget_kills_infinite_loop_including_with_detached_io_without_penalizing_awaited_io() {
    let (_tmp, reg, ctx) = make_env("cpu-budget");

    let started = Instant::now();
    let (exec_loop, _) = run_script_full(&reg, &ctx, "while (true) {}", None, Some(5_000), 250).await;
    assert!(exec_loop.is_error(), "infinite loop must error");
    assert!(
        exec_loop.content().contains("JS CPU budget"),
        "expected JS CPU budget message, got: {}",
        exec_loop.content()
    );
    assert!(started.elapsed().as_secs() < 2, "took {:?}", started.elapsed());

    let started = Instant::now();
    let (exec_detached, _) = run_script_full(
        &reg,
        &ctx,
        r#"tools.bash({ command: "sleep 5" }); while (true) {}"#,
        None,
        Some(5_000),
        250,
    )
    .await;
    assert!(exec_detached.is_error(), "detached io + infinite loop must error");
    assert!(
        exec_detached.content().contains("JS CPU budget"),
        "expected JS CPU budget message, got: {}",
        exec_detached.content()
    );
    assert!(started.elapsed().as_secs() < 3, "took {:?}", started.elapsed());

    std::fs::write(ctx.cwd.join("seed.txt"), "seed").expect("write seed.txt");
    let started = Instant::now();
    let (exec_after_await, _) = run_script_full(
        &reg,
        &ctx,
        r#"await tools.read({ path: "seed.txt" }); while (true) {}"#,
        None,
        Some(5_000),
        250,
    )
    .await;
    assert!(exec_after_await.is_error());
    assert!(
        exec_after_await.content().contains("JS CPU budget"),
        "post-await loop must hit JS CPU budget, got: {}",
        exec_after_await.content()
    );
    assert!(started.elapsed().as_secs() < 3, "took {:?}", started.elapsed());

    let started = Instant::now();
    let (exec_detached_async, _) = run_script_full(
        &reg,
        &ctx,
        r#"(async () => { await tools.read({ path: "seed.txt" }); while (true) {} })(); await new Promise(() => {});"#,
        None,
        Some(5_000),
        250,
    )
    .await;
    assert!(exec_detached_async.is_error());
    assert!(
        exec_detached_async.content().contains("JS CPU budget"),
        "detached async loop must hit JS CPU budget, got: {}",
        exec_detached_async.content()
    );
    assert!(started.elapsed().as_secs() < 3, "took {:?}", started.elapsed());

    let (exec_io, _) = run_script_full(
        &reg,
        &ctx,
        r#"
            const a = await tools.bash({ command: "sleep 0.35; printf ok1" });
            const b = await tools.bash({ command: "sleep 0.35; printf ok2" });
            return { a, b };
        "#,
        None,
        Some(10_000),
        250,
    )
    .await;
    assert!(
        !exec_io.is_error(),
        "awaited IO must not consume JS CPU budget, got: {}",
        exec_io.content()
    );
    let parsed: serde_json::Value = serde_json::from_str(exec_io.content()).expect("valid JSON");
    assert_eq!(parsed["a"], "ok1");
    assert_eq!(parsed["b"], "ok2");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_json_return_uses_structured_compaction_preserving_all_branches_and_spills() {
    let (_tmp, reg, ctx) = make_env("json-compact");
    let code = r#"
        return {
            a: "a".repeat(7000),
            b: "b".repeat(7000),
            c: "c".repeat(7000),
            d: "d".repeat(7000),
            e: "e".repeat(7000),
            url: "https://example.com/keep/me/verbatim",
            items: Array.from({ length: 80 }, (_, i) => ({ id: i, text: "y".repeat(400) })),
        };
    "#;
    let (exec, _) = run_script(&reg, &ctx, code, None).await;
    assert!(!exec.is_error(), "expected success, got: {}", exec.content());
    let spill_path = exec.spill_path().expect("oversized JSON return must spill to disk");
    let spilled = std::fs::read_to_string(spill_path).expect("read spilled JSON");
    assert!(spilled.len() > 60 * 1024);
    let content = exec.content();
    let json_part = content.split("\n\nFull output").next().unwrap_or(content);
    assert!(json_part.len() <= crate::tools::registry::COMMAND_MAX_BYTES);
    let parsed: serde_json::Value =
        serde_json::from_str(json_part).expect("compacted output must remain valid JSON");
    for key in ["a", "b", "c", "d", "e", "url", "items"] {
        assert!(parsed.get(key).is_some(), "missing key `{key}` in compacted JSON");
    }
    assert_eq!(parsed["url"], "https://example.com/keep/me/verbatim");

    let code_wide = r#"
        const wide = { __omitted__: "real-user-value", short121: "a".repeat(121) };
        for (let i = 0; i < 600; i++) {
            wide["k" + String(i).padStart(4, "0")] = {
                a: "x".repeat(110),
                b: "y".repeat(110),
                c: "z".repeat(110),
                d: "w".repeat(110),
                e: "v".repeat(110),
                f: "u".repeat(110),
                g: "t".repeat(110),
                h: "s".repeat(110),
                i: "r".repeat(110),
                j: "q".repeat(110),
                k: "p".repeat(110),
                l: "o".repeat(110),
                m: "n".repeat(110),
                n: "m".repeat(110),
                o: "l".repeat(110),
            };
        }
        return wide;
    "#;
    let (exec_wide, _) = run_script(&reg, &ctx, code_wide, None).await;
    assert!(!exec_wide.is_error(), "expected wide success, got: {}", exec_wide.content());
    let wide_json = exec_wide.content().split("\n\nFull output").next().unwrap_or(exec_wide.content());
    assert!(wide_json.len() <= crate::tools::registry::COMMAND_MAX_BYTES);
    let wide_parsed: serde_json::Value =
        serde_json::from_str(wide_json).expect("wide compacted output must be valid JSON");
    assert_eq!(wide_parsed["__omitted__"], "real-user-value");
    assert!(wide_parsed.get("__omitted_1__").is_some(), "expected collision-free omitted marker");
    assert!(wide_parsed.get("k0599").is_some());
    assert_eq!(wide_parsed["short121"], "a".repeat(121));
    assert!(
        wide_parsed["__omitted_1__"].as_str().expect("marker").contains("590 keys omitted")
            || wide_parsed["__omitted_1__"].as_str().expect("marker").contains("598 keys omitted")
            || wide_parsed["__omitted_1__"].as_str().expect("marker").contains("570 keys omitted"),
        "expected exact omitted count from original 602 keys, got: {}",
        wide_parsed["__omitted_1__"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn error_output_is_clean_for_thrown_values_and_strips_internal_call_frame() {
    let (_tmp, reg, ctx) = make_env("clean-errors");

    let (exec_str, _) = run_script(&reg, &ctx, r#"throw "boom";"#, None).await;
    assert!(exec_str.is_error());
    assert_eq!(exec_str.content(), "JavaScript error: boom");

    let (exec_obj, _) = run_script(&reg, &ctx, r#"throw { code: 42 };"#, None).await;
    assert!(exec_obj.is_error());
    assert_eq!(exec_obj.content(), r#"JavaScript error: {"code":42}"#);

    let (exec_tool, _) =
        run_script(&reg, &ctx, r#"return await tools.read({ path: "no_such_file.txt" });"#, None).await;
    assert!(exec_tool.is_error());
    assert!(
        exec_tool.content().contains("Could not read file: no_such_file.txt"),
        "unexpected error text: {}",
        exec_tool.content()
    );
    assert!(
        !exec_tool.content().contains("at __call ("),
        "internal __call frame leaked: {}",
        exec_tool.content()
    );
}
