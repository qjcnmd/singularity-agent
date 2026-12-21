use std::sync::Arc;

use protocol::{
    AppBootstrap, ChangedFile, ContextModule, McpServerInput, McpServerState, ModelCatalogResult,
    ModelSelection, ProviderApiProtocol, ProviderConfigurationInput, RemoveDraftsParams, RpcError,
    SaveDraftParams, SavePrefsParams, SessionChangedFilesParams, SessionFileDiffParams,
    SessionFileDiffResult, SessionReadResult, SessionRewindParams, SessionSearchHit, SessionSearchParams,
    SessionStartParams, SessionStartResult, SessionTextParams, SkillCatalog, StreamEnvelope, TextDocument,
    UserQuestionAnswer, Workspace,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{desktop::AppServer, logging, startup};

/// In-process typed backend facade for native frontends (zero JSON-RPC serialization overhead).
pub struct EmbeddedServer {
    _data_lock: std::fs::File,
    server: Arc<AppServer>,
    events: Option<mpsc::Receiver<StreamEnvelope>>,
    shutdown: CancellationToken,
}

impl EmbeddedServer {
    /// Open and lock `SINGULARITY_HOME` (or `~/.singularity`) and start the in-process server.
    ///
    /// Must be called inside an active Tokio runtime context (`let _enter = rt.enter();`).
    ///
    /// # Errors
    ///
    /// Returns directory, lock, or database initialization errors.
    pub fn start(interactive_ui: bool) -> Result<Self, String> {
        let home = startup::data_directory()?;
        let data_lock = startup::lock(&home).map_err(|error| startup::lock_message(&home, &error))?;
        logging::init(&home);
        tracing::info!(home = %home.display(), app = app_core::identity::APP_NAME, "embedded backend starting");
        let (server, events) = startup::start(&home, startup::open_store(&home)?, interactive_ui);
        Ok(Self {
            _data_lock: data_lock,
            server,
            events: Some(events),
            shutdown: CancellationToken::new(),
        })
    }

    pub fn take_events(&mut self) -> Option<mpsc::Receiver<StreamEnvelope>> {
        self.events.take()
    }

    pub fn set_focused_session(&self, session_id: Option<String>, focus_seq: Option<u64>) {
        self.server.set_focused_session(session_id, focus_seq);
    }

    pub async fn bootstrap(&self) -> Result<AppBootstrap, RpcError> {
        self.server.bootstrap().await
    }

    pub async fn add_workspace(&self, root: String) -> Result<Workspace, RpcError> {
        self.server.add_workspace(root).await
    }

    pub async fn remove_workspace(&self, root: &str) -> Result<(), RpcError> {
        self.server.remove_workspace(root).await
    }

    pub async fn start_session(&self, params: SessionStartParams) -> Result<SessionStartResult, RpcError> {
        self.server.start_session(params).await
    }

    pub async fn read_session(
        &self,
        session_id: &str,
        focus_seq: Option<u64>,
    ) -> Result<SessionReadResult, RpcError> {
        self.server.read_session(session_id, focus_seq).await
    }

    pub async fn session_image_read(&self, session_id: &str, image_id: &str) -> Result<String, RpcError> {
        self.server.image_data(session_id, image_id).await
    }

    pub async fn rename_session(&self, session_id: &str, name: &str) -> Result<(), RpcError> {
        self.server.rename_session(session_id, name).await
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<(), RpcError> {
        self.server.delete_session(session_id).await
    }

    pub async fn submit_session(&self, params: SessionTextParams) -> Result<(), RpcError> {
        self.server.submit(params).await
    }

    pub async fn answer_question(
        &self,
        session_id: &str,
        item_id: &str,
        answers: Vec<UserQuestionAnswer>,
    ) -> Result<(), RpcError> {
        self.server.answer_question(session_id, item_id, answers).await
    }

    pub async fn abort_session(&self, session_id: &str) -> Result<(), RpcError> {
        self.server.abort_session(session_id).await
    }

    pub async fn compact_session(&self, session_id: &str) -> Result<(), RpcError> {
        self.server.compact_session(session_id).await
    }

    pub async fn update_session_settings(
        &self,
        session_id: &str,
        selection: &ModelSelection,
    ) -> Result<(), RpcError> {
        self.server.update_session_settings(session_id, selection).await
    }

    pub async fn changed_files(&self, workspace_root: String) -> Result<Vec<ChangedFile>, RpcError> {
        let params = SessionChangedFilesParams { workspace_root };
        self.server.changed_files(&params, &self.shutdown).await
    }

    pub async fn file_diff(
        &self,
        workspace_root: String,
        path: String,
    ) -> Result<SessionFileDiffResult, RpcError> {
        let params = SessionFileDiffParams { workspace_root, path };
        self.server.file_diff(&params, &self.shutdown).await
    }

    pub async fn search_sessions(
        &self,
        query: String,
        workspace_root: Option<String>,
    ) -> Result<Vec<SessionSearchHit>, RpcError> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || {
            server.search_sessions(&SessionSearchParams { query, workspace_root })
        })
        .await
        .map_err(|e| RpcError::new(e.to_string()))?
    }

    pub async fn switch_branch(
        &self,
        session_id: &str,
        entry_id: &str,
    ) -> Result<SessionReadResult, RpcError> {
        self.server.switch_branch(session_id, entry_id).await
    }

    pub async fn rewind_session(&self, params: SessionRewindParams) -> Result<SessionReadResult, RpcError> {
        self.server.rewind_session(params).await
    }

    pub async fn inspect_session_context(&self, session_id: &str) -> Result<(), RpcError> {
        self.server.inspect_session_context(session_id, &self.shutdown).await
    }

    pub async fn context_preview(&self, workspace_root: String) -> Result<Vec<ContextModule>, RpcError> {
        self.server.context_preview(workspace_root).await
    }

    pub async fn stop_background_task(&self, session_id: &str, task_id: &str) -> Result<(), RpcError> {
        self.server.stop_background_task(session_id, task_id).await
    }

    pub async fn save_draft(
        &self,
        session_key: String,
        draft_json: serde_json::Value,
    ) -> Result<(), RpcError> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || server.save_draft(&SaveDraftParams { session_key, draft_json }))
            .await
            .map_err(|e| RpcError::new(e.to_string()))?
    }

    pub async fn remove_drafts(&self, session_keys: Vec<String>) -> Result<(), RpcError> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || server.remove_drafts(&RemoveDraftsParams { session_keys }))
            .await
            .map_err(|e| RpcError::new(e.to_string()))?
    }

    pub async fn save_prefs(&self, prefs_json: serde_json::Value) -> Result<(), RpcError> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || server.save_prefs(&SavePrefsParams { prefs_json }))
            .await
            .map_err(|e| RpcError::new(e.to_string()))?
    }

    pub async fn read_models(&self) -> Result<ModelCatalogResult, RpcError> {
        self.server.read_models().await
    }

    pub async fn save_provider(
        &self,
        provider: ProviderConfigurationInput,
        api_key: Option<String>,
    ) -> Result<ModelCatalogResult, RpcError> {
        self.server.save_provider(provider, api_key).await
    }

    pub async fn remove_provider(&self, provider_id: String) -> Result<ModelCatalogResult, RpcError> {
        self.server.remove_provider(provider_id).await
    }

    pub async fn save_web_search(
        &self,
        base_url: String,
        api_key: Option<String>,
    ) -> Result<ModelCatalogResult, RpcError> {
        self.server.save_web_search(base_url, api_key).await
    }

    pub async fn discover_models(
        &self,
        provider_id: &str,
        api_protocol: ProviderApiProtocol,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>, RpcError> {
        self.server
            .discover_models(provider_id, api_protocol, base_url, api_key, &self.shutdown)
            .await
    }

    pub async fn mcp_list(&self, workspace_root: Option<String>) -> Result<Vec<McpServerState>, RpcError> {
        self.server.mcp_list(workspace_root).await
    }

    pub async fn mcp_save(
        &self,
        workspace_root: Option<String>,
        server: McpServerInput,
    ) -> Result<Vec<McpServerState>, RpcError> {
        self.server.mcp_save(workspace_root, server).await
    }

    pub async fn mcp_remove(
        &self,
        workspace_root: Option<String>,
        server_id: &str,
    ) -> Result<Vec<McpServerState>, RpcError> {
        self.server.mcp_remove(workspace_root, server_id).await
    }

    pub async fn mcp_reconnect(
        &self,
        workspace_root: Option<String>,
        server_id: &str,
    ) -> Result<McpServerState, RpcError> {
        self.server.mcp_reconnect(workspace_root, server_id, &self.shutdown).await
    }

    pub async fn list_skills(&self, workspace_root: String, refresh: bool) -> Result<SkillCatalog, RpcError> {
        self.server.list_skills(workspace_root, refresh).await
    }

    pub async fn read_instructions(&self, workspace_root: Option<String>) -> Result<TextDocument, RpcError> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || server.read_instructions(workspace_root.as_deref()))
            .await
            .map_err(|e| RpcError::new(e.to_string()))?
    }

    pub async fn save_instructions(
        &self,
        workspace_root: Option<String>,
        content: String,
    ) -> Result<TextDocument, RpcError> {
        self.server.save_instructions(workspace_root, content).await
    }

    pub async fn read_text_file(&self, cwd: String, path: String) -> Result<TextDocument, RpcError> {
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || server.read_text_file(&cwd, &path))
            .await
            .map_err(|e| RpcError::new(e.to_string()))?
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        self.server.shutdown().await;
    }
}

#[cfg(windows)]
pub fn open_local_path(cwd: &str, path: &str) -> Result<(), String> {
    crate::local_ops::open_path_blocking(cwd, path)
}

#[cfg(windows)]
pub fn reveal_local_path(cwd: &str, path: &str) -> Result<(), String> {
    crate::local_ops::reveal_path_blocking(cwd, path)
}

#[cfg(windows)]
pub fn read_attachment_image(path: &std::path::Path) -> Result<Option<protocol::ImageUpload>, String> {
    crate::local_ops::read_image(path)
}
