use std::sync::Arc;

use super::Command;
use super::activity::Activity;
use super::actor::SessionActor;
use super::state::TurnLifecycle;
use agent::agent::AgentEvent;
use agent::session::{SessionError, lock_writer};
use protocol::{
    SessionFailure, SessionOperation, SessionPhase, SessionReadResult, SessionRuntime, StreamEvent,
    ThreadSummary, TurnEvent, TurnEventEnvelope, TurnStatus,
};

pub(super) struct ConversationView {
    pub(super) last_event_revision: u64,
    pub(super) summary: ThreadSummary,
    pub(super) activity: Activity,
    pub(super) failure: Option<SessionFailure>,
    usage: protocol::SessionModelUsage,
    pub(super) context_usage: Option<protocol::ContextUsage>,
    pub(super) context: Option<Vec<protocol::ContextModule>>,
}

impl ConversationView {
    pub(super) fn new(
        summary: ThreadSummary,
        usage: protocol::SessionModelUsage,
        context_usage: Option<protocol::ContextUsage>,
        initial_revision: u64,
    ) -> Self {
        Self {
            last_event_revision: initial_revision,
            summary,
            activity: Activity::default(),
            failure: None,
            usage,
            context_usage,
            context: None,
        }
    }

    pub(super) fn begin(&mut self, turn_id: Option<String>) {
        self.activity = Activity::with_turn_id(turn_id);
        self.failure = None;
    }

    pub(super) fn reset(&mut self, usage: protocol::SessionModelUsage) {
        self.activity = Activity::default();
        self.failure = None;
        self.usage = usage;
        self.context = None;
    }
}

impl SessionActor {
    pub(super) fn start_result(&self) -> protocol::SessionStartResult {
        protocol::SessionStartResult {
            summary: self.view.summary.clone(),
            status: self.status(),
            revision: self.view.last_event_revision,
        }
    }

    pub(super) fn status(&self) -> protocol::SessionStatus {
        protocol::SessionStatus {
            phase: self.state.phase(),
            failure: self.view.failure.clone(),
        }
    }

    pub(super) fn runtime_with_context_usage(
        &self,
        context_usage: Option<protocol::ContextUsage>,
    ) -> SessionRuntime {
        SessionRuntime {
            phase: self.state.phase(),
            selection: self.state.model.clone(),
            context_usage,
            model_usage: self.view.usage.has_metrics().then(|| self.view.usage.clone()),
            pending_question: match &self.state.turn {
                TurnLifecycle::Running { .. } => self.state.questions.pending(),
                TurnLifecycle::Idle => None,
            },
            pending_messages: self
                .resources
                .steering_inbox
                .lock()
                .expect("turn inbox lock poisoned")
                .pending()
                .iter()
                .filter_map(|request| {
                    request.user_input().map(|input| protocol::PendingUserMessage {
                        item_id: request.item_id(),
                        text: input.text.clone(),
                        images: input.images.iter().map(|image| image.attachment.clone()).collect(),
                        files: input.files.clone(),
                        annotations: input.annotations.clone(),
                    })
                })
                .collect(),
            failure: self.view.failure.clone(),
        }
    }

    pub(super) fn read(
        &mut self,
        reply: tokio::sync::oneshot::Sender<Result<SessionReadResult, SessionError>>,
    ) {
        if reply.is_closed() {
            return;
        }
        let resources = Arc::clone(&self.resources);
        let mailbox = self.mailbox.clone();
        self.workers.spawn_blocking(move || {
            let (leaf, latest_context, history) = {
                let writer = lock_writer(&resources.writer);
                let data = writer.data();
                let leaf = data.entries().last().map(|entry| entry.id().to_owned());
                let latest_context = crate::runtime::history::latest_context_usage(data.entries());
                let history = resources.history_cache.lock().expect("history cache lock poisoned").sync(data);
                (leaf, latest_context, history)
            };
            let _ = mailbox.send(Command::Ordered(Box::new(move |actor| {
                let is_fresh = match actor.resources.writer.try_lock() {
                    Ok(writer) => {
                        writer.data().entries().last().map(agent::session::SessionEntry::id)
                            == leaf.as_deref()
                    }
                    Err(std::sync::TryLockError::WouldBlock) => false,
                    Err(std::sync::TryLockError::Poisoned(_)) => panic!("session writer lock poisoned"),
                };
                if !is_fresh {
                    actor.read(reply);
                    return;
                }
                let context_usage = latest_context
                    .and_then(|latest| latest.resolve(&actor.state.model, actor.state.last_context_window));
                actor.view.context_usage = context_usage.clone();
                let _ = reply.send(history.map(|history| actor.finish_read(context_usage, history)));
            })));
        });
    }

    pub(super) fn finish_read(
        &self,
        context_usage: Option<protocol::ContextUsage>,
        mut history: protocol::ThreadHistory,
    ) -> SessionReadResult {
        let background_tasks = self.resources.bash_tasks.list().into_iter().map(Into::into).collect();
        let runtime = self.runtime_with_context_usage(context_usage);
        self.view.activity.merge(&mut history);
        SessionReadResult {
            revision: self.view.last_event_revision,
            history,
            runtime,
            background_tasks,
            context: self.view.context.clone(),
        }
    }

    pub(super) fn publish(&mut self, event: StreamEvent) {
        self.view.last_event_revision = self.hub.emit(event);
    }

    pub(super) fn publish_changed(&mut self) {
        match self.resources.writer.try_lock() {
            Ok(writer) => {
                self.view.context_usage = crate::runtime::history::context_usage(
                    writer.data().entries(),
                    &self.state.model,
                    self.state.last_context_window,
                );
            }
            Err(std::sync::TryLockError::WouldBlock) => {}
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("session writer lock poisoned"),
        }
        let payload = self.runtime_with_context_usage(self.view.context_usage.clone());
        self.publish(StreamEvent::SessionChanged {
            session_id: self.thread_id.clone(),
            payload,
        });
    }

    pub(super) fn publish_summary(&mut self, summary: ThreadSummary) {
        self.view.summary = summary.clone();
        self.publish(StreamEvent::SessionSummaryChanged { summary });
    }

    pub(super) fn on_event(&mut self, source: SessionOperation, event: AgentEvent) {
        match event {
            AgentEvent::SessionStateChanged => self.publish_changed(),
            AgentEvent::ProviderAttempt { observation } => {
                crate::runtime::history::accumulate_request_usage(&mut self.view.usage, &observation);
                self.publish_changed();
            }
            AgentEvent::Turn(event) => {
                let compacting_changed = if source == SessionOperation::Turn {
                    match &event {
                        TurnEvent::ItemUpdated {
                            item:
                                protocol::HistoryItem::Compaction { .. }
                                | protocol::HistoryItem::CompactionResult { .. },
                        } => {
                            self.state.compacting = matches!(
                                event,
                                TurnEvent::ItemUpdated {
                                    item: protocol::HistoryItem::CompactionResult {
                                        status: TurnStatus::Running,
                                        ..
                                    }
                                }
                            );
                            true
                        }
                        TurnEvent::MessageDiscarded { .. } if self.state.compacting => {
                            self.state.compacting = false;
                            true
                        }
                        _ => false,
                    }
                } else {
                    false
                };
                self.publish_event(event);
                if compacting_changed {
                    self.publish_changed();
                }
            }
        }
    }

    pub(super) fn publish_event(&mut self, mut event: TurnEvent) {
        match &mut event {
            TurnEvent::ItemUpdated {
                item:
                    protocol::HistoryItem::Message {
                        id,
                        branch,
                        role: protocol::HistoryMessageRole::User,
                        ..
                    },
            } => {
                let (branch_info, summary) = self.read_user_message_meta(id);
                *branch = branch_info;
                self.publish_summary(summary);
            }
            TurnEvent::MessageFinished { items, .. } => {
                agent::message::attach_usage(items, &self.view.usage);
            }
            TurnEvent::TurnCompleted { stats, .. } | TurnEvent::TurnFailed { stats, .. } => {
                *stats = Some(self.view.usage.clone());
            }
            TurnEvent::ContextLoaded { context } => {
                self.view.context = Some(context.clone());
            }
            _ => {}
        }
        let phase = self.state.phase();
        if phase != SessionPhase::Idle {
            self.view.activity.apply(&event);
        }
        self.publish(StreamEvent::TurnEvent {
            session_id: self.thread_id.clone(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: self.view.activity.turn_id(),
                event,
                phase,
            }),
        });
    }

    fn read_user_message_meta(&self, id: &str) -> (Option<protocol::BranchInfo>, ThreadSummary) {
        let extract = |writer: &agent::session::SessionManager| {
            let data = writer.data();
            let branch = id.strip_suffix(":text:0").and_then(|entry_id| data.branch_info(entry_id).cloned());
            (branch, data.summary().clone())
        };
        match self.resources.writer.try_lock() {
            Ok(writer) => extract(&writer),
            Err(std::sync::TryLockError::WouldBlock) => {
                let is_multi_thread = tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                    handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
                });
                if is_multi_thread {
                    tokio::task::block_in_place(|| extract(&lock_writer(&self.resources.writer)))
                } else {
                    extract(&lock_writer(&self.resources.writer))
                }
            }
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("session writer lock poisoned"),
        }
    }
}
