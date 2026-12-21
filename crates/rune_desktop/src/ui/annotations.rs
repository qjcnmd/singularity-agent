//! Inline selection toolbar, annotation editor popover, badges, draft tray, and sent pill.
//!
//! Mirrors `apps/desktop/src/components/Annotations.tsx` and `styles/annotations.css`.
//! Selection toolbar/editor controls always call `.keeps_text_selection()` so clicking `批注` or
//! `复制` preserves the active cross-block Markdown selection while opening the editor.

use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use protocol::{HistoryItem, HistoryMessageRole, MessageAnnotation};
use rune::{
    Color, Cursor, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, auto_grow, col, el, row, text,
    text_input,
};
use rune_kit::{Highlight, Kit, math};

use crate::icons;
use crate::state::AppStore;
use crate::state::annotations::{
    AnnotationJumpTarget, DraftAnnotation, capture_text_annotation, resolve_annotation_char_range,
};
use crate::theme::{
    FONT_SIZE_META, RADIUS_LG, RADIUS_MD, RADIUS_PILL, ThemeTokens, apply_shadows, color_mix_srgb,
};

const POPOVER_EDITOR_WIDTH: f32 = 360.0;
const TRIGGER_APPROX_WIDTH: f32 = 128.0;
const POPOVER_SAFE_TOP: f32 = 56.0;

type AnnCb<S> = Rc<dyn Fn(&mut S, AnnotationsAction)>;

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

fn editing_id(ui: &AnnotationsUi) -> Option<&str> {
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

fn find_quote_char_range(source: &str, quote: &str) -> Option<(usize, usize)> {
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

fn resolve_capture(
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

fn char_to_byte(text: &str, start_char: usize, end_char: usize) -> Option<Range<usize>> {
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

fn pill_btn(key: impl Into<String>, label: impl Into<String>, h: f32, r: f32) -> El {
    el().key(key.into())
        .h(h)
        .radius(r)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label.into())
        .center()
}

fn row_btn(key: impl Into<String>, label: impl Into<String>, h: f32, r: f32) -> El {
    row()
        .key(key.into())
        .h(h)
        .radius(r)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label.into())
        .center_y()
}

fn editor_btn<S: 'static>(
    key: &'static str,
    label: &'static str,
    bg: Color,
    hover_bg: Option<Color>,
    icon_el: El,
    cb: AnnCb<S>,
    action: AnnotationsAction,
) -> El {
    let mut b = pill_btn(key, label, 28.0, RADIUS_PILL)
        .w(28.0)
        .fill(bg)
        .press_scale(0.95)
        .keeps_text_selection()
        .on_press(move |s: &mut S| cb(s, action.clone()))
        .child(icon_el);
    if let Some(h) = hover_bg {
        b = b.hover_fill(h);
    }
    b
}

fn anchor_coords(rect: Option<&[f32; 4]>, width: f32, height: f32, viewport_size: (f32, f32)) -> (f32, f32) {
    let max_x = (viewport_size.0 - width - 16.0).max(16.0);
    let max_y = (viewport_size.1 - height - 104.0).max(POPOVER_SAFE_TOP);
    let Some(r) = rect else {
        return (340.0_f32.clamp(16.0, max_x), 120.0_f32.clamp(POPOVER_SAFE_TOP, max_y));
    };
    let x = (r[0] + r[2] * 0.5 - width * 0.5).clamp(16.0, max_x);
    let y = if r[1] - POPOVER_SAFE_TOP >= height + 10.0 {
        r[1] - height - 10.0
    } else {
        (r[1] + r[3] + 10.0).max(POPOVER_SAFE_TOP)
    }
    .clamp(POPOVER_SAFE_TOP, max_y);
    (x, y)
}

fn index_chip(index: usize, tokens: &ThemeTokens) -> El {
    el().min_w(17.0)
        .h(17.0)
        .px(4.0)
        .radius(RADIUS_PILL)
        .fill(tokens.accent_soft)
        .center()
        .child(text(format!("{index}")).font(TextStyle::new(10.5, 600.0)).color(tokens.accent_ink))
}

fn chevron(expanded: bool, tokens: &ThemeTokens) -> El {
    el().size(12.0, 12.0)
        .center()
        .rotate(if expanded {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
        .rotate_motion(super::motion::smooth_anim())
        .child(icons::chevron_right(12.0, tokens.ink_soft, 1.8))
}

/// Renders the floating selection pill (`批注` + `复制`) or active annotation editor popover.
#[allow(clippy::too_many_arguments)]
pub fn selection_toolbar_view<S: 'static>(
    _store: &AppStore,
    tokens: &ThemeTokens,
    _kit: &Kit,
    _math: &math::Client,
    ui: &AnnotationsUi,
    viewport_size: (f32, f32),
    selection_rects: &[[f32; 4]],
    on_action: impl Fn(&mut S, AnnotationsAction) + Clone + 'static,
    on_comment_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + Clone + 'static,
) -> Option<El> {
    let cb: AnnCb<S> = Rc::new(on_action);
    if let Some(mode) = ui.editor.as_ref() {
        let is_edit = matches!(mode, AnnotationEditorMode::Edit { .. });
        let editor_w = POPOVER_EDITOR_WIDTH.min((viewport_size.0 - 32.0).max(220.0));
        let est_h = if is_edit { 46.0 } else { 66.0 };
        let anchor = ui.anchor_rect.as_ref().or_else(|| selection_rects.first());
        let (x, y) = anchor_coords(anchor, editor_w, est_h, viewport_size);
        let (cb_key, cb_esc, cb_bd, edit_for_key) =
            (cb.clone(), cb.clone(), cb.clone(), on_comment_edit.clone());
        let input = auto_grow(
            text_input(&ui.comment, TextStyle::new(13.5, 400.0).lh(20.0))
                .key("annotation-comment-input")
                .w_full()
                .label("批注内容")
                .placeholder("添加可选批注…", tokens.ink_faint)
                .color(tokens.ink)
                .on_edit(on_comment_edit)
                .on_input_key(move |s: &mut S, ev: &KeyEvent, _: &mut Tx| {
                    if ev.key == Key::Escape {
                        cb_key(s, AnnotationsAction::CancelEditor);
                        return true;
                    }
                    if ev.key == Key::Enter
                        && !ev.mods.shift
                        && !ev.mods.ctrl
                        && !ev.mods.alt
                        && edit_for_key(s).preedit().is_none()
                    {
                        cb_key(s, AnnotationsAction::SaveEditor);
                        return true;
                    }
                    false
                }),
            1,
            4,
        );
        let mut bar = row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(el().grow(1.0).min_w(0.0).child(input));
        if is_edit {
            bar = bar.child(editor_btn(
                "annotation-delete-btn",
                "删除批注",
                Color::TRANSPARENT,
                Some(tokens.soft_fill),
                icons::trash_2(14.0, tokens.danger, 1.8),
                cb.clone(),
                AnnotationsAction::DeleteEditing,
            ));
        }
        bar = bar
            .child(editor_btn(
                "annotation-cancel-btn",
                "取消",
                Color::TRANSPARENT,
                Some(tokens.soft_fill),
                icons::x(14.0, tokens.ink_faint, 1.8),
                cb.clone(),
                AnnotationsAction::CancelEditor,
            ))
            .child(editor_btn(
                "annotation-save-btn",
                if is_edit { "更新批注" } else { "保存批注" },
                tokens.accent,
                Some(color_mix_srgb(tokens.accent, Color::BLACK, 0.12)),
                icons::check(14.0, tokens.ink_on_accent, 2.2),
                cb,
                AnnotationsAction::SaveEditor,
            ));

        let mut card = col()
            .key("annotation-editor")
            .w(editor_w)
            .pl(14.0)
            .pr(7.0)
            .py(6.0)
            .gap(4.0)
            .radius(22.0)
            .continuous_corners()
            .fill(tokens.raised)
            .border(1.0, color_mix_srgb(tokens.accent, tokens.line_strong, 0.52))
            .keeps_text_selection()
            .role("dialog")
            .label(if is_edit { "编辑批注" } else { "添加批注" })
            .on_press(|_: &mut S| {})
            .on_escape(move |s: &mut S, _: &mut Tx| cb_esc(s, AnnotationsAction::CancelEditor));
        if let AnnotationEditorMode::Create { quote, .. } = mode {
            let trimmed: String = quote.chars().take(42).collect();
            let more = if quote.chars().count() > 42 { "…" } else { "" };
            card = card.child(
                text(format!("「{trimmed}{more}」"))
                    .font(TextStyle::new(11.5, 400.0).lh(16.0))
                    .color(tokens.ink_faint)
                    .truncate(),
            );
        }
        let card =
            apply_shadows(card.child(bar).absolute(x, y), &tokens.shadows.floating).key("annotation-popover");
        return Some(
            el().key("annotation-editor-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .on_background_press(move |s: &mut S| cb_bd(s, AnnotationsAction::CancelEditor))
                .child(card),
        );
    }

    let first_rect = selection_rects.first()?;
    let selected = ui.selected_text.as_deref()?.trim();
    if selected.is_empty() {
        return None;
    }
    let (x, y) = anchor_coords(Some(first_rect), TRIGGER_APPROX_WIDTH, 32.0, viewport_size);
    let (copy_payload, cb_ann, cb_copy) = (selected.to_owned(), cb.clone(), cb);
    let annotate_btn = row_btn("annotation-trigger-btn", "批注", 30.0, RADIUS_PILL)
        .px(11.0)
        .gap(5.0)
        .hover_fill(tokens.soft_fill)
        .press_scale(0.96)
        .keeps_text_selection()
        .on_press(move |s: &mut S| cb_ann(s, AnnotationsAction::OpenCreate))
        .child(icons::message_square_plus(14.0, tokens.ink, 1.8))
        .child(text("批注").font(TextStyle::new(12.5, 500.0)).color(tokens.ink));
    let copy_btn = row_btn("annotation-copy-btn", "复制", 30.0, RADIUS_PILL)
        .px(9.0)
        .hover_fill(tokens.soft_fill)
        .press_scale(0.96)
        .keeps_text_selection()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.copy(copy_payload.clone());
            cb_copy(s, AnnotationsAction::CopySelection);
        })
        .child(if ui.copied_selection {
            icons::check(13.0, tokens.positive, 2.0)
        } else {
            icons::copy(13.0, tokens.ink_soft, 1.8)
        });
    let pill = apply_shadows(
        row()
            .key("annotation-toolbar")
            .h(32.0)
            .px(2.0)
            .gap(1.0)
            .radius(RADIUS_PILL)
            .fill(tokens.raised)
            .border(0.75, tokens.line_strong)
            .keeps_text_selection()
            .center_y()
            .child(annotate_btn)
            .child(el().w(1.0).h(14.0).fill(tokens.line))
            .child(copy_btn),
        &tokens.shadows.floating,
    );
    Some(el().absolute(x, y).keeps_text_selection().child(pill))
}

/// Renders compact numbered inline annotation badges for one assistant message.
pub fn annotation_badges_view<S: 'static>(
    annotations: &[DraftAnnotation],
    message_id: &str,
    tokens: &ThemeTokens,
    ui: &AnnotationsUi,
    on_action: impl Fn(&mut S, AnnotationsAction) + Clone + 'static,
) -> Option<El> {
    let matching: Vec<(usize, &DraftAnnotation)> =
        annotations.iter().enumerate().filter(|(_, a)| a.message_id == message_id).collect();
    if matching.is_empty() {
        return None;
    }
    let cb: AnnCb<S> = Rc::new(on_action);
    let active_edit = editing_id(ui);
    let mut strip = row().w_full().gap(6.0).flex_wrap().center_y();
    for (idx, ann) in matching {
        let active =
            ui.hovered_badge_id.as_deref() == Some(ann.id.as_str()) || active_edit == Some(ann.id.as_str());
        let (id_h, id_p, comment, cb_h, cb_p) =
            (ann.id.clone(), ann.id.clone(), ann.comment.clone(), cb.clone(), cb.clone());
        let short: String = (if ann.comment.trim().is_empty() {
            &ann.quote
        } else {
            &ann.comment
        })
        .chars()
        .take(20)
        .collect();
        strip = strip.child(
            row_btn(
                format!("annotation-badge-{}", ann.id),
                format!("编辑第 {} 条批注", idx + 1),
                22.0,
                RADIUS_PILL,
            )
            .pl(3.0)
            .pr(8.0)
            .gap(5.0)
            .fill(if active {
                tokens.annotation_active_bg
            } else {
                tokens.accent_soft
            })
            .border(0.75, tokens.accent.alpha(if active { 0.55 } else { 0.24 }))
            .on_hover_change(move |s: &mut S, inside: bool, _| {
                cb_h(s, AnnotationsAction::HoverBadge(inside.then(|| id_h.clone())))
            })
            .on_press(move |s: &mut S| {
                cb_p(
                    s,
                    AnnotationsAction::OpenEdit {
                        annotation_id: id_p.clone(),
                        comment: comment.clone(),
                    },
                )
            })
            .child(
                el().size(16.0, 16.0)
                    .radius(RADIUS_PILL)
                    .fill(tokens.accent)
                    .hover_scale(1.12)
                    .scale_motion(super::motion::fast_anim())
                    .center()
                    .child(
                        text(format!("{}", idx + 1))
                            .font(TextStyle::new(10.0, 600.0))
                            .color(tokens.ink_on_accent),
                    ),
            )
            .child(text(short).font(TextStyle::new(11.5, 500.0)).color(tokens.accent_ink)),
        );
    }
    Some(strip)
}

/// Renders the expandable draft annotations tray matching `DraftAnnotationsTray`.
pub fn draft_annotations_tray_view<S: 'static>(
    annotations: &[DraftAnnotation],
    tokens: &ThemeTokens,
    ui: &AnnotationsUi,
    on_action: impl Fn(&mut S, AnnotationsAction) + Clone + 'static,
) -> Option<El> {
    if annotations.is_empty() {
        return None;
    }
    let cb: AnnCb<S> = Rc::new(on_action);
    let (cb_t, cb_c) = (cb.clone(), cb.clone());
    let head = row()
        .w_full()
        .h(26.0)
        .center_y()
        .child(
            row_btn("draft-annotations-toggle", format!("共 {} 条批注", annotations.len()), 26.0, RADIUS_MD)
                .px(8.0)
                .gap(6.0)
                .on_press(move |s: &mut S| cb_t(s, AnnotationsAction::ToggleTray))
                .child(icons::message_square_text(13.0, tokens.ink_soft, 1.8))
                .child(
                    text(format!("{} 条批注", annotations.len()))
                        .font(TextStyle::new(12.5, 500.0))
                        .color(tokens.ink_soft),
                )
                .child(chevron(ui.tray_expanded, tokens)),
        )
        .child(el().grow(1.0))
        .child(
            pill_btn("draft-annotations-clear", "清空全部批注", 24.0, RADIUS_MD - 1.0)
                .px(8.0)
                .on_press(move |s: &mut S| cb_c(s, AnnotationsAction::ClearDrafts))
                .child(text("清空").font(TextStyle::new(12.0, 400.0)).color(tokens.ink_faint)),
        );
    let mut root = col()
        .w_full()
        .pb(6.0)
        .gap(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], tokens.line)
        .child(head);
    if ui.tray_expanded {
        let mut list = col().w_full().gap(2.0);
        for (idx, item) in annotations.iter().enumerate() {
            let (id_j, id_r, cb_j, cb_r) = (item.id.clone(), item.id.clone(), cb.clone(), cb.clone());
            list = list.child(
                row()
                    .key(format!("draft-annotation-{}", item.id))
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .radius(RADIUS_LG)
                    .center_y()
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .px(8.0)
                            .py(6.0)
                            .gap(8.0)
                            .cursor(Cursor::Pointer)
                            .on_press(move |s: &mut S| {
                                cb_j(
                                    s,
                                    AnnotationsAction::JumpTo(AnnotationJumpTarget::Draft {
                                        annotation_id: id_j.clone(),
                                    }),
                                )
                            })
                            .child(index_chip(idx + 1, tokens))
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(2.0)
                                    .child(
                                        text(format!("“{}”", item.quote))
                                            .font(TextStyle::new(12.0, 400.0).lh(17.0))
                                            .color(tokens.ink_soft)
                                            .truncate(),
                                    )
                                    .children((!item.comment.trim().is_empty()).then(|| {
                                        text(item.comment.clone())
                                            .font(TextStyle::new(12.5, 400.0).lh(17.5))
                                            .color(tokens.ink)
                                            .truncate()
                                    })),
                            ),
                    )
                    .child(
                        pill_btn(
                            format!("draft-annotation-remove-{}", item.id),
                            format!("移除第 {} 条批注", idx + 1),
                            24.0,
                            RADIUS_PILL,
                        )
                        .w(24.0)
                        .shrink_by(0.0)
                        .on_press(move |s: &mut S| {
                            cb_r(s, AnnotationsAction::RemoveDraft { annotation_id: id_r.clone() })
                        })
                        .child(icons::x(12.0, tokens.ink_faint, 1.8)),
                    ),
            );
        }
        root = root.child(list.max_h(168.0).scroll(ScrollSpec { stick_bottom: false }));
    }
    Some(root)
}

/// Renders the right-aligned sent annotations pill above a user message bubble.
pub fn sent_annotations_view<S: 'static>(
    group_key: &str,
    annotations: &[MessageAnnotation],
    default_expanded: bool,
    tokens: &ThemeTokens,
    ui: &AnnotationsUi,
    on_action: impl Fn(&mut S, AnnotationsAction) + Clone + 'static,
) -> Option<El> {
    if annotations.is_empty() {
        return None;
    }
    let cb: AnnCb<S> = Rc::new(on_action);
    let expanded = default_expanded ^ ui.sent_expanded_keys.contains(group_key);
    let (key_owned, cb_t) = (group_key.to_owned(), cb.clone());
    let pill = row_btn(
        format!("sent-ann-pill-{group_key}"),
        format!("{} 条批注", annotations.len()),
        26.0,
        RADIUS_PILL,
    )
    .px(10.0)
    .gap(5.0)
    .fill(tokens.card)
    .border(0.75, tokens.line_strong)
    .on_press(move |s: &mut S| cb_t(s, AnnotationsAction::ToggleSentGroup { key: key_owned.clone() }))
    .child(icons::message_square_text(12.5, tokens.ink_soft, 1.8))
    .child(
        text(format!("{} 条批注", annotations.len()))
            .font(TextStyle::new(FONT_SIZE_META, 500.0))
            .color(tokens.ink_soft),
    )
    .child(chevron(expanded, tokens));
    let mut list = col().w_full().max_w(440.0).min_w(0.0).padding(4.0).gap(2.0);
    for (idx, item) in annotations.iter().enumerate() {
        let (msg_id, quote, cb_j) = (item.message_id.clone(), item.quote.clone(), cb.clone());
        list = list.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(6.0)
                .gap(3.0)
                .border_sides(if idx == 0 { [0.0; 4] } else { [1.0, 0.0, 0.0, 0.0] }, tokens.line)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(7.0)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut S| {
                            cb_j(
                                s,
                                AnnotationsAction::JumpTo(AnnotationJumpTarget::Sent {
                                    message_id: msg_id.clone(),
                                    quote: quote.clone(),
                                }),
                            )
                        })
                        .child(index_chip(idx + 1, tokens).shrink_by(0.0))
                        .child(
                            text(item.quote.clone())
                                .font(TextStyle::new(FONT_SIZE_META, 400.0).lh(17.5))
                                .color(tokens.ink_soft)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap_anywhere()
                                .max_lines(2),
                        ),
                )
                .children((!item.comment.trim().is_empty()).then(|| {
                    col().w_full().min_w(0.0).pl(24.0).child(
                        text(item.comment.clone())
                            .font(TextStyle::new(13.0, 400.0).lh(19.0))
                            .color(tokens.ink)
                            .w_full()
                            .min_w(0.0)
                            .wrap_anywhere(),
                    )
                })),
        );
    }
    let body = el()
        .key(format!("sent-ann-body-{group_key}"))
        .w_full()
        .animated_height_auto(expanded, super::motion::smooth_anim())
        .child(row().w_full().child(el().grow(1.0)).child(apply_shadows(
            list.radius(14.0).continuous_corners().fill(tokens.card).border(0.75, tokens.line_strong),
            &tokens.shadows.soft,
        )));
    let wrapper = col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(row().child(el().grow(1.0)).child(pill))
        .child(body);
    Some(wrapper)
}

#[cfg(test)]
mod tests {
    use super::{find_quote_char_range, plain_markdown_map};

    #[test]
    fn plain_markdown_map_and_quote_range_span_emphasis_and_code() {
        let src = "Use **fast** `cargo check` for verification.";
        let (plain, map) = plain_markdown_map(src);
        assert!(plain.contains("fast cargo check"), "unexpected plain text: {plain}");
        assert_eq!(plain.chars().count(), map.len());
        let (start, end) = find_quote_char_range(src, "fast cargo check").expect("quote range");
        let slice: String = src.chars().skip(start).take(end - start).collect();
        assert_eq!(slice, "fast** `cargo check");
        assert!(plain.contains(&plain_markdown_map(&slice).0));
    }
}
