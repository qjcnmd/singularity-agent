//! Reusable conversation cards: tool cards, command output, edit diffs, turn changes,
//! interactive question panel, todo checklist, disclosures, copy buttons, and attachments.
//!
//! Mirrors `ToolCard.tsx`, `CommandOutput.tsx`, `EditDiff.tsx`, `QuestionPanel.tsx`,
//! `TodoList.tsx`, `CopyButton.tsx`, `ExpandChevron.tsx`, `Disclosure.tsx`, and `Images.tsx`.
//! Bash output strips ANSI escapes via `plain_command_output` (per `docs/decisions.md`).

use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::{HistoryItem, ImageAttachment, ReadSource, ToolResult, ToolStatus};
use rune::{Color, Cursor, El, IntersectionSpec, Pixels, ScrollSpec, SurfaceFit, col, el, row};
use serde_json::Value;

use crate::icons;
use crate::state::activity::tool_display;
use crate::state::copy::{format_turn_duration, tool_status_text};
use crate::state::todos::parse_todos;
use crate::state::tool_catalog::{
    QuestionPromptItem, SpecialToolOutput, ToolSpec, first_line, get_tool_spec, parse_question_answers,
    parse_question_args, tool_argument, tool_summary, tool_tracks_live_tasks,
};
use crate::state::workspace::display_path;
use crate::theme::{FONT_SIZE_BLOCK, RADIUS_LG, RADIUS_SM, ThemeTokens};
use crate::ui::primitives::file_chip;

use super::cards::{
    StrCb, command_output_view, diff_counts, expand_chevron, mono_txt, render_step_texts, step_visual_colors,
    todo_list_view, tool_step_icon, txt,
};
use super::{ConvCb, ConvCtx, ConversationAction};

pub(super) fn read_line_range_suffix(args: &Value, result: Option<&ToolResult>) -> Option<String> {
    let obj = args.as_object();
    let offset = obj.and_then(|o| o.get("offset")).and_then(Value::as_u64).filter(|&v| v > 0);
    let limit = obj.and_then(|o| o.get("limit")).and_then(Value::as_u64).filter(|&v| v > 0);
    let rs = result.and_then(|r| r.read_source.as_ref()).filter(|rs| rs.line_count > 0);
    if offset.is_none() && limit.is_none() && rs.is_none_or(|r| r.start_line <= 1) {
        return None;
    }
    if let Some(r) = rs {
        let end = r.start_line.saturating_add(r.line_count.saturating_sub(1));
        return Some(if end > r.start_line {
            format!(":{}-{end}", r.start_line)
        } else {
            format!(":{}", r.start_line)
        });
    }
    match (offset, limit) {
        (Some(o), Some(l)) if l > 1 => Some(format!(":{o}-{}", o.saturating_add(l - 1))),
        (Some(o), _) => Some(format!(":{o}")),
        (None, Some(l)) => Some(format!(":1-{l}")),
        (None, None) => None,
    }
}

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
    let (kt, kh, cb_t, cb_h, cb_cp) = (
        item_key.to_owned(),
        item_key.to_owned(),
        std::rc::Rc::clone(ctx.cb),
        std::rc::Rc::clone(ctx.cb),
        std::rc::Rc::clone(ctx.cb),
    );
    let on_cp: StrCb<S> = Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k }));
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
    let mut summary = file_path.map_or_else(
        || {
            tool_summary(name, args)
                .or_else(|| argument.as_deref().map(first_line))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| result.map_or_else(String::new, |r| first_line(&r.output)))
        },
        |fp| display_path(fp, cwd, user_home),
    );
    if spec.is_some_and(|s| s.openable_file)
        && let Some(range) = read_line_range_suffix(args, shown.result.as_ref())
    {
        summary.push_str(&range);
    }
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
    let is_failed = shown.status == ToolStatus::Failed;
    let has_images = result.is_some_and(|r| !r.images.is_empty());
    // Text file reads open directly in the File Panel (no inline code dump or expand chevron);
    // failed reads and directory listings (no `read_source`) remain expandable.
    let direct_open_path = if spec.is_some_and(|s| s.openable_file)
        && !is_failed
        && !has_images
        && (is_running || shown.result.as_ref().is_some_and(|r| r.read_source.is_some()))
    {
        file_path.map(str::to_owned)
    } else {
        None
    };
    let is_empty_question = spec.is_some_and(|s| s.special_output == Some(SpecialToolOutput::Question))
        && !is_failed
        && (is_running
            || shown
                .result
                .as_ref()
                .and_then(|r| parse_question_answers(&r.output))
                .is_some_and(|a| a.is_empty()));
    let can_expand = direct_open_path.is_none() && !is_empty_question;
    let interactive = direct_open_path.is_some() || can_expand;
    let expanded = can_expand && expanded;
    let (icon_c, verb_c, gleam_c, arg_c) =
        step_visual_colors(is_running, is_failed, hovered && interactive, tokens);
    let age = ctx.ui.step_decode_age(item_key);
    let rendered = render_step_texts(
        title,
        (!summary.is_empty()).then_some(summary.as_str()),
        false,
        age,
        is_running,
        verb_c,
        gleam_c,
        arg_c,
        tokens.block_font_size,
        time_sec,
        ctx.reduced_motion,
    );
    let mut toggle = row()
        .key(format!("tool-toggle-{item_key}"))
        .w_fit()
        .max_w_full()
        .min_w(0.0)
        .min_h(if in_group { 26.0 } else { 28.0 })
        .px(6.0)
        .py(2.0)
        .gap(8.0)
        .radius(RADIUS_SM)
        .hover_fill(Color::TRANSPARENT)
        .cursor(if interactive {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .focusable(interactive)
        .label(format!("{title}，{}", tool_status_text(shown.status)))
        .center_y()
        .on_hover_change(move |s: &mut S, over, _| {
            cb_h(s, ConversationAction::HoverStep { key: kh.clone(), over });
        })
        .child(el().shrink_by(0.0).opacity(rendered.icon_opacity).child(tool_step_icon(
            spec.map(|s| s.icon),
            14.5,
            icon_c,
            is_running && !ctx.reduced_motion,
            time_sec,
        )))
        .child(rendered.title_el)
        .children(rendered.preview_el)
        .children(
            inline_diff
                .and_then(|d| diff_counts(d.added, d.deleted, false, tokens).map(|c| c.shrink_by(0.0))),
        )
        .children(can_expand.then(|| {
            el().shrink_by(0.0)
                .opacity(if hovered {
                    1.0
                } else if !in_group || expanded {
                    0.82
                } else {
                    0.0
                })
                .child(expand_chevron(expanded, 12.5, if hovered { tokens.ink } else { tokens.step_faint }))
        }));
    if interactive {
        toggle = toggle.role("button").on_press(move |s: &mut S| {
            if let Some(path) = direct_open_path.as_ref() {
                cb_t(s, ConversationAction::OpenFile { path: path.clone() });
            } else if can_expand {
                cb_t(s, ConversationAction::ToggleExpanded { key: kt.clone() });
            }
        });
    }

    if !can_expand {
        return col().key(item_key.to_owned()).w_full().min_w(0.0).child(toggle);
    }

    let is_diff =
        spec.is_some_and(|s| s.diff_output) && file_path.is_some() && shown.status == ToolStatus::Completed;
    let body_el = if expanded {
        let images = result.map(|r| r.images.as_slice()).filter(|i| !i.is_empty());
        let is_pure_image_output =
            images.is_some() && shown.result.as_ref().is_some_and(|r| r.output.starts_with("Read image:"));
        if is_pure_image_output {
            el().pl(22.0).py(4.0).child(attached_images_view(
                images.unwrap_or(&[]),
                session_id,
                item_key,
                session_images,
                tokens,
                ctx.cb,
            ))
        } else {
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
            if let Some(imgs) = images {
                body = body.child(el().px(14.0).pb(10.0).child(attached_images_view(
                    imgs,
                    session_id,
                    item_key,
                    session_images,
                    tokens,
                    ctx.cb,
                )));
            }
            el().w_full().min_w(0.0).pt(4.0).child(body)
        }
    } else {
        el()
    };
    col().key(item_key.to_owned()).w_full().min_w(0.0).child(toggle).child(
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
) -> El {
    let (copied_key, tokens, syn_theme) =
        (ctx.ui.copied_key.get().map(String::as_str), &ctx.theme.tokens, &ctx.theme.syntax_theme);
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
        return crate::ui::file_panel::edit_diff_view(
            fp,
            raw_output,
            result.and_then(|r| r.diff_stats.as_ref()),
            true,
            tokens,
            syn_theme,
        );
    }
    if file_path.is_some()
        && status != ToolStatus::Failed
        && (!raw_output.is_empty()
            || result.and_then(|r| r.read_source.as_ref()).is_some_and(|rs| rs.line_count > 0))
    {
        return result.and_then(|r| r.read_source.as_ref()).map_or_else(
            || {
                el().px(14.0)
                    .py(10.0)
                    .child(mono_txt(raw_output, 12.5, 19.0, tokens.ink_soft).selectable(true))
            },
            |rs| el().pt(8.0).child(render_numbered_lines(raw_output, rs, tokens)),
        );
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
    if answers.is_empty() {
        return el().px(14.0).py(10.0).child(txt("无回答记录", 12.0, 400.0, tokens.ink_faint));
    }
    let mut list = col().w_full().py(6.0).gap(6.0);
    for answer in answers {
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
                .py(4.0)
                .gap(2.0)
                .child(txt(title, 12.0, 400.0, tokens.ink_faint))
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

#[expect(
    clippy::cast_precision_loss,
    reason = "image thumbnail aspect ratio from pixel dimensions"
)]
pub(super) fn attached_images_view<S: 'static>(
    images: &[ImageAttachment],
    session_id: &str,
    slot_prefix: &str,
    decoded: &BTreeMap<(String, String), Pixels>,
    tokens: &ThemeTokens,
    cb: &ConvCb<S>,
) -> El {
    let mut strip = row().gap(10.0).flex_wrap();
    for (idx, img) in images.iter().enumerate() {
        let key = (session_id.to_owned(), img.id.clone());
        let slot_key = format!("{slot_prefix}:{idx}");
        let thumb_h = 112.0_f32;
        let thumb_w = if img.width > 0 && img.height > 0 {
            (thumb_h * (img.width as f32 / img.height as f32)).clamp(96.0, 180.0)
        } else {
            132.0
        };
        let box_el = col()
            .key(format!("sess-img-{session_id}-{slot_key}-{}", img.id))
            .size(thumb_w, thumb_h)
            .radius(14.0)
            .continuous_corners()
            .clip_rounded(14.0)
            .fill(tokens.card)
            .border(0.75, tokens.line_strong);
        let card = if let Some(px) = decoded.get(&key) {
            box_el.pixels_fit(px, SurfaceFit::Fit)
        } else {
            box_el
                .center()
                .gap(4.0)
                .px(8.0)
                .child(icons::images(18.0, tokens.ink_faint, 1.6))
                .child(txt(&img.name, 11.5, 400.0, tokens.ink_faint).truncate())
                .child(txt(format!("{}×{}", img.width, img.height), 10.5, 400.0, tokens.ink_faint))
        };
        let (sid_open, img_open, cb_open) = (session_id.to_owned(), img.clone(), std::rc::Rc::clone(cb));
        let (sid_vis, iid_vis, slot_vis, cb_vis) =
            (session_id.to_owned(), img.id.clone(), slot_key, std::rc::Rc::clone(cb));
        strip = strip.child(
            card.role("button")
                .label(format!("查看大图：{}", img.name))
                .cursor(Cursor::Pointer)
                .hover_scale(1.015)
                .press_scale(0.985)
                .on_intersection(
                    IntersectionSpec::new().root("conversation-scroll").root_margin([240.0, 0.0, 240.0, 0.0]),
                    move |s: &mut S, entry, _tx| {
                        cb_vis(
                            s,
                            ConversationAction::ImageVisibilityChanged {
                                session_id: sid_vis.clone(),
                                slot_key: slot_vis.clone(),
                                image_id: iid_vis.clone(),
                                visible: entry.is_intersecting,
                            },
                        );
                    },
                )
                .on_press(move |s: &mut S| {
                    cb_open(
                        s,
                        ConversationAction::OpenImage {
                            session_id: sid_open.clone(),
                            image: img_open.clone(),
                        },
                    );
                }),
        );
    }
    strip
}
