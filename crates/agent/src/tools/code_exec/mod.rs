mod gate;
mod truncate;

use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use protocol::BuiltinToolName;
use rquickjs::function::Async;
use rquickjs::{
    AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Coerced, Ctx, FromJs, Function, Promise, Value,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use self::gate::InnerConcurrencyGate;
use self::truncate::{JsReturn, bound_code_exec_output};
use super::registry::{
    ABORTED_MESSAGE, COMMAND_MAX_BYTES, DispatchedTool, OutputBudget, SANDBOX_INNER_MAX_BYTES, ToolContext,
    ToolExecution, ToolRegistrySnapshot, error_result,
};
use crate::image::InputImage;

const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_JS_CPU_BUDGET_MS: u64 = 5_000;
const JS_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const JS_STACK_LIMIT_BYTES: usize = 1024 * 1024;
const MAX_INNER_TOOL_CALLS: usize = 64;
const MAX_CONSOLE_BYTES: usize = 256 * 1024;
const MAX_COLLECTED_IMAGES: usize = 16;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodeExecArgs {
    pub(crate) code: String,
    #[serde(default)]
    pub(crate) inputs: Option<serde_json::Value>,
    #[serde(default)]
    pub(crate) timeout_ms: Option<u64>,
}

#[derive(Debug)]
pub(crate) struct ValidatedCodeExecArgs {
    pub(crate) code: String,
    pub(crate) inputs_json: Option<String>,
    pub(crate) timeout_ms: Option<u64>,
}

impl CodeExecArgs {
    pub(crate) fn validate(self) -> Result<ValidatedCodeExecArgs, ToolExecution> {
        if self.code.trim().is_empty() {
            return Err(error_result("invalid tool arguments: code must not be empty"));
        }
        if self.timeout_ms == Some(0) {
            return Err(error_result("invalid tool arguments: timeout_ms must be at least 1"));
        }
        let inputs_json = match self.inputs {
            None => None,
            Some(value) => {
                if !value.is_object() {
                    return Err(error_result("invalid tool arguments: inputs must be a JSON object"));
                }
                let encoded = serde_json::to_string(&value)
                    .map_err(|err| error_result(format!("invalid tool arguments: {err}")))?;
                if encoded.len() > SANDBOX_INNER_MAX_BYTES {
                    return Err(error_result(format!(
                        "invalid tool arguments: inputs exceeds {} limit",
                        super::output::SizeDisplay(SANDBOX_INNER_MAX_BYTES as u64, "")
                    )));
                }
                Some(encoded)
            }
        };
        let timeout_ms = self.timeout_ms.map(|ms| ms.clamp(1, MAX_TIMEOUT_MS));
        Ok(ValidatedCodeExecArgs { code: self.code, inputs_json, timeout_ms })
    }
}

pub(crate) fn spec() -> model::ToolDefinition {
    let inner_mib = SANDBOX_INNER_MAX_BYTES / (1024 * 1024);
    let timeout_secs = DEFAULT_TIMEOUT_MS / 1000;
    model::ToolDefinition {
        name: BuiltinToolName::CodeExec.as_str().to_string(),
        description: format!(
            "Run async JavaScript in QuickJS for batching tool calls and processing results. No Node.js or fetch. `await tools.<name>(args)` returns raw text (up to {inner_mib} MiB) or throws. `read` omits line prefixes; `bash` waits unless `yield_time_ms` is set. Output via `return` or `console.log`. Default timeout: {timeout_secs}s. Max {MAX_INNER_TOOL_CALLS} calls."
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "code": { "type": "string", "description": "Async JS body" },
                "inputs": { "type": "object", "description": "Optional JSON object injected as read-only globalThis.inputs" },
                "timeout_ms": { "type": "integer" }
            },
            "required": ["code"]
        }),
    }
}

const INACTIVE_NS: u64 = u64::MAX;

struct JsCpuBudget {
    origin: Instant,
    limit_ns: u64,
    accumulated_ns: AtomicU64,
    active_since_ns: AtomicU64,
    exceeded: AtomicBool,
}

impl JsCpuBudget {
    fn new(limit_ms: u64) -> Self {
        Self {
            origin: Instant::now(),
            limit_ns: limit_ms.saturating_mul(1_000_000),
            accumulated_ns: AtomicU64::new(0),
            active_since_ns: AtomicU64::new(INACTIVE_NS),
            exceeded: AtomicBool::new(false),
        }
    }

    fn elapsed_since_origin_ns(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX - 1)
    }

    fn enter(&self) -> CpuSliceGuard<'_> {
        self.active_since_ns.store(self.elapsed_since_origin_ns(), Ordering::Relaxed);
        CpuSliceGuard { budget: self }
    }

    fn check_exceeded(&self) -> bool {
        if self.exceeded.load(Ordering::Relaxed) {
            return true;
        }
        let started = self.active_since_ns.load(Ordering::Relaxed);
        let active_ns = if started == INACTIVE_NS {
            0
        } else {
            self.elapsed_since_origin_ns().saturating_sub(started)
        };
        let used_ns = self.accumulated_ns.load(Ordering::Relaxed).saturating_add(active_ns);
        if used_ns >= self.limit_ns {
            self.exceeded.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    fn is_exceeded(&self) -> bool {
        self.exceeded.load(Ordering::Relaxed)
    }
}

struct CpuSliceGuard<'a> {
    budget: &'a JsCpuBudget,
}

impl Drop for CpuSliceGuard<'_> {
    fn drop(&mut self) {
        let started = self.budget.active_since_ns.swap(INACTIVE_NS, Ordering::Relaxed);
        if started != INACTIVE_NS {
            let elapsed_ns = self.budget.elapsed_since_origin_ns().saturating_sub(started);
            let total = self
                .budget
                .accumulated_ns
                .fetch_add(elapsed_ns, Ordering::Relaxed)
                .saturating_add(elapsed_ns);
            if total >= self.budget.limit_ns {
                self.budget.exceeded.store(true, Ordering::Relaxed);
            }
        }
    }
}

struct BudgetedFuture<'a, F> {
    inner: Pin<Box<F>>,
    budget: &'a JsCpuBudget,
    cancel: CancellationToken,
}

impl<F: Future> Future for BudgetedFuture<'_, F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let _slice = self.budget.enter();
        let poll = self.inner.as_mut().poll(cx);
        drop(_slice);
        if self.budget.is_exceeded() {
            self.cancel.cancel();
        }
        poll
    }
}

#[derive(Default)]
struct ConsoleBuffer {
    text: String,
    truncated: bool,
}

impl ConsoleBuffer {
    fn push(&mut self, level: &str, message: &str) -> bool {
        if self.truncated {
            return false;
        }
        let prefix = match level {
            "warn" => "[warn] ",
            "error" => "[error] ",
            _ => "",
        };
        let extra = usize::from(!self.text.is_empty()) + prefix.len() + message.len();
        if self.text.len() + extra > MAX_CONSOLE_BYTES {
            self.truncated = true;
            self.text.push_str("\n[console output truncated]");
            return false;
        }
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(prefix);
        self.text.push_str(message);
        true
    }
}

struct InnerTaskGuard {
    state: Arc<BridgeState>,
}

impl Drop for InnerTaskGuard {
    fn drop(&mut self) {
        if self.state.active_tasks.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.state.tasks_drained.notify_waiters();
        }
    }
}

struct BridgeState {
    registry: Arc<ToolRegistrySnapshot>,
    context: ToolContext,
    gate: Arc<InnerConcurrencyGate>,
    call_count: AtomicUsize,
    active_tasks: AtomicUsize,
    tasks_drained: Notify,
    console: Mutex<ConsoleBuffer>,
    images: Mutex<Vec<InputImage>>,
    invalidate_prefix: AtomicBool,
    progress: mpsc::Sender<String>,
}

impl BridgeState {
    fn begin_inner_task(self: &Arc<Self>) -> InnerTaskGuard {
        self.active_tasks.fetch_add(1, Ordering::AcqRel);
        InnerTaskGuard { state: Arc::clone(self) }
    }

    async fn wait_for_inner_tasks(&self) {
        loop {
            let notified = self.tasks_drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.active_tasks.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }

    fn emit_progress(&self, line: String) {
        let _ = self.progress.try_send(line);
    }

    fn record_log(&self, level: &str, message: &str) {
        if self.console.lock().expect("console mutex poisoned").push(level, message) {
            let summary = truncate_preview(message, 120);
            self.emit_progress(format!("[log] {summary}"));
        }
    }

    fn take_console(&self) -> String {
        std::mem::take(&mut self.console.lock().expect("console mutex poisoned").text)
    }

    fn take_images(&self) -> Vec<InputImage> {
        std::mem::take(&mut *self.images.lock().expect("images mutex poisoned"))
    }
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let first_line = text.lines().next().unwrap_or("").trim();
    let mut chars = first_line.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

/// Encodes a host tool reply with a 1-byte status prefix (`'1'` = ok, `'0'` = error) instead of
/// JSON-escaping and `JSON.parse`-ing multi-megabyte tool payloads across the QuickJS bridge.
fn encode_tool_reply(ok: bool, content: &str) -> String {
    let mut out = String::with_capacity(1 + content.len());
    out.push(if ok { '1' } else { '0' });
    out.push_str(content);
    out
}

async fn invoke_inner_tool(state: Arc<BridgeState>, name: String, args_json: String) -> String {
    if state.context.signal.is_cancelled() {
        return encode_tool_reply(false, ABORTED_MESSAGE);
    }
    let call_index = state.call_count.fetch_add(1, Ordering::Relaxed) + 1;
    if call_index > MAX_INNER_TOOL_CALLS {
        return encode_tool_reply(
            false,
            &format!("code_exec tool call limit ({MAX_INNER_TOOL_CALLS}) exceeded"),
        );
    }
    let args_value: serde_json::Value = match serde_json::from_str(&args_json) {
        Ok(value) => value,
        Err(error) => return encode_tool_reply(false, &format!("invalid tool arguments JSON: {error}")),
    };
    let worker = match state.registry.preflight(&name, &args_value) {
        Ok(DispatchedTool::Worker(worker)) => worker,
        Ok(DispatchedTool::Control(_) | DispatchedTool::Collaboration(..)) => {
            return encode_tool_reply(false, &format!("tool '{name}' cannot be called inside code_exec"));
        }
        Err(error) => return encode_tool_reply(false, error.content()),
    };
    let concurrency = worker.concurrency(&state.context.cwd);
    let Some(_permit) = state.gate.acquire(concurrency, &state.context.signal).await else {
        return encode_tool_reply(false, ABORTED_MESSAGE);
    };
    state.emit_progress(format!("[call #{call_index}] {name}({})", truncate_preview(&args_json, 80)));
    let started = Instant::now();
    let mut execution = Box::pin(worker.execute(state.context.clone(), |_| async {})).await;
    let elapsed_ms = app_core::duration_millis(started.elapsed());
    let is_error = execution.is_error();
    if execution.should_invalidate_prefix() {
        state.invalidate_prefix.store(true, Ordering::Release);
    }
    let status = if is_error { "err" } else { "done" };
    state.emit_progress(format!("[{status} #{call_index}] {name} ({elapsed_ms}ms)"));
    let extra_images = execution.take_images();
    if !extra_images.is_empty() {
        let mut stored = state.images.lock().expect("images mutex poisoned");
        for image in extra_images {
            if stored.len() >= MAX_COLLECTED_IMAGES {
                break;
            }
            stored.push(image);
        }
    }
    encode_tool_reply(!is_error, execution.content())
}

fn build_bootstrap_script(tool_names: &[&str]) -> String {
    let mut script = String::from(
        r#"
((__log, __invoke_tool, raw) => {
globalThis.console = Object.freeze({
  log: (...args) => __log("log", __fmt(args)),
  info: (...args) => __log("log", __fmt(args)),
  warn: (...args) => __log("warn", __fmt(args)),
  error: (...args) => __log("error", __fmt(args)),
});
class MissingAwait extends TypeError {}
function stringify(value, source) {
  return JSON.stringify(value, (key, item) => {
    if (item instanceof Promise) {
      throw new MissingAwait(source + (key ? "." + key : "") + " is a Promise. Await it first.");
    }
    return item;
  });
}
function display(value, source) {
  if (typeof value === "string") return value;
  try { return stringify(value, source); } catch (err) {
    if (err instanceof MissingAwait) throw err;
    return String(value);
  }
}
function __fmt(args) {
  return args.map(arg => display(arg, "console")).join(" ");
}
{
  const stack = [raw];
  while (stack.length > 0) {
    const val = stack.pop();
    if (val && typeof val === "object" && !Object.isFrozen(val)) {
      Object.freeze(val);
      for (const key of Object.keys(val)) stack.push(val[key]);
    }
  }
  Object.defineProperty(globalThis, "inputs", {
    value: raw,
    writable: false,
    configurable: false,
    enumerable: true,
  });
}
const pending = new Set();
async function __call(name, args = {}) {
  const payload = stringify(args, name);
  const call = { name };
  pending.add(call);
  try {
    const raw = await __invoke_tool(name, payload);
    const content = raw.slice(1);
    if (raw.charCodeAt(0) !== 49) throw new Error(content);
    return content;
  } finally {
    pending.delete(call);
  }
}
globalThis.tools = Object.freeze({
"#,
    );
    for &name in tool_names {
        let _ = writeln!(script, "  {name}: (args) => __call({name:?}, args),");
    }
    script.push_str(
        r#"});
return value => {
  const result = value === undefined ? undefined : (display(value, "return") ?? String(value));
  if (!pending.size) return result;
  const names = [...new Set(Array.from(pending, call => call.name))];
  const message = "Unfinished tools: " + names.join(", ") + ". Await calls before returning. Verify side effects before retrying.";
  if (names.includes("write") || names.includes("edit")) throw new Error(message);
  __log("warn", message);
  return result;
};
})"#,
    );
    script
}

fn format_caught_error<'js>(ctx: &Ctx<'js>, err: CaughtError<'js>) -> String {
    match err {
        CaughtError::Exception(exc) => {
            let msg = exc.message().unwrap_or_else(|| exc.to_string());
            let stack = exc.stack().map(|raw| {
                raw.lines()
                    .filter(|line| !line.trim_start().starts_with("at __call ("))
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            match stack {
                Some(stack) if !stack.trim().is_empty() => format!("{msg}\n{stack}"),
                _ => msg,
            }
        }
        CaughtError::Value(val) => val
            .as_string()
            .and_then(|s| s.to_string().ok())
            .or_else(|| ctx.json_stringify(val.clone()).ok().flatten()?.to_string().ok())
            .or_else(|| Coerced::<String>::from_js(ctx, val).ok().map(|s| s.0))
            .unwrap_or_else(|| "undefined".to_string()),
        CaughtError::Error(err) => err.to_string(),
    }
}

async fn run_js_sandbox(
    code: String,
    inputs_json: Option<String>,
    tool_names: Vec<&'static str>,
    state: Arc<BridgeState>,
    interrupted: Arc<AtomicBool>,
    cpu_budget: Arc<JsCpuBudget>,
    tokio_handle: tokio::runtime::Handle,
) -> Result<Option<JsReturn>, String> {
    let runtime =
        AsyncRuntime::new().map_err(|err| format!("Failed to initialize QuickJS runtime: {err}"))?;
    runtime.set_memory_limit(JS_MEMORY_LIMIT_BYTES).await;
    runtime.set_max_stack_size(JS_STACK_LIMIT_BYTES).await;
    // A detached call may already have failed and left the pending set before the script returns.
    let unhandled = Arc::new(AtomicUsize::new(0));
    let rejections = Arc::clone(&unhandled);
    runtime
        .set_host_promise_rejection_tracker(Some(Box::new(move |_, _, _, handled| {
            if handled {
                rejections.fetch_sub(1, Ordering::Relaxed);
            } else {
                rejections.fetch_add(1, Ordering::Relaxed);
            }
        })))
        .await;
    let interrupt_budget = Arc::clone(&cpu_budget);
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            interrupted.load(Ordering::Relaxed) || interrupt_budget.check_exceeded()
        })))
        .await;

    let context = AsyncContext::full(&runtime)
        .await
        .map_err(|err| format!("Failed to initialize QuickJS context: {err}"))?;

    let bootstrap = build_bootstrap_script(&tool_names);
    let wrapped = format!("(async () => {{{code}\n}})()");
    let cancel = state.context.signal.clone();

    let eval_fut = context.async_with(async |ctx| -> Result<Option<JsReturn>, String> {
        let log_state = Arc::clone(&state);
        let log_fn = Function::new(ctx.clone(), move |level: String, message: String| {
            log_state.record_log(&level, &message);
        })
        .catch(&ctx)
        .map_err(|err| format_caught_error(&ctx, err))?;

        let invoke_state = Arc::clone(&state);
        let invoke_handle = tokio_handle.clone();
        let invoke_fn = Function::new(
            ctx.clone(),
            Async(move |name: String, args_json: String| {
                let bridge = Arc::clone(&invoke_state);
                let handle = invoke_handle.clone();
                async move {
                    let guard = bridge.begin_inner_task();
                    let task = handle.spawn(async move {
                        let _guard = guard;
                        invoke_inner_tool(bridge, name, args_json).await
                    });
                    match task.await {
                        Ok(reply) => reply,
                        Err(join_err) => {
                            encode_tool_reply(false, &format!("inner tool task failed: {join_err}"))
                        }
                    }
                }
            }),
        )
        .catch(&ctx)
        .map_err(|err| format_caught_error(&ctx, err))?;
        let install: Function<'_> =
            ctx.eval(bootstrap).catch(&ctx).map_err(|err| format_caught_error(&ctx, err))?;
        let raw_inputs = inputs_json.as_deref().unwrap_or("{}");
        let parsed: Value<'_> =
            ctx.json_parse(raw_inputs).catch(&ctx).map_err(|err| format_caught_error(&ctx, err))?;
        let finish: Function<'_> = install
            .call((log_fn, invoke_fn, parsed))
            .catch(&ctx)
            .map_err(|err| format_caught_error(&ctx, err))?;
        if cancel.is_cancelled() {
            return Err(ABORTED_MESSAGE.to_string());
        }
        let promise: Promise<'_> =
            ctx.eval(wrapped).catch(&ctx).map_err(|err| format_caught_error(&ctx, err))?;
        let value: Value<'_> = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ABORTED_MESSAGE.to_string()),
            settled = promise.into_future() => settled.catch(&ctx).map_err(|err| format_caught_error(&ctx, err))?,
        };
        let structured = value.is_object() || value.is_array();
        let returned: Option<String> = finish.call((value,)).catch(&ctx).map_err(|err| format_caught_error(&ctx, err))?;
        if unhandled.load(Ordering::Relaxed) > 0 {
            return Err("Unhandled promise rejection. Await tool calls and handle errors before returning.".into());
        }
        Ok(returned.map(if structured { JsReturn::Json } else { JsReturn::Text }))
    });
    let eval_result = BudgetedFuture {
        inner: Box::pin(eval_fut),
        budget: cpu_budget.as_ref(),
        cancel: state.context.signal.clone(),
    }
    .await;

    match eval_result {
        Ok(inner) => inner,
        Err(job_error) => Err(format!("JavaScript job error: {job_error}")),
    }
}

fn spawn_js_sandbox(
    code: String,
    inputs_json: Option<String>,
    tool_names: Vec<&'static str>,
    state: Arc<BridgeState>,
    interrupted: Arc<AtomicBool>,
    cpu_budget: Arc<JsCpuBudget>,
) -> tokio::task::JoinHandle<Result<Option<JsReturn>, String>> {
    let tokio_handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let local_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("Failed to start QuickJS worker runtime: {err}"))?;
        local_rt.block_on(run_js_sandbox(
            code,
            inputs_json,
            tool_names,
            state,
            interrupted,
            cpu_budget,
            tokio_handle,
        ))
    })
}

pub(super) async fn execute<F: Future<Output = ()> + Send>(
    args: ValidatedCodeExecArgs,
    registry: Arc<ToolRegistrySnapshot>,
    context: ToolContext,
    on_update: impl FnMut(String) -> F + Send,
) -> ToolExecution {
    execute_with_cpu_budget(args, registry, context, DEFAULT_JS_CPU_BUDGET_MS, on_update).await
}

async fn execute_with_cpu_budget<F: Future<Output = ()> + Send>(
    args: ValidatedCodeExecArgs,
    registry: Arc<ToolRegistrySnapshot>,
    context: ToolContext,
    js_cpu_budget_ms: u64,
    mut on_update: impl FnMut(String) -> F + Send,
) -> ToolExecution {
    if context.signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let timeout_ms = args.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let inner_signal = context.signal.child_token();
    let interrupted = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    let cpu_budget = Arc::new(JsCpuBudget::new(js_cpu_budget_ms));

    let watchdog = {
        let cancel = inner_signal.clone();
        let interrupted = Arc::clone(&interrupted);
        let timed_out = Arc::clone(&timed_out);
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {
                    interrupted.store(true, Ordering::Relaxed);
                }
                () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                    timed_out.store(true, Ordering::Relaxed);
                    interrupted.store(true, Ordering::Relaxed);
                    cancel.cancel();
                }
            }
        })
    };

    let tool_names = registry.enabled_tool_names();
    let output_directory = context.output_directory.clone();
    let outer_signal = context.signal.clone();
    let mut inner_context = context;
    inner_context.signal = inner_signal.clone();
    inner_context.output_budget = OutputBudget::Sandbox { max_bytes: SANDBOX_INNER_MAX_BYTES };

    let (progress_tx, mut progress_rx) = mpsc::channel::<String>(64);
    let state = Arc::new(BridgeState {
        registry,
        context: inner_context,
        gate: Arc::new(InnerConcurrencyGate::default()),
        call_count: AtomicUsize::new(0),
        active_tasks: AtomicUsize::new(0),
        tasks_drained: Notify::new(),
        console: Mutex::new(ConsoleBuffer::default()),
        images: Mutex::new(Vec::new()),
        invalidate_prefix: AtomicBool::new(false),
        progress: progress_tx,
    });

    let mut sandbox_handle = spawn_js_sandbox(
        args.code,
        args.inputs_json,
        tool_names,
        Arc::clone(&state),
        Arc::clone(&interrupted),
        Arc::clone(&cpu_budget),
    );
    let mut live_log = String::new();
    let mut batch = Vec::new();
    let run_result = loop {
        // A fast sandbox can finish before we poll its first progress message.
        let completed = tokio::select! {
            biased;
            joined = &mut sandbox_handle => {
                watchdog.abort();
                inner_signal.cancel();
                if !progress_rx.is_closed() {
                    progress_rx.close();
                    while let Ok(line) = progress_rx.try_recv() {
                        batch.push(line);
                    }
                }
                Some(joined)
            }
            _ = progress_rx.recv_many(&mut batch, progress_rx.max_capacity()), if !progress_rx.is_closed() && !outer_signal.is_cancelled() => None,
        };
        if !batch.is_empty() && !outer_signal.is_cancelled() {
            for line in batch.drain(..) {
                if !live_log.is_empty() {
                    live_log.push('\n');
                }
                if live_log.len() + line.len() > COMMAND_MAX_BYTES {
                    live_log.push_str("[live log truncated]");
                    progress_rx.close();
                    break;
                }
                live_log.push_str(&line);
            }
            on_update(live_log.clone()).await;
        }
        if let Some(joined) = completed {
            break match joined {
                Ok(result) => result,
                Err(join_err) => Err(format!("QuickJS sandbox task failed: {join_err}")),
            };
        }
    };
    state.wait_for_inner_tasks().await;

    let console = state.take_console();
    let images = state.take_images();
    let invalidate_prefix = state.invalidate_prefix.load(Ordering::Acquire);

    if outer_signal.is_cancelled() {
        let mut execution = error_result(ABORTED_MESSAGE);
        if invalidate_prefix {
            execution.mark_invalidate_prefix();
        }
        return execution;
    }

    let (returned, is_error) = if cpu_budget.is_exceeded() {
        let msg = format!("[code_exec exceeded JS CPU budget ({js_cpu_budget_ms}ms)]");
        (Some(JsReturn::Text(msg)), true)
    } else if timed_out.load(Ordering::Relaxed) {
        let msg = format!("[code_exec timed out after {timeout_ms}ms]");
        (Some(JsReturn::Text(msg)), true)
    } else {
        match run_result {
            Ok(returned) => (returned, false),
            Err(err) => (Some(JsReturn::Text(format!("JavaScript error: {err}"))), true),
        }
    };

    let bounded =
        tokio::task::spawn_blocking(move || bound_code_exec_output(&console, returned, &output_directory))
            .await
            .expect("code_exec output bounding completes while the runtime is running");

    let mut execution = if is_error {
        ToolExecution::error(bounded.content)
    } else {
        ToolExecution::text(bounded.content)
    };
    execution.set_spill_path(bounded.spill_path);
    for image in images {
        execution.push_image(image);
    }
    if invalidate_prefix {
        execution.mark_invalidate_prefix();
    }
    execution
}

#[cfg(test)]
mod tests;
