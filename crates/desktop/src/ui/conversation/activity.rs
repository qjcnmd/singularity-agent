use protocol::{BuiltinToolName, HistoryItem, ImageAttachment, TurnStatus};
use rune::{Color, Cursor, El, Shadow, TextStyle, Tx, col, el, row, text};
use rune_kit::Markdown;

use crate::icons;
use crate::state::activity::{summarize_activity, tool_state};
use crate::state::copy::{COMPACTION_COMPLETED, COMPACTION_FAILED, COMPACTION_RUNNING};
use crate::state::timeline::{ActivityRow, ActivityRowItem, compaction_result_text};
use crate::state::tool_catalog::{get_tool_spec, tool_argument, tool_step_summary};
use crate::state::workspace::display_path;
use crate::theme::{RADIUS_MD, RADIUS_SM, ThemeTokens};
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};

use super::cards::{
    activity_group_icon, expand_chevron, render_step_texts, step_visual_colors, tool_step_icon, txt,
    typing_indicator,
};
use super::tool_cards::{attached_images_view, read_line_range_suffix, tool_card_view};

use super::thinking::{render_thinking_row, thinking_tail_preview};
use super::{ConvCb, ConvCtx, ConversationAction};

pub(super) struct LiveHeaderMirror {
    source_key: String,
    pub(super) icon_el: El,
    pub(super) title: String,
    pub(super) preview: Option<String>,
    ticker: Option<f32>,
}

fn latest_running_header_mirror<S: 'static>(
    rows: &[ActivityRow],
    icon_color: Color,
    ctx: &ConvCtx<'_, S>,
) -> Option<LiveHeaderMirror> {
    let time_sec = ctx.ui.anim_time_sec;
    let anim_running = !ctx.reduced_motion;
    if let Some(row) = rows.last()
        && let ActivityRowItem::Typing(Some(progress)) = &row.item
    {
        let spec = get_tool_spec(&progress.name);
        let title = spec
            .and_then(|s| s.title)
            .map_or_else(|| "正在生成工具参数".to_owned(), |title| format!("准备{title}"));
        return Some(LiveHeaderMirror {
            source_key: row.key.clone(),
            icon_el: tool_step_icon(spec.map(|s| s.icon), 14.5, icon_color, anim_running, time_sec),
            title,
            preview: Some(super::tool_cards::preparation_preview(
                progress,
                spec.is_some_and(|s| s.file_arg),
                ctx,
            )),
            ticker: None,
        });
    }
    let is_item_running = |h: &HistoryItem| -> bool {
        match h {
            HistoryItem::Thinking { status, .. } | HistoryItem::CompactionResult { status, .. } => {
                *status == TurnStatus::Running
            }
            HistoryItem::Tool { name, status, args, result, .. } => {
                tool_state(name, *status, args, result.as_ref(), ctx.tasks).0 == protocol::ToolStatus::Running
            }
            HistoryItem::Compaction { .. } | HistoryItem::Message { .. } => false,
        }
    };

    let (source_key, target) = rows
        .iter()
        .rev()
        .filter_map(|r| match &r.item {
            ActivityRowItem::History(h) => Some((r.key.as_str(), h.as_ref())),
            _ => None,
        })
        .find(|(_, h)| is_item_running(h))
        .or_else(|| {
            rows.iter().rev().find_map(|r| match &r.item {
                ActivityRowItem::History(h) => Some((r.key.as_str(), h.as_ref())),
                _ => None,
            })
        })?;

    let step = match target {
        HistoryItem::Thinking { text, .. } => LiveStep::Thinking(text),
        HistoryItem::CompactionResult { .. } | HistoryItem::Compaction { .. } => LiveStep::Compaction,
        HistoryItem::Tool { name, args, result, .. } => LiveStep::Tool(name, args, result.as_ref()),
        HistoryItem::Message { .. } => return None,
    };
    Some(live_header(step, source_key, icon_color, ctx))
}

#[derive(Clone, Copy)]
pub(super) enum LiveStep<'a> {
    Thinking(&'a str),
    Compaction,
    Tool(&'a str, &'a serde_json::Value, Option<&'a protocol::ToolResult>),
}

pub(super) fn live_header<S: 'static>(
    step: LiveStep<'_>,
    source_key: &str,
    icon_color: Color,
    ctx: &ConvCtx<'_, S>,
) -> LiveHeaderMirror {
    let time_sec = ctx.ui.anim_time_sec;
    let anim_running = !ctx.reduced_motion;
    match step {
        LiveStep::Thinking(raw) => {
            let trimmed = raw.trim();
            let preview = (!trimmed.is_empty()).then(|| thinking_tail_preview(trimmed, 400));
            LiveHeaderMirror {
                source_key: source_key.to_owned(),
                icon_el: render_activity_icon(
                    ActivityIcon::Thinking,
                    14.5,
                    icon_color,
                    anim_running,
                    time_sec,
                ),
                title: "思考中".to_owned(),
                preview,
                ticker: Some(ctx.ui.thinking_flow.offset(source_key)),
            }
        }
        LiveStep::Compaction => LiveHeaderMirror {
            source_key: source_key.to_owned(),
            icon_el: render_activity_icon(ActivityIcon::Compaction, 14.5, icon_color, anim_running, time_sec),
            title: COMPACTION_RUNNING.to_owned(),
            preview: None,
            ticker: None,
        },
        LiveStep::Tool(name, args, result) => {
            let spec = get_tool_spec(name);
            let argument = tool_argument(name, args);
            let file_path = spec
                .is_some_and(|s| s.file_arg)
                .then_some(argument.as_deref())
                .flatten()
                .filter(|s| !s.trim().is_empty());
            let title = spec.and_then(|s| s.title).unwrap_or(name).to_owned();
            let mut summary = file_path.map_or_else(
                || tool_step_summary(name, args, argument.as_deref(), result),
                |fp| display_path(fp, ctx.cwd, ctx.user_home),
            );
            if spec.is_some_and(|s| s.openable_file)
                && let Some(range) = read_line_range_suffix(args, result)
            {
                summary.push_str(&range);
            }
            LiveHeaderMirror {
                source_key: source_key.to_owned(),
                icon_el: tool_step_icon(spec.map(|s| s.icon), 14.5, icon_color, anim_running, time_sec),
                title,
                preview: (!summary.is_empty()).then_some(summary),
                ticker: None,
            }
        }
    }
}

fn is_direct_image_read_tool(name: &str) -> bool {
    BuiltinToolName::from_name(name) == Some(BuiltinToolName::Read) || name == "view_image"
}

pub(super) fn viewed_images_for_row(row: &ActivityRow) -> Option<&[ImageAttachment]> {
    let ActivityRowItem::History(h) = &row.item else {
        return None;
    };
    let HistoryItem::Tool {
        name,
        status: protocol::ToolStatus::Completed,
        result: Some(res),
        ..
    } = h.as_ref()
    else {
        return None;
    };
    (is_direct_image_read_tool(name) && !res.is_error && !res.images.is_empty())
        .then_some(res.images.as_slice())
}

pub(super) fn is_pure_image_read_group(rows: &[ActivityRow]) -> bool {
    !rows.is_empty() && rows.iter().all(|r| viewed_images_for_row(r).is_some())
}

pub(super) enum ActivityGroupSegment<'a> {
    Images {
        run_key: String,
        images: Vec<ImageAttachment>,
    },
    Row(&'a ActivityRow),
}

pub(super) fn segment_activity_group(rows: &[ActivityRow]) -> Vec<ActivityGroupSegment<'_>> {
    let mut segments = Vec::new();
    let mut idx = 0;
    while idx < rows.len() {
        if let Some(first_imgs) = viewed_images_for_row(&rows[idx]) {
            let run_key = format!("img-run:{}", rows[idx].key);
            let mut run_imgs = first_imgs.to_vec();
            idx += 1;
            while idx < rows.len() {
                if let Some(more) = viewed_images_for_row(&rows[idx]) {
                    run_imgs.extend_from_slice(more);
                    idx += 1;
                } else {
                    break;
                }
            }
            segments.push(ActivityGroupSegment::Images { run_key, images: run_imgs });
        } else {
            segments.push(ActivityGroupSegment::Row(&rows[idx]));
            idx += 1;
        }
    }
    segments
}

fn render_viewed_images_block<S: 'static>(
    block_key: &str,
    images: &[ImageAttachment],
    in_group: bool,
    ctx: &ConvCtx<'_, S>,
) -> El {
    let (tokens, ui, cb) = (&ctx.theme.tokens, ctx.ui, ctx.cb);
    let toggle_key = format!("img-preview:{block_key}");
    let expanded = !ui.expanded_keys.contains(&toggle_key);
    let hover_key = format!("img-head:{block_key}");
    let hovered = ui.hovered_step_key.as_deref() == Some(hover_key.as_str());
    let (icon_c, verb_c, _, _) = step_visual_colors(false, false, hovered, tokens);

    let title = format!("已查看 {} 张图像", images.len());
    let (tk, hk, cb_t, cb_h) = (toggle_key, hover_key, std::rc::Rc::clone(cb), std::rc::Rc::clone(cb));

    let head = row()
        .key(format!("viewed-images-head-{block_key}"))
        .w_fit()
        .max_w_full()
        .min_w(0.0)
        .min_h(if in_group { 26.0 } else { 28.0 })
        .px(6.0)
        .py(2.0)
        .gap(8.0)
        .radius(RADIUS_SM)
        .hover_fill(Color::TRANSPARENT)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(&title)
        .center_y()
        .on_press(move |s: &mut S| cb_t(s, ConversationAction::ToggleExpanded { key: tk.clone() }))
        .on_hover_change(move |s: &mut S, over, _| {
            cb_h(s, ConversationAction::HoverStep { key: hk.clone(), over });
        })
        .child(el().shrink_by(0.0).child(icons::images(14.5, icon_c, 1.8)))
        .child(txt(title, tokens.block_font_size, 400.0, verb_c).shrink_by(0.0))
        .child(
            el().shrink_by(0.0)
                .opacity(if hovered {
                    1.0
                } else if expanded {
                    0.82
                } else {
                    0.56
                })
                .child(expand_chevron(expanded, 12.5, if hovered { tokens.ink } else { tokens.step_faint })),
        );

    let body = if expanded {
        el().w_full().min_w(0.0).pl(28.5).pt(4.0).pb(2.0).child(attached_images_view(
            images,
            ctx.session_id,
            block_key,
            ctx.session_images,
            tokens,
            cb,
        ))
    } else {
        el()
    };

    col().key(format!("viewed-images-{block_key}")).w_full().min_w(0.0).child(head).child(
        col()
            .key(format!("viewed-images-body-{block_key}"))
            .w_full()
            .min_w(0.0)
            .animated_height_auto(expanded, crate::ui::motion::disclosure_anim())
            .opacity(if expanded { 1.0 } else { 0.0 })
            .opacity_motion(crate::ui::motion::fast_anim())
            .child(body),
    )
}

pub(super) fn render_activity_group<S: 'static>(
    group_key: &str,
    rows: &[ActivityRow],
    ctx: &ConvCtx<'_, S>,
) -> El {
    let (tokens, ui, cb) = (&ctx.theme.tokens, ctx.ui, ctx.cb);
    if is_pure_image_read_group(rows) {
        let images: Vec<ImageAttachment> =
            rows.iter().filter_map(viewed_images_for_row).flatten().cloned().collect();
        return render_viewed_images_block(group_key, &images, false, ctx);
    }
    // Preparation is transient. Show it once in the live header, never as an executed step.
    let body_rows = match rows.split_last() {
        Some((
            ActivityRow {
                item: ActivityRowItem::Typing(Some(_)), ..
            },
            history,
        )) => history,
        _ => rows,
    };
    let agents = if ctx.inline_lens.is_some() {
        super::subagents::delegated(rows, ctx.store)
    } else {
        Vec::new()
    };
    if agents.is_empty() && rows.len() == 1 && !body_rows.is_empty() {
        return col()
            .key(group_key.to_owned())
            .w_full()
            .min_w(0.0)
            .child(render_activity_row(&rows[0], false, ctx));
    }
    let summary = summarize_activity(rows, ctx.tasks);
    let collapsible = summary.step_count > 0;
    let is_running = summary.status == protocol::ToolStatus::Running;
    let is_failed = summary.status == protocol::ToolStatus::Failed;
    let expanded =
        ctx.store.backend.prefs.steps_default_expanded ^ ui.toggled_activity_groups.contains(group_key);

    let hover_key = format!("group:{group_key}");
    let head_hovered = ui.hovered_step_key.as_deref() == Some(hover_key.as_str());
    let (h_icon_c, h_verb_c, h_gleam_c, h_arg_c) =
        step_visual_colors(is_running, is_failed, head_hovered, tokens);

    let live_mirror = is_running.then(|| latest_running_header_mirror(rows, h_icon_c, ctx)).flatten();

    const AVATAR_LIMIT: usize = 3;
    let show_agents = !agents.is_empty() && body_rows.len() == rows.len();
    let (head_icon, head_label, rendered) = if show_agents {
        let active = agents.iter().any(|a| super::subagents::animates(a));
        let title = format!("委派了 {} 个子代理", agents.len());
        let r = render_step_texts(
            &title,
            None,
            None,
            None,
            active,
            h_verb_c,
            h_gleam_c,
            h_arg_c,
            tokens.block_font_size,
            ui.anim_time_sec,
            ctx.reduced_motion,
        );
        (
            Some(render_activity_icon(
                ActivityIcon::Subagent,
                14.5,
                h_icon_c,
                active && !ctx.reduced_motion,
                ui.anim_time_sec,
            )),
            title,
            r,
        )
    } else if let Some(m) = live_mirror {
        let age = ui.step_decode_age(&m.source_key);
        let r = render_step_texts(
            &m.title,
            m.preview.as_deref(),
            m.ticker,
            age,
            is_running,
            h_verb_c,
            h_gleam_c,
            h_arg_c,
            tokens.block_font_size,
            ui.anim_time_sec,
            ctx.reduced_motion,
        );
        (Some(m.icon_el), m.title, r)
    } else {
        let r = render_step_texts(
            &summary.label,
            None,
            None,
            None,
            is_running,
            h_verb_c,
            h_gleam_c,
            h_arg_c,
            tokens.block_font_size,
            ui.anim_time_sec,
            ctx.reduced_motion,
        );
        (
            (summary.step_count > 0).then(|| {
                activity_group_icon(
                    summary.icon,
                    14.5,
                    h_icon_c,
                    is_running && !ctx.reduced_motion,
                    ui.anim_time_sec,
                )
            }),
            summary.label,
            r,
        )
    };

    let (gk, hk, cb_t, cb_h) =
        (group_key.to_owned(), hover_key, std::rc::Rc::clone(cb), std::rc::Rc::clone(cb));
    let head = row()
        .key(format!("activity-head-{group_key}"))
        .w_fit()
        .max_w_full()
        .min_w(0.0)
        .min_h(28.0)
        .px(6.0)
        .py(2.0)
        .gap(8.0)
        .radius(7.0)
        .hover_fill(Color::TRANSPARENT)
        .cursor(if collapsible {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .focusable(collapsible)
        .role("button")
        .label(head_label)
        .center_y()
        .on_press(move |s: &mut S| {
            if collapsible {
                cb_t(s, ConversationAction::ToggleActivityGroup { key: gk.clone() });
            }
        })
        .on_hover_change(move |s: &mut S, over, _| {
            cb_h(s, ConversationAction::HoverStep { key: hk.clone(), over });
        })
        .children(head_icon.map(|ic| el().shrink_by(0.0).opacity(rendered.icon_opacity).child(ic)))
        .children(agents.iter().take(AVATAR_LIMIT).map(|a| super::subagents::avatar(a, 14.5, ctx)))
        .children((agents.len() > AVATAR_LIMIT).then(|| {
            txt(format!("+{}", agents.len() - AVATAR_LIMIT), 12.0, 500.0, tokens.ink_soft).shrink_by(0.0)
        }))
        .child(rendered.title_el)
        .children(rendered.preview_el)
        .children(collapsible.then(|| {
            el().shrink_by(0.0)
                .opacity(if head_hovered {
                    1.0
                } else if expanded {
                    0.82
                } else {
                    0.56
                })
                .child(expand_chevron(
                    expanded,
                    12.5,
                    if head_hovered {
                        tokens.ink
                    } else {
                        tokens.step_faint
                    },
                ))
        }));

    if body_rows.is_empty() {
        return head;
    }
    let open_group = expanded || !collapsible;
    let body = if open_group {
        let mut inner = col().w_full().min_w(0.0).pl(18.0).pt(3.0).gap(3.0);
        for segment in segment_activity_group(body_rows) {
            inner = match segment {
                ActivityGroupSegment::Images { run_key, images } => {
                    inner.child(render_viewed_images_block(&run_key, &images, true, ctx))
                }
                ActivityGroupSegment::Row(row) => {
                    match row.delegated_id().and_then(|id| agents.iter().find(|a| a.agent_id == id)) {
                        Some(agent) => inner.child(super::subagents::agent_row(agent, ctx)),
                        None => inner.child(render_activity_row(row, true, ctx)),
                    }
                }
            };
        }
        inner
    } else {
        el()
    };

    col().key(group_key.to_owned()).w_full().min_w(0.0).child(head).child(
        col()
            .key(format!("activity-body-{group_key}"))
            .w_full()
            .min_w(0.0)
            .animated_height_auto(open_group, crate::ui::motion::disclosure_anim())
            .opacity(if open_group { 1.0 } else { 0.0 })
            .opacity_motion(crate::ui::motion::fast_anim())
            .child(body),
    )
}

pub(super) fn render_activity_row<S: 'static>(
    row_item: &ActivityRow,
    in_group: bool,
    ctx: &ConvCtx<'_, S>,
) -> El {
    let (tokens, ui) = (&ctx.theme.tokens, ctx.ui);
    let step_hovered = ui.hovered_step_key.as_deref() == Some(row_item.key.as_str());
    match &row_item.item {
        ActivityRowItem::Typing(_) => typing_indicator(tokens, ui.anim_time_sec, ctx.reduced_motion),
        ActivityRowItem::Failure(msg) => row()
            .key(row_item.key.clone())
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(4.0)
            .gap(7.0)
            .radius(RADIUS_MD)
            .fill(tokens.danger_soft.alpha(0.75))
            .center_y()
            .child(el().shrink_by(0.0).child(icons::circle_alert(14.0, tokens.danger, 1.8)))
            .child(
                col().grow(1.0).min_w(0.0).child(
                    text(msg.clone())
                        .font(TextStyle::new(tokens.block_font_size, 400.0).lh(19.5))
                        .color(tokens.danger_ink)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere()
                        .selectable(true),
                ),
            ),
        ActivityRowItem::History(history) => match history.as_ref() {
            HistoryItem::Thinking { status, text: t, .. } => {
                render_thinking_row(&row_item.key, *status, t, in_group, step_hovered, ctx)
            }
            HistoryItem::Compaction { summary, .. } => render_compaction_row(
                &row_item.key,
                TurnStatus::Completed,
                COMPACTION_COMPLETED,
                summary,
                in_group,
                step_hovered,
                ctx,
            ),
            HistoryItem::CompactionResult { status, message, .. } => {
                let title = match *status {
                    TurnStatus::Running => crate::state::copy::COMPACTION_RUNNING,
                    TurnStatus::Failed => COMPACTION_FAILED,
                    TurnStatus::Completed => COMPACTION_COMPLETED,
                    TurnStatus::Stopped | TurnStatus::Interrupted => {
                        crate::state::copy::COMPACTION_UNFINISHED
                    }
                };
                let detail = if *status == TurnStatus::Failed {
                    compaction_result_text(*status, message.as_deref())
                } else {
                    String::new()
                };
                render_compaction_row(&row_item.key, *status, title, &detail, in_group, step_hovered, ctx)
            }
            HistoryItem::Tool { .. } => {
                tool_card_view(&row_item.key, history.as_ref(), in_group, step_hovered, ctx)
            }
            HistoryItem::Message { .. } => el(),
        },
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub(super) struct DisclosureArgs<'a> {
    pub item_key: &'a str,
    pub toggle_key: String,
    pub icon_el: El,
    pub title: String,
    pub preview: Option<String>,
    pub decode_age: Option<f32>,
    pub reduced_motion: bool,
    pub tone: Color,
    pub gleam: Color,
    pub arg_color: Color,
    pub can_expand: bool,
    pub expanded: bool,
    pub in_group: bool,
    pub hovered: bool,
    pub running: bool,
    pub sticky_when_expanded: bool,
    pub ticker: Option<f32>,
    pub time_sec: f32,
    pub body: Option<El>,
}

pub(super) fn disclosure_block<S: 'static>(
    args: DisclosureArgs<'_>,
    tokens: &ThemeTokens,
    cb: &ConvCb<S>,
) -> El {
    let DisclosureArgs {
        item_key,
        toggle_key,
        icon_el,
        title,
        preview,
        decode_age,
        reduced_motion,
        tone,
        gleam,
        arg_color,
        can_expand,
        expanded,
        in_group,
        hovered,
        running,
        sticky_when_expanded,
        ticker,
        time_sec,
        body,
    } = args;
    let sticky = sticky_when_expanded && body.is_some();
    let (k, kh, tk_keep, cb_t, cb_h) = (
        item_key.to_owned(),
        item_key.to_owned(),
        toggle_key.clone(),
        std::rc::Rc::clone(cb),
        std::rc::Rc::clone(cb),
    );
    let label_for_a11y = title.clone();
    let rendered = render_step_texts(
        &title,
        preview.as_deref(),
        ticker,
        decode_age,
        running,
        tone,
        gleam,
        arg_color,
        tokens.block_font_size,
        time_sec,
        reduced_motion,
    );
    let mut toggle = row()
        .key(toggle_key)
        .max_w_full()
        .min_w(0.0)
        .min_h(if in_group { 26.0 } else { 28.0 })
        .px(6.0)
        .py(2.0)
        .gap(8.0)
        .cursor(if can_expand {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .focusable(can_expand)
        .role("button")
        .label(label_for_a11y)
        .center_y()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            if can_expand {
                cb_t(s, ConversationAction::ToggleExpanded { key: k.clone() });
                if sticky && expanded {
                    tx.keep_on_screen(&tk_keep);
                }
            }
        })
        .on_hover_change(move |s: &mut S, over, _| {
            cb_h(s, ConversationAction::HoverStep { key: kh.clone(), over });
        })
        .child(el().shrink_by(0.0).opacity(rendered.icon_opacity).child(icon_el))
        .child(rendered.title_el)
        .children(rendered.preview_el)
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
    if sticky {
        toggle = toggle
            .w_full()
            .fill(tokens.canvas)
            .hover_fill(tokens.canvas)
            .sticky_top(0.0)
            .stuck_shadow(Shadow {
                y: 1.0,
                color: tokens.line,
                ..Default::default()
            });
    } else {
        toggle = toggle.w_fit().radius(RADIUS_SM).hover_fill(Color::TRANSPARENT);
    }
    let mut block = col().key(item_key.to_owned()).w_full().min_w(0.0).child(toggle);
    if let Some(b) = body {
        block = block.child(
            col()
                .key(format!("disc-body-{item_key}"))
                .w_full()
                .min_w(0.0)
                .animated_height_auto(expanded, crate::ui::motion::disclosure_anim())
                .opacity(if expanded { 1.0 } else { 0.0 })
                .opacity_motion(crate::ui::motion::fast_anim())
                .child(b),
        );
    }
    block
}

pub(super) fn render_compaction_row<S: 'static>(
    item_key: &str,
    status: TurnStatus,
    title: &str,
    content: &str,
    in_group: bool,
    hovered: bool,
    ctx: &ConvCtx<'_, S>,
) -> El {
    let (tokens, md_style, ui, cb) = (&ctx.theme.tokens, &ctx.theme.markdown_style, ctx.ui, ctx.cb);
    let can_expand = !content.is_empty() && content != title;
    let expanded = can_expand && ui.expanded_keys.contains(item_key);
    let running = status == TurnStatus::Running;
    let (icon_c, verb_c, gleam_c, arg_c) =
        step_visual_colors(running, status == TurnStatus::Failed, hovered, tokens);
    let age = ui.step_decode_age(item_key);
    let body = can_expand.then(|| {
        if expanded {
            col().w_full().min_w(0.0).px(10.0).py(6.0).child(
                Markdown::new(content)
                    .key(format!("compact-md-{item_key}"))
                    .selectable(true)
                    .render(md_style),
            )
        } else {
            el()
        }
    });
    disclosure_block(
        DisclosureArgs {
            item_key,
            toggle_key: format!("compact-toggle-{item_key}"),
            icon_el: render_activity_icon(
                ActivityIcon::Compaction,
                14.5,
                icon_c,
                running && !ctx.reduced_motion,
                ui.anim_time_sec,
            ),
            title: title.to_owned(),
            preview: None,
            decode_age: age,
            reduced_motion: ctx.reduced_motion,
            tone: verb_c,
            gleam: gleam_c,
            arg_color: arg_c,
            can_expand,
            expanded,
            in_group,
            hovered,
            running,
            sticky_when_expanded: false,
            ticker: None,
            time_sec: ui.anim_time_sec,
            body,
        },
        tokens,
        cb,
    )
}

pub(super) fn format_clock(iso: &str) -> String {
    if let Ok(dt) = time::OffsetDateTime::parse(iso, &time::format_description::well_known::Rfc3339) {
        let now = time::OffsetDateTime::now_utc().to_offset(crate::state::local_utc_offset());
        let local = dt.to_offset(now.offset());
        let clock = format!("{:02}:{:02}:{:02}", local.hour(), local.minute(), local.second());
        if local.date() == now.date() {
            return clock;
        }
        return format!("{}/{} {clock}", u8::from(local.month()), local.day());
    }
    iso.split_once('T').map_or_else(
        || iso.to_owned(),
        |(_, t)| t.trim_end_matches('Z').split('.').next().unwrap_or(t).to_owned(),
    )
}
