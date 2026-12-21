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
