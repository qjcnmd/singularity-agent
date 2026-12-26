use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use proptest::prelude::*;
use protocol::BuiltinToolName;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::registry::COMMAND_MODEL_MAX_BYTES;
use super::{
    COMMAND_MAX_BYTES, COMMAND_MAX_LINES, CaptureState, DispatchedTool, FileReadTracker,
    ToolRegistrySnapshot, WEB_MAX_BYTES, WEB_MAX_LINES, WorkerTool, bash, edit, edit_execute,
    format_head_bounded, glob, grep, mcp, read, write,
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
    for tool in [
        BuiltinToolName::Write,
        BuiltinToolName::Edit,
        BuiltinToolName::Grep,
        BuiltinToolName::AskUserQuestion,
        BuiltinToolName::Bash,
    ] {
        reg.enable_static(tool);
    }
    reg
}

#[tokio::test]
async fn write_and_tool_validation_contracts() {
    let (tmp, reg, reads, sig) = (
        TempDir::new("tool-contracts"),
        registry(),
        Arc::new(FileReadTracker::default()),
        CancellationToken::new(),
    );
    let run_write = |content: &str| {
        let Ok(DispatchedTool::Worker(WorkerTool::Write(args))) =
            reg.preflight("write", &json!({ "path": "note.txt", "content": content }))
        else {
            panic!("write preflight");
        };
        write::execute(args, tmp.0.clone(), Arc::clone(&reads), sig.clone())
    };
    let created = run_write("alpha\nbeta\n").await;
    assert!(!created.is_error() && created.file_created() == Some(true));
    assert_eq!(created.diff_stats(), Some(protocol::DiffStats { added: 2, deleted: 0, truncated: false }));
    assert!(created.display().expect("ui").output.contains("+alpha"));

    let updated = run_write("alpha\ngamma\ndelta\n").await;
    assert!(!updated.is_error() && updated.file_created() == Some(false));
    assert_eq!(updated.diff_stats(), Some(protocol::DiffStats { added: 2, deleted: 1, truncated: false }));
    let ui = &updated.display().expect("ui").output;
    assert!(ui.contains("-beta") && ui.contains("+gamma"));

    std::fs::write(tmp.0.join("bin.dat"), b"abc\0def").expect("write bin");
    let Ok(DispatchedTool::Worker(WorkerTool::Write(bin_args))) =
        reg.preflight("write", &json!({ "path": "bin.dat", "content": "replacement\n" }))
    else {
        panic!("bin write preflight");
    };
    let bin_res = write::execute(bin_args, tmp.0.clone(), Arc::clone(&reads), sig.clone()).await;
    assert!(!bin_res.is_error(), "untracked overwrite should succeed: {}", bin_res.content());
    assert_eq!(std::fs::read_to_string(tmp.0.join("bin.dat")).expect("read replaced"), "replacement\n");

    let note = tmp.0.join("note.txt");
    for external in ["external modification with different length\n", ""] {
        std::fs::write(&note, external).expect("ext mod");
        let conflict = run_write("stale overwrite\n").await;
        assert!(conflict.is_error() && conflict.content().contains("changed on disk"));
        assert_eq!(std::fs::read_to_string(&note).unwrap(), external);
    }
    let reread = read::ReadArgs {
        path: "note.txt".into(),
        offset: None,
        limit: None,
    };
    assert!(!read::execute(&reread, &tmp.0, &reads, super::OutputBudget::Model, &sig).is_error());
    assert!(!run_write("after reread\n").await.is_error());

    std::fs::write(tmp.0.join("direct.txt"), "x = 1\ny = 2\n").expect("write direct");
    let Ok(DispatchedTool::Worker(WorkerTool::Edit(direct_edit))) = reg.preflight(
        "edit",
        &json!({ "path": "direct.txt", "edits": [
            { "old_text": "x = ", "new_text": "x = " },
            { "old_text": "1", "new_text": "9" }
        ] }),
    ) else {
        panic!("direct edit preflight");
    };
    let edit_res = edit_execute(direct_edit, tmp.0.clone(), Arc::clone(&reads), sig.clone()).await;
    assert!(!edit_res.is_error(), "untracked unique edit should succeed: {}", edit_res.content());
    assert_eq!(std::fs::read_to_string(tmp.0.join("direct.txt")).expect("read edited"), "x = 9\ny = 2\n");

    let Ok(DispatchedTool::Worker(WorkerTool::Edit(no_change))) = reg.preflight(
        "edit",
        &json!({ "path": "direct.txt", "edits": [{ "old_text": "x = 9", "new_text": "x = 9" }] }),
    ) else {
        panic!("no-op edit preflight");
    };
    let result = edit_execute(no_change, tmp.0.clone(), Arc::clone(&reads), sig.clone()).await;
    assert!(result.is_error() && result.content().contains("No changes"));

    std::fs::write(tmp.0.join("direct.txt"), "x = 9\ny = 2\nexternal_extra_line\n").expect("ext edit");
    let Ok(DispatchedTool::Worker(WorkerTool::Edit(stale_edit))) = reg.preflight(
        "edit",
        &json!({ "path": "direct.txt", "edits": [{ "old_text": "y = 2", "new_text": "y = 3" }] }),
    ) else {
        panic!("stale edit preflight");
    };
    let edit_conflict = edit_execute(stale_edit, tmp.0.clone(), Arc::clone(&reads), sig.clone()).await;
    assert!(edit_conflict.is_error() && edit_conflict.content().contains("changed on disk"));

    let mut todo_reg = registry();
    todo_reg.enable_static(BuiltinToolName::Todo);
    assert!(
        todo_reg
            .preflight(
                "todo",
                &json!({
                    "todos": [
                        { "content": "step A", "status": "in_progress" },
                        { "content": "step B", "status": "in_progress" }
                    ]
                })
            )
            .is_ok(),
        "todo should allow multiple in_progress items"
    );

    assert!(matches!(
        reg.preflight("bash", &json!({ "command": "echo hi" })),
        Ok(DispatchedTool::Worker(WorkerTool::Bash(bash::BashCommand::Run(_))))
    ));
    assert!(matches!(
        reg.preflight("bash", &json!({ "task_action": "list" })),
        Ok(DispatchedTool::Worker(WorkerTool::Bash(bash::BashCommand::ListTasks)))
    ));
    assert!(matches!(
        reg.preflight("bash", &json!({ "task_action": "stop", "task_id": "t1" })),
        Ok(DispatchedTool::Worker(WorkerTool::Bash(bash::BashCommand::StopTask { .. })))
    ));
    assert!(reg.preflight("bash", &json!({ "task_action": "output" })).is_err());
    let Ok(DispatchedTool::Worker(WorkerTool::Bash(bash::BashCommand::Run(clamped)))) =
        reg.preflight("bash", &json!({ "command": "x", "yield_time_ms": 120_001 }))
    else {
        panic!("oversized yield_time_ms should clamp instead of rejecting");
    };
    assert_eq!(clamped.yield_time_ms, Some(120_000));
    assert!(reg.preflight("bash", &json!({ "command": "x", "description": "removed" })).is_err());

    let Ok(DispatchedTool::Worker(WorkerTool::Grep(args))) = reg.preflight(
        "grep",
        &json!({ "pattern": "needle", "ignore_case": null, "literal": null, "output_mode": null, "limit": 5 }),
    ) else {
        panic!("grep null tolerance");
    };
    assert!(!args.ignore_case && !args.literal && args.output_mode == grep::GrepOutputMode::Content);
    let Ok(DispatchedTool::Control(q)) = reg.preflight(
        "ask_user_question",
        &json!({ "questions": [{ "id": "q1", "question": "Proceed?", "options": null, "multiSelect": null }] }),
    ) else {
        panic!("question null tolerance");
    };
    assert!(q.questions[0].options.is_empty() && !q.questions[0].multi_select);

    let mut props = Map::new();
    props.insert(
        "title".into(),
        json!({ "type": "string", "title": "Verbose Title", "default": { "title": "keep_default" } }),
    );
    for idx in 0..160 {
        props.insert(
            format!("field_{idx}"),
            json!({ "type": "string", "title": format!("Verbose Title {idx}"), "description": "desc ".repeat(12) }),
        );
    }
    let schema: Map<String, Value> = serde_json::from_value(json!({
        "type": "object",
        "properties": props,
        "$defs": { "title": { "type": "string", "title": "DropDefTitle" } }
    }))
    .expect("schema");
    let raw_len = serde_json::to_string(&schema).expect("raw").len();
    let compacted = mcp::format_schema_section("bulk", "desc", &schema);
    let schema_body = compacted.split("Input schema:\n").nth(1).expect("compacted body");
    assert!(schema_body.len() < raw_len && !schema_body.contains('\n'));
    assert!(
        serde_json::from_str::<Value>(schema_body).is_ok(),
        "compacted schema must remain valid JSON"
    );
    assert!(
        schema_body.contains("\"title\":")
            && schema_body.contains("keep_default")
            && !schema_body.contains("Verbose Title")
            && !schema_body.contains("DropDefTitle")
    );

    let mut huge_props = Map::new();
    for idx in 0..600 {
        huge_props.insert(
            format!("very_long_property_name_{idx:04}"),
            json!({ "type": "string", "description": "d".repeat(40) }),
        );
    }
    let huge_schema: Map<String, Value> = serde_json::from_value(json!({
        "type": "object",
        "properties": huge_props
    }))
    .expect("huge schema");
    let huge_section = mcp::format_schema_section("huge", "desc", &huge_schema);
    let huge_body = huge_section.split("Input schema:\n").nth(1).expect("huge body");
    assert!(serde_json::from_str::<Value>(huge_body).is_ok(), "oversized schema must stay valid JSON");

    let mut search_reg = registry();
    search_reg.enable_static(BuiltinToolName::Glob);
    std::fs::write(tmp.0.join(".gitignore"), "ignored.rs\n").expect("write gitignore");
    std::fs::write(tmp.0.join("visible.rs"), "needle_token\n").expect("write visible");
    std::fs::write(tmp.0.join("ignored.rs"), "needle_token\n").expect("write ignored");
    std::fs::create_dir_all(tmp.0.join(".secret")).expect("mkdir .secret");
    std::fs::write(tmp.0.join(".secret").join("hidden.rs"), "needle_token\n").expect("write hidden");

    let run_glob = |args: Value| {
        let Ok(DispatchedTool::Worker(WorkerTool::Glob(parsed))) = search_reg.preflight("glob", &args) else {
            panic!("glob preflight");
        };
        glob::execute(&parsed, &tmp.0, crate::tools::OutputBudget::Model, &sig)
            .content()
            .to_owned()
    };
    let default_glob = run_glob(json!({ "pattern": "*.rs" }));
    assert!(
        default_glob.contains("visible.rs")
            && !default_glob.contains("ignored.rs")
            && !default_glob.contains("hidden.rs")
    );
    let ignored_glob = run_glob(json!({ "pattern": "*.rs", "include_ignored": true }));
    assert!(ignored_glob.contains("ignored.rs") && !ignored_glob.contains("hidden.rs"));
    let hidden_glob = run_glob(json!({ "pattern": "*.rs", "include_hidden": true }));
    assert!(hidden_glob.contains("hidden.rs") && !hidden_glob.contains("ignored.rs"));

    let run_grep = |args: Value| {
        let Ok(DispatchedTool::Worker(WorkerTool::Grep(parsed))) = search_reg.preflight("grep", &args) else {
            panic!("grep preflight");
        };
        grep::execute(&parsed, &tmp.0, crate::tools::OutputBudget::Model, &sig)
            .content()
            .to_owned()
    };
    let default_grep = run_grep(json!({ "pattern": "needle_token", "output_mode": "files_with_matches" }));
    assert!(
        default_grep.contains("visible.rs")
            && !default_grep.contains("ignored.rs")
            && !default_grep.contains("hidden.rs")
    );
    let both_grep = run_grep(json!({
        "pattern": "needle_token",
        "output_mode": "files_with_matches",
        "include_ignored": true,
        "include_hidden": true
    }));
    assert!(
        both_grep.contains("visible.rs")
            && both_grep.contains("ignored.rs")
            && both_grep.contains("hidden.rs")
    );
}

#[derive(Debug, Clone)]
enum TrackerOp {
    ReadSpan { start: usize, len: usize },
    FullRead,
    EditFile { suffix: u8 },
    ExternalModify { suffix: u8 },
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn bash_pump_arbitrary_chunking_matches_whole_buffer(
        tokens in prop::collection::vec(
            prop_oneof![
                Just(b"hello world\n".to_vec()),
                Just(b"line\r\nnext\r".to_vec()),
                Just(b"\x1b[31mred\x1b[0m\tplain\n".to_vec()),
                Just(b"\x1b]0;window title\x07after-osc\n".to_vec()),
                Just("\u{4e2d}\u{6587}\u{1f680}\n".as_bytes().to_vec()),
                Just(vec![0xC2, 0x85, b'x', 0x07, 0x7F]),
                Just(vec![0xFF, 0x80, 0xE4, 0xB8]),
                Just(vec![0xF0, 0x9F, 0x98, 0x80]),
            ],
            1..=16,
        ),
        chunk_sizes in prop::collection::vec(1usize..=17, 1..=32),
    ) {
        let mut full = Vec::new();
        for tok in &tokens {
            full.extend_from_slice(tok);
        }
        let mut chunks: Vec<&[u8]> = Vec::new();
        let mut offset = 0usize;
        let mut idx = 0usize;
        while offset < full.len() {
            let size = chunk_sizes[idx % chunk_sizes.len()];
            let end = (offset + size).min(full.len());
            chunks.push(&full[offset..end]);
            offset = end;
            idx += 1;
        }
        let streamed = bash::strip_stream_bytes(&chunks);
        let whole = bash::strip_stream_bytes(&[&full]);
        prop_assert_eq!(&streamed, &whole, "chunked pump output diverged from whole-buffer output");
        prop_assert!(!streamed.contains('\r'), "CR leaked into stripped output: {streamed:?}");
        prop_assert!(!streamed.contains('\x1b'), "ESC leaked into stripped output: {streamed:?}");
    }

    #[test]
    fn edit_normalize_with_map_preserves_char_boundaries_and_monotonic_spans(
        segments in prop::collection::vec(
            prop_oneof![
                Just("alpha"),
                Just("   \t"),
                Just("\u{2018}quote\u{2019}"),
                Just("\u{201C}dbl\u{201D}"),
                Just("a\u{2014}b\u{2212}c"),
                Just("\u{00A0}\u{3000}"),
                Just("\u{754C}\u{65B0}\u{1F680}"),
                Just("\n"),
            ],
            0..=18,
        ),
        unicode in any::<bool>(),
    ) {
        let text = segments.concat();
        let mapped = edit::normalize_with_map(&text, unicode);
        prop_assert_eq!(mapped.source_offset(mapped.norm.len()), text.len());
        for (idx, ch) in mapped.norm.char_indices() {
            let start = mapped.source_offset(idx);
            let end = mapped.source_offset(idx + ch.len_utf8());
            prop_assert!(start < end && text.is_char_boundary(start) && text.is_char_boundary(end));
            let original = &text[start..end];
            if ch == '\n' {
                prop_assert!(original.starts_with('\n'));
            } else {
                prop_assert!(!original.contains('\n'));
            }
        }
    }

    #[test]
    fn file_read_tracker_stateful_transitions_match_model(
        ops in prop::collection::vec(
            prop_oneof![
                (1usize..=25, 1usize..=15).prop_map(|(start, len)| TrackerOp::ReadSpan { start, len }),
                Just(TrackerOp::FullRead),
                (1u8..=99).prop_map(|suffix| TrackerOp::EditFile { suffix }),
                (100u8..=199).prop_map(|suffix| TrackerOp::ExternalModify { suffix }),
            ],
            1..=16,
        ),
    ) {
        let tmp = TempDir::new("tracker-fsm");
        let path = tmp.0.join("tracked.txt");
        let render_body = |tag: u8, extra_len: usize| -> String {
            let mut body = String::new();
            for i in 1..=35 {
                let _ = writeln!(body, "row {i:02} tag={tag} {}", "x".repeat(40 + extra_len));
            }
            body
        };
        let mut extra_len = 0usize;
        let mut current_body = render_body(0, extra_len);
        std::fs::write(&path, &current_body).expect("init file");
        let canonical = path.canonicalize().expect("canonical");
        let key = app_core::workspace_key(&canonical);

        let tracker = FileReadTracker::default();
        let mut reg = registry();
        reg.enable_static(BuiltinToolName::Read);
        let sig = CancellationToken::new();

        let mut tracked = false;

        for op in ops {
            match op {
                TrackerOp::ReadSpan { start, len } => {
                    let Ok(DispatchedTool::Worker(WorkerTool::Read(args))) =
                        reg.preflight("read", &json!({ "path": "tracked.txt", "offset": start, "limit": len }))
                    else {
                        panic!("read preflight");
                    };
                    let res = read::execute(&args, &tmp.0, &tracker, crate::tools::OutputBudget::Model, &sig);
                    prop_assert!(!res.is_error(), "read failed: {}", res.content());
                    prop_assert!(
                        res.content().contains(&format!("{start}| row {start:02}")),
                        "read must always return requested lines verbatim, got: {}",
                        res.content()
                    );
                    tracked = true;
                    let meta = std::fs::metadata(&canonical).expect("meta");
                    prop_assert_eq!(tracker.check_status(&key, &meta), super::file_ops::FileTrackStatus::Unchanged);
                }
                TrackerOp::FullRead => {
                    let Ok(DispatchedTool::Worker(WorkerTool::Read(args))) =
                        reg.preflight("read", &json!({ "path": "tracked.txt" }))
                    else {
                        panic!("full read preflight");
                    };
                    let res = read::execute(&args, &tmp.0, &tracker, crate::tools::OutputBudget::Model, &sig);
                    prop_assert!(!res.is_error(), "full read failed: {}", res.content());
                    prop_assert!(
                        res.content().contains("1| row 01"),
                        "full read must always return file contents verbatim, got: {}",
                        res.content()
                    );
                    tracked = true;
                    let meta = std::fs::metadata(&canonical).expect("meta");
                    prop_assert_eq!(tracker.check_status(&key, &meta), super::file_ops::FileTrackStatus::Unchanged);
                }
                TrackerOp::EditFile { suffix } => {
                    extra_len += 1;
                    current_body = render_body(suffix, extra_len);
                    std::fs::write(&path, &current_body).expect("write edit");
                    let meta = std::fs::metadata(&canonical).expect("meta");
                    tracker.record_metadata(key.clone(), &meta);
                    tracked = true;
                    prop_assert_eq!(tracker.check_status(&key, &meta), super::file_ops::FileTrackStatus::Unchanged);
                }
                TrackerOp::ExternalModify { suffix } => {
                    extra_len += 1;
                    current_body = render_body(suffix, extra_len);
                    std::fs::write(&path, &current_body).expect("write external");
                    let meta = std::fs::metadata(&canonical).expect("meta");
                    if tracked {
                        prop_assert_eq!(
                            tracker.check_status(&key, &meta),
                            super::file_ops::FileTrackStatus::ChangedOnDisk
                        );
                    } else {
                        prop_assert_eq!(
                            tracker.check_status(&key, &meta),
                            super::file_ops::FileTrackStatus::Untracked
                        );
                    }
                }
            }
        }
    }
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
        registry.enable_static(BuiltinToolName::Edit);
        let Ok(DispatchedTool::Worker(WorkerTool::Edit(args))) = registry.preflight(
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
            prop_assert!(exec.is_error(), "duplicate match must fail across all tolerance tiers");
            prop_assert_eq!(disk, file, "failed edit must leave original file untouched");
        } else {
            prop_assert!(!exec.is_error(), "unique tolerant match must succeed: {}", exec.content());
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

#[tokio::test]
async fn rehydrated_reads_reject_writes_until_file_is_read_again() {
    use crate::session::SessionStore;
    use model::{ContentBlock, Message, ModelToolCall};
    use protocol::ModelSelection;

    let root = std::env::temp_dir().join(format!("agent-rehydrate-stale-{}", uuid::Uuid::now_v7()));
    let home = root.join("home");
    let ws = root.join("workspace");
    std::fs::create_dir_all(&ws).expect("workspace");
    let store = SessionStore::open(&home).expect("session store");
    let ws_info = store.add_workspace(&ws).expect("workspace registration");
    let mut session = store
        .create(
            &std::path::PathBuf::from(&ws_info.root),
            uuid::Uuid::now_v7(),
            ModelSelection {
                provider: "p".into(),
                model: "m".into(),
                reasoning: None,
            },
            Vec::new(),
        )
        .expect("session");

    let path = ws.join("guard.txt");
    std::fs::write(&path, "before").expect("create file");
    session
        .append_message_with_id(
            "assistant_read",
            Message::Assistant {
                content: vec![ContentBlock::ToolCall(ModelToolCall {
                    tool_call_id: "read_1".into(),
                    tool_name: "read".into(),
                    arguments: json!({"path":"guard.txt"}),
                    metadata: None,
                })],
                provider_metadata: None,
            },
            None,
            None,
        )
        .expect("append call");
    session
        .append_message_with_id(
            "result_read",
            Message::ToolResult {
                content: vec![ContentBlock::text("before")],
                tool_call_id: "read_1".into(),
                is_error: false,
            },
            None,
            None,
        )
        .expect("append result");
    let result_time = app_core::now_iso();
    let session_id = session.data().session_id().to_owned();
    drop(session);
    let db = rusqlite::Connection::open(home.join("singularity.db")).expect("open test db");
    for entry_id in ["assistant_read", "result_read"] {
        let payload: String = db
            .query_row(
                "SELECT payload_json FROM entries WHERE session_id = ?1 AND id = ?2",
                rusqlite::params![session_id, entry_id],
                |row| row.get(0),
            )
            .expect("read test entry");
        let mut value: serde_json::Value = serde_json::from_str(&payload).expect("parse entry");
        value["timestamp"] = serde_json::json!(result_time);
        db.execute(
            "UPDATE entries SET timestamp = ?1, payload_json = ?2 WHERE session_id = ?3 AND id = ?4",
            rusqlite::params![result_time, value.to_string(), session_id, entry_id],
        )
        .expect("set deterministic entry time");
    }
    drop(db);
    let session = store.open_session(&session_id).expect("reopen test session");
    // A result timestamp cannot restore the metadata observed by the original read.
    std::fs::write(&path, "after!").expect("external write, same length");
    let tracker = std::sync::Arc::new(FileReadTracker::default());
    tracker.rehydrate_from_session(session.data());
    let result = super::write::execute(
        super::write::WriteArgs {
            path: "guard.txt".into(),
            content: "model output".into(),
        },
        ws.clone(),
        std::sync::Arc::clone(&tracker),
        tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert!(
        result.is_error(),
        "a post-read external change must reject model writes: {}",
        result.content()
    );
    assert_eq!(std::fs::read_to_string(&path).expect("read final content"), "after!");

    let reread = super::read::execute(
        &super::read::ReadArgs {
            path: "guard.txt".into(),
            offset: None,
            limit: None,
        },
        &ws,
        &tracker,
        super::OutputBudget::Model,
        &tokio_util::sync::CancellationToken::new(),
    );
    assert!(!reread.is_error(), "read after recovery should refresh metadata");
    let result = super::write::execute(
        super::write::WriteArgs {
            path: "guard.txt".into(),
            content: "model output".into(),
        },
        ws.clone(),
        tracker,
        tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert!(!result.is_error(), "write after reread should succeed: {}", result.content());
    assert_eq!(std::fs::read_to_string(&path).expect("read updated content"), "model output");
    let _ = std::fs::remove_dir_all(root);
}
