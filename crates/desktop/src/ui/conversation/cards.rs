//! Reusable conversation cards: tool cards, command output, edit diffs, turn changes,
//! interactive question panel, todo checklist, disclosures, copy buttons, and attachments.
//!
//! Mirrors `ToolCard.tsx`, `CommandOutput.tsx`, `EditDiff.tsx`, `QuestionPanel.tsx`,
//! `TodoList.tsx`, `CopyButton.tsx`, `ExpandChevron.tsx`, `Disclosure.tsx`, and `Images.tsx`.
//! Bash output strips ANSI escapes via `plain_command_output` (per `docs/decisions.md`).

use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::{ImageAttachment, ToolStatus, TurnStatus};
use rune::{Color, Cursor, El, Gradient, TextEdit, TextStyle, Tx, col, el, row, text};

use crate::icons;
use crate::state::activity::{ActivityIconKind, plain_command_output};
use crate::state::timeline::TurnFileEdit;
use crate::state::todos::{TodoItem, TodoStatus};
use crate::state::tool_catalog::ToolIconKind;
use crate::state::workspace::{normalize_path, split_path_name_dir, workspace_relative_path};
use crate::theme::{FONT_SIZE_BLOCK, RADIUS_LG, RADIUS_PILL, RADIUS_SM, ThemeTokens};

pub(super) type PressCb<S> = Rc<dyn Fn(&mut S)>;
pub(super) type StrCb<S> = Rc<dyn Fn(&mut S, String)>;
pub(super) type OptStrCb<S> = Rc<dyn Fn(&mut S, Option<String>)>;
pub(super) type TxCb<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
pub(super) type BoolCb<S> = Rc<dyn Fn(&mut S, bool)>;
pub(super) type DiffCopyCb<S> = Rc<dyn Fn(&mut S, String, String)>;
pub(super) type OpenImageCb<S> = Rc<dyn Fn(&mut S, ImageAttachment)>;
pub(super) type EditLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut TextEdit>;
use super::question::QuestionCardEvent;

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
    on_press: TxCb<S>,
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
        .rotate_motion(crate::ui::motion::smooth_anim())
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

pub(super) fn ease_in_out_cos(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    0.5 - 0.5 * (u * std::f32::consts::PI).cos()
}

/// Computes `(opacity, scale)` for a typing dot matching `conversation.css:113-116`.
pub(super) fn typing_breathe_frame(time_sec: f32, delay_sec: f32) -> (f32, f32) {
    let phase = (time_sec - delay_sec).rem_euclid(1.25) / 1.25;
    if phase < 0.4 {
        let u = crate::ui::motion::ease_css_in_out(f64::from(phase / 0.4));
        (0.26 + 0.62 * u, 0.86 + 0.14 * u)
    } else if phase < 0.8 {
        let u = crate::ui::motion::ease_css_in_out(f64::from((phase - 0.4) / 0.4));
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
    let (ck, cb) = (key.clone(), std::rc::Rc::clone(on_copied));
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

pub(super) fn command_output_view<S: 'static>(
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

pub(super) struct SummarizedTurnFile {
    raw_path: String,
    rel_path: String,
    in_workspace: bool,
    name: String,
    dir: String,
    added: u32,
    deleted: u32,
    created: bool,
}

pub(super) fn summarize_turn_files(edits: &[TurnFileEdit], cwd: &str) -> Vec<SummarizedTurnFile> {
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

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder for turn changes summary card"
)]
pub(super) fn turn_changes_card<S: 'static>(
    item_key: &str,
    edits: &[TurnFileEdit],
    cwd: &str,
    expanded: bool,
    has_git_changes: bool,
    changes_visible: bool,
    tokens: &ThemeTokens,
    on_toggle: PressCb<S>,
    on_open_changes: &OptStrCb<S>,
    on_open_file: &StrCb<S>,
) -> Option<El> {
    let files = summarize_turn_files(edits, cwd);
    if files.is_empty() {
        return None;
    }
    let (added, deleted): (u32, u32) =
        (files.iter().map(|f| f.added).sum(), files.iter().map(|f| f.deleted).sum());
    let on_review = std::rc::Rc::clone(on_open_changes);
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
            std::rc::Rc::clone(on_open_changes),
            std::rc::Rc::clone(on_open_file),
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
                .animated_height_auto(expanded, crate::ui::motion::smooth_anim())
                .child(list),
        );
    Some(card)
}

pub(super) fn todo_list_view(todos: &[TodoItem], tokens: &ThemeTokens) -> El {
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
