//! Reusable conversation cards: tool cards, command output, edit diffs, turn changes,
//! interactive question panel, todo checklist, disclosures, copy buttons, and attachments.
//!
//! Mirrors `ToolCard.tsx`, `CommandOutput.tsx`, `EditDiff.tsx`, `QuestionPanel.tsx`,
//! `TodoList.tsx`, `CopyButton.tsx`, `ExpandChevron.tsx`, `Disclosure.tsx`, and `Images.tsx`.
//! Bash output strips ANSI escapes via `plain_command_output` (per `docs/decisions.md`).

use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::{
    ImageAttachment, PendingQuestion, ReadSource, ToolResult, ToolStatus, TurnStatus, VisibleBackgroundTask,
};
use rune::{
    Color, Cursor, El, Gradient, Pixels, ScrollSpec, SurfaceFit, TextEdit, TextStyle, Tx, col, el, row, text,
    text_input,
};
use rune_kit::Kit;
use serde_json::Value;

use crate::icons;
use crate::state::QuestionDraft;
use crate::state::activity::{ActivityIconKind, plain_command_output, tool_display};
use crate::state::copy::{format_turn_duration, tool_status_text};
use crate::state::timeline::TurnFileEdit;
use crate::state::todos::{TodoItem, TodoStatus, parse_todos};
use crate::state::tool_catalog::{
    QuestionPromptItem, SpecialToolOutput, ToolIconKind, ToolSpec, first_line, get_tool_spec,
    parse_question_answers, parse_question_args, tool_argument, tool_summary, tool_tracks_live_tasks,
};
use crate::state::workspace::{
    display_path, normalize_path, path_base_name, split_path_name_dir, workspace_relative_path,
};
use crate::theme::{
    FONT_SIZE_BLOCK, FONT_SIZE_META, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM, ThemeTokens,
};

pub(super) type PressCb<S> = Rc<dyn Fn(&mut S)>;
pub(super) type StrCb<S> = Rc<dyn Fn(&mut S, String)>;
pub(super) type OptStrCb<S> = Rc<dyn Fn(&mut S, Option<String>)>;
pub(super) type EditLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut TextEdit>;
pub(super) type QuestionCb<S> = Rc<dyn Fn(&mut S, QuestionCardEvent)>;

pub(super) fn txt(content: impl Into<String>, size: f32, weight: f32, color: Color) -> El {
    text(content.into()).font(TextStyle::new(size, weight)).color(color)
}

pub(super) fn mono_txt(content: impl Into<String>, size: f32, lh: f32, color: Color) -> El {
    text(content.into()).font(TextStyle::new(size, 400.0).mono().lh(lh)).color(color)
}

pub(super) fn icon_btn<S: 'static>(
    key: String,
    size: f32,
    radius: f32,
    label: &'static str,
    keep_sel: bool,
    icon_el: El,
    on_press: Rc<dyn Fn(&mut S, &mut Tx)>,
) -> El {
    let b = el()
        .key(key)
        .size(size, size)
        .radius(radius)
        .hover_fill(Color::srgba_u8(128, 128, 128, 28))
        .press_fill(Color::srgba_u8(128, 128, 128, 48))
        .press_scale(0.94)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .center()
        .on_press(move |s: &mut S, tx: &mut Tx| on_press(s, tx))
        .child(icon_el);
    if keep_sel { b.keeps_text_selection() } else { b }
}

pub(super) fn expand_chevron(expanded: bool, size: f32, color: Color) -> El {
    el().size(size, size)
        .center()
        .rotate(if expanded {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
        .rotate_motion(super::motion::smooth_anim())
        .child(icons::chevron_right(size, color, 1.75))
}

pub(super) fn step_tone_color(status: ToolStatus, tokens: &ThemeTokens) -> Color {
    match status {
        ToolStatus::Completed => tokens.step_done,
        ToolStatus::Running => tokens.step_faint,
        ToolStatus::Failed => tokens.danger_ink,
        ToolStatus::Pending | ToolStatus::Interrupted => tokens.step_faint,
    }
}

pub(super) fn turn_tone_color(status: TurnStatus, tokens: &ThemeTokens) -> Color {
    match status {
        TurnStatus::Completed => tokens.step_done,
        TurnStatus::Running => tokens.step_faint,
        TurnStatus::Failed => tokens.danger_ink,
        TurnStatus::Stopped | TurnStatus::Interrupted => tokens.step_faint,
    }
}

fn ease_in_out_cos(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    0.5 - 0.5 * (u * std::f32::consts::PI).cos()
}

/// Computes `(opacity, scale)` for a typing dot matching `conversation.css:113-116`.
pub(super) fn typing_breathe_frame(time_sec: f32, delay_sec: f32) -> (f32, f32) {
    let phase = (time_sec - delay_sec).rem_euclid(1.25) / 1.25;
    if phase < 0.4 {
        let u = super::motion::ease_css_in_out(f64::from(phase / 0.4));
        (0.26 + 0.62 * u, 0.86 + 0.14 * u)
    } else if phase < 0.8 {
        let u = super::motion::ease_css_in_out(f64::from((phase - 0.4) / 0.4));
        (0.88 - 0.62 * u, 1.0 - 0.14 * u)
    } else {
        (0.26, 0.86)
    }
}

/// Applies the 1.55s grey gleaming shimmer sweep matching `conversation.css:83` when `running`.
pub(super) fn running_shimmer_text(el: El, running: bool, tokens: &ThemeTokens, time_sec: f32) -> El {
    if !running {
        return el;
    }
    let p = ease_in_out_cos(time_sec.rem_euclid(1.55) / 1.55);
    let center = 1.25 - 1.5 * p;
    let half = 0.22;
    let s0 = (center - half).clamp(0.0, 1.0);
    let sc = center.clamp(0.0, 1.0);
    let s1 = (center + half).clamp(0.0, 1.0);
    let base = tokens.step_faint;
    let gleam = tokens.step_gleam;
    el.text_gradient(Gradient::linear_deg(
        90.0,
        [(0.0, base), (s0, base), (sc, gleam), (s1, base), (1.0, base)],
    ))
}

pub(super) fn activity_group_icon(kind: ActivityIconKind, size: f32, color: Color) -> El {
    match kind {
        ActivityIconKind::Terminal => icons::terminal(size, color, 1.65),
        ActivityIconKind::File => icons::file_text(size, color, 1.65),
        ActivityIconKind::Edit => icons::file_pen_line(size, color, 1.65),
        ActivityIconKind::Search => icons::globe(size, color, 1.65),
        ActivityIconKind::Question => icons::help_circle(size, color, 1.65),
        ActivityIconKind::Thinking => icons::brain(size, color, 1.65),
        ActivityIconKind::Steps => icons::layers(size, color, 1.65),
    }
}

pub(super) fn tool_step_icon(icon: Option<ToolIconKind>, size: f32, color: Color) -> El {
    match icon {
        Some(ToolIconKind::Terminal) => icons::terminal(size, color, 1.65),
        Some(ToolIconKind::File) => icons::file_text(size, color, 1.65),
        Some(ToolIconKind::Edit) => icons::file_pen_line(size, color, 1.65),
        Some(ToolIconKind::Search) => icons::search(size, color, 1.65),
        Some(ToolIconKind::Web) => icons::globe(size, color, 1.65),
        Some(ToolIconKind::Skill) => icons::sparkles(size, color, 1.65),
        Some(ToolIconKind::Todo) => icons::list_checks(size, color, 1.65),
        Some(ToolIconKind::Mcp) => icons::plug(size, color, 1.65),
        Some(ToolIconKind::Question) => icons::help_circle(size, color, 1.65),
        None => icons::wrench(size, color, 1.65),
    }
}

pub(super) fn typing_indicator(tokens: &ThemeTokens, time_sec: f32, reduced_motion: bool) -> El {
    let dot = |delay: f32| {
        let (opacity, scale) = if reduced_motion {
            (0.55, 1.0)
        } else {
            typing_breathe_frame(time_sec, delay)
        };
        el().size(5.0, 5.0)
            .radius(RADIUS_PILL)
            .fill(tokens.ink_faint)
            .scale(scale)
            .opacity(opacity)
    };
    let dots = row()
        .key("typing-indicator")
        .role("status")
        .label("正在等待回复")
        .h(24.0)
        .px(2.0)
        .gap(5.0)
        .center_y()
        .child(dot(0.0))
        .child(dot(0.18))
        .child(dot(0.36));
    row().w_full().min_h(27.0).px(8.0).py(4.0).center_y().child(dots)
}

pub(super) fn copy_button<S: 'static>(
    key: String,
    payload: String,
    label: &'static str,
    copied: bool,
    tokens: &ThemeTokens,
    on_copied: &StrCb<S>,
) -> El {
    let (ck, cb) = (key.clone(), on_copied.clone());
    let ic = if copied {
        icons::check(13.5, tokens.positive, 2.0)
    } else {
        icons::copy(13.5, tokens.ink_faint, 1.75)
    };
    icon_btn(
        key,
        24.0,
        RADIUS_SM,
        if copied { "已复制" } else { label },
        true,
        ic,
        Rc::new(move |s: &mut S, tx| {
            tx.copy(payload.clone());
            cb(s, ck.clone());
        }),
    )
}

pub(super) fn diff_counts(added: u32, deleted: u32, show_zero: bool, tokens: &ThemeTokens) -> Option<El> {
    if !show_zero && added == 0 && deleted == 0 {
        return None;
    }
    let mut r = row().gap(5.0).center_y();
    if show_zero || added > 0 {
        r = r.child(txt(format!("+{added}"), 12.5, 500.0, tokens.diff_added_ink));
    }
    if show_zero || deleted > 0 {
        r = r.child(txt(format!("-{deleted}"), 12.5, 500.0, tokens.diff_deleted_ink));
    }
    Some(r)
}

fn command_output_view<S: 'static>(
    key_prefix: &str,
    command: &str,
    output: &str,
    duration: Option<&str>,
    copied_key: Option<&str>,
    tokens: &ThemeTokens,
    on_copied: &StrCb<S>,
) -> El {
    let plain = plain_command_output(output);
    let payload = if plain.is_empty() {
        command.to_owned()
    } else {
        format!("{command}\n\n{plain}")
    };
    let copy_id = format!("copy-cmd-{key_prefix}");
    let head = row()
        .w_full()
        .pl(14.0)
        .pr(8.0)
        .py(8.0)
        .gap(8.0)
        .border_sides(
            if plain.is_empty() {
                [0.0; 4]
            } else {
                [0.0, 0.0, 1.0, 0.0]
            },
            tokens.line,
        )
        .child(mono_txt("$", 12.5, 19.5, tokens.ink_faint).shrink_by(0.0))
        .child(
            col().grow(1.0).min_w(0.0).child(
                mono_txt(command, 12.5, 19.5, tokens.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        )
        .children(duration.map(|d| txt(d, 11.5, 400.0, tokens.ink_faint).shrink_by(0.0)))
        .child(copy_button(
            copy_id.clone(),
            payload,
            "复制命令与输出",
            copied_key == Some(copy_id.as_str()),
            tokens,
            on_copied,
        ));
    let mut body = col().w_full().min_w(0.0).child(head);
    if !plain.is_empty() {
        body = body.child(
            col().w_full().min_w(0.0).px(14.0).py(10.0).child(
                mono_txt(plain, 12.5, 19.5, tokens.ink_soft)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        );
    }
    body
}

struct SummarizedTurnFile {
    raw_path: String,
    rel_path: String,
    in_workspace: bool,
    name: String,
    dir: String,
    added: u32,
    deleted: u32,
    created: bool,
}

fn summarize_turn_files(edits: &[TurnFileEdit], cwd: &str) -> Vec<SummarizedTurnFile> {
    let mut by_key: BTreeMap<String, SummarizedTurnFile> = BTreeMap::new();
    for edit in edits {
        let rel = workspace_relative_path(&edit.path, cwd);
        let in_workspace = rel.is_some();
        let rel_path = rel.unwrap_or_else(|| normalize_path(&edit.path));
        let key = rel_path.to_lowercase();
        if let Some(existing) = by_key.get_mut(&key) {
            existing.added += edit.added;
            existing.deleted += edit.deleted;
        } else {
            let (name, dir) = split_path_name_dir(&rel_path);
            by_key.insert(
                key,
                SummarizedTurnFile {
                    raw_path: edit.path.clone(),
                    rel_path,
                    in_workspace,
                    name,
                    dir,
                    added: edit.added,
                    deleted: edit.deleted,
                    created: edit.created,
                },
            );
        }
    }
    by_key.into_values().collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn turn_changes_card<S: 'static>(
    item_key: &str,
    edits: &[TurnFileEdit],
    cwd: &str,
    expanded: bool,
    has_git_changes: bool,
    changes_visible: bool,
    tokens: &ThemeTokens,
    on_toggle: PressCb<S>,
    on_open_changes: OptStrCb<S>,
    on_open_file: StrCb<S>,
) -> Option<El> {
    let files = summarize_turn_files(edits, cwd);
    if files.is_empty() {
        return None;
    }
    let (added, deleted): (u32, u32) =
        (files.iter().map(|f| f.added).sum(), files.iter().map(|f| f.deleted).sum());
    let on_review = on_open_changes.clone();
    let mut head = row().w_full().h(34.0).px(12.0).gap(8.0).center_y().child(
        row()
            .key(format!("turn-changes-toggle-{item_key}"))
            .grow(1.0)
            .h(28.0)
            .gap(8.0)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(format!("本轮改动 {} 个文件", files.len()))
            .center_y()
            .on_press(move |s: &mut S| on_toggle(s))
            .child(txt(format!("本轮改动 {} 个文件", files.len()), FONT_SIZE_BLOCK, 500.0, tokens.ink))
            .children(diff_counts(added, deleted, false, tokens))
            .child(expand_chevron(expanded, 13.0, tokens.ink_faint)),
    );
    if has_git_changes && !changes_visible {
        head = head.child(
            el().key(format!("turn-changes-review-{item_key}"))
                .h(24.0)
                .px(8.0)
                .radius(RADIUS_SM)
                .hover_fill(tokens.soft_fill)
                .press_fill(tokens.soft_fill_hover)
                .press_scale(0.97)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("查看改动")
                .center()
                .on_press(move |s: &mut S| on_review(s, None))
                .child(txt("查看改动", 12.0, 500.0, tokens.ink_soft)),
        );
    }
    let mut list = col().w_full().py(4.0).fill(tokens.canvas).border_sides([1.0, 0.0, 0.0, 0.0], tokens.line);
    for file in files {
        let (open_c, open_f, focus, raw) = (
            on_open_changes.clone(),
            on_open_file.clone(),
            file.in_workspace.then(|| file.rel_path.clone()),
            file.raw_path,
        );
        let stats = diff_counts(file.added, file.deleted, false, tokens).or_else(|| {
            Some(txt(
                if file.created { "新增" } else { "修改" },
                11.5,
                500.0,
                if file.created {
                    tokens.diff_added_ink
                } else {
                    tokens.ink_faint
                },
            ))
        });
        list = list.child(
            row()
                .w_full()
                .h(30.0)
                .px(12.0)
                .gap(8.0)
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .center_y()
                .on_press(move |s: &mut S| match focus.as_ref() {
                    Some(rel) => open_c(s, Some(rel.clone())),
                    None => open_f(s, raw.clone()),
                })
                .child(
                    row()
                        .grow(1.0)
                        .center_y()
                        .children(
                            (!file.dir.is_empty())
                                .then(|| txt(format!("{}/", file.dir), 12.5, 400.0, tokens.ink_faint)),
                        )
                        .child(txt(file.name, 12.5, 500.0, tokens.ink)),
                )
                .children(stats),
        );
    }
    let card = col()
        .key(item_key.to_owned())
        .w_full()
        .radius(RADIUS_LG)
        .continuous_corners()
        .clip_rounded(RADIUS_LG)
        .fill(tokens.fill_subtle)
        .border(0.75, tokens.line)
        .child(head)
        .child(
            el().key(format!("turn-changes-list-{item_key}"))
                .w_full()
                .animated_height_auto(expanded, super::motion::smooth_anim())
                .child(list),
        );
    Some(card)
}

fn todo_list_view(todos: &[TodoItem], tokens: &ThemeTokens) -> El {
    if todos.is_empty() {
        return el().px(14.0).py(10.0).child(txt("暂无待办", FONT_SIZE_BLOCK, 400.0, tokens.ink_faint));
    }
    let mut list = col().w_full().px(12.0).py(8.0).gap(4.0);
    for item in todos {
        let (ic, clr) = match item.status {
            TodoStatus::Completed => (icons::step_check_icon(14.0, tokens.positive), tokens.ink_soft),
            TodoStatus::InProgress => (icons::loader_circle(13.5, tokens.accent, 1.8), tokens.ink),
            TodoStatus::Pending => (icons::circle(13.0, tokens.ink_faint, 1.6), tokens.ink),
        };
        list = list.child(row().w_full().gap(8.0).center_y().child(ic).child(txt(
            &item.content,
            FONT_SIZE_BLOCK,
            400.0,
            clr,
        )));
    }
    list
}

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

fn q_action_btn<S: 'static>(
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

#[allow(clippy::too_many_arguments)]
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
        let (item_id, opt_label, multi, cb) =
            (request.item_id.clone(), opt.label.clone(), question.multi_select, on_event.clone());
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
                on_event.clone(),
                on_event.clone(),
                on_custom_edit.clone(),
                on_custom_edit.clone(),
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
        let (id_p, id_n, cb_p, cb_n) =
            (request.item_id.clone(), request.item_id.clone(), on_event.clone(), on_event.clone());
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
            on_event.clone(),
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

#[allow(clippy::too_many_arguments)]
pub(super) fn tool_card_view<S: 'static>(
    item_key: &str,
    name: &str,
    status: ToolStatus,
    args: &Value,
    result: Option<&ToolResult>,
    cwd: &str,
    user_home: Option<&str>,
    tasks: &[VisibleBackgroundTask],
    expanded: bool,
    in_group: bool,
    hovered: bool,
    time_sec: f32,
    copied_key: Option<&str>,
    session_id: &str,
    session_images: &BTreeMap<String, Pixels>,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_toggle: PressCb<S>,
    on_hover: Rc<dyn Fn(&mut S, bool)>,
    on_open_file: StrCb<S>,
    on_open_changes: OptStrCb<S>,
    on_copied: StrCb<S>,
    on_copy_diff: Rc<dyn Fn(&mut S, String, String)>,
    on_open_image: Rc<dyn Fn(&mut S, ImageAttachment)>,
) -> El {
    let spec = get_tool_spec(name);
    let tracks_live = tool_tracks_live_tasks(name);
    let is_task_action = tracks_live
        && args
            .as_object()
            .and_then(|o| o.get("task_action"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false) && v.as_str() != Some(""));
    let shown = tool_display(
        name,
        status,
        args,
        result,
        if tracks_live && !is_task_action {
            tasks
        } else {
            &[]
        },
    );
    let argument = tool_argument(name, args);
    let file_path = spec
        .is_some_and(|s| s.file_arg)
        .then_some(argument.as_deref())
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let title = spec.and_then(|s| s.title).unwrap_or(name);
    let summary = file_path.map_or_else(
        || {
            tool_summary(name, args)
                .or_else(|| argument.as_deref().map(first_line))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| result.map_or_else(String::new, |r| first_line(&r.output)))
        },
        |fp| display_path(fp, cwd, user_home),
    );
    let duration = shown
        .result
        .as_ref()
        .and_then(|r| r.duration_ms)
        .filter(|&ms| ms >= 1_000)
        .map(format_turn_duration);
    let is_bash = spec.is_some_and(|s| s.special_output == Some(SpecialToolOutput::Command))
        && !is_task_action
        && argument.is_some();
    let inline_diff = spec
        .is_some_and(|s| s.diff_output)
        .then_some(shown.result.as_ref())
        .flatten()
        .filter(|r| shown.status == ToolStatus::Completed && !r.is_error)
        .and_then(|r| r.diff_stats);

    let is_running = shown.status == ToolStatus::Running;
    let toggle = row()
        .key(format!("tool-toggle-{item_key}"))
        .w_fit()
        .max_w_full()
        .min_w(0.0)
        .min_h(26.0)
        .px(6.0)
        .py(2.0)
        .gap(8.0)
        .radius(RADIUS_SM)
        .hover_fill(tokens.soft_fill)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(format!("{title}，{}", tool_status_text(shown.status)))
        .center_y()
        .on_press(move |s: &mut S| on_toggle(s))
        .on_hover_change(move |s: &mut S, over, _| on_hover(s, over))
        .child(el().shrink_by(0.0).child(tool_step_icon(spec.map(|s| s.icon), 13.0, tokens.step_faint)))
        .child(
            running_shimmer_text(
                txt(title, tokens.block_font_size, 400.0, step_tone_color(shown.status, tokens)),
                is_running,
                tokens,
                time_sec,
            )
            .shrink_by(0.0),
        )
        .children(
            (!summary.is_empty())
                .then(|| txt(summary, tokens.block_font_size, 400.0, tokens.step_faint).truncate()),
        )
        .children(
            inline_diff
                .and_then(|d| diff_counts(d.added, d.deleted, false, tokens).map(|c| c.shrink_by(0.0))),
        )
        .child(
            el().shrink_by(0.0)
                .opacity(if !in_group || expanded || hovered {
                    0.85
                } else {
                    0.0
                })
                .child(expand_chevron(expanded, 12.5, tokens.step_faint)),
        );

    let is_diff =
        spec.is_some_and(|s| s.diff_output) && file_path.is_some() && shown.status == ToolStatus::Completed;
    let body_el = if expanded {
        let mut body = col()
            .w_full()
            .min_w(0.0)
            .radius(RADIUS_LG)
            .continuous_corners()
            .fill(tokens.card)
            .border(0.75, tokens.line_strong)
            .clip_rounded(RADIUS_LG);
        if let Some(dur) = duration.as_deref().filter(|_| !is_bash && !is_diff) {
            body = body.child(row().w_full().px(14.0).pt(6.0).child(el().grow(1.0)).child(txt(
                format!("耗时 {dur}"),
                11.5,
                400.0,
                tokens.ink_faint,
            )));
        }
        let output_el = render_tool_output(
            item_key,
            spec,
            shown.status,
            args,
            shown.result.as_ref(),
            file_path,
            is_bash.then_some(argument.as_deref()).flatten(),
            duration.as_deref(),
            cwd,
            copied_key,
            tokens,
            kit,
            on_open_file,
            on_open_changes,
            &on_copied,
            &on_copy_diff,
        );
        body = body.child(if is_diff {
            output_el
        } else {
            col()
                .w_full()
                .min_w(0.0)
                .max_h(260.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(output_el)
        });
        if let Some(images) = result.map(|r| r.images.as_slice()).filter(|i| !i.is_empty()) {
            body = body.child(el().px(14.0).pb(10.0).child(attached_images_view(
                images,
                session_id,
                session_images,
                tokens,
                on_open_image,
            )));
        }
        body
    } else {
        el()
    };
    col().key(item_key.to_owned()).w_full().min_w(0.0).gap(4.0).child(toggle).child(
        col()
            .key(format!("tool-body-{item_key}"))
            .w_full()
            .min_w(0.0)
            .animated_height_auto(expanded, super::motion::disclosure_anim())
            .child(body_el),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_tool_output<S: 'static>(
    key_prefix: &str,
    spec: Option<ToolSpec>,
    status: ToolStatus,
    args: &Value,
    result: Option<&ToolResult>,
    file_path: Option<&str>,
    command: Option<&str>,
    duration: Option<&str>,
    cwd: &str,
    copied_key: Option<&str>,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_open_file: StrCb<S>,
    on_open_changes: OptStrCb<S>,
    on_copied: &StrCb<S>,
    on_copy_diff: &Rc<dyn Fn(&mut S, String, String)>,
) -> El {
    if spec.is_some_and(|s| s.special_output == Some(SpecialToolOutput::Question))
        && status == ToolStatus::Completed
        && let Some(res) = result
    {
        return render_question_answers(&parse_question_args(args), &res.output, tokens);
    }
    if spec.is_some_and(|s| s.special_output == Some(SpecialToolOutput::Todo))
        && status != ToolStatus::Failed
        && let Some(todos) = parse_todos(args)
    {
        return todo_list_view(&todos, tokens);
    }
    let raw_output = result.map_or("", |r| r.output.as_str());
    if let Some(cmd) = command {
        return command_output_view(key_prefix, cmd, raw_output, duration, copied_key, tokens, on_copied);
    }
    if spec.is_some_and(|s| s.diff_output)
        && let Some(fp) = file_path
        && status == ToolStatus::Completed
    {
        let (rel, raw_fp) = (workspace_relative_path(fp, cwd), fp.to_owned());
        let copy_id = format!("copy-diff-{key_prefix}");
        let on_copy_d = on_copy_diff.clone();
        return super::file_panel::edit_diff_view(
            fp,
            raw_output,
            result.and_then(|r| r.diff_stats.as_ref()),
            false,
            true,
            copied_key == Some(copy_id.as_str()),
            tokens,
            kit,
            Some(move |s: &mut S| match rel.as_ref() {
                Some(r) => on_open_changes(s, Some(r.clone())),
                None => on_open_file(s, raw_fp.clone()),
            }),
            Some(move |s: &mut S, text: String| on_copy_d(s, copy_id.clone(), text)),
        );
    }
    if let Some(fp) = file_path
        && status != ToolStatus::Failed
        && (!raw_output.is_empty()
            || result.and_then(|r| r.read_source.as_ref()).is_some_and(|rs| rs.line_count > 0))
    {
        let (raw_fp, openable) = (fp.to_owned(), spec.is_some_and(|s| s.openable_file));
        let head = row().w_full().px(14.0).pt(8.0).pb(2.0).child(
            el().cursor(if openable {
                Cursor::Pointer
            } else {
                Cursor::Default
            })
            .on_press(move |s: &mut S| {
                if openable {
                    on_open_file(s, raw_fp.clone());
                }
            })
            .child(txt(fp, 12.0, 500.0, tokens.ink_soft)),
        );
        let body = result.and_then(|r| r.read_source.as_ref()).map_or_else(
            || {
                el().px(14.0)
                    .pb(10.0)
                    .child(mono_txt(raw_output, 12.0, 18.5, tokens.ink_soft).selectable(true))
            },
            |rs| render_numbered_lines(raw_output, rs, tokens),
        );
        return col().w_full().gap(2.0).child(head).child(body);
    }
    let params = serde_json::to_string_pretty(args).unwrap_or_default();
    let mut section = col().w_full();
    if !params.is_empty() && params != "{}" {
        section = section.child(tool_section("参数", &params, false, tokens));
    }
    if !raw_output.is_empty() {
        section = section.child(tool_section(
            if status == ToolStatus::Failed {
                "错误"
            } else {
                "输出"
            },
            raw_output,
            status == ToolStatus::Failed,
            tokens,
        ));
    }
    section
}

fn render_question_answers(questions: &[QuestionPromptItem], output: &str, tokens: &ThemeTokens) -> El {
    let Some(answers) = parse_question_answers(output) else {
        return el().px(14.0).py(10.0).child(mono_txt(output, 12.0, 18.0, tokens.ink_soft));
    };
    let mut list = col().w_full();
    for (idx, answer) in answers.iter().enumerate() {
        let title = questions
            .iter()
            .find(|q| q.id == answer.id)
            .map_or(answer.id.as_str(), |q| q.question.as_str());
        let reply = if answer.skipped {
            "跳过".to_owned()
        } else {
            let mut parts = answer.selected.clone();
            if !answer.text.trim().is_empty() {
                parts.push(answer.text.trim().to_owned());
            }
            parts.join("、")
        };
        list = list.child(
            col()
                .w_full()
                .px(14.0)
                .py(7.0)
                .gap(2.0)
                .border_sides(if idx == 0 { [0.0; 4] } else { [1.0, 0.0, 0.0, 0.0] }, tokens.line)
                .child(txt(title, 12.0, 400.0, tokens.ink_soft))
                .child(txt(reply, FONT_SIZE_BLOCK, 400.0, tokens.ink)),
        );
    }
    list
}

fn render_numbered_lines(output: &str, source: &ReadSource, tokens: &ThemeTokens) -> El {
    let mut lines = col().w_full().px(14.0).pb(10.0).gap(1.0);
    for (idx, line) in output.lines().enumerate() {
        let num = (idx as u64).checked_add(source.start_line).filter(|_| (idx as u64) < source.line_count);
        lines = lines.child(
            row()
                .w_full()
                .gap(10.0)
                .child(el().w(36.0).child(mono_txt(
                    num.map_or_else(String::new, |n| n.to_string()),
                    12.0,
                    18.5,
                    tokens.ink_faint,
                )))
                .child(
                    el().grow(1.0).child(
                        mono_txt(if line.is_empty() { " " } else { line }, 12.0, 18.5, tokens.ink_soft)
                            .selectable(true),
                    ),
                ),
        );
    }
    lines
}

fn tool_section(label: &'static str, body: &str, is_error: bool, tokens: &ThemeTokens) -> El {
    col()
        .w_full()
        .px(14.0)
        .py(8.0)
        .gap(3.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], tokens.line)
        .child(txt(label, 11.5, 500.0, tokens.ink_faint))
        .child(
            mono_txt(
                body,
                12.5,
                19.0,
                if is_error {
                    tokens.danger_ink
                } else {
                    tokens.ink_soft
                },
            )
            .selectable(true),
        )
}

pub(super) fn file_chips_view(files: &[String], tokens: &ThemeTokens) -> Option<El> {
    if files.is_empty() {
        return None;
    }
    let mut strip = row().gap(6.0).flex_wrap().center_y();
    for path in files {
        strip = strip.child(
            row()
                .h(28.0)
                .px(10.0)
                .gap(6.0)
                .radius(12.0)
                .fill(tokens.fill)
                .center_y()
                .child(icons::file_text(13.5, tokens.ink_soft, 1.7))
                .child(txt(path_base_name(path), FONT_SIZE_BLOCK, 400.0, tokens.ink)),
        );
    }
    Some(strip)
}

pub(super) fn attached_images_view<S: 'static>(
    images: &[ImageAttachment],
    session_id: &str,
    decoded: &BTreeMap<String, Pixels>,
    tokens: &ThemeTokens,
    on_open: Rc<dyn Fn(&mut S, ImageAttachment)>,
) -> El {
    let mut strip = row().gap(6.0).flex_wrap();
    for img in images {
        let key = format!("{session_id}\0{}", img.id);
        let box_el = col()
            .size(150.0, 110.0)
            .radius(14.0)
            .continuous_corners()
            .clip_rounded(14.0)
            .fill(tokens.canvas)
            .border(0.75, tokens.line);
        let card = if let Some(px) = decoded.get(&key) {
            box_el.pixels_fit(px, SurfaceFit::Fill)
        } else {
            box_el
                .center()
                .gap(4.0)
                .child(icons::file_text(18.0, tokens.ink_faint, 1.6))
                .child(txt(&img.name, 11.5, 400.0, tokens.ink_faint).truncate())
                .child(txt(format!("{}×{}", img.width, img.height), 10.5, 400.0, tokens.ink_faint))
        };
        let (img_c, cb) = (img.clone(), on_open.clone());
        strip = strip.child(
            card.role("button")
                .label(format!("查看大图：{}", img.name))
                .cursor(Cursor::Pointer)
                .hover_scale(1.015)
                .press_scale(0.98)
                .on_press(move |s: &mut S| cb(s, img_c.clone())),
        );
    }
    strip
}

#[cfg(test)]
mod tests {
    use super::typing_breathe_frame;

    #[test]
    fn typing_breathe_frame_matches_keyframes_and_staggers() {
        let (a0, s0) = typing_breathe_frame(0.0, 0.0);
        assert!((a0 - 0.26).abs() < 1e-3);
        assert!((s0 - 0.86).abs() < 1e-3);
        let (ap, sp) = typing_breathe_frame(0.5, 0.0);
        assert!((ap - 0.88).abs() < 1e-3);
        assert!((sp - 1.0).abs() < 1e-3);
        let (a_rest, s_rest) = typing_breathe_frame(1.1, 0.0);
        assert!((a_rest - 0.26).abs() < 1e-3);
        assert!((s_rest - 0.86).abs() < 1e-3);
        let (d0, _) = typing_breathe_frame(0.35, 0.0);
        let (d1, _) = typing_breathe_frame(0.35, 0.18);
        let (d2, _) = typing_breathe_frame(0.35, 0.36);
        assert!((d0 - d1).abs() > 0.05 && (d1 - d2).abs() > 0.05);
    }
}
