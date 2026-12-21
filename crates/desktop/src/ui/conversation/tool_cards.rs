//! Reusable conversation cards: tool cards, command output, edit diffs, turn changes,
//! interactive question panel, todo checklist, disclosures, copy buttons, and attachments.
//!
//! Mirrors `ToolCard.tsx`, `CommandOutput.tsx`, `EditDiff.tsx`, `QuestionPanel.tsx`,
//! `TodoList.tsx`, `CopyButton.tsx`, `ExpandChevron.tsx`, `Disclosure.tsx`, and `Images.tsx`.
//! Bash output strips ANSI escapes via `plain_command_output` (per `docs/decisions.md`).

use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::{HistoryItem, ImageAttachment, ReadSource, ToolResult, ToolStatus};
use rune::{Cursor, El, Pixels, ScrollSpec, SurfaceFit, col, el, row};
use serde_json::Value;

use crate::icons;
use crate::state::activity::tool_display;
use crate::state::copy::{format_turn_duration, tool_status_text};
use crate::state::todos::parse_todos;
use crate::state::tool_catalog::{
    QuestionPromptItem, SpecialToolOutput, ToolSpec, first_line, get_tool_spec, parse_question_answers,
    parse_question_args, tool_argument, tool_summary, tool_tracks_live_tasks,
};
use crate::state::workspace::{display_path, workspace_relative_path};
use crate::theme::{FONT_SIZE_BLOCK, RADIUS_LG, RADIUS_SM, ThemeTokens};
use crate::ui::primitives::file_chip;

use super::cards::{
    DiffCopyCb, OpenImageCb, StrCb, command_output_view, diff_counts, expand_chevron, mono_txt,
    running_shimmer_text, step_tone_color, todo_list_view, tool_step_icon, txt,
};
use super::{ConvCtx, ConversationAction};

pub(super) fn tool_card_view<S: 'static>(
    item_key: &str,
    item: &HistoryItem,
    in_group: bool,
    hovered: bool,
    ctx: &ConvCtx<'_, S>,
) -> El {
    let HistoryItem::Tool { name, status, args, result, .. } = item else {
        return el();
    };
    let (status, result) = (*status, result.as_ref());
    let (cwd, user_home, tasks, expanded, time_sec, session_id, session_images, tokens) = (
        ctx.cwd,
        ctx.user_home,
        ctx.tasks,
        ctx.ui.expanded_keys.contains(item_key),
        ctx.ui.anim_time_sec,
        ctx.session_id,
        ctx.session_images,
        &ctx.theme.tokens,
    );
    let (kt, kh, sid_i, cb_t, cb_h, cb_cp, cb_cd, cb_img) = (
        item_key.to_owned(),
        item_key.to_owned(),
        session_id.to_owned(),
        std::rc::Rc::clone(ctx.cb),
        std::rc::Rc::clone(ctx.cb),
        std::rc::Rc::clone(ctx.cb),
        std::rc::Rc::clone(ctx.cb),
        std::rc::Rc::clone(ctx.cb),
    );
    let on_cp: StrCb<S> = Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k }));
    let on_cd: DiffCopyCb<S> = Rc::new(move |s: &mut S, k, t| {
        cb_cd(s, ConversationAction::CopyDiffText { key: k, text: t });
    });
    let on_img: OpenImageCb<S> = Rc::new(move |s: &mut S, image| {
        cb_img(s, ConversationAction::OpenImage { session_id: sid_i.clone(), image });
    });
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
        .on_press(move |s: &mut S| cb_t(s, ConversationAction::ToggleExpanded { key: kt.clone() }))
        .on_hover_change(move |s: &mut S, over, _| {
            cb_h(s, ConversationAction::HoverStep(over.then(|| kh.clone())));
        })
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
            ctx,
            &on_cp,
            &on_cd,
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
                &on_img,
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
            .animated_height_auto(expanded, crate::ui::motion::disclosure_anim())
            .child(body_el),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder dispatching tool output variants"
)]
pub(super) fn render_tool_output<S: 'static>(
    key_prefix: &str,
    spec: Option<ToolSpec>,
    status: ToolStatus,
    args: &Value,
    result: Option<&ToolResult>,
    file_path: Option<&str>,
    command: Option<&str>,
    duration: Option<&str>,
    ctx: &ConvCtx<'_, S>,
    on_copied: &StrCb<S>,
    on_copy_diff: &DiffCopyCb<S>,
) -> El {
    let (cwd, copied_key, tokens, syn_theme, cb) = (
        ctx.cwd,
        ctx.ui.copied_key.get().map(String::as_str),
        &ctx.theme.tokens,
        &ctx.theme.syntax_theme,
        ctx.cb,
    );
    let cb_f = std::rc::Rc::clone(cb);
    let cb_c = std::rc::Rc::clone(cb);
    let on_open_file = move |s: &mut S, path: String| cb_f(s, ConversationAction::OpenFile { path });
    let on_open_changes = move |s: &mut S, focus_path: Option<String>| {
        cb_c(s, ConversationAction::OpenChangedFiles { focus_path });
    };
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
        let on_copy_d = std::rc::Rc::clone(on_copy_diff);
        return crate::ui::file_panel::edit_diff_view(
            fp,
            raw_output,
            result.and_then(|r| r.diff_stats.as_ref()),
            false,
            true,
            copied_key == Some(copy_id.as_str()),
            tokens,
            syn_theme,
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

pub(super) fn render_question_answers(
    questions: &[QuestionPromptItem],
    output: &str,
    tokens: &ThemeTokens,
) -> El {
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

pub(super) fn render_numbered_lines(output: &str, source: &ReadSource, tokens: &ThemeTokens) -> El {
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

pub(super) fn tool_section(label: &'static str, body: &str, is_error: bool, tokens: &ThemeTokens) -> El {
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
        strip =
            strip.child(file_chip(path, 28.0, icons::file_text(13.5, tokens.ink_soft, 1.7), None, tokens));
    }
    Some(strip)
}

pub(super) fn attached_images_view<S: 'static>(
    images: &[ImageAttachment],
    session_id: &str,
    decoded: &BTreeMap<String, Pixels>,
    tokens: &ThemeTokens,
    on_open: &OpenImageCb<S>,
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
        let (img_c, cb) = (img.clone(), std::rc::Rc::clone(on_open));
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
