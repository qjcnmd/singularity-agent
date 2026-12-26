use super::SettingsUi;

#[test]
fn instruction_draft_waits_for_load_and_preserves_edits() {
    let mut ui = SettingsUi::default();
    assert!(ui.instructions_drafts.get_mut("global").is_none());

    ui.ensure_instruction_draft("global", "# Global Instructions\n");
    ui.ensure_instruction_draft("global", "# External edit\n");
    let draft = &mut ui.instructions_drafts.get_mut("global").expect("draft populated after load").editor;
    assert_eq!(draft.text, "# External edit\n");

    draft.text.push_str("- User edit\n");
    ui.ensure_instruction_draft("global", "# Global Instructions\n");
    assert_eq!(ui.instructions_drafts["global"].editor.text, "# External edit\n- User edit\n");
}
