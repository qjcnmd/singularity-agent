//! Native Rune port of Singularity's bottom composer (`Composer.tsx`, `ContextCapsules.tsx`,
//! `composer.css`, `annotations.css`, `images.css`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use protocol::{ContextGroup, ContextModule, ImageUpload, SessionPhase, SkillCatalog, SkillMetadata};
use rune::{
    ClipboardContent, Color, Cursor, El, EnterKeyHint, Key, Pixels, ScrollSpec, SurfaceFit, TextEdit,
    TextStyle, auto_grow, col, el, row, text, text_input,
};
use rune_kit::Kit;

use crate::icons;
use crate::state::AppStore;
use crate::state::annotations::DraftAnnotation;
use crate::state::copy::{CONTEXT_GROUP_ORDER, context_group_label, workspace_name};
use crate::state::drafts::{
    InputTrigger, InputTriggerKind, filter_file_candidates, filter_skill_candidates, input_trigger,
};
use crate::state::models::selected_model;
use crate::state::sync::selected_session_phase;
use crate::state::workspace::{path_base_name, split_path_name_dir, workspace_key};
use crate::theme::{
    CONVERSATION_MAX_WIDTH, FONT_SIZE_BLOCK, FONT_SIZE_MESSAGE, FONT_SIZE_META, RADIUS_COMPOSER,
    RADIUS_PANEL, RADIUS_PILL, ThemeTokens, apply_shadows, color_mix_srgb, hex,
};

use super::model_picker::{PopoverPhase, ease_cubic_bezier_y};

const CANDIDATE_ROW_HEIGHT: f32 = 33.0;
const CANDIDATE_MAX_HEIGHT: f32 = 240.0;
const DUR_CAPSULE_OPEN_ALPHA: f64 = 0.180;
const DUR_CAPSULE_OPEN_TRANSFORM: f64 = 0.230;
const DUR_CAPSULE_CLOSE_ALPHA: f64 = 0.120;
const DUR_CAPSULE_CLOSE_TRANSFORM: f64 = 0.125;
const DUR_CHECKBOX_SCALE: f64 = 0.180;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapsulePopover {
    Project,
    Group(ContextGroup),
}

pub struct ComposerUi {
    pub input: TextEdit,
    pub suggestions_open: bool,
    pub suggestion_index: usize,
    pub annotations_expanded: bool,
    pub open_capsule: Option<CapsulePopover>,
    pub capsule_visible_kind: Option<CapsulePopover>,
    pub capsule_anim_phase: PopoverPhase,
    capsule_anim_start: f64,
    pub capsule_time_sec: f64,
    pub capsule_reduced_motion: bool,
    pub capsule_rects: Vec<(CapsulePopover, [f32; 4])>,
    pub capsule_popover_size: Option<[f32; 2]>,
    pub capsule_toggle_anim: BTreeMap<String, (f64, bool)>,
    pub model_picker_open: bool,
    pub model_trigger_rect: Option<[f32; 4]>,
    pub skill_candidates: Vec<SkillMetadata>,
    pub file_candidates: Vec<String>,
    pub decoded_images: BTreeMap<String, Pixels>,
    pub busy_spin_sec: f32,
    pub drop_hovered: bool,
    pub popup_enter: super::motion::EnterAnim,
    pub popup_was_shown: bool,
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
            capsule_anim_phase: PopoverPhase::Closed,
            capsule_anim_start: 0.0,
            capsule_time_sec: 0.0,
            capsule_reduced_motion: false,
            capsule_rects: Vec::new(),
            capsule_popover_size: None,
            capsule_toggle_anim: BTreeMap::new(),
            model_picker_open: false,
            model_trigger_rect: None,
            skill_candidates: Vec::new(),
            file_candidates: Vec::new(),
            decoded_images: BTreeMap::new(),
            busy_spin_sec: 0.0,
            drop_hovered: false,
            popup_enter: super::motion::EnterAnim::settled(super::motion::DUR_FADE),
            popup_was_shown: false,
            pending_focus_input: false,
        }
    }
}

impl ComposerUi {
    pub fn is_capsule_visible(&self) -> bool {
        self.capsule_visible_kind.is_some() && self.capsule_anim_phase != PopoverPhase::Closed
    }

    pub fn set_capsule_open(&mut self, next: Option<CapsulePopover>) {
        if self.open_capsule == next {
            return;
        }
        self.open_capsule = next;
        self.capsule_anim_start = self.capsule_time_sec;
        match next {
            Some(kind) => {
                self.capsule_visible_kind = Some(kind);
                self.capsule_popover_size = None;
                self.capsule_anim_phase = if self.capsule_reduced_motion {
                    PopoverPhase::Open
                } else {
                    PopoverPhase::Opening
                };
            }
            None => {
                if self.capsule_reduced_motion || self.capsule_anim_phase == PopoverPhase::Closed {
                    self.capsule_anim_phase = PopoverPhase::Closed;
                    self.capsule_visible_kind = None;
                } else {
                    self.capsule_anim_phase = PopoverPhase::Closing;
                }
            }
        }
    }

    pub fn capsule_rect(&self, kind: CapsulePopover) -> Option<[f32; 4]> {
        self.capsule_rects.iter().find(|(k, _)| *k == kind).map(|(_, r)| *r)
    }

    pub fn record_capsule_toggle(&mut self, module_id: &str, now_on: bool) {
        if !self.capsule_reduced_motion {
            self.capsule_toggle_anim.insert(module_id.to_owned(), (self.capsule_time_sec, now_on));
        }
    }

    /// Returns `(opacity, dy_px, scale)` matching `composer.css:100-135`.
    pub fn capsule_motion(&self) -> (f32, f32, f32) {
        let elapsed = (self.capsule_time_sec - self.capsule_anim_start).max(0.0);
        match self.capsule_anim_phase {
            PopoverPhase::Closed => (0.0, 8.0, 0.94),
            PopoverPhase::Open => (1.0, 0.0, 1.0),
            PopoverPhase::Opening => {
                let pa = (elapsed / DUR_CAPSULE_OPEN_ALPHA).clamp(0.0, 1.0);
                let pt = (elapsed / DUR_CAPSULE_OPEN_TRANSFORM).clamp(0.0, 1.0);
                let ea = ease_cubic_bezier_y(0.0, 0.0, 0.58, 1.0, pa) as f32;
                let et = ease_cubic_bezier_y(0.22, 1.14, 0.36, 1.0, pt) as f32;
                (ea.clamp(0.0, 1.0), 8.0 * (1.0 - et), 0.94 + 0.06 * et)
            }
            PopoverPhase::Closing => {
                let pa = (elapsed / DUR_CAPSULE_CLOSE_ALPHA).clamp(0.0, 1.0);
                let pt = (elapsed / DUR_CAPSULE_CLOSE_TRANSFORM).clamp(0.0, 1.0);
                let ea = ease_cubic_bezier_y(0.32, 0.0, 0.67, 0.0, pa) as f32;
                let et = ease_cubic_bezier_y(0.32, 0.0, 0.67, 0.0, pt) as f32;
                ((1.0 - ea).clamp(0.0, 1.0), 8.0 * et, 1.0 - 0.06 * et)
            }
        }
    }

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
    pub fn tick_busy(&mut self, dt_sec: f64, is_busy: bool) -> bool {
        if !is_busy || self.capsule_reduced_motion {
            return false;
        }
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            (dt_sec as f32).min(0.25)
        } else {
            0.0
        };
        self.busy_spin_sec = (self.busy_spin_sec + dt) % 0.75;
        true
    }

    /// Advances capsule popover open/close, popup enter, and checkbox scale animations.
    pub fn tick_capsule(&mut self, dt_sec: f64) -> bool {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        let mut active = self.popup_enter.tick_with_reduced(dt, self.capsule_reduced_motion);
        let animating_pop = matches!(self.capsule_anim_phase, PopoverPhase::Opening | PopoverPhase::Closing);
        let animating_checks = !self.capsule_toggle_anim.is_empty();
        if !animating_pop && !animating_checks {
            return active;
        }
        if self.capsule_reduced_motion {
            if animating_pop {
                match self.capsule_anim_phase {
                    PopoverPhase::Opening => self.capsule_anim_phase = PopoverPhase::Open,
                    PopoverPhase::Closing => {
                        self.capsule_anim_phase = PopoverPhase::Closed;
                        self.capsule_visible_kind = None;
                    }
                    _ => {}
                }
            }
            self.capsule_toggle_anim.clear();
            return true;
        }
        self.capsule_time_sec += dt;
        if animating_pop {
            let elapsed = (self.capsule_time_sec - self.capsule_anim_start).max(0.0);
            match self.capsule_anim_phase {
                PopoverPhase::Opening if elapsed >= DUR_CAPSULE_OPEN_TRANSFORM => {
                    self.capsule_anim_phase = PopoverPhase::Open;
                    active = true;
                }
                PopoverPhase::Closing if elapsed >= DUR_CAPSULE_CLOSE_TRANSFORM => {
                    self.capsule_anim_phase = PopoverPhase::Closed;
                    self.capsule_visible_kind = None;
                    active = true;
                }
                _ => active = true,
            }
        }
        if animating_checks {
            let now = self.capsule_time_sec;
            self.capsule_toggle_anim
                .retain(|_, &mut (start, _)| now - start < DUR_CHECKBOX_SCALE + 0.05);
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

fn lbl(content: &str, size: f32, weight: f32, lh: f32, color: Color) -> El {
    text(content).font(TextStyle::new(size, weight).lh(lh)).color(color)
}

fn chevron(up_or_down: bool, size: f32, color: Color) -> El {
    let angle = if up_or_down {
        -std::f32::consts::FRAC_PI_2
    } else {
        std::f32::consts::FRAC_PI_2
    };
    el().size(size, size)
        .center()
        .rotate(angle)
        .rotate_motion(super::motion::capsule_chevron_anim())
        .child(icons::chevron_right(size, color, 1.8))
}

fn circle_x<S: 'static>(
    key: &str,
    size: f32,
    bg: Color,
    hover: Color,
    icon_el: El,
    label: &str,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    el().key(key)
        .size(size, size)
        .radius(size * 0.5)
        .fill(bg)
        .hover_fill(hover)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .center()
        .on_press(on_press)
        .child(icon_el)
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

/// Renders the bottom composer region (context capsules, candidate popup, and 20pt rounded card).
pub fn composer_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    _kit: &Kit,
    ui: &ComposerUi,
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
                    t,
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
    let has_cands = popup.as_ref().is_some_and(|(_, _, count)| *count > 0);

    let ring_base = if tokens.dark {
        Color::WHITE.alpha(0.14)
    } else {
        Color::BLACK.alpha(0.12)
    };
    let ring = color_mix_srgb(tokens.accent, ring_base, if tokens.dark { 0.50 } else { 0.42 });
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
        .caret_color(tokens.accent)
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
            if !has_cands || edit_for_key(s).preedit().is_some() {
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
                Key::Escape => {
                    on_key(s, ComposerAction::DismissSuggestions);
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

    let tb = composer_toolbar(
        store,
        tokens,
        ui,
        input_disabled || pending_q,
        shows_stop,
        phase,
        can_send,
        on_action.clone(),
    );
    let (on_drop, on_drop_h) = (on_action.clone(), on_action.clone());
    let body = col()
        .key("composer-card")
        .w_full()
        .pt(12.0)
        .pr(12.0)
        .pb(10.0)
        .pl(16.0)
        .radius(RADIUS_COMPOSER)
        .continuous_corners()
        .fill(tokens.raised)
        .border(if ui.drop_hovered { 1.5 } else { 0.0 }, tokens.accent)
        .focus_within_ring(1.0, -1.0, ring)
        .focus_ring_radius(RADIUS_COMPOSER)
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
    let card = apply_shadows(body, &tokens.shadows.glass_drop);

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
    let region = col()
        .key("composer-region")
        .w_full()
        .max_w(CONVERSATION_MAX_WIDTH)
        .px(24.0)
        .pb(16.0)
        .children(session_id.is_none().then(|| context_capsules_bar(store, tokens, ui, on_action)))
        .child(anchor);
    row().w_full().center().child(region)
}

fn resolve_skill_fallback(store: &AppStore, ui: &ComposerUi) -> Option<SkillCatalog> {
    if !ui.skill_candidates.is_empty() {
        return None;
    }
    store.skills.get(store.active_workspace()?, Instant::now()).cloned()
}

fn build_candidate_popup<S: 'static>(
    trigger: InputTrigger,
    explicit_skills: &[SkillMetadata],
    cached: Option<&SkillCatalog>,
    skills_loading: bool,
    skills_error: Option<&str>,
    file_paths: &[String],
    selected_idx: usize,
    max_height: f32,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> Option<(El, f32, usize)> {
    let mut rows: Vec<El> = Vec::new();
    let empty_label = match trigger.kind {
        InputTriggerKind::Skill => {
            if let Some(err) = skills_error {
                let retry_act = on_action.clone();
                let content = row()
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        lbl(&format!("Skills 读取失败：{err}"), 12.0, 400.0, 16.0, tokens.danger_ink)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        el().role("button")
                            .cursor(Cursor::Pointer)
                            .on_press(move |s: &mut S| retry_act(s, ComposerAction::RetrySkills))
                            .child(lbl("重试", 12.0, 500.0, 16.0, tokens.accent_ink)),
                    );
                let shell = col()
                    .w_full()
                    .padding(5.0)
                    .radius(RADIUS_PANEL)
                    .fill(tokens.raised)
                    .border(1.0, tokens.line_strong)
                    .child(content);
                return Some((apply_shadows(shell, &tokens.shadows.floating), 42.0, 0));
            }
            if skills_loading {
                let shell = col()
                    .w_full()
                    .padding(5.0)
                    .radius(RADIUS_PANEL)
                    .fill(tokens.raised)
                    .border(1.0, tokens.line_strong)
                    .child(el().px(10.0).py(6.0).child(lbl(
                        "正在读取 Skills…",
                        12.5,
                        400.0,
                        18.0,
                        tokens.ink_faint,
                    )));
                return Some((apply_shadows(shell, &tokens.shadows.floating), 42.0, 0));
            }
            let owned;
            let cat = if !explicit_skills.is_empty() {
                owned = SkillCatalog {
                    skills: explicit_skills.to_vec(),
                    diagnostics: Vec::new(),
                };
                &owned
            } else if let Some(c) = cached {
                c
            } else {
                owned = SkillCatalog {
                    skills: Vec::new(),
                    diagnostics: Vec::new(),
                };
                &owned
            };
            let matches = filter_skill_candidates(cat, &trigger.query);
            let active = selected_idx.min(matches.len().saturating_sub(1));
            for (idx, skill) in matches.iter().enumerate() {
                let (sel, name, st, en, act) =
                    (idx == active, skill.name.clone(), trigger.start, trigger.end, on_action.clone());
                let lead = row()
                    .gap(1.0)
                    .max_w(260.0)
                    .center_y()
                    .child(lbl("/", 13.0, 400.0, 18.0, tokens.ink_faint))
                    .child(
                        lbl(&skill.name, 13.0, 500.0, 18.0, if sel { tokens.accent_ink } else { tokens.ink })
                            .truncate(),
                    );
                let r = cand_row(
                    &format!("composer-candidate-skill-{}", skill.name),
                    &format!("/{}", skill.name),
                    sel,
                    12.0,
                    tokens,
                    move |s| {
                        act(
                            s,
                            ComposerAction::SelectSkillCandidate { name: name.clone(), start: st, end: en },
                        );
                    },
                );
                rows.push(
                    r.child(lead).child(
                        lbl(&skill.description, 12.5, 400.0, 16.0, tokens.ink_faint)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
                );
            }
            "没有匹配的 Skills"
        }
        InputTriggerKind::File => {
            let matches = filter_file_candidates(file_paths, &trigger.query);
            let active = selected_idx.min(matches.len().saturating_sub(1));
            for (idx, path) in matches.iter().enumerate() {
                let (sel, (name, dir)) = (idx == active, split_path_name_dir(path));
                let (fp, st, en, act) = ((*path).to_owned(), trigger.start, trigger.end, on_action.clone());
                let r =
                    cand_row(&format!("composer-candidate-file-{idx}"), path, sel, 10.0, tokens, move |s| {
                        act(s, ComposerAction::SelectFileCandidate { path: fp.clone(), start: st, end: en });
                    });
                rows.push(
                    r.child(icons::file_type_icon(path, 14.0, tokens.dark))
                        .child(
                            lbl(&name, 13.0, 500.0, 18.0, if sel { tokens.accent_ink } else { tokens.ink })
                                .truncate(),
                        )
                        .child(
                            lbl(&dir, 12.5, 400.0, 16.0, tokens.ink_faint).truncate().grow(1.0).min_w(0.0),
                        ),
                );
            }
            "没有匹配的文件"
        }
    };
    let mut content = col()
        .key("composer-candidates")
        .w_full()
        .gap(1.0)
        .scroll(ScrollSpec { stick_bottom: false });
    let count = rows.len();
    let est_h = if count == 0 {
        content =
            content.child(el().px(10.0).py(6.0).child(lbl(empty_label, 12.5, 400.0, 18.0, tokens.ink_faint)));
        42.0
    } else {
        content = content.children(rows);
        ((count as f32) * (CANDIDATE_ROW_HEIGHT + 1.0) + 10.0).min(max_height)
    };
    let shell = col()
        .w_full()
        .max_h(max_height)
        .padding(5.0)
        .radius(RADIUS_PANEL)
        .continuous_corners()
        .fill(tokens.raised)
        .border(1.0, tokens.line_strong)
        .child(content);
    Some((apply_shadows(shell, &tokens.shadows.floating), est_h, count))
}

fn cand_row<S: 'static>(
    key: &str,
    label: &str,
    sel: bool,
    gap: f32,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let bg = if sel {
        tokens.soft_fill_hover
    } else {
        Color::TRANSPARENT
    };
    row()
        .key(key)
        .w_full()
        .h(CANDIDATE_ROW_HEIGHT)
        .px(10.0)
        .gap(gap)
        .radius(9.0)
        .fill(bg)
        .hover_fill(tokens.soft_fill_hover)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("option")
        .label(label)
        .center_y()
        .on_press(on_press)
}

fn capsule_pill(key: &str, open: bool, label: &str, tokens: &ThemeTokens) -> El {
    let bg = if open {
        tokens.soft_fill_hover
    } else {
        Color::TRANSPARENT
    };
    row()
        .key(key)
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(7.0)
        .fill(bg)
        .hover_fill(tokens.soft_fill)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .center_y()
}

fn popover_row(key: &str, label: &str, locked: bool, tokens: &ThemeTokens) -> El {
    row()
        .key(key)
        .w_full()
        .h(26.0)
        .px(7.0)
        .gap(6.0)
        .radius(7.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(if locked {
            Color::TRANSPARENT
        } else {
            tokens.surface_hover
        })
        .cursor(if locked { Cursor::Default } else { Cursor::Pointer })
        .focusable(!locked)
        .label(label)
        .center_y()
}

fn context_capsules_bar<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let sel_ws = store
        .active_workspace()
        .and_then(|r| store.workspaces().iter().find(|w| workspace_key(&w.root) == workspace_key(r)));
    let proj_name = sel_ws.map_or_else(|| "选择项目".to_owned(), workspace_name);
    let proj_open = ui.open_capsule == Some(CapsulePopover::Project);
    let pick_ws = on_action.clone();
    let lay_ws = on_action.clone();
    let project = capsule_pill("composer-capsule-project", proj_open, "选择项目", tokens)
        .on_layout(move |s: &mut S, rect| {
            lay_ws(s, ComposerAction::CapsuleLayout { capsule: CapsulePopover::Project, rect });
        })
        .on_press(move |s: &mut S| pick_ws(s, ComposerAction::ToggleCapsulePopover(CapsulePopover::Project)))
        .child(icons::folder(12.5, tokens.ink.alpha(0.7), 1.85))
        .child(lbl(&proj_name, 11.5, 400.0, 16.0, tokens.ink).truncate().max_w(150.0))
        .child(chevron(proj_open, 11.0, tokens.ink_soft));

    let disabled: BTreeSet<&str> = store.prefs.disabled_modules.iter().map(String::as_str).collect();
    let mods = store.active_context_modules();
    let ctx_error = store
        .active_workspace()
        .and_then(|ws| store.context_preview_errors.get(&workspace_key(ws)))
        .map(String::as_str);
    let groups: Vec<(ContextGroup, Vec<&ContextModule>)> = CONTEXT_GROUP_ORDER
        .into_iter()
        .map(|g| (g, mods.iter().filter(|m| m.group == g).collect::<Vec<_>>()))
        .filter(|(_, m)| !m.is_empty())
        .collect();

    let mut bar = row()
        .key("composer-context-capsules")
        .w_full()
        .px(10.0)
        .mb(8.0)
        .gap(5.0)
        .flex_wrap()
        .center_y()
        .child(project);
    if let Some(err) = ctx_error {
        let retry_ctx = on_action.clone();
        bar = bar
            .child(el().size(3.0, 3.0).mx(2.0).radius(1.5).fill(tokens.line_strong))
            .child(lbl("上下文读取失败", 11.5, 400.0, 16.0, tokens.danger_ink).help(err))
            .child(
                el().role("button")
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| retry_ctx(s, ComposerAction::RetryContextPreview))
                    .child(lbl("重试", 11.5, 500.0, 16.0, tokens.accent_ink)),
            );
    } else if store.active_workspace().is_some() && mods.is_empty() {
        bar = bar.child(el().size(3.0, 3.0).mx(2.0).radius(1.5).fill(tokens.line_strong)).child(lbl(
            "读取上下文中…",
            11.5,
            400.0,
            16.0,
            tokens.ink_faint,
        ));
    } else if !groups.is_empty() {
        bar = bar.child(el().size(3.0, 3.0).mx(2.0).radius(1.5).fill(tokens.line_strong));
    }
    for (g, members) in groups {
        let title = context_group_label(g);
        if g == ContextGroup::Skills && members.len() == 1 && !members[0].locked {
            let (m, on, tg) = (members[0], !disabled.contains(members[0].id.as_str()), on_action.clone());
            let id = m.id.clone();
            let pill = capsule_pill("composer-capsule-skills", false, title, tokens)
                .role("switch")
                .checked(on)
                .gap(5.0)
                .on_press(move |s: &mut S| {
                    tg(s, ComposerAction::ToggleContextModule { module_id: id.clone(), enabled: !on })
                })
                .child(el().size(6.0, 6.0).radius(3.0).fill(if on {
                    tokens.accent
                } else {
                    tokens.ink_faint.alpha(0.35)
                }))
                .child({
                    let fg = if on {
                        tokens.ink_soft
                    } else {
                        tokens.ink_faint.alpha(0.55)
                    };
                    let t = lbl(title, 11.5, 400.0, 16.0, fg);
                    if on { t } else { t.strike(0, title.len(), Some(fg)) }
                });
            bar = bar.child(pill);
            continue;
        }
        let enabled = members.iter().filter(|m| m.locked || !disabled.contains(m.id.as_str())).count();
        let (open, tg, lay_g, cnt) = (
            ui.open_capsule == Some(CapsulePopover::Group(g)),
            on_action.clone(),
            on_action.clone(),
            format!("{enabled}/{}", members.len()),
        );
        let pill =
            capsule_pill(&format!("composer-capsule-{title}"), open, &format!("{title} {cnt}"), tokens)
                .on_layout(move |s: &mut S, rect| {
                    lay_g(s, ComposerAction::CapsuleLayout { capsule: CapsulePopover::Group(g), rect });
                })
                .on_press(move |s: &mut S| {
                    tg(s, ComposerAction::ToggleCapsulePopover(CapsulePopover::Group(g)))
                })
                .child(lbl(title, 11.5, 400.0, 16.0, if open { tokens.ink } else { tokens.ink_soft }))
                .child(lbl(
                    &cnt,
                    11.0,
                    400.0,
                    14.0,
                    if enabled < members.len() {
                        tokens.accent_ink
                    } else {
                        tokens.ink_faint
                    },
                ))
                .child(chevron(open, 10.0, tokens.ink_soft));
        bar = bar.child(pill);
    }
    bar
}

/// Root-level floating popover for the active context capsule (anchored via `on_layout` in `ui/mod.rs`).
pub fn capsule_popover_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> Option<(CapsulePopover, El)> {
    let kind = ui.capsule_visible_kind?;
    if !ui.is_capsule_visible() {
        return None;
    }
    let mut rows = Vec::new();
    match kind {
        CapsulePopover::Project => {
            for ws in store.workspaces() {
                let (key, name) = (workspace_key(&ws.root), workspace_name(ws));
                let active = store.active_workspace() == Some(key.as_str());
                let (pick, close) = (on_action.clone(), on_action.clone());
                let mut item = popover_row(&format!("capsule-ws-{key}"), &name, false, tokens)
                    .role("button")
                    .on_press(move |s: &mut S| {
                        close(s, ComposerAction::CloseCapsulePopover);
                        pick(s, ComposerAction::SelectWorkspace(key.clone()));
                    })
                    .child(icons::folder(12.5, tokens.ink_soft.alpha(0.75), 1.85))
                    .child(lbl(&name, 12.0, 400.0, 16.0, tokens.ink).truncate().grow(1.0).min_w(0.0));
                if active {
                    item = item.child(icons::check(13.5, tokens.accent, 2.4));
                }
                rows.push(item);
            }
            let (add, close) = (on_action.clone(), on_action.clone());
            rows.push(
                popover_row("capsule-ws-add", "添加项目", false, tokens)
                    .role("button")
                    .on_press(move |s: &mut S| {
                        close(s, ComposerAction::CloseCapsulePopover);
                        add(s, ComposerAction::AddWorkspace);
                    })
                    .child(icons::plus(12.5, tokens.ink_soft, 1.85))
                    .child(lbl("添加项目", 12.0, 400.0, 16.0, tokens.ink)),
            );
        }
        CapsulePopover::Group(g) => {
            let disabled: BTreeSet<&str> = store.prefs.disabled_modules.iter().map(String::as_str).collect();
            for m in store.active_context_modules().iter().filter(|m| m.group == g) {
                let (on, locked, id, tg) = (
                    m.locked || !disabled.contains(m.id.as_str()),
                    m.locked,
                    m.id.clone(),
                    on_action.clone(),
                );
                let bg = if locked {
                    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.13)
                } else if on {
                    tokens.accent
                } else {
                    Color::TRANSPARENT
                };
                let ic_col = if locked {
                    tokens.ink_soft.alpha(0.75)
                } else {
                    tokens.ink_on_accent
                };
                let (fill_scale, check_progress) = if locked {
                    (1.0, 1.0)
                } else {
                    ui.checkbox_anim(&m.id, on)
                };
                let cb = el()
                    .size(13.0, 13.0)
                    .radius(4.0)
                    .border(if on || locked { 0.0 } else { 1.2 }, tokens.line_strong)
                    .center()
                    .child(el().absolute(0.0, 0.0).size(13.0, 13.0).radius(4.0).fill(bg).scale(fill_scale))
                    .children((check_progress > 0.01).then(|| {
                        el().size(9.5, 9.5).shape(super::motion::draw_check_shape(
                            check_progress,
                            9.5,
                            1.8,
                            ic_col,
                        ))
                    }));
                let color = if locked {
                    tokens.ink_soft
                } else if on {
                    tokens.ink
                } else {
                    tokens.ink_faint
                };
                let item = popover_row(&format!("capsule-mod-{}", m.id), &m.label, locked, tokens)
                    .role("switch")
                    .checked(on)
                    .on_press(move |s: &mut S| {
                        if !locked {
                            tg(
                                s,
                                ComposerAction::ToggleContextModule { module_id: id.clone(), enabled: !on },
                            );
                        }
                    })
                    .child(cb)
                    .child(lbl(&m.label, 12.0, 400.0, 16.0, color).truncate().grow(1.0).min_w(0.0));
                rows.push(item);
            }
        }
    }
    let lay_pop = on_action;
    let shell = col()
        .key("composer-capsule-popover")
        .min_w(96.0)
        .max_w(210.0)
        .max_h(224.0)
        .padding(4.0)
        .gap(1.0)
        .radius(12.0)
        .continuous_corners()
        .fill(tokens.raised)
        .on_layout(move |s: &mut S, r| {
            lay_pop(s, ComposerAction::CapsulePopoverSize([r[2], r[3]]));
        })
        .scroll(ScrollSpec { stick_bottom: false })
        .children(rows);
    Some((kind, apply_shadows(shell, &tokens.shadows.floating)))
}

fn draft_annotations_tray<S: 'static>(
    annotations: &[DraftAnnotation],
    expanded: bool,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let (toggle, clear, count_lbl) =
        (on_action.clone(), on_action.clone(), format!("{} 条批注", annotations.len()));
    let head = row()
        .w_full()
        .center_y()
        .child(
            row()
                .key("composer-annotations-toggle")
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .radius(8.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(tokens.soft_fill)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label(count_lbl.clone())
                .center_y()
                .on_press(move |s: &mut S| toggle(s, ComposerAction::ToggleAnnotationsTray))
                .child(icons::message_square_text(13.5, tokens.ink_soft, 1.75))
                .child(lbl(&count_lbl, 12.5, 500.0, 16.0, tokens.ink_soft))
                .child(chevron(!expanded, 11.0, tokens.ink_faint)),
        )
        .child(el().grow(1.0))
        .child(
            el().key("composer-annotations-clear")
                .h(24.0)
                .px(8.0)
                .radius(7.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(tokens.soft_fill)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("清空批注")
                .center()
                .on_press(move |s: &mut S| clear(s, ComposerAction::ClearAnnotations))
                .child(lbl("清空", 12.0, 400.0, 16.0, tokens.ink_faint)),
        );
    let tray = col()
        .key("composer-annotations-tray")
        .w_full()
        .pb(6.0)
        .mb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], tokens.line)
        .child(head);

    let mut list = col().w_full().max_h(168.0).pt(4.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    for (idx, ann) in annotations.iter().enumerate() {
        let (jid, ja, rid, ra) = (ann.id.clone(), on_action.clone(), ann.id.clone(), on_action.clone());
        let mut body = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(lbl(ann.quote.trim(), FONT_SIZE_META, 400.0, 16.8, tokens.ink_soft).truncate());
        if !ann.comment.trim().is_empty() {
            body = body.child(lbl(ann.comment.trim(), 12.5, 400.0, 17.5, tokens.ink).truncate());
        }
        let badge = el()
            .min_w(17.0)
            .h(17.0)
            .px(4.0)
            .radius(RADIUS_PILL)
            .fill(tokens.accent_soft)
            .center()
            .child(lbl(&format!("{}", idx + 1), 10.5, 600.0, 12.0, tokens.accent_ink));
        let jump = row()
            .grow(1.0)
            .min_w(0.0)
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(ann.quote.trim())
            .on_press(move |s: &mut S| ja(s, ComposerAction::JumpToAnnotation(jid.clone())))
            .child(badge)
            .child(body);
        let rm = circle_x(
            &format!("composer-ann-rm-{}", ann.id),
            24.0,
            Color::TRANSPARENT,
            tokens.soft_fill_hover,
            icons::x(13.0, tokens.ink_faint, 1.8),
            "移除批注",
            move |s| {
                ra(s, ComposerAction::RemoveAnnotation(rid.clone()));
            },
        )
        .mr(4.0);
        list = list.child(
            row()
                .key(format!("composer-ann-{}", ann.id))
                .w_full()
                .gap(4.0)
                .radius(10.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(tokens.soft_fill)
                .center_y()
                .child(jump)
                .child(rm),
        );
    }
    tray.child(
        el().key("composer-annotations-body")
            .w_full()
            .animated_height_auto(expanded, super::motion::smooth_anim())
            .child(list),
    )
}

fn draft_images_row<S: 'static>(
    images: &[ImageUpload],
    decoded: &BTreeMap<String, Pixels>,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let mut r = row().key("composer-draft-images").w_full().gap(8.0).mb(8.0).flex_wrap();
    for (idx, img) in images.iter().enumerate() {
        let base = el()
            .size(64.0, 64.0)
            .radius(14.0)
            .clip_rounded(14.0)
            .fill(tokens.canvas)
            .border(1.0, tokens.line);
        let preview = match decoded.get(&img.data_url) {
            Some(px) => base.pixels_fit(px, SurfaceFit::Fill),
            None => base.center().child(
                lbl(&path_base_name(&img.name), 10.0, 400.0, 13.0, tokens.ink_faint)
                    .truncate()
                    .max_w(54.0),
            ),
        };
        let (open_act, name_c, url_c) = (on_action.clone(), img.name.clone(), img.data_url.clone());
        let preview = preview
            .role("button")
            .label(format!("预览图片：{}", img.name))
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| {
                open_act(
                    s,
                    ComposerAction::OpenImage {
                        name: name_c.clone(),
                        data_url: url_c.clone(),
                    },
                )
            });
        let rm = on_action.clone();
        let x_btn = circle_x(
            &format!("composer-img-rm-{idx}"),
            20.0,
            Color::BLACK.alpha(0.55),
            Color::BLACK.alpha(0.75),
            icons::x(12.0, Color::WHITE, 2.0),
            "移除图片",
            move |s| {
                rm(s, ComposerAction::RemoveImage(idx));
            },
        )
        .absolute(40.0, 4.0);
        r = r.child(el().key(format!("composer-img-{idx}")).size(64.0, 64.0).child(preview).child(x_btn));
    }
    r
}

fn file_chips_row<S: 'static>(
    files: &[String],
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let mut r = row().key("composer-file-chips").w_full().gap(6.0).mb(8.0).flex_wrap();
    for (idx, path) in files.iter().enumerate() {
        let rm = on_action.clone();
        let x_btn = circle_x(
            &format!("composer-file-rm-{idx}"),
            18.0,
            Color::TRANSPARENT,
            tokens.soft_fill_hover,
            icons::x(12.0, tokens.ink_faint, 1.85),
            "移除文件",
            move |s| {
                rm(s, ComposerAction::RemoveFile(idx));
            },
        );
        let chip = row()
            .key(format!("composer-file-{idx}"))
            .h(30.0)
            .max_w(240.0)
            .pl(10.0)
            .pr(6.0)
            .gap(6.0)
            .radius(12.0)
            .fill(tokens.fill)
            .center_y()
            .child(icons::file_type_icon(path, 14.0, tokens.dark))
            .child(lbl(&path_base_name(path), FONT_SIZE_BLOCK, 400.0, 18.0, tokens.ink).truncate().min_w(0.0))
            .child(x_btn);
        r = r.child(chip);
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn composer_toolbar<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    attach_off: bool,
    shows_stop: bool,
    phase: SessionPhase,
    can_send: bool,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let attach_act = on_action.clone();
    let attach_btn = el()
        .key("composer-attach")
        .size(30.0, 30.0)
        .radius(15.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(if attach_off {
            Color::TRANSPARENT
        } else {
            tokens.surface_hover
        })
        .press_fill(if attach_off {
            Color::TRANSPARENT
        } else {
            tokens.soft_fill_hover
        })
        .cursor(if attach_off {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focusable(!attach_off)
        .disabled(attach_off)
        .role("button")
        .label("添加附件")
        .help("添加附件")
        .center()
        .on_press(move |s: &mut S| {
            if !attach_off {
                attach_act(s, ComposerAction::Attach);
            }
        })
        .child(icons::plus(
            16.0,
            if attach_off {
                tokens.ink_soft.alpha(0.45)
            } else {
                tokens.ink_soft
            },
            1.8,
        ));

    let catalog = store.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let sel = store.model_selection();
    let choice = selected_model(catalog, sel.as_ref());
    let model_lbl = choice.as_ref().map_or("选择模型", |c| c.model.model_id.as_str());
    let trig_off = store.active_workspace().is_none();
    let picker_act = on_action.clone();
    let picker_lay = on_action.clone();
    let mut picker = row()
        .key("model-picker-trigger")
        .h(26.0)
        .max_w(240.0)
        .px(8.0)
        .gap(5.0)
        .radius(RADIUS_PILL)
        .fill(if ui.model_picker_open {
            tokens.fill
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if trig_off { Color::TRANSPARENT } else { tokens.fill })
        .cursor(if trig_off {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focusable(!trig_off)
        .disabled(trig_off)
        .role("button")
        .label("切换模型与推理强度")
        .center_y()
        .on_layout(move |s: &mut S, rect| {
            picker_lay(s, ComposerAction::ModelTriggerLayout(rect));
        })
        .on_press(move |s: &mut S| {
            if !trig_off {
                picker_act(s, ComposerAction::ToggleModelPicker);
            }
        })
        .child(
            lbl(
                model_lbl,
                12.5,
                400.0,
                16.0,
                if trig_off {
                    tokens.ink_faint.alpha(0.45)
                } else {
                    tokens.ink
                },
            )
            .truncate()
            .min_w(0.0),
        );
    if let Some(eff) = choice.as_ref().and_then(|c| c.effort) {
        picker = picker.child(lbl(eff, 12.5, 400.0, 16.0, tokens.ink_faint).shrink_by(0.0));
    }

    let mode = if !shows_stop && can_send {
        SendMode::Send
    } else if matches!(phase, SessionPhase::Compacting | SessionPhase::Stopping) {
        SendMode::Busy
    } else if shows_stop {
        SendMode::Stop
    } else {
        SendMode::Idle
    };
    let (core_bg, core_icon) = match mode {
        SendMode::Send => (tokens.accent, icons::arrow_up(16.0, tokens.ink_on_accent, 2.2)),
        SendMode::Stop => (tokens.ink, icons::stop_square_icon(10.0, tokens.canvas)),
        SendMode::Busy => (
            tokens.fill,
            el().rotate((ui.busy_spin_sec / 0.75) * std::f32::consts::TAU).child(icons::loader_circle(
                15.0,
                tokens.ink_soft,
                2.0,
            )),
        ),
        SendMode::Idle => (
            if tokens.dark { hex("#2d2d2d") } else { tokens.fill },
            icons::arrow_up(
                16.0,
                if tokens.dark {
                    hex("#888888")
                } else {
                    tokens.ink_faint
                },
                2.2,
            ),
        ),
    };
    let on = matches!(mode, SendMode::Send | SendMode::Stop);
    let label = match mode {
        SendMode::Send => "发送消息",
        SendMode::Stop => "停止当前回合",
        SendMode::Busy => "正在处理",
        SendMode::Idle => store.submission_state().blocked_reason.unwrap_or("发送消息"),
    };
    let core = el().size(30.0, 30.0).radius(15.0).fill(core_bg).center().child(core_icon);
    let send_btn = el()
        .key("composer-send-button")
        .size(32.0, 32.0)
        .center()
        .cursor(if on { Cursor::Pointer } else { Cursor::Default })
        .focusable(on)
        .disabled(!on)
        .role("button")
        .label(label)
        .help(label)
        .press_scale(if on { 0.94 } else { 1.0 })
        .hover_scale(if on { 1.02 } else { 1.0 })
        .on_press(move |s: &mut S| match mode {
            SendMode::Send => on_action(s, ComposerAction::Submit),
            SendMode::Stop => on_action(s, ComposerAction::Abort),
            SendMode::Busy | SendMode::Idle => {}
        })
        .child(core);

    row()
        .w_full()
        .mt(8.0)
        .ml(-7.0)
        .center_y()
        .child(attach_btn)
        .child(el().grow(1.0))
        .child(row().gap(6.0).center_y().child(picker).child(send_btn))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SendMode {
    Send,
    Stop,
    Busy,
    Idle,
}

fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = byte_idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}
