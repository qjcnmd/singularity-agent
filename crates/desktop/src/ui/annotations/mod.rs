//! Inline selection toolbar, annotation editor popover, badges, draft tray, and sent pill.
//!
//! Mirrors `apps/desktop/src/components/Annotations.tsx` and `styles/annotations.css`.
//! Selection toolbar/editor controls always call `.keeps_text_selection()` so clicking `批注` or
//! `复制` preserves the active cross-block Markdown selection while opening the editor.

mod editor;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use protocol::{HistoryItem, HistoryMessageRole};
use rune::TextEdit;
use rune_kit::Highlight;

use crate::state::AppStore;
use crate::state::annotations::{
    AnnotationJumpTarget, DraftAnnotation, capture_text_annotation, resolve_annotation_char_range,
};
use crate::theme::ThemeTokens;

pub use editor::{
    annotation_badges_view, draft_annotations_tray_view, selection_toolbar_view, sent_annotations_view,
};

pub(super) const POPOVER_EDITOR_WIDTH: f32 = 360.0;
pub(super) const TRIGGER_APPROX_WIDTH: f32 = 128.0;
pub(super) const POPOVER_SAFE_TOP: f32 = 56.0;

pub(super) type AnnCb<S> = Rc<dyn Fn(&mut S, AnnotationsAction)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnnotationEditorMode {
    Create {
        message_id: String,
        quote: String,
        start_offset: usize,
        end_offset: usize,
        prefix: String,
        suffix: String,
    },
    Edit {
        annotation_id: String,
    },
}

/// Ephemeral UI state for text selection toolbar, annotation editor popover, and disclosures.
#[derive(Debug, Default)]
pub struct AnnotationsUi {
    pub selected_message_id: Option<String>,
    pub selected_text: Option<String>,
    pub editor: Option<AnnotationEditorMode>,
    pub comment: TextEdit,
    pub hovered_badge_id: Option<String>,
    pub copied_selection: bool,
    pub copied_selection_expires_at: Option<f64>,
    pub tray_expanded: bool,
    pub sent_expanded_keys: BTreeSet<String>,
    pub flash_annotation_id: Option<String>,
    pub flash_expires_at: Option<f64>,
    pub jump_request: Option<AnnotationJumpTarget>,
    pub anchor_rect: Option<[f32; 4]>,
}

impl AnnotationsUi {
    /// Clears expired copy checkmark (1.2s) and highlight flash (1.5s) flags.
    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        let mut changed = false;
        if let Some(due) = self.copied_selection_expires_at
            && clock_sec >= due
        {
            self.copied_selection = false;
            self.copied_selection_expires_at = None;
            changed = true;
        }
        if let Some(due) = self.flash_expires_at
            && clock_sec >= due
        {
            self.flash_annotation_id = None;
            self.flash_expires_at = None;
            changed = true;
        }
        changed
    }

    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        [self.copied_selection_expires_at, self.flash_expires_at]
            .into_iter()
            .flatten()
            .map(|due| (due - clock_sec).max(0.0))
            .reduce(f64::min)
            .map(std::time::Duration::from_secs_f64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnnotationsAction {
    SelectionChanged {
        message_id: Option<String>,
        text: Option<String>,
    },
    OpenCreate,
    CopySelection,
    OpenEdit {
        annotation_id: String,
        comment: String,
    },
    SaveEditor,
    DeleteEditing,
    CancelEditor,
    RemoveDraft {
        annotation_id: String,
    },
    ClearDrafts,
    ToggleTray,
    ToggleSentGroup {
        key: String,
    },
    JumpTo(AnnotationJumpTarget),
    HoverBadge(Option<String>),
}

/// Applies an [`AnnotationsAction`] to [`AppStore`] and ephemeral [`AnnotationsUi`].
pub fn apply_annotations_action(
    store: &mut AppStore,
    ui: &mut AnnotationsUi,
    action: AnnotationsAction,
    now: Instant,
) {
    match action {
        AnnotationsAction::SelectionChanged { message_id, text } => {
            let cleaned = text.filter(|s| !s.trim().is_empty());
            if cleaned.is_some() {
                ui.selected_message_id = message_id;
                ui.selected_text = cleaned;
                ui.copied_selection = false;
                ui.copied_selection_expires_at = None;
            } else if ui.editor.is_none() && (message_id.is_none() || ui.selected_message_id == message_id) {
                // Keep the captured quote alive while the annotation editor is open.
                ui.selected_message_id = None;
                ui.selected_text = None;
                ui.copied_selection = false;
                ui.copied_selection_expires_at = None;
            }
        }
        AnnotationsAction::OpenCreate => {
            let Some(quote) = ui.selected_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return;
            };
            let (msg_id, captured) = resolve_capture(store, ui.selected_message_id.as_deref(), quote);
            ui.editor = Some(match captured {
                Some(a) => AnnotationEditorMode::Create {
                    message_id: a.message_id,
                    quote: a.quote,
                    start_offset: a.start_offset,
                    end_offset: a.end_offset,
                    prefix: a.prefix,
                    suffix: a.suffix,
                },
                None => AnnotationEditorMode::Create {
                    message_id: msg_id,
                    quote: quote.to_owned(),
                    start_offset: 0,
                    end_offset: quote.chars().count(),
                    prefix: String::new(),
                    suffix: String::new(),
                },
            });
            ui.comment = TextEdit::new("");
        }
        AnnotationsAction::CopySelection => ui.copied_selection = true,
        AnnotationsAction::OpenEdit { annotation_id, comment } => {
            ui.editor = Some(AnnotationEditorMode::Edit { annotation_id });
            ui.comment = TextEdit::new(comment);
        }
        AnnotationsAction::SaveEditor => {
            ui.anchor_rect = None;
            let Some(mode) = ui.editor.take() else { return };
            let comment = ui.comment.text.trim().to_owned();
            match mode {
                AnnotationEditorMode::Create {
                    message_id,
                    quote,
                    start_offset,
                    end_offset,
                    prefix,
                    suffix,
                } => store.add_annotation(
                    DraftAnnotation::new(
                        message_id,
                        quote,
                        comment,
                        start_offset,
                        end_offset,
                        prefix,
                        suffix,
                    ),
                    now,
                ),
                AnnotationEditorMode::Edit { annotation_id } => {
                    store.update_annotation(&annotation_id, comment, now);
                }
            }
            ui.comment = TextEdit::new("");
        }
        AnnotationsAction::DeleteEditing => {
            ui.anchor_rect = None;
            if let Some(AnnotationEditorMode::Edit { annotation_id }) = ui.editor.take() {
                store.remove_annotation(&annotation_id, now);
            }
            ui.comment = TextEdit::new("");
        }
        AnnotationsAction::CancelEditor => {
            ui.anchor_rect = None;
            ui.editor = None;
            ui.comment = TextEdit::new("");
        }
        AnnotationsAction::RemoveDraft { annotation_id } => {
            if editing_id(ui) == Some(annotation_id.as_str()) {
                ui.editor = None;
                ui.comment = TextEdit::new("");
            }
            store.remove_annotation(&annotation_id, now);
        }
        AnnotationsAction::ClearDrafts => {
            let ids: Vec<String> = store.active_annotations().iter().map(|a| a.id.clone()).collect();
            for id in ids {
                store.remove_annotation(&id, now);
            }
            ui.tray_expanded = false;
            if matches!(ui.editor, Some(AnnotationEditorMode::Edit { .. })) {
                ui.editor = None;
                ui.comment = TextEdit::new("");
            }
        }
        AnnotationsAction::ToggleTray => ui.tray_expanded = !ui.tray_expanded,
        AnnotationsAction::ToggleSentGroup { key } => {
            if !ui.sent_expanded_keys.remove(&key) {
                ui.sent_expanded_keys.insert(key);
            }
        }
        AnnotationsAction::JumpTo(target) => {
            if let AnnotationJumpTarget::Draft { annotation_id } = &target
                && let Some(found) = store.active_annotations().iter().find(|a| &a.id == annotation_id)
            {
                ui.editor = Some(AnnotationEditorMode::Edit { annotation_id: found.id.clone() });
                ui.comment = TextEdit::new(found.comment.clone());
                ui.flash_annotation_id = Some(found.id.clone());
            }
            ui.jump_request = Some(target);
        }
        AnnotationsAction::HoverBadge(id) => ui.hovered_badge_id = id,
    }
}

pub(super) fn editing_id(ui: &AnnotationsUi) -> Option<&str> {
    match ui.editor.as_ref() {
        Some(AnnotationEditorMode::Edit { annotation_id }) => Some(annotation_id.as_str()),
        _ => None,
    }
}

/// Strips common inline Markdown syntax while tracking each visible char's source char offset.
pub fn plain_markdown_map(source: &str) -> (String, Vec<usize>) {
    let chars: Vec<char> = source.chars().collect();
    let mut plain = String::with_capacity(source.len());
    let mut map = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    let mut line_start = true;
    while i < chars.len() {
        if line_start {
            if chars[i] == '#' {
                let mut j = i;
                while j < chars.len() && chars[j] == '#' {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ' ' {
                    i = j + 1;
                    line_start = false;
                    continue;
                }
            }
            if chars[i] == '>' && chars.get(i + 1) == Some(&' ') {
                i += 2;
                line_start = false;
                continue;
            }
            if (chars[i] == '-' || chars[i] == '*') && chars.get(i + 1) == Some(&' ') {
                i += 2;
                line_start = false;
                continue;
            }
        }
        let ch = chars[i];
        if ch == '\n' {
            line_start = true;
            plain.push(ch);
            map.push(i);
            i += 1;
            continue;
        }
        line_start = false;
        // Skip emphasis / inline-code delimiters without breaking offsets.
        if ch == '`' || (ch == '*' && (chars.get(i + 1) == Some(&'*') || i > 0)) {
            if ch == '*' && chars.get(i + 1) == Some(&'*') {
                i += 2;
                continue;
            }
            if ch == '`' {
                i += 1;
                continue;
            }
            // Only skip single '*' when it borders a word/delimiter rather than a space-surrounded operator.
            let prev_space = i == 0 || chars[i - 1].is_whitespace();
            let next_space = chars.get(i + 1).is_none_or(|c| c.is_whitespace());
            if !(prev_space && next_space) {
                i += 1;
                continue;
            }
        }
        if ch == '_' && chars.get(i + 1) == Some(&'_') {
            i += 2;
            continue;
        }
        // `[label](url)` -> keep only `label`.
        if ch == '['
            && let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let close = i + 1 + close_rel;
            if chars.get(close + 1) == Some(&'(')
                && let Some(end_rel) = chars[close + 2..].iter().position(|&c| c == ')')
            {
                for (k, &lc) in chars[i + 1..close].iter().enumerate() {
                    if lc != '`' && lc != '*' {
                        plain.push(lc);
                        map.push(i + 1 + k);
                    }
                }
                i = close + 2 + end_rel + 1;
                continue;
            }
        }
        plain.push(ch);
        map.push(i);
        i += 1;
    }
    (plain, map)
}

pub(super) fn find_quote_char_range(source: &str, quote: &str) -> Option<(usize, usize)> {
    if quote.is_empty() {
        return None;
    }
    if let Some(byte_pos) = source.find(quote) {
        let start = source.get(..byte_pos).map_or(0, |s| s.chars().count());
        return Some((start, start + quote.chars().count()));
    }
    let (plain, map) = plain_markdown_map(source);
    let q_norm: String = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(byte_pos) = plain.find(quote) {
        let ps = plain.get(..byte_pos)?.chars().count();
        let pe = ps + quote.chars().count();
        let src_start = *map.get(ps)?;
        let src_end = map.get(pe.saturating_sub(1)).map(|v| v + 1)?;
        return Some((src_start, src_end));
    }
    // Try whitespace-normalized fallback on the stripped plain text.
    if !q_norm.is_empty() {
        let mut norm = String::new();
        let mut norm_map = Vec::new();
        let mut in_ws = false;
        for (pi, ch) in plain.chars().enumerate() {
            if ch.is_whitespace() {
                if !in_ws && !norm.is_empty() {
                    norm.push(' ');
                    norm_map.push(map[pi]);
                    in_ws = true;
                }
            } else {
                in_ws = false;
                norm.push(ch);
                norm_map.push(map[pi]);
            }
        }
        if let Some(byte_pos) = norm.find(&q_norm) {
            let ns = norm.get(..byte_pos)?.chars().count();
            let ne = ns + q_norm.chars().count();
            let src_start = *norm_map.get(ns)?;
            let src_end = norm_map.get(ne.saturating_sub(1)).map(|v| v + 1)?;
            return Some((src_start, src_end));
        }
    }
    None
}

pub(super) fn resolve_capture(
    store: &AppStore,
    preferred: Option<&str>,
    quote: &str,
) -> (String, Option<DraftAnnotation>) {
    let fallback = preferred.unwrap_or("msg-unknown").to_owned();
    let Some(session) = store.sync.session.as_ref() else {
        return (fallback, None);
    };
    let search = |filter: Option<&str>| {
        session.facts.iter().flat_map(|t| t.items.iter()).find_map(|item| {
            let HistoryItem::Message {
                id,
                role: HistoryMessageRole::Assistant,
                text,
                ..
            } = item
            else {
                return None;
            };
            if filter.is_some_and(|p| p != id.as_str()) {
                return None;
            }
            let (start, end) = find_quote_char_range(text, quote)?;
            capture_text_annotation(id, text, start, end).map(|a| (id.clone(), Some(a)))
        })
    };
    // Strictly scope to the selected assistant message when known; never silently attach to turn 0.
    if let Some(id) = preferred {
        if let Some(hit) = search(Some(id)) {
            return hit;
        }
        return (id.to_owned(), None);
    }
    if let Some(hit) = search(None) {
        return hit;
    }
    (fallback, None)
}

pub(super) fn char_to_byte(text: &str, start_char: usize, end_char: usize) -> Option<Range<usize>> {
    let s = text.char_indices().nth(start_char).map_or(text.len(), |(i, _)| i);
    let e = text.char_indices().nth(end_char).map_or(text.len(), |(i, _)| i);
    (e > s && e <= text.len()).then_some(s..e)
}

/// Converts draft annotations for `message_id` into inline [`Highlight`] byte ranges.
pub fn markdown_annotation_highlights(
    source: &str,
    message_id: &str,
    annotations: &[DraftAnnotation],
    ui: &AnnotationsUi,
    tokens: &ThemeTokens,
) -> Vec<(Vec<Range<usize>>, Highlight)> {
    let active_edit = editing_id(ui);
    annotations
        .iter()
        .filter(|a| a.message_id == message_id)
        .filter_map(|a| {
            let trimmed = a.quote.trim();
            let range = resolve_annotation_char_range(
                source,
                &a.quote,
                Some(a.start_offset),
                Some(a.end_offset),
                &a.prefix,
                &a.suffix,
            )
            .and_then(|(s, e)| char_to_byte(source, s, e))
            .or_else(|| {
                (!trimmed.is_empty())
                    .then(|| source.find(trimmed).map(|s| s..s + trimmed.len()))
                    .flatten()
            })?;
            let bg = if ui.flash_annotation_id.as_deref() == Some(a.id.as_str()) {
                tokens.annotation_flash_bg
            } else if active_edit == Some(a.id.as_str())
                || ui.hovered_badge_id.as_deref() == Some(a.id.as_str())
            {
                tokens.annotation_active_bg
            } else {
                tokens.annotation_bg
            };
            Some((vec![range], Highlight::new().bg(bg).radius(0.0).key(format!("ann-hl-{}", a.id))))
        })
        .collect()
}
