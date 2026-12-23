use protocol::{HistoryItem, TurnStatus};
use rune::TextStyle;

use crate::state::timeline::{ActivityRowItem, TimelineItem, TimelineRow};

#[derive(Debug, Default)]
pub(super) struct ThinkingFlow {
    key: String,
    seen_bytes: usize,
    pending: f32,
    speed: f32,
}

impl ThinkingFlow {
    pub(super) fn tick(&mut self, timeline: &[TimelineRow], dt: f32, size: f32) {
        // Pending user messages may follow the active step.
        let tail = timeline
            .iter()
            .rev()
            .find(|row| row.stable || !matches!(row.item, TimelineItem::History(_)));
        let current = tail.and_then(|row| {
            let TimelineItem::ActivityGroup { rows } = &row.item else {
                return None;
            };
            let step = rows.last()?;
            let ActivityRowItem::History(item) = &step.item else {
                return None;
            };
            match item.as_ref() {
                HistoryItem::Thinking { status: TurnStatus::Running, text, .. } => {
                    Some((step.key.as_str(), text.trim_end()))
                }
                _ => None,
            }
        });
        let Some((key, text)) = current else {
            *self = Self::default();
            return;
        };
        self.follow(key, text, dt, size);
    }

    pub(super) fn follow(&mut self, key: &str, text: &str, dt: f32, size: f32) {
        if key != self.key || !text.is_char_boundary(self.seen_bytes) {
            *self = Self {
                key: key.to_owned(),
                seen_bytes: text.len(),
                ..Self::default()
            };
            return;
        }
        if text.len() > self.seen_bytes {
            // Measure only the new suffix, including the collapsed space between chunks.
            let suffix = thinking_tail_preview(&text[self.seen_bytes..], 400);
            let width = rune::text::measure(&suffix, &[], TextStyle::new(size, 400.0), None).0;
            // Allow several chunks to queue without snapping. Bound catch-up for bulk
            // snapshots so the 400-character tail still has visible text.
            self.pending = (self.pending + width).min(size * 96.0);
            self.seen_bytes = text.len();
        }
        self.advance(dt);
    }

    // Critically damped follow. Keep velocity across chunks and settle without overshoot.
    fn advance(&mut self, dt: f32) {
        let rate = 16.0;
        let decay = (-rate * dt).exp();
        let change = (rate * self.pending - self.speed) * dt;
        self.pending = (self.pending + change) * decay;
        self.speed = (self.speed + rate * change) * decay;
        if self.pending < 0.05 {
            self.pending = 0.0;
            self.speed = 0.0;
        }
    }

    pub(super) fn offset(&self, key: &str) -> f32 {
        if self.key == key { self.pending } else { 0.0 }
    }
}

pub(super) fn thinking_tail_preview(trimmed: &str, max_chars: usize) -> String {
    if trimmed.is_empty() || max_chars == 0 {
        return String::new();
    }
    let mut rev_chars = Vec::with_capacity(max_chars.min(trimmed.len()));
    let mut in_ws = false;
    for ch in trimmed.chars().rev() {
        if ch.is_whitespace() {
            if !in_ws && !rev_chars.is_empty() {
                rev_chars.push(' ');
                in_ws = true;
                if rev_chars.len() >= max_chars {
                    break;
                }
            }
        } else {
            in_ws = false;
            rev_chars.push(ch);
            if rev_chars.len() >= max_chars {
                break;
            }
        }
    }
    rev_chars.into_iter().rev().collect()
}
