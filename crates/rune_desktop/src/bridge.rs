use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use protocol::{
    AppBootstrap, ChangedFile, ContextModule, ImageUpload, McpServerInput, McpServerState,
    ModelCatalogResult, ModelSelection, ProviderApiProtocol, ProviderConfigurationInput, RpcError,
    SessionFileDiffResult, SessionReadResult, SessionRewindParams, SessionSearchHit, SessionStartParams,
    SessionStartResult, SessionTextParams, SkillCatalog, StreamEnvelope, StreamEvent, TextDocument,
    TurnEvent, UserQuestionAnswer, Workspace,
};
use rune::Waker;
use serde_json::Value;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub const STREAM_QUEUE_CAPACITY: usize = 4096;
pub const STREAM_CONTROL_RESERVE: usize = 1024;
const STREAM_TELEMETRY_LIMIT: usize = STREAM_QUEUE_CAPACITY - STREAM_CONTROL_RESERVE;

/// Explicit lifecycle phases enforcing `StopAccepting -> ServerShutdown -> DrainPump -> Done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownStage {
    Running,
    StopAccepting,
    ServerShutdown,
    DrainPump,
    Done,
}

#[derive(Debug)]
pub enum BridgeEvent {
    Stream(StreamEnvelope),
    Bootstrap(Result<AppBootstrap, RpcError>),
    WorkspaceAdded {
        root: String,
        result: Result<Workspace, RpcError>,
    },
    WorkspaceRemoved {
        root: String,
        result: Result<(), RpcError>,
    },
    SessionStarted {
        selection_request: u64,
        result: Result<SessionStartResult, RpcError>,
    },
    SessionRead {
        request_id: u64,
        session_id: String,
        result: Result<SessionReadResult, RpcError>,
    },
    SessionImageRead {
        session_id: String,
        image_id: String,
        result: Result<String, RpcError>,
    },
    SessionRenamed {
        session_id: String,
        result: Result<(), RpcError>,
    },
    SessionDeleted {
        session_id: String,
        result: Result<(), RpcError>,
    },
    SessionSubmitted {
        session_id: Option<String>,
        result: Result<(), RpcError>,
    },
    QuestionAnswered {
        session_id: String,
        item_id: String,
        result: Result<(), RpcError>,
    },
    SessionAborted {
        session_id: String,
        result: Result<(), RpcError>,
    },
    SessionCompacted {
        session_id: String,
        result: Result<(), RpcError>,
    },
    SessionSettingsUpdated {
        session_id: String,
        selection: ModelSelection,
        result: Result<(), RpcError>,
    },
    ChangedFilesLoaded {
        workspace_root: String,
        version: String,
        seq: u64,
        result: Result<Vec<ChangedFile>, RpcError>,
    },
    FileDiffLoaded {
        workspace_root: String,
        path: String,
        version: String,
        seq: u64,
        result: Result<SessionFileDiffResult, RpcError>,
    },
    SessionsSearched {
        query: String,
        result: Result<Vec<SessionSearchHit>, RpcError>,
    },
    BranchSwitched {
        session_id: String,
        result: Result<SessionReadResult, RpcError>,
    },
    SessionRewound {
        session_id: String,
        result: Result<SessionReadResult, RpcError>,
    },
    SessionContextInspected {
        session_id: String,
        result: Result<(), RpcError>,
    },
    ContextPreviewLoaded {
        workspace_root: String,
        result: Result<Vec<ContextModule>, RpcError>,
    },
    BackgroundTaskStopped {
        session_id: String,
        task_id: String,
        result: Result<(), RpcError>,
    },
    DraftSaved {
        session_key: String,
        result: Result<(), RpcError>,
    },
    DraftsRemoved {
        session_keys: Vec<String>,
        result: Result<(), RpcError>,
    },
    PrefsSaved {
        result: Result<(), RpcError>,
    },
    ModelsRead {
        result: Result<ModelCatalogResult, RpcError>,
    },
    ProviderSaved {
        provider_id: String,
        result: Result<ModelCatalogResult, RpcError>,
    },
    ProviderRemoved {
        provider_id: String,
        result: Result<ModelCatalogResult, RpcError>,
    },
    WebSearchSaved {
        result: Result<ModelCatalogResult, RpcError>,
    },
    ModelsDiscovered {
        provider_id: String,
        result: Result<Vec<String>, RpcError>,
    },
    McpListed {
        workspace_root: Option<String>,
        result: Result<Vec<McpServerState>, RpcError>,
    },
    McpSaved {
        workspace_root: Option<String>,
        result: Result<Vec<McpServerState>, RpcError>,
    },
    McpRemoved {
        workspace_root: Option<String>,
        result: Result<Vec<McpServerState>, RpcError>,
    },
    McpReconnected {
        workspace_root: Option<String>,
        server_id: String,
        result: Result<McpServerState, RpcError>,
    },
    SkillsListed {
        workspace_root: String,
        result: Result<SkillCatalog, RpcError>,
    },
    InstructionsRead {
        workspace_root: Option<String>,
        result: Result<TextDocument, RpcError>,
    },
    InstructionsSaved {
        workspace_root: Option<String>,
        result: Result<TextDocument, RpcError>,
    },
    TextFileRead {
        cwd: String,
        path: String,
        result: Result<TextDocument, RpcError>,
    },
    DirectoryPicked(Option<String>),
    FilesPicked(Vec<PathBuf>),
    AttachmentRead {
        path: PathBuf,
        result: Result<Option<ImageUpload>, String>,
    },
    LocalPathOpened {
        path: String,
        result: Result<(), String>,
    },
    LocalPathRevealed {
        path: String,
        result: Result<(), String>,
    },
    ImageDecoded {
        key: String,
        result: Result<(u32, u32, Vec<u8>), String>,
    },
}

#[derive(Default)]
struct QueueInner {
    rpc_events: VecDeque<BridgeEvent>,
    stream_events: VecDeque<StreamEnvelope>,
    dropped_telemetry: u64,
    dropped_control: u64,
}

#[derive(Clone)]
pub struct BridgeQueue {
    inner: Arc<Mutex<QueueInner>>,
    waker: Option<Waker>,
}

impl BridgeQueue {
    pub fn new(waker: Option<Waker>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(QueueInner::default())),
            waker,
        }
    }

    pub fn push_event(&self, event: BridgeEvent) {
        {
            let mut inner = self.inner.lock().expect("bridge queue lock poisoned");
            inner.rpc_events.push_back(event);
        }
        self.wake();
    }

    pub fn push_stream(&self, envelope: StreamEnvelope) -> bool {
        let accepted = {
            let mut inner = self.inner.lock().expect("bridge queue lock poisoned");
            let telemetry = is_high_frequency_frame(&envelope);
            if telemetry && inner.stream_events.len() >= STREAM_TELEMETRY_LIMIT {
                inner.dropped_telemetry += 1;
                if inner.dropped_telemetry == 1 || inner.dropped_telemetry.is_multiple_of(256) {
                    eprintln!(
                        "rune_desktop: dropped {} high-frequency stream frames (reserve active)",
                        inner.dropped_telemetry
                    );
                }
                false
            } else if inner.stream_events.len() >= STREAM_QUEUE_CAPACITY {
                inner.dropped_control += 1;
                eprintln!(
                    "rune_desktop: dropped stream frame at capacity {} (control drops: {})",
                    STREAM_QUEUE_CAPACITY, inner.dropped_control
                );
                false
            } else {
                inner.stream_events.push_back(envelope);
                true
            }
        };
        if accepted {
            self.wake();
        }
        accepted
    }

    pub fn drain(&self) -> Vec<BridgeEvent> {
        let mut inner = self.inner.lock().expect("bridge queue lock poisoned");
        let total = inner.rpc_events.len() + inner.stream_events.len();
        if total == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(total);
        out.extend(inner.rpc_events.drain(..));
        out.extend(inner.stream_events.drain(..).map(BridgeEvent::Stream));
        out
    }

    pub fn dropped_counts(&self) -> (u64, u64) {
        let inner = self.inner.lock().expect("bridge queue lock poisoned");
        (inner.dropped_telemetry, inner.dropped_control)
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker();
        }
    }
}

fn is_high_frequency_frame(envelope: &StreamEnvelope) -> bool {
    match &envelope.event {
        StreamEvent::TurnEvent { payload, .. } => {
            matches!(payload.event, TurnEvent::TextDelta { .. } | TurnEvent::ToolOutput { .. })
        }
        StreamEvent::BackgroundTaskUpdated { payload, .. } => payload.task.state.is_running(),
        _ => false,
    }
}

macro_rules! rpc_methods {
    ($(
        $method:ident($($arg:ident : $ty:ty),* $(,)?) -> $event:ident { $($field:ident),* $(,)? } => |$server:ident| $call:expr;
    )*) => {
        $(
            pub fn $method(&self, $($arg: $ty),*) {
                self.spawn_rpc(move |$server| async move {
                    let result = $call.await;
                    BridgeEvent::$event { $($field,)* result }
                });
            }
        )*
    };
}

struct LiveBackend {
    runtime: Runtime,
    server: Arc<app::EmbeddedServer>,
    pump: Mutex<Option<JoinHandle<()>>>,
}

/// Non-blocking typed facade over `app::EmbeddedServer` feeding the Rune render loop.
pub struct Bridge {
    backend: Option<LiveBackend>,
    queue: BridgeQueue,
    shutting_down: AtomicBool,
    shutdown_stage: Mutex<ShutdownStage>,
    next_request_id: AtomicU64,
}

impl Bridge {
    /// Connects to `SINGULARITY_HOME` (or `~/.singularity`) with zero fake-data fallback.
    ///
    /// # Errors
    ///
    /// Returns Tokio runtime, lock, directory, or SQLite initialization failures.
    pub fn start(interactive_ui: bool, waker: Option<Waker>) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|error| error.to_string())?;
        let mut server = {
            // Required so MCP initialization inside EmbeddedServer::start sees an active reactor.
            let _enter = runtime.enter();
            app::EmbeddedServer::start(interactive_ui)?
        };
        let events = server.take_events();
        let server = Arc::new(server);
        let queue = BridgeQueue::new(waker);
        let pump = events.map(|rx| spawn_event_pump(&runtime, rx, queue.clone()));
        Ok(Self {
            backend: Some(LiveBackend { runtime, server, pump: Mutex::new(pump) }),
            queue,
            shutting_down: AtomicBool::new(false),
            shutdown_stage: Mutex::new(ShutdownStage::Running),
            next_request_id: AtomicU64::new(1),
        })
    }

    /// Explicit offline bridge used only for UI/unit tests when requested.
    pub fn offline(waker: Option<Waker>) -> Self {
        Self {
            backend: None,
            queue: BridgeQueue::new(waker),
            shutting_down: AtomicBool::new(false),
            shutdown_stage: Mutex::new(ShutdownStage::Running),
            next_request_id: AtomicU64::new(1),
        }
    }

    /// Uses offline mode ONLY when `SINGULARITY_HOME` is unset AND `SINGULARITY_OFFLINE_FIXTURE=1`.
    /// If `SINGULARITY_HOME` is set (or offline flag is absent), errors are propagated directly.
    pub fn from_env(interactive_ui: bool, waker: Option<Waker>) -> Result<Self, String> {
        let home_set = std::env::var_os("SINGULARITY_HOME").is_some();
        let offline_requested = std::env::var("SINGULARITY_OFFLINE_FIXTURE").is_ok_and(|value| value == "1");
        if !home_set && offline_requested {
            Ok(Self::offline(waker))
        } else {
            Self::start(interactive_ui, waker)
        }
    }

    pub fn is_offline(&self) -> bool {
        self.backend.is_none()
    }

    pub fn shutdown_stage(&self) -> ShutdownStage {
        *self.shutdown_stage.lock().expect("bridge shutdown stage lock poisoned")
    }

    pub fn queue(&self) -> &BridgeQueue {
        &self.queue
    }

    /// Non-blocking drain of all completed RPC results and queued stream events.
    pub fn poll(&self) -> Vec<BridgeEvent> {
        self.queue.drain()
    }

    pub fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn set_focused_session(&self, session_id: Option<String>, focus_seq: Option<u64>) {
        if let Some(backend) = &self.backend
            && !self.shutting_down.load(Ordering::Acquire)
        {
            backend.server.set_focused_session(session_id, focus_seq);
        }
    }

    fn spawn_rpc<F, Fut>(&self, map_event: F)
    where
        F: FnOnce(Arc<app::EmbeddedServer>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = BridgeEvent> + Send + 'static,
    {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let Some(backend) = &self.backend else {
            return;
        };
        let server = Arc::clone(&backend.server);
        let queue = self.queue.clone();
        backend.runtime.spawn(async move {
            let event = map_event(server).await;
            queue.push_event(event);
        });
    }

    pub fn bootstrap(&self) {
        self.spawn_rpc(|s| async move { BridgeEvent::Bootstrap(s.bootstrap().await) });
    }

    pub fn add_workspace(&self, root: String) {
        self.spawn_rpc(move |s| async move {
            let result = s.add_workspace(root.clone()).await;
            BridgeEvent::WorkspaceAdded { root, result }
        });
    }

    pub fn remove_workspace(&self, root: String) {
        self.spawn_rpc(move |s| async move {
            let result = s.remove_workspace(&root).await;
            BridgeEvent::WorkspaceRemoved { root, result }
        });
    }

    pub fn start_session(&self, params: SessionStartParams, selection_request: u64) {
        self.spawn_rpc(move |s| async move {
            let result = s.start_session(params).await;
            BridgeEvent::SessionStarted { selection_request, result }
        });
    }

    pub fn read_session(&self, session_id: String, focus_seq: Option<u64>) -> u64 {
        let request_id = self.next_request_id();
        self.spawn_rpc(move |s| async move {
            let result = s.read_session(&session_id, focus_seq).await;
            BridgeEvent::SessionRead { request_id, session_id, result }
        });
        request_id
    }

    pub fn submit_session(&self, params: SessionTextParams) {
        let session_id = Some(params.session_id.clone());
        self.spawn_rpc(move |s| async move {
            let result = s.submit_session(params).await;
            BridgeEvent::SessionSubmitted { session_id, result }
        });
    }

    pub fn rewind_session(&self, params: SessionRewindParams) {
        let session_id = params.session_id.clone();
        self.spawn_rpc(move |s| async move {
            let result = s.rewind_session(params).await;
            BridgeEvent::SessionRewound { session_id, result }
        });
    }

    pub fn save_provider(&self, provider: ProviderConfigurationInput, api_key: Option<String>) {
        let provider_id = provider.provider_id.clone();
        self.spawn_rpc(move |s| async move {
            let result = s.save_provider(provider, api_key).await;
            BridgeEvent::ProviderSaved { provider_id, result }
        });
    }

    rpc_methods! {
        session_image_read(session_id: String, image_id: String) -> SessionImageRead { session_id, image_id } => |s| s.session_image_read(&session_id, &image_id);
        rename_session(session_id: String, name: String) -> SessionRenamed { session_id } => |s| s.rename_session(&session_id, &name);
        delete_session(session_id: String) -> SessionDeleted { session_id } => |s| s.delete_session(&session_id);
        answer_question(session_id: String, item_id: String, answers: Vec<UserQuestionAnswer>) -> QuestionAnswered { session_id, item_id } => |s| s.answer_question(&session_id, &item_id, answers);
        abort_session(session_id: String) -> SessionAborted { session_id } => |s| s.abort_session(&session_id);
        compact_session(session_id: String) -> SessionCompacted { session_id } => |s| s.compact_session(&session_id);
        update_session_settings(session_id: String, selection: ModelSelection) -> SessionSettingsUpdated { session_id, selection } => |s| s.update_session_settings(&session_id, &selection);
        changed_files(workspace_root: String, version: String, seq: u64) -> ChangedFilesLoaded { workspace_root, version, seq } => |s| s.changed_files(workspace_root.clone());
        file_diff(workspace_root: String, path: String, version: String, seq: u64) -> FileDiffLoaded { workspace_root, path, version, seq } => |s| s.file_diff(workspace_root.clone(), path.clone());
        search_sessions(query: String, workspace_root: Option<String>) -> SessionsSearched { query } => |s| s.search_sessions(query.clone(), workspace_root);
        switch_branch(session_id: String, entry_id: String) -> BranchSwitched { session_id } => |s| s.switch_branch(&session_id, &entry_id);
        inspect_session_context(session_id: String) -> SessionContextInspected { session_id } => |s| s.inspect_session_context(&session_id);
        context_preview(workspace_root: String) -> ContextPreviewLoaded { workspace_root } => |s| s.context_preview(workspace_root.clone());
        stop_background_task(session_id: String, task_id: String) -> BackgroundTaskStopped { session_id, task_id } => |s| s.stop_background_task(&session_id, &task_id);
        save_draft(session_key: String, draft_json: Value) -> DraftSaved { session_key } => |s| s.save_draft(session_key.clone(), draft_json);
        remove_drafts(session_keys: Vec<String>) -> DraftsRemoved { session_keys } => |s| s.remove_drafts(session_keys.clone());
        save_prefs(prefs_json: Value) -> PrefsSaved {} => |s| s.save_prefs(prefs_json);
        read_models() -> ModelsRead {} => |s| s.read_models();
        remove_provider(provider_id: String) -> ProviderRemoved { provider_id } => |s| s.remove_provider(provider_id.clone());
        save_web_search(base_url: String, api_key: Option<String>) -> WebSearchSaved {} => |s| s.save_web_search(base_url, api_key);
        discover_models(provider_id: String, api_protocol: ProviderApiProtocol, base_url: String, api_key: Option<String>) -> ModelsDiscovered { provider_id } => |s| s.discover_models(&provider_id, api_protocol, &base_url, api_key.as_deref());
        mcp_list(workspace_root: Option<String>) -> McpListed { workspace_root } => |s| s.mcp_list(workspace_root.clone());
        mcp_save(workspace_root: Option<String>, server: McpServerInput) -> McpSaved { workspace_root } => |s| s.mcp_save(workspace_root.clone(), server);
        mcp_remove(workspace_root: Option<String>, server_id: String) -> McpRemoved { workspace_root } => |s| s.mcp_remove(workspace_root.clone(), &server_id);
        mcp_reconnect(workspace_root: Option<String>, server_id: String) -> McpReconnected { workspace_root, server_id } => |s| s.mcp_reconnect(workspace_root.clone(), &server_id);
        list_skills(workspace_root: String, refresh: bool) -> SkillsListed { workspace_root } => |s| s.list_skills(workspace_root.clone(), refresh);
        read_instructions(workspace_root: Option<String>) -> InstructionsRead { workspace_root } => |s| s.read_instructions(workspace_root.clone());
        save_instructions(workspace_root: Option<String>, content: String) -> InstructionsSaved { workspace_root } => |s| s.save_instructions(workspace_root.clone(), content);
        read_text_file(cwd: String, path: String) -> TextFileRead { cwd, path } => |s| s.read_text_file(cwd.clone(), path.clone());
    }

    pub fn pick_directory(&self) {
        let queue = self.queue.clone();
        self.spawn_blocking_or_thread(move || {
            let picked = pick_directory_blocking();
            queue.push_event(BridgeEvent::DirectoryPicked(picked));
        });
    }

    pub fn pick_files(&self) {
        let queue = self.queue.clone();
        self.spawn_blocking_or_thread(move || {
            let picked = pick_files_blocking();
            queue.push_event(BridgeEvent::FilesPicked(picked));
        });
    }

    pub fn read_attachment_image_async(&self, path: PathBuf) {
        let queue = self.queue.clone();
        self.spawn_blocking_or_thread(move || {
            let result = read_attachment_image(&path);
            queue.push_event(BridgeEvent::AttachmentRead { path, result });
        });
    }

    pub fn open_local_path_async(&self, cwd: String, path: String) {
        let queue = self.queue.clone();
        self.spawn_blocking_or_thread(move || {
            let result = open_local_path(&cwd, &path);
            queue.push_event(BridgeEvent::LocalPathOpened { path, result });
        });
    }

    pub fn reveal_local_path_async(&self, cwd: String, path: String) {
        let queue = self.queue.clone();
        self.spawn_blocking_or_thread(move || {
            let result = reveal_local_path(&cwd, &path);
            queue.push_event(BridgeEvent::LocalPathRevealed { path, result });
        });
    }

    pub fn decode_data_url_image_async(&self, key: String, data_url: String, max_side: u32) {
        let queue = self.queue.clone();
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let job = async move {
            let result = match decode_data_url_bytes(&data_url) {
                Ok(bytes) => rune::decode_rgba_scaled(bytes, max_side, rune::ImageLimits::new())
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            };
            queue.push_event(BridgeEvent::ImageDecoded { key, result });
        };
        if let Some(backend) = &self.backend {
            backend.runtime.spawn(job);
        } else {
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    rt.block_on(job);
                }
            });
        }
    }

    fn spawn_blocking_or_thread(&self, job: impl FnOnce() + Send + 'static) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.runtime.spawn_blocking(job);
        } else {
            std::thread::spawn(job);
        }
    }

    /// Runs strict ordered shutdown:
    /// `StopAccepting -> ServerShutdown -> DrainPump -> Done`.
    pub fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        self.set_stage(ShutdownStage::StopAccepting);
        if let Some(backend) = &self.backend {
            self.set_stage(ShutdownStage::ServerShutdown);
            let server = Arc::clone(&backend.server);
            let _ = backend.runtime.block_on(async move {
                tokio::time::timeout(std::time::Duration::from_secs(3), server.shutdown()).await
            });
            self.set_stage(ShutdownStage::DrainPump);
            let pump = backend.pump.lock().expect("bridge pump lock poisoned").take();
            if let Some(handle) = pump {
                handle.abort();
                let _ = backend.runtime.block_on(handle);
            }
        } else {
            self.set_stage(ShutdownStage::ServerShutdown);
            self.set_stage(ShutdownStage::DrainPump);
        }
        self.set_stage(ShutdownStage::Done);
    }

    fn set_stage(&self, stage: ShutdownStage) {
        *self.shutdown_stage.lock().expect("bridge shutdown stage lock poisoned") = stage;
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(backend) = self.backend.take() {
            backend.runtime.shutdown_timeout(std::time::Duration::from_secs(2));
        }
    }
}

fn spawn_event_pump(
    runtime: &Runtime,
    mut rx: mpsc::Receiver<StreamEnvelope>,
    queue: BridgeQueue,
) -> JoinHandle<()> {
    runtime.spawn(async move {
        while let Some(envelope) = rx.recv().await {
            queue.push_stream(envelope);
        }
    })
}

/// Deterministic shutdown sequence driver used by unit tests to verify ordering invariants.
pub fn run_shutdown_sequence<F1, F2, F3>(
    stop_accepting: F1,
    shutdown_server: F2,
    drain_pump: F3,
) -> Vec<ShutdownStage>
where
    F1: FnOnce(),
    F2: FnOnce(),
    F3: FnOnce(),
{
    let mut trace = Vec::with_capacity(4);
    trace.push(ShutdownStage::StopAccepting);
    stop_accepting();
    trace.push(ShutdownStage::ServerShutdown);
    shutdown_server();
    trace.push(ShutdownStage::DrainPump);
    drain_pump();
    trace.push(ShutdownStage::Done);
    trace
}

pub fn open_local_path(cwd: &str, path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        app::open_local_path(cwd, path)
    }
    #[cfg(not(windows))]
    {
        let _ = (cwd, path);
        Err("当前平台不支持打开本地路径。".to_owned())
    }
}

pub fn reveal_local_path(cwd: &str, path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        app::reveal_local_path(cwd, path)
    }
    #[cfg(not(windows))]
    {
        let _ = (cwd, path);
        Err("当前平台不支持在文件管理器中定位路径。".to_owned())
    }
}

pub fn read_attachment_image(path: &Path) -> Result<Option<ImageUpload>, String> {
    #[cfg(windows)]
    {
        app::read_attachment_image(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("当前平台不支持读取本地附件图片。".to_owned())
    }
}

fn pick_directory_blocking() -> Option<String> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("选择工作区文件夹")
            .pick_folder()
            .map(|path| path.to_string_lossy().into_owned())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("Base64 长度无效".to_owned());
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0]).ok_or_else(|| "Base64 字符无效".to_owned())?;
        let b = val(chunk[1]).ok_or_else(|| "Base64 字符无效".to_owned())?;
        let p2 = chunk[2] == b'=';
        let p3 = chunk[3] == b'=';
        let c = if p2 {
            0
        } else {
            val(chunk[2]).ok_or_else(|| "Base64 字符无效".to_owned())?
        };
        let d = if p3 {
            0
        } else {
            val(chunk[3]).ok_or_else(|| "Base64 字符无效".to_owned())?
        };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xff) as u8);
        if !p2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !p3 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}

pub fn decode_data_url_bytes(data_url: &str) -> Result<Vec<u8>, String> {
    let Some((meta, payload)) = data_url.split_once(',') else {
        return Err("无效的 data URL".to_owned());
    };
    if !meta.ends_with(";base64") {
        return Err("不支持非 base64 data URL".to_owned());
    }
    decode_base64(payload)
}

fn pick_files_blocking() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new().pick_files().unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_base64, decode_data_url_bytes, encode_base64};

    #[test]
    fn base64_and_data_url_roundtrip_and_reject_invalid() {
        for raw in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0, 1, 254, 255],
        ] {
            let encoded = encode_base64(raw);
            assert_eq!(decode_base64(&encoded).unwrap(), raw);
            let url = format!("data:image/png;base64,{encoded}");
            assert_eq!(decode_data_url_bytes(&url).unwrap(), raw);
        }
        assert!(decode_base64("abc").is_err());
        assert!(decode_base64("ab$d").is_err());
        assert!(decode_data_url_bytes("not-a-url").is_err());
        assert!(decode_data_url_bytes("data:text/plain,hello").is_err());
    }
}
