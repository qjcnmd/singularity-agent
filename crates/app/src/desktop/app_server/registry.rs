use std::{
    collections::{HashMap, HashSet, hash_map},
    future::Future,
    path::Path,
    pin::Pin,
    sync::Arc,
};

use agent::agent::UserInput;
use app_core::WorkspaceKey;
use protocol::{ModelSelection, RedactedModelCatalog, RpcError};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use super::{
    AppServices, WorkspaceAccess, blocking, conversation_error, session_busy, stopping, storage_error,
};
use crate::runtime::{Conversation, ConversationError, TrackedTasks};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceCheck {
    Verified,
    NeedsCheck,
}

const MAX_CACHED_SESSIONS: usize = 16;
const MAX_CACHED_SESSION_BYTES: usize = 32 * 1024 * 1024;
type Reply<T> = oneshot::Sender<Result<T, RpcError>>;
type OpenReply = Reply<(Arc<Conversation>, WorkspaceCheck)>;
type OpenWaiter = (WorkspaceAccess, OpenReply);
type Action = Box<dyn FnOnce(&mut RegistryActor) + Send>;
type Publication = Pin<Box<dyn Future<Output = ()> + Send>>;
pub(super) type StartedSession = (
    Arc<Conversation>,
    oneshot::Receiver<Result<protocol::SessionStartResult, ConversationError>>,
);

#[derive(Clone)]
pub(super) struct Registry {
    sender: mpsc::UnboundedSender<Command>,
    stopped: CancellationToken,
}

impl Registry {
    pub(super) fn spawn(services: Arc<AppServices>) -> Self {
        let (sender, inbox) = mpsc::unbounded_channel();
        let stopped = CancellationToken::new();
        tokio::spawn(RegistryActor::run(services, inbox, stopped.clone()));
        Self { sender, stopped }
    }

    pub(super) async fn request<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut RegistryActor, Reply<T>) + Send + 'static,
    ) -> Result<T, RpcError> {
        let (reply, response) = oneshot::channel();
        self.sender
            .send(Command::Apply(Box::new(move |actor| action(actor, reply))))
            .map_err(|_| stopping())?;
        response.await.map_err(|_| stopping())?
    }

    pub(super) async fn invalidate_prefixes(
        &self,
        catalog: Option<&RedactedModelCatalog>,
    ) -> Result<(), RpcError> {
        let catalog = catalog.cloned().map(Arc::new);
        self.request(move |actor, reply| {
            actor.services.config_epoch.bump();
            for conversation in actor.sessions() {
                conversation.invalidate_prefix(catalog.clone());
            }
            if let Some(catalog) = catalog {
                actor.latest_catalog = Some((actor.next_sequence(), catalog));
            }
            let _ = reply.send(Ok(()));
        })
        .await
    }

    pub(super) async fn shutdown(&self) {
        let _ = self.sender.send(Command::Shutdown);
        self.stopped.cancelled().await;
    }
}

enum Command {
    Apply(Action),
    Shutdown,
}

struct Entry {
    session: Arc<Conversation>,
    workspace_key: WorkspaceKey,
    last_access: u64,
}

impl Entry {
    fn access(
        &mut self,
        sequence: u64,
        removing: &HashSet<WorkspaceKey>,
    ) -> Result<Arc<Conversation>, RpcError> {
        if removing.contains(&self.workspace_key) {
            return Err(session_busy());
        }
        self.last_access = sequence;
        Ok(Arc::clone(&self.session))
    }
}

enum SessionSlot {
    Cached(Entry),
    Opening {
        sequence: u64,
        waiters: Vec<OpenWaiter>,
    },
    Creating {
        workspace_key: WorkspaceKey,
    },
    Evicting {
        workspace_key: WorkspaceKey,
        waiters: Vec<OpenWaiter>,
    },
    Deleting {
        prior: Option<Entry>,
    },
}

impl SessionSlot {
    fn session(&self) -> Option<&Arc<Conversation>> {
        match self {
            Self::Cached(entry) | Self::Deleting { prior: Some(entry) } => Some(&entry.session),
            Self::Opening { .. }
            | Self::Creating { .. }
            | Self::Evicting { .. }
            | Self::Deleting { prior: None } => None,
        }
    }

    fn busy_workspace(&self) -> Option<&WorkspaceKey> {
        match self {
            Self::Creating { workspace_key } | Self::Evicting { workspace_key, .. } => Some(workspace_key),
            Self::Deleting { prior: Some(entry) } => Some(&entry.workspace_key),
            Self::Cached(_) | Self::Opening { .. } | Self::Deleting { prior: None } => None,
        }
    }
}

enum OpenOutcome {
    Ready {
        session: Arc<Conversation>,
        registered: bool,
    },
    UnregisteredWorkspace,
}

enum JobKind {
    Evict { session_id: String },
    Open { session_id: String, sequence: u64 },
    Create { session_id: String },
    Delete { session_id: String },
    RemoveWorkspace { workspace_key: WorkspaceKey },
    Stop,
}

pub(super) struct RegistryActor {
    services: Arc<AppServices>,
    slots: HashMap<String, SessionSlot>,
    removing_workspaces: HashSet<WorkspaceKey>,
    workspace_removals: HashMap<WorkspaceKey, u64>,
    latest_catalog: Option<(u64, Arc<RedactedModelCatalog>)>,
    sequence: u64,
    work: TrackedTasks<JobKind, Action>,
    publisher: mpsc::UnboundedSender<Publication>,
    shutting_down: bool,
}

impl RegistryActor {
    async fn run(
        services: Arc<AppServices>,
        mut inbox: mpsc::UnboundedReceiver<Command>,
        finished: CancellationToken,
    ) {
        let _finished = finished.drop_guard();
        let (publisher, mut publications) = mpsc::unbounded_channel::<Publication>();
        let publish = tokio::spawn(async move {
            while let Some(job) = publications.recv().await {
                if let Err(error) = tokio::spawn(job).await {
                    tracing::error!(%error, "application publication job failed");
                }
            }
        });
        let mut actor = Self {
            services,
            slots: HashMap::new(),
            removing_workspaces: HashSet::new(),
            workspace_removals: HashMap::new(),
            latest_catalog: None,
            sequence: 0,
            work: TrackedTasks::new(),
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
                Some((kind, result)) = actor.work.join_next() => match result {
                    Ok(action) => action(&mut actor),
                    Err(error) => actor.recover_job_failure(kind, &error),
                },
            }
        }
        drop(actor.publisher);
        if let Err(error) = publish.await {
            tracing::error!(%error, "application publisher task failed");
        }
        stop_all(
            actor.slots.values().filter_map(SessionSlot::session).cloned(),
            "session shutdown task failed",
        )
        .await;
    }

    fn run_job<T: Send + 'static>(
        &mut self,
        kind: JobKind,
        job: impl Future<Output = T> + Send + 'static,
        complete: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.work.spawn(kind, async move {
            let result = job.await;
            Box::new(move |actor: &mut Self| complete(actor, result)) as Action
        });
    }

    fn recover_job_failure(&mut self, kind: JobKind, error: &tokio::task::JoinError) {
        tracing::error!(%error, "registry worker task failed");
        match kind {
            JobKind::Evict { session_id } => {
                if let Some(SessionSlot::Evicting { waiters, .. }) = self.slots.remove(&session_id) {
                    reject_waiters(waiters, || {
                        if self.shutting_down {
                            stopping()
                        } else {
                            worker_failed()
                        }
                    });
                }
            }
            JobKind::Open { session_id, sequence } => {
                if let Some(waiters) = self.take_opening(&session_id, sequence) {
                    reject_waiters(waiters, worker_failed);
                }
            }
            JobKind::Create { session_id } => {
                if let hash_map::Entry::Occupied(entry) = self.slots.entry(session_id)
                    && matches!(entry.get(), SessionSlot::Creating { .. })
                {
                    entry.remove();
                }
            }
            JobKind::Delete { session_id } => {
                if let Some(SessionSlot::Deleting { prior: Some(entry) }) = self.slots.remove(&session_id) {
                    self.slots.insert(session_id, SessionSlot::Cached(entry));
                }
            }
            JobKind::RemoveWorkspace { workspace_key } => {
                self.removing_workspaces.remove(&workspace_key);
            }
            JobKind::Stop => {}
        }
    }

    pub(super) fn publish<T: Send + 'static>(
        &self,
        reply: Reply<T>,
        work: impl Future<Output = Result<T, RpcError>> + Send + 'static,
    ) {
        let _ = self.publisher.send(Box::pin(async move {
            let _ = reply.send(work.await);
        }));
    }

    pub(super) fn sessions(&self) -> impl Iterator<Item = &Arc<Conversation>> {
        self.slots.values().filter_map(SessionSlot::session)
    }

    fn oldest_evictable(&self, exclude_session: Option<&str>) -> Option<String> {
        self.slots
            .iter()
            .filter_map(|(id, slot)| match slot {
                SessionSlot::Cached(entry)
                    if exclude_session != Some(id.as_str())
                        && Arc::strong_count(&entry.session) == 1
                        && !self.removing_workspaces.contains(&entry.workspace_key)
                        && entry.session.can_evict() =>
                {
                    Some((id, entry.last_access))
                }
                _ => None,
            })
            .min_by_key(|(_, last_access)| *last_access)
            .map(|(id, _)| id.clone())
    }

    fn evict_cached_slot(&mut self, id: String) -> usize {
        let Some(SessionSlot::Cached(entry)) = self.slots.remove(&id) else {
            unreachable!("only cached sessions can be selected for eviction");
        };
        let evicted_bytes = entry.session.retained_bytes();
        self.slots.insert(
            id.clone(),
            SessionSlot::Evicting {
                workspace_key: entry.workspace_key,
                waiters: Vec::new(),
            },
        );
        self.run_job(JobKind::Evict { session_id: id.clone() }, stop(entry.session), move |actor, ()| {
            if let Some(SessionSlot::Evicting { waiters, .. }) = actor.slots.remove(&id) {
                for (access, reply) in waiters {
                    actor.open(id.clone(), access, reply);
                }
            }
        });
        evicted_bytes
    }

    pub(super) fn trim_idle(&mut self, focused_session: Option<&str>, aggressive: bool) {
        self.trim_cache(focused_session, |_, bytes| aggressive || bytes > MAX_CACHED_SESSION_BYTES);
    }

    fn trim_cache(&mut self, protected: Option<&str>, over_budget: impl Fn(usize, usize) -> bool) {
        let mut count = 0;
        let mut bytes = 0_usize;
        for session in self.sessions() {
            count += 1;
            bytes = bytes.saturating_add(session.retained_bytes());
        }
        while count > 0 && over_budget(count, bytes) {
            let Some(id) = self.oldest_evictable(protected) else {
                break;
            };
            bytes = bytes.saturating_sub(self.evict_cached_slot(id));
            count -= 1;
        }
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    fn insert(&mut self, session: &Arc<Conversation>, workspace_key: WorkspaceKey, started_at: u64) {
        // The worker may have read the previous capacity before this session could receive updates.
        if let Some((published_at, catalog)) = &self.latest_catalog
            && *published_at > started_at
        {
            session.invalidate_prefix(Some(Arc::clone(catalog)));
        }
        let incoming = session.retained_bytes();
        self.trim_cache(None, |count, bytes| {
            count >= MAX_CACHED_SESSIONS || bytes.saturating_add(incoming) > MAX_CACHED_SESSION_BYTES
        });
        let entry = Entry {
            session: Arc::clone(session),
            workspace_key,
            last_access: self.next_sequence(),
        };
        self.slots.insert(session.thread_id().to_owned(), SessionSlot::Cached(entry));
    }

    pub(super) fn cached(&mut self, id: &str) -> Result<Option<Arc<Conversation>>, RpcError> {
        let access = self.next_sequence();
        match self.slots.get_mut(id) {
            Some(SessionSlot::Deleting { .. }) => Err(session_busy()),
            Some(SessionSlot::Cached(entry)) => entry.access(access, &self.removing_workspaces).map(Some),
            Some(
                SessionSlot::Opening { .. } | SessionSlot::Creating { .. } | SessionSlot::Evicting { .. },
            )
            | None => Ok(None),
        }
    }

    pub(super) fn open(&mut self, id: String, workspace_access: WorkspaceAccess, reply: OpenReply) {
        if self.shutting_down {
            let _ = reply.send(Err(stopping()));
            return;
        }
        let sequence = self.next_sequence();
        match self.slots.get_mut(&id) {
            Some(SessionSlot::Cached(entry)) => {
                let session = entry.access(sequence, &self.removing_workspaces);
                let _ = reply.send(session.map(|session| (session, WorkspaceCheck::NeedsCheck)));
                return;
            }
            Some(SessionSlot::Deleting { .. } | SessionSlot::Creating { .. }) => {
                let _ = reply.send(Err(session_busy()));
                return;
            }
            Some(SessionSlot::Evicting { waiters, .. } | SessionSlot::Opening { waiters, .. }) => {
                waiters.push((workspace_access, reply));
                return;
            }
            None => {}
        }
        self.slots.insert(
            id.clone(),
            SessionSlot::Opening {
                sequence,
                waiters: vec![(workspace_access, reply)],
            },
        );
        let app = Arc::clone(&self.services);
        let load_id = id.clone();
        self.run_job(
            JobKind::Open { session_id: id.clone(), sequence },
            async move {
                blocking(move || {
                    let session = app.store.open_session(&load_id).map_err(storage_error)?;
                    let registered = app
                        .store
                        .find_workspace(&session.data().summary().cwd)
                        .map_err(storage_error)?
                        .is_some();
                    if !registered && workspace_access == WorkspaceAccess::RequireRegistered {
                        return Ok(OpenOutcome::UnregisteredWorkspace);
                    }
                    Ok(OpenOutcome::Ready {
                        session: Conversation::new(session, &app),
                        registered,
                    })
                })
                .await
            },
            move |actor, result| actor.complete_open(&id, sequence, result),
        );
    }

    fn take_opening(&mut self, id: &str, sequence: u64) -> Option<Vec<OpenWaiter>> {
        let SessionSlot::Opening { sequence: current, .. } = self.slots.get(id)? else {
            return None;
        };
        if *current != sequence {
            return None;
        }
        let Some(SessionSlot::Opening { waiters, .. }) = self.slots.remove(id) else {
            unreachable!("current opening was just checked");
        };
        if self.shutting_down {
            reject_waiters(waiters, stopping);
            return None;
        }
        Some(waiters)
    }

    fn complete_open(&mut self, id: &str, sequence: u64, result: Result<OpenOutcome, RpcError>) {
        let Some(waiters) = self.take_opening(id, sequence) else {
            if let Ok(OpenOutcome::Ready { session, .. }) = result {
                self.stop_detached(session);
            }
            return;
        };
        match result {
            Ok(OpenOutcome::UnregisteredWorkspace) => {
                for (waiter_access, waiter) in waiters {
                    match waiter_access {
                        WorkspaceAccess::RequireRegistered => {
                            let _ = waiter.send(Err(unregistered_workspace()));
                        }
                        WorkspaceAccess::AllowDetached => {
                            self.open(id.to_owned(), WorkspaceAccess::AllowDetached, waiter);
                        }
                    }
                }
            }
            Ok(OpenOutcome::Ready { session, registered }) => {
                let ws_key = WorkspaceKey::from_path(Path::new(session.cwd()));
                let removed = self.removing_workspaces.contains(&ws_key)
                    || self.workspace_removals.get(&ws_key).is_some_and(|&at| at > sequence);
                if removed {
                    self.stop_detached(session);
                    reject_waiters(waiters, session_busy);
                    return;
                }
                self.insert(&session, ws_key, sequence);
                for (waiter_access, waiter) in waiters {
                    if waiter_access == WorkspaceAccess::RequireRegistered && !registered {
                        let _ = waiter.send(Err(unregistered_workspace()));
                    } else {
                        let check = if registered {
                            WorkspaceCheck::Verified
                        } else {
                            WorkspaceCheck::NeedsCheck
                        };
                        let _ = waiter.send(Ok((Arc::clone(&session), check)));
                    }
                }
            }
            Err(error) => reject_waiters(waiters, || error.clone()),
        }
    }

    fn stop_detached(&mut self, session: Arc<Conversation>) {
        self.run_job(JobKind::Stop, stop(session), |_, ()| {});
    }

    pub(super) fn start(
        &mut self,
        root: String,
        selection: ModelSelection,
        disabled_modules: Vec<String>,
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
        let app = Arc::clone(&self.services);
        let thread_id = uuid::Uuid::now_v7();
        let id = thread_id.to_string();
        let sequence = self.next_sequence();
        self.slots.insert(id.clone(), SessionSlot::Creating { workspace_key: key });
        self.run_job(
            JobKind::Create { session_id: id.clone() },
            async move {
                blocking(move || {
                    let workspace = app.workspace(&root)?;
                    let manager = app
                        .store
                        .create(Path::new(&workspace.root), thread_id, selection, disabled_modules)
                        .map_err(storage_error)?;
                    Ok(Conversation::new(manager, &app))
                })
                .await
            },
            move |actor, result: Result<Arc<Conversation>, RpcError>| {
                actor.slots.remove(&id);
                if actor.shutting_down {
                    if let Ok(session) = result {
                        actor.stop_detached(session);
                    }
                    let _ = reply.send(Err(stopping()));
                    return;
                }
                let result = result.map(|session| {
                    actor.insert(&session, WorkspaceKey::from_path(Path::new(session.cwd())), sequence);
                    let started = session.start_initial(input);
                    (session, started)
                });
                let _ = reply.send(result);
            },
        );
    }

    pub(super) fn delete(&mut self, id: String, reply: Reply<()>) {
        let prior = match self.slots.remove(&id) {
            None => None,
            Some(SessionSlot::Opening { waiters, .. }) => {
                reject_waiters(waiters, session_busy);
                None
            }
            Some(SessionSlot::Cached(entry)) if !self.removing_workspaces.contains(&entry.workspace_key) => {
                Some(entry)
            }
            Some(slot) => {
                self.slots.insert(id, slot);
                let _ = reply.send(Err(session_busy()));
                return;
            }
        };
        let session = prior.as_ref().map(|entry| Arc::clone(&entry.session));
        self.slots.insert(id.clone(), SessionSlot::Deleting { prior });
        let delete_id = id.clone();
        let store = self.services.store.clone();
        self.run_job(
            JobKind::Delete { session_id: id.clone() },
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
                        actor.publish_snapshot((), reply);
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

    pub(super) fn remove_workspace(&mut self, root: String, reply: Reply<()>) {
        let key = WorkspaceKey::from_path(Path::new(&root));
        let busy = self.slots.values().any(|slot| slot.busy_workspace() == Some(&key));
        if busy || !self.removing_workspaces.insert(key.clone()) {
            let _ = reply.send(Err(workspace_busy(&root)));
            return;
        }
        let sessions: Vec<_> = self
            .slots
            .values()
            .filter_map(|slot| match slot {
                SessionSlot::Cached(entry) if entry.workspace_key == key => Some(Arc::clone(&entry.session)),
                _ => None,
            })
            .collect();
        let app = Arc::clone(&self.services);
        self.run_job(
            JobKind::RemoveWorkspace { workspace_key: key.clone() },
            async move {
                let mut marked = Vec::new();
                let result = async {
                    for session in sessions {
                        if !session.try_mark_closing_if_idle().await {
                            return Err(workspace_busy(&root));
                        }
                        marked.push(session);
                    }
                    let store = app.store.clone();
                    let removed = root.clone();
                    blocking(move || store.remove_workspace(&removed)).await.map_err(storage_error)
                }
                .await;
                if result.is_ok() {
                    stop_all(marked, "removed session stop task failed").await;
                    app.mcp.disconnect_directory(Path::new(&root)).await;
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
                        actor.slots.retain(|_, slot| {
                            !matches!(slot, SessionSlot::Cached(entry) if entry.workspace_key == key)
                        });
                        actor.publish_snapshot((), reply);
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            },
        );
    }

    pub(super) fn publish_snapshot<T: Send + 'static>(&self, value: T, reply: Reply<T>) {
        if self.shutting_down {
            let _ = reply.send(Ok(value));
            return;
        }
        let app = Arc::clone(&self.services);
        let sessions = self.sessions().cloned().collect();
        self.publish(reply, async move {
            app.publish_app_snapshot(sessions).await;
            Ok(value)
        });
    }
}

fn reject_waiters(waiters: Vec<OpenWaiter>, make_error: impl Fn() -> RpcError) {
    for (_, waiter) in waiters {
        let _ = waiter.send(Err(make_error()));
    }
}

async fn stop_all(sessions: impl IntoIterator<Item = Arc<Conversation>>, label: &'static str) {
    let mut stops = JoinSet::new();
    for session in sessions {
        stops.spawn(stop(session));
    }
    while let Some(result) = stops.join_next().await {
        if let Err(error) = result {
            tracing::error!(%error, "{label}");
        }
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

fn unregistered_workspace() -> RpcError {
    RpcError::new("项目不存在或已移除。")
}

fn worker_failed() -> RpcError {
    RpcError::new("内部工作任务异常中断，请重试。")
}
