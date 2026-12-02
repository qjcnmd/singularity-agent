use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    CaptureState, FileReadTracker, PreparedTool, ToolRegistrySnapshot, bash, bash_tool, edit, edit_tool,
    glob, grep, grep_tool, mcp, question_tool, write, write_tool,
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-tools-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn registry() -> ToolRegistrySnapshot {
    let mut reg = ToolRegistrySnapshot::default();
    reg.add_builtin([
        write_tool(),
        edit_tool(),
        grep_tool(),
        question_tool(),
        bash_tool(),
    ]);
    reg
}

#[tokio::test]
async fn write_concise_llm_output_preserves_ui_diff() {
    let (tmp, reg, reads, sig) = (
        TempDir::new("write-concise"),
        registry(),
        Arc::new(FileReadTracker::default()),
        CancellationToken::new(),
    );
    let run_write = |content: &str| {
        let Ok(PreparedTool::Write(args)) =
            reg.preflight("write", &json!({ "path": "note.txt", "content": content }))
        else {
            panic!("write preflight");
        };
        write::execute(args, tmp.0.clone(), Arc::clone(&reads), sig.clone())
    };
    let created = run_write("alpha\nbeta\n").await;
    assert!(!created.is_error && created.file_created == Some(true));
    assert_eq!(created.content, "Created note.txt (2 lines, 11 bytes).");
    assert!(created.display.as_ref().expect("ui").output.contains("+alpha"));

    let updated = run_write("alpha\ngamma\ndelta\n").await;
    assert!(!updated.is_error && updated.file_created == Some(false));
    assert_eq!(updated.content, "Wrote note.txt (+2 -1 lines).");
    let ui = &updated.display.as_ref().expect("ui").output;
    assert!(ui.contains("-beta") && ui.contains("+gamma"));
}

#[test]
fn grep_determinism_null_tolerance_and_hidden_docs() {
    let (tmp, reg) = (TempDir::new("grep-det"), registry());
    std::fs::write(tmp.0.join("z_heavy.txt"), "needle line\n".repeat(500)).expect("z_heavy");
    std::fs::write(tmp.0.join("a_first.txt"), "needle early\n").expect("a_first");
    for idx in 0..8 {
        std::fs::write(tmp.0.join(format!("m_{idx}.txt")), "needle mid\n").expect("mid");
    }
    let g_val =
        json!({ "pattern": "needle", "ignore_case": null, "literal": null, "output_mode": null, "limit": 5 });
    let Ok(PreparedTool::Grep(args)) = reg.preflight("grep", &g_val) else {
        panic!("grep preflight")
    };
    assert!(!args.ignore_case && !args.literal && args.output_mode == grep::GrepOutputMode::Content);
    let out = grep::execute(&args, &tmp.0, &CancellationToken::new());
    assert!(
        !out.is_error && out.content.starts_with("a_first.txt:1: needle early"),
        "got: {}",
        out.content
    );

    let q_val = json!({ "questions": [{ "id": "q1", "question": "Proceed?", "options": null, "multiSelect": null }] });
    let Ok(PreparedTool::Question(q)) = reg.preflight("ask_user_question", &q_val) else {
        panic!("question")
    };
    assert!(q.questions[0].options.is_empty() && !q.questions[0].multi_select);
    assert!(grep::spec().description.contains(".github/") && glob::spec().description.contains(".github/"));
}

#[test]
fn bash_spec_limits_and_background_head_tail_output() {
    let reg = registry();
    let Ok(PreparedTool::Bash(def)) =
        reg.preflight("bash", &json!({ "command": "echo hi", "description": "hi" }))
    else {
        panic!("bash default");
    };
    assert_eq!(def.yield_time_ms(), 30_000);
    assert!(
        reg.preflight("bash", &json!({ "command": "x", "description": "d", "yield_time_ms": 120_000 }))
            .is_ok()
    );
    assert!(
        reg.preflight("bash", &json!({ "command": "x", "description": "d", "yield_time_ms": 120_001 }))
            .is_err()
    );
    assert!(bash::spec().description.contains("MSYS_NO_PATHCONV=1"));

    let tmp = TempDir::new("bg-head-tail");
    let mut cap = CaptureState::new(tmp.0.clone());
    cap.ingest("HEAD_FIRST_ERROR: compilation failed\n");
    cap.ingest(&"verbose log line\n".repeat(500));
    cap.ingest("TAIL_LAST_LINE: exit status 1\n");
    let running = bash::output_text(&cap.snapshot());
    assert!(running.contains("HEAD_FIRST_ERROR") && running.contains("TAIL_LAST_LINE"));
    let (_, _, snapshot) = cap.finish_with_snapshot(false);
    let finished = bash::output_text(&snapshot);
    assert!(finished.contains("HEAD_FIRST_ERROR") && finished.contains("TAIL_LAST_LINE"));
    assert!(
        finished.contains("Full output: ") && !finished.contains("earlier output omitted; showing latest")
    );

    let legacy_text = format!("[... build started]\n{}", "legacy line\n".repeat(1000));
    let legacy = protocol::CommandOutputSnapshot {
        total_bytes: legacy_text.len() as u64 + 5000,
        text: legacy_text,
        full_output: None,
        file_error: None,
        incomplete: false,
    };
    let legacy_out = bash::output_text(&legacy);
    assert!(legacy_out.contains("earlier output omitted; showing latest"));
    assert!(legacy_out.lines().count() <= super::registry::COMMAND_MAX_LINES + 5);
}

#[tokio::test]
async fn edit_replace_all_multi_errors_anchor_snippet_and_compact_mcp_schema() {
    let (tmp, reg, reads, sig) = (
        TempDir::new("edit-ergo"),
        registry(),
        Arc::new(FileReadTracker::default()),
        CancellationToken::new(),
    );
    let path = tmp.0.join("sample.rs");
    std::fs::write(&path, "line1\nfn demo() {\n    let x = foo;\n    let y = foo;\n}\n").expect("write");
    let canonical = path.canonicalize().expect("canonical");
    reads.record_metadata(app_core::workspace_key(&canonical), &std::fs::metadata(&canonical).expect("meta"));
    let run = |edits: Value| {
        let Ok(PreparedTool::Edit(args)) =
            reg.preflight("edit", &json!({ "path": "sample.rs", "edits": edits }))
        else {
            panic!("edit preflight");
        };
        edit::execute(args, tmp.0.clone(), tmp.0.join("out"), Arc::clone(&reads), sig.clone())
    };

    let err = run(json!([
        { "old_text": "fn demo_typo() {\n    let x = foo;", "new_text": "bad", "replace_all": null },
        { "old_text": "foo", "new_text": "bar" }
    ]))
    .await;
    assert!(err.is_error && err.content.contains("edits[0].old_text was not found"));
    assert!(
        err.content.contains("3|     let x = foo;")
            && err.content.contains("edits[1].old_text matches more than once")
    );

    let ov = run(json!([
        { "old_text": "fn demo() {\n    let x = foo;\n    let y = foo;\n}", "new_text": "outer" },
        { "old_text": "let x = foo;", "new_text": "let x = 1;" },
        { "old_text": "let y = foo;", "new_text": "let y = 2;" },
        { "old_text": "missing_with_nul", "new_text": "bad\0text" }
    ]))
    .await;
    assert!(ov.is_error);
    assert!(ov.content.contains("edits[0] and edits[1] overlap"));
    assert!(ov.content.contains("edits[0] and edits[2] overlap"));
    assert!(
        ov.content.contains("edits[3].new_text must not contain NUL bytes")
            && ov.content.contains("edits[3].old_text was not found")
    );

    let ok = run(json!([{ "old_text": "foo", "new_text": "bar", "replace_all": true }])).await;
    assert!(!ok.is_error && ok.content.contains("Edited sample.rs."));
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "line1\nfn demo() {\n    let x = bar;\n    let y = bar;\n}\n"
    );

    let schema: Map<String, Value> =
        serde_json::from_value(json!({ "type": "object", "properties": { "a": { "type": "string" } } }))
            .expect("map");
    assert!(
        !mcp::format_schema_section("ping", "desc", &schema)
            .split("Input schema:\n")
            .nth(1)
            .expect("body")
            .contains('\n')
    );
}
