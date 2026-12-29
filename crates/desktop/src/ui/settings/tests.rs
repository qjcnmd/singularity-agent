use super::{McpFormState, McpTransportKind, SettingsUi};
use crate::state::AppStore;
use rune::TextEdit;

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

#[test]
fn mcp_form_reports_concise_chinese_json_errors_without_leaking_values() {
    let store = AppStore::new(false, 1280.0);
    let mut form = McpFormState::new_blank();
    form.server_id = TextEdit::new("demo");
    form.args_json = TextEdit::new(r#"{"secret":"sk-leak"}"#);
    let err = form.server(&store).unwrap_err();
    assert_eq!(err, "参数须为字符串数组。");
    assert!(!err.contains("sk-leak"));

    form.args_json = TextEdit::new("[\"ok\"");
    assert_eq!(form.server(&store).unwrap_err(), "参数 JSON 格式有误（第 1 行，第 5 列）。");

    form.transport_kind = McpTransportKind::Http;
    form.headers_json = TextEdit::new(r#"{"Authorization": 12345}"#);
    let err = form.server(&store).unwrap_err();
    assert_eq!(err, "请求头须为值为字符串的对象。");
    assert!(!err.contains("12345"));
}
