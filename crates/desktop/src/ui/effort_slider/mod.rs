//! Native Rune port of Singularity's animated celestial `EffortSlider`.
//!
//! Mirrors `apps/desktop/src/components/EffortSlider.tsx`, `skyArtwork.ts`, and
//! `apps/desktop/src/styles/model-picker.css` with exact Day/Night gradients, parallax drifting
//! clouds/mountains, twinkling stars, spherical `MoonSphere` phases, smooth pointer dragging, and
//! zero-idle-CPU ticking when stationary.

mod sky;
#[cfg(test)]
mod tests;

use std::f32::consts::PI;

use rune::{Color, Cursor, Drag, El, Key, Phase, TextStyle, col, el, row, text};

use crate::state::prefs::ModelPickerSky;
use crate::theme::{ThemeTokens, color_mix_srgb, hex};

pub(super) use sky::{ScalarTween, shadow};
use sky::{build_sky_scene, clamp01, knob_center_x, knob_el, tier_ratio};

pub const EFFORT_TRACK_HEIGHT: f32 = 21.0;
pub const EFFORT_SLIDER_HEIGHT: f32 = 30.0;
pub const EFFORT_TRACK_WIDTH: f32 = 222.0;
pub(super) const INSET: f32 = 12.0;
pub(super) const KNOB_SIZE: f32 = 23.0;
pub(super) const SKY_TILE: f32 = 220.0;
pub(super) const SKY_STRIP_WIDTH: f32 = SKY_TILE * 3.0;

pub(super) const DUR_NEAR: f64 = 4.2;
pub(super) const DUR_FAR: f64 = 8.4;
pub(super) const DUR_STARS_NEAR: f64 = 6.8;
pub(super) const DUR_STARS_FAR: f64 = 13.0;
pub(super) const DUR_TWINKLE: f64 = 2.2;
pub(super) const DUR_LABEL_APPEAR: f64 = 0.18;
pub(super) const DUR_KNOB_SCALE: f64 = 0.18;
pub(super) const MOON_ROT_RAD: f32 = -18.0 * PI / 180.0;
pub(super) const MOON_CENTER: f32 = 12.0;
pub(super) const MOON_RADIUS: f32 = 10.6;
pub(super) const MOON_SEGMENTS: usize = 48;

/// Ephemeral animation and gesture state for [`effort_slider`].
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct EffortSliderState {
    pub preview_ratio: Option<f32>,
    pub visual_ratio: f32,
    pub dragging: bool,
    pub hovered: bool,
    pub kbd_focus: bool,
    pub reduced_motion: bool,
    pub time_sec: f64,
    drift_time_sec: f64,
    grab_shift: f32,
    drag_origin_x: f32,
    drag_track_width: f32,
    ratio_tween: ScalarTween,
    /// Animated delta added to base knob scale `1.0` (`0.06` hover, `0.10` press/drag).
    scale_delta_tween: ScalarTween,
    last_label: Option<String>,
    label_anim_start: Option<f64>,
    initialized: bool,
}

impl EffortSliderState {
    fn set_ratio_target(&mut self, target: f32, from: f32, instant: bool) {
        let dur = (0.175 + f64::from((target - from).abs()) * 0.145).clamp(0.170, 0.320);
        self.ratio_tween.value = from;
        self.ratio_tween.animate_to(target, self.time_sec, dur, instant || self.reduced_motion);
        self.visual_ratio = self.ratio_tween.value;
    }

    /// Synchronizes the slider's target ratio with the selected tier index.
    pub fn sync_target(&mut self, variants_len: usize, selected_index: usize, instant: bool) {
        let target = tier_ratio(variants_len, selected_index);
        if !self.initialized {
            self.initialized = true;
            self.ratio_tween.snap(target);
            self.visual_ratio = target;
            return;
        }
        if (target - self.ratio_tween.target).abs() >= 0.0005 {
            self.set_ratio_target(target, self.visual_ratio, instant);
        }
    }

    /// Triggers the `effort-appear` header text transition when the active tier label changes.
    pub fn sync_label(&mut self, label: Option<&str>) {
        if self.last_label.as_deref() == label {
            return;
        }
        let had_prev = self.last_label.is_some();
        self.last_label = label.map(str::to_owned);
        self.label_anim_start =
            (had_prev && label.is_some() && !self.reduced_motion).then_some(self.time_sec);
    }

    /// Cancels an active pointer gesture without committing.
    pub fn cancel_drag(&mut self) {
        self.dragging = false;
        self.preview_ratio = None;
        self.grab_shift = 0.0;
        self.update_scale_target(false);
    }

    fn update_scale_target(&mut self, disabled: bool) {
        let next = if disabled {
            0.0
        } else if self.preview_ratio.is_some() {
            0.10
        } else if self.hovered {
            0.06
        } else {
            0.0
        };
        if (next - self.scale_delta_tween.target).abs() >= 0.001 {
            self.scale_delta_tween
                .animate_to(next, self.time_sec, DUR_KNOB_SCALE, self.reduced_motion);
        }
    }

    /// Advances active animations and continuous sky drift.
    ///
    /// Returns `true` when another frame should be scheduled, or `false` when idle (0 CPU).
    pub fn tick(&mut self, dt_sec: f64, open: bool, sky: ModelPickerSky, is_max: bool) -> bool {
        if !open {
            return false;
        }
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        self.time_sec += dt;

        if self.reduced_motion {
            self.visual_ratio = self.preview_ratio.unwrap_or(self.ratio_tween.target);
            self.ratio_tween.snap(self.visual_ratio);
            self.scale_delta_tween.snap(self.scale_delta_tween.target);
            self.label_anim_start = None;
            return false;
        }

        let ratio_active = if let Some(preview) = self.preview_ratio {
            self.visual_ratio = preview;
            self.ratio_tween.active = false;
            false
        } else {
            let active = self.ratio_tween.advance(self.time_sec, |p| 1.0 - (1.0 - p).powf(3.2));
            self.visual_ratio = self.ratio_tween.value;
            active
        };
        let scale_active = self.scale_delta_tween.advance(self.time_sec, |p| 1.0 - (1.0 - p).powi(3));
        if self.label_anim_start.is_some_and(|t| self.time_sec - t >= DUR_LABEL_APPEAR) {
            self.label_anim_start = None;
        }
        if is_max {
            self.drift_time_sec += dt;
        }
        ratio_active
            || scale_active
            || self.label_anim_start.is_some()
            || is_max
            || sky == ModelPickerSky::Night
    }

    pub fn is_max(&self, variants_len: usize, selected_index: usize) -> bool {
        variants_len <= 1
            || (!self.dragging
                && self.preview_ratio.is_none()
                && selected_index.min(variants_len - 1) == variants_len - 1)
            || self.visual_ratio >= 0.995
    }

    fn effective_ratio(&self, variants_len: usize, selected_index: usize) -> f32 {
        if variants_len <= 1 {
            1.0
        } else if let Some(preview) = self.preview_ratio {
            clamp01(preview)
        } else if self.initialized {
            clamp01(self.visual_ratio)
        } else {
            tier_ratio(variants_len, selected_index)
        }
    }

    fn read_drag_ratio(&self, x: f32) -> f32 {
        let tw = if self.drag_track_width > 2.0 * INSET + 1.0 {
            self.drag_track_width
        } else {
            EFFORT_TRACK_WIDTH
        };
        clamp01((x - INSET - self.grab_shift) / (tw - 2.0 * INSET).max(1.0))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn handle_drag(
        &mut self,
        drag: &Drag,
        variants_len: usize,
        selected_index: usize,
        disabled: bool,
    ) -> Option<usize> {
        if disabled || variants_len <= 1 {
            return None;
        }
        let last_index = variants_len - 1;
        let current = self.effective_ratio(variants_len, selected_index);
        match drag.phase {
            Phase::Down => {
                self.kbd_focus = false;
                self.drag_track_width = if drag.w.is_finite() && drag.w > 2.0 * INSET + 1.0 {
                    drag.w
                } else {
                    EFFORT_TRACK_WIDTH
                };
                self.drag_origin_x = drag.x;
                let usable = (self.drag_track_width - 2.0 * INSET).max(1.0);
                let delta = drag.x - INSET - usable * current;
                let on_thumb = delta.abs() <= INSET + 4.0;
                self.grab_shift = if on_thumb { delta } else { 0.0 };
                let preview = if on_thumb {
                    current
                } else {
                    (self.read_drag_ratio(drag.x) * last_index as f32).round() / last_index as f32
                };
                self.preview_ratio = Some(preview);
                self.visual_ratio = preview;
                self.dragging = false;
                self.update_scale_target(false);
                None
            }
            Phase::Move => {
                if self.preview_ratio.is_none()
                    || (!self.dragging && (drag.x - self.drag_origin_x).abs() < 2.0)
                {
                    return None;
                }
                self.dragging = true;
                let preview = self.read_drag_ratio(drag.x);
                self.preview_ratio = Some(preview);
                self.visual_ratio = preview;
                None
            }
            Phase::Up => {
                self.preview_ratio?;
                let next_idx = if drag.cancelled || drag.escaped {
                    None
                } else {
                    let clamped =
                        ((self.read_drag_ratio(drag.x) * last_index as f32).round() as usize).min(last_index);
                    (clamped != selected_index.min(last_index)).then_some(clamped)
                };
                let visual_now = self.visual_ratio;
                self.cancel_drag();
                self.visual_ratio = visual_now;
                if let Some(target_idx) = next_idx {
                    self.initialized = true;
                    self.set_ratio_target(target_idx as f32 / last_index as f32, visual_now, false);
                } else {
                    self.sync_target(variants_len, selected_index, false);
                }
                next_idx
            }
        }
    }
}

/// Renders Singularity's celestial `EffortSlider`, generic over host state `S`.
#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn effort_slider<S: 'static>(
    variants: &[String],
    selected_index: usize,
    disabled: bool,
    sky: ModelPickerSky,
    tokens: &ThemeTokens,
    ui: &EffortSliderState,
    ui_mut: impl Fn(&mut S) -> &mut EffortSliderState + Clone + 'static,
    on_commit: impl Fn(&mut S, usize) + Clone + 'static,
) -> El {
    let no_effort = variants.is_empty();
    let single_tier = variants.len() == 1;
    let locked_full = no_effort || single_tier;
    let last_index = variants.len().saturating_sub(1).max(1);
    let safe_selected = if no_effort {
        0
    } else {
        selected_index.min(variants.len() - 1)
    };
    let visual_ratio = ui.effective_ratio(variants.len(), safe_selected);
    let target_ratio = if locked_full {
        1.0
    } else {
        ui.preview_ratio.unwrap_or_else(|| safe_selected as f32 / last_index as f32)
    };
    let active_index = if locked_full {
        0
    } else {
        ((target_ratio * last_index as f32).round() as usize).min(variants.len() - 1)
    };
    let is_disabled = disabled || locked_full;

    let label_p = ui
        .label_anim_start
        .map_or(1.0, |t| ((ui.time_sec - t) / DUR_LABEL_APPEAR).clamp(0.0, 1.0) as f32);
    let mut head = row()
        .w_full()
        .h(16.0)
        .px(2.0)
        .center_y()
        .child(
            text(if no_effort { "无档位" } else { "推理强度" })
                .font(TextStyle::new(11.5, 400.0).lh(15.0))
                .color(tokens.ink_faint),
        )
        .child(el().grow(1.0));
    if !no_effort {
        let mut title = text(variants[active_index].clone())
            .font(TextStyle::new(12.0, 500.0).lh(15.6))
            .color(tokens.accent_ink)
            .opacity(0.2 + 0.8 * (1.0 - (1.0 - label_p).powi(2)));
        if ui.kbd_focus && !is_disabled {
            title = title.border_sides([0.0, 0.0, 1.0, 0.0], tokens.accent_ink);
        }
        head = head.child(el().pt(2.0 * (1.0 - label_p)).child(title));
    }

    let paint_w = knob_center_x(visual_ratio).clamp(0.0, EFFORT_TRACK_WIDTH);
    let mut paint_el = el()
        .key("effort-paint")
        .absolute(0.0, 0.0)
        .size(paint_w, EFFORT_TRACK_HEIGHT)
        .pixel_snap(false)
        .clip_rounded(0.0);
    paint_el = match sky {
        ModelPickerSky::Night => {
            paint_el.linear_gradient(PI, [(0.0, hex("#32467c")), (0.92, hex("#7e7bb0"))])
        }
        ModelPickerSky::Day => paint_el.linear_gradient(
            105.0_f32.to_radians(),
            [
                (0.0, hex("#689ef0")),
                (0.52, hex("#99c9fa")),
                (1.0, hex("#ffe0a8")),
            ],
        ),
    };
    let lane = el()
        .key("effort-lane")
        .absolute(0.0, (EFFORT_SLIDER_HEIGHT - EFFORT_TRACK_HEIGHT) * 0.5)
        .size(EFFORT_TRACK_WIDTH, EFFORT_TRACK_HEIGHT)
        .radius(EFFORT_TRACK_HEIGHT * 0.5)
        .clip_rounded(EFFORT_TRACK_HEIGHT * 0.5)
        .fill(color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.08))
        .child(paint_el.child(build_sky_scene(sky, visual_ratio, ui)));

    let knob = knob_el(sky, visual_ratio, 1.0 + ui.scale_delta_tween.value);

    let variants_len = variants.len();
    let (ui_drag, ui_hover, ui_key) = (ui_mut.clone(), ui_mut.clone(), ui_mut);
    let (commit_drag, commit_key) = (on_commit.clone(), on_commit);
    let mut track = el()
        .key("effort-slider")
        .size(EFFORT_TRACK_WIDTH, EFFORT_SLIDER_HEIGHT)
        .cursor(if is_disabled {
            Cursor::Default
        } else if ui.preview_ratio.is_some() {
            Cursor::Grabbing
        } else {
            Cursor::Grab
        })
        .opacity(if is_disabled && !locked_full {
            0.45
        } else if locked_full {
            0.92
        } else {
            1.0
        })
        .focusable(!is_disabled)
        .role("slider")
        .label("推理强度")
        .range_value(active_index as f64, 0.0, if no_effort { 0.0 } else { last_index as f64 })
        .range_step(1.0)
        .disabled(is_disabled)
        .on_hover_change(move |s: &mut S, over, _tx| {
            let st = ui_hover(s);
            st.hovered = over;
            st.update_scale_target(is_disabled);
        })
        .on_drag(move |s: &mut S, drag, _tx| {
            if let Some(idx) = ui_drag(s).handle_drag(drag, variants_len, safe_selected, is_disabled) {
                commit_drag(s, idx);
            }
        })
        .on_key(move |s: &mut S, ev, _tx| {
            if is_disabled || variants_len <= 1 {
                return false;
            }
            let st = ui_key(s);
            let next = match &ev.key {
                Key::Escape if st.dragging || st.preview_ratio.is_some() => {
                    st.cancel_drag();
                    st.sync_target(variants_len, safe_selected, false);
                    return true;
                }
                Key::Left | Key::Down => safe_selected.saturating_sub(1),
                Key::Right | Key::Up => (safe_selected + 1).min(variants_len - 1),
                Key::Home => 0,
                Key::End => variants_len - 1,
                _ => return false,
            };
            st.kbd_focus = true;
            if next != safe_selected {
                st.sync_target(variants_len, next, false);
                commit_key(s, next);
            }
            true
        })
        .child(lane);

    if !no_effort {
        for i in 0..variants.len() {
            let tick_ratio = if single_tier {
                1.0
            } else {
                i as f32 / last_index as f32
            };
            let past = tick_ratio < visual_ratio - 0.02;
            let mut dot = el()
                .key(format!("effort-tier-{i}"))
                .absolute(knob_center_x(tick_ratio) - 1.5, EFFORT_SLIDER_HEIGHT * 0.5 - 1.5)
                .size(3.0, 3.0)
                .radius(1.5)
                .fill(if past {
                    hex("#ffffffd6")
                } else {
                    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.25)
                });
            if past {
                dot = dot.box_shadow(shadow(0.0, 0.0, 1.0, hex("#ffffff55"), false));
            }
            track = track.child(dot);
        }
    }

    col().w_full().pt(9.0).px(11.0).pb(10.0).gap(5.0).child(head).child(track.child(knob))
}
