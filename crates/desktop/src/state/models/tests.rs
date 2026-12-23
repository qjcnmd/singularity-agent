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
    let sorted = sort_reasoning_variants(Some(&["max".into(), "custom".into(), "off".into(), "low".into()]));
    assert_eq!(sorted, vec!["off", "low", "max", "custom"]);
    let toggle = reasoning_options_for(Some(&["off".into(), "on".into()]), ProviderApiProtocol::Messages);
    assert_eq!(toggle, vec!["off", "on"]);
}

#[test]
fn find_model_icon_matches_known_ids_case_insensitively() {
    use crate::model_icons::{MODEL_ICONS, find_model_icon};
    assert_eq!(MODEL_ICONS.len(), 12);
    assert_eq!(find_model_icon("deepseek").map(|s| s.id), Some("deepseek"));
    assert_eq!(find_model_icon("  Gemini ").map(|s| s.id), Some("gemini"));
    assert_eq!(find_model_icon("").map(|s| s.id), None);
    assert_eq!(find_model_icon("unknown").map(|s| s.id), None);
}
