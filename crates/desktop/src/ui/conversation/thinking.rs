use std::collections::BTreeSet;

use protocol::{HistoryItem, TurnStatus};
use rune::{El, TextStyle, col, el, text};

use crate::state::timeline::{ActivityRowItem, TimelineItem, TimelineRow};
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};

use super::ConvCtx;
use super::activity::{DisclosureArgs, disclosure_block};
use super::cards::step_visual_colors;

#[derive(Debug, Default)]
pub(super) struct ThinkingFlow {
    key: String,
    seen_bytes: usize,
    pending: f32,
    speed: f32,
}

impl ThinkingFlow {
    pub(super) fn tick(
        &mut self,
        timeline: &[TimelineRow],
        expanded_keys: &BTreeSet<String>,
        dt: f32,
        size: f32,
    ) {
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
            // A single expanded thinking row hides its header ticker, so skip measuring deltas.
            if rows.len() == 1 && expanded_keys.contains(&step.key) {
                return None;
            }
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

pub(super) fn render_thinking_row<S: 'static>(
    item_key: &str,
    status: TurnStatus,
    raw_text: &str,
    in_group: bool,
    hovered: bool,
    ctx: &ConvCtx<'_, S>,
) -> El {
    let (tokens, ui, cb) = (&ctx.theme.tokens, ctx.ui, ctx.cb);
    let (expanded, running, trimmed) =
        (ui.expanded_keys.contains(item_key), status == TurnStatus::Running, raw_text.trim());
    let preview = (running && !expanded)
        .then(|| thinking_tail_preview(trimmed, 400))
        .filter(|s| !s.is_empty());
    let body = (!trimmed.is_empty()).then(|| {
        if expanded {
            // Memoize across animation-only frames (in-place streaming only appends, so
            // `(timeline_revision, trimmed.len())` uniquely identifies the text) and lay out
            // by line so appends splice only the dirty trailing line.
            let body_key = format!("thinking-body-{item_key}");
            let text_key = format!("thinking-text-{item_key}");
            let inputs = (
                ctx.session_id,
                ctx.store.timeline_revision(),
                trimmed.len(),
                tokens.dark,
                tokens.accent_id,
                tokens.block_font_size.to_bits(),
            );
            rune::memo(&body_key, inputs, || {
                col().key(body_key.clone()).w_full().min_w(0.0).pl(28.5).pr(10.0).py(4.0).child(
                    text(trimmed.to_owned())
                        .key(text_key.clone())
                        .font(TextStyle::new(tokens.block_font_size, 400.0).lh(20.5))
                        .color(tokens.step_faint)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere()
                        .by_line()
                        .selectable(true),
                )
            })
        } else {
            el()
        }
    });
    let (icon_c, verb_c, gleam_c, arg_c) =
        step_visual_colors(running, status == TurnStatus::Failed, hovered, tokens);
    let age = ui.step_decode_age(item_key);
    let raw_title = if running { "思考中" } else { "思考" };
    disclosure_block(
        DisclosureArgs {
            item_key,
            toggle_key: format!("thinking-toggle-{item_key}"),
            icon_el: render_activity_icon(
                ActivityIcon::Thinking,
                14.5,
                icon_c,
                running && !ctx.reduced_motion,
                ui.anim_time_sec,
            ),
            title: raw_title.to_owned(),
            preview,
            decode_age: age,
            reduced_motion: ctx.reduced_motion,
            tone: verb_c,
            gleam: gleam_c,
            arg_color: arg_c,
            can_expand: true,
            expanded,
            in_group,
            hovered,
            running,
            sticky_when_expanded: true,
            ticker: (running && !expanded).then(|| ui.thinking_flow.offset(item_key)),
            time_sec: ui.anim_time_sec,
            body,
        },
        tokens,
        cb,
    )
}
