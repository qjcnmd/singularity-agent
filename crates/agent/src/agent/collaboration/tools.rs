use super::{Active, ChildRun, Collaboration, Slot, State, StopSource, VisibleSubagent, new_entry_id};
use crate::agent::{
    Agent, SteeringInboxHandle,
    request::LoadedPrefix,
    subagent_config::{Delegation, DelegationRequest},
};
use crate::session::SubagentMeta;
use crate::tools::ToolExecution;
use model::ToolDefinition;
use protocol::BuiltinToolName as Name;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub(crate) enum Capabilities {
    #[default]
    None,
    Root(Option<Arc<Delegation>>),
    Child,
}

impl Capabilities {
    pub(crate) fn enabled(&self, name: Name) -> bool {
        match self {
            Self::None => false,
            Self::Root(policy) => match name {
                Name::Subagent => policy.is_some(),
                Name::SendMessage | Name::StopAgent | Name::ListAgents | Name::WaitAgent => true,
                _ => false,
            },
            Self::Child => matches!(name, Name::SendMessage | Name::WaitAgent),
        }
    }
    pub(crate) fn schema(&self, name: Name) -> Option<ToolDefinition> {
        if !self.enabled(name) {
            return None;
        }
        let (description, properties, required) = match (self, name) {
            (Self::Root(Some(config)), Name::Subagent) => return Some(config.schema()),
            (Self::Root(_), Name::SendMessage) => (
                "Send a message to an existing subagent. If idle, it resumes with its previous context and settings.",
                json!({"agent_id":{"type":"string"},"message":{"type":"string"}}),
                vec!["agent_id", "message"],
            ),
            (Self::Child, Name::SendMessage) => (
                "Send a message to the parent. For a question, call wait_agent next to receive the reply before acting.",
                json!({"message":{"type":"string"}}),
                vec!["message"],
            ),
            (Self::Child, Name::WaitAgent) => (
                "Wait for a message from the parent. Call last in the batch. Read the reply before continuing.",
                json!({}),
                vec![],
            ),
            (_, Name::ListAgents) => (
                "List subagent IDs, tasks, current states and messages awaiting a reply.",
                json!({}),
                vec![],
            ),
            (_, Name::WaitAgent) => (
                "Wait for a message, result or user input. Call last in the batch. Content arrives separately.",
                json!({}),
                vec![],
            ),
            (_, Name::StopAgent) => (
                "Request cancellation of an active subagent.",
                json!({"agent_id":{"type":"string"}}),
                vec!["agent_id"],
            ),
            _ => return None,
        };
        Some(ToolDefinition {
            name: name.as_str().into(),
            description: description.into(),
            parameters_schema: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
        })
    }
}

impl Agent {
    pub(in crate::agent) async fn collaborate(
        &self,
        name: Name,
        args: Value,
        loaded: &LoadedPrefix,
        cancel: &CancellationToken,
    ) -> ToolExecution {
        let caps = &loaded.registry.collaboration;
        let result = match (name, caps) {
            (Name::Subagent, Capabilities::Root(Some(policy))) => match policy.resolve(&args) {
                Ok(request) => self.delegate(request, cancel).await,
                Err(error) => Err(error),
            },
            _ => self.control(name, &args, cancel).await,
        };
        match result {
            Ok(text) => ToolExecution::text(text),
            Err(e) => ToolExecution::error(e),
        }
    }

    async fn delegate(
        &self,
        request: DelegationRequest,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let handles = &self.requests.handles;
        let group = Arc::clone(handles.collaboration.group.as_ref().ok_or("Delegation unavailable")?);
        let path = handles
            .session
            .read_async(crate::session::SessionData::output_directory)
            .await
            .join("subagents");
        let mut config = self.requests.config.clone();
        let parent = handles.clone();
        let signal = cancel.clone();
        let start = tokio::task::spawn_blocking(move || {
            if signal.is_cancelled() {
                return Err("Cancelled".to_owned());
            }
            let (record, prompt, resume) = match request {
                DelegationRequest::Resume { agent_id, prompt } => {
                    let mut slots = group.lock();
                    let existing = slots.get_mut(&agent_id).ok_or("Unknown agent_id")?;
                    if existing.active.is_some() {
                        existing.send(prompt)?;
                        drop(slots);
                        (group.changed)();
                        return Ok(format!("Queued for {agent_id}"));
                    }
                    let mut record = existing.record.clone();
                    drop(slots);
                    if !path.join(&agent_id).join("singularity.db").is_file() {
                        return Err("No saved history. Start a new subagent.".into());
                    }
                    record.visible.error = None;
                    record.visible.state = State::Running;
                    (record, prompt, true)
                }
                DelegationRequest::New {
                    prompt,
                    description,
                    selection,
                    allowed_mcp,
                    disabled_modules,
                } => {
                    let visible = VisibleSubagent {
                        agent_id: new_entry_id(),
                        description: description.unwrap_or_else(|| prompt.chars().take(52).collect()),
                        selection,
                        state: State::Running,
                        activity: None,
                        error: None,
                        usage: None,
                    };
                    (
                        SubagentMeta {
                            last_result_id: None,
                            visible,
                            allowed_mcp,
                            disabled_modules,
                            pending: Vec::new(),
                        },
                        prompt,
                        false,
                    )
                }
            };
            let id = record.visible.agent_id.clone();
            let dir = path.join(&id);
            config.disabled_modules = record.disabled_modules.clone();

            let inbox = SteeringInboxHandle::default();
            inbox.delegate(prompt);
            let cancel = CancellationToken::new();
            let child = ChildRun {
                dir: dir.clone(),
                resume,
                parent,
                config,
                selection: record.visible.selection.clone(),
                inbox: inbox.clone(),
                cancel: cancel.clone(),
                collaboration: Collaboration {
                    group: Some(Arc::clone(&group)),
                    child: Some(id.clone()),
                    allowed_mcp: record.allowed_mcp.clone(),
                },
            };
            let slot = Slot {
                dir,
                record,
                active: Some(Active {
                    live: Default::default(),
                    turn_id: new_entry_id(),
                    inbox,
                    cancel,
                    stop_source: None,
                    last_message: None,
                }),
            };
            group.register(slot, &signal)?;
            group.launch(id.clone(), child);
            Ok(format!("agent_id={id}"))
        });
        start.await.map_err(|e| e.to_string())?
    }

    async fn control(&self, name: Name, args: &Value, cancel: &CancellationToken) -> Result<String, String> {
        let c = &self.requests.handles.collaboration;
        let g = c.group.as_ref().ok_or("No parent session")?;
        let string = |key: &str| {
            args[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("Missing {key}"))
        };
        let allowed = match (name, &c.child) {
            (Name::WaitAgent, _) | (Name::ListAgents, None) => &[][..],
            (Name::StopAgent, None) => &["agent_id"][..],
            (Name::SendMessage, None) => &["agent_id", "message"][..],
            (Name::SendMessage, Some(_)) => &["message"][..],
            _ => return Err("Unavailable capability".into()),
        };
        if !args.as_object().is_some_and(|a| a.keys().all(|k| allowed.contains(&k.as_str()))) {
            return Err("Invalid arguments".into());
        }
        match name {
            Name::ListAgents => {
                let agents = g
                    .lock()
                    .values()
                    .map(|slot| {
                        let current = &slot.record.visible;
                        let mut row = json!({
                            "agent_id": current.agent_id,
                            "description": current.description,
                            "state": current.state,
                        });
                        if current.state == State::Waiting
                            && let Some(message) =
                                slot.active.as_ref().and_then(|active| active.last_message.as_ref())
                        {
                            row["message"] = json!(message);
                        }
                        row
                    })
                    .collect::<Vec<_>>();
                Ok(Value::Array(agents).to_string())
            }
            Name::WaitAgent => {
                if let Some(id) = &c.child {
                    {
                        let mut slots = g.lock();
                        let slot = slots.get_mut(id).ok_or("Unknown sender")?;
                        if self.inbox().has_user_input() {
                            return Ok("Input available".into());
                        }
                        if slot.active.as_ref().is_none_or(|active| active.last_message.is_none()) {
                            return Err("Send the parent a message before waiting for a reply.".into());
                        }
                        slot.record.visible.state = State::Waiting;
                        slot.record.visible.activity = None;
                    }
                    g.settled.notify_waiters();
                    (g.changed)();
                    tokio::select! {
                        () = cancel.cancelled() => Err("Cancelled".into()),
                        () = self.inbox().wait(true) => Ok("Input available".into()),
                    }
                } else {
                    loop {
                        // A child can start waiting after the parent consumed its question.
                        let changed = g.settled.notified();
                        if !g.lock().values().any(|s| s.record.visible.state == State::Running)
                            && self.inbox().is_empty()
                        {
                            return Err(
                                "No subagent can proceed. Check list_agents for pending questions.".into()
                            );
                        }
                        tokio::select! {
                            () = cancel.cancelled() => return Err("Cancelled".into()),
                            () = self.inbox().wait(false) => return Ok("Input available".into()),
                            () = changed => {}
                        }
                    }
                }
            }
            Name::StopAgent => {
                c.stop(string("agent_id")?, StopSource::Parent)?;
                Ok("Stop requested".into())
            }
            Name::SendMessage => {
                let message = string("message")?;
                if let Some(id) = &c.child {
                    let mut slots = g.lock();
                    let active =
                        slots.get_mut(id).and_then(|slot| slot.active.as_mut()).ok_or("Unknown sender")?;
                    if cancel.is_cancelled() || active.cancel.is_cancelled() {
                        return Err("Stopped".into());
                    }
                    active.last_message = Some(message.to_owned());
                    g.parent.agent_message(id, new_entry_id(), format!("[{id}] Message: {message}"), false);
                } else {
                    return self
                        .delegate(
                            DelegationRequest::Resume {
                                agent_id: string("agent_id")?.to_owned(),
                                prompt: message.to_owned(),
                            },
                            cancel,
                        )
                        .await;
                }
                (g.changed)();
                Ok("Queued".into())
            }
            _ => Err("Unknown action".into()),
        }
    }
}

impl super::Group {
    pub(super) fn register(&self, slot: Slot, signal: &CancellationToken) -> Result<(), String> {
        self.session.with_sync(|session| {
            if signal.is_cancelled() {
                return Err("Cancelled".to_owned());
            }
            session.save_subagent(&slot.record).map_err(|error| error.to_string())?;
            self.lock().insert(slot.record.visible.agent_id.clone(), slot);
            Ok::<_, String>(())
        })?;
        (self.changed)();
        Ok(())
    }
}
