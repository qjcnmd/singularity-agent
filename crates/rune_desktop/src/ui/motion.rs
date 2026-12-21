//! Shared CSS-matched interactive motion primitives for the native Rune desktop UI.
//!
//! All timers return `false` from `tick()` once settled so Rune draws zero idle frames at rest.

use std::sync::OnceLock;
use std::time::Duration;

use rune::{Anim, Color, Curve, Easing, El, Path, Shape};

use super::model_picker::ease_cubic_bezier_y;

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

/// Critically-damped `--spring` (`damping: 1, response: 0.38`) matching `apps/desktop/src/motion.ts`.
pub fn ease_spring(p: f64) -> f32 {
    sample_lut(pop_lut(), p)
}

/// Critically-damped `--smooth` (`damping: 1, response: 0.32`) matching `apps/desktop/src/motion.ts`.
pub fn ease_smooth(p: f64) -> f32 {
    sample_lut(smooth_lut(), p)
}

/// `--ease-out`: `cubic-bezier(0.23, 1, 0.32, 1)`.
pub fn ease_out(p: f64) -> f32 {
    ease_cubic_bezier_y(0.23, 1.0, 0.32, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// CSS `ease-in-out`: `cubic-bezier(0.42, 0, 0.58, 1)`.
pub fn ease_css_in_out(p: f64) -> f32 {
    ease_cubic_bezier_y(0.42, 0.0, 0.58, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// Drawer/panel ease-out: `cubic-bezier(0.22, 1, 0.36, 1)`.
pub fn ease_drawer(p: f64) -> f32 {
    ease_cubic_bezier_y(0.22, 1.0, 0.36, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// Disclosures (~300ms critically-damped feel, matching `--disclosure-duration`).
pub fn disclosure_anim() -> Anim {
    Curve::tween_proportional(DUR_DISCLOSURE as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Rotating chevrons and calm transitions matching `--smooth` (`~500ms` spring duration).
pub fn smooth_anim() -> Anim {
    Curve::tween_proportional((smooth_lut().duration * 0.6) as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Fast hover scale (`140ms cubic-bezier(0.23, 1, 0.32, 1)`).
pub fn fast_anim() -> Anim {
    Curve::tween_proportional(DUR_FAST as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Context capsule chevron overshoot (`220ms cubic-bezier(0.22, 1.14, 0.36, 1)`).
pub fn capsule_chevron_anim() -> Anim {
    Curve::tween_proportional(0.22, Easing::cubic(0.22, 1.14, 0.36, 1.0))
}

/// Right-rail chevron (`180ms cubic-bezier(0.22, 1, 0.36, 1)`).
pub fn panel_chevron_anim() -> Anim {
    Curve::tween_proportional(DUR_FADE as f32, Easing::cubic(0.22, 1.0, 0.36, 1.0))
}

/// Todo list fold (`340ms cubic-bezier(0.22, 1, 0.36, 1)`).
pub fn todo_fold_anim() -> Anim {
    Curve::tween_proportional(DUR_TODO_FOLD as f32, Easing::cubic(0.22, 1.0, 0.36, 1.0))
}

/// Progress & context usage meters (`420ms cubic-bezier(0.22, 1, 0.36, 1)`).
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

/// Deadline-backed flag that auto-clears without continuous 60fps polling.
#[derive(Debug, Clone)]
pub struct TimedFlag<T> {
    value: Option<T>,
    expires_at: f64,
}

impl<T> Default for TimedFlag<T> {
    fn default() -> Self {
        Self { value: None, expires_at: 0.0 }
    }
}

impl<T> TimedFlag<T> {
    pub fn set(&mut self, value: T, now_clock: f64, duration_sec: f64) {
        self.value = Some(value);
        self.expires_at = now_clock + duration_sec.max(0.0);
    }

    pub fn clear(&mut self) {
        self.value = None;
        self.expires_at = 0.0;
    }

    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    pub fn is_set(&self) -> bool {
        self.value.is_some()
    }

    pub fn clear_expired(&mut self, now_clock: f64) -> bool {
        if self.value.is_some() && now_clock >= self.expires_at {
            self.value = None;
            return true;
        }
        false
    }

    pub fn remaining(&self, now_clock: f64) -> Option<Duration> {
        self.value.as_ref()?;
        let rem = (self.expires_at - now_clock).max(0.0);
        Some(Duration::from_secs_f64(rem))
    }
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
        let step = if dt.is_finite() && dt > 0.0 {
            dt.min(0.25)
        } else {
            0.0
        };
        self.elapsed = (self.elapsed + step).min(self.duration);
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
        let step = if dt.is_finite() && dt > 0.0 {
            dt.min(0.25)
        } else {
            0.0
        };
        self.elapsed = (self.elapsed + step).min(self.duration);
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
mod tests {
    use super::{DUR_SMOOTH, EnterAnim, SlidingPill};

    #[test]
    fn sliding_pill_snaps_interpolates_retargets_and_settles() {
        let mut pill = SlidingPill::new(DUR_SMOOTH);
        assert!(!pill.is_initialized());
        assert!(!pill.tick(0.016));

        pill.move_to(34.0);
        assert!(pill.is_initialized());
        assert_eq!(pill.current_y(), 34.0);
        assert!(!pill.tick(0.016));

        pill.move_to(136.0);
        assert!(pill.tick(0.055));
        let mid = pill.current_y();
        assert!(mid > 34.0 && mid < 136.0, "expected mid-flight y, got {mid}");

        pill.move_to(0.0);
        let retargeted = pill.current_y();
        assert!((retargeted - mid).abs() < 1e-4, "retarget must start from current y");

        assert!(pill.tick(0.25));
        assert!(pill.tick(0.25));
        assert_eq!(pill.current_y(), 0.0);
        assert!(!pill.tick(0.016));
    }

    #[test]
    fn enter_anim_advances_to_one_and_stops_ticking() {
        let mut anim = EnterAnim::settled(0.2);
        assert!(!anim.is_active());
        assert_eq!(anim.progress(), 1.0);
        assert!(!anim.tick(0.016));

        anim.restart();
        assert!(anim.is_active());
        assert_eq!(anim.progress(), 0.0);
        assert!(anim.tick(0.1));
        assert!((anim.progress() - 0.5).abs() < 1e-4);
        assert!(anim.tick(0.15));
        assert_eq!(anim.progress(), 1.0);
        assert!(!anim.is_active());
        assert!(!anim.tick(0.016));
    }

    #[test]
    fn spring_luts_hit_endpoints_and_stay_bounded() {
        let mut prev_s = super::ease_spring(0.0);
        let mut prev_m = super::ease_smooth(0.0);
        assert_eq!(prev_s, 0.0);
        assert_eq!(prev_m, 0.0);
        assert_eq!(super::ease_spring(1.0), 1.0);
        assert_eq!(super::ease_smooth(1.0), 1.0);
        for i in 1..=20 {
            let t = f64::from(i) / 20.0;
            let s = super::ease_spring(t);
            let m = super::ease_smooth(t);
            assert!(s >= prev_s - 1e-4 && s <= 1.02, "ease_spring({t})={s}, prev={prev_s}");
            assert!(m >= prev_m - 1e-4 && m <= 1.02, "ease_smooth({t})={m}, prev={prev_m}");
            prev_s = s;
            prev_m = m;
        }
    }

    #[test]
    fn timed_flag_sets_reports_remaining_and_expires() {
        let mut flag = super::TimedFlag::default();
        assert!(!flag.is_set());
        assert_eq!(flag.remaining(10.0), None);
        assert!(!flag.clear_expired(10.0));

        flag.set("copied", 5.0, 1.2);
        assert_eq!(flag.get(), Some(&"copied"));
        let rem = flag.remaining(5.5).expect("remaining delay");
        assert!((rem.as_secs_f64() - 0.7).abs() < 1e-3);
        assert!(!flag.clear_expired(6.19));
        assert!(flag.clear_expired(6.2));
        assert!(!flag.is_set());
    }
}
