use std::fmt::Write as _;
mod checkpoint;
mod tools;

use super::{
    AgentEvent, SteeringInboxHandle,
    child_session::{self, ChildRun},
};
use crate::session::{SessionManager, new_entry_id};
use protocol::{SubagentState as State, VisibleSubagent};
use serde::{Deserialize, Serialize};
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
    changed: Box<dyn Fn() + Send + Sync>,
    settled: tokio::sync::Notify,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    anchor: String,
    leaf: Option<String>,
    visible: VisibleSubagent,
    disabled_modules: Vec<String>,
    allowed_mcp: Option<Vec<String>>,
    result: Option<Delivery>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Delivery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repeats: Option<String>,
    id: String,
    text: String,
}

struct Slot {
    dir: PathBuf,
    record: Record,
    active: Option<Active>,
}
struct Active {
    turn_id: String,
    inbox: SteeringInboxHandle,
    cancel: CancellationToken,
    suppressed: bool,
    finishing: bool,
    last_sent: Option<Delivery>,
}

impl Slot {
    fn save(&self) -> Result<(), String> {
        app_core::write_json_atomic(&self.dir.join(format!("{}.json", self.record.anchor)), &self.record)
            .map_err(|e| e.to_string())
    }

    fn capture_leaf(&mut self) {
        if let Ok(history) = child_session::history(&self.dir) {
            self.record.leaf = history.data().entries().last().map(|e| e.id().to_owned());
        }
    }

    fn load(
        dir: PathBuf,
        session: &SessionManager,
        parent: &SteeringInboxHandle,
    ) -> Result<Option<Self>, String> {
        let anchors = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().into_string().ok())
            .collect::<std::collections::HashSet<_>>();
        let Some(name) = session
            .data()
            .entries()
            .iter()
            .rev()
            .map(|e| format!("{}.json", e.id()))
            .find(|n| anchors.contains(n))
        else {
            return Ok(None);
        };
        let bytes = std::fs::read(dir.join(&name)).map_err(|e| e.to_string())?;
        let record: Record = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if name != format!("{}.json", record.anchor) {
            return Err("invalid delegation anchor".into());
        }
        if let Some(leaf) = &record.leaf {
            child_session::history(&dir)?.select_branch(leaf, false).map_err(|e| e.to_string())?;
        }
        let mut slot = Self { dir, record, active: None };
        let view = &mut slot.record.visible;
        if slot.dir.file_name().and_then(|s| s.to_str()) != Some(&view.agent_id) {
            return Err("subagent id mismatch".into());
        }
        if view.state.is_active() {
            view.state = State::Interrupted;
            slot.record.result = Some(Delivery {
                repeats: None,
                id: new_entry_id(),
                text: format!("[{}] Interrupted. Check for side effects before retrying.", view.agent_id),
            });
            slot.capture_leaf();
            slot.save()?;
        }
        if let Some(mail) = &slot.record.result
            && !session.contains_entry_on_any_branch(&mail.id).map_err(|error| error.to_string())?
        {
            let text = match &mail.repeats {
                Some(id) if session.data().entries().iter().any(|entry| entry.id() == id) => {
                    format!("[{}] Completed", slot.record.visible.agent_id)
                }
                _ => mail.text.clone(),
            };
            parent.defer_agent_message(mail.id.clone(), text);
        }
        Ok(Some(slot))
    }
}

impl Collaboration {
    pub(super) fn is_child(&self) -> bool {
        self.child.is_some()
    }
    pub fn root(parent: SteeringInboxHandle, changed: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            child: None,
            allowed_mcp: None,
            group: Some(Arc::new(Group {
                parent,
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
        group.lock().clear();
        let mut slots = BTreeMap::new();
        let dir = session.data().output_directory().join("subagents");
        let entries = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                tracing::warn!(%e,"reading child sessions");
                return;
            }
        };
        for entry in entries.flatten() {
            match Slot::load(entry.path(), session, &group.parent) {
                Ok(Some(slot)) => {
                    slots.insert(slot.record.visible.agent_id.clone(), slot);
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(%e,"loading child session"),
            }
        }
        *group.lock() = slots;
    }

    pub fn list(&self) -> Vec<VisibleSubagent> {
        self.group
            .as_ref()
            .map(|g| g.lock().values().map(|s| s.record.visible.clone()).collect())
            .unwrap_or_default()
    }

    pub fn history_target(&self, id: &str) -> Result<(PathBuf, Option<String>), String> {
        self.group
            .as_ref()
            .and_then(|g| {
                let slots = g.lock();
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

    pub fn stop_all(&self) {
        if let Some(g) = &self.group {
            for active in g.lock().values_mut().filter_map(|s| s.active.as_mut()) {
                active.suppressed = true;
                active.cancel.cancel();
            }
            g.parent.clear_agent_messages();
        }
    }

    pub fn busy(&self) -> bool {
        self.group.as_ref().is_some_and(|g| g.lock().values().any(|s| s.active.is_some()))
    }

    /// `(is_child, has_group, busy)` used to assemble collaboration modules and tools.
    pub fn assembly_state(&self) -> (bool, bool, bool) {
        (self.child.is_some(), self.group.is_some(), self.busy())
    }

    pub async fn shutdown(&self) {
        self.stop_all();
        if let Some(g) = &self.group {
            loop {
                let done = g.settled.notified();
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
    async fn supervise(self: Arc<Self>, id: String, mut input: ChildRun) {
        loop {
            let g = Arc::clone(&self);
            let key = id.clone();
            let turn_id = {
                let slots = self.lock();
                let Some(active) = slots.get(&id).and_then(|slot| slot.active.as_ref()) else {
                    return;
                };
                active.turn_id.clone()
            };
            let mut again = input.clone();
            let outcome = tokio::spawn(async move {
                child_session::run(input, turn_id, move |event| g.observe(&key, event)).await
            })
            .await;
            let group = Arc::clone(&self);
            let key = id.clone();
            let resume = tokio::task::spawn_blocking(move || {
                let id = key;
                let mut slots = group.lock();
                let Some(slot) = slots.get_mut(&id) else {
                    return false;
                };
                let Some(active) = slot.active.as_mut() else {
                    return false;
                };
                let info = &mut slot.record.visible;
                let (state, text) = if active.cancel.is_cancelled() {
                    (State::Stopped, "Stopped".to_owned())
                } else {
                    match outcome {
                        Ok(Ok(_)) if active.inbox.has_user_input() => {
                            active.turn_id = new_entry_id();
                            return true;
                        }
                        Ok(Ok(answer)) => (State::Completed, format!("Completed: {answer}")),
                        Ok(Err(e)) => {
                            info.error = Some(e.clone());
                            (State::Failed, format!("Failed: {e}"))
                        }
                        Err(e) => {
                            tracing::error!(%id,%e,"child execution interrupted");
                            (
                                State::Interrupted,
                                "Interrupted. Check for side effects before retrying.".into(),
                            )
                        }
                    }
                };
                active.finishing = true;
                let repeats = active
                    .last_sent
                    .as_ref()
                    .filter(|last| {
                        state == State::Completed
                            && text
                                .strip_prefix("Completed: ")
                                .is_some_and(|answer| answer.trim() == last.text)
                    })
                    .map(|last| last.id.clone());
                let mut mail = Delivery {
                    repeats,
                    id: new_entry_id(),
                    text: format!("[{id}] {text}"),
                };
                let mut finished = Slot {
                    dir: slot.dir.clone(),
                    record: slot.record.clone(),
                    active: None,
                };
                finished.record.visible.state = state;
                let suppressed = active.suppressed;
                drop(slots);
                mail.text = crate::tools::bound_agent_result(&mail.text, &finished.dir);
                finished.record.result = (!suppressed).then(|| mail.clone());
                finished.capture_leaf();
                if mail.repeats.is_some() {
                    mail.text = format!("[{id}] Completed");
                }
                if let Err(e) = finished.save() {
                    tracing::error!(%id,%e,"saving child result");
                    let _ = write!(mail.text, "\nCould not persist status: {e}");
                    finished.record.visible.error = Some(e);
                }
                let mut slots = group.lock();
                if slots.get(&id).and_then(|s| s.active.as_ref()).is_some_and(|a| !a.suppressed) {
                    group.parent.agent_message(mail.id, mail.text);
                }
                slots.insert(id, finished);
                false
            })
            .await
            .expect("child finalization");
            if resume {
                again.resume = true;
                again.fork_context = None;
                input = again;
                continue;
            }
            self.settled.notify_waiters();
            (self.changed)();
            return;
        }
    }
}
