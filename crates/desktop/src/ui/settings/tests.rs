use super::SettingsUi;

#[test]
fn instruction_draft_waits_for_load_and_preserves_edits() {
    let mut ui = SettingsUi::default();
    assert!(ui.instructions_drafts.get_mut(&None).is_none());

    ui.ensure_instruction_draft(None, "# Global Instructions\n");
    ui.ensure_instruction_draft(None, "# External edit\n");
    let draft = &mut ui.instructions_drafts.get_mut(&None).expect("draft populated after load").editor;
    assert_eq!(draft.text, "# External edit\n");

    draft.text.push_str("- User edit\n");
    ui.ensure_instruction_draft(None, "# Global Instructions\n");
    assert_eq!(ui.instructions_drafts[&None].editor.text, "# External edit\n- User edit\n");
}
