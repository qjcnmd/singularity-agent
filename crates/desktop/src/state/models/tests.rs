use super::*;

#[test]
fn capacity_parsing_and_formatting_match_ts() {
    assert_eq!(parse_capacity("200K"), Some(200_000));
    assert_eq!(parse_capacity("1.5m"), Some(1_500_000));
    assert_eq!(parse_capacity("16384"), Some(16_384));
    assert_eq!(parse_capacity("0"), None);
    assert_eq!(parse_capacity("1.23"), None);
    assert_eq!(format_capacity_input(Some(200_000)), "200K");
    assert_eq!(format_capacity_input(Some(1_000_000)), "1M");
    assert_eq!(format_capacity_input(Some(16_384)), "16384");
    assert_eq!(capacity_configuration_error(Some(100), Some(100)), Some(CAPACITY_ORDER_ERROR));
    assert_eq!(capacity_configuration_error(Some(200), Some(100)), None);
}

#[test]
fn reasoning_sort_and_options() {
    let variants = ["max".into(), "custom".into(), "off".into(), "low".into()];
    let sorted = sort_reasoning_variants(&variants);
    assert_eq!(sorted, vec!["off", "low", "max", "custom"]);
    let toggle = reasoning_options_for(Some(&["off".into(), "on".into()]), ProviderApiProtocol::Messages);
    assert_eq!(toggle, vec!["off", "on"]);
}

#[test]
fn find_model_icon_matches_known_ids_case_insensitively() {
    use std::collections::BTreeSet;

    use crate::model_icons::{MODEL_ICONS, find_model_icon};

    assert!(!MODEL_ICONS.is_empty());
    let mut seen = BTreeSet::new();
    for spec in MODEL_ICONS {
        let normalized = spec.id.trim().to_ascii_lowercase();
        assert!(!normalized.is_empty(), "model icon id must not be empty");
        assert!(seen.insert(normalized), "duplicate normalized model icon id '{}'", spec.id);
        let exact = find_model_icon(spec.id).expect("exact model icon id should resolve");
        assert_eq!(exact.id, spec.id);
        assert_eq!(exact.label, spec.label);
        let padded = format!("  {} ", spec.id.to_ascii_uppercase());
        let lookup = find_model_icon(&padded).expect("case-insensitive padded id should resolve");
        assert_eq!(lookup.id, spec.id);
        assert_eq!(lookup.label, spec.label);
    }
    assert_eq!(find_model_icon("deepseek").map(|s| s.id), Some("deepseek"));
    assert_eq!(find_model_icon("  Gemini ").map(|s| s.id), Some("gemini"));
    assert!(find_model_icon("").is_none());
    assert!(find_model_icon("   ").is_none());
    assert!(find_model_icon("unknown").is_none());
}
