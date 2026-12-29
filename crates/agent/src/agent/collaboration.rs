use std::fmt::Write as _;
#[cfg(test)]
mod tests;
mod tools;

use super::{
    AgentEvent, SteeringInboxHandle,
    child_session::{self, ChildRun, RunResult},
    modules::CollaborationHint,
};
use crate::session::{SessionManager, SessionWriter, SubagentDelivery, SubagentMeta, new_entry_id};
use protocol::{
    BuiltinToolName, HistoryItem, SubagentActivity, SubagentState as State, TurnEvent, VisibleSubagent,
};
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
    shutdown_errors: Mutex<Vec<String>>,
}

struct Slot {
    dir: PathBuf,
    record: SubagentMeta,
    active: Option<Active>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopSource {
    User,
    Parent,
    Shutdown,
}

struct LiveTurn {
    id: String,
    last_message: Option<String>,
    activity: super::activity::Activity,
    updates: Option<tokio::sync::broadcast::Sender<TurnEvent>>,
}

struct Active {
    live: LiveTurn,
    inbox: SteeringInboxHandle,
    cancel: CancellationToken,
    stop_source: Option<StopSource>,
}

impl LiveTurn {
    fn new() -> Self {
        Self {
            id: new_entry_id(),
            last_message: None,
            activity: Default::default(),
            updates: None,
        }
    }
}

impl Active {
    fn new(inbox: SteeringInboxHandle) -> Self {
        Self {
            live: LiveTurn::new(),
            inbox,
            cancel: CancellationToken::new(),
            stop_source: None,
        }
    }
}

fn subagent_dir(session: &SessionManager, agent_id: &str) -> PathBuf {
    session.data().output_directory().join("subagents").join(agent_id)
}

impl Slot {
    fn send(&mut self, text: String) -> Result<(), String> {
        let active = self
            .active
            .as_mut()
            .filter(|active| !active.cancel.is_cancelled())
            .ok_or("Subagent is stopping.")?;
        active.inbox.delegate(text);
        active.live.last_message = None;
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
                shutdown_errors: Mutex::default(),
            })),
        }
    }

    pub(super) fn restore(&self, session: &SessionManager) {
        let Some(group) = &self.group else { return };
        if self.is_child() {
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
            let id = &meta.visible.agent_id;
            let dir = subagent_dir(session, id);
            let mut changed = false;
            if meta.visible.state.is_active() {
                meta.visible.state = State::Interrupted;
                meta.pending.push(SubagentDelivery {
                    id: new_entry_id(),
                    text: format!("[{id}] Interrupted. Check for side effects before retrying."),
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
                    group.parent.agent_message(id, result.id.clone(), result.text.clone(), true);
                    true
                }
                Err(error) => {
                    tracing::warn!(%error, "checking subagent result");
                    true
                }
            });
            if changed && let Err(error) = session.save_subagent(&meta) {
                tracing::warn!(%error, agent_id = %id, "saving restored subagent");
            }
            slots.insert(id.clone(), Slot { dir, record: meta, active: None });
        }
        *group.lock() = slots;
    }

    pub fn list(&self) -> Vec<VisibleSubagent> {
        let Some(group) = &self.group else {
            return Vec::new();
        };
        let slots = group.lock();
        let mut records: Vec<_> = slots.values().map(|slot| &slot.record).collect();
        // Result and agent IDs are chronological UUIDv7s. Keep active rows stable as they stream.
        records.sort_by_key(|record| {
            let visible = &record.visible;
            let last = record.last_result_id.as_ref().unwrap_or(&visible.agent_id);
            std::cmp::Reverse((visible.state.is_active(), last))
        });
        records.into_iter().map(|record| record.visible.clone()).collect()
    }

    pub fn history_target(
        &self,
        id: &str,
    ) -> Result<(PathBuf, Option<super::child_session::LiveHistory>), String> {
        let group = self.group.as_ref().ok_or("未启用子代理")?;
        let mut slots = group.lock();
        let slot = slots.get_mut(id).ok_or("未知子代理")?;
        let live = slot.active.as_mut().map(|active| {
            let updates = active.live.updates.get_or_insert_with(|| tokio::sync::broadcast::channel(256).0);
            super::child_session::LiveHistory {
                turn_id: active.live.id.clone(),
                activity: active.live.activity.clone(),
                events: updates.subscribe(),
            }
        });
        Ok((slot.dir.clone(), live))
    }

    pub fn stop_by_user(&self, id: &str) -> Result<(), String> {
        self.stop(id, StopSource::User)
    }

    fn stop(&self, id: &str, source: StopSource) -> Result<(), String> {
        let group = self.group.as_ref().ok_or("未启用子代理")?;
        let mut slots = group.lock();
        let slot = slots.get_mut(id).ok_or("未知子代理")?;
        if let Some(active) = &mut slot.active {
            active.stop_source.get_or_insert(source);
            active.cancel.cancel();
        }
        Ok(())
    }

    /// Cancels active children and suppresses their results. Completed unread results stay queued.
    pub fn stop_all(&self) {
        if let Some(group) = &self.group {
            for active in group.lock().values_mut().filter_map(|slot| slot.active.as_mut()) {
                active.stop_source = Some(StopSource::Shutdown);
                active.cancel.cancel();
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.lock().values().any(|slot| slot.active.is_some()))
    }

    pub fn assembly_hint(&self, parent: protocol::ModelSelection) -> CollaborationHint {
        if self.is_child() {
            return CollaborationHint::Child;
        }
        let Some(group) = &self.group else {
            return CollaborationHint::None;
        };
        let active_agents = group
            .lock()
            .iter()
            .filter(|(_, slot)| slot.active.is_some())
            .map(|(id, slot)| (id.clone(), slot.record.visible.description.clone()))
            .collect();
        CollaborationHint::Root { parent, active_agents }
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
            record.clone()
        };
        if let Err(error) = session.save_subagent(&record) {
            tracing::warn!(%error, agent_id = %sender, "marking subagent result delivered");
        }
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        let Some(group) = &self.group else { return Ok(()) };
        self.stop_all();
        loop {
            let done = group.settled.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if !self.busy() {
                break;
            }
            done.await;
        }
        let errors = std::mem::take(&mut *group.shutdown_errors.lock().expect("shutdown errors poisoned"));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn tool_activity(name: &str, path: Option<&str>, description: Option<&str>) -> SubagentActivity {
    use BuiltinToolName::{Bash, Edit, Glob, Grep, Read, Write};
    let field = match BuiltinToolName::from_name(name) {
        Some(Read | Edit | Write | Grep | Glob) => path.map(|value| ("path", value)),
        Some(Bash) => description.map(|value| ("description", value)),
        _ => None,
    };
    let mut preview = serde_json::json!({});
    if let Some((key, text)) = field
        && text.len() <= 256
        && !text.contains(['\r', '\n'])
    {
        preview[key] = text.into();
    }
    SubagentActivity::Tool { name: name.to_owned(), args: preview }
}

impl Group {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Slot>> {
        self.slots.lock().expect("subagent state poisoned")
    }

    fn observe(&self, id: &str, event: AgentEvent) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(id) else { return };
        let visible = &mut slot.record.visible;
        if let AgentEvent::Turn(event) | AgentEvent::TurnCommitted { event, .. } = &event
            && let Some(active) = &mut slot.active
        {
            active.live.activity.apply(event);
            if let Some(tx) = &active.live.updates
                && tx.receiver_count() > 0
            {
                let _ = tx.send(event.clone());
            }
        }
        let activity = match event {
            AgentEvent::ProviderAttempt { observation, .. } => {
                observation.accumulate_into(visible.usage.get_or_insert_default());
                return;
            }
            AgentEvent::CompactionStateChanged(active) => active.then_some(SubagentActivity::Compacting),
            AgentEvent::Turn(TurnEvent::TextDelta { thinking: true, .. }) => Some(SubagentActivity::Thinking),
            AgentEvent::Turn(TurnEvent::TextDelta { .. }) => Some(SubagentActivity::Responding),
            AgentEvent::Turn(TurnEvent::ToolPreparing(progress)) => {
                Some(tool_activity(&progress.name, progress.path.as_deref(), None))
            }
            AgentEvent::Turn(TurnEvent::ItemUpdated { item: HistoryItem::Tool { .. } })
            | AgentEvent::TurnCommitted {
                event: TurnEvent::ToolFinished { .. }, ..
            } => {
                slot.active.as_ref().and_then(|active| active.live.activity.last_tool()).map(
                    |(name, args)| tool_activity(name, args["path"].as_str(), args["description"].as_str()),
                )
            }
            AgentEvent::TurnCommitted {
                event: TurnEvent::ItemUpdated { item: HistoryItem::Message { .. } },
                ..
            }
            | AgentEvent::Turn(TurnEvent::MessageDiscarded { .. }) => None,
            _ => return,
        };
        if visible.state == State::Running && visible.activity != activity {
            visible.activity = activity;
            drop(slots);
            (self.changed)();
        }
    }

    // A synchronous launch boundary breaks the Send dependency from Agent::run back to delegate.
    fn launch(self: Arc<Self>, id: String, input: ChildRun, resume: bool) {
        tokio::spawn(self.supervise(id, Arc::new(input), resume));
    }

    async fn supervise(self: Arc<Self>, id: String, input: Arc<ChildRun>, mut resume: bool) {
        let mut resident = None;
        loop {
            let turn_id = {
                let slots = self.lock();
                let Some(active) = slots.get(&id).and_then(|slot| slot.active.as_ref()) else {
                    return;
                };
                active.live.id.clone()
            };
            let initial_input = input.inbox.first_user_id();
            let group = Arc::clone(&self);
            let key = id.clone();
            let outcome = tokio::spawn(child_session::run(
                Arc::clone(&input),
                resume,
                turn_id,
                resident.take(),
                move |event| group.observe(&key, event),
            ))
            .await;
            let run = match outcome {
                Ok(Ok((result, session))) => {
                    resident = session;
                    result
                }
                Ok(Err(_)) if input.cancel.is_cancelled() => RunResult::Stopped,
                Ok(Err(error)) => RunResult::Failed(error),
                Err(error) => {
                    tracing::error!(%id, %error, "child execution interrupted");
                    RunResult::Interrupted
                }
            };
            let group = Arc::clone(&self);
            let key = id.clone();
            resume =
                tokio::task::spawn_blocking(move || group.finish_run(&key, run, initial_input.as_deref()))
                    .await
                    .expect("child finalization completes while the runtime is running");
            if !resume {
                return;
            }
        }
    }

    // Keep the active slot reachable by stop_all and delegate until the last write completes.
    fn finish_run(&self, id: &str, run: RunResult, initial_input: Option<&str>) -> bool {
        let (dir, stopped_by_user) = {
            let slots = self.lock();
            let Some(slot) = slots.get(id) else {
                return false;
            };
            (
                slot.dir.clone(),
                slot.active.as_ref().is_some_and(|a| a.stop_source == Some(StopSource::User)),
            )
        };
        let cleanup_failed = matches!(run, RunResult::CleanupFailed(_));
        let (state, error, text) = match run {
            RunResult::Background(answer) => (State::Running, None, format!("Completed: {answer}")),
            RunResult::Completed(answer) => (State::Completed, None, format!("Completed: {answer}")),
            RunResult::Failed(error) | RunResult::CleanupFailed(error) => {
                (State::Failed, Some(error.clone()), format!("Failed: {error}"))
            }
            RunResult::Stopped if stopped_by_user => (State::Stopped, None, "Stopped by the user.".into()),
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
            meta.visible.activity = (state == State::Running).then_some(SubagentActivity::Background);
            meta.visible.error = error;
            meta.last_result_id = Some(result.id.clone());
            meta.pending.push(result.clone());
            if let Err(error) = session.save_subagent(&meta) {
                tracing::error!(%error, agent_id = %id, "saving child result");
                let _ = write!(result.text, "\nCould not persist status: {error}");
                meta.visible.error = Some(error.to_string());
            }
            let mut slots = self.lock();
            let slot = slots.get_mut(id).expect("active child");
            let active = slot.active.as_mut().expect("child is finalizing");
            // A failed preparation can leave its own assignment unconsumed.
            let followup = !active.cancel.is_cancelled()
                && active.inbox.first_user_id().is_some_and(|next| initial_input != Some(&next));
            // A resident child still owns its processes, even if a stop raced this write.
            let resume = state == State::Running || followup;
            if resume {
                active.live = LiveTurn::new();
                meta.visible.state = State::Running;
                meta.visible.error = None;
            }
            // A followup replaces a successful answer, but the parent must still learn about failures.
            let suppressed = active.stop_source == Some(StopSource::Shutdown);
            if suppressed && cleanup_failed {
                self.shutdown_errors
                    .lock()
                    .expect("shutdown errors poisoned")
                    .push(format!("[{id}] {text}"));
            }
            if suppressed || (followup && matches!(state, State::Completed | State::Running)) {
                meta.pending.pop();
            } else {
                self.parent.agent_message(id, result.id, result.text, false);
            }
            slot.record = meta;
            if !resume && !suppressed {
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
            self.settled.notify_waiters();
        }
        (self.changed)();
        resume
    }
}
