//! Native Rune port of Singularity's frosted-glass `ModelPicker` popover and trigger pill.
//!
//! Mirrors `apps/desktop/src/components/ModelPicker.tsx` and
//! `apps/desktop/src/styles/model-picker.css` with hover-follow glass highlighting, celestial-echo
//! sliding selection pill across all 4 `theme × sky` combinations, grouped scrollable model list,
//! keyboard navigation, and embedded [`effort_slider`].

use protocol::{ModelSelection, RedactedModelCatalog};
use rune::{Color, Cursor, El, Key, ScrollSpec, TextStyle, col, el, row, text};

use crate::state::models::{selected_model, sort_reasoning_variants};
use crate::state::prefs::ModelPickerSky;
use crate::theme::{
    MODEL_PICKER_WIDTH, RADIUS_MODAL, ThemeTokens, apply_shadows, color_mix_srgb, glass_card,
};

use super::effort_slider::{EffortSliderState, ScalarTween, effort_slider, shadow};

const LIST_PAD_X: f32 = 5.0;
const LIST_PAD_TOP: f32 = 6.0;
const LIST_PAD_BOTTOM: f32 = 5.0;
const LIST_MAX_HEIGHT: f32 = 210.0;
const PILL_INSET_X: f32 = 2.0;
const PILL_RADIUS: f32 = 9.0;
const ROW_HEIGHT: f32 = 29.0;
const ROW_GAP: f32 = 1.0;
const GROUP_TITLE_HEIGHT: f32 = 19.0;
// `model-picker.css`: `.sg-group + .sg-group { margin-top: 7px; padding-top: 5px; border-top: 1px solid ... }`
const GROUP_DIVIDER_GAP: f32 = 13.0;

const DUR_HOVER_MOVE: f64 = 0.15;
const DUR_HOVER_ALPHA: f64 = 0.12;
const DUR_CHOSEN_MOVE: f64 = 0.24;
const DUR_CHECK_DRAW: f64 = 0.26;
const DUR_POPOVER_OPEN_ALPHA: f64 = 0.145;
const DUR_POPOVER_OPEN_TRANSFORM: f64 = 0.165;
const DUR_POPOVER_CLOSE_ALPHA: f64 = 0.105;
const DUR_POPOVER_CLOSE_TRANSFORM: f64 = 0.110;

/// Animation lifecycle shared by floating popovers and overlay panels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverPhase {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

/// Semantic actions emitted by [`model_picker_popover`] and [`model_picker_trigger_pill`].
#[derive(Clone, Debug, PartialEq)]
pub enum ModelPickerAction {
    SelectModel { provider_id: String, model_id: String },
    SetEffort(String),
    Close,
    ToggleEffort,
    OpenSettingsModels,
    PopoverSize([f32; 2]),
}

/// Ephemeral UI & animation state owned by the host for [`model_picker_popover`].
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct ModelPickerUi {
    pub open: bool,
    pub anim_phase: PopoverPhase,
    anim_start: f64,
    pub popover_size: Option<[f32; 2]>,
    pub hovered_model_index: Option<usize>,
    pub focused_model_index: Option<usize>,
    pub effort: EffortSliderState,
    pub time_sec: f64,
    pub reduced_motion: bool,
    pub pending_scroll_selected: bool,
    hover_y: ScalarTween,
    hover_alpha: ScalarTween,
    chosen_y: ScalarTween,
    chosen_key: Option<(String, String)>,
    chosen_initialized: bool,
    check_anim_start: f64,
    check_anim_active: bool,
}

impl ModelPickerUi {
    pub fn is_visible(&self) -> bool {
        self.anim_phase != PopoverPhase::Closed
    }

    /// Opens or closes the popover with CSS-matching open/close transitions.
    pub fn set_open(&mut self, open: bool) {
        if self.open == open {
            return;
        }
        self.open = open;
        self.anim_start = self.time_sec;
        if open {
            self.pending_scroll_selected = true;
            self.anim_phase = if self.reduced_motion {
                PopoverPhase::Open
            } else {
                PopoverPhase::Opening
            };
        } else {
            self.pending_scroll_selected = false;
            self.anim_phase = if self.reduced_motion || self.anim_phase == PopoverPhase::Closed {
                PopoverPhase::Closed
            } else {
                PopoverPhase::Closing
            };
            self.hovered_model_index = None;
            self.focused_model_index = None;
            self.hover_y.active = false;
            self.hover_alpha.snap(0.0);
            self.chosen_initialized = false;
            self.effort.cancel_drag();
        }
    }

    /// Opens immediately at settled opacity (used for headless scene captures).
    pub fn snap_open(&mut self) {
        self.open = true;
        self.anim_phase = PopoverPhase::Open;
        self.anim_start = self.time_sec;
    }

    /// Returns `(opacity, dy_px, scale)` matching `model-picker.css`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn popover_motion(&self) -> (f32, f32, f32) {
        let elapsed = (self.time_sec - self.anim_start).max(0.0);
        match self.anim_phase {
            PopoverPhase::Closed => (0.0, 4.0, 0.97),
            PopoverPhase::Open => (1.0, 0.0, 1.0),
            PopoverPhase::Opening => {
                let pa = (elapsed / DUR_POPOVER_OPEN_ALPHA).clamp(0.0, 1.0);
                let pt = (elapsed / DUR_POPOVER_OPEN_TRANSFORM).clamp(0.0, 1.0);
                let ea = ease_cubic_bezier_y(0.16, 1.0, 0.3, 1.0, pa) as f32;
                let et = ease_cubic_bezier_y(0.16, 1.0, 0.3, 1.0, pt) as f32;
                (ea.clamp(0.0, 1.0), 4.0 * (1.0 - et), 0.97 + 0.03 * et)
            }
            PopoverPhase::Closing => {
                let pa = (elapsed / DUR_POPOVER_CLOSE_ALPHA).clamp(0.0, 1.0);
                let pt = (elapsed / DUR_POPOVER_CLOSE_TRANSFORM).clamp(0.0, 1.0);
                let ea = ease_cubic_bezier_y(0.4, 0.0, 1.0, 1.0, pa) as f32;
                let et = ease_cubic_bezier_y(0.4, 0.0, 1.0, 1.0, pt) as f32;
                ((1.0 - ea).clamp(0.0, 1.0), 4.0 * et, 1.0 - 0.03 * et)
            }
        }
    }

    fn set_hover(&mut self, index: Option<usize>, y: Option<f32>) {
        self.hovered_model_index = index;
        match y {
            Some(target_y) => {
                if self.hover_alpha.value <= 0.01 || self.reduced_motion {
                    self.hover_y.snap(target_y);
                } else if (target_y - self.hover_y.target).abs() > 0.25 {
                    self.hover_y.animate_to(target_y, self.time_sec, DUR_HOVER_MOVE, false);
                }
                if (1.0 - self.hover_alpha.target).abs() > 0.01 {
                    self.hover_alpha.animate_to(1.0, self.time_sec, DUR_HOVER_ALPHA, self.reduced_motion);
                }
            }
            None => {
                self.hover_y.active = false;
                if self.hover_alpha.target > 0.01 {
                    self.hover_alpha.animate_to(0.0, self.time_sec, DUR_HOVER_ALPHA, self.reduced_motion);
                }
            }
        }
    }

    /// Synchronizes the sliding celestial-echo selection pill with the active model choice.
    pub fn sync_chosen(&mut self, provider_id: Option<&str>, model_id: Option<&str>, row_y: Option<f32>) {
        let next_key = match (provider_id, model_id) {
            (Some(p), Some(m)) => Some((p.to_owned(), m.to_owned())),
            _ => None,
        };
        let Some(target_y) = row_y else {
            self.chosen_initialized = false;
            self.chosen_key = None;
            self.chosen_y.active = false;
            return;
        };
        if !self.chosen_initialized || self.reduced_motion {
            self.chosen_initialized = true;
            self.chosen_key = next_key;
            self.chosen_y.snap(target_y);
            self.check_anim_active = false;
        } else if self.chosen_key != next_key {
            self.chosen_key = next_key;
            self.chosen_y.animate_to(target_y, self.time_sec, DUR_CHOSEN_MOVE, false);
            self.check_anim_start = self.time_sec;
            self.check_anim_active = true;
        } else if !self.chosen_y.active {
            self.chosen_y.snap(target_y);
        }
    }

    /// Advances popover open/close, pill animations, and embedded [`EffortSliderState`].
    ///
    /// Returns `false` when closed or completely idle so Rune schedules zero unnecessary frames.
    pub fn tick(&mut self, dt_sec: f64, sky: ModelPickerSky, is_max_effort: bool) -> bool {
        if self.anim_phase == PopoverPhase::Closed {
            return false;
        }
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        self.time_sec += dt;
        self.effort.reduced_motion = self.reduced_motion;

        if self.reduced_motion {
            self.anim_phase = if self.open {
                PopoverPhase::Open
            } else {
                PopoverPhase::Closed
            };
            self.hover_y.snap(self.hover_y.target);
            self.hover_alpha.snap(self.hover_alpha.target);
            self.chosen_y.snap(self.chosen_y.target);
            self.check_anim_active = false;
            return false;
        }

        let elapsed = (self.time_sec - self.anim_start).max(0.0);
        let mut pop_active = false;
        match self.anim_phase {
            PopoverPhase::Opening => {
                if elapsed >= DUR_POPOVER_OPEN_TRANSFORM {
                    self.anim_phase = PopoverPhase::Open;
                } else {
                    pop_active = true;
                }
            }
            PopoverPhase::Closing => {
                if elapsed >= DUR_POPOVER_CLOSE_TRANSFORM {
                    self.anim_phase = PopoverPhase::Closed;
                    return true;
                }
                pop_active = true;
            }
            PopoverPhase::Closed | PopoverPhase::Open => {}
        }

        let hm = self.hover_y.advance(self.time_sec, ease_hover_move);
        let ha = self.hover_alpha.advance(self.time_sec, |p| p);
        let cm = self.chosen_y.advance(self.time_sec, ease_chosen_move);
        if self.check_anim_active && self.time_sec - self.check_anim_start >= DUR_CHECK_DRAW {
            self.check_anim_active = false;
        }
        let effort_active = self.effort.tick(dt, self.open, sky, is_max_effort);
        pop_active || hm || ha || cm || self.check_anim_active || effort_active
    }
}

fn ease_hover_move(p: f64) -> f64 {
    ease_cubic_bezier_y(0.16, 0.96, 0.30, 1.0, p)
}

fn ease_chosen_move(p: f64) -> f64 {
    ease_cubic_bezier_y(0.18, 0.98, 0.30, 1.07, p)
}

/// Evaluates CSS `cubic-bezier(x1, y1, x2, y2)` y-value at progress `t` via bisection.
pub(super) fn ease_cubic_bezier_y(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let bez = |u: f64, a: f64, b: f64| {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * a + 3.0 * inv * u * u * b + u * u * u
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..14 {
        let mid = 0.5 * (lo + hi);
        if bez(mid, x1, x2) < t { lo = mid } else { hi = mid }
    }
    bez(0.5 * (lo + hi), y1, y2)
}

struct FlatModelRow {
    provider_id: String,
    model_id: String,
    y: f32,
}

fn flatten_model_rows(catalog: Option<&RedactedModelCatalog>) -> (Vec<FlatModelRow>, f32) {
    let mut rows = Vec::new();
    let Some(providers) = catalog.map(|c| c.providers.as_slice()) else {
        return (rows, 0.0);
    };
    let multiple = providers.len() > 1;
    let mut y = 0.0;
    for (gi, provider) in providers.iter().enumerate() {
        if gi > 0 {
            y += GROUP_DIVIDER_GAP;
        }
        if multiple {
            y += GROUP_TITLE_HEIGHT;
        }
        for (mi, model) in provider.models.iter().enumerate() {
            if mi > 0 {
                y += ROW_GAP;
            }
            rows.push(FlatModelRow {
                provider_id: provider.provider_id.clone(),
                model_id: model.model_id.clone(),
                y,
            });
            y += ROW_HEIGHT;
        }
    }
    (rows, y)
}

fn chosen_pill_el(sky: ModelPickerSky, dark: bool, width: f32, y: f32) -> El {
    let (angle_deg, stops, inset_alpha, drop_blur, drop_color) = match (dark, sky) {
        (false, ModelPickerSky::Day) => (
            102.0_f32,
            [
                (0.0, Color::srgba_u8(104, 158, 240, 41)),
                (0.54, Color::srgba_u8(153, 201, 250, 38)),
                (1.0, Color::srgba_u8(255, 218, 148, 71)),
            ],
            0.72,
            3.0,
            Color::srgba_u8(32, 64, 118, 15),
        ),
        (false, ModelPickerSky::Night) => (
            105.0_f32,
            [
                (0.0, Color::srgba_u8(46, 68, 148, 41)),
                (0.68, Color::srgba_u8(92, 72, 168, 38)),
                (1.0, Color::srgba_u8(242, 214, 140, 51)),
            ],
            0.70,
            3.0,
            Color::srgba_u8(24, 34, 84, 20),
        ),
        (true, ModelPickerSky::Night) => (
            105.0_f32,
            [
                (0.0, Color::srgba_u8(54, 82, 168, 92)),
                (0.68, Color::srgba_u8(106, 86, 188, 87)),
                (1.0, Color::srgba_u8(255, 236, 178, 41)),
            ],
            0.15,
            4.0,
            Color::BLACK.alpha(0.24),
        ),
        (true, ModelPickerSky::Day) => (
            102.0_f32,
            [
                (0.0, Color::srgba_u8(84, 148, 240, 71)),
                (0.54, Color::srgba_u8(132, 188, 250, 56)),
                (1.0, Color::srgba_u8(255, 214, 138, 61)),
            ],
            0.15,
            4.0,
            Color::BLACK.alpha(0.24),
        ),
    };
    apply_shadows(
        el().key("sg-chosen-pill")
            .absolute(PILL_INSET_X, y)
            .size(width, ROW_HEIGHT)
            .radius(PILL_RADIUS)
            .linear_gradient(angle_deg.to_radians(), stops),
        &[
            shadow(1.0, 0.0, 0.0, Color::WHITE.alpha(inset_alpha), true),
            shadow(1.0, drop_blur, 0.0, drop_color, false),
        ],
    )
}

/// Compact rounded pill trigger matching `.sg-trigger` in `model-picker.css`.
pub fn model_picker_trigger_pill<S: 'static>(
    catalog: Option<&RedactedModelCatalog>,
    selection: Option<&ModelSelection>,
    open: bool,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let current = selected_model(catalog, selection);
    let model_label = current.as_ref().map_or("选择模型", |c| c.model.model_id.as_str());
    let mut inner = row().gap(5.0).center_y().min_w(0.0).child(
        text(model_label)
            .font(TextStyle::new(12.5, 400.0).lh(16.0))
            .color(if disabled { tokens.ink_faint } else { tokens.ink })
            .truncate(),
    );
    if let Some(effort) = current.as_ref().and_then(|c| c.effort) {
        inner = inner.child(text(effort).font(TextStyle::new(12.5, 400.0).lh(16.0)).color(tokens.ink_faint));
    }
    el().key("model-picker-trigger")
        .h(26.0)
        .max_w(240.0)
        .px(8.0)
        .radius(999.0)
        .fill(if open { tokens.fill } else { Color::TRANSPARENT })
        .opacity(if disabled { 0.45 } else { 1.0 })
        .center()
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focusable(!disabled)
        .disabled(disabled)
        .role("button")
        .label("切换模型与推理强度")
        .on_press(on_press)
        .child(inner)
}

/// Renders Singularity's frosted-glass `ModelPicker` popover, generic over host state `S`.
#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn model_picker_popover<S: 'static>(
    catalog: Option<&RedactedModelCatalog>,
    selection: Option<&ModelSelection>,
    switching_disabled: bool,
    sky: ModelPickerSky,
    tokens: &ThemeTokens,
    ui: &ModelPickerUi,
    ui_mut: impl Fn(&mut S) -> &mut ModelPickerUi + Clone + 'static,
    on_action: impl Fn(&mut S, ModelPickerAction) + Clone + 'static,
) -> El {
    let providers = catalog.map_or(&[][..], |c| c.providers.as_slice());
    let multiple_providers = providers.len() > 1;
    let current = selected_model(catalog, selection);
    let variants =
        sort_reasoning_variants(current.as_ref().and_then(|c| c.model.reasoning_variants.as_deref()));
    let resolved_index = current
        .as_ref()
        .and_then(|c| c.effort)
        .and_then(|e| variants.iter().position(|v| v == e))
        .unwrap_or(0);

    let (flat_rows, content_height) = flatten_model_rows(catalog);
    let chosen_y = current.as_ref().and_then(|c| {
        flat_rows
            .iter()
            .find(|r| r.provider_id == c.provider.provider_id && r.model_id == c.model.model_id)
            .map(|r| r.y)
    });
    let pill_w = (MODEL_PICKER_WIDTH - LIST_PAD_X * 2.0 - PILL_INSET_X * 2.0).max(0.0);
    let check_progress = if ui.check_anim_active {
        let p = ((ui.time_sec - ui.check_anim_start) / DUR_CHECK_DRAW).clamp(0.0, 1.0) as f32;
        1.0 - (1.0 - p).powi(3)
    } else {
        1.0
    };

    let list_body = if providers.is_empty() {
        let on_settings = on_action.clone();
        col()
            .w_full()
            .py(6.0)
            .px(10.0)
            .gap(4.0)
            .child(text("尚未配置模型").font(TextStyle::new(12.5, 400.0).lh(18.0)).color(tokens.ink_faint))
            .child(
                el().key("sg-open-settings-models")
                    .h(26.0)
                    .px(8.0)
                    .radius(8.0)
                    .fill(tokens.soft_fill)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .role("button")
                    .label("模型设置")
                    .on_press(move |s: &mut S| on_settings(s, ModelPickerAction::OpenSettingsModels))
                    .child(text("模型设置").font(TextStyle::new(12.0, 500.0)).color(tokens.accent_ink)),
            )
    } else {
        let mut stack = el().key("sg-groups-stack").w_full().h(content_height);
        if ui.hover_alpha.value > 0.005 {
            stack = stack.child(
                el().key("sg-hover-pill")
                    .absolute(PILL_INSET_X, ui.hover_y.value)
                    .size(pill_w, ROW_HEIGHT)
                    .radius(PILL_RADIUS)
                    .fill(tokens.glass_hover)
                    .opacity(ui.hover_alpha.value),
            );
        }
        if let Some(fallback_y) = chosen_y {
            let draw_y = if ui.chosen_initialized {
                ui.chosen_y.value
            } else {
                fallback_y
            };
            stack = stack.child(chosen_pill_el(sky, tokens.dark, pill_w, draw_y));
        }

        let mut rows_col = col().w_full();
        let mut flat_idx = 0usize;
        for (gi, provider) in providers.iter().enumerate() {
            if gi > 0 {
                rows_col = rows_col.child(el().w_full().mt(7.0).pt(5.0).border_sides(
                    [1.0, 0.0, 0.0, 0.0],
                    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.06),
                ));
            }
            if multiple_providers {
                let heading = provider.display_name.as_deref().unwrap_or(&provider.provider_id);
                rows_col = rows_col.child(
                    el().w_full().h(GROUP_TITLE_HEIGHT).pt(2.0).pb(4.0).px(9.0).center_y().child(
                        text(heading)
                            .font(TextStyle::new(10.5, 500.0).lh(13.0).tracking(0.315))
                            .color(tokens.ink_faint)
                            .truncate(),
                    ),
                );
            }
            for (mi, model) in provider.models.iter().enumerate() {
                if mi > 0 {
                    rows_col = rows_col.child(el().h(ROW_GAP));
                }
                let is_selected = current.as_ref().is_some_and(|c| {
                    c.provider.provider_id == provider.provider_id && c.model.model_id == model.model_id
                });
                let row_y = flat_rows[flat_idx].y;
                let row_idx = flat_idx;
                let (pid, mid) = (provider.provider_id.clone(), model.model_id.clone());
                let (ui_hover, act_select) = (ui_mut.clone(), on_action.clone());

                let mut option = row()
                    .key(format!("sg-option-{row_idx}"))
                    .w_full()
                    .h(ROW_HEIGHT)
                    .px(9.0)
                    .gap(8.0)
                    .radius(8.0)
                    .center_y()
                    .cursor(if switching_disabled {
                        Cursor::Default
                    } else {
                        Cursor::Pointer
                    })
                    .opacity(if switching_disabled { 0.55 } else { 1.0 })
                    .focusable(!switching_disabled)
                    .disabled(switching_disabled)
                    .role("option")
                    .label(model.model_id.clone())
                    .help(if switching_disabled {
                        "任务运行中无法切换模型".to_owned()
                    } else {
                        model.model_id.clone()
                    })
                    .press_scale(0.985)
                    .checked(is_selected)
                    .on_hover_change(move |s: &mut S, over, _tx| {
                        let st = ui_hover(s);
                        if over {
                            st.set_hover(Some(row_idx), Some(row_y));
                        } else if st.hovered_model_index == Some(row_idx) {
                            st.set_hover(None, None);
                        }
                    })
                    .on_press(move |s: &mut S| {
                        if !switching_disabled {
                            act_select(
                                s,
                                ModelPickerAction::SelectModel {
                                    provider_id: pid.clone(),
                                    model_id: mid.clone(),
                                },
                            );
                        }
                    })
                    .child(
                        text(model.model_id.clone())
                            .font(TextStyle::new(12.5, if is_selected { 560.0 } else { 400.0 }).lh(16.0))
                            .color(tokens.ink)
                            .truncate(),
                    )
                    .child(el().grow(1.0));

                if ui.focused_model_index == Some(flat_idx) {
                    option = option.box_shadow(shadow(
                        0.0,
                        0.0,
                        1.5,
                        color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.55),
                        true,
                    ));
                }
                if is_selected {
                    option = option.child(el().size(14.0, 14.0).shape(super::motion::draw_check_shape(
                        check_progress,
                        14.0,
                        1.9,
                        tokens.ink,
                    )));
                }
                rows_col = rows_col.child(option);
                flat_idx += 1;
            }
        }
        let mut viewport = col().w_full().max_h(LIST_MAX_HEIGHT);
        if content_height > LIST_MAX_HEIGHT + 1.0 {
            viewport = viewport.scroll(ScrollSpec { stick_bottom: false }).scroll_edge_fade(14.0);
        }
        viewport.child(stack.child(rows_col))
    };

    let mut menu = col()
        .key("sg-menu")
        .w_full()
        .child(col().w_full().pt(LIST_PAD_TOP).px(LIST_PAD_X).pb(LIST_PAD_BOTTOM).child(list_body));

    if current.is_some() {
        let ui_effort = ui_mut.clone();
        let on_commit_variants = variants.clone();
        let (act_effort, act_toggle) = (on_action.clone(), on_action.clone());
        let is_toggle =
            variants.len() == 2 && variants.iter().any(|v| v == "off") && variants.iter().any(|v| v == "on");

        let slider_el = effort_slider(
            &variants,
            resolved_index,
            switching_disabled || variants.len() <= 1,
            sky,
            tokens,
            &ui.effort,
            move |s: &mut S| &mut ui_effort(s).effort,
            move |s: &mut S, idx| {
                if let Some(variant) = on_commit_variants.get(idx) {
                    act_effort(s, ModelPickerAction::SetEffort(variant.clone()));
                }
            },
        );
        let mut effort_wrap = col()
            .key("sg-effort-divider")
            .w_full()
            .border_sides([1.0, 0.0, 0.0, 0.0], color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.075))
            .child(slider_el);
        if is_toggle && !switching_disabled {
            effort_wrap = effort_wrap.child(
                el().key("sg-effort-toggle-hit")
                    .absolute(11.0, 9.0)
                    .size(MODEL_PICKER_WIDTH - 22.0, 16.0)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label("切换推理强度")
                    .on_press(move |s: &mut S| act_toggle(s, ModelPickerAction::ToggleEffort)),
            );
        }
        menu = menu.child(effort_wrap);
    }

    let (ui_esc, ui_keys, ui_leave) = (ui_mut.clone(), ui_mut.clone(), ui_mut);
    let (act_keys, act_esc, act_layout) = (on_action.clone(), on_action.clone(), on_action);
    let key_rows: Vec<(String, String)> =
        flat_rows.into_iter().map(|r| (r.provider_id, r.model_id)).collect();

    el().key("model-picker-popover")
        .w(MODEL_PICKER_WIDTH)
        .role("dialog")
        .label("模型与推理强度")
        .on_layout(move |s: &mut S, r| {
            act_layout(s, ModelPickerAction::PopoverSize([r[2], r[3]]));
        })
        .on_hover_change(move |s: &mut S, over, _tx| {
            if !over {
                ui_leave(s).set_hover(None, None);
            }
        })
        .on_escape(move |s: &mut S, _tx| {
            let st = ui_esc(s);
            if st.effort.dragging || st.effort.preview_ratio.is_some() {
                st.effort.cancel_drag();
            } else {
                act_esc(s, ModelPickerAction::Close);
            }
        })
        .key_layer(move |s: &mut S, ev, _tx| {
            let st = ui_keys(s);
            match &ev.key {
                Key::Escape => {
                    if st.effort.dragging || st.effort.preview_ratio.is_some() {
                        st.effort.cancel_drag();
                    } else {
                        act_keys(s, ModelPickerAction::Close);
                    }
                    true
                }
                Key::Down if !key_rows.is_empty() => {
                    st.focused_model_index =
                        Some(st.focused_model_index.map_or(0, |i| (i + 1) % key_rows.len()));
                    true
                }
                Key::Up if !key_rows.is_empty() => {
                    st.focused_model_index = Some(match st.focused_model_index {
                        Some(0) | None => key_rows.len() - 1,
                        Some(i) => i - 1,
                    });
                    true
                }
                Key::Home if !key_rows.is_empty() => {
                    st.focused_model_index = Some(0);
                    true
                }
                Key::End if !key_rows.is_empty() => {
                    st.focused_model_index = Some(key_rows.len() - 1);
                    true
                }
                Key::Enter if !switching_disabled => {
                    if let Some((pid, mid)) = st.focused_model_index.and_then(|idx| key_rows.get(idx)) {
                        act_keys(
                            s,
                            ModelPickerAction::SelectModel {
                                provider_id: pid.clone(),
                                model_id: mid.clone(),
                            },
                        );
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        })
        .child(glass_card(RADIUS_MODAL, tokens.dark, tokens, menu))
}

/// Returns the static row y-offset for the selected model using the exact layout math shared
/// with [`model_picker_popover`].
pub fn selected_model_row_y(
    catalog: Option<&RedactedModelCatalog>,
    selection: Option<&ModelSelection>,
) -> Option<f32> {
    let current = selected_model(catalog, selection)?;
    let (rows, _) = flatten_model_rows(catalog);
    rows.into_iter()
        .find(|r| r.provider_id == current.provider.provider_id && r.model_id == current.model.model_id)
        .map(|r| r.y)
}

/// Returns the flat row index for the selected model (`sg-option-{idx}`).
pub fn selected_model_flat_index(
    catalog: Option<&RedactedModelCatalog>,
    selection: Option<&ModelSelection>,
) -> Option<usize> {
    let current = selected_model(catalog, selection)?;
    let (rows, _) = flatten_model_rows(catalog);
    rows.into_iter()
        .position(|r| r.provider_id == current.provider.provider_id && r.model_id == current.model.model_id)
}
