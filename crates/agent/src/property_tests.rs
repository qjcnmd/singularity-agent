use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use model::{ContentBlock, Message, ModelConfigurationSnapshot, ModelToolCall, ProviderMessageMetadata};
use proptest::prelude::*;
use protocol::{ModelSelection, ModelUsage, ProviderAttemptStatus, RequestObservation, RequestPurpose};
use serde_json::json;

use crate::request_execution::{min_compaction_output_tokens, output_budget_tokens};
use crate::session::compaction::{
    activated_skills_snapshot, plan_compaction_step, select_compactable_split, unfinished_todo_snapshot,
};
use crate::session::context::{
    cleared_tool_result_ids, frame_compacted_summary, input_tokens, message_token_estimate, project_messages,
    resolve_context_entries, select_pressure_clearable_entry_ids,
};
use crate::session::{
    CompactionEntry, LedgerRecord, SessionEntry, SessionManager, SessionMetadata, SessionStore,
};
use crate::tools::{
    COMMAND_MAX_BYTES, COMMAND_MAX_LINES, CaptureState, PreparedTool, ToolRegistrySnapshot, WEB_MAX_BYTES,
    WEB_MAX_LINES, edit_execute, edit_tool, format_head_bounded,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-prop-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn test_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("create property test tokio runtime")
    })
}

fn unicode_seed_strategy(min_len: usize, max_len: usize) -> impl Strategy<Value = String> {
    const CHARS: &[char] = &['a', 'Z', '0', ' ', '\n', '中', '文', '测', '试', '🚀', 'é'];
    prop::collection::vec(proptest::sample::select(CHARS), min_len..max_len)
        .prop_map(|chars| chars.into_iter().collect())
}

fn unicode_text_strategy(max_repeats: usize) -> impl Strategy<Value = String> {
    (unicode_seed_strategy(1, 48), 1usize..=max_repeats).prop_map(|(seed, times)| seed.repeat(times))
}

fn provider_meta(provider: &str, model: &str) -> ProviderMessageMetadata {
    ProviderMessageMetadata {
        protocol: protocol::ProviderApiProtocol::Messages,
        provider_name: provider.into(),
        model_name: model.into(),
        endpoint: "https://example.invalid/v1/messages".into(),
        reasoning: None,
    }
}

#[derive(Debug, Clone)]
enum HistoryStep {
    User {
        text: String,
        with_image: bool,
    },
    Notification(String),
    AssistantWithTools {
        text: String,
        thinking: Option<String>,
        tool_outputs: Vec<String>,
    },
}

fn build_history(steps: Vec<HistoryStep>) -> Vec<Message> {
    let (mut messages, mut seq) = (Vec::new(), 0usize);
    for step in steps {
        match step {
            HistoryStep::User { text, with_image } => {
                let mut content = vec![ContentBlock::text(text)];
                if with_image {
                    seq += 1;
                    content.push(ContentBlock::Image(protocol::ImageAttachment {
                        id: format!("img_{seq}.png"),
                        name: "img.png".into(),
                        mime_type: "image/png".into(),
                        width: 64,
                        height: 64,
                    }));
                }
                messages.push(Message::User { content });
            }
            HistoryStep::Notification(t) => {
                messages.push(Message::Notification { content: vec![ContentBlock::text(t)] });
            }
            HistoryStep::AssistantWithTools { text, thinking, tool_outputs } => {
                let mut content = Vec::new();
                if let Some(thought) = thinking {
                    content.push(ContentBlock::Thinking {
                        thinking: thought,
                        metadata: serde_json::from_value(json!({ "signature": "sig_test" })).ok(),
                    });
                }
                content.push(ContentBlock::text(text));
                let mut results = Vec::new();
                for output in tool_outputs {
                    seq += 1;
                    let id = format!("call_{seq}");
                    content.push(ContentBlock::ToolCall(ModelToolCall {
                        tool_call_id: id.clone(),
                        tool_name: "tool".into(),
                        arguments: json!({ "seq": seq }),
                        metadata: None,
                    }));
                    results.push(Message::ToolResult {
                        content: vec![ContentBlock::text(output)],
                        tool_call_id: id,
                        is_error: false,
                    });
                }
                messages.push(Message::Assistant {
                    content,
                    provider_metadata: Some(provider_meta("p", "m")),
                });
                messages.extend(results);
            }
        }
    }
    messages
}

fn assert_balanced_tool_calls(messages: &[Message]) {
    let mut open_calls: HashSet<String> = HashSet::new();
    for msg in messages {
        match msg {
            Message::Assistant { .. } => {
                assert!(open_calls.is_empty(), "unanswered tool_call before next assistant");
                for call in msg.tool_calls() {
                    assert!(open_calls.insert(call.tool_call_id.clone()), "duplicate tool_call id");
                }
            }
            Message::ToolResult { tool_call_id, .. } => {
                assert!(open_calls.remove(tool_call_id), "orphaned tool_result {tool_call_id}");
            }
            _ => assert!(open_calls.is_empty(), "non-tool message interrupted tool_call/tool_result group"),
        }
    }
    assert!(open_calls.is_empty(), "dangling tool_call at end: {open_calls:?}");
}

#[derive(Debug, Clone)]
struct CompactionRoundInput {
    steps: Vec<HistoryStep>,
    drop_last_tool_result: bool,
    retain_tokens: u64,
}

fn nonempty_or(text: String, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.into()
    } else {
        text
    }
}

fn compaction_round_strategy() -> impl Strategy<Value = CompactionRoundInput> {
    let step = prop_oneof![
        (unicode_text_strategy(10), any::<bool>())
            .prop_map(|(s, with_image)| HistoryStep::User { text: nonempty_or(s, "u"), with_image }),
        unicode_text_strategy(6).prop_map(|s| HistoryStep::Notification(nonempty_or(s, "n"))),
        (
            unicode_text_strategy(15),
            prop::option::of(unicode_text_strategy(8)),
            prop::collection::vec(unicode_text_strategy(120), 0..=2),
        )
            .prop_map(|(text, thinking, tool_outputs)| HistoryStep::AssistantWithTools {
                text: nonempty_or(text, "reply"),
                thinking: thinking.map(|t| nonempty_or(t, "thought")),
                tool_outputs,
            }),
    ];
    (prop::collection::vec(step, 1..=6), any::<bool>(), prop_oneof![Just(0u64), 1u64..=800]).prop_map(
        |(steps, drop_last_tool_result, retain_tokens)| CompactionRoundInput {
            steps,
            drop_last_tool_result,
            retain_tokens,
        },
    )
}

fn compaction_case_strategy() -> impl Strategy<Value = (String, Vec<CompactionRoundInput>)> {
    (unicode_seed_strategy(24, 48), prop::collection::vec(compaction_round_strategy(), 1..=4)).prop_map(
        |(seed, mut rounds)| {
            if !rounds.iter().any(|r| r.retain_tokens == 0) {
                rounds.last_mut().expect("nonempty rounds").retain_tokens = 0;
            }
            (seed, rounds)
        },
    )
}

fn new_test_session(
    tag: &str,
    provider: &str,
    model: &str,
) -> (TempDir, SessionStore, String, SessionManager) {
    let tmp = TempDir::new(tag);
    let (workspace, home) = (tmp.0.join("ws"), tmp.0.join("home"));
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let sid = uuid::Uuid::now_v7();
    let sel = ModelSelection {
        provider: provider.into(),
        model: model.into(),
        reasoning: None,
    };
    let store = SessionStore::open(&home).expect("open session store");
    let mgr = store.create(&workspace, sid, sel, vec![]).expect("create session");
    (tmp, store, sid.to_string(), mgr)
}

#[derive(Debug, Clone)]
enum DagOp {
    AppendUser(String),
    AppendAssistant(String),
    RewindUser { pick: usize, text: String },
    SwitchSibling { branch_pick: usize, sibling_pick: usize },
    ReopenStore,
}

fn dag_ops_strategy() -> impl Strategy<Value = Vec<DagOp>> {
    let label = || unicode_seed_strategy(1, 16).prop_map(|s| nonempty_or(s, "m"));
    let op = prop_oneof![
        3 => label().prop_map(DagOp::AppendUser),
        2 => label().prop_map(DagOp::AppendAssistant),
        3 => (0usize..32, label()).prop_map(|(pick, text)| DagOp::RewindUser { pick, text }),
        3 => (0usize..32, 0usize..32).prop_map(|(branch_pick, sibling_pick)| DagOp::SwitchSibling {
            branch_pick,
            sibling_pick,
        }),
        1 => Just(DagOp::ReopenStore),
    ];
    prop::collection::vec(op, 6..=24)
}

fn verify_persisted_dag(conn: &rusqlite::Connection, sid: &str, mgr: &SessionManager) {
    let active_leaf: Option<String> = conn
        .query_row("SELECT active_leaf_id FROM sessions WHERE id = ?1", [sid], |row| row.get(0))
        .expect("read active_leaf_id");
    let mut stmt = conn
        .prepare("SELECT seq, id, parent_id, edit_origin_id FROM entries WHERE session_id = ?1")
        .expect("prepare entries scan");
    let mut by_id: HashMap<String, (i64, Option<String>, Option<String>)> = HashMap::new();
    for row in stmt
        .query_map([sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .expect("query entries")
    {
        let (seq, id, parent_id, edit_origin_id) = row.expect("entry row");
        assert!(by_id.insert(id, (seq, parent_id, edit_origin_id)).is_none(), "duplicate entry id");
    }

    let (mut walked, mut seen, mut cursor) = (Vec::new(), HashSet::new(), active_leaf);
    while let Some(id) = cursor {
        assert!(seen.insert(id.clone()), "cycle in parent_id chain at {id}");
        let (seq, parent_id, _) = by_id.get(&id).expect("active node belongs to session");
        walked.push((*seq, id));
        cursor = parent_id.clone();
    }
    walked.reverse();
    assert!(walked.windows(2).all(|w| w[0].0 < w[1].0), "active chain seq must strictly increase");
    let actual_ids: Vec<&str> = mgr.data().entries().iter().map(SessionEntry::id).collect();
    let expected_ids: Vec<&str> = walked.iter().map(|(_, id)| id.as_str()).collect();
    assert_eq!(actual_ids, expected_ids, "entries must match persisted parent_id chain");

    for entry_id in &actual_ids {
        let origin = by_id[*entry_id].2.as_deref().unwrap_or(entry_id);
        let mut family: Vec<(i64, &str)> = by_id
            .iter()
            .filter_map(|(id, (seq, _, eo))| {
                (id == origin || eo.as_deref() == Some(origin)).then_some((*seq, id.as_str()))
            })
            .collect();
        family.sort_unstable_by_key(|(seq, _)| *seq);
        let siblings: Vec<String> = family.into_iter().map(|(_, id)| id.to_owned()).collect();
        if siblings.len() > 1 {
            let info = mgr.data().branch_info(entry_id).expect("edited entry exposes branch_info");
            assert_eq!(info.sibling_entry_ids, siblings);
            assert_eq!(usize::try_from(info.total).expect("total fits"), siblings.len());
            assert!(info.index >= 1 && info.index <= info.total);
            assert_eq!(info.sibling_entry_ids[(info.index - 1) as usize], *entry_id);
        } else {
            assert!(mgr.data().branch_info(entry_id).is_none());
        }
    }
}

fn snapshot_branches(mgr: &SessionManager) -> HashMap<String, protocol::BranchInfo> {
    mgr.data()
        .entries()
        .iter()
        .filter_map(|e| mgr.data().branch_info(e.id()).map(|b| (e.id().to_owned(), b.clone())))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn compaction_split_and_multi_round_projection_invariants(
        (prefix_seed, rounds) in compaction_case_strategy(),
    ) {
        let (_tmp, _sessions, _sid, mut manager) = new_test_session("compaction-split", "p", "m");
        let (mut seq, mut split_hits, mut plan_hits) = (0usize, 0usize, 0usize);
        let empty_summary_tokens = message_token_estimate(&frame_compacted_summary(""));
        manager
            .append_message_with_id("seed_prefix", Message::user(format!("prefix:{}", prefix_seed.repeat(24))), None, None)
            .expect("append initial compactable prefix");

        for (round_idx, round) in rounds.into_iter().enumerate() {
            let mut round_msgs = build_history(round.steps);
            if round.drop_last_tool_result && matches!(round_msgs.last(), Some(Message::ToolResult { .. })) {
                round_msgs.pop();
            }
            for msg in round_msgs {
                seq += 1;
                manager.append_message_with_id(&format!("msg_{seq}"), msg, None, None).expect("append msg");
            }

            let data = manager.data();
            let active_before = resolve_context_entries(data);
            let cleared_before = cleared_tool_result_ids(data);
            let Some((split_idx, first_kept_id)) =
                select_compactable_split(&active_before, data, round.retain_tokens, ("p", "m"), &cleared_before)
            else {
                prop_assert!(round.retain_tokens > 0, "retain_tokens == 0 with >= 2 units must not skip split");
                continue;
            };
            split_hits += 1;
            prop_assert!(split_idx >= 1 && split_idx < active_before.len());
            let (prefix, kept) = (&active_before[..split_idx], &active_before[split_idx..]);
            prop_assert!(
                prefix.iter().any(|e| matches!(e, SessionEntry::Message { .. })),
                "compacted prefix must contain at least one raw message"
            );
            assert_balanced_tool_calls(&project_messages(prefix, &cleared_before));

            prop_assert!(!kept.is_empty());
            prop_assert_eq!(first_kept_id.as_str(), kept[0].id());
            prop_assert!(
                !matches!(kept[0], SessionEntry::Message { message: Message::ToolResult { .. }, .. }),
                "kept tail must not start with an orphaned ToolResult"
            );
            if round.retain_tokens == 0 {
                prop_assert!(
                    kept[1..].iter().all(|e| matches!(e, SessionEntry::Message { message: Message::ToolResult { .. }, .. })),
                    "retain_tokens == 0 must keep only the last balanced unit"
                );
            }
            assert_balanced_tool_calls(&project_messages(kept, &cleared_before));

            let model = ModelConfigurationSnapshot { max_context_tokens: 4_000, max_output_tokens: 512 };
            let total_input = input_tokens(data, &active_before, ("p", "m"), 400, &cleared_before);
            let overflow = (round.retain_tokens == 0 && total_input >= 2_400).then_some(total_input);
            match plan_compaction_step(data, round.retain_tokens, ("p", "m"), 400, 300, model, overflow) {
                Ok(Some(step)) => {
                    plan_hits += 1;
                    let budget = u64::from(output_budget_tokens(model, step.estimated_request_input));
                    prop_assert!(budget >= min_compaction_output_tokens(model) && budget > 0);
                    if let Some(over) = overflow {
                        prop_assert!(step.estimated_request_input < over);
                    }
                    assert_balanced_tool_calls(&step.messages);
                }
                Ok(None) => {
                    let prefix_est: u64 = project_messages(prefix, &cleared_before).iter().map(message_token_estimate).sum();
                    prop_assert!(prefix_est <= empty_summary_tokens, "unexpected None with compactable prefix");
                }
                Err(err) => prop_assert!(overflow.is_some(), "unexpected plan_compaction_step error: {err}"),
            }

            let expected_kept_ids: Vec<String> = kept.iter().map(|e| e.id().to_owned()).collect();
            let compact_id = format!("compact_{round_idx}");
            manager
                .append_compaction_with_id(
                    &compact_id,
                    CompactionEntry {
                        summary: format!("summary_round_{round_idx}_condensed_context_payload"),
                        first_kept_entry_id: Some(first_kept_id),
                    },
                )
                .expect("append compaction entry");

            let active_after = resolve_context_entries(manager.data());
            prop_assert_eq!(active_after[0].id(), compact_id.as_str());
            prop_assert!(
                active_after[1..].iter().all(|e| matches!(e, SessionEntry::Message { .. })),
                "older compaction entries must not reappear in active tail"
            );
            let actual_kept_ids: Vec<String> = active_after[1..].iter().map(|e| e.id().to_owned()).collect();
            prop_assert_eq!(actual_kept_ids, expected_kept_ids);
            assert_balanced_tool_calls(&project_messages(&active_after, &cleared_tool_result_ids(manager.data())));
        }

        prop_assert!(split_hits > 0, "compaction case must exercise select_compactable_split");
        prop_assert!(plan_hits > 0, "compaction case must exercise plan_compaction_step");
    }

    #[test]
    fn turn_calibration_and_foreign_thinking_invariants(
        reply_text in unicode_seed_strategy(1, 32),
        thinking_extra in unicode_text_strategy(60),
        turn2_user in unicode_seed_strategy(1, 32),
        reported_total in 10_000u64..=50_000,
    ) {
        let (_tmp, _s1, _id1, mut mgr) = new_test_session("turn-calibration", "pa", "ma");
        let (_tmp2, _s2, _id2, mut plain_mgr) = new_test_session("turn-calibration-plain", "pa", "ma");
        let obs = RequestObservation {
            purpose: RequestPurpose::Generation,
            provider: "pa".into(),
            model: "ma".into(),
            status: ProviderAttemptStatus::Ok,
            ttft_ms: None,
            decode_ms: None,
            usage: Some(ModelUsage {
                input_tokens: reported_total - 50,
                output_tokens: 50,
                total_tokens: reported_total,
                cached_input_tokens: None,
            }),
        };
        let redacted = serde_json::from_value(json!({ "type": "redacted_thinking", "data": "x" })).ok();
        let meta = provider_meta("pa", "ma");
        let with_thinking = Message::Assistant {
            content: vec![
                ContentBlock::Thinking { thinking: thinking_extra, metadata: None },
                ContentBlock::Thinking { thinking: String::new(), metadata: redacted },
                ContentBlock::text(reply_text.clone()),
            ],
            provider_metadata: Some(meta.clone()),
        };
        let without_thinking = Message::Assistant {
            content: vec![ContentBlock::text(reply_text)],
            provider_metadata: Some(meta),
        };
        mgr.append_message_with_id("a1", with_thinking, Some(obs), None).expect("append a1");
        plain_mgr.append_message_with_id("a1", without_thinking, None, None).expect("append plain a1");

        let empty_cleared = HashSet::new();
        let before_u2 =
            input_tokens(mgr.data(), &resolve_context_entries(mgr.data()), ("pa", "ma"), 300, &empty_cleared);
        prop_assert!(before_u2 >= reported_total, "calibrated estimate must adopt real usage");

        mgr.append_record(LedgerRecord::OperationStarted).expect("append turn boundary");
        mgr.append_message_with_id("u2", Message::user(turn2_user.as_str()), None, None).expect("u2");
        plain_mgr.append_message_with_id("u2", Message::user(turn2_user.as_str()), None, None).expect("u2");

        let active = resolve_context_entries(mgr.data());
        let plain_active = resolve_context_entries(plain_mgr.data());
        let calibrated = input_tokens(mgr.data(), &active, ("pa", "ma"), 300, &empty_cleared);
        prop_assert!(calibrated > before_u2, "new user tail must increase calibrated estimate");
        prop_assert_eq!(
            input_tokens(mgr.data(), &active, ("pa", "ma"), reported_total, &empty_cleared),
            calibrated,
            "real API usage must not be discarded when heuristic definition_tokens >= usage.input_tokens"
        );
        prop_assert_eq!(
            input_tokens(mgr.data(), &active, ("pb", "mb"), 300, &empty_cleared),
            input_tokens(plain_mgr.data(), &plain_active, ("pb", "mb"), 300, &empty_cleared),
            "foreign provider/model must not count source thinking blocks"
        );

        let cp = CompactionEntry { summary: "s".into(), first_kept_entry_id: Some("u2".into()) };
        mgr.append_compaction_with_id("cp", cp).expect("append compaction");
        let after_cp =
            input_tokens(mgr.data(), &resolve_context_entries(mgr.data()), ("pa", "ma"), 300, &empty_cleared);
        prop_assert!(after_cp < reported_total && after_cp > 300, "checkpoint must truncate stale usage");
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
    fn capture_state_head_tail_chunk_invariance_and_bounds(
        seed in unicode_seed_strategy(4, 32),
        repeat in 1usize..=800,
        single_line in any::<bool>(),
        chunk_sizes in prop::collection::vec(1usize..=2048, 1..=16),
    ) {
        let content = if single_line {
            format!("HEAD_MARK_{}_TAIL_MARK", seed.replace('\n', "x").repeat(repeat))
        } else {
            let line = seed.replace('\n', " ");
            let mut lines: Vec<String> = (0..repeat).map(|i| format!("{i}:{line}")).collect();
            lines.insert(0, "HEAD_MARK".into());
            lines.push("TAIL_MARK".into());
            lines.join("\n")
        };

        let tmp_whole = TempDir::new("cap-whole");
        let mut whole = CaptureState::new(tmp_whole.0.clone());
        whole.ingest(&content);
        let (whole_out, whole_note) = whole.finish();

        let tmp_chunked = TempDir::new("cap-chunked");
        let mut chunked = CaptureState::new(tmp_chunked.0.clone());
        let (mut pos, mut idx) = (0usize, 0usize);
        while pos < content.len() {
            let step = chunk_sizes[idx % chunk_sizes.len()];
            idx += 1;
            let mut end = content.floor_char_boundary((pos + step).min(content.len()));
            if end == pos {
                end = content.ceil_char_boundary((pos + 1).min(content.len()));
            }
            chunked.ingest(&content[pos..end]);
            pos = end;
        }
        let (chunked_out, chunked_note) = chunked.finish();
        prop_assert_eq!(&whole_out, &chunked_out, "chunk boundaries must not alter output");

        let total_lines = content.bytes().filter(|b| *b == b'\n').count()
            + usize::from(!content.is_empty() && !content.ends_with('\n'));
        if total_lines <= COMMAND_MAX_LINES && content.len() <= COMMAND_MAX_BYTES {
            prop_assert_eq!(whole_out, content);
            prop_assert!(whole_note.is_none() && chunked_note.is_none());
        } else {
            prop_assert!(whole_out.len() <= COMMAND_MAX_BYTES + 256);
            prop_assert!(whole_out.contains("HEAD_MARK") && whole_out.contains("TAIL_MARK"));
            for note in [whole_note, chunked_note] {
                let path = note.expect("spill note").strip_prefix("Full output: ").expect("prefix").to_owned();
                prop_assert_eq!(std::fs::read_to_string(path).expect("read spill"), content.as_str());
            }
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
        let file_reads = std::sync::Arc::new(crate::tools::FileReadTracker::default());
        let canonical = file_path.canonicalize().expect("canonical demo.rs");
        let meta = std::fs::metadata(&canonical).expect("demo.rs metadata");
        file_reads.record_metadata(app_core::workspace_key(&canonical), &meta);
        let exec = test_runtime().block_on(edit_execute(
            args,
            tmp.0.clone(),
            file_reads,
            tokio_util::sync::CancellationToken::new(),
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
    fn rewind_before_message_preserves_latest_settings_and_name(
        turns in 2usize..=5,
        rewind_to in 0usize..5,
        mid_turn in any::<bool>(),
        rename_after in any::<bool>(),
        reselect_after in any::<bool>(),
    ) {
        let rewind_idx = rewind_to % turns;
        let (tmp, store, sid, mut mgr) = new_test_session("rewind-meta", "p0", "m0");
        let (mut target_id, mut target_turn_id) = (String::new(), String::new());
        for t in 0..turns {
            let (tid, uid) = (format!("turn_{t}"), format!("u_{t}"));
            mgr.append_operation_started(tid.clone()).expect("start turn");
            mgr.append_message_with_id(&uid, Message::user(format!("msg {t}")), None, None).expect("user");
            mgr.append_message_with_id(&format!("a_{t}"), Message::assistant(format!("reply {t}"), String::new(), Vec::new(), None), None, None).expect("assistant");
            if mid_turn && t == rewind_idx {
                let mid_uid = format!("u_mid_{t}");
                mgr.append_message_with_id(&mid_uid, Message::user("steer"), None, None).expect("mid");
                (target_id, target_turn_id) = (format!("{mid_uid}:text:0"), tid.clone());
            } else if t == rewind_idx {
                (target_id, target_turn_id) = (format!("{uid}:text:0"), tid.clone());
            }
            if t == turns - 1 && reselect_after {
                mgr.append_metadata(SessionMetadata::ThreadSettings {
                    selection: ModelSelection { provider: "p_latest".into(), model: "m_latest".into(), reasoning: Some("high".into()) },
                }).expect("settings");
            }
            if t == turns - 1 && rename_after {
                mgr.append_metadata(SessionMetadata::ThreadName { name: "Renamed Title".into() }).expect("name");
            }
            mgr.append_record(LedgerRecord::OperationFinished {
                turn_id: tid,
                outcome: protocol::TurnStatus::Completed,
                error: None,
                user_stopped: false,
            }).expect("finish turn");
        }

        let input = crate::agent::UserInput::from_uploads(
            "replacement".into(), vec![], vec![], vec![],
            mgr.data().cwd(), &tmp.0,
        ).expect("build replacement");
        mgr.rewind_before_message(&target_id, "edit_turn".into(), &input).expect("rewind succeeds");
        let edited_id = mgr.data().entries().last().expect("replacement is saved").id().to_owned();
        drop(mgr);
        drop(store);
        let store = SessionStore::open(&tmp.0.join("home")).expect("reopen database");
        let mut mgr = store.open_session(&sid).expect("reopen session");
        let reloaded = mgr.data();
        let raw_target = target_id.strip_suffix(":text:0").unwrap_or(&target_id);
        prop_assert!(!reloaded.entries().iter().any(|e| e.id() == raw_target));
        if mid_turn {
            prop_assert!(
                reloaded.entries().iter().any(|e| matches!(
                    e,
                    SessionEntry::Record { record: LedgerRecord::OperationFinished { turn_id, outcome: protocol::TurnStatus::Completed, .. }, .. }
                        if turn_id == &target_turn_id
                )),
                "mid-turn rewind must cleanly close the preceding turn"
            );
        } else {
            prop_assert!(!reloaded.entries().iter().any(|e| e.id() == target_turn_id));
        }

        let latest_sel = reloaded.entries().iter().rev().find_map(|e| match e {
            SessionEntry::Metadata { metadata: SessionMetadata::ThreadSettings { selection }, .. } => Some(selection),
            _ => None,
        });
        prop_assert_eq!(latest_sel.map(|s| s.provider.as_str()), Some(if reselect_after { "p_latest" } else { "p0" }));

        let latest_name = reloaded.entries().iter().rev().find_map(|e| match e {
            SessionEntry::Metadata { metadata: SessionMetadata::ThreadName { name }, .. } => Some(name.as_str()),
            _ => None,
        });
        prop_assert_eq!(latest_name, rename_after.then_some("Renamed Title"));
        let branch = reloaded.branch_info(&edited_id).expect("persisted edited branch");
        prop_assert_eq!((branch.index, branch.total), (2, 2));
        prop_assert_eq!(&branch.sibling_entry_ids, &[raw_target, edited_id.as_str()]);
        prop_assert!(mgr.switch_branch(raw_target).expect("switch to original branch"));
        prop_assert_eq!(mgr.data().branch_info(raw_target).expect("original branch").index, 1);
        prop_assert!(!mgr.data().entries().iter().any(|e| e.id() == edited_id));
        let tail_id = format!("a_{}", turns - 1);
        prop_assert!(mgr.data().entries().iter().any(|e| e.id() == tail_id));
        prop_assert!(!mgr.switch_branch(raw_target).expect("select current branch"));
        let root = mgr.data().entries()[0].id().to_owned();
        prop_assert!(mgr.switch_branch(&root).expect("select newest leaf under shared root"));
        prop_assert!(mgr.data().entries().iter().any(|e| e.id() == edited_id));
    }

    #[test]
    fn session_store_branch_dag_and_reopen_invariants(ops in dag_ops_strategy()) {
        let (tmp, mut store, sid, mut mgr) = new_test_session("branch-dag", "p0", "m0");
        let home = tmp.0.join("home");
        let mut conn = rusqlite::Connection::open(home.join("singularity.db")).expect("open sqlite");
        mgr.append_message_with_id("seed_u", Message::user("seed"), None, None).expect("seed user");
        verify_persisted_dag(&conn, &sid, &mgr);

        for (idx, op) in ops.into_iter().enumerate() {
            let step = idx + 1;
            match op {
                DagOp::AppendUser(text) => {
                    mgr.append_message_with_id(&format!("u_{step}"), Message::user(text), None, None).expect("user");
                }
                DagOp::AppendAssistant(text) => {
                    mgr.append_message_with_id(
                        &format!("a_{step}"),
                        Message::assistant(text, String::new(), Vec::new(), None),
                        None,
                        None,
                    )
                    .expect("assistant");
                }
                DagOp::RewindUser { pick, text } => {
                    let users: Vec<String> = mgr
                        .data()
                        .entries()
                        .iter()
                        .filter(|e| matches!(e, SessionEntry::Message { message: Message::User { .. }, .. }))
                        .map(|e| e.id().to_owned())
                        .collect();
                    if let Some(target) = users.get(pick % users.len().max(1)) {
                        let input = crate::agent::UserInput::from_uploads(text, vec![], vec![], vec![], mgr.data().cwd(), &tmp.0).expect("input");
                        mgr.rewind_before_message(&format!("{target}:text:0"), format!("edit_{step}"), &input).expect("rewind");
                    }
                }
                DagOp::SwitchSibling { branch_pick, sibling_pick } => {
                    let branched: Vec<(String, Vec<String>)> = mgr
                        .data()
                        .entries()
                        .iter()
                        .filter_map(|e| mgr.data().branch_info(e.id()).map(|b| (e.id().to_owned(), b.sibling_entry_ids.clone())))
                        .collect();
                    if let Some((active_id, siblings)) = branched.get(branch_pick % branched.len().max(1)) {
                        let target = &siblings[sibling_pick % siblings.len()];
                        let switched = mgr.switch_branch(target).expect("switch_branch");
                        if target == active_id {
                            prop_assert!(mgr.data().entries().iter().any(|e| e.id() == active_id));
                        } else {
                            prop_assert!(switched && mgr.data().entries().iter().any(|e| e.id() == target));
                            prop_assert!(!mgr.data().entries().iter().any(|e| e.id() == active_id));
                        }
                    }
                }
                DagOp::ReopenStore => {
                    let (before_bytes, before_branches) = (serde_json::to_vec(mgr.data().entries()).expect("ser"), snapshot_branches(&mgr));
                    drop((mgr, store, conn));
                    store = SessionStore::open(&home).expect("reopen store");
                    mgr = store.open_session(&sid).expect("reopen session");
                    conn = rusqlite::Connection::open(home.join("singularity.db")).expect("reopen sqlite");
                    prop_assert_eq!(serde_json::to_vec(mgr.data().entries()).expect("ser"), before_bytes);
                    prop_assert_eq!(snapshot_branches(&mgr), before_branches);
                }
            }
            if let Some(leaf_id) = mgr.data().entries().last().map(|e| e.id().to_owned()) {
                prop_assert!(!mgr.switch_branch(&leaf_id).expect("switch_branch on active leaf"));
            }
            verify_persisted_dag(&conn, &sid, &mgr);
        }

        let (final_bytes, final_branches) = (serde_json::to_vec(mgr.data().entries()).expect("ser"), snapshot_branches(&mgr));
        drop((mgr, store, conn));
        let reopened = SessionStore::open(&home).expect("final reopen").open_session(&sid).expect("final open");
        prop_assert_eq!(serde_json::to_vec(reopened.data().entries()).expect("ser"), final_bytes);
        prop_assert_eq!(snapshot_branches(&reopened), final_branches);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn compaction_snapshots_survive_interleaved_records_and_ignore_plain_skill_text(
        noise_todo in prop::collection::vec(0u8..4, 0..=4),
        noise_skill in prop::collection::vec(0u8..4, 0..=4),
        skills in prop::collection::vec("[a-z]{3,8}", 1..=3),
        quoted in "[a-z]{3,8}",
    ) {
        let (_tmp, _store, _id, mut mgr) = new_test_session("snap-interleave", "p", "m");
        let push_noise = |mgr: &mut SessionManager, kinds: &[u8], tag: &str| {
            for (idx, kind) in kinds.iter().enumerate() {
                match kind {
                    0 => {
                        let task = protocol::BackgroundTask {
                            task_id: format!("{tag}_{idx}"),
                            command: "echo hi".into(),
                            description: "echo hi".into(),
                            output: String::new(),
                            model_output: protocol::CommandOutputSnapshot {
                                text: String::new(),
                                total_bytes: 0,
                                full_output: None,
                                file_error: None,
                                incomplete: false,
                            },
                            state: protocol::BackgroundTaskState::Running,
                        };
                        mgr.append_record(LedgerRecord::BackgroundTaskUpdated { task }).expect("bg record");
                    }
                    1 => {
                        mgr.append_operation_started(format!("turn_{tag}_{idx}")).expect("op started");
                    }
                    2 => {
                        mgr.append_metadata(SessionMetadata::ThreadName { name: format!("n_{tag}_{idx}") })
                            .expect("thread name");
                    }
                    _ => {
                        mgr.append_metadata(SessionMetadata::ThreadSettings {
                            selection: ModelSelection { provider: "p".into(), model: "m".into(), reasoning: None },
                        })
                        .expect("thread settings");
                    }
                }
            }
        };

        let quoted_name = format!("quoted_{quoted}");
        mgr.append_message_with_id(
            "u_plain",
            Message::user(format!("Please inspect:\n\n<skill>\nName: {quoted_name}\nPath: /fake/SKILL.md\n</skill>")),
            None,
            None,
        )
        .expect("u_plain");
        mgr.append_message_with_id(
            "u_mounted",
            Message::User {
                content: vec![
                    ContentBlock::text("use skill"),
                    ContentBlock::text("<skill>\nName: mounted_skill\nPath: /skills/mounted/SKILL.md\n</skill>"),
                ],
            },
            None,
            None,
        )
        .expect("u_mounted");

        mgr.append_message_with_id(
            "a_todo",
            Message::Assistant {
                content: vec![ContentBlock::ToolCall(ModelToolCall {
                    tool_call_id: "tc_todo".into(),
                    tool_name: "todo".into(),
                    arguments: json!({ "todos": [
                        { "content": "finished step", "status": "completed" },
                        { "content": "pending step", "status": "in_progress" }
                    ] }),
                    metadata: None,
                })],
                provider_metadata: None,
            },
            None,
            None,
        )
        .expect("a_todo");
        push_noise(&mut mgr, &noise_todo, "todo");
        mgr.append_message_with_id(
            "r_todo",
            Message::ToolResult {
                content: vec![ContentBlock::text("ok")],
                tool_call_id: "tc_todo".into(),
                is_error: false,
            },
            None,
            None,
        )
        .expect("r_todo");

        let skill_calls: Vec<ContentBlock> = skills
            .iter()
            .enumerate()
            .map(|(i, name)| {
                ContentBlock::ToolCall(ModelToolCall {
                    tool_call_id: format!("tc_sk_{i}"),
                    tool_name: "skill".into(),
                    arguments: json!({ "name": name }),
                    metadata: None,
                })
            })
            .collect();
        mgr.append_message_with_id(
            "a_skill",
            Message::Assistant { content: skill_calls, provider_metadata: None },
            None,
            None,
        )
        .expect("a_skill");
        push_noise(&mut mgr, &noise_skill, "skill");
        for (i, name) in skills.iter().enumerate() {
            mgr.append_message_with_id(
                &format!("r_sk_{i}"),
                Message::ToolResult {
                    content: vec![ContentBlock::text(format!(
                        "<skill>\nName: {name}\nPath: /skills/{name}/SKILL.md\n</skill>"
                    ))],
                    tool_call_id: format!("tc_sk_{i}"),
                    is_error: false,
                },
                None,
                None,
            )
            .expect("r_sk");
        }
        mgr.append_message_with_id("u_tail", Message::user("tail"), None, None).expect("u_tail");

        let active = resolve_context_entries(mgr.data());
        let split_idx = active.len() - 1;
        let todo_snap = unfinished_todo_snapshot(mgr.data(), &active, split_idx);
        prop_assert!(
            todo_snap.as_deref().is_some_and(|s| s.contains("- [in_progress] pending step")),
            "todo snapshot lost across interleaved records: {todo_snap:?}"
        );
        let skills_snap = activated_skills_snapshot(mgr.data(), &active, split_idx)
            .expect("activated skills snapshot");
        let quoted_token = format!("`{quoted_name}`");
        prop_assert!(skills_snap.contains("`mounted_skill`"));
        prop_assert!(!skills_snap.contains(&quoted_token));
        for name in &skills {
            prop_assert!(
                skills_snap.contains(&format!("`{name}`")),
                "skill {name} missing from snapshot: {skills_snap}"
            );
        }
    }

    #[test]
    fn search_cjk_bigram_and_fts_exact_parity_with_instr_oracle(
        session_docs in prop::collection::vec(
            prop::collection::vec(
                prop::collection::vec(
                    prop_oneof![
                        Just("量子"), Just("压缩"), Just("量子压"), Just("模型"), Just("测试"),
                        Just("，"), Just("。"), Just("a量"), Just("量b"), Just("Fn"), Just("code"),
                        Just(" "), Just("αβ"), Just("🚀🔥"),
                    ],
                    1..=6,
                ),
                1..=5,
            ),
            1..=4,
        ),
        delete_last in any::<bool>(),
        rewind_first in any::<bool>(),
    ) {
        let tmp = TempDir::new("search-cjk");
        let home = tmp.0.join("home");
        let ws = tmp.0.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let store = SessionStore::open(&home).expect("open store");
        let ws_info = store.add_workspace(&ws).expect("add ws");
        let sel = ModelSelection { provider: "p".into(), model: "m".into(), reasoning: None };

        let mut session_ids = Vec::new();
        for (s_idx, docs) in session_docs.iter().enumerate() {
            let sid = uuid::Uuid::now_v7();
            let mut mgr = store
                .create(std::path::Path::new(&ws_info.root), sid, sel.clone(), Vec::new())
                .expect("create");
            for (m_idx, pieces) in docs.iter().enumerate() {
                let text = pieces.join("");
                let msg = if m_idx % 2 == 0 {
                    Message::user(text)
                } else {
                    Message::assistant(text, String::new(), Vec::new(), None)
                };
                mgr.append_message_with_id(&format!("s{s_idx}_m{m_idx}"), msg, None, None).expect("append");
            }
            if rewind_first && s_idx == 0 {
                let input = crate::agent::UserInput::from_uploads(
                    "改写后的量子压缩测试".into(),
                    vec![],
                    vec![],
                    vec![],
                    mgr.data().cwd(),
                    &home,
                )
                .expect("input");
                mgr.rewind_before_message("s0_m0:text:0", "rw_0".into(), &input).expect("rewind");
            }
            session_ids.push(sid.to_string());
        }
        if delete_last && session_ids.len() > 1 {
            let removed = session_ids.pop().expect("last session");
            store.delete(&removed).expect("delete session");
        }

        let conn = rusqlite::Connection::open(home.join("singularity.db")).expect("oracle conn");
        let queries = [
            "量", "量子", "压缩", "量子压", "，量", "αβ", "🚀🔥", "a量", "量b", "fn", "Fn", "code", "a量子",
            "不存在词",
        ];
        for query in queries {
            let actual: Vec<(String, String)> = store
                .search(query, None)
                .expect("search")
                .into_iter()
                .map(|hit| (hit.session_id, hit.entry_id))
                .collect();
            let folded: String = query.trim().chars().flat_map(char::to_lowercase).collect();
            let mut stmt = conn
                .prepare(
                    "WITH hits AS MATERIALIZED (
                        SELECT s.id, s.updated_at, max(d.rowid) AS seq
                        FROM search_docs d JOIN sessions s ON s.id = d.session_id
                        JOIN workspaces w ON w.root_key = s.root_key
                        WHERE instr(d.content_folded, ?1) > 0
                        GROUP BY s.id ORDER BY s.updated_at DESC, s.id LIMIT 50
                     )
                     SELECT hits.id, d.entry_id
                     FROM hits JOIN search_docs d ON d.rowid = hits.seq
                     ORDER BY hits.updated_at DESC, hits.id",
                )
                .expect("oracle sql");
            let expected: Vec<(String, String)> = stmt
                .query_map([&folded], |row| Ok((row.get(0)?, row.get(1)?)))
                .expect("oracle run")
                .collect::<rusqlite::Result<_>>()
                .expect("oracle collect");
            prop_assert_eq!(actual, expected, "mismatch for query {:?}", query);
        }
    }
}

#[test]
fn compaction_hardening_split_budget_clearing_and_todo_snapshot() {
    let (_t0, _s0, _id0, mut m0) = new_test_session("split-boundary", "p", "m");
    m0.append_message_with_id("u1", Message::user("first"), None, None).expect("u1");
    m0.append_message_with_id("u2", Message::user("second"), None, None).expect("u2");
    assert_eq!(
        select_compactable_split(
            &resolve_context_entries(m0.data()),
            m0.data(),
            100_000,
            ("p", "m"),
            &HashSet::new()
        ),
        None
    );

    let (_t0b, _s0b, _id0b, mut m0b) = new_test_session("split-giant-first", "p", "m");
    m0b.append_message_with_id("u1", Message::user("a".repeat(30_000)), None, None)
        .expect("u1");
    m0b.append_message_with_id("u2", Message::user("b".repeat(3_000)), None, None)
        .expect("u2");
    assert_eq!(
        select_compactable_split(
            &resolve_context_entries(m0b.data()),
            m0b.data(),
            5_000,
            ("p", "m"),
            &HashSet::new()
        ),
        Some((1, "u2".into()))
    );

    let big_model = ModelConfigurationSnapshot {
        max_context_tokens: 200_000,
        max_output_tokens: 64_000,
    };
    assert_eq!(min_compaction_output_tokens(big_model), 8192);
    let budget = u64::from(output_budget_tokens(big_model, 140_000));
    assert!(140_000 + budget < 200_000 && budget > 0);
    assert_eq!(output_budget_tokens(big_model, 200_000 - 20), 0);

    let (_t1, _s1, _id1, mut mgr) = new_test_session("clear-and-todo", "p", "m");
    let big = "x".repeat(3000);
    let call_msg = |id: &str, name: &str, args: serde_json::Value| Message::Assistant {
        content: vec![ContentBlock::ToolCall(ModelToolCall {
            tool_call_id: id.into(),
            tool_name: name.into(),
            arguments: args,
            metadata: None,
        })],
        provider_metadata: None,
    };
    let res_msg = |id: &str, text: String| Message::ToolResult {
        content: vec![ContentBlock::text(text)],
        tool_call_id: id.into(),
        is_error: false,
    };
    let mut push = |id: &str, msg: Message| mgr.append_message_with_id(id, msg, None, None).expect(id);
    let notif = |text: String| Message::Notification { content: vec![ContentBlock::text(text)] };
    push("a0", call_msg("c_img", "web_fetch", json!({ "url": "https://example.com" })));
    push("r_img", res_msg("c_img", format!("{big}\nFull output: /tmp/img.txt")));
    let (bg_id, run_id) = (uuid::Uuid::now_v7().to_string(), uuid::Uuid::now_v7().to_string());
    push(
        "bg0",
        notif(format!(
            "<background-task>\nCommand: cat <<'EOF'\nTask status: running\nEOF\nTask {bg_id}: exited (code 1)\n{big}\nFull output: /tmp/bg.txt\n</background-task>"
        )),
    );
    push("a_run", call_msg("c_run", "bash", json!({ "command": "cargo test" })));
    push(
        "r_run",
        res_msg("c_run", format!("Task {run_id}: running\n{big}\nFull output: /tmp/run.log")),
    );
    for i in 0..5 {
        let keep_id = uuid::Uuid::now_v7();
        push(
            &format!("bg_keep_{i}"),
            notif(format!(
                "<background-task>\nCommand: echo {i}\nTask {keep_id}: exited (code 0)\n{big}\n</background-task>"
            )),
        );
    }
    let active = resolve_context_entries(mgr.data());
    let ids = select_pressure_clearable_entry_ids(&active, &HashSet::new());
    assert_eq!(ids, vec!["r_img".to_string(), "bg0".to_string(), "r_run".to_string()]);
    let cleared: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let projected = project_messages(&active, &cleared);
    assert!(projected[1].content_text().contains("Full output: /tmp/img.txt"));
    let cleared_bg = projected[2].content_text();
    assert!(
        cleared_bg.contains("Task status: running")
            && cleared_bg.contains(&format!("Task {bg_id}: exited (code 1)"))
            && cleared_bg.contains("Old background task output cleared")
            && cleared_bg.contains("Full output: /tmp/bg.txt")
            && cleared_bg.ends_with("</background-task>")
            && !cleared_bg.contains(&big)
    );
    let cleared_run = projected[4].content_text();
    assert!(
        cleared_run.starts_with(&format!("Task {run_id}: running\n"))
            && cleared_run.contains("Full output: /tmp/run.log")
            && !cleared_run.contains("exit 0")
            && !cleared_run.contains(&big)
    );

    let (_t2, _s2, _id2, mut m2) = new_test_session("todo-snap", "p", "m");
    m2.append_message_with_id("a_1", call_msg("tc_1", "todo", json!({ "todos": [{ "content": "done", "status": "completed" }, { "content": "active", "status": "in_progress" }, { "content": "next", "status": "pending" }] })), None, None).expect("a_1");
    m2.append_message_with_id("r_1", res_msg("tc_1", "ok".into()), None, None).expect("r_1");
    m2.append_message_with_id("u_tail", Message::user("continue"), None, None)
        .expect("u_tail");
    let snap =
        unfinished_todo_snapshot(m2.data(), &resolve_context_entries(m2.data()), 2).expect("todo snapshot");
    assert!(snap.contains("## Active Todo Snapshot") && snap.contains("- [in_progress] active"));
    m2.append_compaction_with_id(
        "cp1",
        CompactionEntry {
            summary: "s".into(),
            first_kept_entry_id: Some("u_tail".into()),
        },
    )
    .expect("cp1");
    let snap2 = unfinished_todo_snapshot(m2.data(), &resolve_context_entries(m2.data()), 1)
        .expect("multi-compaction todo snapshot");
    assert!(snap2.contains("- [in_progress] active"));

    m2.append_message_with_id(
        "a_2",
        call_msg("tc_2", "todo", json!({ "todos": [{ "content": "done", "status": "completed" }] })),
        None,
        None,
    )
    .expect("a_2");
    m2.append_message_with_id("r_2", res_msg("tc_2", "ok".into()), None, None).expect("r_2");
    let a3 = resolve_context_entries(m2.data());
    assert!(
        unfinished_todo_snapshot(m2.data(), &a3, 1).is_none()
            && unfinished_todo_snapshot(m2.data(), &a3, a3.len()).is_none()
    );
}
