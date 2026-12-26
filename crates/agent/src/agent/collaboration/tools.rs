use super::{Active, ChildRun, Collaboration, Record, Slot, State, VisibleSubagent, new_entry_id};
use crate::agent::{
    Agent, AgentError, RequestContext, SteeringInboxHandle,
    modules::Assembly,
    request::LoadedPrefix,
    subagent_config::{Delegation, DelegationRequest},
};
use crate::tools::ToolExecution;
use model::ToolDefinition;
use protocol::BuiltinToolName as Name;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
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
                Name::SendMessage | Name::StopAgent | Name::WaitAgent => true,
                _ => false,
            },
            Self::Child => name == Name::SendMessage,
        }
    }
    pub(crate) fn schema(&self, name: Name) -> Option<ToolDefinition> {
        if !self.enabled(name) {
            return None;
        }
        let (description, properties, required) = match (self, name) {
            (Self::Root(Some(config)), Name::Subagent) => return Some(config.schema()),
            (Self::Root(_), Name::SendMessage) => (
                "Send instructions or a reply to an active subagent.",
                json!({"agent_id":{"type":"string"},"message":{"type":"string"}}),
                vec!["agent_id", "message"],
            ),
            (Self::Child, Name::SendMessage) => (
                "Ask the parent a question or flag an issue that needs attention before you finish.",
                json!({"message":{"type":"string"},"wait_for_reply":{"type":"boolean","description":"Pause until the parent replies."}}),
                vec!["message"],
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

impl RequestContext {
    pub(in crate::agent) async fn configure_collaboration(&self, cwd: &Path, assembly: &mut Assembly) {
        let collab = &self.handles.collaboration;
        let caps = if collab.child.is_some() {
            assembly.modules.retain(|m| m.id != "subagent");
            assembly.messages.insert(0, model::Message::developer(
                "You are a subagent. Treat inherited history as background. Finish background commands before returning. Your final answer goes to the parent automatically."
            ));
            Capabilities::Child
        } else if collab.group.is_none() || self.config.disabled_modules.iter().any(|s| s == "subagent") {
            return;
        } else {
            let policy = match self.delegation(cwd).await {
                Ok(policy) => Some(Arc::new(policy)),
                Err(error) => {
                    tracing::warn!(%error, "subagent configuration unavailable");
                    let busy = collab.busy();
                    if let Some(module) = assembly.modules.iter_mut().find(|m| m.id == "subagent") {
                        module.enabled = busy;
                        module.detail = error.to_string();
                    }
                    if !busy {
                        return;
                    }
                    None
                }
            };
            Capabilities::Root(policy)
        };
        let defs = Name::ALL.iter().filter_map(|name| caps.schema(*name)).collect::<Vec<_>>();
        let tokens = model::estimate_tool_tokens(&defs);
        if let Some(m) = assembly
            .modules
            .iter_mut()
            .find(|m| m.id == "subagent" || matches!(caps, Capabilities::Child) && m.id == "system")
        {
            m.tokens += tokens;
        }
        assembly.registry.collaboration = caps;
    }

    async fn delegation(&self, cwd: &Path) -> Result<Delegation, AgentError> {
        let selection = self.handles.session.read_async(|s| s.latest_selection().clone()).await;
        let servers = self
            .handles
            .mcp
            .list(cwd)
            .await
            .map_err(std::io::Error::other)?
            .into_iter()
            .map(|s| s.server.server_id)
            .collect();
        let config = self.config.clone();
        let models = Arc::clone(&self.handles.models);
        let result = tokio::task::spawn_blocking(move || {
            Delegation::load(
                &config.instruction_home,
                &selection,
                &config.disabled_modules,
                &models,
                servers,
                config.interactive_ui,
            )
        })
        .await
        .map_err(std::io::Error::other)?;
        result.map_err(|error| std::io::Error::other(error).into())
    }
}

impl Agent {
    pub(in crate::agent) async fn collaborate(
        &self,
        name: Name,
        args: Value,
        loaded: &LoadedPrefix,
        anchor: &str,
        cancel: &CancellationToken,
    ) -> ToolExecution {
        let caps = &loaded.registry.collaboration;
        let result = match (name, caps) {
            (Name::Subagent, Capabilities::Root(Some(policy))) => match policy.resolve(&args) {
                Ok(request) => self.delegate(request, anchor, cancel).await,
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
        anchor: &str,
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
        let anchor = anchor.to_owned();
        let signal = cancel.clone();
        let start = tokio::task::spawn_blocking(move || {
            let mut slots = group.lock();
            if signal.is_cancelled() {
                return Err("Cancelled".to_owned());
            }
            let resume = request.agent_id.is_some();
            let id = request.agent_id.unwrap_or_else(new_entry_id);
            let dir = path.join(&id);
            let mut record = if resume {
                let existing = slots.get_mut(&id).ok_or("Unknown agent_id")?;
                if existing.active.is_some() {
                    existing.send(request.prompt)?;
                    return Ok(format!("Queued for {id}"));
                }
                if existing.record.leaf.is_none() {
                    return Err("No saved history. Omit agent_id to start a new subagent.".into());
                }
                let mut resumed = existing.record.clone();
                resumed.visible.description =
                    request.description.unwrap_or_else(|| request.prompt.chars().take(52).collect());
                resumed
            } else {
                let description =
                    request.description.unwrap_or_else(|| request.prompt.chars().take(52).collect());
                let visible = VisibleSubagent {
                    agent_id: id.clone(),
                    description,
                    selection: request.selection,
                    state: State::Running,
                    error: None,
                    usage: None,
                };
                Record {
                    anchor: anchor.clone(),
                    leaf: None,
                    visible,
                    allowed_mcp: request.allowed_mcp,
                    disabled_modules: request.disabled_modules,
                    result: None,
                }
            };
            drop(slots);
            let previous_leaf = record.leaf.take();
            record.anchor = anchor.clone();
            record.result = None;
            record.visible.error = None;
            record.visible.state = State::Running;
            config.disabled_modules = record.disabled_modules.clone();

            let inbox = SteeringInboxHandle::default();
            inbox.delegate(request.prompt);
            let cancel = CancellationToken::new();
            let child = ChildRun {
                dir: dir.clone(),
                resume,
                parent,
                config,
                selection: record.visible.selection.clone(),
                fork_context: (!resume && request.fork_context).then_some(anchor),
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
                    turn_id: new_entry_id(),
                    inbox,
                    cancel,
                    suppressed: false,
                    finishing: false,
                    last_sent: None,
                }),
            };
            std::fs::create_dir_all(&slot.dir).map_err(|e| e.to_string())?;
            slot.save()?;
            let mut slots = group.lock();
            if signal.is_cancelled() {
                drop(slots);
                child.cancel.cancel();
                let mut stopped = slot;
                stopped.record.leaf = previous_leaf;
                stopped.record.visible.state = State::Stopped;
                stopped.save()?;
                return Err("Cancelled".into());
            }
            slots.insert(id.clone(), slot);
            drop(slots);
            (group.changed)();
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
            (Name::WaitAgent, None) => &[][..],
            (Name::StopAgent, None) => &["agent_id"][..],
            (Name::SendMessage, None) => &["agent_id", "message"][..],
            (Name::SendMessage, Some(_)) => &["message", "wait_for_reply"][..],
            _ => return Err("Unavailable capability".into()),
        };
        if !args.as_object().is_some_and(|a| a.keys().all(|k| allowed.contains(&k.as_str()))) {
            return Err("Invalid arguments".into());
        }
        match name {
            Name::WaitAgent => {
                if !g.lock().values().any(|s| s.record.visible.state == State::Running)
                    && self.inbox.is_empty()
                {
                    return Err("No subagent can proceed. Reply to any pending questions.".into());
                }
                self.wait_for_mail(cancel, None).await
            }
            Name::StopAgent => {
                c.stop(string("agent_id")?)?;
                Ok("Stop requested".into())
            }
            Name::SendMessage => {
                let message = string("message")?;
                if let Some(id) = &c.child {
                    let wait = match args.get("wait_for_reply") {
                        None => false,
                        Some(v) => v.as_bool().ok_or("Expected boolean wait_for_reply")?,
                    };
                    let previous_replies;
                    {
                        let mut slots = g.lock();
                        let s = slots.get_mut(id).ok_or("Unknown sender")?;
                        if cancel.is_cancelled() || s.active.as_ref().is_none_or(|a| a.cancel.is_cancelled())
                        {
                            return Err("Stopped".into());
                        }
                        let message_id = new_entry_id();
                        if let Some(active) = s.active.as_mut() {
                            active.last_sent = Some(super::Delivery {
                                id: message_id.clone(),
                                text: message.trim().to_owned(),
                                repeats: None,
                            });
                        }
                        previous_replies = self.inbox.pending_replies();
                        let kind = if wait {
                            s.record.visible.state = State::Waiting;
                            "Question"
                        } else {
                            "Message"
                        };
                        g.parent.agent_message(message_id, format!("[{id}] {kind}: {message}"));
                    }
                    (g.changed)();
                    if wait {
                        let result = self.wait_for_mail(cancel, Some(previous_replies)).await;
                        if let Some(s) = g.lock().get_mut(id) {
                            s.record.visible.state = State::Running;
                        }
                        (g.changed)();
                        return result;
                    }
                } else {
                    g.lock()
                        .get_mut(string("agent_id")?)
                        .ok_or("Unknown agent_id")?
                        .send(message.to_owned())?;
                }
                Ok("Queued".into())
            }
            _ => Err("Unknown action".into()),
        }
    }

    async fn wait_for_mail(
        &self,
        signal: &CancellationToken,
        previous_replies: Option<usize>,
    ) -> Result<String, String> {
        tokio::select! {
            ()=signal.cancelled()=>Err("Cancelled".into()),
            ()=self.inbox.wait(previous_replies)=>Ok("Input available".into()),
        }
    }
}

impl Slot {
    fn send(&mut self, text: String) -> Result<(), String> {
        let a = self
            .active
            .as_ref()
            .filter(|a| !a.finishing && !a.cancel.is_cancelled())
            .ok_or("Subagent inactive. Resume with subagent and agent_id.")?;
        self.record.visible.state = State::Running;
        a.inbox.delegate(text);
        Ok(())
    }
}
