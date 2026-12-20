//! Shared CSS-matched interactive motion primitives for the native Rune desktop UI.
//!
//! All timers return `false` from `tick()` once settled so Rune draws zero idle frames at rest.

use rune::{Anim, Curve, Easing, El};

use super::model_picker::ease_cubic_bezier_y;

pub const DUR_MENU: f64 = 0.09;
pub const DUR_FAST: f64 = 0.14;
pub const DUR_FADE: f64 = 0.18;
pub const DUR_BACKDROP: f64 = 0.20;
pub const DUR_SMOOTH: f64 = 0.22;
pub const DUR_SPRING: f64 = 0.24;
pub const DUR_DRAWER: f64 = 0.28;
pub const DUR_TODO_FOLD: f64 = 0.34;
pub const DUR_BAR: f64 = 0.42;

/// `--ease-out` / `--smooth` / `--spring`: `cubic-bezier(0.23, 1, 0.32, 1)`.
pub fn ease_out(p: f64) -> f32 {
    ease_cubic_bezier_y(0.23, 1.0, 0.32, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// Drawer/panel ease-out: `cubic-bezier(0.22, 1, 0.36, 1)`.
pub fn ease_drawer(p: f64) -> f32 {
    ease_cubic_bezier_y(0.22, 1.0, 0.36, 1.0, p.clamp(0.0, 1.0)) as f32
}

/// Disclosures and rotating chevrons (`220ms cubic-bezier(0.23, 1, 0.32, 1)`).
pub fn smooth_anim() -> Anim {
    Curve::tween_proportional(DUR_SMOOTH as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Fast hover scale (`140ms cubic-bezier(0.23, 1, 0.32, 1)`).
pub fn fast_anim() -> Anim {
    Curve::tween_proportional(DUR_FAST as f32, Easing::cubic(0.23, 1.0, 0.32, 1.0))
}

/// Context capsule chevron overshoot (`220ms cubic-bezier(0.22, 1.14, 0.36, 1)`).
pub fn capsule_chevron_anim() -> Anim {
    Curve::tween_proportional(DUR_SMOOTH as f32, Easing::cubic(0.22, 1.14, 0.36, 1.0))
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
        let e = ease_out(self.elapsed / self.duration);
        self.from_y + (self.to_y - self.from_y) * e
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
    let e = ease_out(f64::from(progress));
    el.transform_matrix([1.0, 0.0, 0.0, 1.0, 0.0, 12.0 * (1.0 - e)])
        .scale(0.96 + 0.04 * e)
        .opacity(e)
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

        assert!(pill.tick(DUR_SMOOTH));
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
}
