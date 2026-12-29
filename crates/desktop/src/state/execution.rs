use std::sync::{Arc, OnceLock};

use protocol::{
    ContextModule, HistoryItem, HistoryMessageRole, SessionReadResult, SessionRuntime, ThreadSummary,
    ThreadTurn, ToolResult, ToolStatus, TurnErrorDetail, TurnEvent, TurnEventEnvelope, TurnStatus,
    VisibleBackgroundTask,
};

#[derive(Debug, Clone, PartialEq)]
pub enum SessionContext {
    Missing,
    Loading(u64),
    Failed(String),
    Loaded(Vec<ContextModule>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubagentDetail {
    pub agent_id: String,
    pub seq: Option<u64>,
    history: Option<Result<protocol::ThreadHistory, protocol::RpcError>>,
    preparing: Option<protocol::ToolPreparation>,
    timeline: OnceLock<Vec<super::timeline::TimelineRow>>,
    pub revision: u64,
}

impl SubagentDetail {
    pub(super) fn new(agent_id: String) -> Self {
        Self { agent_id, ..Self::default() }
    }

    pub(crate) fn history(&self) -> Option<&Result<protocol::ThreadHistory, protocol::RpcError>> {
        self.history.as_ref()
    }

    pub(crate) fn timeline(&self) -> &[super::timeline::TimelineRow] {
        self.timeline.get_or_init(|| match &self.history {
            Some(Ok(h)) => super::timeline::build_subagent_timeline(&h.turns, self.preparing.as_ref()),
            _ => Vec::new(),
        })
    }

    pub(super) fn replace_history(&mut self, result: Result<protocol::ThreadHistory, protocol::RpcError>) {
        self.invalidate_timeline();
        self.history = Some(result);
        self.preparing = None;
    }

    pub(super) fn update(&mut self, event: Option<TurnEvent>) {
        // Drop cached TimelineRow Arc<ThreadTurn> handles before Arc::make_mut clones the turn.
        self.invalidate_timeline();
        let (Some(event), Some(Ok(history))) = (event, &mut self.history) else {
            self.seq = None;
            return;
        };
        apply_turn_event(
            &mut history.turns,
            &mut self.preparing,
            TurnEventEnvelope {
                turn_id: None,
                phase: protocol::SessionPhase::Running,
                event,
            },
        );
    }

    fn invalidate_timeline(&mut self) {
        self.timeline.take();
        self.revision = self.revision.wrapping_add(1);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionView {
    pub subagents: Vec<protocol::VisibleSubagent>,
    pub subagent_detail: Option<SubagentDetail>,
    pub summary: ThreadSummary,
    pub runtime: SessionRuntime,
    pub facts: Vec<Arc<ThreadTurn>>,
    pub preparing: Option<protocol::ToolPreparation>,
    pub context: SessionContext,
    pub compaction_committed: bool,
}

pub fn has_error_item(turn: &ThreadTurn, error: Option<&TurnErrorDetail>) -> bool {
    let Some(item_id) = error.and_then(|e| e.item_id.as_deref()) else {
        return false;
    };
    turn.items.iter().any(|item| {
        item.id() == item_id
            && matches!(
                item,
                HistoryItem::Message { status: TurnStatus::Failed, .. }
                    | HistoryItem::Thinking { status: TurnStatus::Failed, .. }
                    | HistoryItem::Tool { status: ToolStatus::Failed, .. }
                    | HistoryItem::CompactionResult { status: TurnStatus::Failed, .. }
            )
    })
}

pub fn read_execution(source: SessionReadResult) -> (SessionView, Vec<VisibleBackgroundTask>, u64) {
    let view = SessionView {
        subagents: source.subagents,
        subagent_detail: None,
        summary: source.history.summary,
        runtime: source.runtime,
        facts: source.history.turns,
        preparing: None,
        compaction_committed: false,
        context: source.context.map_or(SessionContext::Missing, SessionContext::Loaded),
    };
    (view, source.background_tasks, source.revision)
}

pub fn finish_turn(turn: &mut ThreadTurn, status: TurnStatus) {
    turn.status = status;
    for item in &mut turn.items {
        match item {
            HistoryItem::Message { status: s, .. }
            | HistoryItem::Thinking { status: s, .. }
            | HistoryItem::CompactionResult { status: s, .. }
                if *s == TurnStatus::Running =>
            {
                *s = status;
            }
            HistoryItem::Tool { status: s, .. }
                if matches!(*s, ToolStatus::Running | ToolStatus::Pending) =>
            {
                *s = match status {
                    TurnStatus::Failed | TurnStatus::Stopped | TurnStatus::Interrupted => {
                        ToolStatus::Interrupted
                    }
                    TurnStatus::Completed => ToolStatus::Completed,
                    TurnStatus::Running => ToolStatus::Running,
                };
            }
            _ => {}
        }
    }
}

fn replace_message(turn: &mut ThreadTurn, message_id: &str, completed: Vec<HistoryItem>) {
    let prefix = format!("{message_id}:");
    let belongs = |item: &HistoryItem| {
        let id = item.id();
        id == message_id || id.starts_with(&prefix)
    };
    let position = turn.items.iter().position(belongs);
    turn.items.retain(|item| !belongs(item));
    let insert_at = position.unwrap_or(turn.items.len()).min(turn.items.len());
    turn.items.splice(insert_at..insert_at, completed);
}

fn upsert_item(turn: &mut ThreadTurn, item: HistoryItem) {
    if let Some(existing) = turn.items.iter_mut().rev().find(|prev| prev.id() == item.id()) {
        *existing = item;
    } else {
        turn.items.push(item);
    }
}

pub fn accept_execution_event(session: &mut SessionView, envelope: TurnEventEnvelope) {
    apply_turn_event(&mut session.facts, &mut session.preparing, envelope);
}

pub(super) fn apply_turn_event(
    facts: &mut Vec<Arc<ThreadTurn>>,
    preparing: &mut Option<protocol::ToolPreparation>,
    envelope: TurnEventEnvelope,
) {
    if matches!(envelope.event, TurnEvent::ContextLoaded { .. } | TurnEvent::ContextInvalidated) {
        return;
    }
    let Some(turn_id) = envelope.turn_id.or_else(|| facts.last().map(|t| t.turn_id.clone())) else {
        return;
    };
    let Some(idx) = facts.iter().rposition(|turn| turn.turn_id == turn_id) else {
        if let TurnEvent::TurnStarted { started_at } = envelope.event {
            facts.push(Arc::new(ThreadTurn {
                turn_id,
                status: TurnStatus::Running,
                started_at,
                finished_at: None,
                error: None,
                items: Vec::new(),
                stats: None,
            }));
        }
        return;
    };
    // Only the current request can own a transient preparation. Actual calls
    // arrive atomically with MessageFinished, and retries discard the old attempt.
    if idx + 1 == facts.len() {
        *preparing = match &envelope.event {
            TurnEvent::ToolPreparing(progress) if envelope.phase == protocol::SessionPhase::Running => {
                Some(progress.clone())
            }
            _ => None,
        };
    }
    let Some(turn_arc) = facts.get_mut(idx) else {
        return;
    };
    let turn = Arc::make_mut(turn_arc);
    match envelope.event {
        TurnEvent::ContextLoaded { .. } | TurnEvent::ContextInvalidated | TurnEvent::ToolPreparing(_) => {}
        TurnEvent::TurnStarted { started_at } => {
            turn.status = TurnStatus::Running;
            turn.started_at = started_at;
        }
        TurnEvent::ItemUpdated { item } => upsert_item(turn, item),
        TurnEvent::TextDelta { item_id, thinking, delta } => {
            if let Some(existing) = turn.items.iter_mut().rev().find(|item| item.id() == item_id) {
                match (thinking, existing) {
                    (true, HistoryItem::Thinking { status, text, .. }) => {
                        *status = TurnStatus::Running;
                        text.push_str(&delta);
                    }
                    (false, HistoryItem::Message { status, text, .. }) => {
                        *status = TurnStatus::Running;
                        text.push_str(&delta);
                    }
                    (_, slot) => {
                        let prev_text = match slot {
                            HistoryItem::Message { text, .. } | HistoryItem::Thinking { text, .. } => {
                                text.clone()
                            }
                            _ => String::new(),
                        };
                        *slot = new_streaming_item(item_id, thinking, prev_text + &delta);
                    }
                }
            } else {
                turn.items.push(new_streaming_item(item_id, thinking, delta));
            }
        }
        TurnEvent::MessageDiscarded { message_id } => replace_message(turn, &message_id, Vec::new()),
        TurnEvent::MessageFinished { message_id, items } => replace_message(turn, &message_id, items),
        TurnEvent::ToolOutput { item_id, output } => {
            if let Some(HistoryItem::Tool { status, result, .. }) =
                turn.items.iter_mut().rev().find(|item| item.id() == item_id)
            {
                *status = ToolStatus::Running;
                *result = Some(ToolResult {
                    output,
                    background_task_id: None,
                    images: Vec::new(),
                    read_source: None,
                    file_created: None,
                    diff_stats: None,
                    is_error: false,
                    duration_ms: None,
                });
            }
        }
        TurnEvent::ToolFinished { item_id, result: res } => {
            if let Some(HistoryItem::Tool { status, result, .. }) =
                turn.items.iter_mut().rev().find(|item| item.id() == item_id)
            {
                *status = if res.is_error {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Completed
                };
                *result = Some(res);
            }
        }
        TurnEvent::TurnFailed { error, finished_at, stats } => {
            finish_turn(turn, TurnStatus::Failed);
            turn.error = Some(error);
            turn.finished_at = Some(finished_at);
            turn.stats = stats;
        }
        TurnEvent::TurnCompleted { status, finished_at, stats } => {
            finish_turn(turn, status.into_turn_status());
            turn.finished_at = Some(finished_at);
            turn.stats = stats;
        }
    }
}

fn new_streaming_item(id: String, thinking: bool, text: String) -> HistoryItem {
    if thinking {
        HistoryItem::Thinking { id, status: TurnStatus::Running, text }
    } else {
        HistoryItem::Message {
            id,
            status: TurnStatus::Running,
            role: HistoryMessageRole::Assistant,
            text,
            branch: None,
            at: None,
            stats: None,
            images: Vec::new(),
            files: Vec::new(),
            annotations: Vec::new(),
            skills: Vec::new(),
        }
    }
}
