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

#[test]
fn effort_slider_stops_ticking_when_closed_even_at_night_max() {
    let mut s = EffortSliderState::default();
    assert!(!s.tick(0.016, false, ModelPickerSky::Night, true, false));
    assert!(s.tick(0.016, true, ModelPickerSky::Night, true, false));
}
