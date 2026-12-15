use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use proptest::prelude::*;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::registry::COMMAND_MODEL_MAX_BYTES;
use super::{
    COMMAND_MAX_BYTES, COMMAND_MAX_LINES, CaptureState, FileReadTracker, PreparedTool, ToolRegistrySnapshot,
    WEB_MAX_BYTES, WEB_MAX_LINES, bash, bash_tool, edit, edit_execute, edit_tool, format_head_bounded, glob,
    grep, grep_tool, mcp, question_tool, read, read_tool, write, write_tool,
};

fn test_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("create tool property test tokio runtime")
    })
}

fn unicode_seed_strategy(min_len: usize, max_len: usize) -> impl Strategy<Value = String> {
    const CHARS: &[char] = &['a', 'Z', '0', ' ', '\n', '中', '文', '测', '试', '🚀', 'é'];
    prop::collection::vec(proptest::sample::select(CHARS), min_len..max_len)
        .prop_map(|chars| chars.into_iter().collect())
}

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
        !out.is_error && out.content.starts_with("a_first.txt:\n  1: needle early"),
        "got: {}",
        out.content
    );
    assert!(out.content.contains("Remaining: "), "expected remaining summary: {}", out.content);

    let Ok(PreparedTool::Grep(fwm)) = reg
        .preflight("grep", &json!({ "pattern": "needle", "output_mode": "files_with_matches", "limit": 2 }))
    else {
        panic!("grep fwm");
    };
    let fwm_out = grep::execute(&fwm, &tmp.0, &CancellationToken::new());
    assert!(fwm_out.content.contains("Remaining: ") && !fwm_out.content.contains("(1)"));

    let big_dir = TempDir::new("grep-byte-cap");
    for idx in 0..120 {
        std::fs::write(big_dir.0.join(format!("f_{idx:03}.txt")), format!("needle {}\n", "x".repeat(200)))
            .expect("big grep file");
    }
    let Ok(PreparedTool::Grep(cap_args)) =
        reg.preflight("grep", &json!({ "pattern": "needle", "limit": 500 }))
    else {
        panic!("grep cap");
    };
    let cap_out = grep::execute(&cap_args, &big_dir.0, &CancellationToken::new());
    let body = cap_out.content.split("\n\n[").next().expect("body");
    assert!(!body.lines().last().is_some_and(|line| !line.starts_with("  ") && line.ends_with(':')));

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
    let Ok(PreparedTool::Bash(def)) = reg.preflight("bash", &json!({ "command": "echo hi" })) else {
        panic!("bash default");
    };
    assert_eq!(def.yield_time_ms(), 30_000);
    assert!(reg.preflight("bash", &json!({ "command": "x", "yield_time_ms": 120_000 })).is_ok());
    assert!(reg.preflight("bash", &json!({ "command": "x", "yield_time_ms": 120_001 })).is_err());
    assert!(reg.preflight("bash", &json!({ "command": "x", "description": "removed" })).is_err());
    #[cfg(windows)]
    assert!(bash::spec().description.contains("MSYS_NO_PATHCONV=1"));
    #[cfg(not(windows))]
    {
        let desc = bash::spec().description;
        assert!(desc.contains("POSIX bash") && !desc.contains("MSYS_NO_PATHCONV=1"));
    }

    let tmp = TempDir::new("bg-head-tail");
    let mut cap = CaptureState::new(tmp.0.clone());
    cap.ingest("HEAD_FIRST_ERROR: compilation failed\n");
    cap.ingest(&"verbose log line\n".repeat(500));
    cap.ingest("TAIL_LAST_LINE: exit status 1\n");
    let running = bash::output_text(&cap.model_snapshot());
    assert!(running.contains("HEAD_FIRST_ERROR") && running.contains("TAIL_LAST_LINE"));
    assert!(running.contains("... (repeated "));
    let finished = bash::output_text(&cap.finish_with_model(false).model_snapshot);
    assert!(finished.contains("HEAD_FIRST_ERROR") && finished.contains("TAIL_LAST_LINE"));
    assert!(finished.contains("Full output: ") && finished.matches("HEAD_FIRST_ERROR").count() == 1);

    for total_lines in [500usize, 3000usize] {
        let mut big = CaptureState::new(tmp.0.clone());
        let payload = (1..=total_lines).fold(String::new(), |mut acc, i| {
            let _ = writeln!(acc, "line {i:04} {}", "x".repeat(32));
            acc
        });
        big.ingest(&payload);
        let snap = big.model_snapshot();
        let done = big.finish_with_model(false);
        for view in [&snap.text, &done.model_content] {
            assert!(view.contains("line 0001") && view.contains(&format!("line {total_lines:04}")));
            assert_eq!(view.matches("[... ").count(), 1, "must not double-truncate: {view}");
            assert!(view.contains(&format!("of {total_lines}")), "total lines mismatch: {view}");
        }
        assert!(done.model_spill_note.as_deref().is_some_and(|n| n.starts_with("Full output: ")));
    }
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
        edit::execute(args, tmp.0.clone(), Arc::clone(&reads), sig.clone())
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
    assert!(!ok.is_error && super::is_clearable_tool("edit"));
    let ui_diff = &ok.display.as_ref().expect("edit ui display").output;
    assert!(ui_diff.contains("-    let x = foo;") && ui_diff.contains("+    let x = bar;"));
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "line1\nfn demo() {\n    let x = bar;\n    let y = bar;\n}\n"
    );

    let wide = tmp.0.join("wide.txt");
    let wide_line = format!("    {}", "界".repeat(3_000));
    std::fs::write(&wide, format!("{wide_line}\n")).expect("wide");
    let wide_canon = wide.canonicalize().expect("wide canon");
    reads.record_metadata(
        app_core::workspace_key(&wide_canon),
        &std::fs::metadata(&wide_canon).expect("meta"),
    );
    let Ok(PreparedTool::Edit(wide_args)) = reg.preflight(
        "edit",
        &json!({ "path": "wide.txt", "edits": [{ "old_text": "界".repeat(3_000), "new_text": "新".repeat(3_000) }] }),
    ) else {
        panic!("wide edit");
    };
    let fuzzy = edit::execute(wide_args, tmp.0.clone(), Arc::clone(&reads), sig.clone()).await;
    assert!(!fuzzy.is_error && fuzzy.content.len() < 8_192);

    let mut huge_props = Map::new();
    huge_props.insert(
        "title".into(),
        json!({ "type": "string", "title": "Verbose Title", "default": { "title": "keep_default" } }),
    );
    huge_props
        .insert("description".into(), json!({ "type": "string", "description": "user desc ".repeat(20) }));
    huge_props.insert("examples".into(), json!({ "type": "array", "items": { "type": "string" } }));
    for idx in 0..45 {
        huge_props.insert(
            format!("field_{idx}"),
            json!({
                "type": "string",
                "title": format!("Verbose Title {idx}"),
                "examples": ["example value repeated for bulk"],
                "description": "verbose description text ".repeat(10),
            }),
        );
    }
    let huge_schema: Map<String, Value> = serde_json::from_value(json!({
        "type": "object",
        "properties": huge_props,
        "$defs": { "title": { "type": "string", "title": "DropDefTitle" } }
    }))
    .expect("huge");
    let raw_len = serde_json::to_string(&huge_schema).expect("raw").len();
    let compacted = mcp::format_schema_section("bulk", "desc", &huge_schema);
    let schema_body = compacted.split("Input schema:\n").nth(1).expect("compacted body");
    assert!(schema_body.len() < raw_len && !schema_body.contains('\n'));
    assert!(
        schema_body.contains("\"title\":")
            && schema_body.contains("\"description\":")
            && schema_body.contains("\"examples\":")
            && schema_body.contains("keep_default")
            && !schema_body.contains("Verbose Title")
            && !schema_body.contains("DropDefTitle")
    );

    let dedup_body = (1..=40).fold(String::new(), |mut acc, i| {
        let _ = writeln!(acc, "row {i:02} {}", "x".repeat(48));
        acc
    });
    std::fs::write(tmp.0.join("dedup.txt"), &dedup_body).expect("dedup.txt");
    let mut read_reg = registry();
    read_reg.add_builtin([read_tool()]);
    let run_read = |val: Value| {
        let Ok(PreparedTool::Read(args)) = read_reg.preflight("read", &val) else {
            panic!("read preflight");
        };
        read::execute(&args, &tmp.0, &reads, &sig)
    };
    let first = run_read(json!({ "path": "dedup.txt" }));
    assert!(!first.is_error && first.content.contains("1| row 01"));
    let dup = run_read(json!({ "path": "dedup.txt", "offset": 1, "limit": 20 }));
    assert!(!dup.is_error && dup.content.contains("Already in context"));
    let Ok(PreparedTool::Edit(dedup_edit)) = reg.preflight(
        "edit",
        &json!({ "path": "dedup.txt", "edits": [{ "old_text": "row 01", "new_text": "row 01 edited" }] }),
    ) else {
        panic!("dedup edit");
    };
    assert!(!edit::execute(dedup_edit, tmp.0.clone(), Arc::clone(&reads), sig.clone()).await.is_error);
    let diff_reread = run_read(json!({ "path": "dedup.txt" }));
    assert!(
        !diff_reread.is_error
            && diff_reread.content.contains("Re-read diff")
            && diff_reread.content.contains("1| +row 01 edited")
            && diff_reread.content.len() < first.content.len() / 2,
        "expected compact diff on reread, got: {}",
        diff_reread.content
    );
    let forced_full = run_read(json!({ "path": "dedup.txt", "offset": 1 }));
    assert!(!forced_full.is_error && forced_full.content.contains("1| row 01 edited"));
    reads.clear();
    let after_clear = run_read(json!({ "path": "dedup.txt" }));
    assert!(
        !after_clear.is_error
            && !after_clear.content.contains("Re-read diff")
            && after_clear.content.contains("1| row 01 edited")
    );

    // Derived bash description + folded task_action validation.
    let Ok(PreparedTool::Bash(no_desc)) = reg.preflight("bash", &json!({ "command": "\n  echo hi\nsecond" }))
    else {
        panic!("bash without description must succeed");
    };
    assert_eq!(no_desc.effective_description(), "echo hi");
    assert!(bash::spec().parameters_schema["properties"].get("description").is_none());
    assert!(reg.preflight("bash", &json!({ "task_action": "list" })).is_ok());
    assert!(reg.preflight("bash", &json!({ "task_action": "output" })).is_err());
    assert!(reg.preflight("bash", &json!({ "task_action": "stop", "task_id": "t1" })).is_ok());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn capture_state_model_chunking_invariance_and_bounds(
        lines in prop::collection::vec(
            (
                prop_oneof![
                    Just("alpha line".to_owned()),
                    Just("中文日志条目 🚀".to_owned()),
                    Just(String::new()),
                    "[a-z0-9_ ]{1,80}",
                    Just("w".repeat(180)),
                ],
                1usize..=6,
            ),
            1..=140,
        ),
        chunk_sizes in prop::collection::vec(1usize..=257, 1..=64),
        trailing_newline in any::<bool>(),
        single_line in any::<bool>(),
    ) {
        let mut full = String::new();
        if single_line {
            full.push_str("HEAD_MARK_");
            for (line, repeat) in &lines {
                for _ in 0..*repeat {
                    full.push_str(&line.replace('\n', "x"));
                }
            }
            full.push_str("_TAIL_MARK");
        } else {
            full.push_str("HEAD_MARK\n");
            for (line, repeat) in &lines {
                for _ in 0..*repeat {
                    full.push_str(line);
                    full.push('\n');
                }
            }
            full.push_str("TAIL_MARK\n");
            if !trailing_newline && full.ends_with('\n') {
                full.pop();
            }
        }
        let dir_whole = TempDir::new("cap-whole");
        let mut whole = CaptureState::new(dir_whole.0.clone());
        whole.ingest(&full);
        let done_whole = whole.finish_with_model(false);

        let dir_chunked = TempDir::new("cap-chunked");
        let mut chunked = CaptureState::new(dir_chunked.0.clone());
        let mut pos = 0usize;
        let mut idx = 0usize;
        while pos < full.len() {
            let step = chunk_sizes[idx % chunk_sizes.len()];
            idx += 1;
            let mut next = full.ceil_char_boundary((pos + step).min(full.len()));
            if next == pos {
                next = full.ceil_char_boundary((pos + 1).min(full.len()));
            }
            chunked.ingest(&full[pos..next]);
            pos = next;
        }
        let done_chunked = chunked.finish_with_model(false);

        prop_assert_eq!(&done_chunked.display_content, &done_whole.display_content);
        prop_assert_eq!(&done_chunked.model_content, &done_whole.model_content);
        prop_assert_eq!(done_chunked.model_snapshot.total_bytes, full.len() as u64);
        let total_lines = full.bytes().filter(|b| *b == b'\n').count()
            + usize::from(!full.is_empty() && !full.ends_with('\n'));
        if total_lines <= COMMAND_MAX_LINES && full.len() <= COMMAND_MAX_BYTES {
            prop_assert_eq!(&done_whole.display_content, &full);
            prop_assert!(done_whole.display_spill_note.is_none() && done_chunked.display_spill_note.is_none());
        } else {
            prop_assert!(done_whole.display_content.len() <= COMMAND_MAX_BYTES + 2048);
            prop_assert!(
                done_whole.display_content.contains("HEAD_MARK")
                    && done_whole.display_content.contains("TAIL_MARK")
            );
            for note in [&done_whole.display_spill_note, &done_chunked.display_spill_note] {
                let path = note
                    .as_deref()
                    .expect("spill note")
                    .strip_prefix("Full output: ")
                    .expect("prefix");
                prop_assert_eq!(std::fs::read_to_string(path).expect("read spill"), full.as_str());
            }
        }
        prop_assert!(done_whole.model_content.len() <= COMMAND_MODEL_MAX_BYTES + 2048);
    }

    #[test]
    fn format_head_bounded_preserves_utf8_and_spills_exact_content(
        seed in unicode_seed_strategy(4, 32),
        repeat in 1usize..=1_500,
        single_line in any::<bool>(),
    ) {
        let tmp = TempDir::new("head-bounded");
        let content = if single_line {
            seed.replace('\n', "x").repeat(repeat)
        } else {
            let line = seed.replace('\n', " ");
            (0..repeat).map(|i| format!("{i}:{line}")).collect::<Vec<_>>().join("\n")
        };
        let out = format_head_bounded(&content, &tmp.0);
        if content.lines().count() <= WEB_MAX_LINES && content.len() <= WEB_MAX_BYTES {
            prop_assert_eq!(out, content);
        } else {
            prop_assert!(out.contains("Full output: "), "missing spill note");
            let path_str = out.rsplit("Full output: ").next().expect("spill path").trim();
            prop_assert_eq!(std::fs::read_to_string(path_str).expect("read spill"), content);
            let head_body = out.split("\n\n[Showing ").next().expect("head body");
            prop_assert!(head_body.len() <= WEB_MAX_BYTES && head_body.lines().count() <= WEB_MAX_LINES);
        }
    }

    #[test]
    fn edit_tolerant_matching_preserves_uniqueness_bom_and_crlf(
        bom in any::<bool>(),
        crlf in any::<bool>(),
        indent_spaces in 1usize..=8,
        mode in 0u8..=3,
        duplicate in any::<bool>(),
    ) {
        let (eol, pad) = (if crlf { "\r\n" } else { "\n" }, " ".repeat(indent_spaces));
        let (block, old_query, new_text, expected_replaced) = match mode {
            0 => (
                format!("{pad}let alpha = 1;{eol}{pad}let beta = 2;"),
                format!("{pad}let alpha = 1;\n{pad}let beta = 2;"),
                format!("{pad}let alpha = 1;\n{pad}let beta = 99;"),
                format!("{pad}let alpha = 1;{eol}{pad}let beta = 99;"),
            ),
            1 => (
                format!("{pad}let alpha = 1;   {eol}{pad}let beta = 2;  "),
                format!("{pad}let alpha = 1;\n{pad}let beta = 2;"),
                format!("{pad}let alpha = 1;\n{pad}let beta = 99;"),
                format!("{pad}let alpha = 1;{eol}{pad}let beta = 99;"),
            ),
            2 => (
                format!("{pad}// don\u{2019}t \u{2013} \u{201C}touch\u{201D}\u{00A0}here{eol}{pad}let v = 1;"),
                format!("{pad}// don't - \"touch\" here\n{pad}let v = 1;"),
                format!("{pad}// updated\n{pad}let v = 2;"),
                format!("{pad}// updated{eol}{pad}let v = 2;"),
            ),
            _ => (
                format!("{pad}fn demo() {{{eol}{pad}    let v = 1;{eol}{pad}}}"),
                "fn demo() {\n    let v = 1;\n}".into(),
                "fn demo() {\n    let v = 2;\n}".into(),
                format!("{pad}fn demo() {{{eol}{pad}    let v = 2;{eol}{pad}}}"),
            ),
        };
        let prefix = if bom { "\u{feff}" } else { "" };
        let body = if duplicate {
            format!("header{eol}{block}{eol}mid{eol}{block}{eol}footer{eol}")
        } else {
            format!("header{eol}{block}{eol}footer{eol}")
        };
        let file = format!("{prefix}{body}");
        let tmp = TempDir::new("edit-tolerant");
        let file_path = tmp.0.join("demo.rs");
        std::fs::write(&file_path, &file).expect("write demo.rs");

        let mut registry = ToolRegistrySnapshot::default();
        registry.add_builtin([edit_tool()]);
        let Ok(PreparedTool::Edit(args)) = registry.preflight(
            "edit",
            &json!({ "path": "demo.rs", "edits": [{ "old_text": old_query, "new_text": new_text }] }),
        ) else {
            panic!("valid edit args must preflight");
        };
        let file_reads = Arc::new(FileReadTracker::default());
        let canonical = file_path.canonicalize().expect("canonical demo.rs");
        let meta = std::fs::metadata(&canonical).expect("demo.rs metadata");
        file_reads.record_metadata(app_core::workspace_key(&canonical), &meta);
        let exec = test_runtime().block_on(edit_execute(
            args,
            tmp.0.clone(),
            file_reads,
            CancellationToken::new(),
        ));
        let disk = std::fs::read_to_string(&file_path).expect("read demo.rs");
        if duplicate {
            prop_assert!(exec.is_error, "duplicate match must fail across all tolerance tiers");
            prop_assert_eq!(disk, file, "failed edit must leave original file untouched");
        } else {
            prop_assert!(!exec.is_error, "unique tolerant match must succeed: {}", exec.content);
            prop_assert_eq!(disk, format!("{prefix}header{eol}{expected_replaced}{eol}footer{eol}"));
        }
    }

    #[test]
    fn glob_extract_static_prefix_zero_false_negatives(
        leading in prop_oneof![Just(""), Just("./"), Just("/"), Just(".\\")],
        segs in prop::collection::vec(
            prop_oneof![
                Just("a"), Just("b"), Just("c"), Just("ab"), Just(".hidden"),
                Just("*"), Just("**"), Just("a*"), Just("?"), Just("[ab]"), Just("{a,b}"),
                Just("."), Just(".."),
            ],
            1..=5,
        ),
        use_backslash in any::<bool>(),
        candidate_paths in prop::collection::vec(
            prop::collection::vec(
                prop_oneof![Just("a"), Just("b"), Just("c"), Just("ab"), Just(".hidden"), Just("x")],
                1..=5,
            ),
            1..=24,
        ),
    ) {
        let sep = if use_backslash { "\\" } else { "/" };
        let pattern = format!("{leading}{}", segs.join(sep));
        if let Ok(compiled) = glob::compile_glob(&pattern) {
            for path_segs in &candidate_paths {
                let rel = path_segs.join("/");
                let (matched, prefix) = compiled.matches_and_prefix(&rel);
                if matched {
                    prop_assert!(
                        path_segs.len() >= prefix.len()
                            && prefix.iter().zip(path_segs.iter()).all(|(p, s)| p == s),
                        "pattern={pattern:?} matched {rel:?} but static_prefix={prefix:?} would prune it"
                    );
                }
            }
        }
    }
}
