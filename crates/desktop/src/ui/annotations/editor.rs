//! Inline selection toolbar, annotation editor popover, badges, draft tray, and sent pill.
//!
//! Mirrors `apps/desktop/src/components/Annotations.tsx` and `styles/annotations.css`.
//! Selection toolbar/editor controls always call `.keeps_text_selection()` so clicking `批注` or
//! `复制` preserves the active cross-block Markdown selection while opening the editor.

use std::rc::Rc;

use protocol::MessageAnnotation;
use rune::{
    Color, Cursor, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, auto_grow, col, el, row, text,
    text_input,
};
use rune_kit::{Kit, math};

use crate::icons;
use crate::state::AppStore;
use crate::state::annotations::{AnnotationJumpTarget, DraftAnnotation};
use crate::theme::{
    FONT_SIZE_META, RADIUS_LG, RADIUS_MD, RADIUS_PILL, ThemeTokens, apply_shadows, color_mix_srgb,
};

use super::{
    AnnCb, AnnotationEditorMode, AnnotationsAction, AnnotationsUi, POPOVER_EDITOR_WIDTH, POPOVER_SAFE_TOP,
    TRIGGER_APPROX_WIDTH, editing_id,
};

pub(super) fn pill_btn(key: impl Into<String>, label: impl Into<String>, h: f32, r: f32) -> El {
    el().key(key.into())
        .h(h)
        .radius(r)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label.into())
        .center()
}

pub(super) fn row_btn(key: impl Into<String>, label: impl Into<String>, h: f32, r: f32) -> El {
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

pub(super) fn editor_btn<S: 'static>(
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

pub(super) fn anchor_coords(
    rect: Option<&[f32; 4]>,
    width: f32,
    height: f32,
    viewport_size: (f32, f32),
) -> (f32, f32) {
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

pub(super) fn index_chip(index: usize, tokens: &ThemeTokens) -> El {
    el().min_w(17.0)
        .h(17.0)
        .px(4.0)
        .radius(RADIUS_PILL)
        .fill(tokens.accent_soft)
        .center()
        .child(text(format!("{index}")).font(TextStyle::new(10.5, 600.0)).color(tokens.accent_ink))
}

pub(super) fn chevron(expanded: bool, tokens: &ThemeTokens) -> El {
    el().size(12.0, 12.0)
        .center()
        .rotate(if expanded {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
        .rotate_motion(crate::ui::motion::smooth_anim())
        .child(icons::chevron_right(12.0, tokens.ink_soft, 1.8))
}

/// Renders the floating selection pill (`批注` + `复制`) or active annotation editor popover.
#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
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
        let (cb_key, cb_esc, cb_bd, edit_for_key) = (
            std::rc::Rc::clone(&cb),
            std::rc::Rc::clone(&cb),
            std::rc::Rc::clone(&cb),
            on_comment_edit.clone(),
        );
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
                std::rc::Rc::clone(&cb),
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
                std::rc::Rc::clone(&cb),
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
    let (copy_payload, cb_ann, cb_copy) = (selected.to_owned(), std::rc::Rc::clone(&cb), cb);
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
        let (id_h, id_p, comment, cb_h, cb_p) = (
            ann.id.clone(),
            ann.id.clone(),
            ann.comment.clone(),
            std::rc::Rc::clone(&cb),
            std::rc::Rc::clone(&cb),
        );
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
                cb_h(s, AnnotationsAction::HoverBadge(inside.then(|| id_h.clone())));
            })
            .on_press(move |s: &mut S| {
                cb_p(
                    s,
                    AnnotationsAction::OpenEdit {
                        annotation_id: id_p.clone(),
                        comment: comment.clone(),
                    },
                );
            })
            .child(
                el().size(16.0, 16.0)
                    .radius(RADIUS_PILL)
                    .fill(tokens.accent)
                    .hover_scale(1.12)
                    .scale_motion(crate::ui::motion::fast_anim())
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
    let (cb_t, cb_c) = (std::rc::Rc::clone(&cb), std::rc::Rc::clone(&cb));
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
            let (id_j, id_r, cb_j, cb_r) =
                (item.id.clone(), item.id.clone(), std::rc::Rc::clone(&cb), std::rc::Rc::clone(&cb));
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
                                );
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
                            cb_r(s, AnnotationsAction::RemoveDraft { annotation_id: id_r.clone() });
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
    let (key_owned, cb_t) = (group_key.to_owned(), std::rc::Rc::clone(&cb));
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
        let (msg_id, quote, cb_j) = (item.message_id.clone(), item.quote.clone(), std::rc::Rc::clone(&cb));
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
                            );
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
        .animated_height_auto(expanded, crate::ui::motion::smooth_anim())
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
