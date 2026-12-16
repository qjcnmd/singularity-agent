use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::Path,
    pin::Pin,
    sync::Arc,
};

use agent::agent::UserInput;
use app_core::WorkspaceKey;
use protocol::{RpcError, SessionStartParams};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use super::{AppServer, blocking, conversation_error, session_busy, stopping, storage_error};
use crate::runtime::{Conversation, ConversationError};

const MAX_CACHED_SESSIONS: usize = 16;
type Reply<T> = oneshot::Sender<Result<T, RpcError>>;
type Action = Box<dyn FnOnce(&mut RegistryActor) + Send>;
type Publication = Pin<Box<dyn Future<Output = ()> + Send>>;
pub(super) type StartedSession = (
    Arc<Conversation>,
    oneshot::Receiver<Result<protocol::SessionStartResult, ConversationError>>,
);

pub(super) enum Command {
    Apply(Action),
    Shutdown,
}

struct Entry {
    session: Arc<Conversation>,
    last_access: u64,
}

struct Opening {
    sequence: u64,
    waiters: Vec<Reply<Arc<Conversation>>>,
}

struct Evicting {
    workspace_key: WorkspaceKey,
    waiters: Vec<(Arc<AppServer>, Reply<Arc<Conversation>>)>,
}

enum SessionSlot {
    Cached(Entry),
    Opening(Opening),
    Creating { workspace_key: WorkspaceKey },
    Evicting(Evicting),
    Deleting { prior: Option<Entry> },
}

pub(super) struct RegistryActor {
    slots: HashMap<String, SessionSlot>,
    removing_workspaces: HashSet<WorkspaceKey>,
    workspace_removals: HashMap<WorkspaceKey, u64>,
    sequence: u64,
    work: JoinSet<Action>,
    publisher: mpsc::UnboundedSender<Publication>,
    shutting_down: bool,
}

impl RegistryActor {
    pub(super) async fn run(mut inbox: mpsc::UnboundedReceiver<Command>, finished: CancellationToken) {
        let _finished = finished.drop_guard();
        let (publisher, mut publications) = mpsc::unbounded_channel::<Publication>();
        let publish = tokio::spawn(async move {
            while let Some(job) = publications.recv().await {
                job.await;
            }
        });
        let mut actor = Self {
            slots: HashMap::new(),
            removing_workspaces: HashSet::new(),
            workspace_removals: HashMap::new(),
            sequence: 0,
            work: JoinSet::new(),
            publisher,
            shutting_down: false,
        };
        let mut receiving = true;
        while receiving || !actor.work.is_empty() {
            tokio::select! {
                command = inbox.recv(), if receiving => match command {
                    Some(Command::Apply(action)) => {
                        if !actor.shutting_down {
                            action(&mut actor);
                        }
                    }
                    Some(Command::Shutdown) => {
                        actor.shutting_down = true;
                        inbox.close();
                    }
                    None => receiving = false,
                },
                result = actor.work.join_next(), if !actor.work.is_empty() => {
                    result.expect("registry has pending work").expect("registry worker completes")(&mut actor);
                }
            }
        }
        drop(actor.publisher);
        publish.await.expect("application publisher completes");
        let mut stops = JoinSet::new();
        for slot in actor.slots.into_values() {
            match slot {
                SessionSlot::Cached(entry) | SessionSlot::Deleting { prior: Some(entry) } => {
                    stops.spawn(stop(entry.session));
                }
                SessionSlot::Opening(_)
                | SessionSlot::Creating { .. }
                | SessionSlot::Evicting(_)
                | SessionSlot::Deleting { prior: None } => {}
            }
        }
        while let Some(result) = stops.join_next().await {
            result.expect("session shutdown completes");
        }
    }

    // Run I/O and cross-actor requests independently, then apply the result on the registry mailbox.
    fn run_job<T: Send + 'static>(
        &mut self,
        job: impl Future<Output = T> + Send + 'static,
        complete: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.work.spawn(async move {
            let result = job.await;
            Box::new(move |actor: &mut Self| complete(actor, result)) as Action
        });
    }

    pub(super) fn publish(&self, future: impl Future<Output = ()> + Send + 'static) {
        let _ = self.publisher.send(Box::pin(future));
    }

    pub(super) fn sessions(&self) -> Vec<Arc<Conversation>> {
        self.slots
            .values()
            .filter_map(|slot| match slot {
                SessionSlot::Cached(entry) | SessionSlot::Deleting { prior: Some(entry) } => {
                    Some(Arc::clone(&entry.session))
                }
                _ => None,
            })
            .collect()
    }

    fn cached_count(&self) -> usize {
        self.slots
            .values()
            .filter(|slot| matches!(slot, SessionSlot::Cached(_) | SessionSlot::Deleting { prior: Some(_) }))
            .count()
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    fn insert(&mut self, session: Arc<Conversation>) -> Arc<Conversation> {
        while self.cached_count() >= MAX_CACHED_SESSIONS {
            let oldest = self
                .slots
                .iter()
                .filter_map(|(id, slot)| match slot {
                    SessionSlot::Cached(entry)
                        if Arc::strong_count(&entry.session) == 1
                            && !self
                                .removing_workspaces
                                .contains(&WorkspaceKey::from_path(Path::new(&entry.session.cwd)))
                            && entry.session.can_evict() =>
                    {
                        Some((id, entry.last_access))
                    }
                    _ => None,
                })
                .min_by_key(|(_, last_access)| *last_access)
                .map(|(id, _)| id.clone());
            let Some(id) = oldest else { break };
            let Some(SessionSlot::Cached(entry)) = self.slots.remove(&id) else {
                unreachable!("selected session is cached");
            };
            let ws_key = WorkspaceKey::from_path(Path::new(&entry.session.cwd));
            self.slots.insert(
                id.clone(),
                SessionSlot::Evicting(Evicting {
                    workspace_key: ws_key,
                    waiters: Vec::new(),
                }),
            );
            self.run_job(stop(entry.session), move |actor, ()| {
                if let Some(SessionSlot::Evicting(evicted)) = actor.slots.remove(&id) {
                    for (app, reply) in evicted.waiters {
                        if actor.shutting_down {
                            let _ = reply.send(Err(stopping()));
                        } else {
                            actor.open(app, id.clone(), reply);
                        }
                    }
                }
            });
        }
        let id = session.thread_id.clone();
        let handle = Arc::clone(&session);
        let last_access = self.next_sequence();
        self.slots.insert(id, SessionSlot::Cached(Entry { session, last_access }));
        handle
    }

    pub(super) fn cached(&mut self, id: &str) -> Result<Option<Arc<Conversation>>, RpcError> {
        let access = self.next_sequence();
        match self.slots.get_mut(id) {
            Some(SessionSlot::Deleting { .. }) => Err(session_busy()),
            Some(SessionSlot::Cached(entry)) => {
                if self.removing_workspaces.contains(&WorkspaceKey::from_path(Path::new(&entry.session.cwd)))
                {
                    return Err(session_busy());
                }
                entry.last_access = access;
                Ok(Some(Arc::clone(&entry.session)))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn open(&mut self, app: Arc<AppServer>, id: String, reply: Reply<Arc<Conversation>>) {
        if self.shutting_down {
            let _ = reply.send(Err(stopping()));
            return;
        }
        let access = self.next_sequence();
        match self.slots.get_mut(&id) {
            Some(SessionSlot::Cached(entry)) => {
                if self.removing_workspaces.contains(&WorkspaceKey::from_path(Path::new(&entry.session.cwd)))
                {
                    let _ = reply.send(Err(session_busy()));
                } else {
                    entry.last_access = access;
                    let _ = reply.send(Ok(Arc::clone(&entry.session)));
                }
                return;
            }
            Some(SessionSlot::Deleting { .. } | SessionSlot::Creating { .. }) => {
                let _ = reply.send(Err(session_busy()));
                return;
            }
            Some(SessionSlot::Evicting(evicting)) => {
                evicting.waiters.push((app, reply));
                return;
            }
            Some(SessionSlot::Opening(open)) => {
                open.waiters.push(reply);
                return;
            }
            None => {}
        }
        let sequence = access;
        self.slots
            .insert(id.clone(), SessionSlot::Opening(Opening { sequence, waiters: vec![reply] }));
        let load_id = id.clone();
        self.run_job(
            async move {
                let store = app.store.clone();
                let (session, file_reads) = blocking(move || {
                    let session = store.open_session(&load_id)?;
                    let file_reads = agent::tools::FileReadTracker::hydrated(session.data());
                    Ok((session, file_reads))
                })
                .await
                .map_err(storage_error)?;
                Ok(app.new_conversation(session, file_reads))
            },
            move |actor, result: Result<Arc<Conversation>, RpcError>| {
                if !matches!(actor.slots.get(&id), Some(SessionSlot::Opening(open)) if open.sequence == sequence)
                {
                    if let Ok(session) = result {
                        actor.run_job(stop(session), |_, ()| {});
                    }
                    return;
                }
                let Some(SessionSlot::Opening(open)) = actor.slots.remove(&id) else {
                    unreachable!("open is current");
                };
                if actor.shutting_down {
                    if let Ok(session) = result {
                        actor.run_job(stop(session), |_, ()| {});
                    }
                    for waiter in open.waiters {
                        let _ = waiter.send(Err(stopping()));
                    }
                    return;
                }
                let result = result.and_then(|session| {
                    let ws_key = WorkspaceKey::from_path(Path::new(&session.cwd));
                    let removed = actor.removing_workspaces.contains(&ws_key)
                        || actor.workspace_removals.get(&ws_key).is_some_and(|&at| at > sequence);
                    if removed {
                        actor.run_job(stop(session), |_, ()| {});
                        return Err(session_busy());
                    }
                    Ok(actor.insert(session))
                });
                for waiter in open.waiters {
                    let response = match &result {
                        Ok(session) => Ok(Arc::clone(session)),
                        Err(error) => Err(RpcError::new(&error.message)),
                    };
                    let _ = waiter.send(response);
                }
            },
        );
    }

    pub(super) fn start(
        &mut self,
        app: Arc<AppServer>,
        root: String,
        params: SessionStartParams,
        input: UserInput,
        reply: Reply<StartedSession>,
    ) {
        if self.shutting_down {
            let _ = reply.send(Err(stopping()));
            return;
        }
        let key = WorkspaceKey::from_path(Path::new(&root));
        if self.removing_workspaces.contains(&key) {
            let _ = reply.send(Err(workspace_busy(&root)));
            return;
        }
        let thread_id = uuid::Uuid::now_v7();
        let id = thread_id.to_string();
        self.slots.insert(id.clone(), SessionSlot::Creating { workspace_key: key });
        self.run_job(
            async move {
                let prepare = Arc::clone(&app);
                let manager = blocking(move || {
                    let workspace = prepare.workspace(&root)?;
                    prepare
                        .store
                        .create(
                            Path::new(&workspace.root),
                            thread_id,
                            params.selection,
                            params.disabled_modules,
                        )
                        .map_err(storage_error)
                })
                .await?;
                Ok(app.new_conversation(manager, agent::tools::FileReadTracker::default()))
            },
            move |actor, result: Result<Arc<Conversation>, RpcError>| {
                actor.slots.remove(&id);
                if actor.shutting_down {
                    if let Ok(session) = result {
                        actor.run_job(stop(session), |_, ()| {});
                    }
                    let _ = reply.send(Err(stopping()));
                    return;
                }
                let result = result.map(|session| {
                    let session = actor.insert(session);
                    let started = session.start_initial(input);
                    (session, started)
                });
                let _ = reply.send(result);
            },
        );
    }

    pub(super) fn delete(&mut self, app: Arc<AppServer>, id: String, reply: Reply<()>) {
        match self.slots.get(&id) {
            Some(SessionSlot::Creating { .. } | SessionSlot::Evicting(_) | SessionSlot::Deleting { .. }) => {
                let _ = reply.send(Err(session_busy()));
                return;
            }
            Some(SessionSlot::Cached(entry))
                if self
                    .removing_workspaces
                    .contains(&WorkspaceKey::from_path(Path::new(&entry.session.cwd))) =>
            {
                let _ = reply.send(Err(session_busy()));
                return;
            }
            Some(SessionSlot::Cached(_) | SessionSlot::Opening(_)) | None => {}
        }
        let prior = match self.slots.remove(&id) {
            Some(SessionSlot::Opening(open)) => {
                for waiter in open.waiters {
                    let _ = waiter.send(Err(session_busy()));
                }
                None
            }
            Some(SessionSlot::Cached(entry)) => Some(entry),
            _ => None,
        };
        let session = prior.as_ref().map(|entry| Arc::clone(&entry.session));
        self.slots.insert(id.clone(), SessionSlot::Deleting { prior });
        let delete_id = id.clone();
        let store = app.store.clone();
        self.run_job(
            async move {
                let result = async {
                    if let Some(session) = &session {
                        session.quiesce().await.map_err(conversation_error)?;
                    }
                    blocking(move || store.delete(&delete_id)).await.map_err(storage_error)
                }
                .await;
                if let Some(session) = session {
                    if result.is_ok() {
                        stop(session).await;
                    } else {
                        session.clear_closing().await;
                    }
                }
                result
            },
            move |actor, result| {
                let prior = match actor.slots.remove(&id) {
                    Some(SessionSlot::Deleting { prior }) => prior,
                    _ => None,
                };
                match result {
                    Ok(()) => {
                        if actor.shutting_down {
                            let _ = reply.send(Ok(()));
                        } else {
                            actor.publish_snapshot(app, (), reply);
                        }
                    }
                    Err(error) => {
                        if let Some(entry) = prior {
                            actor.slots.insert(id, SessionSlot::Cached(entry));
                        }
                        let _ = reply.send(Err(error));
                    }
                }
            },
        );
    }

    pub(super) fn remove_workspace(&mut self, app: Arc<AppServer>, root: String, reply: Reply<()>) {
        let key = WorkspaceKey::from_path(Path::new(&root));
        let busy = self.slots.values().any(|slot| match slot {
            SessionSlot::Creating { workspace_key } => workspace_key == &key,
            SessionSlot::Evicting(evicting) => evicting.workspace_key == key,
            SessionSlot::Deleting { prior: Some(entry) } => {
                WorkspaceKey::from_path(Path::new(&entry.session.cwd)) == key
            }
            _ => false,
        });
        if busy || !self.removing_workspaces.insert(key.clone()) {
            let _ = reply.send(Err(workspace_busy(&root)));
            return;
        }
        let sessions: Vec<_> = self
            .slots
            .values()
            .filter_map(|slot| match slot {
                SessionSlot::Cached(entry)
                    if WorkspaceKey::from_path(Path::new(&entry.session.cwd)) == key =>
                {
                    Some(Arc::clone(&entry.session))
                }
                _ => None,
            })
            .collect();
        let removal = Arc::clone(&app);
        self.run_job(
            async move {
                let mut marked = Vec::new();
                let result = async {
                    for session in &sessions {
                        if !session.try_mark_closing_if_idle().await {
                            return Err(workspace_busy(&root));
                        }
                        marked.push(Arc::clone(session));
                    }
                    let store = removal.store.clone();
                    let removed = root.clone();
                    blocking(move || store.remove_workspace(&removed)).await.map_err(storage_error)
                }
                .await;
                if result.is_ok() {
                    let mut stops = JoinSet::new();
                    for session in marked {
                        stops.spawn(stop(session));
                    }
                    while let Some(result) = stops.join_next().await {
                        result.expect("removed session stops");
                    }
                    removal.mcp.disconnect_directory(Path::new(&root)).await;
                } else {
                    for session in marked {
                        session.clear_closing().await;
                    }
                }
                result
            },
            move |actor, result| {
                actor.removing_workspaces.remove(&key);
                match result {
                    Ok(()) => {
                        let commit_seq = actor.next_sequence();
                        actor.workspace_removals.insert(key.clone(), commit_seq);
                        actor.slots.retain(|_, slot| match slot {
                            SessionSlot::Cached(entry) => {
                                WorkspaceKey::from_path(Path::new(&entry.session.cwd)) != key
                            }
                            _ => true,
                        });
                        if actor.shutting_down {
                            let _ = reply.send(Ok(()));
                        } else {
                            actor.publish_snapshot(app, (), reply);
                        }
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            },
        );
    }

    pub(super) fn publish_snapshot<T: Send + 'static>(&self, app: Arc<AppServer>, value: T, reply: Reply<T>) {
        let sessions = self.sessions();
        self.publish(async move {
            app.publish_app_snapshot(sessions).await;
            let _ = reply.send(Ok(value));
        });
    }
}

async fn stop(session: Arc<Conversation>) {
    if let Err(error) = session.stop().await {
        tracing::warn!(%error, "session shutdown reported an error");
    }
}

fn workspace_busy(root: &str) -> RpcError {
    RpcError::new(format!("项目 {root} 仍有运行中的任务、后台命令或待处理输入。"))
}
