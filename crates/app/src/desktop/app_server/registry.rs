use std::{
    collections::{HashMap, HashSet},
    future::Future,
    ops::Deref,
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use agent::agent::UserInput;
use protocol::{RpcError, SessionStartParams};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

use super::{AppServer, blocking, conversation_error, session_busy, storage_error};
use crate::runtime::Conversation;
use tokio_util::sync::CancellationToken;

const MAX_CACHED_SESSIONS: usize = 16;
type Reply<T> = oneshot::Sender<Result<T, RpcError>>;
type Action = Box<dyn FnOnce(&mut RegistryActor) + Send>;
type Publication = Pin<Box<dyn Future<Output = ()> + Send>>;

pub(super) enum Command {
    Apply(Action),
    Shutdown,
}

pub(super) struct SessionLease {
    session: Arc<Conversation>,
    users: Arc<AtomicUsize>,
}

impl Deref for SessionLease {
    type Target = Conversation;

    fn deref(&self) -> &Conversation {
        &self.session
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        self.users.fetch_sub(1, Ordering::Release);
    }
}

struct Entry {
    session: Arc<Conversation>,
    users: Arc<AtomicUsize>,
    last_access: u64,
}

impl Entry {
    fn lease(&self) -> SessionLease {
        self.users.fetch_add(1, Ordering::Relaxed);
        SessionLease {
            session: Arc::clone(&self.session),
            users: Arc::clone(&self.users),
        }
    }
}

struct Opening {
    sequence: u64,
    waiters: Vec<Reply<SessionLease>>,
}

pub(super) struct RegistryActor {
    sessions: HashMap<String, Entry>,
    opening: HashMap<String, Opening>,
    deleting_sessions: HashSet<String>,
    removing_workspaces: HashSet<String>,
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
            deleting_sessions: HashSet::new(),
            removing_workspaces: HashSet::new(),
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

    fn insert(&mut self, session: Arc<Conversation>) -> SessionLease {
        while self.sessions.len() >= MAX_CACHED_SESSIONS {
            let oldest = self
                .sessions
                .iter()
                .filter(|(id, entry)| {
                    entry.users.load(Ordering::Acquire) == 0
                        && !self.deleting_sessions.contains(*id)
                        && !self.removing(&entry.session.cwd)
                        && entry.session.can_evict()
                })
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(id, _)| id.clone());
            let Some(id) = oldest else { break };
            let entry = self.sessions.remove(&id).expect("selected session is cached");
            self.run_job(stop(entry.session), |_, ()| {});
        }
        let id = session.thread_id.clone();
        let entry = Entry {
            session,
            users: Arc::default(),
            last_access: self.next_sequence(),
        };
        let lease = entry.lease();
        self.sessions.insert(id, entry);
        lease
    }

    pub(super) fn cached(&mut self, id: &str) -> Result<Option<SessionLease>, RpcError> {
        if self.deleting_sessions.contains(id) {
            return Err(session_busy());
        }
        let access = self.next_sequence();
        let Some(entry) = self.sessions.get_mut(id) else {
            return Ok(None);
        };
        if self.removing_workspaces.contains(&workspace_key(&entry.session.cwd)) {
            return Err(session_busy());
        }
        entry.last_access = access;
        Ok(Some(entry.lease()))
    }

    pub(super) fn open(&mut self, app: Arc<AppServer>, id: String, reply: Reply<SessionLease>) {
        match self.cached(&id) {
            Ok(None) => {}
            Ok(Some(lease)) => {
                let _ = reply.send(Ok(lease));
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
                let session = blocking(move || store.open_session(&load_id)).await.map_err(storage_error)?;
                Ok(app.new_conversation(session))
            },
            move |actor, result: Result<Arc<Conversation>, RpcError>| {
                if actor.opening.get(&id).is_none_or(|open| open.sequence != sequence) {
                    return;
                }
                let open = actor.opening.remove(&id).expect("open is current");
                let result = result.and_then(|session| {
                    if actor.removing(&session.cwd) {
                        return Err(session_busy());
                    }
                    Ok(actor.insert(session))
                });
                for waiter in open.waiters {
                    let response = match &result {
                        Ok(lease) => Ok(actor.sessions[&lease.thread_id].lease()),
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
        reply: Reply<protocol::SessionStartResult>,
    ) {
        let key = workspace_key(&root);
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
                Ok(app.new_conversation(manager))
            },
            move |actor, result: Result<Arc<Conversation>, RpcError>| match result {
                Ok(session) => {
                    let lease = actor.insert(session);
                    actor.run_job(
                        async move {
                            lease.start(input).await.map_err(conversation_error)?;
                            lease.start_result().await.map_err(conversation_error)
                        },
                        move |actor, result| {
                            actor.creating_sessions.remove(&id);
                            let _ = reply.send(result);
                        },
                    );
                }
                Err(error) => {
                    actor.creating_sessions.remove(&id);
                    let _ = reply.send(Err(error));
                }
            },
        );
    }

    pub(super) fn delete(&mut self, app: Arc<AppServer>, id: String, reply: Reply<()>) {
        if self.creating_sessions.contains_key(&id)
            || self.sessions.get(&id).is_some_and(|entry| self.removing(&entry.session.cwd))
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
        let key = workspace_key(&root);
        let sessions: Vec<_> = self
            .sessions
            .values()
            .filter(|entry| workspace_key(&entry.session.cwd) == key)
            .map(|entry| Arc::clone(&entry.session))
            .collect();
        if self.creating_sessions.values().any(|creating| creating == &key)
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
                        actor.sessions.retain(|_, entry| workspace_key(&entry.session.cwd) != key);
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

    fn removing(&self, root: &str) -> bool {
        self.removing_workspaces.contains(&workspace_key(root))
    }
}

async fn stop(session: Arc<Conversation>) {
    if let Err(error) = session.stop().await {
        tracing::warn!(%error, "session shutdown reported an error");
        eprintln!("{}: {error}", app_core::identity::APP_SLUG);
    }
}

fn workspace_key(root: &str) -> String {
    app_core::workspace_key(Path::new(root))
}

fn workspace_busy(root: &str) -> RpcError {
    RpcError::new(format!("项目 {root} 仍有运行中的任务、后台命令或待处理输入。"))
}
