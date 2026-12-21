//! Native Rune port of Singularity's animated celestial `EffortSlider`.
//!
//! Mirrors `apps/desktop/src/components/EffortSlider.tsx`, `skyArtwork.ts`, and
//! `apps/desktop/src/styles/model-picker.css` with exact Day/Night gradients, parallax drifting
//! clouds/mountains, twinkling stars, spherical `MoonSphere` phases, smooth pointer dragging, and
//! zero-idle-CPU ticking when stationary.

use std::f32::consts::{PI, TAU};
use std::sync::LazyLock;

use rune::shape::{Gradient, LineCap, Path};
use rune::{Color, Cursor, Drag, El, Key, Phase, Shadow, Shape, TextStyle, col, el, row, text};

use crate::state::prefs::ModelPickerSky;
use crate::theme::{ThemeTokens, apply_shadows, color_mix_srgb, hex};

pub const EFFORT_TRACK_HEIGHT: f32 = 21.0;
pub const EFFORT_SLIDER_HEIGHT: f32 = 30.0;
pub const EFFORT_TRACK_WIDTH: f32 = 222.0;
const INSET: f32 = 12.0;
const KNOB_SIZE: f32 = 23.0;
const SKY_TILE: f32 = 220.0;
const SKY_STRIP_WIDTH: f32 = SKY_TILE * 3.0;

const DUR_NEAR: f64 = 4.2;
const DUR_FAR: f64 = 8.4;
const DUR_STARS_NEAR: f64 = 6.8;
const DUR_STARS_FAR: f64 = 13.0;
const DUR_TWINKLE: f64 = 2.2;
const DUR_LABEL_APPEAR: f64 = 0.18;
const DUR_KNOB_SCALE: f64 = 0.18;
const MOON_ROT_RAD: f32 = -18.0 * PI / 180.0;
const MOON_CENTER: f32 = 12.0;
const MOON_RADIUS: f32 = 10.6;
const MOON_SEGMENTS: usize = 48;

const FAR_MOUNTAIN_SEGS: &str =
    "L X24 10 L X50 13 L X78 8 L X108 13 L X136 9.5 L X166 13.5 L X194 9 L X220 14";
const NEAR_MOUNTAIN_SEGS: &str =
    "L X18 11.5 L X38 15.5 L X62 8.5 L X88 15.5 L X114 10.5 L X142 16 L X170 7.8 L X196 14.5 L X220 16.5";
const FAR_CLOUD_PUFFS: &str = "C X10 16 X15 10.5 X26 10.5 C X34 10.5 X39 5.5 X51 6 C X62 6.5 X67 11.5 X78 12.5 C X88 13.5 X94 15 X106 15 C X118 15 X124 9.5 X136 9.5 C X146 9.5 X152 5 X165 6 C X177 7 X182 12 X194 13.5 C X204 14.8 X212 16 X220 16";
const NEAR_CLOUD_PUFFS: &str = "C X12 17 X18 12 X30 12.5 C X40 13 X46 8 X60 8.5 C X72 9 X78 14 X92 15 C X104 16 X112 11.5 X126 11.5 C X138 11.5 X144 7.5 X158 8 C X170 8.5 X176 13.5 X190 14.5 C X202 15.5 X210 17 X220 17";
const MOON_CRATERS: &[(f32, f32, f32)] = &[
    (9.2, 9.4, 2.7),
    (15.3, 14.6, 2.2),
    (14.2, 8.1, 1.4),
    (8.6, 15.2, 1.3),
];

#[derive(Clone, Copy)]
struct StarSpec {
    x: f32,
    y: f32,
    size: f32,
    delay: f64,
}

static FAR_MOUNTAIN_PATH: LazyLock<Path> = LazyLock::new(|| tiled_svg_path(FAR_MOUNTAIN_SEGS, 14.0));
static NEAR_MOUNTAIN_PATH: LazyLock<Path> = LazyLock::new(|| tiled_svg_path(NEAR_MOUNTAIN_SEGS, 16.5));
static FAR_CLOUD_PATH: LazyLock<Path> = LazyLock::new(|| tiled_svg_path(FAR_CLOUD_PUFFS, 16.0));
static NEAR_CLOUD_PATH: LazyLock<Path> = LazyLock::new(|| tiled_svg_path(NEAR_CLOUD_PUFFS, 17.0));
static STARS_FAR: LazyLock<[StarSpec; 14]> =
    LazyLock::new(|| star_field(53, 11, 2.2, 31, 10, 4, 2.1, 1.44, 0.37));
static STARS_NEAR: LazyLock<[StarSpec; 12]> =
    LazyLock::new(|| star_field(71, 19, 2.5, 43, 13, 3, 2.6, 1.8, 0.29));

#[allow(clippy::too_many_arguments)]
fn star_field<const N: usize>(
    xs: usize,
    xo: usize,
    y0: f32,
    ys: usize,
    ym: usize,
    sm: usize,
    sb: f32,
    ss: f32,
    ds: f64,
) -> [StarSpec; N] {
    std::array::from_fn(|i| StarSpec {
        x: ((i * xs + xo) % (SKY_TILE as usize)) as f32,
        y: y0 + ((i * ys) % ym) as f32,
        size: if i % sm == 0 { sb } else { ss },
        delay: -(i as f64 * ds),
    })
}

pub(super) const fn shadow(y: f32, blur: f32, spread: f32, color: Color, inset: bool) -> Shadow {
    Shadow { x: 0.0, y, blur, spread, color, inset }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ScalarTween {
    pub value: f32,
    pub target: f32,
    from: f32,
    start_sec: f64,
    duration_sec: f64,
    pub active: bool,
}

impl ScalarTween {
    pub fn snap(&mut self, v: f32) {
        (self.value, self.target, self.from, self.active) = (v, v, v, false);
    }
    pub fn animate_to(&mut self, target: f32, now_sec: f64, dur: f64, instant: bool) {
        self.target = target;
        if instant || (target - self.value).abs() < 0.0008 {
            self.snap(target);
        } else {
            (self.from, self.start_sec, self.duration_sec, self.active) =
                (self.value, now_sec, dur.max(0.001), true);
        }
    }
    pub fn advance(&mut self, now_sec: f64, ease: fn(f64) -> f64) -> bool {
        if !self.active {
            return false;
        }
        let p = ((now_sec - self.start_sec) / self.duration_sec).clamp(0.0, 1.0);
        self.value = if p >= 1.0 {
            self.active = false;
            self.target
        } else {
            self.from + (self.target - self.from) * ease(p) as f32
        };
        self.active
    }
}

fn tiled_svg_path(segs: &str, start_y: f32) -> Path {
    let mut svg = format!("M 0 21 V {start_y}");
    for tile in 0..3 {
        let ox = tile as f32 * SKY_TILE;
        for tok in segs.split_whitespace() {
            svg.push(' ');
            if let Some(num) = tok.strip_prefix('X').and_then(|s| s.parse::<f32>().ok()) {
                svg.push_str(&format!("{}", ox + num));
            } else {
                svg.push_str(tok);
            }
        }
    }
    svg.push_str(" V 21 Z");
    Path::from_svg(&svg)
}

fn clamp01(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

fn rgba_f(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::srgba_u8(r, g, b, (clamp01(a) * 255.0).round() as u8)
}

fn rotate_moon(x: f32, y: f32) -> [f32; 2] {
    let (sin_a, cos_a) = MOON_ROT_RAD.sin_cos();
    let (dx, dy) = (x - MOON_CENTER, y - MOON_CENTER);
    [
        MOON_CENTER + dx * cos_a - dy * sin_a,
        MOON_CENTER + dx * sin_a + dy * cos_a,
    ]
}

fn circle_points(cx: f32, cy: f32, r: f32, segments: usize) -> Vec<[f32; 2]> {
    (0..segments)
        .map(|i| {
            let t = TAU * i as f32 / segments as f32;
            [cx + r * t.cos(), cy + r * t.sin()]
        })
        .collect()
}

fn moon_lit_path(illumination: f32) -> Path {
    let k = 1.0 - 2.0 * clamp01(illumination);
    let half = MOON_SEGMENTS / 2;
    let mut path = Path::new();
    for i in 0..=half {
        let t = -PI * 0.5 + PI * i as f32 / half as f32;
        let pt = rotate_moon(MOON_CENTER + MOON_RADIUS * t.cos(), MOON_CENTER + MOON_RADIUS * t.sin());
        path = if i == 0 {
            path.move_to(pt)
        } else {
            path.line_to(pt)
        };
    }
    if k.abs() >= 0.005 {
        for i in 1..half {
            let t = PI * 0.5 - PI * i as f32 / half as f32;
            path = path.line_to(rotate_moon(
                MOON_CENTER + k * MOON_RADIUS * t.cos(),
                MOON_CENTER + MOON_RADIUS * t.sin(),
            ));
        }
    }
    path.close()
}

/// Clips a crater disc analytically against the lit terminator (`x >= x_term(y)`).
fn clipped_crater_path(cx: f32, cy: f32, r: f32, illumination: f32) -> Option<Path> {
    let k = 1.0 - 2.0 * clamp01(illumination);
    let bands = 14usize;
    let (mut left, mut right) = (Vec::with_capacity(bands + 1), Vec::with_capacity(bands + 1));
    for i in 0..=bands {
        let y = cy - r + (2.0 * r) * (i as f32 / bands as f32);
        let (dy_m, dy_c) = (y - MOON_CENTER, y - cy);
        if dy_m.abs() >= MOON_RADIUS || dy_c.abs() > r {
            continue;
        }
        let moon_half = (MOON_RADIUS * MOON_RADIUS - dy_m * dy_m).sqrt();
        let crater_half = (r * r - dy_c * dy_c).max(0.0).sqrt();
        let x_left = (cx - crater_half).max(MOON_CENTER + k * moon_half);
        let x_right = (cx + crater_half).min(MOON_CENTER + moon_half);
        if x_right - x_left > 0.03 {
            left.push(rotate_moon(x_left, y));
            right.push(rotate_moon(x_right, y));
        }
    }
    if left.len() < 2 {
        return None;
    }
    let mut path = Path::new().move_to(left[0]);
    for &pt in left[1..].iter().chain(right.iter().rev()) {
        path = path.line_to(pt);
    }
    Some(path.close())
}

fn moon_sphere_el(ratio: f32) -> El {
    let r = clamp01(ratio);
    let p = 0.14 + 0.86 * r;
    let crater_alpha = ((p - 0.28) / 0.72).max(0.0) * 0.22;
    let rim_alpha = 0.22 + (0.08 + r * 0.45) * 0.25;
    let dark_stops = [
        (0.0, hex("#313968")),
        (0.68, hex("#1d2246")),
        (1.0, hex("#131733")),
    ];
    let lit_stops = [
        (0.0, hex("#fffef8")),
        (0.58, hex("#fff3c6")),
        (1.0, hex("#edd188")),
    ];
    let outer = circle_points(MOON_CENTER, MOON_CENTER, MOON_RADIUS, MOON_SEGMENTS);
    let rim = circle_points(MOON_CENTER, MOON_CENTER, 10.25, MOON_SEGMENTS);
    let mut shape = Shape::new()
        .view_box(24.0, 24.0)
        .fill_path_gradient(
            &Path::new().polygon(outer),
            Gradient::radial(rotate_moon(8.4, 7.68), 17.28, dark_stops),
        )
        .stroke_with(rim, true, 0.7, LineCap::Round, rgba_f(220, 230, 255, rim_alpha))
        .fill_path_gradient(&moon_lit_path(p), Gradient::radial(rotate_moon(14.88, 9.12), 16.32, lit_stops));

    if crater_alpha > 0.01 {
        let color = hex("#c9ab67").alpha(crater_alpha);
        for &(cx, cy, cr) in MOON_CRATERS {
            if let Some(cp) = clipped_crater_path(cx, cy, cr, p) {
                shape = shape.fill_path(&cp, color);
            }
        }
    }
    el().size(KNOB_SIZE, KNOB_SIZE).shape(shape)
}

fn stars_shape(stars: &[StarSpec], time_sec: f64, ratio: f32, offset_x: f32) -> Shape {
    let r = clamp01(ratio);
    let (from_a, to_a, glow_base) = (0.14 + 0.14 * r, 0.36 + 0.64 * r, 0.25 + 0.75 * r);
    let mut shape = Shape::new();
    for tile in 0..3 {
        let base_x = tile as f32 * SKY_TILE + offset_x;
        for star in stars {
            let sx = base_x + star.x;
            if !(-6.0..=EFFORT_TRACK_WIDTH + 6.0).contains(&sx) {
                continue;
            }
            let phase = ((time_sec - star.delay) / DUR_TWINKLE).rem_euclid(2.0);
            let u = if phase <= 1.0 { phase } else { 2.0 - phase } as f32;
            let wave = u * u * (3.0 - 2.0 * u);
            let rad = star.size * 0.5;
            if wave > 0.15 {
                let outer_r = rad + 1.6;
                let inner_r = rad + 0.8;
                shape = shape
                    .rounded_rect(
                        [sx - 1.6, star.y - 1.6, star.size + 3.2, star.size + 3.2],
                        outer_r,
                        rgba_f(255, 252, 232, glow_base * wave * 0.10),
                    )
                    .rounded_rect(
                        [sx - 0.8, star.y - 0.8, star.size + 1.6, star.size + 1.6],
                        inner_r,
                        rgba_f(255, 252, 232, glow_base * wave * 0.22),
                    );
            }
            shape = shape.rounded_rect(
                [sx, star.y, star.size, star.size],
                rad,
                Color::WHITE.alpha(from_a + (to_a - from_a) * wave),
            );
        }
    }
    shape
}

fn drift_offset(drift_time_sec: f64, period_sec: f64) -> f32 {
    ((drift_time_sec / period_sec).rem_euclid(1.0) * f64::from(SKY_TILE)) as f32
}

fn tier_ratio(variants_len: usize, selected_index: usize) -> f32 {
    if variants_len <= 1 {
        1.0
    } else {
        selected_index.min(variants_len - 1) as f32 / (variants_len - 1) as f32
    }
}

fn knob_center_x(ratio: f32) -> f32 {
    INSET + (EFFORT_TRACK_WIDTH - 2.0 * INSET) * clamp01(ratio)
}

/// Ephemeral animation and gesture state for [`effort_slider`].
#[derive(Clone, Debug, Default)]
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

fn full_track_el() -> El {
    el().absolute(0.0, 0.0).size(EFFORT_TRACK_WIDTH, EFFORT_TRACK_HEIGHT)
}

fn sky_strip_el(key: &'static str, x: f32, y: f32, path: &Path, color: Color) -> El {
    el().key(key)
        .absolute(0.0, y)
        .size(SKY_STRIP_WIDTH, EFFORT_TRACK_HEIGHT)
        .offset(x, 0.0)
        .offset_motion(rune::Spring::NONE)
        .pixel_snap(false)
        .pixel_snap_offset(false)
        .shape(Shape::new().fill_path(path, color))
}

fn radial_wash(cx: f32, cy: f32, radius: impl Into<rune::shape::RadialRadius>, color: Color) -> El {
    full_track_el().radial_gradient([cx, cy], radius, [(0.0, color), (1.0, Color::TRANSPARENT)])
}

fn build_sky_scene(sky: ModelPickerSky, ratio: f32, state: &EffortSliderState) -> El {
    let r = clamp01(ratio);
    let (far_x, near_x) = (
        -10.0 * r - drift_offset(state.drift_time_sec, DUR_FAR),
        -24.0 * r - drift_offset(state.drift_time_sec, DUR_NEAR),
    );
    let wrap = el().size(EFFORT_TRACK_WIDTH, EFFORT_TRACK_HEIGHT);
    match sky {
        ModelPickerSky::Night => {
            let sf = -10.0 * r - drift_offset(state.drift_time_sec, DUR_STARS_FAR);
            let sn = -24.0 * r - drift_offset(state.drift_time_sec, DUR_STARS_NEAR);
            let glow_cx = (12.0 + 198.0 * r) / EFFORT_TRACK_WIDTH;
            let night_stops = [
                (0.0, rgba_f(10, 14, 52, 0.28 + 0.72 * r)),
                (1.0, rgba_f(44, 34, 108, 0.25 + 0.72 * r)),
            ];
            wrap.linear_gradient(PI, night_stops)
                .child(radial_wash(glow_cx, 0.5, 93.2, rgba_f(255, 243, 198, 0.08 + 0.24 * r)))
                .child(full_track_el().key("effort-stars-far").pixel_snap(false).shape(stars_shape(
                    &*STARS_FAR,
                    state.time_sec,
                    r,
                    sf,
                )))
                .child(sky_strip_el("effort-far-strip", far_x, 0.0, &FAR_MOUNTAIN_PATH, hex("#1f2c5b88")))
                .child(full_track_el().key("effort-stars-near").pixel_snap(false).shape(stars_shape(
                    &*STARS_NEAR,
                    state.time_sec,
                    r,
                    sn,
                )))
                .child(sky_strip_el("effort-near-strip", near_x, 0.0, &NEAR_MOUNTAIN_PATH, hex("#0e1836d6")))
        }
        ModelPickerSky::Day => {
            let wash_cx = (16.0 + 190.0 * r) / EFFORT_TRACK_WIDTH;
            wrap.child(radial_wash(wash_cx, 0.52, [122.0, 18.0], rgba_f(255, 232, 162, 0.32 + 0.52 * r)))
                .child(sky_strip_el(
                    "effort-far-strip",
                    far_x,
                    0.0,
                    &FAR_CLOUD_PATH,
                    rgba_f(255, 250, 242, 0.72 * (0.68 - 0.18 * r)),
                ))
                .child(sky_strip_el(
                    "effort-near-strip",
                    near_x,
                    2.0,
                    &NEAR_CLOUD_PATH,
                    rgba_f(255, 253, 248, 0.90 * (0.88 - 0.14 * r)),
                ))
        }
    }
}

fn knob_el(sky: ModelPickerSky, ratio: f32, scale: f32) -> El {
    let base = el()
        .key("effort-knob")
        .absolute(knob_center_x(ratio) - KNOB_SIZE * 0.5, (EFFORT_SLIDER_HEIGHT - KNOB_SIZE) * 0.5)
        .size(KNOB_SIZE, KNOB_SIZE)
        .radius(KNOB_SIZE * 0.5)
        .pixel_snap(false)
        .scale(scale);
    match sky {
        ModelPickerSky::Night => {
            let s = [
                shadow(2.0, 6.0, 0.0, rgba_f(10, 16, 44, 0.34), false),
                shadow(0.0, 2.0 + 11.0 * ratio, 0.0, rgba_f(255, 240, 186, 0.06 + 0.48 * ratio), false),
            ];
            apply_shadows(base.child(moon_sphere_el(ratio)), &s)
        }
        ModelPickerSky::Day => {
            let stops = [
                (0.0, hex("#ffe694")),
                (0.36, hex("#fff4cc")),
                (0.74, Color::WHITE),
                (1.0, hex("#f8f9fc")),
            ];
            let s = [
                shadow(2.0, 6.0, 0.0, rgba_f(28, 48, 86, 0.20), false),
                shadow(0.0, 0.0, 0.5, rgba_f(28, 48, 86, 0.08), false),
                shadow(0.0, 3.0 + 6.0 * ratio, 0.0, rgba_f(255, 214, 112, 0.20 + 0.42 * ratio), false),
            ];
            apply_shadows(base.radial_gradient([0.5, 0.5], KNOB_SIZE * 0.5, stops), &s)
        }
    }
}

/// Renders Singularity's celestial `EffortSlider`, generic over host state `S`.
#[allow(clippy::too_many_arguments)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_target_maps_low_to_left_and_max_to_right() {
        let mut s = EffortSliderState::default();
        s.sync_target(4, 0, true);
        assert_eq!(s.visual_ratio, 0.0);
        s.sync_target(4, 1, true);
        assert!((s.visual_ratio - 1.0 / 3.0).abs() < 1e-4);
        s.sync_target(4, 3, true);
        assert_eq!(s.visual_ratio, 1.0);
        s.sync_target(4, 0, true);
        assert_eq!(s.visual_ratio, 0.0);
    }

    #[test]
    fn sync_target_single_or_empty_defaults_to_full() {
        let mut s = EffortSliderState::default();
        s.sync_target(1, 0, true);
        assert_eq!(s.visual_ratio, 1.0);
    }
}
