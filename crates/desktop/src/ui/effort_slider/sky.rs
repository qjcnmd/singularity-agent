//! Native Rune port of Singularity's animated celestial `EffortSlider`.
//!
//! Mirrors `apps/desktop/src/components/EffortSlider.tsx`, `skyArtwork.ts`, and
//! `apps/desktop/src/styles/model-picker.css` with exact Day/Night gradients, parallax drifting
//! clouds/mountains, twinkling stars, spherical `MoonSphere` phases, smooth pointer dragging, and
//! zero-idle-CPU ticking when stationary.

use std::f32::consts::{PI, TAU};
use std::sync::LazyLock;

use rune::shape::{Gradient, LineCap, Path};
use rune::{Color, El, Shadow, Shape, el};

use crate::state::prefs::ModelPickerSky;
use crate::theme::{apply_shadows, hex};

use super::{
    DUR_FAR, DUR_NEAR, DUR_STARS_FAR, DUR_STARS_NEAR, DUR_TWINKLE, EFFORT_SLIDER_HEIGHT, EFFORT_TRACK_HEIGHT,
    EFFORT_TRACK_WIDTH, EffortSliderState, INSET, KNOB_SIZE, MOON_CENTER, MOON_RADIUS, MOON_ROT_RAD,
    MOON_SEGMENTS, SKY_STRIP_WIDTH, SKY_TILE,
};

pub(super) const FAR_MOUNTAIN_SEGS: &str =
    "L X24 10 L X50 13 L X78 8 L X108 13 L X136 9.5 L X166 13.5 L X194 9 L X220 14";
pub(super) const NEAR_MOUNTAIN_SEGS: &str =
    "L X18 11.5 L X38 15.5 L X62 8.5 L X88 15.5 L X114 10.5 L X142 16 L X170 7.8 L X196 14.5 L X220 16.5";
pub(super) const FAR_CLOUD_PUFFS: &str = "C X10 16 X15 10.5 X26 10.5 C X34 10.5 X39 5.5 X51 6 C X62 6.5 X67 11.5 X78 12.5 C X88 13.5 X94 15 X106 15 C X118 15 X124 9.5 X136 9.5 C X146 9.5 X152 5 X165 6 C X177 7 X182 12 X194 13.5 C X204 14.8 X212 16 X220 16";
pub(super) const NEAR_CLOUD_PUFFS: &str = "C X12 17 X18 12 X30 12.5 C X40 13 X46 8 X60 8.5 C X72 9 X78 14 X92 15 C X104 16 X112 11.5 X126 11.5 C X138 11.5 X144 7.5 X158 8 C X170 8.5 X176 13.5 X190 14.5 C X202 15.5 X210 17 X220 17";
pub(super) const MOON_CRATERS: &[(f32, f32, f32)] = &[
    (9.2, 9.4, 2.7),
    (15.3, 14.6, 2.2),
    (14.2, 8.1, 1.4),
    (8.6, 15.2, 1.3),
];

#[derive(Clone, Copy)]
pub(super) struct StarSpec {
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

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub(super) fn star_field<const N: usize>(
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

pub(crate) const fn shadow(y: f32, blur: f32, spread: f32, color: Color, inset: bool) -> Shadow {
    Shadow { x: 0.0, y, blur, spread, color, inset }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ScalarTween {
    pub value: f32,
    pub target: f32,
    from: f32,
    start_sec: f64,
    duration_sec: f64,
    pub active: bool,
}

impl ScalarTween {
    pub(crate) fn snap(&mut self, v: f32) {
        (self.value, self.target, self.from, self.active) = (v, v, v, false);
    }
    pub(crate) fn animate_to(&mut self, target: f32, now_sec: f64, dur: f64, instant: bool) {
        self.target = target;
        if instant || (target - self.value).abs() < 0.0008 {
            self.snap(target);
        } else {
            (self.from, self.start_sec, self.duration_sec, self.active) =
                (self.value, now_sec, dur.max(0.001), true);
        }
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub(crate) fn advance(&mut self, now_sec: f64, ease: fn(f64) -> f64) -> bool {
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

pub(super) fn tiled_svg_path(segs: &str, start_y: f32) -> Path {
    let mut svg = format!("M 0 21 V {start_y}");
    for tile in 0..3 {
        let ox = tile as f32 * SKY_TILE;
        for tok in segs.split_whitespace() {
            svg.push(' ');
            if let Some(num) = tok.strip_prefix('X').and_then(|s| s.parse::<f32>().ok()) {
                use std::fmt::Write as _;
                let _ = write!(svg, "{}", ox + num);
            } else {
                svg.push_str(tok);
            }
        }
    }
    svg.push_str(" V 21 Z");
    Path::from_svg(&svg)
}

pub(super) fn clamp01(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub(super) fn rgba_f(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::srgba_u8(r, g, b, (clamp01(a) * 255.0).round() as u8)
}

pub(super) fn rotate_moon(x: f32, y: f32) -> [f32; 2] {
    let (sin_a, cos_a) = MOON_ROT_RAD.sin_cos();
    let (dx, dy) = (x - MOON_CENTER, y - MOON_CENTER);
    [
        MOON_CENTER + dx * cos_a - dy * sin_a,
        MOON_CENTER + dx * sin_a + dy * cos_a,
    ]
}

pub(super) fn circle_points(cx: f32, cy: f32, r: f32, segments: usize) -> Vec<[f32; 2]> {
    (0..segments)
        .map(|i| {
            let t = TAU * i as f32 / segments as f32;
            [cx + r * t.cos(), cy + r * t.sin()]
        })
        .collect()
}

pub(super) fn moon_lit_path(illumination: f32) -> Path {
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
pub(super) fn clipped_crater_path(cx: f32, cy: f32, r: f32, illumination: f32) -> Option<Path> {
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

pub(super) fn moon_sphere_el(ratio: f32) -> El {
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

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub(super) fn stars_shape(stars: &[StarSpec], time_sec: f64, ratio: f32, offset_x: f32) -> Shape {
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

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub(super) fn drift_offset(drift_time_sec: f64, period_sec: f64) -> f32 {
    ((drift_time_sec / period_sec).rem_euclid(1.0) * f64::from(SKY_TILE)) as f32
}

pub(super) fn tier_ratio(variants_len: usize, selected_index: usize) -> f32 {
    if variants_len <= 1 {
        1.0
    } else {
        selected_index.min(variants_len - 1) as f32 / (variants_len - 1) as f32
    }
}

pub(super) fn knob_center_x(ratio: f32) -> f32 {
    INSET + (EFFORT_TRACK_WIDTH - 2.0 * INSET) * clamp01(ratio)
}

pub(super) fn full_track_el() -> El {
    el().absolute(0.0, 0.0).size(EFFORT_TRACK_WIDTH, EFFORT_TRACK_HEIGHT)
}

pub(super) fn sky_strip_el(key: &'static str, x: f32, y: f32, path: &Path, color: Color) -> El {
    el().key(key)
        .absolute(0.0, y)
        .size(SKY_STRIP_WIDTH, EFFORT_TRACK_HEIGHT)
        .offset(x, 0.0)
        .offset_motion(rune::Spring::NONE)
        .pixel_snap(false)
        .pixel_snap_offset(false)
        .shape(Shape::new().fill_path(path, color))
}

pub(super) fn radial_wash(
    cx: f32,
    cy: f32,
    radius: impl Into<rune::shape::RadialRadius>,
    color: Color,
) -> El {
    full_track_el().radial_gradient([cx, cy], radius, [(0.0, color), (1.0, Color::TRANSPARENT)])
}

pub(super) fn build_sky_scene(sky: ModelPickerSky, ratio: f32, state: &EffortSliderState) -> El {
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

pub(super) fn knob_el(sky: ModelPickerSky, ratio: f32, scale: f32) -> El {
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
