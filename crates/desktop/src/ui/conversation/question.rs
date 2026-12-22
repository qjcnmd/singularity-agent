//! Bottom-docked interactive Question Card (`Q1-C` finalized style) rendered in the
//! composer slot whenever `ask_user_question` pauses the turn.
//!
//! Design invariants:
//! - Composer-matched width, continuous corners, surface fill, and soft elevation
//! - Zero click-recoil / `press_scale`; calm color & border feedback only
//! - Fixed outer width & height across multi-question steps (only the question title +
//!   option list slide smoothly; footer pager, custom input, and action buttons stay rock-solid)
//! - Inline "可多选" tag placed directly to the right of multi-select question titles

use std::rc::Rc;

use protocol::PendingQuestion;
use rune::{Color, Cursor, El, TextEdit, TextStyle, col, el, row, text_input};

use crate::icons;
use crate::state::QuestionDraft;
use crate::theme::{
    CONVERSATION_MAX_WIDTH, FONT_SIZE_BLOCK, FONT_SIZE_META, RADIUS_COMPOSER, RADIUS_MD, RADIUS_PILL,
    ThemeTokens, shadow,
};
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};
use crate::ui::motion::ease_out;

use super::cards::{EditLens, QuestionCb, txt};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionCardEvent {
    ChooseOption {
        item_id: String,
        question_index: usize,
        label: String,
        multi_select: bool,
        auto_advance: bool,
    },
    SetCustomText {
        item_id: String,
        question_index: usize,
        text: String,
    },
    Prev {
        item_id: String,
    },
    Next {
        item_id: String,
    },
    Skip {
        item_id: String,
        question_index: usize,
    },
    Submit {
        item_id: String,
    },
}

fn fixed_options_height(req: &PendingQuestion, row_h: f32, gap: f32) -> f32 {
    let max_n = req.questions.iter().map(|q| q.options.len()).max().unwrap_or(1).max(1);
    #[expect(
        clippy::cast_precision_loss,
        reason = "option counts per question are tiny integers well below f32 mantissa limits"
    )]
    {
        max_n as f32 * row_h + (max_n.saturating_sub(1)) as f32 * gap
    }
}

fn multi_badge_outline(tokens: &ThemeTokens) -> El {
    el().h(18.0)
        .px(6.0)
        .radius(5.0)
        .border(0.75, tokens.line_strong)
        .center()
        .shrink_by(0.0)
        .child(txt("可多选", 10.5, 400.0, tokens.ink_faint))
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat button builder parameters; single-use props struct adds boilerplate"
)]
fn fixed_action_btn<S: 'static>(
    key: String,
    width: f32,
    radius: f32,
    bg: Color,
    hover_bg: Color,
    fg: Color,
    label: &'static str,
    enabled: bool,
    cb: QuestionCb<S>,
    ev: QuestionCardEvent,
) -> El {
    let mut b = el()
        .key(key)
        .w(width)
        .h(26.0)
        .radius(radius)
        .fill(bg)
        .cursor(if enabled { Cursor::Pointer } else { Cursor::Default })
        .focusable(enabled)
        .role("button")
        .label(label)
        .center()
        .shrink_by(0.0)
        .on_press(move |s: &mut S| {
            if enabled {
                cb(s, ev.clone());
            }
        })
        .child(txt(label, 12.0, if bg == Color::TRANSPARENT { 400.0 } else { 500.0 }, fg));
    if enabled {
        b = b.hover_fill(hover_bg);
    }
    b
}

/// Renders the finalized `Q1-C` question prompt docked in the bottom composer slot.
#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(crate) fn question_dock_view<S: 'static>(
    request: &PendingQuestion,
    draft: Option<&QuestionDraft>,
    custom_edit: &TextEdit,
    submitting: bool,
    stopping: bool,
    error: Option<&str>,
    step_progress: f32,
    step_dir: f32,
    tokens: &ThemeTokens,
    on_event: QuestionCb<S>,
    on_custom_edit: EditLens<S>,
    on_stop: Rc<dyn Fn(&mut S)>,
) -> El {
    let total = request.questions.len();
    let index = draft
        .filter(|d| d.item_id == request.item_id)
        .map_or(0, |d| d.index.min(total.saturating_sub(1)));
    let Some(question) = request.questions.get(index) else {
        return el();
    };
    let answer = draft.filter(|d| d.item_id == request.item_id).and_then(|d| d.answers.get(index));
    let selected = answer.map_or(&[][..], |a| a.selected.as_slice());
    let custom_text = if !custom_edit.text.is_empty() {
        custom_edit.text.as_str()
    } else {
        answer.map_or("", |a| a.text.as_str())
    };
    let answered = !selected.is_empty() || !custom_text.trim().is_empty();
    let disabled = submitting || stopping;
    let last = index + 1 >= total;

    let head = row()
        .w_full()
        .h(22.0)
        .center_y()
        .gap(7.0)
        .child(el().shrink_by(0.0).child(render_activity_icon(
            ActivityIcon::AskUser,
            14.5,
            tokens.ink_soft,
            false,
            0.0,
        )))
        .child(txt(&question.question, 13.5, 500.0, tokens.ink).truncate())
        .children(question.multi_select.then(|| multi_badge_outline(tokens)))
        .child(el().grow(1.0));

    let opt_h = fixed_options_height(request, 32.0, 2.0);
    let mut opts = col().w_full().h(opt_h).gap(2.0);
    for (at, opt) in question.options.iter().enumerate() {
        let checked = selected.iter().any(|s| s == &opt.label);
        let (item_id, opt_label, multi, cb) =
            (request.item_id.clone(), opt.label.clone(), question.multi_select, Rc::clone(&on_event));
        let badge_txt = if checked && multi {
            "✓".to_owned()
        } else {
            format!("{}", at + 1)
        };
        let badge = el()
            .size(18.0, 18.0)
            .radius(5.0)
            .fill(if checked { tokens.accent } else { tokens.soft_fill })
            .center()
            .shrink_by(0.0)
            .child(txt(
                badge_txt,
                11.0,
                if checked { 600.0 } else { 500.0 },
                if checked {
                    tokens.ink_on_accent
                } else {
                    tokens.ink_soft
                },
            ));
        let mut row_el = row()
            .key(format!("q-opt-{}-{index}-{at}", request.item_id))
            .w_full()
            .h(32.0)
            .px(7.0)
            .gap(9.0)
            .center_y()
            .radius(8.0)
            .fill(if checked {
                tokens.accent.alpha(0.07)
            } else {
                Color::TRANSPARENT
            })
            .cursor(if disabled {
                Cursor::Default
            } else {
                Cursor::Pointer
            })
            .focusable(!disabled)
            .role(if multi { "checkbox" } else { "radio" })
            .label(opt.label.clone())
            .on_press(move |s: &mut S| {
                if !disabled {
                    cb(
                        s,
                        QuestionCardEvent::ChooseOption {
                            item_id: item_id.clone(),
                            question_index: index,
                            label: opt_label.clone(),
                            multi_select: multi,
                            auto_advance: !multi && !last,
                        },
                    );
                }
            })
            .child(badge)
            .child(
                txt(&opt.label, FONT_SIZE_BLOCK, if checked { 500.0 } else { 400.0 }, tokens.ink)
                    .shrink_by(0.0),
            )
            .children(opt.description.as_deref().map(|d| {
                el().grow(1.0)
                    .min_w(0.0)
                    .child(txt(d, FONT_SIZE_META, 400.0, tokens.ink_faint).truncate())
            }))
            .children(opt.description.is_none().then(|| el().grow(1.0)));
        if !disabled {
            row_el = row_el.hover_fill(if checked {
                tokens.accent.alpha(0.10)
            } else {
                tokens.soft_fill
            });
        }
        opts = opts.child(row_el);
    }

    let step_body = {
        let base = col().w_full().gap(6.0).child(head).child(opts);
        if step_progress < 0.999 {
            let p = ease_out(f64::from(step_progress));
            let dx = (1.0 - p) * 12.0 * step_dir;
            let alpha = (0.18 + 0.82 * p).clamp(0.0, 1.0);
            base.offset(dx, 0.0).opacity(alpha)
        } else {
            base
        }
    };

    // Stable-key custom input whose left & right bounds never shift across question changes.
    let (id_c, id_k, cb_c, cb_k, edit_c, edit_k) = (
        request.item_id.clone(),
        request.item_id.clone(),
        Rc::clone(&on_event),
        Rc::clone(&on_event),
        Rc::clone(&on_custom_edit),
        Rc::clone(&on_custom_edit),
    );
    let custom_box = row()
        .key(format!("q-custom-{}", request.item_id))
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(7.0)
        .center_y()
        .radius(9.0)
        .fill(tokens.canvas)
        .border(0.75, tokens.line)
        .child(icons::pencil(12.5, tokens.ink_faint, 1.65))
        .child(
            text_input(custom_edit, TextStyle::new(12.5, 400.0).lh(17.0))
                .key(format!("q-input-{}", request.item_id))
                .grow(1.0)
                .min_w(0.0)
                .label("补充回答")
                .placeholder("或补充你的想法…", tokens.ink_faint)
                .color(tokens.ink)
                .caret_color(tokens.ink)
                .no_focus_ring()
                .on_edit(move |s: &mut S| on_custom_edit(s))
                .on_input_change(move |s: &mut S, _tx| {
                    let text = edit_c(s).text.clone();
                    cb_c(
                        s,
                        QuestionCardEvent::SetCustomText {
                            item_id: id_c.clone(),
                            question_index: index,
                            text,
                        },
                    );
                })
                .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, _tx| {
                    if ev.key == rune::Key::Enter
                        && !disabled
                        && answered
                        && !ev.mods.shift
                        && !ev.mods.ctrl
                        && !ev.mods.alt
                        && edit_k(s).preedit().is_none()
                    {
                        cb_k(s, QuestionCardEvent::Submit { item_id: id_k.clone() });
                        return true;
                    }
                    if ev.key == rune::Key::Escape && !disabled && index > 0 {
                        cb_k(s, QuestionCardEvent::Prev { item_id: id_k.clone() });
                        return true;
                    }
                    false
                }),
        );

    let mut footer = row().w_full().center_y().gap(8.0);
    if total > 1 {
        let (id_p, id_n, cb_p, cb_n) = (
            request.item_id.clone(),
            request.item_id.clone(),
            Rc::clone(&on_event),
            Rc::clone(&on_event),
        );
        let pager_label_w = if total >= 10 { 38.0 } else { 28.0 };
        let pager = row()
            .h(26.0)
            .px(4.0)
            .gap(2.0)
            .center_y()
            .shrink_by(0.0)
            .radius(RADIUS_PILL)
            .fill(tokens.soft_fill)
            .child(
                el().key(format!("q-prev-{}", request.item_id))
                    .size(20.0, 20.0)
                    .radius(RADIUS_PILL)
                    .hover_fill(if index > 0 && !disabled {
                        tokens.line
                    } else {
                        Color::TRANSPARENT
                    })
                    .cursor(if index > 0 && !disabled {
                        Cursor::Pointer
                    } else {
                        Cursor::Default
                    })
                    .focusable(index > 0 && !disabled)
                    .role("button")
                    .label("上一题")
                    .center()
                    .opacity(if index > 0 && !disabled { 1.0 } else { 0.3 })
                    .on_press(move |s: &mut S| {
                        if index > 0 && !disabled {
                            cb_p(s, QuestionCardEvent::Prev { item_id: id_p.clone() });
                        }
                    })
                    .child(icons::chevron_left(12.0, tokens.ink_soft, 1.75)),
            )
            .child(el().w(pager_label_w).center().child(txt(
                format!("{}/{total}", index + 1),
                11.5,
                500.0,
                tokens.ink_soft,
            )))
            .child(
                el().key(format!("q-next-{}", request.item_id))
                    .size(20.0, 20.0)
                    .radius(RADIUS_PILL)
                    .hover_fill(if !last && !disabled {
                        tokens.line
                    } else {
                        Color::TRANSPARENT
                    })
                    .cursor(if !last && !disabled {
                        Cursor::Pointer
                    } else {
                        Cursor::Default
                    })
                    .focusable(!last && !disabled)
                    .role("button")
                    .label("下一题")
                    .center()
                    .opacity(if !last && !disabled { 1.0 } else { 0.3 })
                    .on_press(move |s: &mut S| {
                        if !last && !disabled {
                            cb_n(s, QuestionCardEvent::Next { item_id: id_n.clone() });
                        }
                    })
                    .child(icons::chevron_right(12.0, tokens.ink_soft, 1.75)),
            );
        footer = footer.child(pager);
    }

    let sub_lbl = if submitting {
        "提交中…"
    } else if last {
        "提交"
    } else {
        "下一步"
    };
    let stop_btn = el()
        .key(format!("q-stop-{}", request.item_id))
        .size(26.0, 26.0)
        .radius(RADIUS_PILL)
        .fill(tokens.soft_fill)
        .hover_fill(if stopping {
            tokens.soft_fill
        } else {
            tokens.line_strong
        })
        .cursor(if stopping {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focusable(!stopping)
        .role("button")
        .label("停止任务")
        .center()
        .shrink_by(0.0)
        .opacity(if stopping { 0.45 } else { 1.0 })
        .on_press(move |s: &mut S| {
            if !stopping {
                on_stop(s);
            }
        })
        .child(el().size(8.0, 8.0).radius(2.0).fill(tokens.ink_soft));

    let actions = row()
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .child(fixed_action_btn(
            format!("q-skip-{}", request.item_id),
            44.0,
            RADIUS_MD,
            Color::TRANSPARENT,
            tokens.soft_fill,
            tokens.ink_soft,
            "跳过",
            !disabled,
            Rc::clone(&on_event),
            QuestionCardEvent::Skip {
                item_id: request.item_id.clone(),
                question_index: index,
            },
        ))
        .child(fixed_action_btn(
            format!("q-submit-{}", request.item_id),
            62.0,
            RADIUS_PILL,
            if answered && !disabled {
                tokens.accent
            } else {
                tokens.soft_fill
            },
            if answered && !disabled {
                tokens.accent.alpha(0.90)
            } else {
                tokens.soft_fill
            },
            if answered && !disabled {
                tokens.ink_on_accent
            } else {
                tokens.ink_faint
            },
            sub_lbl,
            answered && !disabled,
            on_event,
            QuestionCardEvent::Submit { item_id: request.item_id.clone() },
        ))
        .child(stop_btn);

    footer = footer.child(el().grow(1.0).min_w(0.0).child(custom_box)).child(actions);

    let card = col()
        .key(format!("question-dock-{}", request.item_id))
        .w_full()
        .px(14.0)
        .pt(12.0)
        .pb(10.0)
        .gap(8.0)
        .radius(RADIUS_COMPOSER)
        .continuous_corners()
        .clip_rounded(RADIUS_COMPOSER)
        .fill(tokens.raised)
        .border(1.0, tokens.ink.alpha(0.085))
        .box_shadow(shadow(1.0, 6.0, 0.0, Color::BLACK.alpha(0.035), false))
        .box_shadow(shadow(0.0, 32.0, 0.0, Color::BLACK.alpha(0.03), false))
        .child(step_body)
        .children(error.map(|m| txt(m, 12.0, 400.0, tokens.danger_ink)))
        .child(footer);

    col().key("question-dock-wrap").w_full().center_y().child(
        col()
            .key("question-dock-region")
            .w_full()
            .max_w(CONVERSATION_MAX_WIDTH)
            .px(24.0)
            .pb(16.0)
            .child(card),
    )
}
