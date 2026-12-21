//! Reusable conversation cards: tool cards, command output, edit diffs, turn changes,
//! interactive question panel, todo checklist, disclosures, copy buttons, and attachments.
//!
//! Mirrors `ToolCard.tsx`, `CommandOutput.tsx`, `EditDiff.tsx`, `QuestionPanel.tsx`,
//! `TodoList.tsx`, `CopyButton.tsx`, `ExpandChevron.tsx`, `Disclosure.tsx`, and `Images.tsx`.
//! Bash output strips ANSI escapes via `plain_command_output` (per `docs/decisions.md`).

use std::rc::Rc;

use protocol::PendingQuestion;
use rune::{Color, Cursor, El, TextEdit, TextStyle, col, el, row, text_input};

use crate::icons;
use crate::state::QuestionDraft;
use crate::theme::{FONT_SIZE_BLOCK, FONT_SIZE_META, RADIUS_MD, RADIUS_SM, ThemeTokens};

use super::cards::{EditLens, QuestionCb, icon_btn, txt};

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

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn q_action_btn<S: 'static>(
    key: String,
    px: f32,
    bg: Color,
    fg: Color,
    label: &'static str,
    enabled: bool,
    cb: QuestionCb<S>,
    ev: QuestionCardEvent,
) -> El {
    let mut b = el()
        .key(key)
        .h(28.0)
        .px(px)
        .radius(RADIUS_MD)
        .fill(bg)
        .cursor(if enabled { Cursor::Pointer } else { Cursor::Default })
        .focusable(enabled)
        .role("button")
        .label(label)
        .center()
        .on_press(move |s: &mut S| {
            if enabled {
                cb(s, ev.clone());
            }
        })
        .child(txt(label, 12.5, 500.0, fg));
    if enabled {
        b = b
            .hover_fill(if bg == Color::TRANSPARENT {
                Color::srgba_u8(128, 128, 128, 28)
            } else {
                bg.alpha(0.88)
            })
            .press_fill(if bg == Color::TRANSPARENT {
                Color::srgba_u8(128, 128, 128, 48)
            } else {
                bg.alpha(0.76)
            })
            .press_scale(0.96);
    }
    b
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn question_panel_view<S: 'static>(
    item_key: &str,
    request: &PendingQuestion,
    draft: Option<&QuestionDraft>,
    custom_edit: &TextEdit,
    submitting: bool,
    stopping: bool,
    error: Option<&str>,
    tokens: &ThemeTokens,
    on_event: QuestionCb<S>,
    on_custom_edit: EditLens<S>,
) -> El {
    let index = draft
        .filter(|d| d.item_id == request.item_id)
        .map_or(0, |d| d.index.min(request.questions.len().saturating_sub(1)));
    let question = &request.questions[index];
    let answer = draft.filter(|d| d.item_id == request.item_id).and_then(|d| d.answers.get(index));
    let selected = answer.map_or(&[][..], |a| a.selected.as_slice());
    let custom_text = if !custom_edit.text.is_empty() {
        custom_edit.text.as_str()
    } else {
        answer.map_or("", |a| a.text.as_str())
    };
    let (answered, disabled, last) = (
        !selected.is_empty() || !custom_text.trim().is_empty(),
        submitting || stopping,
        index + 1 >= request.questions.len(),
    );

    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0).child(txt(&question.question, 13.5, 500.0, tokens.ink)))
        .children(question.multi_select.then(|| txt("可多选", FONT_SIZE_META, 400.0, tokens.ink_faint)));

    let mut options_col = col().w_full().gap(3.0);
    for (at, opt) in question.options.iter().enumerate() {
        let checked = selected.iter().any(|s| s == &opt.label);
        let (item_id, opt_label, multi, cb) = (
            request.item_id.clone(),
            opt.label.clone(),
            question.multi_select,
            std::rc::Rc::clone(&on_event),
        );
        let mark_txt = if multi {
            if checked { "✓".to_owned() } else { String::new() }
        } else {
            format!("{}", at + 1)
        };
        let mark = el()
            .size(18.0, 18.0)
            .radius(5.0)
            .fill(if checked {
                tokens.accent
            } else {
                tokens.soft_fill_hover
            })
            .center()
            .child(txt(
                mark_txt,
                11.0,
                500.0,
                if checked {
                    tokens.ink_on_accent
                } else {
                    tokens.ink_soft
                },
            ));
        let label_row = row()
            .gap(6.0)
            .flex_wrap()
            .center_y()
            .child(txt(&opt.label, FONT_SIZE_BLOCK, 500.0, tokens.ink))
            .children(
                opt.description
                    .as_ref()
                    .filter(|d| !d.is_empty())
                    .map(|d| txt(d, FONT_SIZE_META, 400.0, tokens.ink_faint)),
            );
        options_col = options_col.child(
            row()
                .key(format!("q-opt-{item_key}-{index}-{at}"))
                .w_full()
                .px(8.0)
                .py(7.0)
                .gap(9.0)
                .radius(RADIUS_MD)
                .fill(if checked {
                    tokens.accent_soft
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if disabled {
                    Color::TRANSPARENT
                } else if checked {
                    tokens.accent_soft
                } else {
                    tokens.soft_fill
                })
                .press_fill(if disabled {
                    Color::TRANSPARENT
                } else {
                    tokens.soft_fill_hover
                })
                .press_scale(if disabled { 1.0 } else { 0.99 })
                .cursor(if disabled {
                    Cursor::Default
                } else {
                    Cursor::Pointer
                })
                .focusable(!disabled)
                .role(if multi { "checkbox" } else { "radio" })
                .label(&opt.label)
                .center_y()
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
                .child(mark)
                .child(el().grow(1.0).child(label_row)),
        );
    }

    let custom_row = row()
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(9.0)
        .radius(RADIUS_MD)
        .fill(if custom_text.trim().is_empty() {
            Color::TRANSPARENT
        } else {
            tokens.accent_soft
        })
        .border_sides([1.0, 0.0, 0.0, 0.0], tokens.line)
        .center_y()
        .child(el().size(18.0, 18.0).center().child(icons::pencil(11.0, tokens.ink_faint, 1.75)))
        .child({
            let (id_c, id_k, cb_c, cb_k, edit_c, edit_k) = (
                request.item_id.clone(),
                request.item_id.clone(),
                std::rc::Rc::clone(&on_event),
                std::rc::Rc::clone(&on_event),
                std::rc::Rc::clone(&on_custom_edit),
                std::rc::Rc::clone(&on_custom_edit),
            );
            text_input(custom_edit, TextStyle::new(12.5, 400.0).lh(18.5))
                .key(format!("q-custom-{item_key}-{index}"))
                .grow(1.0)
                .h(24.0)
                .label("自定义回答")
                .placeholder("或直接输入你的回答…", tokens.ink_faint)
                .color(tokens.ink)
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
                        && !ev.mods.shift
                        && !ev.mods.ctrl
                        && !ev.mods.alt
                        && edit_k(s).preedit().is_none()
                    {
                        cb_k(s, QuestionCardEvent::Submit { item_id: id_k.clone() });
                        return true;
                    }
                    if ev.key == rune::Key::Escape && index > 0 {
                        cb_k(s, QuestionCardEvent::Prev { item_id: id_k.clone() });
                        return true;
                    }
                    false
                })
        });

    let mut footer = row().w_full().gap(8.0).center_y();
    if request.questions.len() > 1 {
        let (id_p, id_n, cb_p, cb_n) = (
            request.item_id.clone(),
            request.item_id.clone(),
            std::rc::Rc::clone(&on_event),
            std::rc::Rc::clone(&on_event),
        );
        footer = footer.child(
            row()
                .gap(4.0)
                .center_y()
                .child(icon_btn(
                    format!("q-prev-{item_key}"),
                    24.0,
                    RADIUS_SM,
                    "上一题",
                    false,
                    icons::chevron_left(14.0, tokens.ink_faint, 1.75),
                    Rc::new(move |s: &mut S, _| {
                        if index > 0 && !disabled {
                            cb_p(s, QuestionCardEvent::Prev { item_id: id_p.clone() });
                        }
                    }),
                ))
                .child(txt(
                    format!("{} / {}", index + 1, request.questions.len()),
                    FONT_SIZE_META,
                    400.0,
                    tokens.ink_faint,
                ))
                .child(icon_btn(
                    format!("q-next-{item_key}"),
                    24.0,
                    RADIUS_SM,
                    "下一题",
                    false,
                    icons::chevron_right(14.0, tokens.ink_faint, 1.75),
                    Rc::new(move |s: &mut S, _| {
                        if !last && !disabled {
                            cb_n(s, QuestionCardEvent::Next { item_id: id_n.clone() });
                        }
                    }),
                )),
        );
    }
    let sub_lbl = if submitting {
        "提交中…"
    } else if last {
        "提交回答"
    } else {
        "继续"
    };
    footer = footer
        .child(el().grow(1.0))
        .child(q_action_btn(
            format!("q-skip-{item_key}"),
            10.0,
            Color::TRANSPARENT,
            tokens.ink_soft,
            "跳过",
            !disabled,
            std::rc::Rc::clone(&on_event),
            QuestionCardEvent::Skip {
                item_id: request.item_id.clone(),
                question_index: index,
            },
        ))
        .child(q_action_btn(
            format!("q-submit-{item_key}"),
            12.0,
            if answered && !disabled {
                tokens.accent
            } else {
                tokens.fill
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
        ));

    col()
        .key(item_key.to_owned())
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(12.0)
        .continuous_corners()
        .fill(tokens.card)
        .border_sides([0.75, 0.75, 0.75, 2.5], tokens.accent)
        .child(head)
        .child(options_col)
        .child(custom_row)
        .children(error.map(|m| txt(m, 12.0, 400.0, tokens.danger_ink)))
        .child(footer)
}
