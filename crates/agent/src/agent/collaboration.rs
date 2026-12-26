use std::fmt::Write as _;
mod checkpoint;
mod tools;

use super::{
    AgentEvent, SteeringInboxHandle,
    child_session::{self, ChildRun},
};
use crate::session::{
    SessionManager, SessionWriter, SubagentDelivery, SubagentMeta, SubagentStatus, new_entry_id,
};
use protocol::{SubagentState as State, VisibleSubagent};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
pub(crate) use tools::Capabilities;

#[derive(Clone, Default)]
pub struct Collaboration {
    group: Option<Arc<Group>>,
    child: Option<String>,
    pub(super) allowed_mcp: Option<Vec<String>>,
}

struct Group {
    slots: Mutex<BTreeMap<String, Slot>>,
    parent: SteeringInboxHandle,
    session: SessionWriter,
    changed: Box<dyn Fn() + Send + Sync>,
    settled: tokio::sync::Notify,
}

struct Slot {
    dir: PathBuf,
    record: SubagentMeta,
    active: Option<Active>,
}

struct Active {
    turn_id: String,
    inbox: SteeringInboxHandle,
    cancel: CancellationToken,
    suppressed: bool,
    last_sent: Option<SubagentDelivery>,
}

enum RunResult {
    Completed(String),
    Failed(String),
    Interrupted,
}

fn subagent_dir(session: &SessionManager, agent_id: &str) -> PathBuf {
    session.data().output_directory().join("subagents").join(agent_id)
}

fn capture_leaf(dir: &Path, record: &mut SubagentMeta) {
    let Ok(history) = child_session::history(dir) else {
        return;
    };
    let entries = history.data().entries();
    // A freshly created child session has only its settings metadata entry; fork failures
    // before the first local operation must not leave an apparently resumable empty leaf.
    record.leaf = (entries.len() > 1).then(|| entries.last().map(|entry| entry.id().to_owned())).flatten();
}

impl Slot {
    fn send(&mut self, text: String) -> Result<(), String> {
        let active = self
            .active
            .as_ref()
            .filter(|active| !active.cancel.is_cancelled())
            .ok_or("Subagent inactive. Resume with subagent and agent_id.")?;
        active.inbox.delegate(text);
        self.record.visible.state = State::Running;
        self.record.visible.error = None;
        Ok(())
    }
}

impl Collaboration {
    pub(super) fn is_child(&self) -> bool {
        self.child.is_some()
    }

    pub fn root(
        parent: SteeringInboxHandle,
        session: SessionWriter,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            child: None,
            allowed_mcp: None,
            group: Some(Arc::new(Group {
                parent,
                session,
                changed: Box::new(changed),
                slots: Mutex::default(),
                settled: tokio::sync::Notify::new(),
            })),
        }
    }

    pub(super) fn restore(&self, session: &SessionManager) {
        let Some(group) = &self.group else { return };
        if self.child.is_some() {
            return;
        }
        let metas = match session.list_subagents() {
            Ok(metas) => metas,
            Err(error) => {
                tracing::warn!(%error, "loading subagent metadata");
                group.lock().clear();
                return;
            }
        };
        let active_anchors: HashSet<&str> =
            session.data().entries().iter().map(crate::session::SessionEntry::id).collect();
        let mut slots = BTreeMap::new();
        for mut meta in metas {
            if !active_anchors.contains(meta.anchor.as_str()) {
                continue;
            }
            let dir = subagent_dir(session, &meta.agent_id);
            if let Some(leaf) = &meta.leaf
                && let Err(error) = child_session::history(&dir)
                    .and_then(|mut history| history.select_branch(leaf, false).map_err(|e| e.to_string()))
            {
                tracing::warn!(%error, agent_id = %meta.agent_id, "loading child session");
                continue;
            }
            if matches!(meta.status, SubagentStatus::Running | SubagentStatus::Finalizing) {
                meta.visible.state = State::Interrupted;
                meta.status = SubagentStatus::Undelivered;
                meta.result = Some(SubagentDelivery {
                    repeats: None,
                    id: new_entry_id(),
                    text: format!("[{}] Interrupted. Check for side effects before retrying.", meta.agent_id),
                });
                capture_leaf(&dir, &mut meta);
                if let Err(error) = session.save_subagent(&meta) {
                    tracing::warn!(%error, agent_id = %meta.agent_id, "saving interrupted subagent");
                }
            }
            if meta.status == SubagentStatus::Suppressed {
                if meta.result.is_some() {
                    meta.result = None;
                    if let Err(error) = session.save_subagent(&meta) {
                        tracing::warn!(%error, agent_id = %meta.agent_id, "clearing suppressed subagent result");
                    }
                }
            } else if let Some(mut delivery) = meta.result.clone() {
                if session.contains_entry_on_active_branch(&delivery.id) {
                    if meta.status != SubagentStatus::Delivered {
                        meta.status = SubagentStatus::Delivered;
                        if let Err(error) = session.save_subagent(&meta) {
                            tracing::warn!(%error, agent_id = %meta.agent_id, "marking subagent delivered");
                        }
                    }
                } else if !group.parent.has_message(&delivery.id) {
                    if session.contains_entry_on_any_branch(&delivery.id).unwrap_or(false) {
                        delivery.id = new_entry_id();
                    }
                    let text = match &delivery.repeats {
                        Some(repeats) if session.contains_entry_on_active_branch(repeats) => {
                            format!("[{}] Completed", meta.agent_id)
                        }
                        _ => delivery.text.clone(),
                    };
                    meta.result = Some(delivery.clone());
                    meta.status = SubagentStatus::Undelivered;
                    if let Err(error) = session.save_subagent(&meta) {
                        tracing::warn!(%error, agent_id = %meta.agent_id, "saving redelivered subagent");
                    }
                    group.parent.defer_agent_message(delivery.id.clone(), text);
                }
            }
            slots.insert(meta.agent_id.clone(), Slot { dir, record: meta, active: None });
        }
        *group.lock() = slots;
    }

    pub fn list(&self) -> Vec<VisibleSubagent> {
        self.group
            .as_ref()
            .map(|group| group.lock().values().map(|slot| slot.record.visible.clone()).collect())
            .unwrap_or_default()
    }

    pub fn history_target(&self, id: &str) -> Result<(PathBuf, Option<String>), String> {
        self.group
            .as_ref()
            .and_then(|group| {
                let slots = group.lock();
                let slot = slots.get(id)?;
                let turn = slot.active.as_ref().map(|active| active.turn_id.clone());
                Some((slot.dir.clone(), turn))
            })
            .ok_or_else(|| "未知子代理".into())
    }

    pub fn stop(&self, id: &str) -> Result<(), String> {
        let group = self.group.as_ref().ok_or("未启用子代理")?;
        let slots = group.lock();
        let slot = slots.get(id).ok_or("未知子代理")?;
        if let Some(active) = &slot.active {
            active.cancel.cancel();
        }
        Ok(())
    }

    /// Cancels active children and suppresses their results. Completed unread results stay queued.
    pub fn stop_all(&self) {
        if let Some(group) = &self.group {
            for active in group.lock().values_mut().filter_map(|slot| slot.active.as_mut()) {
                active.suppressed = true;
                active.cancel.cancel();
            }
        }
    }

    /// Cancels subagents blocked waiting for a parent reply when the parent will not auto-resume.
    pub fn stop_waiting(&self) {
        if let Some(group) = &self.group {
            for slot in group.lock().values_mut() {
                if let Some(active) = slot.active.as_mut()
                    && slot.record.visible.state == State::Waiting
                {
                    active.cancel.cancel();
                }
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.lock().values().any(|slot| slot.active.is_some()))
    }

    /// `(is_child, has_group, busy)` used to assemble collaboration modules and tools.
    pub fn assembly_state(&self) -> (bool, bool, bool) {
        (self.child.is_some(), self.group.is_some(), self.busy())
    }

    pub(crate) fn mark_delivered(&self, delivery_id: &str) {
        let Some(group) = &self.group else { return };
        let record = {
            let mut slots = group.lock();
            let Some(slot) = slots
                .values_mut()
                .find(|slot| slot.record.result.as_ref().is_some_and(|result| result.id == delivery_id))
            else {
                return;
            };
            if slot.record.status == SubagentStatus::Delivered {
                return;
            }
            slot.record.status = SubagentStatus::Delivered;
            slot.record.clone()
        };
        if let Err(error) = group.persist(&record) {
            tracing::warn!(%error, agent_id = %record.agent_id, "marking subagent result delivered");
        }
    }

    pub async fn shutdown(&self) {
        self.stop_all();
        if let Some(group) = &self.group {
            loop {
                let done = group.settled.notified();
                tokio::pin!(done);
                done.as_mut().enable();
                if !self.busy() {
                    break;
                }
                done.await;
            }
        }
    }
}

impl Group {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Slot>> {
        self.slots.lock().expect("subagent state poisoned")
    }

    fn persist(&self, record: &SubagentMeta) -> Result<(), String> {
        self.session
            .with_sync(|session| session.save_subagent(record))
            .map_err(|error| error.to_string())
    }

    fn observe(&self, id: &str, event: AgentEvent) {
        if let AgentEvent::ProviderAttempt { observation, .. } = event
            && let Some(slot) = self.lock().get_mut(id)
        {
            observation.accumulate_into(slot.record.visible.usage.get_or_insert_default());
        }
    }

    fn launch(self: Arc<Self>, id: String, input: ChildRun) {
        tokio::spawn(self.supervise(id, input));
    }

    fn finish_notify(&self) {
        self.settled.notify_waiters();
        (self.changed)();
    }

    async fn supervise(self: Arc<Self>, id: String, mut input: ChildRun) {
        loop {
            let turn_id = {
                let slots = self.lock();
                let Some(active) = slots.get(&id).and_then(|slot| slot.active.as_ref()) else {
                    return;
                };
                active.turn_id.clone()
            };
            let again = input.clone();
            let group = Arc::clone(&self);
            let key = id.clone();
            let outcome = tokio::spawn(async move {
                child_session::run(input, turn_id, move |event| group.observe(&key, event)).await
            })
            .await;
            let run = match outcome {
                Ok(Ok(answer)) => RunResult::Completed(answer),
                Ok(Err(error)) => RunResult::Failed(error),
                Err(error) => {
                    tracing::error!(%id, %error, "child execution interrupted");
                    RunResult::Interrupted
                }
            };
            let finalizing = {
                let mut slots = self.lock();
                let Some(slot) = slots.get_mut(&id) else { return };
                if slot.active.is_none() {
                    return;
                }
                slot.record.status = SubagentStatus::Finalizing;
                slot.record.clone()
            };
            if let Err(error) = self.persist(&finalizing) {
                tracing::warn!(%error, agent_id = %id, "marking subagent finalizing");
            }

            let plan = {
                let mut slots = self.lock();
                let Some(slot) = slots.get_mut(&id) else { return };
                let Some(active) = slot.active.as_mut() else {
                    return;
                };
                if !active.cancel.is_cancelled() && !active.suppressed && active.inbox.has_user_input() {
                    active.turn_id = new_entry_id();
                    slot.record.status = SubagentStatus::Running;
                    slot.record.visible.state = State::Running;
                    slot.record.visible.error = None;
                    let meta = slot.record.clone();
                    drop(slots);
                    if let Err(error) = self.persist(&meta) {
                        tracing::warn!(%error, agent_id = %id, "saving resumed subagent");
                    }
                    input = again;
                    input.resume = true;
                    input.fork_context = None;
                    continue;
                }
                let cancelled = active.cancel.is_cancelled();
                let suppressed = active.suppressed;
                let last_sent = active.last_sent.clone();
                let (state, error, text) = if cancelled {
                    (State::Stopped, None, "Stopped".to_owned())
                } else {
                    match run {
                        RunResult::Completed(answer) => {
                            (State::Completed, None, format!("Completed: {answer}"))
                        }
                        RunResult::Failed(error) => {
                            slot.record.visible.error = Some(error.clone());
                            (State::Failed, Some(error.clone()), format!("Failed: {error}"))
                        }
                        RunResult::Interrupted => (
                            State::Interrupted,
                            None,
                            "Interrupted. Check for side effects before retrying.".to_owned(),
                        ),
                    }
                };
                slot.record.visible.state = state;
                if error.is_none() && state != State::Failed {
                    slot.record.visible.error = None;
                }
                slot.active = None;
                slot.record.status = if suppressed {
                    SubagentStatus::Suppressed
                } else {
                    SubagentStatus::Undelivered
                };
                slot.record.result = None;
                let meta = slot.record.clone();
                drop(slots);
                FinalizePlan { meta, state, text, suppressed, last_sent }
            };
            let mut meta = plan.meta;
            capture_leaf(&slot_dir(&self, &id), &mut meta);
            if plan.suppressed || meta.status == SubagentStatus::Suppressed {
                meta.result = None;
                meta.status = SubagentStatus::Suppressed;
                if let Err(error) = self.persist(&meta) {
                    tracing::warn!(%error, agent_id = %id, "saving suppressed subagent");
                }
                let mut slots = self.lock();
                if let Some(slot) = slots.get_mut(&id) {
                    slot.record = meta;
                }
                drop(slots);
                self.finish_notify();
                return;
            }
            let repeats = (plan.state == State::Completed)
                .then(|| {
                    plan.last_sent.clone().filter(|last| {
                        plan.text.strip_prefix("Completed: ").is_some_and(|answer| answer.trim() == last.text)
                    })
                })
                .flatten()
                .map(|last| last.id);
            let mut delivery = SubagentDelivery {
                repeats,
                id: new_entry_id(),
                text: format!("[{id}] {}", plan.text),
            };
            delivery.text = crate::tools::bound_agent_result(&delivery.text, &slot_dir(&self, &id));
            meta.result = Some(delivery.clone());
            if let Err(error) = self.persist(&meta) {
                tracing::error!(%error, agent_id = %id, "saving child result");
                let _ = write!(delivery.text, "\nCould not persist status: {error}");
                meta.result = Some(delivery.clone());
                meta.visible.error = Some(error);
            }
            {
                let mut slots = self.lock();
                if let Some(slot) = slots.get_mut(&id) {
                    slot.record = meta.clone();
                }
            }
            let text = match &delivery.repeats {
                Some(repeats)
                    if self.session.with_sync(|session| session.contains_entry_on_active_branch(repeats)) =>
                {
                    format!("[{id}] Completed")
                }
                _ => delivery.text.clone(),
            };
            self.parent.agent_message(delivery.id.clone(), text);
            self.mark_delivered(&delivery.id);
            self.finish_notify();
            return;
        }
    }

    fn mark_delivered(&self, delivery_id: &str) {
        let record = {
            let mut slots = self.lock();
            let Some(slot) = slots
                .values_mut()
                .find(|slot| slot.record.result.as_ref().is_some_and(|result| result.id == delivery_id))
            else {
                return;
            };
            slot.record.status = SubagentStatus::Delivered;
            slot.record.clone()
        };
        if let Err(error) = self.persist(&record) {
            tracing::warn!(%error, agent_id = %record.agent_id, "marking subagent result delivered");
        }
    }
}

struct FinalizePlan {
    meta: SubagentMeta,
    state: State,
    text: String,
    suppressed: bool,
    last_sent: Option<SubagentDelivery>,
}

fn slot_dir(group: &Group, id: &str) -> PathBuf {
    group.lock().get(id).map(|slot| slot.dir.clone()).unwrap_or_default()
}
