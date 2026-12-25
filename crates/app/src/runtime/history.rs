use std::collections::HashMap;
use std::sync::Arc;

use agent::session::{
    LedgerRecord, ProviderAttemptStatus, RequestObservation, RequestPurpose, SessionData, SessionEntry,
    SessionError,
};
use model::Message;
use protocol::{
    BranchInfo, ContextUsage, HistoryItem, ModelSelection, SessionModelUsage, ThreadHistory, ThreadSummary,
    ThreadTurn, TokenUsageSummary, ToolStatus, TurnStatus,
};

#[derive(Default)]
pub(crate) struct HistoryProjector {
    usage: SessionModelUsage,
    latest_context: Option<LatestContextUsage>,
    last_observed_entry_id: Option<String>,
    turns: Vec<Arc<ThreadTurn>>,
    last_turn_tools: HashMap<String, usize>,
}

impl HistoryProjector {
    pub(crate) fn from_session(session: &SessionData) -> Result<Self, SessionError> {
        let mut projector = Self::default();
        for entry in session.entries() {
            projector.apply_entry(entry, session.branch_info(entry.id()))?;
        }
        Ok(projector)
    }

    pub(crate) fn apply_committed_entry(&mut self, entry: &SessionEntry) -> Result<(), SessionError> {
        self.apply_entry(entry, None)
    }

    pub(crate) fn apply_observation(&mut self, entry_id: &str, observation: &RequestObservation) {
        if self.last_observed_entry_id.as_deref() == Some(entry_id) {
            return;
        }
        let id = self.last_observed_entry_id.get_or_insert_with(String::new);
        id.clear();
        id.push_str(entry_id);
        accumulate_request_usage(&mut self.usage, observation);
        if let Some(turn) = self.turns.last_mut().map(Arc::make_mut) {
            turn.stats = Some(self.usage.clone());
        }
        if observation.purpose != RequestPurpose::Compaction
            && observation.status == ProviderAttemptStatus::Ok
            && let Some(usage) = &observation.usage
            && usage.input_tokens > 0
        {
            self.latest_context = Some(LatestContextUsage {
                provider: observation.provider.clone(),
                model: observation.model.clone(),
                used: usage.input_tokens,
            });
        }
    }

    pub(crate) fn reset_context_usage(&mut self) {
        self.latest_context = None;
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        self.turns
            .iter()
            .flat_map(|turn| &turn.items)
            .map(|item| match item {
                protocol::HistoryItem::Message { text, .. }
                | protocol::HistoryItem::Thinking { text, .. } => text.len() + 64,
                protocol::HistoryItem::Tool { name, result, .. } => {
                    name.len() + result.as_ref().map_or(0, |r| r.output.len()) + 128
                }
                protocol::HistoryItem::Compaction { summary, .. } => summary.len() + 64,
                protocol::HistoryItem::CompactionResult { message, .. } => {
                    message.as_deref().map_or(0, str::len) + 64
                }
            })
            .sum()
    }

    pub(crate) fn usage(&self) -> &SessionModelUsage {
        &self.usage
    }

    pub(crate) fn context_usage(
        &self,
        selected: &ModelSelection,
        capacity: Option<u64>,
    ) -> Option<ContextUsage> {
        self.latest_context.as_ref().and_then(|latest| latest.resolve(selected, capacity))
    }

    pub(crate) fn snapshot(&self, summary: &ThreadSummary) -> ThreadHistory {
        ThreadHistory {
            summary: summary.clone(),
            turns: self.turns.clone(),
        }
    }

    fn apply_entry(&mut self, entry: &SessionEntry, branch: Option<&BranchInfo>) -> Result<(), SessionError> {
        if entry.resets_context_usage() {
            self.latest_context = None;
        }
        if let Some(observation) = entry.request_observation() {
            self.apply_observation(entry.id(), observation);
        }
        self.apply_entry_body(entry, branch)
    }

    fn apply_entry_body(
        &mut self,
        entry: &SessionEntry,
        branch: Option<&BranchInfo>,
    ) -> Result<(), SessionError> {
        if let SessionEntry::Record {
            id: turn_id,
            timestamp,
            record: LedgerRecord::OperationStarted,
            ..
        } = entry
        {
            self.last_turn_tools.clear();
            self.turns.push(Arc::new(ThreadTurn {
                started_at: timestamp.clone(),
                finished_at: None,
                turn_id: turn_id.clone(),
                status: TurnStatus::Interrupted,
                error: None,
                items: Vec::new(),
                stats: Some(self.usage.clone()),
            }));
            return Ok(());
        }
        let Some(turn) = self.turns.last_mut().map(Arc::make_mut) else {
            return Ok(());
        };
        match entry {
            SessionEntry::Message {
                message,
                id,
                observation,
                display,
                timestamp,
                ..
            } => match message {
                Message::Developer { .. } | Message::Notification { .. } => {}
                Message::User { .. } | Message::Assistant { .. } => {
                    let mut calls = message.tool_calls();
                    let status = observation
                        .as_ref()
                        .map_or(TurnStatus::Completed, |observation| observation.status.turn_status());
                    let mut public = agent::message::public_items(
                        message,
                        display.as_ref(),
                        id,
                        status,
                        ToolStatus::Interrupted,
                        timestamp,
                    );
                    if observation.is_some() {
                        agent::message::attach_usage(&mut public, &self.usage);
                    }
                    turn.items.reserve(public.len());
                    for mut item in public {
                        if let HistoryItem::Message { branch: item_branch, .. } = &mut item {
                            *item_branch = branch.cloned();
                        }
                        if matches!(item, HistoryItem::Tool { .. }) {
                            let call = calls.next().expect("public tools follow message order");
                            self.last_turn_tools.insert(call.tool_call_id.clone(), turn.items.len());
                        }
                        turn.items.push(item);
                    }
                }
                Message::ToolResult { tool_call_id, .. } => {
                    let position = *self.last_turn_tools.get(tool_call_id).ok_or_else(|| {
                        SessionError::InvalidSession(format!(
                            "tool result {id} refers to missing tool call {tool_call_id}"
                        ))
                    })?;
                    let HistoryItem::Tool { result, status, .. } = &mut turn.items[position] else {
                        unreachable!("tool positions contain calls");
                    };
                    let displayed = agent::message::public_tool_result(message, display.as_ref())
                        .expect("matched a tool result message");
                    *status = if displayed.is_error {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    };
                    *result = Some(displayed);
                }
            },
            SessionEntry::Compaction { compaction, id, .. } => {
                turn.items.push(HistoryItem::Compaction {
                    id: id.clone(),
                    summary: compaction.summary.clone(),
                });
            }
            SessionEntry::Metadata { .. } => {}
            SessionEntry::Record {
                timestamp,
                record: LedgerRecord::OperationFinished { turn_id: id, outcome, error },
                ..
            } if id == &turn.turn_id => {
                turn.finished_at = Some(timestamp.clone());
                turn.status = *outcome;
                turn.error.clone_from(error);
                turn.items.shrink_to_fit();
            }
            SessionEntry::Record { .. } => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct LatestContextUsage {
    provider: String,
    model: String,
    used: u64,
}

impl LatestContextUsage {
    fn resolve(&self, selected: &ModelSelection, capacity: Option<u64>) -> Option<ContextUsage> {
        let capacity = capacity.filter(|capacity| *capacity > 0)?;
        (self.provider == selected.provider && self.model == selected.model)
            .then_some(ContextUsage { used: self.used, capacity })
    }
}

fn accumulate_request_usage(usage: &mut SessionModelUsage, observation: &RequestObservation) {
    if let Some(ttft_ms) = observation.ttft_ms {
        usage.ttft_ms = usage.ttft_ms.saturating_add(ttft_ms);
        usage.ttft_requests = usage.ttft_requests.saturating_add(1);
    }
    let Some(request_usage) = &observation.usage else {
        return;
    };
    match &mut usage.tokens {
        Some(tokens) => {
            tokens.input_tokens = tokens.input_tokens.saturating_add(request_usage.input_tokens);
            tokens.cached_input_tokens = match (tokens.cached_input_tokens, request_usage.cached_input_tokens)
            {
                (Some(acc), Some(cached)) => Some(acc.saturating_add(cached)),
                _ => None,
            };
            tokens.total_tokens = tokens.total_tokens.saturating_add(request_usage.total_tokens);
        }
        None => {
            usage.tokens = Some(TokenUsageSummary {
                input_tokens: request_usage.input_tokens,
                cached_input_tokens: request_usage.cached_input_tokens,
                total_tokens: request_usage.total_tokens,
            });
        }
    }
    if let Some(ms) = observation.decode_ms
        && ms > 0
    {
        usage.decode_ms = usage.decode_ms.saturating_add(ms);
        usage.decode_tokens = usage.decode_tokens.saturating_add(request_usage.output_tokens);
    }
}
