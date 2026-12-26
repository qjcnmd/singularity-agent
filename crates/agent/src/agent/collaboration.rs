use std::fmt::Write as _;
mod checkpoint;
#[cfg(test)]
mod tests;
mod tools;

use super::{
    AgentEvent, SteeringInboxHandle,
    child_session::{self, ChildRun, RunResult},
};
use crate::session::{
    SessionManager, SessionWriter, SubagentDelivery, SubagentMeta, SubagentStatus, new_entry_id,
};
use protocol::{SubagentState as State, VisibleSubagent};
use std::{
    collections::{BTreeMap, HashMap},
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

impl SubagentDelivery {
    fn message(&self, id: &str, session: &SessionManager) -> String {
        if self.repeats.as_ref().is_some_and(|entry| session.contains_entry_on_active_branch(entry)) {
            format!("[{id}] Completed")
        } else {
            self.text.clone()
        }
    }
}

impl Slot {
    fn send(&mut self, text: String, anchor: Option<String>) -> Result<(), String> {
        let active = self
            .active
            .as_ref()
            .filter(|active| !active.cancel.is_cancelled())
            .ok_or("Subagent inactive. Resume with subagent and agent_id.")?;
        active.inbox.delegate(text, anchor);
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
        let branch: HashMap<_, _> = session
            .data()
            .entries()
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.id(), index))
            .collect();
        let mut latest: BTreeMap<String, SubagentMeta> = BTreeMap::new();
        for meta in metas {
            let Some(&index) = branch.get(meta.anchor.as_str()) else {
                continue;
            };
            if latest.get(&meta.agent_id).is_none_or(|old| branch[old.anchor.as_str()] < index) {
                latest.insert(meta.agent_id.clone(), meta);
            }
        }
        let mut slots = BTreeMap::new();
        for mut meta in latest.into_values() {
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
                    delivered_ids: Vec::new(),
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
            } else if let Some(delivery) = &mut meta.result {
                let current = branch.contains_key(delivery.id.as_str());
                if current || delivery.delivered_ids.iter().any(|id| branch.contains_key(id.as_str())) {
                    if current {
                        delivery.remember_delivery();
                    }
                    if meta.status != SubagentStatus::Delivered {
                        meta.status = SubagentStatus::Delivered;
                        if let Err(error) = session.save_subagent(&meta) {
                            tracing::warn!(%error, agent_id = %meta.agent_id, "marking subagent delivered");
                        }
                    }
                } else if !group.parent.has_message(&delivery.id) {
                    if session.contains_entry_on_any_branch(&delivery.id).unwrap_or(false) {
                        delivery.remember_delivery();
                        delivery.id = new_entry_id();
                    }
                    let text = delivery.message(&meta.agent_id, session);
                    group.parent.defer_agent_message(delivery.id.clone(), text);
                    meta.status = SubagentStatus::Undelivered;
                    if let Err(error) = session.save_subagent(&meta) {
                        tracing::warn!(%error, agent_id = %meta.agent_id, "saving redelivered subagent");
                    }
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

    // A running child consumes guidance within the same turn. Freeze its previous
    // branch immediately before the first message belonging to the new assignment.
    pub(super) fn begin_assignment(
        &self,
        child: &SessionManager,
        anchor: String,
    ) -> Result<(), crate::session::SessionError> {
        let (Some(group), Some(id)) = (&self.group, &self.child) else {
            return Ok(());
        };
        let mut slots = group.lock();
        let Some(slot) = slots.get_mut(id) else {
            return Ok(());
        };
        if anchor == slot.record.anchor {
            return Ok(());
        }
        let mut previous = slot.record.clone();
        previous.leaf = child.data().entries().last().map(|entry| entry.id().to_owned());
        previous.status = SubagentStatus::Suppressed;
        previous.visible.state = State::Interrupted;
        slot.record.anchor = anchor;
        let current = slot.record.clone();
        drop(slots);
        group.session.with_sync(|parent| {
            parent.save_subagent(&previous)?;
            parent.save_subagent(&current)
        })
    }

    pub(super) fn mark_delivered(&self, session: &SessionManager, delivery_id: &str) {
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
            if let Some(result) = &mut slot.record.result {
                result.remember_delivery();
            }
            slot.record.status = SubagentStatus::Delivered;
            slot.record.clone()
        };
        if let Err(error) = session.save_subagent(&record) {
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
            let initial_input = input.inbox.first_user().map(|(id, _)| id);
            let again = input.clone();
            let group = Arc::clone(&self);
            let key = id.clone();
            let outcome = tokio::spawn(async move {
                child_session::run(input, turn_id, move |event| group.observe(&key, event)).await
            })
            .await;
            let (run, leaf) = match outcome {
                Ok(Ok((result, leaf))) => (result, Some(leaf)),
                Ok(Err(_)) if again.cancel.is_cancelled() => (RunResult::Stopped, None),
                Ok(Err(error)) => (RunResult::Failed(error), None),
                Err(error) => {
                    tracing::error!(%id, %error, "child execution interrupted");
                    (RunResult::Interrupted, None)
                }
            };
            let group = Arc::clone(&self);
            let key = id.clone();
            let resume = tokio::task::spawn_blocking(move || {
                group.finish_run(&key, run, leaf, initial_input.as_deref())
            })
            .await
            .expect("child finalization completes while the runtime is running");
            if !resume {
                return;
            }
            input = again;
            input.resume = true;
            input.fork_context = None;
        }
    }

    // Keep the active slot reachable by stop_all and delegate until the last write completes.
    fn finish_run(
        &self,
        id: &str,
        run: RunResult,
        leaf: Option<String>,
        initial_input: Option<&str>,
    ) -> bool {
        let (mut meta, dir, last_sent) = {
            let mut slots = self.lock();
            let Some(slot) = slots.get_mut(id) else {
                return false;
            };
            let Some(active) = &slot.active else { return false };
            slot.record.status = SubagentStatus::Finalizing;
            (slot.record.clone(), slot.dir.clone(), active.last_sent.clone())
        };
        if let Err(error) = self.persist(&meta) {
            tracing::warn!(%error, agent_id = %id, "marking subagent finalizing");
        }
        if let Some(leaf) = leaf {
            meta.leaf = Some(leaf);
        } else {
            capture_leaf(&dir, &mut meta);
        }
        let (state, error, text, repeats) = match run {
            RunResult::Completed(answer) => {
                let repeats = last_sent.filter(|last| answer.trim() == last.text).map(|last| last.id);
                (State::Completed, None, format!("Completed: {answer}"), repeats)
            }
            RunResult::Failed(error) => {
                (State::Failed, Some(error.clone()), format!("Failed: {error}"), None)
            }
            RunResult::Stopped => (State::Stopped, None, "Stopped".into(), None),
            RunResult::Interrupted => (
                State::Interrupted,
                None,
                "Interrupted. Check for side effects before retrying.".to_owned(),
                None,
            ),
        };
        meta.visible.state = state;
        meta.visible.error = error;
        meta.status = SubagentStatus::Undelivered;
        meta.result = Some(SubagentDelivery {
            repeats,
            id: new_entry_id(),
            text: crate::tools::bound_agent_result(&format!("[{id}] {text}"), &dir),
            delivered_ids: Vec::new(),
        });
        self.settle(id, meta, initial_input)
    }

    fn settle(&self, id: &str, mut meta: SubagentMeta, initial_input: Option<&str>) -> bool {
        let mut saved = false;
        let mut message = None;
        loop {
            let mut slots = self.lock();
            let Some(slot) = slots.get_mut(id) else {
                return false;
            };
            let Some(active) = slot.active.as_mut() else {
                return false;
            };
            if active.suppressed && meta.status != SubagentStatus::Suppressed {
                meta.status = SubagentStatus::Suppressed;
                meta.result = None;
                saved = false;
            }
            // Preparation can fail before consuming the original assignment. Retrying it
            // as a follow-up would loop forever on an unavailable model or broken store.
            if !active.cancel.is_cancelled()
                && let Some((next, anchor)) = active.inbox.first_user()
                && initial_input != Some(next.as_str())
            {
                if let Some(anchor) = anchor {
                    slot.record.anchor = anchor;
                }
                active.turn_id = new_entry_id();
                slot.record.status = SubagentStatus::Running;
                slot.record.visible.state = State::Running;
                slot.record.visible.error = None;
                let resumed = slot.record.clone();
                drop(slots);
                if meta.anchor != resumed.anchor
                    && !saved
                    && let Err(error) = self.persist(&meta)
                {
                    tracing::warn!(%error, agent_id = %id, "saving previous subagent branch");
                }
                if let Err(error) = self.persist(&resumed) {
                    tracing::warn!(%error, agent_id = %id, "saving resumed subagent");
                }
                return true;
            }
            if !saved {
                drop(slots);
                message = self.session.with_sync(|session| {
                    if let Err(error) = session.save_subagent(&meta) {
                        tracing::error!(%error, agent_id = %id, "saving child result");
                        if let Some(result) = &mut meta.result {
                            let _ = write!(result.text, "\nCould not persist status: {error}");
                            result.repeats = None;
                        }
                        meta.visible.error = Some(error.to_string());
                    }
                    meta.result.as_ref().map(|result| result.message(id, session))
                });
                saved = true;
                continue;
            }
            slot.record = meta;
            if let (Some(delivery), Some(text)) = (&slot.record.result, message) {
                self.parent.agent_message(delivery.id.clone(), text);
            }
            slot.active = None;
            drop(slots);
            self.finish_notify();
            return false;
        }
    }
}
