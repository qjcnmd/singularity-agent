mod decode;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::path::PathBuf;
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
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;

pub use decode::{
    decode_base64, decode_data_url, decode_data_url_bytes, encode_base64, open_local_path,
    read_attachment_image, reveal_local_path,
};
use decode::{pick_directory_blocking, pick_files_blocking};

pub const STREAM_QUEUE_CAPACITY: usize = 4096;
pub const STREAM_CONTROL_RESERVE: usize = 1024;
const STREAM_TELEMETRY_LIMIT: usize = STREAM_QUEUE_CAPACITY - STREAM_CONTROL_RESERVE;
const MAX_CONCURRENT_IMAGE_DECODES: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImageDecodeKey {
    DraftThumb(u64),
    SessionInline { session_id: String, image_id: String },
    DraftLightbox(u64),
    SessionLightbox { session_id: String, image_id: String },
}

#[derive(Debug)]
pub enum BridgeEvent {
    Stream(StreamEnvelope),
    Bootstrap {
        result: Result<AppBootstrap, RpcError>,
        draft_keys: Vec<String>,
    },
    DraftRead {
        session_key: String,
        result: Result<Option<Value>, RpcError>,
    },
    DraftSaved {
        session_key: String,
        seq: u64,
        ok: bool,
    },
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
    SessionContextInspected {
        request_id: u64,
        result: Result<(), RpcError>,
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
        seq: u64,
        result: Result<Vec<ChangedFile>, RpcError>,
    },
    FileDiffLoaded {
        workspace_root: String,
        path: String,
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
        message_id: String,
        edit_seq: u64,
        result: Result<SessionReadResult, RpcError>,
    },
    ContextPreviewLoaded {
        workspace_root: String,
        seq: u64,
        result: Result<Vec<ContextModule>, RpcError>,
    },
    SubagentRead {
        seq: u64,
        result: Result<protocol::ThreadHistory, RpcError>,
    },
    SubagentStopped {
        session_id: String,
        agent_id: String,
        result: Result<(), RpcError>,
    },
    BackgroundTaskStopped {
        session_id: String,
        task_id: String,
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
        seq: u64,
        result: Result<ModelCatalogResult, RpcError>,
    },
    SubagentSettings {
        result: Result<protocol::SubagentOptions, RpcError>,
    },
    ModelsDiscovered {
        provider_id: String,
        seq: u64,
        result: Result<Vec<String>, RpcError>,
    },
    McpListed {
        workspace_root: Option<String>,
        result: Result<Vec<McpServerState>, RpcError>,
    },
    McpSaved {
        workspace_root: Option<String>,
        server_id: String,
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
        seq: u64,
        result: Result<TextDocument, RpcError>,
    },
    TextFileRead {
        cwd: String,
        path: String,
        result: Result<TextDocument, RpcError>,
    },
    DirectoryPicked(Option<String>),
    FilesPicked {
        draft_key: Arc<str>,
        paths: Vec<PathBuf>,
    },
    AttachmentRead {
        draft_key: Arc<str>,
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
        key: ImageDecodeKey,
        result: Result<(u32, u32, Vec<u8>), String>,
    },
    ImageReloadRequested(ImageDecodeKey),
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
    wake_pending: Arc<AtomicBool>,
    waker: Option<Waker>,
}

impl BridgeQueue {
    pub fn new(waker: Option<Waker>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(QueueInner::default())),
            wake_pending: Arc::new(AtomicBool::new(false)),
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
                    tracing::warn!(
                        dropped = inner.dropped_telemetry,
                        "desktop: dropped high-frequency stream frames (reserve active)"
                    );
                }
                false
            } else if inner.stream_events.len() >= STREAM_QUEUE_CAPACITY {
                inner.dropped_control += 1;
                tracing::warn!(
                    capacity = STREAM_QUEUE_CAPACITY,
                    dropped_control = inner.dropped_control,
                    "desktop: dropped stream frame at capacity"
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
        self.wake_pending.store(false, Ordering::Release);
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
        if let Some(waker) = &self.waker
            && !self.wake_pending.swap(true, Ordering::AcqRel)
        {
            waker();
        }
    }
}

fn is_high_frequency_frame(envelope: &StreamEnvelope) -> bool {
    match &envelope.event {
        StreamEvent::TurnEvent { payload, .. } => {
            matches!(
                payload.event,
                TurnEvent::TextDelta { .. } | TurnEvent::ToolOutput { .. } | TurnEvent::ToolPreparing(_)
            )
        }
        StreamEvent::BackgroundTaskUpdated { payload, .. } => payload.task.state.is_running(),
        _ => false,
    }
}

macro_rules! rpc_methods {
    ($(
        $method:ident($($arg:ident : $ty:ty),* $(,)?)
        $(where { $($bind:ident = $init:expr),* $(,)? })?
        -> $event:ident { $($field:ident),* $(,)? } => |$server:ident| $call:expr;
    )*) => {
        $(
            pub fn $method(&self, $($arg: $ty),*) {
                $($(let $bind = $init;)*)?
                self.spawn_rpc(move |$server| async move {
                    let result = $call.await;
                    BridgeEvent::$event { $($field,)* result }
                });
            }
        )*
    };
}

pub struct Bridge {
    runtime: Option<Runtime>,
    server: Arc<app::EmbeddedServer>,
    pump: Mutex<Option<JoinHandle<()>>>,
    queue: BridgeQueue,
    decode_permits: Arc<Semaphore>,
    shutting_down: AtomicBool,
    next_request_id: AtomicU64,
}

impl Bridge {
    pub fn start(interactive_ui: bool, waker: Option<Waker>) -> Result<Self, String> {
        Self::start_with(waker, || app::EmbeddedServer::start(interactive_ui))
    }

    #[cfg(test)]
    pub(crate) fn start_in(
        home: &std::path::Path,
        interactive_ui: bool,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        Self::start_with(waker, || app::EmbeddedServer::start_in(home, interactive_ui))
    }

    fn start_with(
        waker: Option<Waker>,
        init_server: impl FnOnce() -> Result<app::EmbeddedServer, String>,
    ) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let mut server = {
            // Required so MCP initialization inside EmbeddedServer::start sees an active reactor.
            let _enter = runtime.enter();
            init_server()?
        };
        let events = server.take_events();
        let server = Arc::new(server);
        let queue = BridgeQueue::new(waker);
        let pump = events.map(|rx| spawn_event_pump(&runtime, rx, queue.clone()));
        Ok(Self {
            runtime: Some(runtime),
            server,
            pump: Mutex::new(pump),
            queue,
            decode_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_IMAGE_DECODES)),
            shutting_down: AtomicBool::new(false),
            next_request_id: AtomicU64::new(1),
        })
    }

    pub fn queue(&self) -> &BridgeQueue {
        &self.queue
    }

    pub fn poll(&self) -> Vec<BridgeEvent> {
        self.queue.drain()
    }

    pub fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn set_focused_session(&self, session_id: Option<String>, focus_seq: Option<u64>) {
        if !self.shutting_down.load(Ordering::Acquire) {
            self.server.set_focused_session(session_id, focus_seq);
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
        let Some(runtime) = &self.runtime else {
            return;
        };
        let server = Arc::clone(&self.server);
        let queue = self.queue.clone();
        runtime.spawn(async move {
            let event = map_event(server).await;
            queue.push_event(event);
        });
    }

    fn spawn_fire_and_forget<F, Fut>(&self, task: F)
    where
        F: FnOnce(Arc<app::EmbeddedServer>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let Some(runtime) = &self.runtime else {
            return;
        };
        let server = Arc::clone(&self.server);
        runtime.spawn(async move {
            task(server).await;
        });
    }

    #[must_use]
    pub fn read_session(&self, session_id: String, focus_seq: Option<u64>) -> u64 {
        let request_id = self.next_request_id();
        self.spawn_rpc(move |s| async move {
            let result = s.read_session(&session_id, focus_seq).await;
            BridgeEvent::SessionRead { request_id, session_id, result }
        });
        request_id
    }

    pub fn bootstrap(&self) {
        self.spawn_rpc(|s| async move {
            match s.bootstrap_desktop().await {
                Ok((bootstrap, draft_keys)) => BridgeEvent::Bootstrap { result: Ok(bootstrap), draft_keys },
                Err(err) => BridgeEvent::Bootstrap { result: Err(err), draft_keys: Vec::new() },
            }
        });
    }

    pub fn read_draft(&self, session_key: String) {
        self.spawn_rpc(move |s| async move {
            let result = s.read_draft(session_key.clone()).await;
            BridgeEvent::DraftRead { session_key, result }
        });
    }

    pub fn save_draft(&self, session_key: String, seq: u64, draft_json: Value) {
        self.spawn_rpc(move |s| async move {
            let ok = s.save_draft(session_key.clone(), draft_json).await.is_ok();
            BridgeEvent::DraftSaved { session_key, seq, ok }
        });
    }

    pub fn remove_drafts(&self, session_keys: Vec<String>) {
        self.spawn_fire_and_forget(move |s| async move {
            let _ = s.remove_drafts(session_keys).await;
        });
    }

    pub fn save_prefs(&self, prefs_json: Value) {
        self.spawn_fire_and_forget(move |s| async move {
            let _ = s.save_prefs(prefs_json).await;
        });
    }

    pub fn trim_memory(&self, aggressive: bool) {
        self.spawn_fire_and_forget(move |s| async move {
            s.trim_memory(aggressive).await;
        });
    }

    rpc_methods! {
        add_workspace(root: String) -> WorkspaceAdded { root } => |s| s.add_workspace(root.clone());
        remove_workspace(root: String) -> WorkspaceRemoved { root } => |s| s.remove_workspace(&root);
        start_session(params: SessionStartParams, selection_request: u64) -> SessionStarted { selection_request } => |s| s.start_session(params);
        submit_session(params: SessionTextParams) where { session_id = Some(params.session_id.clone()) } -> SessionSubmitted { session_id } => |s| s.submit(params);
        rewind_session(params: SessionRewindParams, edit_seq: u64) where { session_id = params.session_id.clone(), message_id = params.message_id.clone() } -> SessionRewound { session_id, message_id, edit_seq } => |s| s.rewind_session(params);
        save_provider(provider: ProviderConfigurationInput, api_key: Option<String>) where { provider_id = provider.provider_id.clone() } -> ProviderSaved { provider_id } => |s| s.save_provider(provider, api_key);
        inspect_session_context(session_id: String, request_id: u64) -> SessionContextInspected { request_id } => |s| s.inspect_session_context(&session_id);
        rename_session(session_id: String, name: String) -> SessionRenamed { session_id } => |s| s.rename_session(&session_id, &name);
        delete_session(session_id: String) -> SessionDeleted { session_id } => |s| s.delete_session(&session_id);
        answer_question(session_id: String, item_id: String, answers: Vec<UserQuestionAnswer>) -> QuestionAnswered { session_id, item_id } => |s| s.answer_question(&session_id, &item_id, answers);
        abort_session(session_id: String) -> SessionAborted { session_id } => |s| s.abort_session(&session_id);
        compact_session(session_id: String) -> SessionCompacted { session_id } => |s| s.compact_session(&session_id);
        update_session_settings(session_id: String, selection: ModelSelection) -> SessionSettingsUpdated { session_id, selection } => |s| s.update_session_settings(&session_id, &selection);
        changed_files(workspace_root: String, seq: u64) -> ChangedFilesLoaded { workspace_root, seq } => |s| s.changed_files(workspace_root.clone());
        file_diff(workspace_root: String, path: String, seq: u64) -> FileDiffLoaded { workspace_root, path, seq } => |s| s.file_diff(workspace_root.clone(), path.clone());
        search_sessions(query: String, workspace_root: Option<String>) -> SessionsSearched { query } => |s| s.search_sessions(query.clone(), workspace_root);
        switch_branch(session_id: String, entry_id: String) -> BranchSwitched { session_id } => |s| s.switch_branch(&session_id, &entry_id);
        context_preview(workspace_root: String, seq: u64) -> ContextPreviewLoaded { workspace_root, seq } => |s| s.context_preview(workspace_root.clone());
        read_subagent(session_id: String, agent_id: String, seq: u64) -> SubagentRead { seq } => |s| s.read_subagent(&session_id, &agent_id);
        stop_subagent(session_id: String, agent_id: String) -> SubagentStopped { session_id, agent_id } => |s| s.stop_subagent(&session_id, &agent_id);
        stop_background_task(session_id: String, task_id: String) -> BackgroundTaskStopped { session_id, task_id } => |s| s.stop_background_task(&session_id, &task_id);
        subagent_settings(change: Option<protocol::SubagentSettings>) -> SubagentSettings {} => |s| s.subagent_settings(change);
        read_models() -> ModelsRead {} => |s| s.read_models();
        remove_provider(provider_id: String) -> ProviderRemoved { provider_id } => |s| s.remove_provider(provider_id.clone());
        save_web_search(base_url: String, api_key: Option<String>, seq: u64) -> WebSearchSaved { seq } => |s| s.save_web_search(base_url, api_key);
        discover_models(provider_id: String, api_protocol: ProviderApiProtocol, base_url: String, api_key: Option<String>, seq: u64) -> ModelsDiscovered { provider_id, seq } => |s| s.discover_models(&provider_id, api_protocol, &base_url, api_key.as_deref());
        mcp_list(workspace_root: Option<String>) -> McpListed { workspace_root } => |s| s.mcp_list(workspace_root.clone());
        mcp_save(workspace_root: Option<String>, server: McpServerInput) where { server_id = server.server_id.clone() } -> McpSaved { workspace_root, server_id } => |s| s.mcp_save(workspace_root.clone(), server);
        mcp_remove(workspace_root: Option<String>, server_id: String) -> McpRemoved { workspace_root } => |s| s.mcp_remove(workspace_root.clone(), &server_id);
        mcp_reconnect(workspace_root: Option<String>, server_id: String) -> McpReconnected { workspace_root, server_id } => |s| s.mcp_reconnect(workspace_root.clone(), &server_id);
        list_skills(workspace_root: String, refresh: bool) -> SkillsListed { workspace_root } => |s| s.list_skills(workspace_root.clone(), refresh);
        read_instructions(workspace_root: Option<String>) -> InstructionsRead { workspace_root } => |s| s.read_instructions(workspace_root.clone());
        save_instructions(workspace_root: Option<String>, content: String, seq: u64) -> InstructionsSaved { workspace_root, seq } => |s| s.save_instructions(workspace_root.clone(), content);
        read_text_file(cwd: String, path: String) -> TextFileRead { cwd, path } => |s| s.read_text_file(cwd.clone(), path.clone());
    }

    pub fn pick_directory(&self) {
        let queue = self.queue.clone();
        self.spawn_blocking(move || {
            let picked = pick_directory_blocking();
            queue.push_event(BridgeEvent::DirectoryPicked(picked));
        });
    }

    pub fn pick_files(&self, draft_key: Arc<str>) {
        let queue = self.queue.clone();
        self.spawn_blocking(move || {
            let paths = pick_files_blocking();
            queue.push_event(BridgeEvent::FilesPicked { draft_key, paths });
        });
    }

    pub fn read_attachment_image_async(&self, draft_key: &Arc<str>, path: PathBuf) {
        let draft_key = Arc::clone(draft_key);
        let queue = self.queue.clone();
        self.spawn_blocking(move || {
            let result = read_attachment_image(&path);
            queue.push_event(BridgeEvent::AttachmentRead { draft_key, path, result });
        });
    }

    pub fn open_local_path_async(&self, cwd: String, path: String) {
        let queue = self.queue.clone();
        self.spawn_blocking(move || {
            let result = open_local_path(&cwd, &path);
            queue.push_event(BridgeEvent::LocalPathOpened { path, result });
        });
    }

    pub fn reveal_local_path_async(&self, cwd: String, path: String) {
        let queue = self.queue.clone();
        self.spawn_blocking(move || {
            let result = reveal_local_path(&cwd, &path);
            queue.push_event(BridgeEvent::LocalPathRevealed { path, result });
        });
    }

    pub fn decode_data_url_image_async(&self, key: ImageDecodeKey, data_url: String, max_side: u32) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let Some(runtime) = &self.runtime else {
            return;
        };
        let queue = self.queue.clone();
        let permits = Arc::clone(&self.decode_permits);
        runtime.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let result = match decode_data_url_bytes(&data_url) {
                Ok(bytes) => {
                    drop(data_url);
                    rune::decode_rgba_scaled(bytes, max_side, rune::ImageLimits::new())
                        .await
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            };
            queue.push_event(BridgeEvent::ImageDecoded { key, result });
        });
    }

    pub fn decode_session_image_async(
        &self,
        key: ImageDecodeKey,
        session_id: String,
        image_id: String,
        max_side: u32,
    ) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let Some(runtime) = &self.runtime else {
            return;
        };
        let server = Arc::clone(&self.server);
        let queue = self.queue.clone();
        let permits = Arc::clone(&self.decode_permits);
        runtime.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let result = match server.image_bytes(&session_id, &image_id).await {
                Ok(bytes) => rune::decode_rgba_scaled(bytes, max_side, rune::ImageLimits::new())
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.message),
            };
            queue.push_event(BridgeEvent::ImageDecoded { key, result });
        });
    }

    fn spawn_blocking(&self, job: impl FnOnce() + Send + 'static) {
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        if let Some(runtime) = &self.runtime {
            runtime.spawn_blocking(job);
        }
    }

    pub fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(runtime) = &self.runtime {
            let server = Arc::clone(&self.server);
            let _ = runtime.block_on(async move {
                tokio::time::timeout(std::time::Duration::from_secs(3), server.shutdown()).await
            });
            let pump = self.pump.lock().expect("bridge pump lock poisoned").take();
            if let Some(handle) = pump {
                handle.abort();
                let _ = runtime.block_on(handle);
            }
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(std::time::Duration::from_secs(2));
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
