use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use protocol::{McpConnectionStatus, McpServerState, McpToolInfo};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    McpError, McpServerDiscovery, McpTool,
    client::Connection,
    config::{self, Configuration, ServerConfig},
};

type Reply<T> = oneshot::Sender<Result<T, McpError>>;
pub(super) type DiscoveryReply = oneshot::Receiver<McpServerDiscovery>;

pub(super) enum Command {
    List(String, Reply<Vec<McpServerState>>),
    State(String, String, Reply<McpServerState>),
    Update {
        directory: String,
        id: String,
        server: Option<ServerConfig>,
        reply: Reply<Vec<McpServerState>>,
    },
    Discover {
        cwd: PathBuf,
        skip: Vec<String>,
        signal: CancellationToken,
        reply: Reply<Vec<DiscoveryReply>>,
    },
    Reconnect {
        cwd: PathBuf,
        id: String,
        signal: CancellationToken,
        reply: Reply<DiscoveryReply>,
    },
    Disconnect(String, Reply<Vec<CancellationToken>>),
    Shutdown(Reply<()>),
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
    requests: mpsc::UnboundedSender<(CancellationToken, oneshot::Sender<McpServerDiscovery>)>,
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

type Key = (String, String);

#[derive(Default)]
pub(super) struct McpActor {
    slots: BTreeMap<Key, Slot>,
    // Reconnects must wait for a preceding retirement even if it came from a config edit.
    closing: BTreeMap<Key, Vec<SlotShutdown>>,
    workers: JoinSet<()>,
}

impl McpActor {
    pub(super) async fn run(home: PathBuf, mut inbox: mpsc::UnboundedReceiver<Command>) {
        let mut actor = Self::default();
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
            Command::List(directory, reply) => {
                let result = read(home).await.map(|config| self.states(config, &directory));
                let _ = reply.send(result);
            }
            Command::State(directory, id, reply) => {
                let result = read(home).await.and_then(|mut config| {
                    let server = config.servers.remove(&id).ok_or_else(McpError::not_found)?;
                    Ok(self.state(directory, id, server))
                });
                let _ = reply.send(result);
            }
            Command::Update { directory, id, server, reply } => {
                let home = home.to_owned();
                let updated_id = id.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let mut config = config::read(&home)?;
                    if let Some(server) = server {
                        config.servers.insert(updated_id, server);
                    } else {
                        config.servers.remove(&updated_id).ok_or_else(McpError::not_found)?;
                    }
                    config::write(&home, &config)?;
                    Ok(config)
                })
                .await
                .expect("MCP configuration worker completes")
                .map(|config| {
                    self.retire_where(|(_, key_id), slot| {
                        *key_id == id || config.servers.get(key_id) != Some(&slot.config)
                    });
                    self.states(config, &directory)
                });
                let _ = reply.send(result);
            }
            Command::Discover { cwd, skip, signal, reply } => {
                let result = read(home).await.map(|config| {
                    if signal.is_cancelled() {
                        return Vec::new();
                    }
                    self.retire_stale(&config);
                    let directory = app_core::workspace_key(&cwd);
                    config
                        .servers
                        .into_iter()
                        .filter(|(id, _)| !skip.contains(id))
                        .map(|(id, server)| {
                            self.slot((directory.clone(), id), cwd.clone(), server, Status::Idle)
                                .discover(signal.clone())
                        })
                        .collect()
                });
                let _ = reply.send(result);
            }
            Command::Reconnect { cwd, id, signal, reply } => {
                let result = read(home).await.and_then(|config| {
                    if signal.is_cancelled() {
                        return Err(crate::stopped());
                    }
                    let server = config.servers.get(&id).cloned().ok_or_else(McpError::not_found)?;
                    let key = (app_core::workspace_key(&cwd), id);
                    self.retire_stale(&config);
                    self.retire_where(|current, _| current == &key);
                    Ok(self.slot(key, cwd, server, Status::Connecting).discover(signal))
                });
                let _ = reply.send(result);
            }
            Command::Disconnect(directory, reply) => {
                self.retire_where(|(key, _), _| key == &directory);
                let closed = self
                    .closing
                    .iter()
                    .filter(|((key, _), _)| key == &directory)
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
        self.retire_where(|(_, id), slot| config.servers.get(id) != Some(&slot.config));
    }

    fn retire_where(&mut self, predicate: impl FnMut(&Key, &mut Slot) -> bool) {
        for (key, slot) in self.slots.extract_if(.., predicate) {
            slot.shutdown.cancel.cancel();
            self.closing.entry(key).or_default().push(slot.shutdown);
        }
    }

    fn slot(&mut self, key: Key, cwd: PathBuf, config: ServerConfig, initial: Status) -> &Slot {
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
                    connection_worker(key.1, cwd, server, inbox, status_tx, signal).await;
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

    fn states(&self, config: Configuration, directory: &str) -> Vec<McpServerState> {
        config
            .servers
            .into_iter()
            .map(|(id, config)| self.state(directory.to_owned(), id, config))
            .collect()
    }

    fn state(&self, directory: String, id: String, config: ServerConfig) -> McpServerState {
        let slot = self.slots.get(&(directory, id.clone())).filter(|slot| slot.config == config);
        let mut state = McpServerState {
            server: config.into_input(id),
            status: McpConnectionStatus::NotConnected,
            error: None,
            tools: Vec::new(),
        };
        if let Some(slot) = slot {
            match &*slot.status.borrow() {
                Status::Idle => {}
                Status::Connecting => state.status = McpConnectionStatus::Connecting,
                Status::Connected(connection, tools) => {
                    if connection.upgrade().is_some_and(|connection| !connection.is_closed()) {
                        state.status = McpConnectionStatus::Connected;
                        state.tools.clone_from(tools);
                    } else {
                        state.status = McpConnectionStatus::Failed;
                        state.error = Some("连接已断开，下次执行任务时会重新连接。".into());
                    }
                }
                Status::Failed(error) => {
                    state.status = McpConnectionStatus::Failed;
                    state.error = Some(error.clone());
                }
            }
        }
        state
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
    mut inbox: mpsc::UnboundedReceiver<(CancellationToken, oneshot::Sender<McpServerDiscovery>)>,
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
        status.send_replace(Status::Connecting);
        if connection.as_ref().is_some_and(|current| current.is_closed()) {
            close(connection.take()).await;
        }
        let reused = connection.is_some();
        let found = Box::pin(discover(&cwd, &config, &mut connection, &cancel, &signal)).await;
        if cancel.is_cancelled() {
            break;
        }
        if signal.is_cancelled() {
            if !reused && connection.is_some() {
                close(connection.take()).await;
                settled = Status::Idle;
            }
            status.send_replace(settled.clone());
            continue;
        }
        match found {
            None => {
                if !reused && connection.is_some() {
                    close(connection.take()).await;
                    settled = Status::Idle;
                }
                status.send_replace(settled.clone());
            }
            Some(result) => {
                if result.is_err() {
                    close(connection.take()).await;
                }
                let (server, current) = discovery_result(id.clone(), &connection, result);
                settled = current;
                status.send_replace(settled.clone());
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
    Some(listed.map(|mut tools| {
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools
    }))
}

fn discovery_result(
    id: String,
    connection: &Option<Arc<Connection>>,
    result: Result<Vec<rmcp::model::Tool>, McpError>,
) -> (McpServerDiscovery, Status) {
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
            let tools = listed
                .into_iter()
                .map(|tool| {
                    McpTool::new(
                        tool.name.into_owned(),
                        tool.description.map(String::from).unwrap_or_default(),
                        tool.input_schema,
                        Arc::clone(connection),
                    )
                })
                .collect();
            let prompt = connection.instructions().map(|text| format!("MCP server {id}:\n{text}"));
            (
                McpServerDiscovery { id, tools, prompt, error: None },
                Status::Connected(Arc::downgrade(connection), catalog),
            )
        }
        Err(error) => {
            let error = error.to_string();
            tracing::warn!(server_id = %id, %error, "MCP server discovery failed");
            let prompt = format!("Unavailable MCP server {id}:\n{error}");
            (
                McpServerDiscovery {
                    id,
                    tools: Vec::new(),
                    prompt: Some(prompt),
                    error: Some(error.clone()),
                },
                Status::Failed(error),
            )
        }
    }
}

async fn close(connection: Option<Arc<Connection>>) {
    if let Some(connection) = connection {
        connection.close().await;
    }
}
