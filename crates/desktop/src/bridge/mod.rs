mod decode;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use protocol::{
    AppBootstrap, ChangedFile, ContextModule, ImageUpload, McpServerInput, McpServerState,
    ModelCatalogResult, ModelSelection, ProviderApiProtocol, ProviderConfigurationInput, RpcError,
    SessionFileDiffResult, SessionReadResult, SessionRewindParams, SessionSearchHit, SessionStartParams,
    SessionStartResult, SessionTextParams, SkillCatalog, StreamEnvelope, TextDocument, UserQuestionAnswer,
    Workspace,
};
use rune::Waker;
use serde_json::Value;
use tokio::runtime::Runtime;
use tokio::sync::{Semaphore, mpsc};

pub use decode::{
    decode_base64, decode_data_url, decode_data_url_bytes, encode_base64, open_local_path,
    read_attachment_image, reveal_local_path,
};
use decode::{pick_directory_blocking, pick_files_blocking};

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
    SubagentUpdate {
        seq: u64,
        event: Option<protocol::TurnEvent>,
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
        seq: u64,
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
        server_id: String,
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

#[derive(Clone)]
pub struct BridgeQueue {
    rpc_events: Arc<Mutex<Vec<BridgeEvent>>>,
    wake_pending: Arc<AtomicBool>,
    wake: Option<Waker>,
}

impl BridgeQueue {
    fn new(waker: Option<Waker>) -> Self {
        let wake_pending = Arc::new(AtomicBool::new(false));
        let wake = waker.map(|waker| {
            let pending = Arc::clone(&wake_pending);
            Arc::new(move || {
                if !pending.swap(true, Ordering::AcqRel) {
                    waker();
                }
            }) as Waker
        });
        Self {
            rpc_events: Arc::new(Mutex::new(Vec::new())),
            wake_pending,
            wake,
        }
    }

    pub fn push_event(&self, event: BridgeEvent) {
        self.rpc_events.lock().expect("bridge queue lock poisoned").push(event);
        if let Some(wake) = &self.wake {
            wake();
        }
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
    stream: Mutex<mpsc::Receiver<StreamEnvelope>>,
    subagent_reader: Mutex<Option<tokio::task::AbortHandle>>,
    queue: BridgeQueue,
    decode_permits: Arc<Semaphore>,
    persistence: Mutex<Option<tokio::task::JoinHandle<()>>>,
    shutting_down: AtomicBool,
    next_request_id: AtomicU64,
}

impl Bridge {
    pub fn start(interactive_ui: bool, waker: Option<Waker>) -> Result<Self, String> {
        Self::start_with(None, interactive_ui, waker)
    }

    #[cfg(test)]
    pub(crate) fn start_in(
        home: &std::path::Path,
        interactive_ui: bool,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        Self::start_with(Some(home), interactive_ui, waker)
    }

    fn start_with(
        home: Option<&std::path::Path>,
        interactive_ui: bool,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let queue = BridgeQueue::new(waker);
        let mut server = {
            // MCP initialization requires an active reactor.
            let _enter = runtime.enter();
            app::EmbeddedServer::start_with_wake(home, interactive_ui, queue.wake.clone())?
        };
        let stream = server.take_events().expect("fresh embedded server owns its stream");
        Ok(Self {
            runtime: Some(runtime),
            server: Arc::new(server),
            stream: Mutex::new(stream),
            subagent_reader: Mutex::default(),
            queue,
            decode_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_IMAGE_DECODES)),
            persistence: Mutex::default(),
            shutting_down: AtomicBool::new(false),
            next_request_id: AtomicU64::new(1),
        })
    }

    pub fn queue(&self) -> &BridgeQueue {
        &self.queue
    }

    #[cfg(test)]
    pub fn poll(&self) -> Vec<BridgeEvent> {
        self.poll_rpc().into_iter().chain(self.poll_stream()).collect()
    }

    pub(crate) fn poll_rpc(&self) -> Vec<BridgeEvent> {
        self.queue.wake_pending.swap(false, Ordering::AcqRel);
        std::mem::take(&mut *self.queue.rpc_events.lock().expect("bridge queue lock poisoned"))
    }

    pub(crate) fn poll_stream(&self) -> impl Iterator<Item = BridgeEvent> + '_ {
        let mut stream = self.stream.lock().expect("bridge stream lock poisoned");
        // Leave concurrent arrivals to the next frame so a hot producer cannot starve the UI.
        (0..stream.len()).map_while(move |_| stream.try_recv().ok().map(BridgeEvent::Stream))
    }

    pub fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn set_focused_session(&self, session_id: Option<String>, focus_seq: Option<u64>) {
        if !self.shutting_down.load(Ordering::Acquire) {
            self.server.set_focused_session(session_id, focus_seq);
        }
    }

    pub fn stop_subagent_reader(&self) {
        if let Some(reader) = self.subagent_reader.lock().expect("subagent reader poisoned").take() {
            reader.abort();
        }
    }

    pub fn read_subagent(&self, session_id: String, agent_id: String, seq: u64) {
        self.stop_subagent_reader();
        let Some(runtime) = &self.runtime else { return };
        let server = Arc::clone(&self.server);
        let queue = self.queue.clone();
        let reader = runtime.spawn(async move {
            let (result, events) = match server.watch_subagent(&session_id, &agent_id).await {
                Ok((history, events)) => (Ok(history), events),
                Err(error) => (Err(error), None),
            };
            // A background command can keep the child alive before its next turn starts.
            let current = result.as_ref().ok().and_then(|h| h.turns.last()).map(|turn| turn.turn_id.clone());
            queue.push_event(BridgeEvent::SubagentRead { seq, result });
            if let Some((turn_id, mut events)) = events {
                while let Ok(event) = events.recv().await {
                    if current.as_ref() != Some(&turn_id) {
                        break;
                    }
                    queue.push_event(BridgeEvent::SubagentUpdate { seq, event: Some(event) });
                }
                // A closed turn or missed events require a fresh committed snapshot.
                queue.push_event(BridgeEvent::SubagentUpdate { seq, event: None });
            }
        });
        *self.subagent_reader.lock().expect("subagent reader poisoned") = Some(reader.abort_handle());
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

    // Link operations before spawning. Acquiring a lock inside each task would order them
    // by runtime scheduling, allowing an older save to undo a newer save or removal.
    fn persist_in_order<F, Fut>(&self, task: F)
    where
        F: FnOnce(Arc<app::EmbeddedServer>, BridgeQueue) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut tail = self.persistence.lock().expect("persistence lock poisoned");
        if self.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let Some(runtime) = &self.runtime else { return };
        let server = Arc::clone(&self.server);
        let queue = self.queue.clone();
        let previous = tail.take();
        *tail = Some(runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            task(server, queue).await;
        }));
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
        self.spawn_rpc(|s| async move { BridgeEvent::Bootstrap { result: s.bootstrap_desktop().await } });
    }

    pub fn read_instructions(&self, workspace_root: Option<String>) {
        self.persist_in_order(move |s, queue| async move {
            let result = s.read_instructions(workspace_root.clone()).await;
            queue.push_event(BridgeEvent::InstructionsRead { workspace_root, result });
        });
    }

    pub fn save_instructions(&self, workspace_root: Option<String>, content: String, seq: u64) {
        self.persist_in_order(move |s, queue| async move {
            let result = s.save_instructions(workspace_root.clone(), content).await;
            queue.push_event(BridgeEvent::InstructionsSaved { workspace_root, seq, result });
        });
    }

    pub fn subagent_settings(&self, change: Option<protocol::SubagentSettings>, seq: u64) {
        self.persist_in_order(move |s, queue| async move {
            let result = s.subagent_settings(change).await;
            queue.push_event(BridgeEvent::SubagentSettings { seq, result });
        });
    }

    pub fn save_prefs(&self, prefs_json: Value) {
        self.persist_in_order(move |s, _| async move {
            let _ = s.save_prefs(prefs_json).await;
        });
    }

    pub fn trim_memory(&self, aggressive: bool) {
        if let Some(runtime) = &self.runtime
            && !self.shutting_down.load(Ordering::Acquire)
        {
            let server = Arc::clone(&self.server);
            runtime.spawn(async move { server.trim_memory(aggressive).await });
        }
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
        stop_subagent(session_id: String, agent_id: String) -> SubagentStopped { session_id, agent_id } => |s| s.stop_subagent(&session_id, &agent_id);
        stop_background_task(session_id: String, task_id: String) -> BackgroundTaskStopped { session_id, task_id } => |s| s.stop_background_task(&session_id, &task_id);
        read_models() -> ModelsRead {} => |s| s.read_models();
        remove_provider(provider_id: String) -> ProviderRemoved { provider_id } => |s| s.remove_provider(provider_id.clone());
        save_web_search(base_url: String, api_key: Option<String>, seq: u64) -> WebSearchSaved { seq } => |s| s.save_web_search(base_url, api_key);
        discover_models(provider_id: String, api_protocol: ProviderApiProtocol, base_url: String, api_key: Option<String>, seq: u64) -> ModelsDiscovered { provider_id, seq } => |s| s.discover_models(&provider_id, api_protocol, &base_url, api_key.as_deref());
        mcp_list(workspace_root: Option<String>) -> McpListed { workspace_root } => |s| s.mcp_list(workspace_root.clone());
        mcp_save(workspace_root: Option<String>, server: McpServerInput) where { server_id = server.server_id.clone() } -> McpSaved { workspace_root, server_id } => |s| s.mcp_save(workspace_root.clone(), server);
        mcp_remove(workspace_root: Option<String>, server_id: String) -> McpRemoved { workspace_root, server_id } => |s| s.mcp_remove(workspace_root.clone(), &server_id);
        mcp_reconnect(workspace_root: Option<String>, server_id: String) -> McpReconnected { workspace_root, server_id } => |s| s.mcp_reconnect(workspace_root.clone(), &server_id);
        list_skills(workspace_root: String, refresh: bool) -> SkillsListed { workspace_root } => |s| s.list_skills(workspace_root.clone(), refresh);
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
        self.stop_subagent_reader();
        if let Some(runtime) = &self.runtime {
            let server = Arc::clone(&self.server);
            let persistence = self.persistence.lock().expect("persistence lock poisoned").take();
            let result = runtime.block_on(async move {
                // Saving subagent settings still needs the MCP catalog and session registry.
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
                if let Some(tail) = persistence
                    && tokio::time::timeout_at(deadline, tail).await.is_err()
                {
                    tracing::warn!("timed out waiting for desktop persistence");
                }
                tokio::time::timeout_at(deadline, server.shutdown()).await
            });
            if result.is_err() {
                tracing::warn!("timed out waiting for desktop shutdown");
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
