//! Native Rune port of Singularity's bottom composer (`Composer.tsx`, `ContextCapsules.tsx`,
//! `composer.css`, `annotations.css`, `images.css`).

mod capsules;
mod popups;

use std::collections::BTreeMap;
use std::path::PathBuf;

use protocol::{ContextGroup, SessionPhase, SkillMetadata};
use rune::{
    ClipboardContent, Color, El, EnterKeyHint, Key, Pixels, TextEdit, TextStyle, auto_grow, col, el, row,
    text_input,
};

use crate::state::AppStore;
use crate::state::drafts::{InputTrigger, input_trigger};
use crate::state::sync::selected_session_phase;
use crate::state::workspace::workspace_key;
use crate::theme::{CONVERSATION_MAX_WIDTH, FONT_SIZE_MESSAGE, RADIUS_COMPOSER, ThemeTokens, shadow};

use super::motion::{PopoverAnim, PopoverSpec, clamp_dt, ease_cubic_bezier_y};
use super::primitives::{icon_button, up_down_chevron};

pub use capsules::capsule_popover_view;
use capsules::context_capsules_bar;
use popups::{
    SendMode, build_candidate_popup, clamp_char_boundary, composer_toolbar, draft_annotations_tray,
    draft_images_row, file_chips_row, resolve_skill_fallback,
};

pub(super) const CANDIDATE_ROW_HEIGHT: f32 = 33.0;
pub(super) const CANDIDATE_MAX_HEIGHT: f32 = 240.0;
pub(super) const DUR_CHECKBOX_SCALE: f64 = 0.180;
const CAPSULE_POPOVER_SPEC: PopoverSpec = PopoverSpec {
    open_alpha_dur: 0.180,
    open_transform_dur: 0.230,
    open_alpha_bezier: [0.0, 0.0, 0.58, 1.0],
    open_transform_bezier: [0.22, 1.14, 0.36, 1.0],
    open_dx: 0.0,
    open_dy: 8.0,
    open_scale: 0.94,
    close_alpha_dur: 0.120,
    close_transform_dur: 0.125,
    close_alpha_bezier: [0.32, 0.0, 0.67, 0.0],
    close_transform_bezier: [0.32, 0.0, 0.67, 0.0],
    close_dx: 0.0,
    close_dy: 8.0,
    close_scale: 0.94,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapsulePopover {
    Project,
    Group(ContextGroup),
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct ComposerUi {
    pub input: TextEdit,
    pub suggestions_open: bool,
    pub suggestion_index: usize,
    pub annotations_expanded: bool,
    pub open_capsule: Option<CapsulePopover>,
    pub capsule_visible_kind: Option<CapsulePopover>,
    capsule_anim: PopoverAnim,
    pub capsule_time_sec: f64,
    pub capsule_rects: Vec<(CapsulePopover, [f32; 4])>,
    pub capsule_popover_size: Option<[f32; 2]>,
    pub capsule_toggle_anim: BTreeMap<String, (f64, bool)>,
    pub model_trigger_rect: Option<[f32; 4]>,
    pub skill_candidates: Vec<SkillMetadata>,
    pub file_candidates: Vec<String>,
    pub decoded_images: BTreeMap<String, Pixels>,
    pub busy_spin_sec: f32,
    pub drop_hovered: bool,
    pub popup_enter: super::motion::EnterAnim,
    pub pending_focus_input: bool,
}

impl Default for ComposerUi {
    fn default() -> Self {
        Self {
            input: TextEdit::default(),
            suggestions_open: true,
            suggestion_index: 0,
            annotations_expanded: false,
            open_capsule: None,
            capsule_visible_kind: None,
            capsule_anim: PopoverAnim::default(),
            capsule_time_sec: 0.0,
            capsule_rects: Vec::new(),
            capsule_popover_size: None,
            capsule_toggle_anim: BTreeMap::new(),
            model_trigger_rect: None,
            skill_candidates: Vec::new(),
            file_candidates: Vec::new(),
            decoded_images: BTreeMap::new(),
            busy_spin_sec: 0.0,
            drop_hovered: false,
            popup_enter: super::motion::EnterAnim::settled(super::motion::DUR_FADE),
            pending_focus_input: false,
        }
    }
}

impl ComposerUi {
    pub fn is_capsule_visible(&self) -> bool {
        self.capsule_visible_kind.is_some() && self.capsule_anim.is_visible()
    }

    pub fn set_capsule_open(&mut self, next: Option<CapsulePopover>, rm: bool) {
        if self.open_capsule == next {
            return;
        }
        self.open_capsule = next;
        match next {
            Some(kind) => {
                self.capsule_visible_kind = Some(kind);
                self.capsule_popover_size = None;
                self.capsule_anim.set_open(true, rm);
            }
            None => {
                self.capsule_anim.set_open(false, rm);
                if !self.capsule_anim.is_visible() {
                    self.capsule_visible_kind = None;
                }
            }
        }
    }

    /// Closes an open `Group` popover if the latest context preview dropped all modules in that group.
    pub fn close_empty_group_popover(&mut self, store: &AppStore, rm: bool) {
        if let Some(CapsulePopover::Group(g)) = self.open_capsule
            && !store.active_context_modules().iter().any(|m| m.group == g)
        {
            self.set_capsule_open(None, rm);
        }
    }

    pub fn capsule_rect(&self, kind: CapsulePopover) -> Option<[f32; 4]> {
        self.capsule_rects.iter().find(|(k, _)| *k == kind).map(|(_, r)| *r)
    }

    pub fn record_capsule_toggle(&mut self, module_id: &str, now_on: bool, rm: bool) {
        if !rm {
            self.capsule_toggle_anim.insert(module_id.to_owned(), (self.capsule_time_sec, now_on));
        }
    }

    /// Returns `(opacity, dy_px, scale)` matching `composer.css:100-135`.
    pub fn capsule_motion(&self) -> (f32, f32, f32) {
        let (opacity, _, dy, scale) = self.capsule_anim.motion(&CAPSULE_POPOVER_SPEC);
        (opacity, dy, scale)
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn checkbox_anim(&self, module_id: &str, on: bool) -> (f32, f32) {
        let Some(&(start, target_on)) = self.capsule_toggle_anim.get(module_id) else {
            return (1.0, if on { 1.0 } else { 0.0 });
        };
        let p = ((self.capsule_time_sec - start) / DUR_CHECKBOX_SCALE).clamp(0.0, 1.0);
        let e = ease_cubic_bezier_y(0.16, 1.0, 0.3, 1.0, p) as f32;
        if target_on {
            let draw_p = ((self.capsule_time_sec - start - 0.045) / 0.16).clamp(0.0, 1.0) as f32;
            (0.6 + 0.4 * e, draw_p)
        } else {
            (1.0 - 0.4 * e, (1.0 - e).clamp(0.0, 1.0))
        }
    }

    /// Advances the busy send-button spinner clock ONLY while `Compacting | Stopping`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn tick_busy(&mut self, dt_sec: f64, is_busy: bool, rm: bool) -> bool {
        if !is_busy || rm {
            return false;
        }
        self.busy_spin_sec = (self.busy_spin_sec + clamp_dt(dt_sec) as f32) % 0.75;
        true
    }

    /// Advances capsule popover open/close, popup enter, and checkbox scale animations.
    pub fn tick_capsule(&mut self, dt_sec: f64, rm: bool) -> bool {
        let dt = clamp_dt(dt_sec);
        let mut active = self.popup_enter.tick_with_reduced(dt, rm);
        let pop_active = self.capsule_anim.tick(dt, &CAPSULE_POPOVER_SPEC, rm);
        if pop_active && !self.capsule_anim.is_visible() {
            self.capsule_visible_kind = None;
        }
        active |= pop_active;
        let animating_checks = !self.capsule_toggle_anim.is_empty();
        if animating_checks {
            if rm {
                self.capsule_toggle_anim.clear();
            } else {
                self.capsule_time_sec += dt;
                let now = self.capsule_time_sec;
                self.capsule_toggle_anim
                    .retain(|_, &mut (start, _)| now - start < DUR_CHECKBOX_SCALE + 0.05);
            }
            active = true;
        }
        active
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerAction {
    DraftChanged,
    Submit,
    Abort,
    Attach,
    DropFiles(Vec<PathBuf>),
    PasteImagePng { png: Vec<u8>, width: u32, height: u32 },
    SetDropHover(bool),
    OpenImage { name: String, data_url: String },
    RemoveImage(usize),
    RemoveFile(usize),
    RetrySkills,
    RetryContextPreview,
    ToggleAnnotationsTray,
    ClearAnnotations,
    JumpToAnnotation(String),
    RemoveAnnotation(String),
    SelectSkillCandidate { name: String, start: usize, end: usize },
    SelectFileCandidate { path: String, start: usize, end: usize },
    MoveSuggestion(isize),
    AcceptActiveSuggestion,
    DismissSuggestions,
    ToggleModelPicker,
    ToggleCapsulePopover(CapsulePopover),
    CloseCapsulePopover,
    SelectWorkspace(String),
    AddWorkspace,
    ToggleContextModule { module_id: String, enabled: bool },
    ModelTriggerLayout([f32; 4]),
    CapsuleLayout { capsule: CapsulePopover, rect: [f32; 4] },
    CapsulePopoverSize([f32; 2]),
}

pub(super) fn chevron(up_or_down: bool, size: f32, color: Color) -> El {
    up_down_chevron(up_or_down, size, color, 1.8, super::motion::capsule_chevron_anim())
}

pub(super) fn circle_x<S: 'static>(
    key: &str,
    size: f32,
    bg: Color,
    hover: Color,
    icon_el: El,
    label: &str,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    icon_button(size, size * 0.5, label, hover, icon_el, on_press).key(key).fill(bg)
}

pub fn insert_trigger_candidate(edit: &mut TextEdit, start: usize, end: usize, replacement: &str) {
    let s = clamp_char_boundary(&edit.text, start);
    let e = clamp_char_boundary(&edit.text, end.max(s));
    let mut next = String::with_capacity(edit.text.len() + replacement.len());
    next.push_str(&edit.text[..s]);
    next.push_str(replacement);
    next.push_str(&edit.text[e..]);
    edit.anchor = s + replacement.len();
    edit.focus = edit.anchor;
    edit.text = next;
}

pub fn active_composer_trigger(ui: &ComposerUi) -> Option<InputTrigger> {
    input_trigger(&ui.input.text, clamp_char_boundary(&ui.input.text, ui.input.focus))
}

/// Renders the bottom composer region (context capsules, candidate popup, and rounded card).
pub fn composer_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    model_picker_open: bool,
    win_size: (f32, f32),
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + Clone + 'static,
) -> El {
    let draft = store.input_draft();
    let session_id = store.active_session_id();
    let pending_q = store.sync.session.as_ref().is_some_and(|s| s.runtime.pending_question.is_some());
    let input_disabled = store.draft_key().is_none() || !store.drafts.is_hydrated();
    let phase = selected_session_phase(&store.sync, session_id);
    let busy = matches!(phase, SessionPhase::Running | SessionPhase::Compacting | SessionPhase::Stopping);
    let submission = store.submission_state();
    let has_content = !ui.input.text.trim().is_empty() || draft.has_attachments();
    let shows_stop = busy && (pending_q || !has_content);
    let can_send = !shows_stop
        && (submission.can_submit || (submission.blocked_reason.is_none() && has_content && !input_disabled));

    let skill_fb = resolve_skill_fallback(store, ui);
    let trig = (!pending_q).then(|| active_composer_trigger(ui)).flatten();
    let approx_anchor_top = if session_id.is_none() {
        win_size.1 * 0.44
    } else {
        win_size.1 - 150.0
    };
    let cand_max_h = (approx_anchor_top - 52.0).clamp(60.0, CANDIDATE_MAX_HEIGHT);
    let ws_skills_error = store
        .active_workspace()
        .and_then(|ws| store.skills_errors.get(&workspace_key(ws)))
        .map(String::as_str);
    let skills_loading = store.active_workspace().is_some()
        && skill_fb.is_none()
        && ui.skill_candidates.is_empty()
        && ws_skills_error.is_none();
    let popup = ui
        .suggestions_open
        .then(|| {
            trig.and_then(|t| {
                build_candidate_popup(
                    &t,
                    &ui.skill_candidates,
                    skill_fb.as_ref(),
                    skills_loading,
                    ws_skills_error,
                    &ui.file_candidates,
                    ui.suggestion_index,
                    cand_max_h,
                    tokens,
                    on_action.clone(),
                )
            })
        })
        .flatten();
    let has_popup = popup.is_some();
    let has_cands = popup.as_ref().is_some_and(|(_, _, count)| *count > 0);

    let (on_chg, on_key, on_sub, on_paste, edit_for_key, edit_for_paste) = (
        on_action.clone(),
        on_action.clone(),
        on_action.clone(),
        on_action.clone(),
        on_edit.clone(),
        on_edit.clone(),
    );
    let field = text_input(&ui.input, TextStyle::new(FONT_SIZE_MESSAGE, 400.0).lh(21.7))
        .key("composer-input")
        .w_full()
        .label("任务说明")
        .placeholder("输入任务或 / 调用技能", tokens.ink_faint)
        .color(tokens.ink)
        .caret_color(tokens.ink)
        .enter_key_hint(EnterKeyHint::Send)
        .no_focus_ring()
        .disabled(input_disabled)
        .on_edit(on_edit)
        .on_input_change(move |s: &mut S, _tx| on_chg(s, ComposerAction::DraftChanged))
        .on_paste_content(move |s: &mut S, content: &ClipboardContent, _tx| {
            if let Some(img) = content.image() {
                let (w, h) = img.size();
                on_paste(
                    s,
                    ComposerAction::PasteImagePng {
                        png: img.png().to_vec(),
                        width: w,
                        height: h,
                    },
                );
            } else if !content.files().is_empty() {
                on_paste(s, ComposerAction::DropFiles(content.files().to_vec()));
            } else if !content.text().is_empty() {
                let ed = edit_for_paste(s);
                let (a, b) = (ed.anchor.min(ed.focus), ed.anchor.max(ed.focus));
                let sa = clamp_char_boundary(&ed.text, a);
                let sb = clamp_char_boundary(&ed.text, b);
                ed.text.replace_range(sa..sb, content.text());
                let next = sa + content.text().len();
                ed.anchor = next;
                ed.focus = next;
                on_paste(s, ComposerAction::DraftChanged);
            }
        })
        .on_input_key(move |s: &mut S, ev, _tx| {
            if edit_for_key(s).preedit().is_some() {
                return false;
            }
            if ev.key == Key::Escape && has_popup {
                on_key(s, ComposerAction::DismissSuggestions);
                return true;
            }
            if !has_cands {
                return false;
            }
            match ev.key {
                Key::Down => {
                    on_key(s, ComposerAction::MoveSuggestion(1));
                    true
                }
                Key::Up => {
                    on_key(s, ComposerAction::MoveSuggestion(-1));
                    true
                }
                Key::Tab => {
                    on_key(s, ComposerAction::AcceptActiveSuggestion);
                    true
                }
                Key::Enter if !ev.mods.shift && !ev.mods.alt => {
                    on_key(s, ComposerAction::AcceptActiveSuggestion);
                    true
                }
                _ => false,
            }
        })
        .on_submit(move |s: &mut S, _tx| {
            if can_send {
                on_sub(s, ComposerAction::Submit);
            }
        });

    let mode = if !shows_stop && can_send {
        SendMode::Send
    } else if matches!(phase, SessionPhase::Compacting | SessionPhase::Stopping) {
        SendMode::Busy
    } else if shows_stop {
        SendMode::Stop
    } else {
        SendMode::Idle
    };
    let tb = composer_toolbar(
        store,
        tokens,
        ui,
        input_disabled || pending_q,
        model_picker_open,
        mode,
        on_action.clone(),
    );
    let (on_drop, on_drop_h) = (on_action.clone(), on_action.clone());
    let body = col()
        .key("composer-card")
        .w_full()
        .pt(14.0)
        .pr(7.0)
        .pb(6.0)
        .pl(14.0)
        .radius(RADIUS_COMPOSER)
        .fill(tokens.raised)
        .border(
            if ui.drop_hovered { 1.5 } else { 1.0 },
            if ui.drop_hovered {
                tokens.accent
            } else {
                tokens.ink.alpha(0.075)
            },
        )
        .no_focus_ring()
        .on_press(move |_s: &mut S, tx: &mut rune::Tx| {
            if !input_disabled {
                tx.focus("composer-input", false);
            }
        })
        .on_drop_hover(move |s: &mut S, over, _tx| on_drop_h(s, ComposerAction::SetDropHover(over)))
        .on_drop_files(move |s: &mut S, paths, _tx| {
            on_drop(s, ComposerAction::SetDropHover(false));
            on_drop(s, ComposerAction::DropFiles(paths.to_vec()));
        })
        .children((!draft.annotations.is_empty()).then(|| {
            draft_annotations_tray(&draft.annotations, ui.annotations_expanded, tokens, on_action.clone())
        }))
        .children(
            (!draft.images.is_empty())
                .then(|| draft_images_row(&draft.images, &ui.decoded_images, tokens, on_action.clone())),
        )
        .children((!draft.files.is_empty()).then(|| file_chips_row(&draft.files, tokens, on_action.clone())))
        .child(auto_grow(field, 1, 8))
        .child(tb);
    let card = body
        .box_shadow(shadow(1.0, 6.0, 0.0, Color::BLACK.alpha(0.035), false))
        .box_shadow(shadow(0.0, 32.0, 0.0, Color::BLACK.alpha(0.03), false));

    let mut anchor = col().key("composer-card-anchor").w_full().child(card);
    if let Some((p, est_h, _)) = popup {
        let animated = if ui.popup_enter.is_active() {
            let e = super::motion::ease_out(f64::from(ui.popup_enter.progress()));
            p.origin(0.5, 1.0)
                .transform_matrix([1.0, 0.0, 0.0, 1.0, 0.0, 6.0 * (1.0 - e)])
                .scale(0.96 + 0.04 * e)
                .opacity(e)
        } else {
            p
        };
        anchor = anchor.child(el().absolute(0.0, -(est_h + 8.0)).w_full().child(animated));
    }
    let stopped = !busy
        && session_id.is_some()
        && store
            .sync
            .session
            .as_ref()
            .is_some_and(|session| session.summary.status == Some(protocol::TurnStatus::Stopped));
    let region = col()
        .key("composer-region")
        .w_full()
        .max_w(CONVERSATION_MAX_WIDTH)
        .px(24.0)
        .pb(16.0)
        .children(session_id.is_none().then(|| context_capsules_bar(store, tokens, ui, on_action)))
        .children(
            stopped
                .then(|| super::primitives::lbl("已停止生成", 12.0, 400.0, 18.0, tokens.ink_faint).mb(6.0)),
        )
        .child(anchor);
    row().w_full().center().child(region)
}
