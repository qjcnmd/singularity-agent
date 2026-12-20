use std::fmt::Write as _;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

use super::registry::{
    ABORTED_MESSAGE, COMMAND_MAX_BYTES, DispatchedTool, ToolConcurrency, ToolContext, ToolExecution,
    ToolRegistrySnapshot, error_result,
};
use crate::image::InputImage;

const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
const JS_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const JS_STACK_LIMIT_BYTES: usize = 1024 * 1024;
const MAX_INNER_TOOL_CALLS: usize = 64;
const MAX_INNER_PARALLEL_TOOLS: usize = 8;
const MAX_CONSOLE_BYTES: usize = 256 * 1024;
const MAX_COLLECTED_IMAGES: usize = 16;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodeExecArgs {
    pub(crate) code: String,
    #[serde(default)]
    pub(crate) timeout_ms: Option<u64>,
}

impl CodeExecArgs {
    pub(crate) fn validate(self) -> Result<Self, ToolExecution> {
        if self.code.trim().is_empty() {
            return Err(error_result("invalid tool arguments: code must not be empty"));
        }
        if self.timeout_ms == Some(0) {
            return Err(error_result("invalid tool arguments: timeout_ms must be at least 1"));
        }
        let timeout_ms = self.timeout_ms.map(|ms| ms.clamp(1, MAX_TIMEOUT_MS));
        Ok(Self { code: self.code, timeout_ms })
    }
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::CodeExec.as_str().to_string(),
        description: format!(
            "Run async JavaScript in a QuickJS sandbox to orchestrate tools with custom serial (`await`), parallel (`Promise.all`), loops, and local filtering. Enabled tools are async functions on `tools` (e.g. `await tools.read({{path}})`, `await Promise.all([tools.grep(...), tools.glob(...)])`) using the same JSON arguments as their direct schemas; each resolves to text or rejects on error. Use `console.log(...)` or `return` for the final output (default timeout {DEFAULT_TIMEOUT_MS}ms, max {MAX_INNER_TOOL_CALLS} tool calls)."
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "Async JavaScript body (supports await, Promise.all, tools.<name>(args), console.log, return)"
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TIMEOUT_MS,
                    "default": DEFAULT_TIMEOUT_MS,
                    "description": "Timeout in ms"
                }
            },
            "required": ["code"],
            "additionalProperties": false
        }),
    }
}

struct InnerConcurrencyGate {
    in_flight: Mutex<Vec<(usize, ToolConcurrency)>>,
    next_id: AtomicUsize,
    notify: Notify,
}

impl Default for InnerConcurrencyGate {
    fn default() -> Self {
        Self {
            in_flight: Mutex::new(Vec::new()),
            next_id: AtomicUsize::new(1),
            notify: Notify::new(),
        }
    }
}

struct InnerPermit {
    gate: Arc<InnerConcurrencyGate>,
    id: usize,
}

impl Drop for InnerPermit {
    fn drop(&mut self) {
        let mut active = self.gate.in_flight.lock().expect("inner concurrency gate lock poisoned");
        active.retain(|(entry_id, _)| *entry_id != self.id);
        drop(active);
        self.gate.notify.notify_waiters();
    }
}

impl InnerConcurrencyGate {
    async fn acquire(
        self: &Arc<Self>,
        concurrency: ToolConcurrency,
        signal: &CancellationToken,
    ) -> Option<InnerPermit> {
        loop {
            if signal.is_cancelled() {
                return None;
            }
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut active = self.in_flight.lock().expect("inner concurrency gate lock poisoned");
                if active.len() < MAX_INNER_PARALLEL_TOOLS
                    && active.iter().all(|(_, existing)| existing.is_compatible_with(&concurrency))
                {
                    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                    active.push((id, concurrency));
                    return Some(InnerPermit { gate: Arc::clone(self), id });
                }
            }
            tokio::select! {
                () = signal.cancelled() => return None,
                () = notified => {}
            }
        }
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

fn encode_tool_reply(ok: bool, content: &str) -> String {
    serde_json::to_string(&json!({ "ok": ok, "content": content }))
        .expect("serializing code_exec bridge reply succeeds")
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
        Ok(DispatchedTool::Control(_)) => {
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
globalThis.console = Object.freeze({
  log: (...args) => __log("log", __fmt(args)),
  info: (...args) => __log("log", __fmt(args)),
  warn: (...args) => __log("warn", __fmt(args)),
  error: (...args) => __log("error", __fmt(args)),
});
function __fmt(args) {
  return args.map((arg) => {
    if (typeof arg === "string") return arg;
    try { return JSON.stringify(arg); } catch (_) { return String(arg); }
  }).join(" ");
}
async function __call(name, args) {
  const payload = JSON.stringify(args === undefined ? {} : args);
  const raw = await __invoke_tool(name, payload);
  const res = JSON.parse(raw);
  if (!res.ok) throw new Error(res.content);
  return res.content;
}
globalThis.tools = Object.freeze({
"#,
    );
    for &name in tool_names {
        let _ = writeln!(script, "  {name}: (args) => __call({name:?}, args),");
    }
    script.push_str("});\n");
    script
}

fn format_caught_error(err: CaughtError<'_>) -> String {
    match err {
        CaughtError::Exception(exc) => {
            let msg = exc.message().unwrap_or_else(|| exc.to_string());
            match exc.stack() {
                Some(stack) if !stack.trim().is_empty() => format!("{msg}\n{stack}"),
                _ => msg,
            }
        }
        CaughtError::Value(val) => format!("Thrown value: {val:?}"),
        CaughtError::Error(err) => err.to_string(),
    }
}

fn format_js_return<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Option<String> {
    if value.is_undefined() {
        return None;
    }
    if let Some(text) = value.as_string().and_then(|s| s.to_string().ok()) {
        return Some(text);
    }
    if let Ok(Some(json_str)) = ctx.json_stringify(value.clone())
        && let Ok(text) = json_str.to_string()
    {
        return Some(text);
    }
    Coerced::<String>::from_js(ctx, value).ok().map(|coerced| coerced.0)
}

async fn run_js_sandbox(
    code: String,
    tool_names: Vec<&'static str>,
    state: Arc<BridgeState>,
    interrupted: Arc<AtomicBool>,
    tokio_handle: tokio::runtime::Handle,
) -> Result<Option<String>, String> {
    let runtime =
        AsyncRuntime::new().map_err(|err| format!("Failed to initialize QuickJS runtime: {err}"))?;
    runtime.set_memory_limit(JS_MEMORY_LIMIT_BYTES).await;
    runtime.set_max_stack_size(JS_STACK_LIMIT_BYTES).await;
    runtime
        .set_interrupt_handler(Some(Box::new(move || interrupted.load(Ordering::Relaxed))))
        .await;

    let context = AsyncContext::full(&runtime)
        .await
        .map_err(|err| format!("Failed to initialize QuickJS context: {err}"))?;

    let bootstrap = build_bootstrap_script(&tool_names);
    let wrapped = format!("(async () => {{\n{code}\n}})()");
    let cancel = state.context.signal.clone();

    let eval_result = context
        .async_with(async |ctx| -> Result<Option<String>, String> {
            let globals = ctx.globals();
            let log_state = Arc::clone(&state);
            let log_fn = Function::new(ctx.clone(), move |level: String, message: String| {
                log_state.record_log(&level, &message);
            })
            .catch(&ctx)
            .map_err(format_caught_error)?;
            globals.set("__log", log_fn).catch(&ctx).map_err(format_caught_error)?;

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
            .map_err(format_caught_error)?;
            globals.set("__invoke_tool", invoke_fn).catch(&ctx).map_err(format_caught_error)?;

            ctx.eval::<(), _>(bootstrap).catch(&ctx).map_err(format_caught_error)?;
            if cancel.is_cancelled() {
                return Err(ABORTED_MESSAGE.to_string());
            }
            let promise: Promise<'_> = ctx.eval(wrapped).catch(&ctx).map_err(format_caught_error)?;
            let value: Value<'_> = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ABORTED_MESSAGE.to_string()),
                settled = promise.into_future() => settled.catch(&ctx).map_err(format_caught_error)?,
            };
            Ok(format_js_return(&ctx, value))
        })
        .await;

    match eval_result {
        Ok(inner) => inner,
        Err(job_error) => Err(format!("JavaScript job error: {job_error}")),
    }
}

fn spawn_js_sandbox(
    code: String,
    tool_names: Vec<&'static str>,
    state: Arc<BridgeState>,
    interrupted: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Result<Option<String>, String>> {
    let tokio_handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let local_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("Failed to start QuickJS worker runtime: {err}"))?;
        local_rt.block_on(run_js_sandbox(code, tool_names, state, interrupted, tokio_handle))
    })
}

fn assemble_output(console: &str, returned: Option<&str>) -> String {
    match (console.is_empty(), returned) {
        (true, None) => "(no output)".to_string(),
        (false, None) => console.to_string(),
        (true, Some(ret)) => ret.to_string(),
        (false, Some(ret)) => format!("{console}\n\n{ret}"),
    }
}

pub(super) async fn execute<F: Future<Output = ()> + Send>(
    args: CodeExecArgs,
    registry: Arc<ToolRegistrySnapshot>,
    context: ToolContext,
    mut on_update: impl FnMut(String) -> F + Send,
) -> ToolExecution {
    if context.signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let timeout_ms = args.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    let inner_signal = context.signal.child_token();
    let interrupted = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));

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

    let tool_names = registry.scriptable_tool_names();
    let output_directory = context.output_directory.clone();
    let outer_signal = context.signal.clone();
    let mut inner_context = context;
    inner_context.signal = inner_signal.clone();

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
        progress: progress_tx,
    });

    let mut sandbox_handle =
        spawn_js_sandbox(args.code, tool_names, Arc::clone(&state), Arc::clone(&interrupted));
    let mut live_log = String::new();
    let mut live_log_truncated = false;
    let run_result = loop {
        tokio::select! {
            joined = &mut sandbox_handle => {
                break match joined {
                    Ok(result) => result,
                    Err(join_err) => Err(format!("QuickJS sandbox task failed: {join_err}")),
                };
            }
            Some(line) = progress_rx.recv() => {
                if !live_log_truncated {
                    let extra = usize::from(!live_log.is_empty()) + line.len();
                    if live_log.len() + extra > COMMAND_MAX_BYTES {
                        live_log_truncated = true;
                        if !live_log.is_empty() {
                            live_log.push('\n');
                        }
                        live_log.push_str("[live log truncated]");
                    } else {
                        if !live_log.is_empty() {
                            live_log.push('\n');
                        }
                        live_log.push_str(&line);
                    }
                    on_update(live_log.clone()).await;
                }
            }
        }
    };
    inner_signal.cancel();
    watchdog.abort();
    state.wait_for_inner_tasks().await;

    let console = state.take_console();
    let images = state.take_images();

    if outer_signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }

    let (raw_output, is_error) = if timed_out.load(Ordering::Relaxed) {
        let msg = if console.is_empty() {
            format!("code_exec timed out after {timeout_ms}ms")
        } else {
            format!("{console}\n\n[code_exec timed out after {timeout_ms}ms]")
        };
        (msg, true)
    } else {
        match run_result {
            Ok(returned) => (assemble_output(&console, returned.as_deref()), false),
            Err(err) => {
                let msg = if console.is_empty() {
                    format!("JavaScript error: {err}")
                } else {
                    format!("{console}\n\nJavaScript error: {err}")
                };
                (msg, true)
            }
        }
    };

    let bounded = tokio::task::spawn_blocking(move || {
        super::output::format_head_tail_bounded(&raw_output, &output_directory)
    })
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
    execution
}

#[cfg(test)]
mod tests;
