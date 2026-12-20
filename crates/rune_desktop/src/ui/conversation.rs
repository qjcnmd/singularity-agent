//! Primary Singularity conversation stream view with rich Markdown, Shiki, RaTeX, Mermaid,
//! activity disclosures, tool/diff/question cards, cross-block selection, and scroll-to-latest.
//!
//! Mirrors `Conversation.tsx`, `TimelineItem.tsx`, `MarkdownBody.tsx`, and `conversation.css`.

use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

use protocol::{
    BackgroundTaskState, BranchInfo, HistoryItem, HistoryMessageRole, ImageAttachment, MessageAnnotation,
    PendingQuestion, SessionPhase, SkillReference, TurnStatus, UserQuestionAnswer, VisibleBackgroundTask,
};
use rune::{
    Color, Cursor, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, auto_grow, col, el, row, text,
    text_input,
};
use rune_kit::{Kit, Markdown, math};

use super::annotations::{
    AnnotationsAction, AnnotationsUi, annotation_badges_view, apply_annotations_action,
    markdown_annotation_highlights, sent_annotations_view,
};
use super::conversation_cards::{
    EditLens, QuestionCardEvent, activity_group_icon, attached_images_view, copy_button, expand_chevron,
    file_chips_view, icon_btn, mono_txt, question_panel_view, running_shimmer_text, step_tone_color,
    tool_card_view, turn_changes_card, turn_tone_color, txt, typing_indicator,
};
use crate::icons;
use crate::state::activity::summarize_activity;
use crate::state::annotations::DraftAnnotation;
use crate::state::copy::{COMPACTION_COMPLETED, COMPACTION_FAILED};
use crate::state::drafts::{SkillTextSegment, tokenize_skill_message};
use crate::state::timeline::{
    ActivityRow, ActivityRowItem, TerminalStatus, TimelineItem, TimelineRow, compaction_result_text,
};
use crate::state::workspace::{FileTab, MarkdownLinkTarget, classify_markdown_href, workspace_key};
use crate::state::{AppStore, LoadStatus, QuestionDraft, origin_control, origin_session, pending_key};
use crate::theme::{
    CONVERSATION_MAX_WIDTH, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_PORCELAIN, RADIUS_SM, ThemeTokens,
    apply_shadows, build_markdown_style, color_mix_srgb,
};

const USER_PREVIEW_LINE_COUNT: usize = 8;

type ConvCb<S> = Rc<dyn Fn(&mut S, ConversationAction)>;

/// Ephemeral UI state owned by the conversation stream view.
#[derive(Debug, Default)]
pub struct ConversationUi {
    pub expanded_keys: BTreeSet<String>,
    pub toggled_activity_groups: BTreeSet<String>,
    pub mermaid_source_shown: BTreeSet<String>,
    pub editing_message_id: Option<String>,
    pub inline_edit: TextEdit,
    pub question_custom_edit: TextEdit,
    pub copied_key: Option<String>,
    pub hovered_user_msg: Option<String>,
    pub hovered_turn_key: Option<String>,
    pub hovered_step_key: Option<String>,
    pub anim_time_sec: f32,
    pub away_from_latest: bool,
    pub scroll_to_latest_seq: u64,
}

impl ConversationUi {
    /// Advances the typing dots / running shimmer clock ONLY while an active indicator exists.
    pub fn tick(&mut self, store: &AppStore, dt_sec: f32) -> bool {
        let tasks = store.active_background_tasks();
        let active = store.active_timeline().iter().any(|row| {
            let TimelineItem::ActivityGroup { rows } = &row.item else {
                return false;
            };
            rows.iter().any(|r| match &r.item {
                ActivityRowItem::Typing => true,
                ActivityRowItem::History(h) => match h.as_ref() {
                    HistoryItem::Thinking { status: TurnStatus::Running, .. }
                    | HistoryItem::CompactionResult { status: TurnStatus::Running, .. } => true,
                    HistoryItem::Tool { name, status, args, result, .. } => {
                        crate::state::activity::tool_display(name, *status, args, result.as_ref(), tasks)
                            .status
                            == protocol::ToolStatus::Running
                    }
                    _ => false,
                },
                ActivityRowItem::Terminal { .. } => false,
            })
        });
        if !active {
            return false;
        }
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        self.anim_time_sec = (self.anim_time_sec + dt) % 60.0;
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationAction {
    ToggleExpanded { key: String },
    ToggleActivityGroup { key: String },
    ToggleMermaidSource { key: String },
    OpenDiagram { source: String },
    OpenFile { path: String },
    OpenChangedFiles { focus_path: Option<String> },
    OpenExternalUrl { url: String },
    SwitchBranch { session_id: String, entry_id: String },
    StartEditMessage { message_id: String, text: String },
    CancelEditMessage,
    SubmitEditMessage { message_id: String, text: String },
    Copied { key: String },
    CopyDiffText { key: String, text: String },
    HoverUserMessage(Option<String>),
    HoverTurnKey(Option<String>),
    HoverStep(Option<String>),
    RetrySession,
    ReturnToLatest,
    SetAwayFromLatest(bool),
    Question(QuestionCardEvent),
    Annotation(AnnotationsAction),
}

fn toggle_set(set: &mut BTreeSet<String>, key: String) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

/// Applies pure local UI transitions for [`ConversationAction`].
/// Host shell handles RPC actions (`OpenExternalUrl`, `SwitchBranch`, `SubmitEditMessage`,
/// `RetrySession`, `Question(Submit)`).
pub fn apply_conversation_action(
    store: &mut AppStore,
    ui: &mut ConversationUi,
    annotations_ui: &mut AnnotationsUi,
    action: ConversationAction,
    now: Instant,
) {
    match action {
        ConversationAction::ToggleExpanded { key } => toggle_set(&mut ui.expanded_keys, key),
        ConversationAction::ToggleActivityGroup { key } => toggle_set(&mut ui.toggled_activity_groups, key),
        ConversationAction::ToggleMermaidSource { key } => toggle_set(&mut ui.mermaid_source_shown, key),
        ConversationAction::OpenFile { path } => {
            if let Some(cwd) = store.sync.session.as_ref().map(|s| s.summary.cwd.clone()) {
                store.open_file_tab(&path, &cwd, None);
            }
        }
        ConversationAction::OpenChangedFiles { focus_path } => {
            if let Some(cwd) = store.sync.session.as_ref().map(|s| s.summary.cwd.clone()) {
                store.open_changed_files_tab(&cwd, focus_path);
            }
        }
        ConversationAction::StartEditMessage { message_id, text } => {
            ui.editing_message_id = Some(message_id);
            ui.inline_edit = TextEdit::new(text);
        }
        ConversationAction::CancelEditMessage => {
            ui.editing_message_id = None;
            ui.inline_edit = TextEdit::new("");
        }
        ConversationAction::Copied { key } => ui.copied_key = Some(key),
        ConversationAction::HoverUserMessage(id) => ui.hovered_user_msg = id,
        ConversationAction::HoverTurnKey(key) => ui.hovered_turn_key = key,
        ConversationAction::HoverStep(key) => ui.hovered_step_key = key,
        ConversationAction::ReturnToLatest => {
            ui.away_from_latest = false;
            ui.scroll_to_latest_seq += 1;
        }
        ConversationAction::SetAwayFromLatest(away) => ui.away_from_latest = away,
        ConversationAction::Question(event) => apply_question_event(store, ui, event),
        ConversationAction::Annotation(ann) => apply_annotations_action(store, annotations_ui, ann, now),
        ConversationAction::OpenDiagram { .. }
        | ConversationAction::CopyDiffText { .. }
        | ConversationAction::OpenExternalUrl { .. }
        | ConversationAction::SwitchBranch { .. }
        | ConversationAction::SubmitEditMessage { .. }
        | ConversationAction::RetrySession => {}
    }
}

fn empty_question_draft(req: &PendingQuestion) -> QuestionDraft {
    QuestionDraft {
        item_id: req.item_id.clone(),
        index: 0,
        answers: req
            .questions
            .iter()
            .map(|q| UserQuestionAnswer {
                id: q.id.clone(),
                selected: Vec::new(),
                text: String::new(),
                skipped: false,
            })
            .collect(),
    }
}

fn apply_question_event(store: &mut AppStore, ui: &mut ConversationUi, event: QuestionCardEvent) {
    let Some(session) = store.sync.session.as_ref() else {
        return;
    };
    let Some(req) = session.runtime.pending_question.as_ref() else {
        return;
    };
    let entry = store
        .question_drafts
        .entry(session.summary.thread_id.clone())
        .or_insert_with(|| empty_question_draft(req));
    if entry.item_id != req.item_id {
        *entry = empty_question_draft(req);
    }
    let last_idx = req.questions.len().saturating_sub(1);
    match event {
        QuestionCardEvent::ChooseOption {
            question_index,
            label,
            multi_select,
            auto_advance,
            ..
        } => {
            if let Some(ans) = entry.answers.get_mut(question_index) {
                if multi_select {
                    if let Some(pos) = ans.selected.iter().position(|s| s == &label) {
                        ans.selected.remove(pos);
                    } else {
                        ans.selected.push(label);
                    }
                } else {
                    ans.selected = vec![label];
                    ans.text.clear();
                    ui.question_custom_edit = TextEdit::new("");
                }
                ans.skipped = false;
            }
            if auto_advance && entry.index < last_idx {
                entry.index += 1;
            }
        }
        QuestionCardEvent::SetCustomText { question_index, text, .. } => {
            if let Some(ans) = entry.answers.get_mut(question_index) {
                ans.text = text;
                ans.skipped = false;
            }
        }
        QuestionCardEvent::Prev { .. } => entry.index = entry.index.saturating_sub(1),
        QuestionCardEvent::Next { .. } => entry.index = (entry.index + 1).min(last_idx),
        QuestionCardEvent::Skip { question_index, .. } => {
            if let Some(ans) = entry.answers.get_mut(question_index) {
                ans.selected.clear();
                ans.text.clear();
                ans.skipped = true;
            }
            if entry.index < last_idx {
                entry.index += 1;
            }
        }
        QuestionCardEvent::Submit { .. } => {
            if let Some(ans) = entry.answers.get_mut(entry.index)
                && !ui.question_custom_edit.text.is_empty()
            {
                ans.text = ui.question_custom_edit.text.clone();
                ans.skipped = false;
            }
            if entry.index < last_idx {
                entry.index += 1;
                ui.question_custom_edit = TextEdit::new("");
            }
        }
    }
}

/// Renders Singularity's main scrollable conversation stream with cross-block selection support.
#[allow(clippy::too_many_arguments)]
pub fn conversation_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    _math: &math::Client,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    _selection_rects: &[[f32; 4]],
    on_action: impl Fn(&mut S, ConversationAction) + Clone + 'static,
    on_inline_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + Clone + 'static,
    on_question_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + Clone + 'static,
) -> El {
    let cb: ConvCb<S> = Rc::new(on_action);
    let inline_lens: EditLens<S> = Rc::new(on_inline_edit);
    let q_lens: EditLens<S> = Rc::new(on_question_edit);
    let Some(session) = store.sync.session.as_ref() else {
        return render_no_session(store, tokens, &cb);
    };
    let timeline = store.active_timeline();
    let (session_id, cwd) = (session.summary.thread_id.as_str(), session.summary.cwd.as_str());
    let user_home = store.sync.bootstrap.as_ref().and_then(|b| b.user_home.as_deref());
    let (tasks, annotations) = (store.active_background_tasks(), store.active_annotations());
    let can_edit = session.runtime.phase == SessionPhase::Idle
        && !tasks.iter().any(|t| matches!(t.state, BackgroundTaskState::Running));

    let cb_sel = cb.clone();
    let mut doc = col()
        .key(format!("conversation-doc-{session_id}"))
        .w_full()
        .max_w(CONVERSATION_MAX_WIDTH)
        .min_w(0.0)
        .px(24.0)
        .pt(24.0)
        .pb(24.0)
        .gap(10.0)
        .selection_group(true)
        .on_selection_change(move |s: &mut S, change, _| {
            let text = change.selection().map(|sel| sel.text().to_owned());
            cb_sel(
                s,
                ConversationAction::Annotation(AnnotationsAction::SelectionChanged {
                    message_id: None,
                    text,
                }),
            );
        });
    for (idx, row_data) in timeline.iter().enumerate() {
        let prev_key = idx.checked_sub(1).map(|i| timeline[i].key.as_str());
        doc = doc.child(render_timeline_row(
            row_data,
            prev_key,
            idx == 0,
            store,
            cwd,
            user_home,
            session_id,
            tasks,
            annotations,
            can_edit,
            tokens,
            kit,
            ui,
            annotations_ui,
            &cb,
            &inline_lens,
            &q_lens,
        ));
    }
    let cb_far = cb.clone();
    let scroll = col()
        .key("conversation-scroll")
        .w_full()
        .grow(1.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .on_far_from_bottom(48.0, move |s: &mut S, away: bool| {
            cb_far(s, ConversationAction::SetAwayFromLatest(away))
        })
        .child(row().w_full().min_w(0.0).center().child(doc));
    let mut surface = col().key("conversation-surface").w_full().grow(1.0).child(scroll);
    if ui.away_from_latest {
        let cb_j = cb;
        let btn = apply_shadows(
            el().key("return-to-latest")
                .size(34.0, 34.0)
                .radius(RADIUS_PILL)
                .fill(tokens.raised)
                .border(0.75, tokens.line)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("回到最新消息")
                .center()
                .on_press(move |s: &mut S| cb_j(s, ConversationAction::ReturnToLatest))
                .child(icons::arrow_down(16.0, tokens.ink_soft, 1.8)),
            &tokens.shadows.soft,
        );
        surface = surface.child(row().pin(Some(0.0), None, Some(0.0), Some(12.0)).center().child(btn));
    }
    surface
}

fn render_no_session<S: 'static>(store: &AppStore, tokens: &ThemeTokens, cb: &ConvCb<S>) -> El {
    let LoadStatus::Error(msg) = &store.session_load else {
        return el().key("conversation-loading").w_full().grow(1.0);
    };
    let cb_r = cb.clone();
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(10.0)
        .px(24.0)
        .child(txt("任务读取失败", 18.0, 600.0, tokens.ink))
        .children((!msg.is_empty()).then(|| txt(msg, tokens.block_font_size, 400.0, tokens.ink_faint)))
        .child(
            el().key("retry-session-btn")
                .h(32.0)
                .px(14.0)
                .radius(RADIUS_MD)
                .fill(tokens.surface_muted)
                .border(0.75, tokens.line_strong)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("重试读取")
                .center()
                .on_press(move |s: &mut S| cb_r(s, ConversationAction::RetrySession))
                .child(txt("重试读取", 13.0, 500.0, tokens.ink)),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_timeline_row<S: 'static>(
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
    kit: &Kit,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    cb: &ConvCb<S>,
    inline_lens: &EditLens<S>,
    q_lens: &EditLens<S>,
) -> El {
    match &row_data.item {
        TimelineItem::ActivityGroup { rows } => {
            let (hk, cb_h) = (row_data.key.clone(), cb.clone());
            render_activity_group(
                &row_data.key,
                rows,
                store.prefs.steps_default_expanded,
                cwd,
                user_home,
                tasks,
                tokens,
                kit,
                ui,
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
            let (kt, cb_t, cb_c, cb_f, hk, cb_h) =
                (row_data.key.clone(), cb.clone(), cb.clone(), cb.clone(), row_data.key.clone(), cb.clone());
            turn_changes_card(
                &row_data.key,
                edits,
                cwd,
                ui.expanded_keys.contains(&row_data.key),
                has_git,
                visible,
                tokens,
                Rc::new(move |s: &mut S| cb_t(s, ConversationAction::ToggleExpanded { key: kt.clone() })),
                Rc::new(move |s: &mut S, focus_path| {
                    cb_c(s, ConversationAction::OpenChangedFiles { focus_path })
                }),
                Rc::new(move |s: &mut S, path| cb_f(s, ConversationAction::OpenFile { path })),
            )
            .unwrap_or_else(el)
            .on_hover_change(move |s: &mut S, inside, _| {
                cb_h(s, ConversationAction::HoverTurnKey(inside.then(|| hk.clone())));
            })
        }
        TimelineItem::Stats { at } => {
            let hovered = ui.hovered_turn_key.as_deref() == Some(row_data.key.as_str())
                || (prev_key.is_some() && ui.hovered_turn_key.as_deref() == prev_key);
            let (hk, cb_h) = (row_data.key.clone(), cb.clone());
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
            let cb_q = cb.clone();
            question_panel_view(
                &row_data.key,
                request,
                store.question_drafts.get(session_id),
                &ui.question_custom_edit,
                submitting,
                stopping,
                store.action_errors.get(&origin).map(String::as_str),
                tokens,
                Rc::new(move |s: &mut S, ev| cb_q(s, ConversationAction::Question(ev))),
                q_lens.clone(),
            )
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
                HistoryMessageRole::User => render_user_message(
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
                    cb,
                    inline_lens,
                ),
                HistoryMessageRole::Assistant => render_assistant_message(
                    &row_data.key,
                    id,
                    *status,
                    body,
                    at.as_deref(),
                    images,
                    files,
                    annotations,
                    tokens,
                    kit,
                    ui,
                    annotations_ui,
                    cb,
                ),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_user_message<S: 'static>(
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

    let cb_ann = cb.clone();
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
        let (mid, draft_text, cb_c, cb_s, cb_k, lens) = (
            message_id.to_owned(),
            ui.inline_edit.text.clone(),
            cb.clone(),
            cb.clone(),
            cb.clone(),
            inline_lens.clone(),
        );
        let editor = apply_shadows(
            col()
                .key(format!("inline-edit-{message_id}"))
                .w(540.0)
                .px(12.0)
                .py(10.0)
                .gap(8.0)
                .radius(16.0)
                .continuous_corners()
                .fill(tokens.card)
                .border(1.0, color_mix_srgb(tokens.accent, tokens.line_strong, 0.5))
                .child(auto_grow(
                    text_input(&ui.inline_edit, TextStyle::new(tokens.message_font_size, 400.0).lh(22.5))
                        .key(format!("inline-edit-input-{message_id}"))
                        .w_full()
                        .label("编辑消息内容")
                        .color(tokens.message_ink)
                        .on_edit(move |s: &mut S| lens(s))
                        .on_input_key(move |s: &mut S, ev: &KeyEvent, _| {
                            if ev.key == Key::Escape {
                                cb_k(s, ConversationAction::CancelEditMessage);
                                return true;
                            }
                            false
                        }),
                    1,
                    8,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(el().grow(1.0))
                        .child(
                            el().h(26.0)
                                .px(10.0)
                                .radius(RADIUS_MD)
                                .fill(tokens.surface_muted)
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
                                .cursor(Cursor::Pointer)
                                .center()
                                .on_press(move |s: &mut S| {
                                    cb_s(
                                        s,
                                        ConversationAction::SubmitEditMessage {
                                            message_id: mid.clone(),
                                            text: draft_text.clone(),
                                        },
                                    )
                                })
                                .child(txt("发送", 12.5, 500.0, tokens.ink_on_accent)),
                        ),
                ),
            &tokens.shadows.soft,
        );
        stack = stack.child(row().w_full().child(el().grow(1.0)).child(editor));
    } else if has_content {
        let mut bubble = col()
            .max_w(540.0)
            .min_w(0.0)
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
            bubble = bubble.child(attached_images_view(images, tokens));
        }
        if let Some(chips) = file_chips_view(files, tokens) {
            bubble = bubble.child(chips);
        }
        if !shown.is_empty() {
            bubble = bubble.child(render_user_text(&shown, skills, tokens, cb));
        }
        if hidden > 0 {
            let (tk, cb_t) = (item_key.to_owned(), cb.clone());
            let label = if expanded {
                "收起".to_owned()
            } else {
                format!("展开全文 · 还有 {hidden} 行")
            };
            bubble = bubble.child(
                el().key(format!("user-expand-{message_id}"))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| {
                        cb_t(s, ConversationAction::ToggleExpanded { key: tk.clone() })
                    })
                    .child(txt(label, tokens.block_font_size, 500.0, tokens.user_bubble_ink.alpha(0.8))),
            );
        }
        stack = stack.child(row().w_full().child(el().grow(1.0)).child(bubble));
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
                let (cid, cb_cp) = (format!("copy-user-{message_id}"), cb.clone());
                let on_copied: super::conversation_cards::StrCb<S> =
                    Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k }));
                meta = meta.child(copy_button(
                    cid.clone(),
                    body_text.to_owned(),
                    "复制",
                    ui.copied_key.as_deref() == Some(cid.as_str()),
                    tokens,
                    &on_copied,
                ));
            }
            if can_edit && let Some(br) = branch.filter(|b| b.total > 1) {
                meta = meta.child(render_branch_switcher(br, session_id, tokens, cb));
            }
            if can_edit {
                let (mid, orig, cb_e) = (message_id.to_owned(), body_text.to_owned(), cb.clone());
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
    let (id_h, cb_h) = (message_id.to_owned(), cb.clone());
    stack.key(item_key.to_owned()).on_hover_change(move |s: &mut S, inside: bool, _| {
        cb_h(s, ConversationAction::HoverUserMessage(inside.then(|| id_h.clone())));
    })
}

fn render_user_text<S: 'static>(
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
            .max_w(508.0)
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
                let (cb_o, path) = (cb.clone(), skill.path);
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

fn render_branch_switcher<S: 'static>(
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
    let (sid_p, sid_n, cb_p, cb_n) = (session_id.to_owned(), session_id.to_owned(), cb.clone(), cb.clone());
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

#[allow(clippy::too_many_arguments)]
fn render_assistant_message<S: 'static>(
    item_key: &str,
    message_id: &str,
    status: TurnStatus,
    body_text: &str,
    at: Option<&str>,
    images: &[ImageAttachment],
    files: &[String],
    annotations: &[DraftAnnotation],
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    cb: &ConvCb<S>,
) -> El {
    let (streaming, is_error) = (status == TurnStatus::Running, status == TurnStatus::Failed);
    let highlights = if !streaming && !is_error {
        markdown_annotation_highlights(body_text, message_id, annotations, annotations_ui, tokens)
    } else {
        Vec::new()
    };
    let (code_tok, diag_tok, mid_c, mid_d) =
        (tokens.clone(), tokens.clone(), message_id.to_owned(), message_id.to_owned());
    let (copied_c, shown_src, cb_c, cb_d, cb_l) =
        (ui.copied_key.clone(), ui.mermaid_source_shown.clone(), cb.clone(), cb.clone(), cb.clone());
    let code_prefix = format!("copy-code-{message_id}-");
    let copied_for_msg = ui
        .copied_key
        .as_deref()
        .filter(|k| k.starts_with(code_prefix.as_str()))
        .map(str::to_owned);
    let diag_prefix = format!("{message_id}:");
    let shown_src_for_msg: Vec<String> = ui
        .mermaid_source_shown
        .iter()
        .filter(|k| k.starts_with(diag_prefix.as_str()))
        .cloned()
        .collect();

    let md = Markdown::new(body_text)
        .key(format!("md-{message_id}"))
        .style(build_markdown_style(kit, tokens))
        .selectable(true)
        .streaming(streaming)
        .streaming_motion(streaming)
        .highlights(highlights)
        .on_link_key(0u8)
        .on_link(move |s: &mut S, url: &str| match classify_markdown_href(url) {
            MarkdownLinkTarget::External(href) => cb_l(s, ConversationAction::OpenExternalUrl { url: href }),
            MarkdownLinkTarget::File(path) => cb_l(s, ConversationAction::OpenFile { path }),
            MarkdownLinkTarget::None => {}
        })
        .code_frame_key((tokens.dark, tokens.message_font_size.to_bits(), copied_for_msg))
        .code_frame(move |card, frame| {
            let cid = format!("copy-code-{mid_c}-{}", frame.index);
            let cb_cp = cb_c.clone();
            let on_copied: super::conversation_cards::StrCb<S> =
                Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k }));
            let copy_btn = copy_button(
                cid.clone(),
                frame.source.to_owned(),
                "复制代码",
                copied_c.as_deref() == Some(cid.as_str()),
                &code_tok,
                &on_copied,
            );
            if let Some(lang) = frame.language {
                let head = row()
                    .w_full()
                    .pl(12.0)
                    .pr(6.0)
                    .py(4.0)
                    .fill(color_mix_srgb(code_tok.fill_subtle, code_tok.canvas, 0.65))
                    .border_sides([0.0, 0.0, 1.0, 0.0], code_tok.line)
                    .center_y()
                    .child(txt(lang, code_tok.meta_font_size, 400.0, code_tok.ink_faint))
                    .child(el().grow(1.0))
                    .child(copy_btn);
                col()
                    .key(format!("code-{mid_c}-{}", frame.index))
                    .w_full()
                    .radius(RADIUS_LG)
                    .continuous_corners()
                    .clip_rounded(RADIUS_LG)
                    .fill(code_tok.fill_subtle)
                    .border(0.75, code_tok.line)
                    .child(head)
                    .child(card)
            } else {
                el().key(format!("code-{mid_c}-{}", frame.index))
                    .w_full()
                    .radius(RADIUS_LG)
                    .continuous_corners()
                    .clip_rounded(RADIUS_LG)
                    .fill(code_tok.fill_subtle)
                    .border(0.75, code_tok.line)
                    .child(card)
                    .child(el().pin(None, Some(6.0), Some(6.0), None).child(copy_btn))
            }
        })
        .diagram_frame_key((tokens.dark, tokens.message_font_size.to_bits(), shown_src_for_msg))
        .diagram_frame(move |card, frame| {
            let fk = format!("{mid_d}:{}", frame.index);
            let (s_card, s_btn, s_code, fk_t) =
                (frame.source.to_owned(), frame.source.to_owned(), frame.source.to_owned(), fk.clone());
            let show_src = shown_src.contains(&fk);
            let (cb_oc, cb_ob, cb_ts) = (cb_d.clone(), cb_d.clone(), cb_d.clone());
            let tools = row()
                .absolute(0.0, 6.0)
                .w_full()
                .pr(6.0)
                .gap(2.0)
                .center_y()
                .child(el().grow(1.0))
                .child(icon_btn(
                    format!("mermaid-src-{fk}"),
                    26.0,
                    RADIUS_SM,
                    if show_src { "隐藏代码" } else { "查看代码" },
                    false,
                    icons::ellipsis(15.0, diag_tok.ink_faint, 1.8),
                    Rc::new(move |s: &mut S, _| {
                        cb_ts(s, ConversationAction::ToggleMermaidSource { key: fk_t.clone() })
                    }),
                ))
                .child(icon_btn(
                    format!("mermaid-zoom-{fk}"),
                    26.0,
                    RADIUS_SM,
                    "放大查看图",
                    false,
                    icons::maximize_2(14.0, diag_tok.ink_faint, 1.8),
                    Rc::new(move |s: &mut S, _| {
                        cb_ob(s, ConversationAction::OpenDiagram { source: s_btn.clone() })
                    }),
                ));
            let mut wrap = col().key(format!("mermaid-card-{fk}")).w_full().gap(6.0).child(
                col()
                    .w_full()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| {
                        cb_oc(s, ConversationAction::OpenDiagram { source: s_card.clone() })
                    })
                    .child(card)
                    .child(tools),
            );
            if show_src {
                wrap = wrap.child(
                    el().w_full()
                        .px(12.0)
                        .py(10.0)
                        .radius(RADIUS_LG)
                        .fill(diag_tok.fill_subtle)
                        .border(0.75, diag_tok.line)
                        .child(
                            mono_txt(s_code, diag_tok.block_font_size, 20.0, diag_tok.ink_soft)
                                .selectable(true),
                        ),
                );
            }
            wrap
        })
        .build(kit);

    let mut content = col().key(item_key.to_owned()).w_full().gap(8.0);
    let cb_a = cb.clone();
    if !streaming
        && !is_error
        && let Some(badges) =
            annotation_badges_view(annotations, message_id, tokens, annotations_ui, move |s: &mut S, a| {
                cb_a(s, ConversationAction::Annotation(a))
            })
    {
        content = content.child(badges);
    }
    content = content.child(if is_error {
        row()
            .w_full()
            .px(14.0)
            .py(10.0)
            .gap(8.0)
            .radius(RADIUS_PORCELAIN)
            .continuous_corners()
            .fill(tokens.danger_soft)
            .border(1.0, tokens.danger.alpha(0.22))
            .child(icons::circle_alert(15.0, tokens.danger, 1.8))
            .child(el().grow(1.0).child(md))
    } else {
        md
    });
    if !images.is_empty() {
        content = content.child(attached_images_view(images, tokens));
    }
    if let Some(chips) = file_chips_view(files, tokens) {
        content = content.child(chips);
    }
    if let Some(ts) = at {
        let hovered = ui.hovered_turn_key.as_deref() == Some(item_key);
        content = content.child(el().w_full().h(0.0).child(
            el().absolute(0.0, -4.0).opacity(if hovered { 0.82 } else { 0.0 }).child(txt(
                format_clock(ts),
                11.0,
                400.0,
                tokens.ink_faint,
            )),
        ));
    }
    let (hk, cb_h) = (item_key.to_owned(), cb.clone());
    content.on_hover_change(move |s: &mut S, inside, _| {
        cb_h(s, ConversationAction::HoverTurnKey(inside.then(|| hk.clone())));
    })
}

#[allow(clippy::too_many_arguments)]
fn render_activity_group<S: 'static>(
    group_key: &str,
    rows: &[ActivityRow],
    steps_default_expanded: bool,
    cwd: &str,
    user_home: Option<&str>,
    tasks: &[VisibleBackgroundTask],
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &ConversationUi,
    cb: &ConvCb<S>,
) -> El {
    if rows.len() == 1 {
        return col()
            .key(group_key.to_owned())
            .w_full()
            .min_w(0.0)
            .child(render_activity_row(&rows[0], false, cwd, user_home, tasks, tokens, kit, ui, cb));
    }
    let summary = summarize_activity(rows, tasks);
    let expanded = steps_default_expanded ^ ui.toggled_activity_groups.contains(group_key);
    let collapsible = summary.step_count > 0;
    let is_running = summary.status == protocol::ToolStatus::Running;
    let (gk, cb_t) = (group_key.to_owned(), cb.clone());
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
    let mut body = col().w_full().min_w(0.0).pl(16.0).gap(2.0);
    for item in rows {
        body = body.child(render_activity_row(item, true, cwd, user_home, tasks, tokens, kit, ui, cb));
    }
    col().key(group_key.to_owned()).w_full().min_w(0.0).gap(2.0).child(head).child(
        col()
            .key(format!("activity-body-{group_key}"))
            .w_full()
            .min_w(0.0)
            .animated_height_auto(expanded || !collapsible, super::motion::smooth_anim())
            .child(body),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_activity_row<S: 'static>(
    row_item: &ActivityRow,
    in_group: bool,
    cwd: &str,
    user_home: Option<&str>,
    tasks: &[VisibleBackgroundTask],
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &ConversationUi,
    cb: &ConvCb<S>,
) -> El {
    let step_hovered = ui.hovered_step_key.as_deref() == Some(row_item.key.as_str());
    match &row_item.item {
        ActivityRowItem::Typing => typing_indicator(tokens, ui.anim_time_sec),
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
                kit,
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
                    kit,
                    ui,
                    cb,
                )
            }
            HistoryItem::Tool { name, status, args, result, .. } => {
                let (kt, kh, cb_t, cb_h, cb_f, cb_c, cb_cp, cb_cd) = (
                    row_item.key.clone(),
                    row_item.key.clone(),
                    cb.clone(),
                    cb.clone(),
                    cb.clone(),
                    cb.clone(),
                    cb.clone(),
                    cb.clone(),
                );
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
                    ui.copied_key.as_deref(),
                    tokens,
                    kit,
                    Rc::new(move |s: &mut S| cb_t(s, ConversationAction::ToggleExpanded { key: kt.clone() })),
                    Rc::new(move |s: &mut S, over| {
                        cb_h(s, ConversationAction::HoverStep(over.then(|| kh.clone())))
                    }),
                    Rc::new(move |s: &mut S, path| cb_f(s, ConversationAction::OpenFile { path })),
                    Rc::new(move |s: &mut S, focus_path| {
                        cb_c(s, ConversationAction::OpenChangedFiles { focus_path })
                    }),
                    Rc::new(move |s: &mut S, k| cb_cp(s, ConversationAction::Copied { key: k })),
                    Rc::new(move |s: &mut S, k, t| {
                        cb_cd(s, ConversationAction::CopyDiffText { key: k, text: t })
                    }),
                )
            }
            HistoryItem::Message { .. } => el(),
        },
    }
}

struct DisclosureArgs<'a> {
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

fn disclosure_block<S: 'static>(args: DisclosureArgs<'_>, tokens: &ThemeTokens, cb: &ConvCb<S>) -> El {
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
    let (k, kh, cb_t, cb_h) = (item_key.to_owned(), item_key.to_owned(), cb.clone(), cb.clone());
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
            cb_h(s, ConversationAction::HoverStep(over.then(|| kh.clone())))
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
                .animated_height_auto(expanded, super::motion::smooth_anim())
                .child(b),
        );
    }
    block
}

#[allow(clippy::too_many_arguments)]
fn render_thinking_row<S: 'static>(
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
                let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
                collapsed.chars().skip(collapsed.chars().count().saturating_sub(400)).collect::<String>()
            } else {
                trimmed.lines().next().unwrap_or("").to_owned()
            }
        })
        .filter(|s| !s.is_empty());
    let body = (!trimmed.is_empty()).then(|| {
        col().w_full().min_w(0.0).px(10.0).py(4.0).child(
            text(trimmed.to_owned())
                .font(TextStyle::new(tokens.block_font_size, 400.0).lh(20.5))
                .color(tokens.ink_soft)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere()
                .selectable(true),
        )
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

#[allow(clippy::too_many_arguments)]
fn render_compaction_row<S: 'static>(
    item_key: &str,
    status: TurnStatus,
    title: &str,
    content: &str,
    in_group: bool,
    hovered: bool,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &ConversationUi,
    cb: &ConvCb<S>,
) -> El {
    let can_expand = !content.is_empty() && content != title;
    let expanded = can_expand && ui.expanded_keys.contains(item_key);
    let body = can_expand.then(|| {
        col().w_full().min_w(0.0).px(10.0).py(6.0).child(
            Markdown::new(content)
                .key(format!("compact-md-{item_key}"))
                .style(build_markdown_style(kit, tokens))
                .selectable(true)
                .build(kit),
        )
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

fn format_clock(iso: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        let local = dt.with_timezone(&chrono::Local);
        let now = chrono::Local::now();
        let clock = local.format("%H:%M:%S").to_string();
        if local.date_naive() == now.date_naive() {
            return clock;
        }
        return format!("{}/{} {clock}", local.format("%-m"), local.format("%-d"));
    }
    iso.split_once('T').map_or_else(
        || iso.to_owned(),
        |(_, t)| t.trim_end_matches('Z').split('.').next().unwrap_or(t).to_owned(),
    )
}
