use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::Path,
    pin::Pin,
    sync::Arc,
};

use agent::agent::UserInput;
use protocol::{RpcError, SessionStartParams};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use super::{AppServer, blocking, conversation_error, session_busy, storage_error};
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
    workspace_key: String,
    waiters: Vec<(Arc<AppServer>, Reply<Arc<Conversation>>)>,
}

pub(super) struct RegistryActor {
    sessions: HashMap<String, Entry>,
    opening: HashMap<String, Opening>,
    evicting: HashMap<String, Evicting>,
    deleting_sessions: HashSet<String>,
    removing_workspaces: HashSet<String>,
    workspace_removals: HashMap<String, u64>,
    creating_sessions: HashMap<String, String>,
    sequence: u64,
    work: JoinSet<Action>,
    publisher: mpsc::UnboundedSender<Publication>,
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
            sessions: HashMap::new(),
            opening: HashMap::new(),
            evicting: HashMap::new(),
            deleting_sessions: HashSet::new(),
            removing_workspaces: HashSet::new(),
            workspace_removals: HashMap::new(),
            creating_sessions: HashMap::new(),
            sequence: 0,
            work: JoinSet::new(),
            publisher,
        };
        let mut receiving = true;
        while receiving || !actor.work.is_empty() {
            tokio::select! {
                command = inbox.recv(), if receiving => match command {
                    Some(Command::Apply(action)) => action(&mut actor),
                    Some(Command::Shutdown) => inbox.close(),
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
        for entry in actor.sessions.into_values() {
            stops.spawn(stop(entry.session));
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
        self.sessions.values().map(|entry| Arc::clone(&entry.session)).collect()
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    fn insert(&mut self, session: Arc<Conversation>) -> Arc<Conversation> {
        while self.sessions.len() >= MAX_CACHED_SESSIONS {
            let oldest = self
                .sessions
                .iter()
                .filter(|(id, entry)| {
                    Arc::strong_count(&entry.session) == 1
                        && !self.deleting_sessions.contains(*id)
                        && !self
                            .removing_workspaces
                            .contains(&app_core::workspace_key(Path::new(&entry.session.cwd)))
                        && entry.session.can_evict()
                })
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(id, _)| id.clone());
            let Some(id) = oldest else { break };
            let entry = self.sessions.remove(&id).expect("selected session is cached");
            let ws_key = app_core::workspace_key(Path::new(&entry.session.cwd));
            self.evicting.insert(
                id.clone(),
                Evicting {
                    workspace_key: ws_key,
                    waiters: Vec::new(),
                },
            );
            self.run_job(stop(entry.session), move |actor, ()| {
                if let Some(evicted) = actor.evicting.remove(&id) {
                    for (app, reply) in evicted.waiters {
                        actor.open(app, id.clone(), reply);
                    }
                }
            });
        }
        let id = session.thread_id.clone();
        let handle = Arc::clone(&session);
        let last_access = self.next_sequence();
        self.sessions.insert(id, Entry { session, last_access });
        handle
    }

    pub(super) fn cached(&mut self, id: &str) -> Result<Option<Arc<Conversation>>, RpcError> {
        if self.deleting_sessions.contains(id) {
            return Err(session_busy());
        }
        let access = self.next_sequence();
        let Some(entry) = self.sessions.get_mut(id) else {
            return Ok(None);
        };
        if self.removing_workspaces.contains(&app_core::workspace_key(Path::new(&entry.session.cwd))) {
            return Err(session_busy());
        }
        entry.last_access = access;
        Ok(Some(Arc::clone(&entry.session)))
    }

    pub(super) fn open(&mut self, app: Arc<AppServer>, id: String, reply: Reply<Arc<Conversation>>) {
        match self.cached(&id) {
            Ok(None) => {}
            Ok(Some(session)) => {
                let _ = reply.send(Ok(session));
                return;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        }
        if self.creating_sessions.contains_key(&id) {
            let _ = reply.send(Err(session_busy()));
            return;
        }
        if let Some(evicting) = self.evicting.get_mut(&id) {
            evicting.waiters.push((app, reply));
            return;
        }
        if let Some(open) = self.opening.get_mut(&id) {
            open.waiters.push(reply);
            return;
        }
        let sequence = self.next_sequence();
        self.opening.insert(id.clone(), Opening { sequence, waiters: vec![reply] });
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
                if actor.opening.get(&id).is_none_or(|open| open.sequence != sequence) {
                    if let Ok(session) = result {
                        actor.run_job(stop(session), |_, ()| {});
                    }
                    return;
                }
                let open = actor.opening.remove(&id).expect("open is current");
                let result = result.and_then(|session| {
                    let ws_key = app_core::workspace_key(Path::new(&session.cwd));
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
        let key = app_core::workspace_key(Path::new(&root));
        if self.removing_workspaces.contains(&key) {
            let _ = reply.send(Err(workspace_busy(&root)));
            return;
        }
        let thread_id = uuid::Uuid::now_v7();
        let id = thread_id.to_string();
        self.creating_sessions.insert(id.clone(), key);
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
                actor.creating_sessions.remove(&id);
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
        if self.creating_sessions.contains_key(&id)
            || self.evicting.contains_key(&id)
            || self.sessions.get(&id).is_some_and(|entry| {
                self.removing_workspaces.contains(&app_core::workspace_key(Path::new(&entry.session.cwd)))
            })
            || !self.deleting_sessions.insert(id.clone())
        {
            let _ = reply.send(Err(session_busy()));
            return;
        }
        if let Some(open) = self.opening.remove(&id) {
            for waiter in open.waiters {
                let _ = waiter.send(Err(session_busy()));
            }
        }
        let session = self.sessions.get(&id).map(|entry| Arc::clone(&entry.session));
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
                actor.deleting_sessions.remove(&id);
                match result {
                    Ok(()) => {
                        actor.sessions.remove(&id);
                        actor.publish_snapshot(app, (), reply);
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            },
        );
    }

    pub(super) fn remove_workspace(&mut self, app: Arc<AppServer>, root: String, reply: Reply<()>) {
        let key = app_core::workspace_key(Path::new(&root));
        let sessions: Vec<_> = self
            .sessions
            .values()
            .filter(|entry| app_core::workspace_key(Path::new(&entry.session.cwd)) == key)
            .map(|entry| Arc::clone(&entry.session))
            .collect();
        if self.creating_sessions.values().any(|creating| creating == &key)
            || self.evicting.values().any(|evicting| evicting.workspace_key == key)
            || sessions.iter().any(|session| self.deleting_sessions.contains(&session.thread_id))
            || !self.removing_workspaces.insert(key.clone())
        {
            let _ = reply.send(Err(workspace_busy(&root)));
            return;
        }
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
                        actor
                            .sessions
                            .retain(|_, entry| app_core::workspace_key(Path::new(&entry.session.cwd)) != key);
                        actor.publish_snapshot(app, (), reply);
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
        eprintln!("{}: {error}", app_core::identity::APP_SLUG);
    }
}

fn workspace_busy(root: &str) -> RpcError {
    RpcError::new(format!("项目 {root} 仍有运行中的任务、后台命令或待处理输入。"))
}
