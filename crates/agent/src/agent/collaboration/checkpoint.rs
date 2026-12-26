use std::fmt::Write as _;

use super::{Collaboration, State};
use crate::session::{LedgerRecord, SessionData, SessionEntry};
use model::Message;

impl Collaboration {
    // Live state belongs to the request, never to a persisted summary or a fork.
    pub(in crate::agent) fn checkpoint(
        &self,
        session: &SessionData,
        transcript: &crate::session::context::ActiveTranscript<'_>,
        base_tokens: u64,
    ) -> (Option<Message>, u64) {
        let update = self.checkpoint_message(session, transcript);
        let tokens = update.as_ref().map_or(0, crate::session::context::message_token_estimate);
        (update, base_tokens.saturating_add(tokens))
    }

    fn checkpoint_message(
        &self,
        session: &SessionData,
        transcript: &crate::session::context::ActiveTranscript<'_>,
    ) -> Option<Message> {
        let group = self.group.as_ref()?;
        let Some(SessionEntry::Compaction { compaction, .. }) = transcript.entries().first() else {
            return None;
        };
        let entries = session.entries();
        let cut = entries.iter().rposition(|e| e.id() == compaction.first_kept_entry_id)?;
        let text = if self.is_child() {
            assignment(entries, cut)
        } else {
            group.active_tasks(&entries[..cut])
        };
        (!text.is_empty()).then(|| Message::Notification {
            content: vec![model::ContentBlock::text(text)],
        })
    }
}

impl super::Group {
    fn active_tasks(&self, prefix: &[SessionEntry]) -> String {
        let mut section = String::new();
        for (id, slot) in self.lock().iter() {
            let Some(active) = &slot.active else { continue };
            if active.suppressed || active.finishing {
                continue;
            }
            let view = &slot.record.visible;
            let waiting = view.state == State::Waiting && !active.cancel.is_cancelled();
            let state = if active.cancel.is_cancelled() {
                "stopping"
            } else if waiting {
                "awaiting reply"
            } else {
                "running"
            };
            if section.is_empty() {
                section.push_str("Currently active subagents:");
            }
            let _ = write!(section, "\n- {id} ({state}) {}", excerpt(&view.description, 180));
            if waiting
                && let Some(question) = &active.last_sent
                && prefix.iter().any(|e| e.id() == question.id)
            {
                let _ = write!(section, " — {}", excerpt(&question.text, 1024));
            }
        }
        section
    }
}

fn assignment(entries: &[SessionEntry], cut: usize) -> String {
    // Forked user turns precede the first local operation and are not instructions from our parent.
    let Some(index) = entries.iter().rposition(|e| {
        matches!(
            e,
            SessionEntry::Record {
                record: LedgerRecord::OperationStarted,
                ..
            }
        )
    }) else {
        return String::new();
    };
    if index >= cut {
        return String::new();
    }
    let mut requests = entries[index..cut].iter().filter_map(|entry| match entry {
        SessionEntry::Message {
            message: message @ Message::User { .. }, ..
        } => Some(message),
        _ => None,
    });
    let Some(first) = requests.next() else {
        return String::new();
    };
    let mut text = format!(
        "Current delegation (later guidance supersedes it):\n{}",
        excerpt(&first.content_text(), 2048)
    );
    if let Some(last) = requests.next_back() {
        let _ = write!(
            text,
            "\nLatest parent guidance before retained history: {}",
            excerpt(&last.content_text(), 1024)
        );
    }
    text
}

fn excerpt(text: &str, limit: usize) -> String {
    let mut chars = text.trim().chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}
