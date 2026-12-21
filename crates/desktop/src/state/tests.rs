use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use protocol::{
    ContextGroup, HistoryItem, HistoryMessageRole, ImageUpload, RpcError, SessionFailure, SessionOperation,
    SessionPhase, SkillReference, StreamEnvelope, StreamEvent, ThreadTurn, ToolResult, ToolStatus,
    TurnErrorDetail, TurnEvent, TurnEventEnvelope, TurnStatus,
};
use rune::Waker;
use serde_json::json;

use crate::bridge::{
    Bridge, BridgeQueue, STREAM_CONTROL_RESERVE, STREAM_QUEUE_CAPACITY, ShutdownStage, run_shutdown_sequence,
};
use crate::state::annotations::{DraftAnnotation, capture_text_annotation};
use crate::state::drafts::{
    Draft, DraftStore, DraftWrite, InputTriggerKind, SkillTextSegment, decode_data_url, encode_data_url,
    filter_file_candidates, filter_skill_candidates, input_trigger, tokenize_skill_message,
};
use crate::state::fixture::{self, FIXTURE_SESSION_ID};
use crate::state::todos::{TodoProgress, latest_todos, todo_progress, todo_summary};
use crate::state::{
    AppStore, TimelineItem, build_timeline, summarize_activity, timeline::plain_command_output,
};

#[test]
fn stream_delta_coalesces_and_bootstrap_error_freezes_stream() {
    let mut store = AppStore::new(false, 1280.0);
    store.load_offline_fixture(Instant::now());
    let start_rev = store.sync.revision;

    assert!(store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 1,
        event: StreamEvent::TurnEvent {
            session_id: FIXTURE_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("turn-2".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TurnStarted {
                    started_at: "2026-12-20T09:00:00Z".into()
                },
            }),
        },
    }));
    store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 2,
        event: StreamEvent::TurnEvent {
            session_id: FIXTURE_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("turn-2".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "a2".into(),
                    thinking: false,
                    delta: "你好".into(),
                },
            }),
        },
    });
    store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 3,
        event: StreamEvent::TurnEvent {
            session_id: FIXTURE_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("turn-2".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "a2".into(),
                    thinking: false,
                    delta: "，世界".into(),
                },
            }),
        },
    });
    assert!(store.flush_pending_delta());
    let text = store
        .sync
        .session
        .as_ref()
        .and_then(|s| s.facts.last())
        .and_then(|t| t.items.last())
        .and_then(|item| match item {
            HistoryItem::Message { text, .. } => Some(text.as_str()),
            _ => None,
        });
    assert_eq!(text, Some("你好，世界"));

    store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 4,
        event: StreamEvent::AppReadFailed { error: RpcError::new("disk read failed") },
    });
    assert!(store.bootstrap_load.is_error());
    let rev_before_freeze = store.sync.revision;
    assert!(!store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 10,
        event: StreamEvent::TurnEvent {
            session_id: FIXTURE_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("turn-2".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "a2".into(),
                    thinking: false,
                    delta: "SHOULD_NOT_APPLY".into(),
                },
            }),
        },
    }));
    assert_eq!(store.sync.revision, rev_before_freeze);
}

#[test]
fn draft_serialization_debounce_and_clear_if_unchanged() {
    let now = Instant::now();
    let mut store = DraftStore::default();
    let img = ImageUpload {
        name: "a.png".into(),
        data_url: encode_data_url("image/png", b"hello-png"),
    };
    let (mime, bytes) = decode_data_url(&img.data_url).expect("decode data url");
    assert_eq!(mime, "image/png");
    assert_eq!(bytes, b"hello-png");

    let draft = Draft {
        text: "修复渲染".into(),
        images: vec![img],
        files: vec!["src/main.rs".into()],
        annotations: vec![DraftAnnotation::new("m1", "正文", "批注", 0, 2, "", "")],
    };
    let parsed = Draft::from_json(&draft.to_json()).expect("parse draft");
    assert_eq!(parsed, draft);

    store.set("s1", draft.clone(), now);
    assert!(store.has_pending_save("s1"));
    assert!(store.take_due(now + Duration::from_millis(249)).is_empty());
    let due = store.take_due(now + Duration::from_millis(250));
    assert_eq!(due.len(), 1);
    assert!(matches!(due[0], DraftWrite::Save { .. }));

    let mut modified = draft.clone();
    modified.text = "新草稿".into();
    store.set("s1", modified, now);
    let write = store.clear_if_unchanged("s1", &draft, now);
    assert!(matches!(write, Some(DraftWrite::Save { .. })));
    assert_eq!(store.get("s1").text, "新草稿");
    assert!(store.get("s1").annotations.is_empty());
}

#[test]
fn timeline_grouping_ansi_strip_and_todo_progress() {
    let turn = ThreadTurn {
        started_at: "2026-12-20T08:00:00Z".into(),
        finished_at: Some("2026-12-20T08:00:10Z".into()),
        turn_id: "t1".into(),
        status: TurnStatus::Completed,
        error: None,
        stats: None,
        items: vec![
            HistoryItem::Message {
                id: "u1".into(),
                status: TurnStatus::Completed,
                role: HistoryMessageRole::User,
                text: "check".into(),
                branch: None,
                at: None,
                stats: None,
                images: Vec::new(),
                files: Vec::new(),
                annotations: Vec::new(),
                skills: Vec::new(),
            },
            HistoryItem::Thinking {
                id: "th1".into(),
                status: TurnStatus::Completed,
                text: "step 1".into(),
            },
            HistoryItem::Thinking {
                id: "th2".into(),
                status: TurnStatus::Completed,
                text: "step 2".into(),
            },
            HistoryItem::Tool {
                id: "todo1".into(),
                status: ToolStatus::Completed,
                name: protocol::BuiltinToolName::Todo.as_str().into(),
                args: json!({
                    "todos": [
                        { "content": "A", "status": "completed" },
                        { "content": "B", "status": "in_progress" },
                        { "content": "C", "status": "pending" }
                    ]
                }),
                result: Some(ToolResult {
                    output: "ok".into(),
                    background_task_id: None,
                    images: Vec::new(),
                    read_source: None,
                    file_created: None,
                    diff_stats: None,
                    is_error: false,
                    duration_ms: Some(1),
                }),
            },
            HistoryItem::Tool {
                id: "b1".into(),
                status: ToolStatus::Completed,
                name: protocol::BuiltinToolName::Bash.as_str().into(),
                args: json!({ "command": "echo hi" }),
                result: Some(ToolResult {
                    output: "\x1b[32mgreen\x1b[0m plain".into(),
                    background_task_id: None,
                    images: Vec::new(),
                    read_source: None,
                    file_created: None,
                    diff_stats: None,
                    is_error: false,
                    duration_ms: Some(5),
                }),
            },
        ],
    };
    let todos = latest_todos(std::slice::from_ref(&turn));
    assert_eq!(todo_progress(&todos), TodoProgress { done: 1, total: 3 });
    assert_eq!(todo_summary(&todos), "1/3 · B");
    assert_eq!(plain_command_output("\x1b[31merr\x1b[0m ok"), "err ok");

    let rows = build_timeline(&[turn], None);
    assert_eq!(rows.len(), 2);
    match &rows[1].item {
        TimelineItem::ActivityGroup { rows: act } => {
            let summary = summarize_activity(act, &[]);
            assert_eq!(summary.step_count, 3);
            assert_eq!(summary.label, "已运行命令");
        }
        _ => panic!("expected ActivityGroup"),
    }
}

#[test]
fn skill_and_file_input_candidate_filtering_and_tokenizer() {
    let catalog = fixture::offline_skills();
    let skill_hits = filter_skill_candidates(&catalog, "rust");
    assert_eq!(skill_hits.len(), 1);
    assert_eq!(skill_hits[0].name, "rust-conventions");

    let files = vec![
        "crates/desktop/src/bridge.rs".into(),
        "crates/desktop/src/state/mod.rs".into(),
        "README.md".into(),
    ];
    let file_hits = filter_file_candidates(&files, "bridge");
    assert_eq!(file_hits, vec!["crates/desktop/src/bridge.rs"]);

    let trigger_skill = input_trigger("请运行 /rust", "请运行 /rust".len()).unwrap();
    assert_eq!(trigger_skill.kind, InputTriggerKind::Skill);
    assert_eq!(trigger_skill.query, "rust");

    let trigger_file = input_trigger("看下 @state/m", "看下 @state/m".len()).unwrap();
    assert_eq!(trigger_file.kind, InputTriggerKind::File);
    assert_eq!(trigger_file.query, "state/m");

    let skills = vec![SkillReference {
        name: "wf-qa".into(),
        path: ".agents/skills/wf-qa/SKILL.md".into(),
    }];
    let segs = tokenize_skill_message("运行 /wf-qa 和 `/wf-qa`", &skills);
    assert!(segs.iter().any(|s| matches!(s, SkillTextSegment::Skill { text, .. } if text == "/wf-qa")));
    assert!(
        segs.iter()
            .any(|s| matches!(s, SkillTextSegment::Text { text, .. } if text.contains("`/wf-qa`")))
    );
}

#[test]
fn mcp_context_preview_keeps_zero_tokens_and_session_settled_fails_running_turn() {
    let mut store = AppStore::new(false, 1280.0);
    store.load_offline_fixture(Instant::now());
    let mcp_tokens: u64 = store
        .active_context_modules()
        .iter()
        .filter(|m| m.group == ContextGroup::Mcp)
        .map(|m| m.tokens)
        .sum();
    assert_eq!(mcp_tokens, 0);

    let rev = store.sync.revision;
    store.apply_stream_frame(StreamEnvelope {
        revision: rev + 1,
        event: StreamEvent::TurnEvent {
            session_id: FIXTURE_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("turn-fail".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TurnStarted {
                    started_at: "2026-12-20T09:00:00Z".into(),
                },
            }),
        },
    });
    let session = store.sync.session.as_ref().unwrap();
    let mut settled_runtime = session.runtime.clone();
    settled_runtime.phase = SessionPhase::Idle;
    settled_runtime.failure = Some(SessionFailure {
        source: SessionOperation::Turn,
        error: TurnErrorDetail { message: "timeout".into(), item_id: None },
    });
    let summary = session.summary.clone();
    store.apply_stream_frame(StreamEnvelope {
        revision: rev + 2,
        event: StreamEvent::SessionSettled {
            session_id: FIXTURE_SESSION_ID.into(),
            payload: settled_runtime,
            summary,
        },
    });
    assert_eq!(store.sync.session.as_ref().unwrap().facts.last().unwrap().status, TurnStatus::Failed);
}

#[test]
fn annotation_add_edit_resolve_and_remove_through_store() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    store.load_offline_fixture(now);
    let ann = capture_text_annotation("a1", "第一句 中文批注 第二句", 4, 8).expect("capture annotation");
    let id = ann.id.clone();
    store.add_annotation(ann, now);
    assert_eq!(store.active_annotations().len(), 1);
    store.update_annotation(&id, "请细化".into(), now);
    assert_eq!(store.active_annotations()[0].comment, "请细化");
    store.set_annotation_resolved(&id, true, now);
    assert!(store.active_annotations()[0].resolved);
    store.remove_annotation(&id, now);
    assert!(store.active_annotations().is_empty());
}

#[test]
fn offline_bridge_shuts_down_in_strict_order() {
    let bridge = Bridge::offline(None);
    assert!(bridge.is_offline());
    assert_eq!(bridge.shutdown_stage(), ShutdownStage::Running);
    bridge.shutdown();
    assert_eq!(bridge.shutdown_stage(), ShutdownStage::Done);
    bridge.shutdown();
    assert_eq!(bridge.shutdown_stage(), ShutdownStage::Done);

    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (o1, o2, o3) = (Arc::clone(&observed), Arc::clone(&observed), Arc::clone(&observed));
    let stages = run_shutdown_sequence(
        move || o1.lock().unwrap().push("stop"),
        move || o2.lock().unwrap().push("server"),
        move || o3.lock().unwrap().push("pump"),
    );
    assert_eq!(*observed.lock().unwrap(), vec!["stop", "server", "pump"]);
    assert_eq!(
        stages,
        vec![
            ShutdownStage::StopAccepting,
            ShutdownStage::ServerShutdown,
            ShutdownStage::DrainPump,
            ShutdownStage::Done,
        ]
    );
}

#[test]
fn stream_queue_reserves_control_slots_and_wakes_outside_lock() {
    let wakes = Arc::new(AtomicU64::new(0));
    let wakes_ref = Arc::clone(&wakes);
    let waker: Waker = Arc::new(move || {
        wakes_ref.fetch_add(1, Ordering::Relaxed);
    });
    let queue = BridgeQueue::new(Some(waker));
    let telemetry_limit = STREAM_QUEUE_CAPACITY - STREAM_CONTROL_RESERVE;

    let delta = |rev| StreamEnvelope {
        revision: rev,
        event: StreamEvent::TurnEvent {
            session_id: "s1".into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t1".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "a1".into(),
                    thinking: false,
                    delta: "x".into(),
                },
            }),
        },
    };
    for rev in 1..=telemetry_limit as u64 {
        assert!(queue.push_stream(delta(rev)));
    }
    assert!(!queue.push_stream(delta(telemetry_limit as u64 + 1)));
    assert!(queue.push_stream(StreamEnvelope {
        revision: telemetry_limit as u64 + 2,
        event: StreamEvent::Ready,
    }));
    assert_eq!(queue.dropped_counts(), (1, 0));
    assert!(wakes.load(Ordering::Relaxed) > telemetry_limit as u64);
    assert_eq!(queue.drain().len(), telemetry_limit + 1);
    assert!(queue.drain().is_empty());
}
