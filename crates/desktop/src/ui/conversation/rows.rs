//! Primary Singularity conversation stream view with rich Markdown, Shiki, RaTeX, Mermaid,
//! activity disclosures, tool/diff/question cards, cross-block selection, and scroll-to-latest.
//!
//! Mirrors `Conversation.tsx`, `TimelineItem.tsx`, `MarkdownBody.tsx`, and `conversation.css`.

use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::{
    BranchInfo, HistoryItem, HistoryMessageRole, ImageAttachment, MessageAnnotation, SkillReference,
    TurnStatus, VisibleBackgroundTask,
};
use rune::{Cursor, El, Key, KeyEvent, Pixels, TextStyle, auto_grow, col, el, row, text, text_input};
use rune_kit::markdown::MarkdownStyle;
use rune_kit::syntax::SyntaxTheme;

use crate::icons;
use crate::state::annotations::DraftAnnotation;
use crate::state::drafts::{SkillTextSegment, tokenize_skill_message};
use crate::state::timeline::{TimelineItem, TimelineRow};
use crate::state::workspace::{FileTab, workspace_key};
use crate::state::{AppStore, origin_control, origin_session, pending_key};
use crate::theme::{RADIUS_MD, RADIUS_PORCELAIN, ThemeTokens, apply_shadows, color_mix_srgb};

use super::cards::{EditLens, copy_button, icon_btn, turn_changes_card, txt};
use super::question::question_panel_view;
use super::tool_cards::{attached_images_view, file_chips_view};

use super::activity::{format_clock, render_activity_group};
use super::assistant::render_assistant_message;
use super::{
    AnnotationsUi, ConvCb, ConversationAction, ConversationUi, USER_PREVIEW_LINE_COUNT, sent_annotations_view,
};

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn render_timeline_row<S: 'static>(
    row_data: &TimelineRow,
    prev_key: Option<&str>,
    is_first: bool,
    store: &AppStore,
    cwd: &str,
    user_home: Option<&str>,
    session_id: &str,
    tasks: &[VisibleBackgroundTask],
    annotations: &[DraftAnnotation],
    can_edit: bool,
    tokens: &ThemeTokens,
    md_style: &MarkdownStyle,
    syn_theme: &SyntaxTheme,
    reduced_motion: bool,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    session_images: &BTreeMap<String, Pixels>,
    cb: &ConvCb<S>,
    inline_lens: &EditLens<S>,
    q_lens: &EditLens<S>,
) -> El {
    match &row_data.item {
        TimelineItem::ActivityGroup { rows } => {
            let (hk, cb_h) = (row_data.key.clone(), std::rc::Rc::clone(cb));
            render_activity_group(
                &row_data.key,
                rows,
                store.prefs.steps_default_expanded,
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
            )
            .on_hover_change(move |s: &mut S, inside, _| {
                cb_h(s, ConversationAction::HoverTurnKey(inside.then(|| hk.clone())));
            })
        }
        TimelineItem::TurnChanges { edits } => {
            let ws_key = workspace_key(cwd);
            let has_git = store.workspace_changes.latest_changed_files(cwd).is_some_and(|l| !l.is_empty());
            let visible = !store.file_panel_hidden
                && store.file_tabs.active_tab().is_some_and(
                    |t| matches!(t, FileTab::Changes { cwd: tc, .. } if workspace_key(tc) == ws_key),
                );
            let (kt, cb_t, cb_c, cb_f, hk, cb_h) = (
                row_data.key.clone(),
                std::rc::Rc::clone(cb),
                std::rc::Rc::clone(cb),
                std::rc::Rc::clone(cb),
                row_data.key.clone(),
                std::rc::Rc::clone(cb),
            );
            let on_c: super::cards::OptStrCb<S> = Rc::new(move |s: &mut S, focus_path| {
                cb_c(s, ConversationAction::OpenChangedFiles { focus_path });
            });
            let on_f: super::cards::StrCb<S> =
                Rc::new(move |s: &mut S, path| cb_f(s, ConversationAction::OpenFile { path }));
            turn_changes_card(
                &row_data.key,
                edits,
                cwd,
                ui.expanded_keys.contains(&row_data.key),
                has_git,
                visible,
                tokens,
                Rc::new(move |s: &mut S| cb_t(s, ConversationAction::ToggleExpanded { key: kt.clone() })),
                &on_c,
                &on_f,
            )
            .unwrap_or_else(el)
            .on_hover_change(move |s: &mut S, inside, _| {
                cb_h(s, ConversationAction::HoverTurnKey(inside.then(|| hk.clone())));
            })
        }
        TimelineItem::Stats { at } => {
            let hovered = ui.hovered_turn_key.as_deref() == Some(row_data.key.as_str())
                || (prev_key.is_some() && ui.hovered_turn_key.as_deref() == prev_key);
            let (hk, cb_h) = (row_data.key.clone(), std::rc::Rc::clone(cb));
            el().key(row_data.key.clone())
                .w_full()
                .h(0.0)
                .on_hover_change(move |s: &mut S, inside, _| {
                    cb_h(s, ConversationAction::HoverTurnKey(inside.then(|| hk.clone())));
                })
                .child(el().absolute(0.0, -6.0).opacity(if hovered { 0.82 } else { 0.0 }).child(txt(
                    format_clock(at),
                    11.0,
                    400.0,
                    tokens.ink_faint,
                )))
        }
        TimelineItem::Question { request } => {
            let origin = origin_control(Some(session_id), &request.item_id);
            let submitting = store.pending_actions.contains(&pending_key("session.answerQuestion", &origin));
            let stopping = store
                .pending_actions
                .contains(&pending_key("session.abort", &origin_session(Some(session_id))));
            let cb_q = std::rc::Rc::clone(cb);
            let q_el = question_panel_view(
                &row_data.key,
                request,
                store.question_drafts.get(session_id),
                &ui.question_custom_edit,
                submitting,
                stopping,
                store.action_errors.get(&origin).map(String::as_str),
                tokens,
                Rc::new(move |s: &mut S, ev| cb_q(s, ConversationAction::Question(ev))),
                std::rc::Rc::clone(q_lens),
            );
            let q_el = if ui.question_step_enter.is_active() {
                crate::ui::motion::apply_slide_x_enter(q_el, ui.question_step_enter.progress(), 14.0)
            } else {
                q_el
            };
            crate::ui::motion::apply_slide_y_enter(q_el, ui.question_enter.progress(), 8.0)
        }
        TimelineItem::History(item) => {
            let HistoryItem::Message {
                id,
                status,
                role,
                text: body,
                branch,
                at,
                images,
                files,
                annotations: sent_anns,
                skills,
                ..
            } = item.as_ref()
            else {
                return el();
            };
            match role {
                HistoryMessageRole::User => {
                    let msg_el = render_user_message(
                        &row_data.key,
                        id,
                        *status,
                        body,
                        branch.as_ref(),
                        at.as_deref(),
                        images,
                        files,
                        sent_anns,
                        skills,
                        is_first,
                        session_id,
                        can_edit,
                        tokens,
                        ui,
                        annotations_ui,
                        session_images,
                        cb,
                        inline_lens,
                    );
                    if ui.new_bubble_key.as_deref() == Some(row_data.key.as_str())
                        && ui.new_bubble_enter.is_active()
                    {
                        crate::ui::motion::apply_bubble_enter(msg_el, ui.new_bubble_enter.progress())
                    } else {
                        msg_el
                    }
                }
                HistoryMessageRole::Assistant => render_assistant_message(
                    &row_data.key,
                    id,
                    *status,
                    body,
                    at.as_deref(),
                    images,
                    files,
                    annotations,
                    session_id,
                    tokens,
                    md_style,
                    reduced_motion,
                    ui,
                    annotations_ui,
                    session_images,
                    cb,
                ),
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn render_user_message<S: 'static>(
    item_key: &str,
    message_id: &str,
    status: TurnStatus,
    body_text: &str,
    branch: Option<&BranchInfo>,
    at: Option<&str>,
    images: &[ImageAttachment],
    files: &[String],
    sent_anns: &[MessageAnnotation],
    skills: &[SkillReference],
    is_first: bool,
    session_id: &str,
    can_edit: bool,
    tokens: &ThemeTokens,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    session_images: &BTreeMap<String, Pixels>,
    cb: &ConvCb<S>,
    inline_lens: &EditLens<S>,
) -> El {
    let lines: Vec<&str> = body_text.trim_end().lines().collect();
    let hidden = lines.len().saturating_sub(USER_PREVIEW_LINE_COUNT);
    let expanded = ui.expanded_keys.contains(item_key);
    let shown = if hidden > 0 && !expanded {
        lines[..USER_PREVIEW_LINE_COUNT].join("\n")
    } else {
        body_text.to_owned()
    };
    let has_content = !body_text.trim().is_empty()
        || !images.is_empty()
        || !files.is_empty()
        || status == TurnStatus::Failed;
    let is_editing = can_edit && ui.editing_message_id.as_deref() == Some(message_id);
    let mut stack = col().w_full().gap(4.0).pt(if is_first { 0.0 } else { 14.0 });

    let cb_ann = std::rc::Rc::clone(cb);
    if let Some(sent) = sent_annotations_view(
        item_key,
        sent_anns,
        !has_content,
        tokens,
        annotations_ui,
        move |s: &mut S, a| cb_ann(s, ConversationAction::Annotation(a)),
    ) {
        stack = stack.child(sent);
    }

    if is_editing {
        let (mid, mid_k, draft_text, cb_c, cb_s, cb_k, lens, lens_k) = (
            message_id.to_owned(),
            message_id.to_owned(),
            ui.inline_edit.text.clone(),
            std::rc::Rc::clone(cb),
            std::rc::Rc::clone(cb),
            std::rc::Rc::clone(cb),
            std::rc::Rc::clone(inline_lens),
            std::rc::Rc::clone(inline_lens),
        );
        let submitting = ui.inline_edit_submitting;
        let ring = color_mix_srgb(tokens.accent, tokens.line_strong, 0.5);
        let mut editor_col = col()
            .key(format!("inline-edit-{message_id}"))
            .w_full()
            .max_w(540.0)
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .radius(16.0)
            .continuous_corners()
            .fill(tokens.card)
            .border(1.0, ring)
            .focus_within_ring(1.0, -1.0, ring)
            .focus_ring_radius(16.0)
            .child(auto_grow(
                text_input(&ui.inline_edit, TextStyle::new(tokens.message_font_size, 400.0).lh(22.5))
                    .key(format!("inline-edit-input-{message_id}"))
                    .w_full()
                    .label("编辑消息内容")
                    .color(tokens.message_ink)
                    .disabled(submitting)
                    .on_edit(move |s: &mut S| lens(s))
                    .on_input_key(move |s: &mut S, ev: &KeyEvent, _| {
                        if ev.key == Key::Escape {
                            cb_k(s, ConversationAction::CancelEditMessage);
                            return true;
                        }
                        if ev.key == Key::Enter
                            && !ev.mods.shift
                            && !ev.mods.ctrl
                            && !ev.mods.alt
                            && !submitting
                            && lens_k(s).preedit().is_none()
                        {
                            let t = lens_k(s).text.clone();
                            cb_k(
                                s,
                                ConversationAction::SubmitEditMessage { message_id: mid_k.clone(), text: t },
                            );
                            return true;
                        }
                        false
                    }),
                1,
                8,
            ));
        if let Some(err) = ui.inline_edit_error.as_deref() {
            editor_col = editor_col.child(
                text(err)
                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                    .color(tokens.danger_ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
        let editor = apply_shadows(
            editor_col.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(el().grow(1.0))
                    .child(
                        el().h(26.0)
                            .px(10.0)
                            .radius(RADIUS_MD)
                            .fill(tokens.surface_muted)
                            .hover_fill(tokens.soft_fill_hover)
                            .press_scale(0.96)
                            .cursor(Cursor::Pointer)
                            .center()
                            .on_press(move |s: &mut S| cb_c(s, ConversationAction::CancelEditMessage))
                            .child(txt("取消", 12.5, 500.0, tokens.ink_soft)),
                    )
                    .child(
                        el().h(26.0)
                            .px(12.0)
                            .radius(RADIUS_MD)
                            .fill(tokens.accent)
                            .hover_fill(tokens.accent.alpha(0.88))
                            .press_scale(0.96)
                            .opacity(if submitting { 0.6 } else { 1.0 })
                            .cursor(if submitting {
                                Cursor::Default
                            } else {
                                Cursor::Pointer
                            })
                            .center()
                            .on_press(move |s: &mut S| {
                                if !submitting {
                                    cb_s(
                                        s,
                                        ConversationAction::SubmitEditMessage {
                                            message_id: mid.clone(),
                                            text: draft_text.clone(),
                                        },
                                    );
                                }
                            })
                            .child(txt(
                                if submitting { "发送中…" } else { "发送" },
                                12.5,
                                500.0,
                                tokens.ink_on_accent,
                            )),
                    ),
            ),
            &tokens.shadows.soft,
        );
        stack = stack.child(row().w_full().min_w(0.0).child(el().grow(1.0).min_w(0.0)).child(editor));
    } else if has_content {
        let mut bubble = col()
            .max_w(540.0)
            .min_w(0.0)
            .shrink_by(1.0)
            .px(16.0)
            .py(10.0)
            .gap(6.0)
            .radius(RADIUS_PORCELAIN)
            .continuous_corners()
            .fill(if status == TurnStatus::Failed {
                tokens.danger_soft
            } else {
                tokens.user_bubble_bg
            })
            .border(if status == TurnStatus::Failed { 1.0 } else { 0.0 }, tokens.danger.alpha(0.22));
        if !images.is_empty() {
            let (sid_i, cb_i) = (session_id.to_owned(), std::rc::Rc::clone(cb));
            let on_img: super::cards::OpenImageCb<S> = Rc::new(move |s: &mut S, img| {
                cb_i(s, ConversationAction::OpenImage { session_id: sid_i.clone(), image: img });
            });
            bubble = bubble.child(attached_images_view(images, session_id, session_images, tokens, &on_img));
        }
        if let Some(chips) = file_chips_view(files, tokens) {
            bubble = bubble.child(chips);
        }
        if !shown.is_empty() {
            bubble = bubble.child(render_user_text(&shown, skills, tokens, cb));
        }
        if hidden > 0 {
            let (tk, cb_t) = (item_key.to_owned(), std::rc::Rc::clone(cb));
            let label = if expanded {
                "收起".to_owned()
            } else {
                format!("展开全文 · 还有 {hidden} 行")
            };
            bubble = bubble.child(
                el().key(format!("user-expand-{message_id}"))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| {
                        cb_t(s, ConversationAction::ToggleExpanded { key: tk.clone() });
                    })
                    .child(txt(label, tokens.block_font_size, 500.0, tokens.user_bubble_ink.alpha(0.8))),
            );
        }
        stack = stack.child(row().w_full().min_w(0.0).child(el().grow(1.0).min_w(0.0)).child(bubble));
    }

    if !is_editing {
        let show_meta =
            ui.hovered_user_msg.as_deref() == Some(message_id) || branch.is_some_and(|b| b.total > 1);
        let meta_row = row().w_full().h(20.0).pr(2.0).center_y();
        let meta_row = if show_meta {
            let mut meta = row().gap(4.0).center_y();
            if let Some(ts) = at {
                meta = meta.child(txt(format_clock(ts), tokens.meta_font_size, 400.0, tokens.ink_faint));
            }
            if !body_text.is_empty() {
                let (cid, cb_cp) = (format!("copy-user-{message_id}"), std::rc::Rc::clone(cb));
                let on_copied: super::cards::StrCb<S> =
                    Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k }));
                meta = meta.child(copy_button(
                    cid.clone(),
                    body_text.to_owned(),
                    "复制",
                    ui.copied_key.get().map(String::as_str) == Some(cid.as_str()),
                    tokens,
                    &on_copied,
                ));
            }
            if can_edit && let Some(br) = branch.filter(|b| b.total > 1) {
                meta = meta.child(render_branch_switcher(br, session_id, tokens, cb));
            }
            if can_edit {
                let (mid, orig, cb_e) = (message_id.to_owned(), body_text.to_owned(), std::rc::Rc::clone(cb));
                meta = meta.child(icon_btn(
                    format!("user-edit-btn-{message_id}"),
                    20.0,
                    5.0,
                    "编辑消息",
                    false,
                    icons::pencil(12.5, tokens.ink_faint, 1.8),
                    Rc::new(move |s: &mut S, _| {
                        cb_e(
                            s,
                            ConversationAction::StartEditMessage {
                                message_id: mid.clone(),
                                text: orig.clone(),
                            },
                        );
                    }),
                ));
            }
            meta_row.child(el().grow(1.0)).child(meta)
        } else {
            meta_row
        };
        stack = stack.child(meta_row);
    }
    let (id_h, cb_h) = (message_id.to_owned(), std::rc::Rc::clone(cb));
    stack.key(item_key.to_owned()).on_hover_change(move |s: &mut S, inside: bool, _| {
        cb_h(s, ConversationAction::HoverUserMessage(inside.then(|| id_h.clone())));
    })
}

pub(super) fn render_user_text<S: 'static>(
    display_text: &str,
    skills: &[SkillReference],
    tokens: &ThemeTokens,
    cb: &ConvCb<S>,
) -> El {
    let style = TextStyle::new(tokens.message_font_size, 400.0).lh(22.2);
    if skills.is_empty() {
        return text(display_text.to_owned())
            .font(style)
            .color(tokens.user_bubble_ink)
            .w_full()
            .min_w(0.0)
            .wrap()
            .selectable(true);
    }
    let mut wrap = row().flex_wrap().gap(2.0).center_y();
    for seg in tokenize_skill_message(display_text, skills) {
        wrap = wrap.child(match seg {
            SkillTextSegment::Text { text: t, .. } => {
                text(t).font(style).color(tokens.user_bubble_ink).selectable(true)
            }
            SkillTextSegment::Skill { text: t, skill, .. } => {
                let (cb_o, path) = (std::rc::Rc::clone(cb), skill.path);
                el().px(4.0)
                    .radius(5.0)
                    .fill(tokens.accent.alpha(0.14))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| cb_o(s, ConversationAction::OpenFile { path: path.clone() }))
                    .child(
                        text(t)
                            .font(TextStyle::new(tokens.message_font_size, 500.0).lh(21.0))
                            .color(tokens.accent_ink),
                    )
            }
        });
    }
    wrap
}

pub(super) fn render_branch_switcher<S: 'static>(
    branch: &BranchInfo,
    session_id: &str,
    tokens: &ThemeTokens,
    cb: &ConvCb<S>,
) -> El {
    let prev = (branch.index >= 2)
        .then(|| branch.sibling_entry_ids.get((branch.index - 2) as usize))
        .flatten()
        .cloned();
    let next = branch.sibling_entry_ids.get(branch.index as usize).cloned();
    let (sid_p, sid_n, cb_p, cb_n) = (
        session_id.to_owned(),
        session_id.to_owned(),
        std::rc::Rc::clone(cb),
        std::rc::Rc::clone(cb),
    );
    row()
        .gap(2.0)
        .center_y()
        .child(icon_btn(
            format!("br-prev-{session_id}"),
            20.0,
            5.0,
            "上一个分支",
            false,
            icons::chevron_left(13.0, tokens.ink_faint, 1.75),
            Rc::new(move |s: &mut S, _| {
                if let Some(entry_id) = prev.clone() {
                    cb_p(s, ConversationAction::SwitchBranch { session_id: sid_p.clone(), entry_id });
                }
            }),
        ))
        .child(txt(format!("{} / {}", branch.index, branch.total), 11.0, 400.0, tokens.ink_faint))
        .child(icon_btn(
            format!("br-next-{session_id}"),
            20.0,
            5.0,
            "下一个分支",
            false,
            icons::chevron_right(13.0, tokens.ink_faint, 1.75),
            Rc::new(move |s: &mut S, _| {
                if let Some(entry_id) = next.clone() {
                    cb_n(s, ConversationAction::SwitchBranch { session_id: sid_n.clone(), entry_id });
                }
            }),
        ))
}
