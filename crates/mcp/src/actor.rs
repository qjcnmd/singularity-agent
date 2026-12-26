use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use app_core::{ConfigEpoch, WorkspaceKey};
use protocol::{McpConnectionState, McpServerState, McpToolInfo};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    McpError, McpServerDiscovery, McpTool,
    client::Connection,
    config::{self, Configuration, Entry, ServerConfig},
    result::{
        DiscoveryRequest, DiscoveryResult, ReconnectSender, ServerContract, SharedServerSlot, ToolContract,
    },
};

type Reply<T> = oneshot::Sender<Result<T, McpError>>;
pub(super) type DiscoveryReply = oneshot::Receiver<DiscoveryResult>;

pub(super) enum ServerFilter {
    Only(Vec<String>),
    Except(Vec<String>),
}

pub(super) enum Command {
    List(WorkspaceKey, Reply<Vec<McpServerState>>),
    State(WorkspaceKey, String, Reply<McpServerState>),
    Update {
        workspace: WorkspaceKey,
        id: String,
        server: Option<ServerConfig>,
        reply: Reply<Vec<McpServerState>>,
    },
    Discover {
        cwd: PathBuf,
        filter: ServerFilter,
        signal: CancellationToken,
        reply: Reply<DiscoveryBatch>,
    },
    Reconnect {
        cwd: PathBuf,
        id: String,
        signal: CancellationToken,
        reply: Reply<DiscoveryReply>,
    },
    Disconnect(WorkspaceKey, Reply<Vec<CancellationToken>>),
    Shutdown(Reply<()>),
}

pub(super) struct DiscoveryBatch {
    pub(super) configured: Vec<String>,
    pub(super) replies: Vec<DiscoveryReply>,
}

#[derive(Clone, Default)]
enum Status {
    #[default]
    Idle,
    Connecting,
    Connected(Weak<Connection>, Vec<McpToolInfo>),
    Failed(String),
}

struct Slot {
    config: ServerConfig,
    status: watch::Receiver<Status>,
    requests: ReconnectSender,
    shutdown: SlotShutdown,
}

struct SlotShutdown {
    cancel: CancellationToken,
    closed: CancellationToken,
}

impl Slot {
    fn discover(&self, signal: CancellationToken) -> DiscoveryReply {
        let (reply, response) = oneshot::channel();
        let _ = self.requests.send((signal, reply));
        response
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SlotKey {
    workspace: WorkspaceKey,
    server_id: String,
}

#[derive(Default)]
pub(super) struct McpActor {
    slots: BTreeMap<SlotKey, Slot>,
    // Reconnects must wait for a preceding retirement even if it came from a config edit.
    closing: BTreeMap<SlotKey, Vec<SlotShutdown>>,
    workers: JoinSet<()>,
    epoch: ConfigEpoch,
}

impl McpActor {
    pub(super) async fn run(home: PathBuf, epoch: ConfigEpoch, mut inbox: mpsc::UnboundedReceiver<Command>) {
        let mut actor = Self { epoch, ..Self::default() };
        let shutdown = loop {
            tokio::select! {
                command = inbox.recv() => match command {
                    Some(Command::Shutdown(reply)) => break Some(reply),
                    Some(command) => actor.handle(&home, command).await,
                    None => break None,
                },
                result = actor.workers.join_next(), if !actor.workers.is_empty() => {
                    if let Some(Err(error)) = result {
                        tracing::warn!(%error, "MCP connection worker failed");
                    }
                    actor.closing.retain(|_, slots| {
                        slots.retain(|slot| !slot.closed.is_cancelled());
                        !slots.is_empty()
                    });
                }
            }
        };
        for slot in actor.slots.values() {
            slot.shutdown.cancel.cancel();
        }
        for slot in actor.closing.values().flatten() {
            slot.cancel.cancel();
        }
        while actor.workers.join_next().await.is_some() {}
        if let Some(reply) = shutdown {
            let _ = reply.send(Ok(()));
        }
    }

    async fn handle(&mut self, home: &Path, command: Command) {
        match command {
            Command::List(workspace, reply) => {
                let result = read(home).await.map(|config| self.states(&config, &workspace));
                let _ = reply.send(result);
            }
            Command::State(workspace, id, reply) => {
                let result = read(home).await.and_then(|mut config| {
                    let entry = config.servers.remove(&id).ok_or_else(McpError::not_found)?;
                    Ok(self.state(workspace, &id, &entry))
                });
                let _ = reply.send(result);
            }
            Command::Update { workspace, id, server, reply } => {
                let home = home.to_owned();
                let updated_id = id.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let mut config = config::read(&home)?;
                    if let Some(server) = server {
                        let resolved = config::resolve_reuse(config.servers.get(&updated_id), server)?;
                        resolved.validate(&updated_id)?;
                        config.servers.insert(updated_id, Entry::Valid(resolved));
                    } else {
                        config.servers.remove(&updated_id).ok_or_else(McpError::not_found)?;
                    }
                    config::write(&home, &config)?;
                    Ok(config)
                })
                .await
                .expect("MCP configuration worker completes")
                .map(|config| {
                    self.retire_where(|key, slot| {
                        key.server_id == id
                            || config.servers.get(&key.server_id).and_then(Entry::valid) != Some(&slot.config)
                    });
                    self.epoch.bump();
                    self.states(&config, &workspace)
                });
                let _ = reply.send(result);
            }
            Command::Discover { cwd, filter, signal, reply } => {
                let result = read(home).await.map(|config| {
                    if signal.is_cancelled() {
                        return DiscoveryBatch {
                            configured: Vec::new(),
                            replies: Vec::new(),
                        };
                    }
                    self.retire_stale(&config);
                    let workspace = WorkspaceKey::from_path(&cwd);
                    let configured = config.servers.keys().cloned().collect();
                    let mut replies = Vec::new();
                    for (server_id, entry) in config.servers {
                        let selected = match &filter {
                            ServerFilter::Only(ids) => ids.contains(&server_id),
                            ServerFilter::Except(ids) => !ids.contains(&server_id),
                        };
                        if !selected {
                            continue;
                        }
                        match entry {
                            Entry::Valid(server) => {
                                let key = SlotKey { workspace: workspace.clone(), server_id };
                                replies.push(
                                    self.slot(key, cwd.clone(), server, Status::Idle)
                                        .discover(signal.clone()),
                                );
                            }
                            Entry::Invalid { error, .. } => {
                                let (reply, response) = oneshot::channel();
                                let _ = reply
                                    .send(Err((server_id, McpError::new(format!("MCP 配置无效：{error}")))));
                                replies.push(response);
                            }
                        }
                    }
                    DiscoveryBatch { configured, replies }
                });
                let _ = reply.send(result);
            }
            Command::Reconnect { cwd, id, signal, reply } => {
                let result = read(home).await.and_then(|config| {
                    if signal.is_cancelled() {
                        return Err(crate::stopped());
                    }
                    let server = match config.servers.get(&id) {
                        Some(Entry::Valid(server)) => server.clone(),
                        Some(Entry::Invalid { error, .. }) => {
                            return Err(McpError::new(format!("MCP 配置无效：{error}")));
                        }
                        None => return Err(McpError::not_found()),
                    };
                    let key = SlotKey {
                        workspace: WorkspaceKey::from_path(&cwd),
                        server_id: id,
                    };
                    self.retire_stale(&config);
                    self.retire_where(|current, _| current == &key);
                    self.epoch.bump();
                    Ok(self.slot(key, cwd, server, Status::Connecting).discover(signal))
                });
                let _ = reply.send(result);
            }
            Command::Disconnect(workspace, reply) => {
                self.retire_where(|key, _| key.workspace == workspace);
                let closed = self
                    .closing
                    .iter()
                    .filter(|(key, _)| key.workspace == workspace)
                    .flat_map(|(_, slots)| slots)
                    .map(|slot| {
                        slot.cancel.cancel();
                        slot.closed.clone()
                    })
                    .collect();
                let _ = reply.send(Ok(closed));
            }
            Command::Shutdown(_) => unreachable!("shutdown handled by mailbox loop"),
        }
    }

    fn retire_stale(&mut self, config: &Configuration) {
        self.retire_where(|key, slot| {
            config.servers.get(&key.server_id).and_then(Entry::valid) != Some(&slot.config)
        });
    }

    fn retire_where(&mut self, predicate: impl FnMut(&SlotKey, &mut Slot) -> bool) {
        let mut retired = false;
        for (key, slot) in self.slots.extract_if(.., predicate) {
            retired = true;
            slot.shutdown.cancel.cancel();
            self.closing.entry(key).or_default().push(slot.shutdown);
        }
        if retired {
            self.epoch.bump();
        }
    }

    fn slot(&mut self, key: SlotKey, cwd: PathBuf, config: ServerConfig, initial: Status) -> &Slot {
        self.slots.entry(key.clone()).or_insert_with(|| {
            let wait_for: Vec<_> =
                self.closing.get(&key).into_iter().flatten().map(|slot| slot.closed.clone()).collect();
            let (requests, inbox) = mpsc::unbounded_channel();
            let (status_tx, status) = watch::channel(initial);
            let cancel = CancellationToken::new();
            let closed = CancellationToken::new();
            let done = closed.clone().drop_guard();
            let signal = cancel.clone();
            let server = config.clone();
            let reconnect = requests.clone();
            self.workers.spawn(async move {
                let _done = done;
                let ready = signal
                    .run_until_cancelled(async {
                        for previous in wait_for {
                            previous.cancelled().await;
                        }
                    })
                    .await;
                if ready.is_some() {
                    connection_worker(key.server_id, cwd, server, inbox, reconnect, status_tx, signal).await;
                }
            });
            Slot {
                config,
                requests,
                status,
                shutdown: SlotShutdown { cancel, closed },
            }
        })
    }

    fn states(&self, config: &Configuration, workspace: &WorkspaceKey) -> Vec<McpServerState> {
        config
            .servers
            .iter()
            .map(|(id, entry)| self.state(workspace.clone(), id, entry))
            .collect()
    }

    fn state(&self, workspace: WorkspaceKey, id: &str, entry: &Entry) -> McpServerState {
        let key = SlotKey { workspace, server_id: id.to_owned() };
        let connection = if let Some(error) = entry.error() {
            McpConnectionState::Failed {
                error: format!("MCP 配置无效：{error}")
            }
        } else {
            match self.slots.get(&key).filter(|slot| entry.valid() == Some(&slot.config)) {
                None => McpConnectionState::NotConnected,
                Some(slot) => match &*slot.status.borrow() {
                    Status::Idle => McpConnectionState::NotConnected,
                    Status::Connecting => McpConnectionState::Connecting,
                    Status::Connected(connection, tools) => {
                        if connection.upgrade().is_some_and(|connection| !connection.is_closed()) {
                            McpConnectionState::Connected { tools: tools.clone() }
                        } else {
                            McpConnectionState::Failed {
                                error: "连接已断开，下次执行任务时会重新连接。".into(),
                            }
                        }
                    }
                    Status::Failed(error) => McpConnectionState::Failed { error: error.clone() },
                },
            }
        };
        McpServerState { server: entry.input(id), connection }
    }
}

async fn read(home: &Path) -> Result<Configuration, McpError> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || config::read(&home))
        .await
        .expect("MCP configuration worker completes")
}

async fn connection_worker(
    id: String,
    cwd: PathBuf,
    config: ServerConfig,
    mut inbox: mpsc::UnboundedReceiver<DiscoveryRequest>,
    reconnect: ReconnectSender,
    status: watch::Sender<Status>,
    cancel: CancellationToken,
) {
    let mut connection: Option<Arc<Connection>> = None;
    let mut settled = Status::Idle;
    while let Some(Some((signal, reply))) = cancel.run_until_cancelled(inbox.recv()).await {
        if signal.is_cancelled() {
            status.send_replace(settled.clone());
            continue;
        }
        let dead = connection.as_ref().is_some_and(|current| current.is_closed());
        if connection.is_none() || dead {
            status.send_replace(Status::Connecting);
        }
        if dead {
            close(connection.take()).await;
        }
        let reused = connection.is_some();
        let found = Box::pin(discover(&cwd, &config, &mut connection, &cancel, &signal)).await;
        if cancel.is_cancelled() {
            break;
        }
        match found.filter(|_| !signal.is_cancelled()) {
            None => {
                if !reused && connection.is_some() {
                    close(connection.take()).await;
                    settled = Status::Idle;
                }
                status.send_replace(settled.clone());
            }
            Some(result) => {
                let keep_live = reused
                    && result.as_ref().is_err_and(|error| !error.is_contract_changed())
                    && connection.as_ref().is_some_and(|current| !current.is_closed());
                if result.is_err() && !keep_live {
                    close(connection.take()).await;
                }
                let (server, current) = discovery_result(id.clone(), &connection, &reconnect, result);
                if !keep_live {
                    settled = current;
                    status.send_replace(settled.clone());
                }
                let _ = reply.send(server);
            }
        }
    }
    close(connection).await;
}

async fn discover(
    cwd: &Path,
    config: &ServerConfig,
    connection: &mut Option<Arc<Connection>>,
    cancel: &CancellationToken,
    signal: &CancellationToken,
) -> Option<Result<Vec<rmcp::model::Tool>, McpError>> {
    if connection.is_none() {
        let connected = match Connection::connect(cwd, config.clone(), cancel, signal).await {
            Ok(connected) => connected,
            Err(error) => {
                return (!cancel.is_cancelled() && !signal.is_cancelled()).then_some(Err(error));
            }
        };
        *connection = Some(Arc::new(connected));
    }
    let current = connection.as_ref().expect("MCP handshake installed the connection");
    let listed = Box::pin(cancel.run_until_cancelled(signal.run_until_cancelled(current.tools()))).await??;
    Some(listed.and_then(|mut tools| {
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        // Lookup by name and the reconnect snapshot must agree on the same contract.
        if tools
            .array_windows()
            .any(|[a, b]| a.name == b.name && tool_contract(a) != tool_contract(b))
        {
            return Err(McpError::contract_changed("MCP 服务器返回了定义冲突的同名工具。"));
        }
        Ok(tools)
    }))
}

fn read_only_of(tool: &rmcp::model::Tool) -> bool {
    tool.annotations.as_ref().and_then(|ann| ann.read_only_hint).unwrap_or(false)
}

fn tool_contract(tool: &rmcp::model::Tool) -> ToolContract {
    ToolContract {
        parameters_schema: Arc::clone(&tool.input_schema),
        read_only: read_only_of(tool),
    }
}

fn discovery_result(
    id: String,
    connection: &Option<Arc<Connection>>,
    reconnect: &ReconnectSender,
    result: Result<Vec<rmcp::model::Tool>, McpError>,
) -> (DiscoveryResult, Status) {
    match result {
        Ok(listed) => {
            let connection = connection.as_ref().expect("successful discovery owns a connection");
            let catalog = listed
                .iter()
                .map(|tool| McpToolInfo {
                    name: tool.name.to_string(),
                    description: tool.description.as_deref().unwrap_or_default().into(),
                })
                .collect();
            let contract: ServerContract =
                listed.iter().map(|tool| (tool.name.to_string(), tool_contract(tool))).collect();
            let shared_slot = Arc::new(SharedServerSlot::new(id.clone(), contract, Arc::clone(connection)));
            let tools = listed
                .into_iter()
                .map(|tool| {
                    let read_only = read_only_of(&tool);
                    McpTool::new(
                        tool.name.into_owned(),
                        tool.description.map(String::from).unwrap_or_default(),
                        tool.input_schema,
                        read_only,
                        Arc::clone(&shared_slot),
                        reconnect.clone(),
                    )
                })
                .collect();
            let prompt = connection.instructions().map(|text| format!("MCP server {id}:\n{text}"));
            (
                Ok(McpServerDiscovery { id, tools, prompt, error: None }),
                Status::Connected(Arc::downgrade(connection), catalog),
            )
        }
        Err(error) => {
            tracing::warn!(server_id = %id, %error, "MCP server discovery failed");
            let status = Status::Failed(error.to_string());
            (Err((id, error)), status)
        }
    }
}

async fn close(connection: Option<Arc<Connection>>) {
    if let Some(connection) = connection {
        connection.close().await;
    }
}
