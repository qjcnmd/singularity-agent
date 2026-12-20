use std::collections::HashMap;

use protocol::{HistoryItem, HistoryMessageRole, ThreadHistory, ToolStatus, TurnEvent, TurnStatus};

#[derive(Default)]
pub(super) struct Activity {
    items: Vec<HistoryItem>,
}

impl Activity {
    pub(super) fn apply(&mut self, event: &TurnEvent) {
        match event {
            TurnEvent::TextDelta { item_id, thinking, delta } => {
                if let Some(HistoryItem::Message { text, .. } | HistoryItem::Thinking { text, .. }) =
                    self.items.iter_mut().rev().find(|item| item.id() == item_id)
                {
                    text.push_str(delta);
                } else {
                    self.items.push(if *thinking {
                        HistoryItem::Thinking {
                            id: item_id.clone(),
                            text: delta.clone(),
                            status: TurnStatus::Running,
                        }
                    } else {
                        HistoryItem::Message {
                            id: item_id.clone(),
                            text: delta.clone(),
                            at: None,
                            stats: None,
                            branch: None,
                            role: HistoryMessageRole::Assistant,
                            images: Vec::new(),
                            files: Vec::new(),
                            annotations: Vec::new(),
                            skills: Vec::new(),
                            status: TurnStatus::Running,
                        }
                    });
                }
            }
            TurnEvent::ItemUpdated { item } => match item {
                HistoryItem::Tool { .. } | HistoryItem::CompactionResult { .. } => {
                    upsert(&mut self.items, item.clone());
                }
                HistoryItem::Compaction { id, .. } => {
                    self.items.retain(|existing| existing.id() != id);
                }
                HistoryItem::Message { .. } | HistoryItem::Thinking { .. } => {}
            },
            TurnEvent::ToolFinished { item_id, .. } => {
                self.items.retain(|item| item.id() != item_id);
            }
            TurnEvent::MessageFinished { message_id, .. } | TurnEvent::MessageDiscarded { message_id } => {
                self.items.retain(|item| !agent::session::is_streaming_item_of(item.id(), message_id));
            }
            TurnEvent::ToolOutput { item_id, output } => {
                if let Some(HistoryItem::Tool { result, .. }) =
                    self.items.iter_mut().rev().find(|item| item.id() == item_id)
                {
                    if let Some(protocol::ToolResult {
                        output: existing_output,
                        background_task_id,
                        images,
                        read_source,
                        file_created,
                        diff_stats,
                        is_error,
                        duration_ms,
                    }) = result
                    {
                        existing_output.clone_from(output);
                        *background_task_id = None;
                        images.clear();
                        *read_source = None;
                        *file_created = None;
                        *diff_stats = None;
                        *is_error = false;
                        *duration_ms = None;
                    } else {
                        *result = Some(protocol::ToolResult {
                            output: output.clone(),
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
            }
            TurnEvent::ContextLoaded { .. }
            | TurnEvent::ContextInvalidated
            | TurnEvent::TurnStarted { .. }
            | TurnEvent::TurnCompleted { .. }
            | TurnEvent::TurnFailed { .. } => {}
        }
    }

    pub(super) fn merge_turn(&self, page: &mut ThreadHistory, turn_id: &str) {
        let Some(turn) = page.turns.last_mut() else {
            return;
        };
        if turn.turn_id != turn_id || turn.finished_at.is_some() {
            return;
        }
        turn.status = TurnStatus::Running;
        turn.stats = None;
        if self.items.is_empty() {
            for item in &mut turn.items {
                if let HistoryItem::Tool { status, result: None, .. } = item {
                    *status = ToolStatus::Pending;
                }
            }
            return;
        }
        let active_by_id: HashMap<&str, usize> =
            self.items.iter().enumerate().map(|(idx, item)| (item.id(), idx)).collect();
        let mut matched = vec![false; self.items.len()];
        for saved in &mut turn.items {
            if let HistoryItem::Tool { status, result: None, .. } = saved {
                *status = ToolStatus::Pending;
            }
            if let Some(&idx) = active_by_id.get(saved.id())
                && !matched[idx]
            {
                matched[idx] = true;
                if matches!(saved, HistoryItem::Tool { result: None, .. }) {
                    *saved = self.items[idx].clone();
                }
            }
        }
        for (idx, item) in self.items.iter().enumerate() {
            if !matched[idx] {
                turn.items.push(item.clone());
            }
        }
    }

    pub(super) fn merge_manual_compaction(&self, page: &mut ThreadHistory) {
        let Some(turn) = page.turns.last_mut() else {
            return;
        };
        for item in &self.items {
            if matches!(item, HistoryItem::CompactionResult { .. })
                && !turn.items.iter().any(|saved| saved.id() == item.id())
            {
                turn.items.push(item.clone());
            }
        }
    }
}

fn upsert(items: &mut Vec<HistoryItem>, item: HistoryItem) {
    if let Some(previous) = items.iter_mut().rev().find(|previous| previous.id() == item.id()) {
        *previous = item;
    } else {
        items.push(item);
    }
}
