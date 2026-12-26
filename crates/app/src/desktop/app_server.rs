#[cfg(not(test))]
mod actions;
#[cfg(test)]
pub(super) mod actions;
mod registry;
mod workspace;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::runtime::{Conversation, ConversationError};
use agent::{
    agent::UserInput,
    session::{SessionError, SessionManager, SessionStore},
};
use model::{ModelConfigManager, ProviderError};
use protocol::{ProviderConfigurationInput, RpcError, SessionReadResult, StreamEnvelope, StreamEvent};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use self::registry::{Command, RegistryActor, WorkspaceCheck};
use super::stream_hub::StreamHub;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkspaceAccess {
    RequireRegistered,
    AllowDetached,
}

pub struct AppServer {
    inner: Arc<AppServerInner>,
}

struct AppServerInner {
    hub: Arc<StreamHub>,
    store: SessionStore,
    models: Arc<ModelConfigManager>,
    mcp: Arc<mcp::McpManager>,
    config_epoch: app_core::ConfigEpoch,
    home: PathBuf,
    interactive_ui: bool,
    registry: mpsc::UnboundedSender<Command>,
    registry_stopped: CancellationToken,
    shutdown: CancellationToken,
}

impl AppServer {
    pub(crate) fn new(
        store: SessionStore,
        models: Arc<ModelConfigManager>,
        mcp: Arc<mcp::McpManager>,
        home: PathBuf,
        config_epoch: app_core::ConfigEpoch,
        stream: mpsc::Sender<StreamEnvelope>,
        interactive_ui: bool,
    ) -> Self {
        let (registry, inbox) = mpsc::unbounded_channel();
        let registry_stopped = CancellationToken::new();
        tokio::spawn(RegistryActor::run(inbox, registry_stopped.clone()));
        Self {
            inner: Arc::new(AppServerInner {
                hub: StreamHub::new(stream),
                store,
                models,
                mcp,
                config_epoch,
                home,
                interactive_ui,
                registry,
                registry_stopped,
                shutdown: CancellationToken::new(),
            }),
        }
    }

    pub(crate) fn clone_handle(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }

    pub(crate) fn cancel_requests(&self) {
        self.inner.shutdown.cancel();
    }

    async fn request<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut RegistryActor, oneshot::Sender<Result<T, RpcError>>) + Send + 'static,
    ) -> Result<T, RpcError> {
        let (reply, response) = oneshot::channel();
        self.inner
            .registry
            .send(Command::Apply(Box::new(move |actor| action(actor, reply))))
            .map_err(|_| stopping())?;
        response.await.map_err(|_| stopping())?
    }

    pub fn set_focused_session(&self, session_id: Option<String>, focus_seq: Option<u64>) {
        self.inner.hub.set_focused_session(session_id, focus_seq);
    }

    pub(super) fn reset_focus(&self) {
        self.inner.hub.reset_focus();
    }

    pub(crate) fn revision(&self) -> u64 {
        self.inner.hub.revision()
    }

    async fn mcp_directory(&self, workspace: Option<String>) -> Result<PathBuf, RpcError> {
        let app = self.clone_handle();
        blocking(move || app.scope_directory(workspace.as_deref())).await
    }

    fn scope_directory(&self, workspace: Option<&str>) -> Result<PathBuf, RpcError> {
        workspace.map_or_else(
            || Ok(self.inner.home.clone()),
            |id| self.workspace(id).map(|workspace| workspace.root.into()),
        )
    }

    async fn mcp_mutate<T, F>(
        &self,
        workspace_root: Option<String>,
        invalidate_on_error: bool,
        op: impl FnOnce(Arc<mcp::McpManager>, PathBuf) -> F,
    ) -> Result<T, RpcError>
    where
        F: std::future::Future<Output = Result<T, mcp::McpError>>,
    {
        let cwd = self.mcp_directory(workspace_root).await?;
        let result = op(Arc::clone(&self.inner.mcp), cwd).await.map_err(RpcError::new);
        if result.is_ok() || invalidate_on_error {
            self.invalidate_session_prefixes(None).await?;
        }
        result
    }

    pub async fn mcp_list(
        &self,
        workspace_root: Option<String>,
    ) -> Result<Vec<protocol::McpServerState>, RpcError> {
        let cwd = self.mcp_directory(workspace_root).await?;
        self.inner.mcp.list(&cwd).await.map_err(RpcError::new)
    }

    pub async fn mcp_save(
        &self,
        workspace_root: Option<String>,
        server: protocol::McpServerInput,
    ) -> Result<Vec<protocol::McpServerState>, RpcError> {
        self.mcp_mutate(workspace_root, false, |mcp, cwd| async move { mcp.save(server, &cwd).await })
            .await
    }

    pub async fn mcp_remove(
        &self,
        workspace_root: Option<String>,
        server_id: &str,
    ) -> Result<Vec<protocol::McpServerState>, RpcError> {
        self.mcp_mutate(workspace_root, false, |mcp, cwd| async move { mcp.remove(server_id, &cwd).await })
            .await
    }

    pub async fn mcp_reconnect(
        &self,
        workspace_root: Option<String>,
        server_id: &str,
    ) -> Result<protocol::McpServerState, RpcError> {
        let shutdown = &self.inner.shutdown;
        self.mcp_mutate(workspace_root, true, |mcp, cwd| async move {
            mcp.reconnect(server_id, &cwd, shutdown).await
        })
        .await
    }

    async fn invalidate_session_prefixes(
        &self,
        catalog: Option<Arc<protocol::RedactedModelCatalog>>,
    ) -> Result<(), RpcError> {
        self.inner.config_epoch.bump();
        self.request(move |actor, reply| {
            for conversation in actor.sessions() {
                conversation.invalidate_prefix(catalog.clone());
            }
            let _ = reply.send(Ok(()));
        })
        .await
    }

    pub async fn save_provider(
        &self,
        provider: ProviderConfigurationInput,
        api_key: Option<String>,
    ) -> Result<protocol::ModelCatalogResult, RpcError> {
        let result = self
            .update_models(move |models| models.save_provider(provider, api_key.as_deref()))
            .await?;
        self.invalidate_session_prefixes(Some(Arc::new(result.catalog.clone()))).await?;
        Ok(result)
    }

    pub async fn subagent_settings(
        &self,
        change: Option<protocol::SubagentSettings>,
    ) -> Result<protocol::SubagentOptions, RpcError> {
        let home = self.inner.home.clone();
        let models = Arc::clone(&self.inner.models);
        let servers = self.mcp_list(None).await?.into_iter().map(|s| s.server.server_id).collect();
        let saving = change.is_some();
        let options =
            blocking(move || agent::agent::subagent_config::settings(&home, &models, servers, change))
                .await
                .map_err(RpcError::new)?;
        if saving {
            self.invalidate_session_prefixes(None).await?;
        }
        Ok(options)
    }

    pub async fn read_models(&self) -> Result<protocol::ModelCatalogResult, RpcError> {
        let models = Arc::clone(&self.inner.models);
        let hub = Arc::clone(&self.inner.hub);
        self.request(move |actor, reply| {
            actor.publish(async move {
                let catalog = blocking(move || models.redacted_catalog()).await;
                let _ = reply.send(Ok(protocol::ModelCatalogResult { catalog, revision: hub.revision() }));
            });
        })
        .await
    }

    pub async fn remove_provider(
        &self,
        provider_id: String,
    ) -> Result<protocol::ModelCatalogResult, RpcError> {
        let result = self.update_models(move |models| models.remove_provider(&provider_id)).await?;
        self.invalidate_session_prefixes(Some(Arc::new(result.catalog.clone()))).await?;
        Ok(result)
    }

    pub async fn save_web_search(
        &self,
        base_url: String,
        api_key: Option<String>,
    ) -> Result<protocol::ModelCatalogResult, RpcError> {
        let result = self
            .update_models(move |models| models.save_web_search(&base_url, api_key.as_deref()))
            .await?;
        self.invalidate_session_prefixes(None).await?;
        Ok(result)
    }

    async fn update_models(
        &self,
        update: impl FnOnce(&ModelConfigManager) -> Result<protocol::RedactedModelCatalog, ProviderError>
        + Send
        + 'static,
    ) -> Result<protocol::ModelCatalogResult, RpcError> {
        let models = Arc::clone(&self.inner.models);
        let hub = Arc::clone(&self.inner.hub);
        self.request(move |actor, reply| {
            actor.publish(async move {
                let result = blocking(move || update(&models))
                    .await
                    .map(|catalog| protocol::ModelCatalogResult { catalog, revision: hub.next_revision() })
                    .map_err(RpcError::new);
                let _ = reply.send(result);
            });
        })
        .await
    }

    pub async fn discover_models(
        &self,
        provider_id: &str,
        api_protocol: protocol::ProviderApiProtocol,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>, RpcError> {
        self.inner
            .models
            .discover_models(provider_id, api_protocol, base_url, api_key, &self.inner.shutdown)
            .await
            .map_err(|error| {
                if error.is_cancelled() {
                    stopping()
                } else {
                    RpcError::new(error)
                }
            })
    }

    pub async fn start_session(
        &self,
        mut params: protocol::SessionStartParams,
    ) -> Result<protocol::SessionStartResult, RpcError> {
        let app = self.clone_handle();
        let (root, params, input) = blocking(move || {
            let workspace = app.workspace(&params.workspace_root)?;
            let input = UserInput::from_uploads(
                std::mem::take(&mut params.input.text),
                std::mem::take(&mut params.input.images),
                std::mem::take(&mut params.input.files),
                std::mem::take(&mut params.input.annotations),
                Path::new(&workspace.root),
                &app.inner.home,
            )
            .map_err(RpcError::new)?;
            Ok::<_, RpcError>((workspace.root, params, input))
        })
        .await?;
        let app = self.clone_handle();
        let (_session, started) =
            self.request(move |actor, reply| actor.start(app, root, params, input, reply)).await?;
        started.await.map_err(|_| stopping())?.map_err(conversation_error)
    }

    pub async fn read_session(
        &self,
        session_id: &str,
        focus_seq: Option<u64>,
    ) -> Result<SessionReadResult, RpcError> {
        if let Some(focus_seq) = focus_seq {
            self.set_focused_session(Some(session_id.to_owned()), Some(focus_seq));
        }
        let conversation = self.open_conversation(session_id, WorkspaceAccess::AllowDetached).await?;
        conversation.read().await.map_err(storage_error)
    }

    async fn open_conversation(
        &self,
        session_id: &str,
        workspace_access: WorkspaceAccess,
    ) -> Result<Arc<Conversation>, RpcError> {
        let app = self.clone_handle();
        let id = session_id.to_owned();
        let (session, workspace_check) =
            self.request(move |actor, reply| actor.open(app, id, workspace_access, reply)).await?;
        if workspace_access == WorkspaceAccess::RequireRegistered
            && workspace_check == WorkspaceCheck::NeedsCheck
        {
            let app = self.clone_handle();
            let cwd = session.cwd.clone();
            blocking(move || app.workspace(&cwd)).await?;
        }
        Ok(session)
    }

    fn new_conversation(&self, session: SessionManager) -> Arc<Conversation> {
        Conversation::new(
            session,
            crate::runtime::ConversationContext {
                home: self.inner.home.clone(),
                models: Arc::clone(&self.inner.models),
                mcp: Arc::clone(&self.inner.mcp),
                config_epoch: self.inner.config_epoch.clone(),
                hub: Arc::clone(&self.inner.hub),
                interactive_ui: self.inner.interactive_ui,
            },
        )
    }

    async fn publish_app_snapshot(&self, sessions: Vec<Arc<Conversation>>) {
        match self.bootstrap_snapshot(sessions, false).await {
            Ok(payload) => self.inner.hub.emit(StreamEvent::AppChanged { payload }),
            Err(error) => self.inner.hub.emit(StreamEvent::AppReadFailed { error }),
        };
    }

    pub async fn trim_memory(&self, aggressive: bool) {
        let focused = self.inner.hub.focused_session();
        let _ = self
            .request(move |actor, reply| {
                actor.trim_idle(focused.as_deref(), aggressive);
                let _ = reply.send(Ok(()));
            })
            .await;
        if aggressive {
            let store = self.inner.store.clone();
            blocking(move || store.shrink_memory()).await;
        }
    }

    pub async fn shutdown(&self) {
        self.cancel_requests();
        let _ = self.inner.registry.send(Command::Shutdown);
        self.inner.registry_stopped.cancelled().await;
        self.inner.mcp.shutdown().await;
    }
}

pub(super) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.expect("desktop worker completes")
}

fn conversation_error(error: ConversationError) -> RpcError {
    match error {
        ConversationError::Busy => session_busy(),
        other => RpcError::new(other),
    }
}

fn storage_error(error: SessionError) -> RpcError {
    match error {
        SessionError::NotFound(_) => RpcError::new("任务不存在或已删除。"),
        other => RpcError::new(other),
    }
}

fn session_busy() -> RpcError {
    RpcError::new("当前任务正在处理另一项操作。")
}

pub(super) fn stopping() -> RpcError {
    RpcError::new("工作台正在退出。")
}
