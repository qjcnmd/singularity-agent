use std::collections::HashMap;

use agent::session::{LedgerRecord, SessionData, SessionEntry, SessionError};
use model::Message;
use protocol::{HistoryItem, SessionModelUsage, ThreadHistory, ThreadTurn, ToolStatus, TurnStatus};

pub(crate) struct HistoryProjector {
    projected_entries: usize,
    last_entry_id: Option<String>,
    usage: SessionModelUsage,
    turns: Vec<ThreadTurn>,
    last_turn_tools: HashMap<String, usize>,
}

impl Default for HistoryProjector {
    fn default() -> Self {
        Self {
            projected_entries: 0,
            last_entry_id: None,
            usage: SessionModelUsage {
                cache_usage_complete: true,
                ..SessionModelUsage::default()
            },
            turns: Vec::new(),
            last_turn_tools: HashMap::new(),
        }
    }
}

impl HistoryProjector {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn sync(&mut self, session: &SessionData) -> Result<ThreadHistory, SessionError> {
        let entries = session.entries();
        let valid_prefix = self.projected_entries <= entries.len()
            && match self.projected_entries {
                0 => self.last_entry_id.is_none(),
                count => self.last_entry_id.as_deref() == Some(entries[count - 1].id()),
            };
        if !valid_prefix {
            self.reset();
        }
        for entry in &entries[self.projected_entries..] {
            if let Err(error) = self.apply_entry(session, entry) {
                self.reset();
                return Err(error);
            }
        }
        self.projected_entries = entries.len();
        self.last_entry_id = entries.last().map(|entry| entry.id().to_owned());
        Ok(ThreadHistory {
            summary: session.summary().clone(),
            turns: self.turns.clone(),
        })
    }

    fn apply_entry(&mut self, session: &SessionData, entry: &SessionEntry) -> Result<(), SessionError> {
        if let Some(observation) = entry.request_observation() {
            accumulate_request_usage(&mut self.usage, observation);
        }
        if let SessionEntry::Record {
            id: turn_id,
            timestamp,
            record: LedgerRecord::OperationStarted,
            ..
        } = entry
        {
            self.last_turn_tools.clear();
            self.turns.push(ThreadTurn {
                started_at: timestamp.clone(),
                finished_at: None,
                first_token_at: None,
                turn_id: turn_id.clone(),
                status: TurnStatus::Interrupted,
                manually_stopped: false,
                error: None,
                items: Vec::new(),
                stats: Some(self.usage.clone()),
            });
            return Ok(());
        }
        let Some(turn) = self.turns.last_mut() else {
            return Ok(());
        };
        if entry.request_observation().is_some() {
            turn.stats = Some(self.usage.clone());
        }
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
                    if turn.first_token_at.is_none()
                        && matches!(message, Message::Assistant { .. })
                        && let Some(decode_ms) =
                            observation.as_ref().and_then(|observation| observation.decode_ms)
                    {
                        turn.first_token_at = app_core::iso_minus_millis(timestamp, decode_ms);
                    }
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
                    for mut item in public {
                        if let HistoryItem::Message { branch, .. } = &mut item {
                            *branch = session.branch_info(id).cloned();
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
                record:
                    LedgerRecord::OperationFinished {
                        turn_id: id,
                        outcome,
                        error,
                        user_stopped,
                    },
                ..
            } if id == &turn.turn_id => {
                turn.finished_at = Some(timestamp.clone());
                turn.status = *outcome;
                turn.error.clone_from(error);
                turn.manually_stopped = is_manually_stopped(*outcome, *user_stopped);
            }
            SessionEntry::Record { .. } => {}
        }
        Ok(())
    }
}

pub(crate) fn is_manually_stopped(outcome: TurnStatus, user_stopped: bool) -> bool {
    outcome == TurnStatus::Interrupted && user_stopped
}

#[derive(Debug, Clone)]
pub(crate) struct LatestContextUsage {
    provider: String,
    model: String,
    used: u64,
}

impl LatestContextUsage {
    pub(crate) fn resolve(
        &self,
        selected: &protocol::ModelSelection,
        capacity: Option<u64>,
    ) -> Option<protocol::ContextUsage> {
        let capacity = capacity.filter(|capacity| *capacity > 0)?;
        (self.provider == selected.provider && self.model == selected.model)
            .then_some(protocol::ContextUsage { used: self.used, capacity })
    }
}

pub(crate) fn latest_context_usage(entries: &[SessionEntry]) -> Option<LatestContextUsage> {
    for entry in entries.iter().rev() {
        if entry.resets_context_usage() {
            return None;
        }
        let Some(request) = entry.request_observation() else {
            continue;
        };
        if request.purpose == protocol::RequestPurpose::Compaction {
            continue;
        }
        let Some(usage) = &request.usage else { continue };
        return Some(LatestContextUsage {
            provider: request.provider.clone(),
            model: request.model.clone(),
            used: usage.input_tokens,
        });
    }
    None
}

pub(crate) fn context_usage(
    entries: &[SessionEntry],
    selected: &protocol::ModelSelection,
    capacity: Option<u64>,
) -> Option<protocol::ContextUsage> {
    latest_context_usage(entries).and_then(|latest| latest.resolve(selected, capacity))
}

pub(crate) fn session_usage(entries: &[SessionEntry]) -> SessionModelUsage {
    let mut usage = SessionModelUsage {
        cache_usage_complete: true,
        ..SessionModelUsage::default()
    };
    for entry in entries {
        if let Some(observation) = entry.request_observation() {
            accumulate_request_usage(&mut usage, observation);
        }
    }
    usage
}

pub(crate) fn accumulate_request_usage(
    usage: &mut SessionModelUsage,
    observation: &protocol::RequestObservation,
) {
    if let Some(ttft_ms) = observation.ttft_ms {
        usage.ttft_ms = usage.ttft_ms.saturating_add(ttft_ms);
        usage.ttft_requests = usage.ttft_requests.saturating_add(1);
    }
    let Some(request_usage) = &observation.usage else {
        return;
    };
    usage.input_tokens = usage.input_tokens.saturating_add(request_usage.input_tokens);
    usage.cached_input_tokens =
        usage.cached_input_tokens.saturating_add(request_usage.cached_input_tokens.unwrap_or(0));
    usage.total_tokens = usage.total_tokens.saturating_add(request_usage.total_tokens);
    usage.cache_usage_complete &= request_usage.cached_input_tokens.is_some();
    if let Some(ms) = observation.decode_ms
        && ms > 0
    {
        usage.decode_ms = usage.decode_ms.saturating_add(ms);
        usage.decode_tokens = usage.decode_tokens.saturating_add(request_usage.output_tokens);
    }
    usage.usage_present = true;
}
