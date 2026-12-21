//! Shared CSS-matched interactive motion primitives for the native Rune desktop UI.
//!
//! All timers return `false` from `tick()` once settled so Rune draws zero idle frames at rest.

use std::sync::OnceLock;
use std::time::Duration;

use rune::{Anim, Color, Curve, Easing, El, Path, Shape};

pub const DUR_MENU: f64 = 0.09;
pub const DUR_FAST: f64 = 0.14;
pub const DUR_FADE: f64 = 0.18;
pub const DUR_BACKDROP: f64 = 0.20;
pub const DUR_SMOOTH: f64 = 0.50;
pub const DUR_SPRING: f64 = 0.567;
pub const DUR_DISCLOSURE: f64 = 0.30;
pub const DUR_DRAWER: f64 = 0.28;
pub const DUR_TODO_FOLD: f64 = 0.34;
pub const DUR_BAR: f64 = 0.42;

const SPRING_POP_PRESET: (f64, f64) = (1.0, 0.38);
const SPRING_SMOOTH_PRESET: (f64, f64) = (1.0, 0.32);

struct SpringLut {
    samples: Vec<f32>,
    duration: f64,
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
fn build_spring_lut(damping: f64, response: f64) -> SpringLut {
    let stiffness = (2.0 * std::f64::consts::PI / response).powi(2);
    let friction = 4.0 * std::f64::consts::PI * damping / response;
    let step = 1.0 / 240.0;
    let mut raw = vec![0.0_f64];
    let (mut pos, mut vel, mut time) = (0.0_f64, 0.0_f64, 0.0_f64);
    while time < 2.5 {
        for _ in 0..4 {
            vel += (-stiffness * (pos - 1.0) - friction * vel) * step;
            pos += vel * step;
        }
        time += step * 4.0;
        raw.push(pos);
        if time > 0.15 && (pos - 1.0).abs() < 0.002 && vel.abs() < 0.02 {
            break;
        }
    }
    if let Some(last) = raw.last_mut() {
        *last = 1.0;
    }
    let count = raw.len().min(64);
    let samples = (0..count)
        .map(|i| {
            let idx = if count <= 1 {
                0
            } else {
                i * (raw.len() - 1) / (count - 1)
            };
            raw.get(idx).copied().unwrap_or(1.0) as f32
        })
        .collect();
    SpringLut { samples, duration: time }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
fn sample_lut(lut: &SpringLut, p: f64) -> f32 {
    let t = p.clamp(0.0, 1.0);
    if t >= 1.0 || lut.samples.is_empty() {
        return 1.0;
    }
    if t <= 0.0 {
        return lut.samples[0];
    }
    let scaled = t * (lut.samples.len() - 1) as f64;
    let lo = scaled.floor() as usize;
    let hi = (lo + 1).min(lut.samples.len() - 1);
    let frac = (scaled - lo as f64) as f32;
    lut.samples[lo] + (lut.samples[hi] - lut.samples[lo]) * frac
}

fn pop_lut() -> &'static SpringLut {
    static LUT: OnceLock<SpringLut> = OnceLock::new();
    LUT.get_or_init(|| build_spring_lut(SPRING_POP_PRESET.0, SPRING_POP_PRESET.1))
}

fn smooth_lut() -> &'static SpringLut {
    static LUT: OnceLock<SpringLut> = OnceLock::new();
    LUT.get_or_init(|| build_spring_lut(SPRING_SMOOTH_PRESET.0, SPRING_SMOOTH_PRESET.1))
}

/// Clamps frame delta seconds to `0.0..=0.25` (treating NaN/negative values as `0.0`).
#[inline]
pub(crate) fn clamp_dt(dt_sec: f64) -> f64 {
    if dt_sec.is_finite() && dt_sec > 0.0 {
        dt_sec.min(0.25)
    } else {
        0.0
    }
}

/// Clamps frame delta seconds (`f32`) to `0.0..=0.25`.
#[inline]
pub(crate) fn clamp_dt_f32(dt_sec: f32) -> f32 {
    if dt_sec.is_finite() && dt_sec > 0.0 {
        dt_sec.min(0.25)
    } else {
        0.0
    }
}

/// Evaluates CSS `cubic-bezier(x1, y1, x2, y2)` y-value at progress `t` via bisection.
pub(crate) fn ease_cubic_bezier_y(x1: f64, y1: f64, x2: f64, y2: f64, t: f64) -> f64 {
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

/// Critically-damped `--spring` (`damping: 1, response: 0.38`) matching `apps/desktop/src/motion.ts`.
pub fn ease_spring(p: f64) -> f32 {
    sample_lut(pop_lut(), p)
}

/// Critically-damped `--smooth` (`damping: 1, response: 0.32`) matching `apps/desktop/src/motion.ts`.
pub fn ease_smooth(p: f64) -> f32 {
    sample_lut(smooth_lut(), p)
}

/// `--ease-out`: `cubic-bezier(0.23, 1, 0.32, 1)`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn ease_out(p: f64) -> f32 {
    ease_cubic_bezier_y(0.23, 1.0, 0.32, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// CSS `ease-in-out`: `cubic-bezier(0.42, 0, 0.58, 1)`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn ease_css_in_out(p: f64) -> f32 {
    ease_cubic_bezier_y(0.42, 0.0, 0.58, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// Drawer/panel ease-out: `cubic-bezier(0.22, 1, 0.36, 1)`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn ease_drawer(p: f64) -> f32 {
    ease_cubic_bezier_y(0.22, 1.0, 0.36, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// Disclosures (~300ms critically-damped feel, matching `--disclosure-duration`).
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn disclosure_anim() -> Anim {
    Curve::tween_proportional(DUR_DISCLOSURE as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Rotating chevrons and calm transitions matching `--smooth` (`~500ms` spring duration).
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn smooth_anim() -> Anim {
    Curve::tween_proportional((smooth_lut().duration * 0.6) as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Fast hover scale (`140ms cubic-bezier(0.23, 1, 0.32, 1)`).
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn fast_anim() -> Anim {
    Curve::tween_proportional(DUR_FAST as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Context capsule chevron overshoot (`220ms cubic-bezier(0.22, 1.14, 0.36, 1)`).
pub fn capsule_chevron_anim() -> Anim {
    Curve::tween_proportional(0.22, Easing::cubic(0.22, 1.14, 0.36, 1.0))
}

/// Right-rail chevron (`180ms cubic-bezier(0.22, 1, 0.36, 1)`).
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn panel_chevron_anim() -> Anim {
    Curve::tween_proportional(DUR_FADE as f32, Easing::cubic(0.22, 1.0, 0.36, 1.0))
}

/// Todo list fold (`340ms cubic-bezier(0.22, 1, 0.36, 1)`).
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn todo_fold_anim() -> Anim {
    Curve::tween_proportional(DUR_TODO_FOLD as f32, Easing::cubic(0.22, 1.0, 0.36, 1.0))
}

/// Progress & context usage meters (`420ms cubic-bezier(0.22, 1, 0.36, 1)`).
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn bar_anim() -> Anim {
    Curve::tween_proportional(DUR_BAR as f32, Easing::cubic(0.22, 1.0, 0.36, 1.0))
}

/// Progressive 2-segment Lucide checkmark stroke (`progress` in `0.0..=1.0`).
pub fn draw_check_shape(progress: f32, size: f32, stroke_w: f32, color: Color) -> Shape {
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.01 {
        return Shape::new();
    }
    let s = size / 24.0;
    let (x0, y0) = (4.0 * s, 12.0 * s);
    let (x1, y1) = (9.0 * s, 17.0 * s);
    let (x2, y2) = (20.0 * s, 6.0 * s);
    let len1 = (x1 - x0).hypot(y1 - y0);
    let len2 = (x2 - x1).hypot(y2 - y1);
    let target = (len1 + len2) * p;
    let mut path = Path::new().move_to([x0, y0]);
    if target <= len1 {
        let t = (target / len1).clamp(0.0, 1.0);
        path = path.line_to([x0 + (x1 - x0) * t, y0 + (y1 - y0) * t]);
    } else {
        path = path.line_to([x1, y1]);
        let t = ((target - len1) / len2).clamp(0.0, 1.0);
        path = path.line_to([x1 + (x2 - x1) * t, y1 + (y2 - y1) * t]);
    }
    Shape::new().stroke_path(&path, stroke_w, rune::shape::LineCap::Round, color)
}

/// Animation lifecycle shared by floating popovers and overlay panels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopoverPhase {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

/// Per-popover open/close durations, cubic-bezier curves, and transform offsets.
#[derive(Clone, Copy, Debug)]
pub struct PopoverSpec {
    pub open_alpha_dur: f64,
    pub open_transform_dur: f64,
    pub open_alpha_bezier: [f64; 4],
    pub open_transform_bezier: [f64; 4],
    pub open_dx: f32,
    pub open_dy: f32,
    pub open_scale: f32,
    pub close_alpha_dur: f64,
    pub close_transform_dur: f64,
    pub close_alpha_bezier: [f64; 4],
    pub close_transform_bezier: [f64; 4],
    pub close_dx: f32,
    pub close_dy: f32,
    pub close_scale: f32,
}

/// Shared open/close animation controller for floating popovers and overlay panels.
#[derive(Clone, Copy, Debug, Default)]
pub struct PopoverAnim {
    phase: PopoverPhase,
    elapsed: f64,
}

impl PopoverAnim {
    pub fn phase(&self) -> PopoverPhase {
        self.phase
    }

    pub fn is_visible(&self) -> bool {
        self.phase != PopoverPhase::Closed
    }

    pub fn is_animating(&self) -> bool {
        matches!(self.phase, PopoverPhase::Opening | PopoverPhase::Closing)
    }

    pub fn snap(&mut self, open: bool) {
        self.phase = if open {
            PopoverPhase::Open
        } else {
            PopoverPhase::Closed
        };
        self.elapsed = 0.0;
    }

    pub fn set_open(&mut self, open: bool, reduced_motion: bool) {
        self.elapsed = 0.0;
        self.phase = if open {
            if reduced_motion {
                PopoverPhase::Open
            } else {
                PopoverPhase::Opening
            }
        } else if reduced_motion || self.phase == PopoverPhase::Closed {
            PopoverPhase::Closed
        } else {
            PopoverPhase::Closing
        };
    }

    pub fn tick(&mut self, dt_sec: f64, spec: &PopoverSpec, reduced_motion: bool) -> bool {
        if !self.is_animating() {
            return false;
        }
        if reduced_motion {
            self.phase = match self.phase {
                PopoverPhase::Opening => PopoverPhase::Open,
                PopoverPhase::Closing => PopoverPhase::Closed,
                other => other,
            };
            self.elapsed = 0.0;
            return true;
        }
        self.elapsed += clamp_dt(dt_sec);
        match self.phase {
            PopoverPhase::Opening if self.elapsed >= spec.open_transform_dur => {
                self.phase = PopoverPhase::Open;
            }
            PopoverPhase::Closing if self.elapsed >= spec.close_transform_dur => {
                self.phase = PopoverPhase::Closed;
            }
            _ => {}
        }
        true
    }

    /// Returns `(opacity, dx_px, dy_px, scale)`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn motion(&self, spec: &PopoverSpec) -> (f32, f32, f32, f32) {
        let bez = |b: [f64; 4], p: f64| ease_cubic_bezier_y(b[0], b[1], b[2], b[3], p) as f32;
        match self.phase {
            PopoverPhase::Closed => (0.0, spec.close_dx, spec.close_dy, spec.close_scale),
            PopoverPhase::Open => (1.0, 0.0, 0.0, 1.0),
            PopoverPhase::Opening => {
                let pa = (self.elapsed / spec.open_alpha_dur).clamp(0.0, 1.0);
                let pt = (self.elapsed / spec.open_transform_dur).clamp(0.0, 1.0);
                let ea = bez(spec.open_alpha_bezier, pa);
                let et = bez(spec.open_transform_bezier, pt);
                (
                    ea.clamp(0.0, 1.0),
                    spec.open_dx * (1.0 - et),
                    spec.open_dy * (1.0 - et),
                    spec.open_scale + (1.0 - spec.open_scale) * et,
                )
            }
            PopoverPhase::Closing => {
                let pa = (self.elapsed / spec.close_alpha_dur).clamp(0.0, 1.0);
                let pt = (self.elapsed / spec.close_transform_dur).clamp(0.0, 1.0);
                let ea = bez(spec.close_alpha_bezier, pa);
                let et = bez(spec.close_transform_bezier, pt);
                (
                    (1.0 - ea).clamp(0.0, 1.0),
                    spec.close_dx * et,
                    spec.close_dy * et,
                    1.0 - (1.0 - spec.close_scale) * et,
                )
            }
        }
    }
}

/// Open/close drawer tween (`ease_drawer`) shared by sidebar collapse and file-panel slide.
#[derive(Clone, Copy, Debug)]
pub struct DrawerTween {
    last_state: Option<bool>,
    from: f32,
    to: f32,
    elapsed: f64,
    duration: f64,
    active: bool,
    min_delta: f32,
}

impl DrawerTween {
    pub fn new(duration: f64, min_delta: f32) -> Self {
        Self {
            last_state: None,
            from: 0.0,
            to: 0.0,
            elapsed: duration,
            duration,
            active: false,
            min_delta,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn current(&self) -> f32 {
        if !self.active || self.duration <= 0.0 {
            return self.to;
        }
        let p = (self.elapsed / self.duration).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * ease_drawer(p)
    }

    pub fn value_or(&self, fallback: f32) -> f32 {
        if self.last_state.is_none() {
            fallback
        } else {
            self.current()
        }
    }

    pub fn tick(&mut self, dt_sec: f64, state: bool, target: f32, reduced_motion: bool) -> bool {
        match self.last_state {
            None => {
                self.last_state = Some(state);
                self.from = target;
                self.to = target;
                self.elapsed = self.duration;
                self.active = false;
                return false;
            }
            Some(prev) if prev != state => {
                self.last_state = Some(state);
                if reduced_motion {
                    self.from = target;
                    self.to = target;
                    self.elapsed = self.duration;
                    self.active = false;
                    return true;
                }
                self.from = self.current();
                self.to = target;
                self.elapsed = 0.0;
                self.active = (self.to - self.from).abs() > self.min_delta;
                if !self.active {
                    self.from = target;
                    self.elapsed = self.duration;
                }
            }
            Some(_) => {
                if !self.active {
                    self.from = target;
                    self.to = target;
                    return false;
                }
            }
        }
        if !self.active {
            return false;
        }
        if reduced_motion {
            self.from = self.to;
            self.elapsed = self.duration;
            self.active = false;
            return true;
        }
        self.elapsed = (self.elapsed + clamp_dt(dt_sec)).min(self.duration);
        if self.elapsed >= self.duration {
            self.active = false;
        }
        true
    }
}

/// Deadline-backed flag that auto-clears without continuous 60fps polling.
#[derive(Debug, Clone)]
pub struct TimedFlag<T> {
    value: Option<T>,
    expires_at: Option<f64>,
}

impl<T> Default for TimedFlag<T> {
    fn default() -> Self {
        Self { value: None, expires_at: None }
    }
}

impl<T> TimedFlag<T> {
    pub fn set(&mut self, value: T, now_clock: f64, duration_sec: f64) {
        self.value = Some(value);
        self.expires_at = Some(now_clock + duration_sec.max(0.0));
    }

    pub fn set_pending(&mut self, value: T) {
        self.value = Some(value);
        self.expires_at = None;
    }

    pub fn arm_if_unset(&mut self, now_clock: f64, duration_sec: f64) {
        if self.value.is_some() && self.expires_at.is_none() {
            self.expires_at = Some(now_clock + duration_sec.max(0.0));
        }
    }

    pub fn clear(&mut self) {
        self.value = None;
        self.expires_at = None;
    }

    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    pub fn is_set(&self) -> bool {
        self.value.is_some()
    }

    pub fn clear_expired(&mut self, now_clock: f64) -> bool {
        if let Some(due) = self.expires_at
            && now_clock >= due
        {
            self.value = None;
            self.expires_at = None;
            return true;
        }
        false
    }

    pub fn remaining(&self, now_clock: f64) -> Option<Duration> {
        self.value.as_ref()?;
        let due = self.expires_at?;
        Some(Duration::from_secs_f64((due - now_clock).max(0.0)))
    }
}

pub(crate) fn clear_expired_opt<T>(
    value: &mut Option<T>,
    expires_at: &mut Option<f64>,
    clock_sec: f64,
) -> bool {
    if let Some(due) = *expires_at
        && clock_sec >= due
    {
        *value = None;
        *expires_at = None;
        return true;
    }
    false
}

pub(crate) fn clear_expired_bool(flag: &mut bool, expires_at: &mut Option<f64>, clock_sec: f64) -> bool {
    if let Some(due) = *expires_at
        && clock_sec >= due
    {
        *flag = false;
        *expires_at = None;
        return true;
    }
    false
}

pub(crate) fn next_expiry_delay(deadlines: &[Option<f64>], clock_sec: f64) -> Option<Duration> {
    deadlines
        .iter()
        .copied()
        .flatten()
        .map(|due| (due - clock_sec).max(0.0))
        .reduce(f64::min)
        .map(Duration::from_secs_f64)
}

/// Vertically gliding selection pill mirroring `SelectionSlider.tsx`.
#[derive(Debug, Clone)]
pub struct SlidingPill {
    from_y: f32,
    to_y: f32,
    elapsed: f64,
    duration: f64,
    initialized: bool,
}

impl SlidingPill {
    pub fn new(duration: f64) -> Self {
        Self {
            from_y: 0.0,
            to_y: 0.0,
            elapsed: duration,
            duration,
            initialized: false,
        }
    }

    pub fn snap(&mut self, y: f32) {
        self.from_y = y;
        self.to_y = y;
        self.elapsed = self.duration;
        self.initialized = true;
    }

    pub fn move_to(&mut self, y: f32) {
        if !self.initialized {
            self.snap(y);
            return;
        }
        if (self.to_y - y).abs() < 0.25 {
            return;
        }
        self.from_y = self.current_y();
        self.to_y = y;
        self.elapsed = 0.0;
    }

    pub fn reset(&mut self) {
        self.initialized = false;
        self.elapsed = self.duration;
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn current_y(&self) -> f32 {
        if !self.initialized || self.duration <= 0.0 || self.elapsed >= self.duration {
            return self.to_y;
        }
        let e = ease_smooth(self.elapsed / self.duration);
        self.from_y + (self.to_y - self.from_y) * e
    }

    pub fn tick_with_reduced(&mut self, dt: f64, reduced_motion: bool) -> bool {
        if reduced_motion && self.initialized && self.elapsed < self.duration {
            self.elapsed = self.duration;
            self.from_y = self.to_y;
            return true;
        }
        self.tick(dt)
    }

    pub fn tick(&mut self, dt: f64) -> bool {
        if !self.initialized || self.elapsed >= self.duration {
            return false;
        }
        self.elapsed = (self.elapsed + clamp_dt(dt)).min(self.duration);
        true
    }
}

/// One-shot enter animation timer (`0.0 -> 1.0`) that returns `false` once settled.
#[derive(Debug, Clone)]
pub struct EnterAnim {
    elapsed: f64,
    duration: f64,
}

impl EnterAnim {
    pub fn settled(duration: f64) -> Self {
        Self { elapsed: duration, duration }
    }

    pub fn restart(&mut self) {
        self.elapsed = 0.0;
    }

    pub fn snap_settled(&mut self) {
        self.elapsed = self.duration;
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn progress(&self) -> f32 {
        if self.duration <= 0.0 || self.elapsed >= self.duration {
            1.0
        } else {
            (self.elapsed / self.duration).clamp(0.0, 1.0) as f32
        }
    }

    pub fn is_active(&self) -> bool {
        self.elapsed < self.duration
    }

    pub fn tick_with_reduced(&mut self, dt: f64, reduced_motion: bool) -> bool {
        if reduced_motion && self.elapsed < self.duration {
            self.elapsed = self.duration;
            return true;
        }
        self.tick(dt)
    }

    pub fn tick(&mut self, dt: f64) -> bool {
        if self.elapsed >= self.duration {
            return false;
        }
        self.elapsed = (self.elapsed + clamp_dt(dt)).min(self.duration);
        true
    }
}

/// `modal-pop`: opacity `0->1`, scale `0.96->1`, translateY `12->0`. Returns `el` untouched at rest.
pub fn apply_modal_enter(el: El, progress: f32) -> El {
    if progress >= 1.0 {
        return el;
    }
    let e = ease_spring(f64::from(progress));
    el.transform_matrix([1.0, 0.0, 0.0, 1.0, 0.0, 12.0 * (1.0 - e)])
        .scale(0.96 + 0.04 * e)
        .opacity(e)
}

/// `user-bubble-enter`: opacity `0->1`, scale `0.95->1`, translateY `22->0` from bottom-right.
pub fn apply_bubble_enter(el: El, progress: f32) -> El {
    if progress >= 1.0 {
        return el;
    }
    let e = ease_spring(f64::from(progress));
    el.origin(1.0, 1.0)
        .transform_matrix([1.0, 0.0, 0.0, 1.0, 0.0, 22.0 * (1.0 - e)])
        .scale(0.95 + 0.05 * e)
        .opacity(e.clamp(0.0, 1.0))
}

/// `pane-enter`: opacity `0->1`, translateY `dy->0`. Returns `el` untouched at rest.
pub fn apply_slide_y_enter(el: El, progress: f32, dy: f32) -> El {
    if progress >= 1.0 {
        return el;
    }
    let e = ease_out(f64::from(progress));
    el.transform_matrix([1.0, 0.0, 0.0, 1.0, 0.0, dy * (1.0 - e)]).opacity(e)
}

/// `slide-in-x`: opacity `0->1`, translateX `dx->0`. Returns `el` untouched at rest.
pub fn apply_slide_x_enter(el: El, progress: f32, dx: f32) -> El {
    if progress >= 1.0 {
        return el;
    }
    let e = ease_out(f64::from(progress));
    el.transform_matrix([1.0, 0.0, 0.0, 1.0, dx * (1.0 - e), 0.0]).opacity(e)
}

/// `menu-enter`: opacity `0->1`, scale `0.96->1` from top-left. Returns `el` untouched at rest.
pub fn apply_menu_enter(el: El, progress: f32) -> El {
    if progress >= 1.0 {
        return el;
    }
    let e = ease_out(f64::from(progress));
    el.origin(0.0, 0.0).scale(0.96 + 0.04 * e).opacity(e)
}

/// Computes `backdrop` opacity factor from modal enter progress (`0..=DUR_BACKDROP`).
pub fn backdrop_alpha(modal_progress: f32) -> f32 {
    if modal_progress >= 1.0 {
        return 1.0;
    }
    let t = (f64::from(modal_progress) * DUR_SPRING / DUR_BACKDROP).clamp(0.0, 1.0);
    ease_out(t)
}

#[cfg(test)]
mod tests;
