//! Primary Singularity conversation stream view with rich Markdown, Shiki, RaTeX, Mermaid,
//! activity disclosures, tool/diff/question cards, cross-block selection, and scroll-to-latest.
//!
//! Mirrors `Conversation.tsx`, `TimelineItem.tsx`, `MarkdownBody.tsx`, and `conversation.css`.

use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::{HistoryItem, TurnStatus, VisibleBackgroundTask};
use rune::{Color, Cursor, El, Pixels, TextStyle, col, el, row, text};
use rune_kit::Markdown;
use rune_kit::markdown::MarkdownStyle;
use rune_kit::syntax::SyntaxTheme;

use crate::icons;
use crate::state::activity::summarize_activity;
use crate::state::copy::{COMPACTION_COMPLETED, COMPACTION_FAILED};
use crate::state::timeline::{ActivityRow, ActivityRowItem, TerminalStatus, compaction_result_text};
use crate::theme::{RADIUS_MD, RADIUS_SM, ThemeTokens};

use super::cards::{
    activity_group_icon, expand_chevron, running_shimmer_text, step_tone_color, turn_tone_color, txt,
    typing_indicator,
};
use super::tool_cards::tool_card_view;

use super::{ConvCb, ConversationAction, ConversationUi};

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn render_activity_group<S: 'static>(
    group_key: &str,
    rows: &[ActivityRow],
    steps_default_expanded: bool,
    cwd: &str,
    user_home: Option<&str>,
    session_id: &str,
    tasks: &[VisibleBackgroundTask],
    tokens: &ThemeTokens,
    md_style: &MarkdownStyle,
    syn_theme: &SyntaxTheme,
    reduced_motion: bool,
    ui: &ConversationUi,
    session_images: &BTreeMap<String, Pixels>,
    cb: &ConvCb<S>,
) -> El {
    if rows.len() == 1 {
        return col().key(group_key.to_owned()).w_full().min_w(0.0).child(render_activity_row(
            &rows[0],
            false,
            cwd,
            user_home,
            session_id,
            tasks,
            tokens,
            md_style,
            syn_theme,
            reduced_motion,
            ui,
            session_images,
            cb,
        ));
    }
    let summary = summarize_activity(rows, tasks);
    let expanded = steps_default_expanded ^ ui.toggled_activity_groups.contains(group_key);
    let collapsible = summary.step_count > 0;
    let is_running = summary.status == protocol::ToolStatus::Running;
    let (gk, cb_t) = (group_key.to_owned(), std::rc::Rc::clone(cb));
    let head =
        row()
            .key(format!("activity-head-{group_key}"))
            .w_fit()
            .max_w_full()
            .min_w(0.0)
            .min_h(28.0)
            .px(6.0)
            .py(2.0)
            .gap(6.0)
            .radius(7.0)
            .hover_fill(if collapsible {
                tokens.soft_fill
            } else {
                Color::TRANSPARENT
            })
            .cursor(if collapsible {
                Cursor::Pointer
            } else {
                Cursor::Default
            })
            .focusable(collapsible)
            .role("button")
            .label(&summary.label)
            .center_y()
            .on_press(move |s: &mut S| {
                if collapsible {
                    cb_t(s, ConversationAction::ToggleActivityGroup { key: gk.clone() });
                }
            })
            .children((summary.step_count > 0).then(|| {
                el().shrink_by(0.0).child(activity_group_icon(summary.icon, 14.0, tokens.step_faint))
            }))
            .child(running_shimmer_text(
                txt(summary.label, tokens.block_font_size, 400.0, step_tone_color(summary.status, tokens))
                    .truncate(),
                is_running,
                tokens,
                ui.anim_time_sec,
            ))
            .children(collapsible.then(|| {
                el().shrink_by(0.0).opacity(if expanded { 0.9 } else { 0.65 }).child(expand_chevron(
                    expanded,
                    13.0,
                    tokens.step_faint,
                ))
            }));
    let open_group = expanded || !collapsible;
    let body = if open_group {
        let mut inner = col().w_full().min_w(0.0).pl(16.0).gap(2.0);
        for item in rows {
            inner = inner.child(render_activity_row(
                item,
                true,
                cwd,
                user_home,
                session_id,
                tasks,
                tokens,
                md_style,
                syn_theme,
                reduced_motion,
                ui,
                session_images,
                cb,
            ));
        }
        inner
    } else {
        el()
    };
    col().key(group_key.to_owned()).w_full().min_w(0.0).gap(2.0).child(head).child(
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

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn render_activity_row<S: 'static>(
    row_item: &ActivityRow,
    in_group: bool,
    cwd: &str,
    user_home: Option<&str>,
    session_id: &str,
    tasks: &[VisibleBackgroundTask],
    tokens: &ThemeTokens,
    md_style: &MarkdownStyle,
    syn_theme: &SyntaxTheme,
    reduced_motion: bool,
    ui: &ConversationUi,
    session_images: &BTreeMap<String, Pixels>,
    cb: &ConvCb<S>,
) -> El {
    let step_hovered = ui.hovered_step_key.as_deref() == Some(row_item.key.as_str());
    match &row_item.item {
        ActivityRowItem::Typing => typing_indicator(tokens, ui.anim_time_sec, reduced_motion),
        ActivityRowItem::Terminal { status, text: msg, at } => {
            let is_failed = *status == TerminalStatus::Failed;
            row()
                .key(row_item.key.clone())
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(4.0)
                .gap(7.0)
                .radius(RADIUS_MD)
                .fill(if is_failed {
                    tokens.danger_soft.alpha(0.75)
                } else {
                    Color::TRANSPARENT
                })
                .center_y()
                .children(
                    is_failed
                        .then(|| el().shrink_by(0.0).child(icons::circle_alert(14.0, tokens.danger, 1.8))),
                )
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        text(msg.clone())
                            .font(TextStyle::new(tokens.block_font_size, 400.0).lh(19.5))
                            .color(if is_failed {
                                tokens.danger_ink
                            } else {
                                tokens.step_faint
                            })
                            .w_full()
                            .min_w(0.0)
                            .wrap_anywhere()
                            .selectable(true),
                    ),
                )
                .children(at.as_ref().map(|ts| {
                    txt(format_clock(ts), tokens.meta_font_size, 400.0, tokens.step_faint).shrink_by(0.0)
                }))
        }
        ActivityRowItem::History(history) => match history.as_ref() {
            HistoryItem::Thinking { status, text: t, .. } => {
                render_thinking_row(&row_item.key, *status, t, in_group, step_hovered, tokens, ui, cb)
            }
            HistoryItem::Compaction { summary, .. } => render_compaction_row(
                &row_item.key,
                TurnStatus::Completed,
                COMPACTION_COMPLETED,
                summary,
                in_group,
                step_hovered,
                tokens,
                md_style,
                ui,
                cb,
            ),
            HistoryItem::CompactionResult { status, message, .. } => {
                let body = compaction_result_text(*status, message.as_deref());
                render_compaction_row(
                    &row_item.key,
                    *status,
                    if *status == TurnStatus::Failed {
                        COMPACTION_FAILED
                    } else {
                        body.as_str()
                    },
                    &body,
                    in_group,
                    step_hovered,
                    tokens,
                    md_style,
                    ui,
                    cb,
                )
            }
            HistoryItem::Tool { name, status, args, result, .. } => {
                let (kt, kh, sid_i, cb_t, cb_h, cb_f, cb_c, cb_cp, cb_cd, cb_img) = (
                    row_item.key.clone(),
                    row_item.key.clone(),
                    session_id.to_owned(),
                    std::rc::Rc::clone(cb),
                    std::rc::Rc::clone(cb),
                    std::rc::Rc::clone(cb),
                    std::rc::Rc::clone(cb),
                    std::rc::Rc::clone(cb),
                    std::rc::Rc::clone(cb),
                    std::rc::Rc::clone(cb),
                );
                let on_cp: super::cards::StrCb<S> =
                    Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k }));
                let on_cd: super::cards::DiffCopyCb<S> = Rc::new(move |s: &mut S, k, t| {
                    cb_cd(s, ConversationAction::CopyDiffText { key: k, text: t });
                });
                let on_img: super::cards::OpenImageCb<S> = Rc::new(move |s: &mut S, image| {
                    cb_img(s, ConversationAction::OpenImage { session_id: sid_i.clone(), image });
                });
                tool_card_view(
                    &row_item.key,
                    name,
                    *status,
                    args,
                    result.as_ref(),
                    cwd,
                    user_home,
                    tasks,
                    ui.expanded_keys.contains(&row_item.key),
                    in_group,
                    step_hovered,
                    ui.anim_time_sec,
                    ui.copied_key.get().map(String::as_str),
                    session_id,
                    session_images,
                    tokens,
                    syn_theme,
                    Rc::new(move |s: &mut S| cb_t(s, ConversationAction::ToggleExpanded { key: kt.clone() })),
                    Rc::new(move |s: &mut S, over| {
                        cb_h(s, ConversationAction::HoverStep(over.then(|| kh.clone())));
                    }),
                    Rc::new(move |s: &mut S, path| cb_f(s, ConversationAction::OpenFile { path })),
                    Rc::new(move |s: &mut S, focus_path| {
                        cb_c(s, ConversationAction::OpenChangedFiles { focus_path });
                    }),
                    &on_cp,
                    &on_cd,
                    &on_img,
                )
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
    item_key: &'a str,
    toggle_key: String,
    icon_el: El,
    title: &'a str,
    preview: Option<String>,
    tone: Color,
    can_expand: bool,
    expanded: bool,
    in_group: bool,
    hovered: bool,
    running: bool,
    ticker: bool,
    title_min_w: f32,
    time_sec: f32,
    body: Option<El>,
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
        tone,
        can_expand,
        expanded,
        in_group,
        hovered,
        running,
        ticker,
        title_min_w,
        time_sec,
        body,
    } = args;
    let (k, kh, cb_t, cb_h) =
        (item_key.to_owned(), item_key.to_owned(), std::rc::Rc::clone(cb), std::rc::Rc::clone(cb));
    let mut title_el =
        running_shimmer_text(txt(title, tokens.block_font_size, 400.0, tone), running, tokens, time_sec)
            .shrink_by(0.0);
    if title_min_w > 0.0 {
        title_el = title_el.min_w(title_min_w);
    }
    let preview_el = preview.map(|p| {
        let t = txt(p, tokens.block_font_size, 400.0, tokens.step_faint);
        if ticker { t.truncate_head() } else { t.truncate() }
    });
    let toggle = row()
        .key(toggle_key)
        .w_fit()
        .max_w_full()
        .min_w(0.0)
        .min_h(26.0)
        .px(6.0)
        .py(2.0)
        .gap(8.0)
        .radius(RADIUS_SM)
        .hover_fill(if can_expand {
            tokens.soft_fill
        } else {
            Color::TRANSPARENT
        })
        .cursor(if can_expand {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .focusable(can_expand)
        .role("button")
        .label(title)
        .center_y()
        .on_press(move |s: &mut S| {
            if can_expand {
                cb_t(s, ConversationAction::ToggleExpanded { key: k.clone() });
            }
        })
        .on_hover_change(move |s: &mut S, over, _| {
            cb_h(s, ConversationAction::HoverStep(over.then(|| kh.clone())));
        })
        .child(el().shrink_by(0.0).child(icon_el))
        .child(title_el)
        .children(preview_el)
        .children(can_expand.then(|| {
            el().shrink_by(0.0)
                .opacity(if !in_group || expanded || hovered {
                    0.85
                } else {
                    0.0
                })
                .child(expand_chevron(expanded, 12.5, tokens.step_faint))
        }));
    let mut block = col().key(item_key.to_owned()).w_full().min_w(0.0).gap(2.0).child(toggle);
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

/// O(1) tail-scan collapsing whitespace runs to single spaces over the last `max_chars` characters.
pub(super) fn thinking_tail_preview(trimmed: &str, max_chars: usize) -> String {
    if trimmed.is_empty() || max_chars == 0 {
        return String::new();
    }
    let mut rev_chars = Vec::with_capacity(max_chars.min(trimmed.len()));
    let mut in_ws = false;
    for ch in trimmed.chars().rev() {
        if ch.is_whitespace() {
            if !in_ws && !rev_chars.is_empty() {
                rev_chars.push(' ');
                in_ws = true;
                if rev_chars.len() >= max_chars {
                    break;
                }
            }
        } else {
            in_ws = false;
            rev_chars.push(ch);
            if rev_chars.len() >= max_chars {
                break;
            }
        }
    }
    rev_chars.into_iter().rev().collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn render_thinking_row<S: 'static>(
    item_key: &str,
    status: TurnStatus,
    raw_text: &str,
    in_group: bool,
    hovered: bool,
    tokens: &ThemeTokens,
    ui: &ConversationUi,
    cb: &ConvCb<S>,
) -> El {
    let (expanded, running, trimmed) =
        (ui.expanded_keys.contains(item_key), status == TurnStatus::Running, raw_text.trim());
    let preview = (!expanded)
        .then(|| {
            if running {
                thinking_tail_preview(trimmed, 400)
            } else {
                trimmed.lines().next().unwrap_or("").to_owned()
            }
        })
        .filter(|s| !s.is_empty());
    let body = (!trimmed.is_empty()).then(|| {
        if expanded {
            col().w_full().min_w(0.0).px(10.0).py(4.0).child(
                text(trimmed.to_owned())
                    .font(TextStyle::new(tokens.block_font_size, 400.0).lh(20.5))
                    .color(tokens.ink_soft)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            )
        } else {
            el()
        }
    });
    disclosure_block(
        DisclosureArgs {
            item_key,
            toggle_key: format!("thinking-toggle-{item_key}"),
            icon_el: icons::brain(13.0, tokens.step_faint, 1.6),
            title: if running { "思考中" } else { "思考" },
            preview,
            tone: turn_tone_color(status, tokens),
            can_expand: true,
            expanded,
            in_group,
            hovered,
            running,
            ticker: running && !expanded,
            title_min_w: 39.0,
            time_sec: ui.anim_time_sec,
            body,
        },
        tokens,
        cb,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn render_compaction_row<S: 'static>(
    item_key: &str,
    status: TurnStatus,
    title: &str,
    content: &str,
    in_group: bool,
    hovered: bool,
    tokens: &ThemeTokens,
    md_style: &MarkdownStyle,
    ui: &ConversationUi,
    cb: &ConvCb<S>,
) -> El {
    let can_expand = !content.is_empty() && content != title;
    let expanded = can_expand && ui.expanded_keys.contains(item_key);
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
            icon_el: icons::fold_vertical(13.0, tokens.step_faint, 1.65),
            title,
            preview: None,
            tone: turn_tone_color(status, tokens),
            can_expand,
            expanded,
            in_group,
            hovered,
            running: status == TurnStatus::Running,
            ticker: false,
            title_min_w: 0.0,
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
