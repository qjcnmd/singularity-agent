//! Primary Singularity conversation stream view with rich Markdown, Shiki, RaTeX, Mermaid,
//! activity disclosures, tool/diff/question cards, cross-block selection, and scroll-to-latest.
//!
//! Mirrors `Conversation.tsx`, `TimelineItem.tsx`, `MarkdownBody.tsx`, and `conversation.css`.

mod activity;
mod assistant;
mod cards;
pub(crate) mod question;
mod rows;
#[cfg(test)]
mod tests;
mod tool_cards;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Instant;

use protocol::{
    BackgroundTaskState, HistoryItem, HistoryMessageRole, ImageAttachment, PendingQuestion, SessionPhase,
    TurnStatus, UserQuestionAnswer,
};
use rune::{Cursor, El, GrowthSpec, Pixels, ScrollPos, ScrollSpec, TextEdit, col, el, row};

use super::CachedTheme;
use super::annotations::{
    AnnotationsAction, AnnotationsUi, annotation_badges_view, apply_annotations_action,
    markdown_annotation_highlights, sent_annotations_view,
};
use super::motion::{TimedFlag, clamp_dt_f32};
use super::primitives::toggle_set;
use crate::icons;
use crate::state::annotations::DraftAnnotation;
use crate::state::timeline::{ActivityRowItem, TimelineItem};
use crate::state::{AppStore, LoadStatus, QuestionDraft};
use crate::theme::{CONVERSATION_MAX_WIDTH, RADIUS_MD, RADIUS_PILL, ThemeTokens, apply_shadows};
use protocol::VisibleBackgroundTask;

use cards::{EditLens, txt};

pub use question::QuestionCardEvent;
use rows::render_timeline_row;

pub(super) struct ConvCtx<'a, S: 'static> {
    pub store: &'a AppStore,
    pub theme: &'a CachedTheme,
    pub reduced_motion: bool,
    pub session_id: &'a str,
    pub cwd: &'a str,
    pub user_home: Option<&'a str>,
    pub tasks: &'a [VisibleBackgroundTask],
    pub annotations: &'a [DraftAnnotation],
    pub can_edit: bool,
    pub ui: &'a ConversationUi,
    pub annotations_ui: &'a AnnotationsUi,
    pub session_images: &'a BTreeMap<(String, String), Pixels>,
    pub cb: &'a ConvCb<S>,
    pub inline_lens: &'a EditLens<S>,
}

pub(super) const USER_PREVIEW_LINE_COUNT: usize = 8;

pub(super) type ConvCb<S> = Rc<dyn Fn(&mut S, ConversationAction)>;

/// Ephemeral UI state owned by the conversation stream view.
#[derive(Debug)]
pub struct ConversationUi {
    pub expanded_keys: BTreeSet<String>,
    pub toggled_activity_groups: BTreeSet<String>,
    pub mermaid_source_shown: BTreeSet<String>,
    pub mermaid_menu_key: Option<String>,
    pub hovered_code_key: Option<String>,
    pub editing_message_id: Option<String>,
    pub inline_edit: TextEdit,
    pub inline_edit_submitting: bool,
    pub inline_edit_request_seq: Option<u64>,
    pub inline_edit_error: Option<String>,
    pub pending_focus_key: Option<String>,
    pub question_custom_edit: TextEdit,
    pub copied_key: TimedFlag<String>,
    pub hovered_user_msg: Option<String>,
    pub hovered_turn_key: Option<String>,
    pub hovered_step_key: Option<String>,
    pub anim_time_sec: f32,
    pub away_from_latest: bool,
    pub scroll_to_latest_seq: u64,
    pub seen_session_id: Option<String>,
    pub seen_timeline_keys: BTreeSet<String>,
    seen_timeline_revision: Option<u64>,
    seen_running_tasks: usize,
    cached_has_running_activity: bool,
    pub session_fade: super::motion::EnterAnim,
    pub new_bubble_key: Option<String>,
    pub new_bubble_enter: super::motion::EnterAnim,
    pub question_enter: super::motion::EnterAnim,
    pub question_step_enter: super::motion::EnterAnim,
    pub question_step_dir: f32,
    pub last_question_step: Option<(String, usize)>,
    pub pending_scroll_save: Option<(String, f32)>,
    pub pending_scroll_restore_y: Option<f32>,
    pub step_decode_clock: f32,
    pub step_first_seen: BTreeMap<String, f32>,
}

impl Default for ConversationUi {
    fn default() -> Self {
        Self {
            expanded_keys: BTreeSet::new(),
            toggled_activity_groups: BTreeSet::new(),
            mermaid_source_shown: BTreeSet::new(),
            mermaid_menu_key: None,
            hovered_code_key: None,
            editing_message_id: None,
            inline_edit: TextEdit::default(),
            inline_edit_submitting: false,
            inline_edit_request_seq: None,
            inline_edit_error: None,
            pending_focus_key: None,
            question_custom_edit: TextEdit::default(),
            copied_key: TimedFlag::default(),
            hovered_user_msg: None,
            hovered_turn_key: None,
            hovered_step_key: None,
            anim_time_sec: 0.0,
            away_from_latest: false,
            scroll_to_latest_seq: 0,
            seen_session_id: None,
            seen_timeline_keys: BTreeSet::new(),
            seen_timeline_revision: None,
            seen_running_tasks: 0,
            cached_has_running_activity: false,
            session_fade: super::motion::EnterAnim::settled(super::motion::DUR_BACKDROP),
            new_bubble_key: None,
            new_bubble_enter: super::motion::EnterAnim::settled(0.44),
            question_enter: super::motion::EnterAnim::settled(0.22),
            question_step_enter: super::motion::EnterAnim::settled(0.18),
            question_step_dir: 1.0,
            last_question_step: None,
            pending_scroll_save: None,
            pending_scroll_restore_y: None,
            step_decode_clock: 0.0,
            step_first_seen: BTreeMap::new(),
        }
    }
}

impl ConversationUi {
    /// Clears expired copy checkmark (1.2s) flag without continuous polling.
    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        self.copied_key.clear_expired(clock_sec)
    }

    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        self.copied_key.remaining(clock_sec)
    }

    pub fn step_decode_age(&self, key: &str) -> Option<f32> {
        self.step_first_seen.get(key).map(|&seen| self.step_decode_clock - seen)
    }

    /// Advances typing dots / running shimmer and enter animations ONLY while active.
    pub fn tick(&mut self, store: &AppStore, dt_sec: f32, rm: bool) -> bool {
        let dt_f32 = clamp_dt_f32(dt_sec);
        let dt_f64 = f64::from(dt_f32);
        let mut animating = false;
        animating |= self.session_fade.tick_with_reduced(dt_f64, rm);
        animating |= self.new_bubble_enter.tick_with_reduced(dt_f64, rm);
        animating |= self.question_enter.tick_with_reduced(dt_f64, rm);
        animating |= self.question_step_enter.tick_with_reduced(dt_f64, rm);

        // Track newly appearing sessions, user bubbles, and question cards/steps only once the
        // target session has actually loaded so async history switches never replay decode animations.
        let active_sid = store.sync.session.as_ref().map(|s| s.summary.thread_id.as_str());
        let timeline_rev = store.timeline_revision();
        let session_changed = self.seen_session_id.as_deref() != active_sid;
        let rev_changed = self.seen_timeline_revision != Some(timeline_rev);
        if session_changed {
            self.seen_session_id = active_sid.map(str::to_owned);
            self.seen_timeline_keys.clear();
            self.step_first_seen.clear();
            self.step_decode_clock = 0.0;
            for r in store.active_timeline() {
                self.seen_timeline_keys.insert(r.key.clone());
                if let TimelineItem::ActivityGroup { rows } = &r.item {
                    for ar in rows {
                        self.step_first_seen.insert(ar.key.clone(), -10.0);
                    }
                }
            }
            self.new_bubble_key = None;
            self.new_bubble_enter.snap_settled();
            self.last_question_step = None;
            self.question_custom_edit = TextEdit::default();
            if !rm && active_sid.is_some() {
                self.session_fade.restart();
                animating = true;
            }
        } else if rev_changed && active_sid.is_some() {
            for r in store.active_timeline() {
                if let TimelineItem::ActivityGroup { rows } = &r.item {
                    for ar in rows {
                        self.step_first_seen.entry(ar.key.clone()).or_insert(self.step_decode_clock);
                    }
                }
                if self.seen_timeline_keys.insert(r.key.clone())
                    && !rm
                    && let TimelineItem::History(h) = &r.item
                    && matches!(h.as_ref(), HistoryItem::Message { role: HistoryMessageRole::User, .. })
                {
                    self.new_bubble_key = Some(r.key.clone());
                    self.new_bubble_enter.restart();
                    animating = true;
                }
            }
        }
        if let Some(session) = store.sync.session.as_ref()
            && let Some(req) = session.runtime.pending_question.as_ref()
        {
            let step = store
                .question_drafts
                .get(&session.summary.thread_id)
                .filter(|d| d.item_id == req.item_id)
                .map_or(0, |d| d.index);
            let cur = (req.item_id.clone(), step);
            if self.last_question_step.as_ref() != Some(&cur) {
                let prev = self.last_question_step.take();
                self.last_question_step = Some(cur.clone());
                let synced_text = store
                    .question_drafts
                    .get(&session.summary.thread_id)
                    .filter(|d| d.item_id == req.item_id)
                    .and_then(|d| d.answers.get(step))
                    .map_or("", |a| a.text.as_str());
                if self.question_custom_edit.text != synced_text {
                    self.question_custom_edit = TextEdit::new(synced_text);
                }
                if !rm {
                    match prev {
                        Some((prev_id, prev_step)) if prev_id == cur.0 => {
                            self.question_step_dir = if cur.1 >= prev_step { 1.0 } else { -1.0 };
                            self.question_step_enter.restart();
                            animating = true;
                        }
                        _ => {
                            self.question_step_dir = 1.0;
                            self.question_enter.restart();
                            animating = true;
                        }
                    }
                }
            }
        } else if self.last_question_step.take().is_some() || !self.question_custom_edit.text.is_empty() {
            self.question_custom_edit = TextEdit::default();
        }

        let tasks = store.active_background_tasks();
        let running_tasks = tasks.iter().filter(|t| t.state.is_running()).count();
        if session_changed || rev_changed || running_tasks != self.seen_running_tasks {
            self.seen_timeline_revision = Some(timeline_rev);
            self.seen_running_tasks = running_tasks;
            self.cached_has_running_activity = store.active_timeline().iter().any(|row| {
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
        }
        let has_active_decode = !rm
            && self
                .step_first_seen
                .values()
                .any(|&seen| seen >= 0.0 && (self.step_decode_clock - seen) < cards::STEP_DECODE_MAX_DUR_SEC);
        if has_active_decode || (!rm && self.cached_has_running_activity) {
            self.step_decode_clock += dt_f32;
            animating = true;
        }
        if !rm && self.cached_has_running_activity {
            self.anim_time_sec = (self.anim_time_sec + dt_f32) % 600.0;
            animating = true;
        }
        animating
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConversationAction {
    ToggleExpanded {
        key: String,
    },
    ToggleActivityGroup {
        key: String,
    },
    ToggleMermaidSource {
        key: String,
    },
    ToggleMermaidMenu {
        key: String,
    },
    HoverCodeKey(Option<String>),
    OpenDiagram {
        source: String,
    },
    OpenImage {
        session_id: String,
        image: ImageAttachment,
    },
    ImageVisibilityChanged {
        session_id: String,
        slot_key: String,
        image_id: String,
        visible: bool,
    },
    OpenFile {
        path: String,
    },
    OpenChangedFiles {
        focus_path: Option<String>,
    },
    OpenExternalUrl {
        url: String,
    },
    SwitchBranch {
        session_id: String,
        entry_id: String,
    },
    StartEditMessage {
        message_id: String,
        text: String,
    },
    CancelEditMessage,
    SubmitEditMessage {
        message_id: String,
        text: String,
    },
    Copied {
        key: String,
    },
    HoverUserMessage(Option<String>),
    HoverTurnKey(Option<String>),
    HoverStep {
        key: String,
        over: bool,
    },
    RetrySession,
    ReturnToLatest,
    SetAwayFromLatest(bool),
    ScrollOffsetChanged {
        session_id: String,
        y: f32,
    },
    Question(QuestionCardEvent),
    Annotation(AnnotationsAction),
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
        ConversationAction::ToggleExpanded { key } => toggle_set(&mut ui.expanded_keys, &key),
        ConversationAction::ToggleActivityGroup { key } => toggle_set(&mut ui.toggled_activity_groups, &key),
        ConversationAction::ToggleMermaidSource { key } => {
            ui.mermaid_menu_key = None;
            toggle_set(&mut ui.mermaid_source_shown, &key);
        }
        ConversationAction::ToggleMermaidMenu { key } => {
            if ui.mermaid_menu_key.as_deref() == Some(key.as_str()) {
                ui.mermaid_menu_key = None;
            } else {
                ui.mermaid_menu_key = Some(key);
            }
        }
        ConversationAction::HoverCodeKey(k) => ui.hovered_code_key = k,
        ConversationAction::OpenFile { path } => {
            if let Some(cwd) = store
                .sync
                .session
                .as_ref()
                .map(|s| s.summary.cwd.clone())
                .or_else(|| store.active_workspace().map(str::to_owned))
            {
                store.open_file_tab(&path, &cwd, None);
            }
        }
        ConversationAction::OpenChangedFiles { focus_path } => {
            if let Some(cwd) = store
                .sync
                .session
                .as_ref()
                .map(|s| s.summary.cwd.clone())
                .or_else(|| store.active_workspace().map(str::to_owned))
            {
                store.open_changed_files_tab(&cwd, focus_path);
            }
        }
        ConversationAction::StartEditMessage { message_id, text } => {
            let focus_key = format!("inline-edit-input-{message_id}");
            let len = text.len();
            let mut edit = TextEdit::new(text);
            edit.set_caret(len);
            ui.editing_message_id = Some(message_id);
            ui.inline_edit = edit;
            ui.inline_edit_submitting = false;
            ui.inline_edit_request_seq = None;
            ui.inline_edit_error = None;
            ui.pending_focus_key = Some(focus_key);
        }
        ConversationAction::CancelEditMessage => {
            ui.editing_message_id = None;
            ui.inline_edit = TextEdit::new("");
            ui.inline_edit_submitting = false;
            ui.inline_edit_request_seq = None;
            ui.inline_edit_error = None;
            ui.pending_focus_key = None;
        }
        ConversationAction::Copied { key } => ui.copied_key.set_pending(key),
        ConversationAction::HoverUserMessage(id) => ui.hovered_user_msg = id,
        ConversationAction::HoverTurnKey(key) => ui.hovered_turn_key = key,
        ConversationAction::HoverStep { key, over } => {
            if over {
                ui.hovered_step_key = Some(key);
            } else if ui.hovered_step_key.as_deref() == Some(key.as_str()) {
                ui.hovered_step_key = None;
            }
        }
        ConversationAction::ReturnToLatest => {
            ui.away_from_latest = false;
            ui.scroll_to_latest_seq += 1;
        }
        ConversationAction::SetAwayFromLatest(away) => ui.away_from_latest = away,
        ConversationAction::ScrollOffsetChanged { session_id, y } => {
            ui.pending_scroll_save = Some((session_id, y));
        }
        ConversationAction::Question(event) => {
            let _ = apply_question_event(store, ui, event);
        }
        ConversationAction::Annotation(ann) => apply_annotations_action(store, annotations_ui, ann, now),
        ConversationAction::OpenDiagram { .. }
        | ConversationAction::OpenImage { .. }
        | ConversationAction::ImageVisibilityChanged { .. }
        | ConversationAction::OpenExternalUrl { .. }
        | ConversationAction::SwitchBranch { .. }
        | ConversationAction::SubmitEditMessage { .. }
        | ConversationAction::RetrySession => {}
    }
}

pub(super) fn empty_question_draft(req: &PendingQuestion) -> QuestionDraft {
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

/// Applies question interaction state and returns `Some(answers)` when ready to submit RPC.
pub fn apply_question_event(
    store: &mut AppStore,
    ui: &mut ConversationUi,
    event: QuestionCardEvent,
) -> Option<Vec<UserQuestionAnswer>> {
    let session = store.sync.session.as_ref()?;
    let req = session.runtime.pending_question.as_ref()?;
    let entry = store
        .question_drafts
        .entry(session.summary.thread_id.clone())
        .or_insert_with(|| empty_question_draft(req));
    if entry.item_id != req.item_id {
        *entry = empty_question_draft(req);
    }
    let last_idx = req.questions.len().saturating_sub(1);
    let sync_custom = |ui: &mut ConversationUi, answers: &[UserQuestionAnswer], idx: usize| {
        let t = answers.get(idx).map_or("", |a| a.text.as_str());
        ui.question_custom_edit = TextEdit::new(t);
    };
    let is_answered =
        |a: &UserQuestionAnswer| a.skipped || !a.selected.is_empty() || !a.text.trim().is_empty();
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
                sync_custom(ui, &entry.answers, entry.index);
            }
            None
        }
        QuestionCardEvent::SetCustomText { question_index, text, .. } => {
            if let Some(ans) = entry.answers.get_mut(question_index) {
                ans.text = text;
                if !ans.text.trim().is_empty() {
                    ans.skipped = false;
                }
            }
            None
        }
        QuestionCardEvent::Prev { .. } => {
            if let Some(ans) = entry.answers.get_mut(entry.index) {
                ans.text = ui.question_custom_edit.text.clone();
            }
            entry.index = entry.index.saturating_sub(1);
            sync_custom(ui, &entry.answers, entry.index);
            None
        }
        QuestionCardEvent::Next { .. } => {
            if let Some(ans) = entry.answers.get_mut(entry.index) {
                ans.text = ui.question_custom_edit.text.clone();
            }
            entry.index = (entry.index + 1).min(last_idx);
            sync_custom(ui, &entry.answers, entry.index);
            None
        }
        QuestionCardEvent::Skip { question_index, .. } => {
            if let Some(ans) = entry.answers.get_mut(question_index) {
                ans.selected.clear();
                ans.text.clear();
                ans.skipped = true;
            }
            if entry.index < last_idx {
                entry.index += 1;
                sync_custom(ui, &entry.answers, entry.index);
                None
            } else if let Some(missing_idx) = entry.answers.iter().position(|a| !is_answered(a)) {
                entry.index = missing_idx;
                sync_custom(ui, &entry.answers, entry.index);
                None
            } else {
                Some(entry.answers.clone())
            }
        }
        QuestionCardEvent::Submit { .. } => {
            if let Some(ans) = entry.answers.get_mut(entry.index) {
                let custom = ui.question_custom_edit.text.clone();
                if !custom.trim().is_empty() {
                    ans.text = custom;
                    ans.skipped = false;
                }
            }
            if entry.index < last_idx {
                entry.index += 1;
                sync_custom(ui, &entry.answers, entry.index);
                return None;
            }
            if let Some(missing_idx) = entry.answers.iter().position(|a| !is_answered(a)) {
                entry.index = missing_idx;
                sync_custom(ui, &entry.answers, entry.index);
                return None;
            }
            Some(entry.answers.clone())
        }
    }
}

/// Renders Singularity's main scrollable conversation stream with cross-block selection support.
#[expect(
    clippy::too_many_arguments,
    reason = "flat top-level conversation view entry parameters"
)]
pub fn conversation_view<S: 'static>(
    store: &AppStore,
    theme: &CachedTheme,
    reduced_motion: bool,
    ui: &ConversationUi,
    annotations_ui: &AnnotationsUi,
    session_images: &BTreeMap<(String, String), Pixels>,
    on_action: impl Fn(&mut S, ConversationAction) + Clone + 'static,
    on_inline_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + Clone + 'static,
) -> El {
    let tokens = &theme.tokens;
    let cb: ConvCb<S> = Rc::new(on_action);
    let inline_lens: EditLens<S> = Rc::new(on_inline_edit);
    let Some(session) = store.sync.session.as_ref() else {
        return render_no_session(store, tokens, &cb);
    };
    let timeline = store.active_timeline();
    let (session_id, cwd) = (session.summary.thread_id.as_str(), session.summary.cwd.as_str());
    let user_home = store.sync.bootstrap.as_ref().and_then(|b| b.user_home.as_deref());
    let (tasks, annotations) = (store.active_background_tasks(), store.active_annotations());
    let can_edit = session.runtime.phase == SessionPhase::Idle
        && !tasks.iter().any(|t| matches!(t.state, BackgroundTaskState::Running));
    let ctx = ConvCtx {
        store,
        theme,
        reduced_motion,
        session_id,
        cwd,
        user_home,
        tasks,
        annotations,
        can_edit,
        ui,
        annotations_ui,
        session_images,
        cb: &cb,
        inline_lens: &inline_lens,
    };

    // Per-assistant-message selection_group scopes annotation capture strictly to finished
    // non-error assistant replies while leaving user/thinking/tool text selectable for Ctrl+C.
    let mut doc = col()
        .key(format!("conversation-doc-{session_id}"))
        .w_full()
        .max_w(CONVERSATION_MAX_WIDTH)
        .min_w(0.0)
        .px(24.0)
        .pt(24.0)
        .pb(24.0)
        .gap(10.0);
    if !reduced_motion {
        let mut growth = GrowthSpec::default();
        growth.edge.mask_max = 0.0;
        growth.edge.floor = 0.0;
        growth.edge.clip = false;
        growth.edge.overflow = true;
        doc = doc.growth(growth);
    }
    if ui.session_fade.is_active() {
        doc = doc.opacity(super::motion::ease_out(f64::from(ui.session_fade.progress())));
    }
    for (idx, row_data) in timeline.iter().enumerate() {
        let prev_key = idx.checked_sub(1).map(|i| timeline[i].key.as_str());
        doc = doc.child(render_timeline_row(row_data, prev_key, idx == 0, &ctx));
    }
    let cb_far = std::rc::Rc::clone(&cb);
    let cb_scr = std::rc::Rc::clone(&cb);
    let sid_scr = session_id.to_owned();
    let stick_bottom = ui.cached_has_running_activity
        || ui.new_bubble_enter.is_active()
        || store
            .sync
            .session
            .as_ref()
            .is_some_and(|s| matches!(s.runtime.phase, SessionPhase::Running | SessionPhase::Compacting));
    let scroll = col()
        .key("conversation-scroll")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .center_y()
        .scroll(ScrollSpec { stick_bottom })
        .on_far_from_bottom(48.0, move |s: &mut S, away: bool| {
            cb_far(s, ConversationAction::SetAwayFromLatest(away));
        })
        .on_scroll_offset_state(move |s: &mut S, pos: ScrollPos, _tx| {
            let y = if pos.offset[1] >= (pos.max[1] - 4.0).max(0.0) {
                0.0
            } else {
                pos.offset[1]
            };
            cb_scr(s, ConversationAction::ScrollOffsetChanged { session_id: sid_scr.clone(), y });
        })
        .child(doc);
    let mut surface = col().key("conversation-surface").w_full().grow(1.0).min_w(0.0).child(scroll);
    if ui.away_from_latest {
        let cb_j = cb;
        let btn = apply_shadows(
            el().key("return-to-latest")
                .size(34.0, 34.0)
                .radius(RADIUS_PILL)
                .fill(tokens.raised)
                .border(0.75, tokens.line)
                .hover_fill(tokens.fill)
                .press_fill(tokens.fill_hover)
                .press_scale(0.94)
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

pub(super) fn render_no_session<S: 'static>(store: &AppStore, tokens: &ThemeTokens, cb: &ConvCb<S>) -> El {
    let LoadStatus::Error(msg) = &store.session_load else {
        return el().key("conversation-loading").w_full().grow(1.0);
    };
    let cb_r = std::rc::Rc::clone(cb);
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
