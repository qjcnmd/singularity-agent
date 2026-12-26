mod actor;
mod client;
mod config;
mod result;
#[cfg(test)]
mod tests;

pub use result::{McpDiscovery, McpError, McpServerDiscovery, McpTool, McpToolResult};

use actor::{Command, McpActor, ServerFilter};
use app_core::WorkspaceKey;
use protocol::{McpServerInput, McpServerState};
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub struct McpManager {
    home: PathBuf,
    commands: mpsc::UnboundedSender<Command>,
}

impl std::fmt::Debug for McpManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpManager").field("home", &self.home).finish_non_exhaustive()
    }
}

impl McpManager {
    pub fn open(home: PathBuf) -> Self {
        Self::open_with_epoch(home, app_core::ConfigEpoch::default())
    }

    pub fn open_with_epoch(home: PathBuf, epoch: app_core::ConfigEpoch) -> Self {
        let (commands, inbox) = mpsc::unbounded_channel();
        tokio::spawn(McpActor::run(home.clone(), epoch, inbox));
        Self { home, commands }
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, McpError>>) -> Command,
    ) -> Result<T, McpError> {
        let (reply, response) = oneshot::channel();
        self.commands.send(command(reply)).map_err(|_| stopped())?;
        response.await.map_err(|_| stopped())?
    }

    pub async fn list(&self, cwd: &Path) -> Result<Vec<McpServerState>, McpError> {
        self.request(|reply| Command::List(WorkspaceKey::from_path(cwd), reply)).await
    }

    pub async fn save(&self, input: McpServerInput, cwd: &Path) -> Result<Vec<McpServerState>, McpError> {
        let id = input.server_id.clone();
        let server = config::ServerConfig::from_input(input);
        self.request(|reply| Command::Update {
            workspace: WorkspaceKey::from_path(cwd),
            id,
            server: Some(server),
            reply,
        })
        .await
    }

    pub async fn remove(&self, id: &str, cwd: &Path) -> Result<Vec<McpServerState>, McpError> {
        self.request(|reply| Command::Update {
            workspace: WorkspaceKey::from_path(cwd),
            id: id.to_owned(),
            server: None,
            reply,
        })
        .await
    }

    pub async fn discover(&self, cwd: &Path, signal: &CancellationToken, skip: &[String]) -> McpDiscovery {
        self.discover_filtered(cwd, signal, ServerFilter::Except(skip.to_vec())).await
    }

    pub async fn discover_only(
        &self,
        cwd: &Path,
        signal: &CancellationToken,
        ids: &[String],
    ) -> McpDiscovery {
        if ids.is_empty() {
            return McpDiscovery::default();
        }
        self.discover_filtered(cwd, signal, ServerFilter::Only(ids.to_vec())).await
    }

    async fn discover_filtered(
        &self,
        cwd: &Path,
        signal: &CancellationToken,
        filter: ServerFilter,
    ) -> McpDiscovery {
        let result = signal
            .run_until_cancelled(async {
                let batch = self
                    .request(|reply| Command::Discover {
                        cwd: cwd.to_owned(),
                        filter,
                        signal: signal.clone(),
                        reply,
                    })
                    .await?;
                let configured = batch.configured;
                let mut servers = Vec::with_capacity(batch.replies.len());
                for reply in batch.replies {
                    if let Ok(server) = reply.await {
                        servers.push(server.unwrap_or_else(|(id, error)| McpServerDiscovery {
                            prompt: Some(format!("Unavailable MCP server {id}:\n{error}")),
                            id,
                            tools: Vec::new(),
                            error: Some(error.to_string()),
                        }));
                    }
                }
                Ok::<_, McpError>(McpDiscovery { servers, error: None, configured })
            })
            .await;
        match result {
            Some(Ok(discovery)) => discovery,
            Some(Err(error)) => McpDiscovery {
                servers: Vec::new(),
                error: Some(error.to_string()),
                configured: Vec::new(),
            },
            None => McpDiscovery::default(),
        }
    }

    pub async fn reconnect(
        &self,
        id: &str,
        cwd: &Path,
        shutdown: &CancellationToken,
    ) -> Result<McpServerState, McpError> {
        shutdown
            .run_until_cancelled(async {
                let response = self
                    .request(|reply| Command::Reconnect {
                        cwd: cwd.to_owned(),
                        id: id.to_owned(),
                        signal: shutdown.clone(),
                        reply,
                    })
                    .await?;
                let _ = response.await;
                self.request(|reply| Command::State(WorkspaceKey::from_path(cwd), id.to_owned(), reply))
                    .await
            })
            .await
            .ok_or_else(stopped)?
    }

    pub async fn disconnect_directory(&self, cwd: &Path) {
        if let Ok(closed) =
            self.request(|reply| Command::Disconnect(WorkspaceKey::from_path(cwd), reply)).await
        {
            for connection in closed {
                connection.cancelled().await;
            }
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.request(Command::Shutdown).await;
    }
}

fn stopped() -> McpError {
    McpError::new("工作台正在退出。")
}
