use super::*;
use serde_json::json;

#[test]
fn accent_ids_match_all_nine_palette_entries_and_round_trip() {
    assert_eq!(AccentId::ALL.len(), 9);
    for accent in AccentId::ALL {
        let encoded = serde_json::to_string(&accent).expect("serialize accent");
        let decoded: AccentId = serde_json::from_str(&encoded).expect("deserialize accent");
        assert_eq!(decoded, accent);
        assert_eq!(AccentId::resolve(Some(accent.id())), accent);
    }
    assert_eq!(AccentId::resolve(Some("unknown")), AccentId::Blue);
    assert_eq!(AccentId::resolve(None), AccentId::Blue);
}

#[test]
fn persisted_view_round_trips_and_clamps_invalid_values() {
    let raw = json!({
        "theme": "dark",
        "modelPickerStyle": "night",
        "messageFontSize": 99.0,
        "accentColor": "teal",
        "selectedWorkspaceRoot": "C:/repo",
        "selectedSessionId": "s1",
        "lastModelSelection": { "provider": "p", "model": "m", "reasoning": "high" },
        "disabledModules": ["a", "b", "a", 42],
        "sidebarWidth": 100.0,
        "filePanelWidth": 900.0,
        "sidebarCollapsed": true,
        "sidebarView": { "collapsed": ["ws1", 123] },
        "rightRailOpen": true,
        "rightRailTab": "files",
        "backgroundOpen": true,
        "stepsDefaultExpanded": true,
        "viewportAnchors": {
            "s1": { "mode": "anchored", "anchorItemId": "m1", "offset": 24.5 },
            "bad": { "mode": "anchored", "anchorItemId": "", "offset": 1.0 }
        }
    });
    let loaded = PersistedView::load(Some(&raw), false, 1280.0);
    assert_eq!(loaded.theme, ThemeMode::Dark);
    assert_eq!(loaded.model_picker_style, ModelPickerStyle::Night);
    assert_eq!(loaded.message_font_size, MESSAGE_FONT_SIZE_MAX);
    assert_eq!(loaded.accent_color, AccentId::Teal);
    assert_eq!(loaded.disabled_modules, vec!["a", "b"]);
    assert_eq!(loaded.sidebar_width, SIDEBAR_WIDTH_MIN);
    assert_eq!(loaded.file_panel_width, 860.0);
    assert_eq!(clamp_file_panel_width(480.0, 820.0), 400.0);
    assert_eq!(clamp_file_panel_width(360.0, 820.0), 360.0);
    assert_eq!(loaded.sidebar_view.collapsed, vec!["ws1"]);
    assert_eq!(loaded.viewport_anchors.len(), 1);
    let serialized = loaded.to_json();
    assert!(serialized.get("rightRailOpen").is_none(), "dead right-rail fields must not be written");
    assert!(serialized.get("rightRailTab").is_none(), "dead right-rail fields must not be written");
    let reloaded = PersistedView::load(Some(&serialized), false, 1280.0);
    assert_eq!(reloaded, loaded);
}

#[test]
fn prefs_debouncer_transitions_at_100ms() {
    let start = Instant::now();
    let mut debouncer = PrefsDebouncer::default();
    assert!(debouncer.deadline().is_none());
    debouncer.schedule(start);
    assert_eq!(debouncer.deadline(), Some(start + Duration::from_millis(100)));
    assert!(!debouncer.poll_due(start + Duration::from_millis(99)));
    assert!(debouncer.poll_due(start + Duration::from_millis(100)));
    assert!(debouncer.deadline().is_none());
    debouncer.schedule(start);
    assert!(debouncer.cancel());
    assert!(debouncer.deadline().is_none());
}
