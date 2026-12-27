use std::fmt::Write as _;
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
    collections::BTreeMap,
    path::PathBuf,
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
    question: Option<String>,
}

fn subagent_dir(session: &SessionManager, agent_id: &str) -> PathBuf {
    session.data().output_directory().join("subagents").join(agent_id)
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
        let mut slots = BTreeMap::new();
        for mut meta in metas {
            let dir = subagent_dir(session, &meta.agent_id);
            let mut changed = false;
            if matches!(meta.status, SubagentStatus::Running | SubagentStatus::Finalizing) {
                meta.visible.state = State::Interrupted;
                meta.status = SubagentStatus::Undelivered;
                meta.pending.push(SubagentDelivery {
                    id: new_entry_id(),
                    text: format!("[{}] Interrupted. Check for side effects before retrying.", meta.agent_id),
                });
                changed = true;
            }
            // A report belongs to the parent session, even after the user changes branches.
            meta.pending.retain(|result| match session.contains_entry_on_any_branch(&result.id) {
                Ok(true) => {
                    changed = true;
                    false
                }
                Ok(false) => {
                    group.parent.agent_message(&meta.agent_id, result.id.clone(), result.text.clone(), true);
                    true
                }
                Err(error) => {
                    tracing::warn!(%error, "checking subagent result");
                    true
                }
            });
            if meta.pending.is_empty() && meta.status == SubagentStatus::Undelivered {
                meta.status = SubagentStatus::Delivered;
            }
            if changed && let Err(error) = session.save_subagent(&meta) {
                tracing::warn!(%error, agent_id = %meta.agent_id, "saving restored subagent");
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

    pub(super) fn append_snapshot(&self, summary: &mut String) {
        let Some(group) = &self.group else { return };
        if self.is_child() {
            return;
        }
        let mut first = true;
        for slot in group.lock().values().filter(|slot| slot.active.is_some()) {
            if first {
                summary.push_str("\n\n## Active subagents at compaction\n");
                first = false;
            }
            let agent = &slot.record.visible;
            let _ = writeln!(summary, "- [{}] {:?}: {}", agent.agent_id, agent.state, agent.description);
            if agent.state == State::Waiting
                && let Some(question) = slot.active.as_ref().and_then(|a| a.question.as_ref())
            {
                let _ = writeln!(summary, "  Question: {question}");
            }
        }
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

    pub fn busy(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.lock().values().any(|slot| slot.active.is_some()))
    }

    /// `(is_child, has_group, busy)` used to assemble collaboration modules and tools.
    pub fn assembly_state(&self) -> (bool, bool, bool) {
        (self.child.is_some(), self.group.is_some(), self.busy())
    }

    pub(super) fn mark_delivered(&self, session: &SessionManager, sender: &str, delivery_id: &str) {
        let Some(group) = &self.group else { return };
        let record = {
            let mut slots = group.lock();
            let Some(slot) = slots.get_mut(sender) else { return };
            let record = &mut slot.record;
            let Some(index) = record.pending.iter().position(|result| result.id == delivery_id) else {
                return;
            };
            record.pending.remove(index);
            if record.pending.is_empty() && record.status == SubagentStatus::Undelivered {
                record.status = SubagentStatus::Delivered;
            }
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
            let initial_input = input.inbox.first_user_id();
            let again = input.clone();
            let group = Arc::clone(&self);
            let key = id.clone();
            let outcome = tokio::spawn(async move {
                child_session::run(input, turn_id, move |event| group.observe(&key, event)).await
            })
            .await;
            let run = match outcome {
                Ok(Ok(result)) => result,
                Ok(Err(_)) if again.cancel.is_cancelled() => RunResult::Stopped,
                Ok(Err(error)) => RunResult::Failed(error),
                Err(error) => {
                    tracing::error!(%id, %error, "child execution interrupted");
                    RunResult::Interrupted
                }
            };
            let group = Arc::clone(&self);
            let key = id.clone();
            let resume =
                tokio::task::spawn_blocking(move || group.finish_run(&key, run, initial_input.as_deref()))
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
    fn finish_run(&self, id: &str, run: RunResult, initial_input: Option<&str>) -> bool {
        let dir = {
            let mut slots = self.lock();
            let Some(slot) = slots.get_mut(id) else {
                return false;
            };
            slot.record.status = SubagentStatus::Finalizing;
            slot.dir.clone()
        };
        let (state, error, text) = match run {
            RunResult::Completed(answer) => (State::Completed, None, format!("Completed: {answer}")),
            RunResult::Failed(error) => (State::Failed, Some(error.clone()), format!("Failed: {error}")),
            RunResult::Stopped => (State::Stopped, None, "Stopped".into()),
            RunResult::Interrupted => (
                State::Interrupted,
                None,
                "Interrupted. Check for side effects before retrying.".to_owned(),
            ),
        };
        let mut result = SubagentDelivery {
            id: new_entry_id(),
            text: crate::tools::bound_agent_result(&format!("[{id}] {text}"), &dir),
        };
        // Serialize with parent message commits, but let send/stop run during SQLite I/O.
        let resume = self.session.with_sync(|session| {
            let mut meta = self.lock()[id].record.clone();
            meta.visible.state = state;
            meta.visible.error = error;
            meta.status = SubagentStatus::Undelivered;
            meta.pending.push(result.clone());
            if let Err(error) = session.save_subagent(&meta) {
                tracing::error!(%error, agent_id = %id, "saving child result");
                let _ = write!(result.text, "\nCould not persist status: {error}");
                meta.visible.error = Some(error.to_string());
            }
            let mut slots = self.lock();
            let slot = slots.get_mut(id).expect("active child");
            let active = slot.active.as_mut().expect("child is finalizing");
            let resume = !active.cancel.is_cancelled()
                && active.inbox.first_user_id().is_some_and(|next| initial_input != Some(&next));
            if resume {
                // A failed preparation can leave its own assignment unconsumed.
                active.turn_id = new_entry_id();
                slot.record.status = SubagentStatus::Running;
                slot.record.visible.state = State::Running;
                slot.record.visible.error = None;
            } else if active.suppressed {
                meta.pending.pop();
                meta.status = if meta.pending.is_empty() {
                    SubagentStatus::Suppressed
                } else {
                    SubagentStatus::Undelivered
                };
                slot.record = meta;
            } else {
                self.parent.agent_message(id, result.id, result.text, false);
                slot.record = meta;
                slot.active = None;
                return false;
            }
            let record = slot.record.clone();
            drop(slots);
            if let Err(error) = session.save_subagent(&record) {
                tracing::error!(%error, agent_id = %id, "saving followup or shutdown");
            }
            if !resume {
                self.lock().get_mut(id).expect("stopped child").active = None;
            }
            resume
        });
        if !resume {
            self.finish_notify();
        }
        resume
    }
}
