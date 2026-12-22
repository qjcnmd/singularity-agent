use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use protocol::{
    AppBootstrap, ContextGroup, ContextModule, HistoryItem, HistoryMessageRole, ImageUpload, ModelSelection,
    RedactedModelCatalog, RedactedWebSearchConfig, RpcError, SessionFailure, SessionOperation, SessionPhase,
    SessionReadResult, SessionRuntime, SessionStatus, SkillCatalog, SkillMetadata, SkillReference,
    StreamEnvelope, StreamEvent, ThreadHistory, ThreadSummary, ThreadTurn, ToolResult, ToolStatus,
    TurnErrorDetail, TurnEvent, TurnEventEnvelope, TurnStatus, Workspace,
};
use rune::Waker;
use serde_json::json;

use crate::bridge::{BridgeEvent, BridgeQueue, STREAM_CONTROL_RESERVE, STREAM_QUEUE_CAPACITY};
use crate::state::annotations::{DraftAnnotation, capture_text_annotation};
use crate::state::drafts::{
    Draft, DraftStore, DraftWrite, InputTriggerKind, SkillTextSegment, decode_data_url, encode_data_url,
    filter_file_candidates, filter_skill_candidates, input_trigger, tokenize_skill_message,
};
use crate::state::prefs::ViewportAnchor;
use crate::state::sync::{LiveSessionState, accept_session_read};
use crate::state::todos::{TodoProgress, latest_todos, todo_progress, todo_summary};
use crate::state::workspace::workspace_key;
use crate::state::{
    AppStore, LoadStatus, TimelineItem, build_timeline, origin_session, summarize_activity,
    timeline::plain_command_output,
};

const TEST_WORKSPACE_ROOT: &str = "C:/demo/singularity";
const TEST_SESSION_ID: &str = "test-session-1";

fn test_summary() -> ThreadSummary {
    ThreadSummary {
        thread_id: TEST_SESSION_ID.into(),
        cwd: TEST_WORKSPACE_ROOT.into(),
        created_at: "2026-12-20T08:00:00Z".into(),
        updated_at: "2026-12-20T08:30:00Z".into(),
        title: Some("测试会话".into()),
        status: Some(TurnStatus::Completed),
    }
}

fn test_bootstrap() -> AppBootstrap {
    let ws_key = workspace_key(TEST_WORKSPACE_ROOT);
    AppBootstrap {
        drafts: Some(BTreeMap::new()),
        ui_prefs: Some(json!({
            "selectedWorkspaceRoot": ws_key,
            "selectedSessionId": TEST_SESSION_ID
        })),
        user_home: None,
        session_states: BTreeMap::from([(
            TEST_SESSION_ID.into(),
            SessionStatus { phase: SessionPhase::Idle, failure: None },
        )]),
        revision: 1,
        workspaces: vec![Workspace { root: TEST_WORKSPACE_ROOT.into() }],
        sessions_by_workspace: BTreeMap::from([(ws_key, vec![test_summary()])]),
        model_catalog: RedactedModelCatalog {
            error: None,
            default_selection: None,
            providers: Vec::new(),
            web_search: RedactedWebSearchConfig {
                base_url: String::new(),
                credential_configured: false,
            },
        },
    }
}

fn test_session_read() -> SessionReadResult {
    SessionReadResult {
        revision: 1,
        history: ThreadHistory {
            summary: test_summary(),
            turns: Vec::new(),
        },
        runtime: SessionRuntime {
            phase: SessionPhase::Idle,
            failure: None,
            selection: ModelSelection {
                provider: "demo".into(),
                model: "m1".into(),
                reasoning: None,
            },
            context_usage: None,
            model_usage: None,
            pending_question: None,
            pending_messages: Vec::new(),
        },
        context: Some(vec![ContextModule {
            id: "mcp:demo".into(),
            label: "demo".into(),
            group: ContextGroup::Mcp,
            tokens: 0,
            locked: false,
            enabled: true,
            detail: String::new(),
        }]),
        background_tasks: Vec::new(),
    }
}

fn seed_test_store(store: &mut AppStore) {
    store.apply_bootstrap_result(test_bootstrap());
    store.apply_session_read_ok(test_session_read());
    store.bootstrap_load = LoadStatus::Idle;
    store.session_load = LoadStatus::Idle;
}

#[test]
fn stream_delta_coalesces_and_bootstrap_error_freezes_stream() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let start_rev = store.sync.revision;

    assert!(store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 1,
        event: StreamEvent::TurnEvent {
            session_id: TEST_SESSION_ID.into(),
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
            session_id: TEST_SESSION_ID.into(),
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
            session_id: TEST_SESSION_ID.into(),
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
            session_id: TEST_SESSION_ID.into(),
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
    let catalog = SkillCatalog {
        skills: vec![
            SkillMetadata {
                name: "rust-conventions".into(),
                description: "Rust style rules".into(),
                path: ".agents/skills/rust-conventions/SKILL.md".into(),
                user_invocable: true,
                disable_model_invocation: false,
            },
            SkillMetadata {
                name: "wf-qa".into(),
                description: "QA checklist".into(),
                path: ".agents/skills/wf-qa/SKILL.md".into(),
                user_invocable: true,
                disable_model_invocation: false,
            },
        ],
        diagnostics: Vec::new(),
    };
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
    seed_test_store(&mut store);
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
            session_id: TEST_SESSION_ID.into(),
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
            session_id: TEST_SESSION_ID.into(),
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
    seed_test_store(&mut store);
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
fn failed_submit_restores_draft_per_origin_and_advances_restore_seq() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);

    let draft_a = Draft { text: "msg A".into(), ..Draft::default() };
    let draft_b = Draft { text: "msg B".into(), ..Draft::default() };
    let origin_a = origin_session(Some("s-a"));
    let origin_b = origin_session(Some("s-b"));

    // Simulate concurrent in-flight submits for two sessions (P1 #2).
    store.in_flight_submits.insert(origin_a, ("s-a".into(), draft_a));
    store.in_flight_submits.insert(origin_b.clone(), ("s-b".into(), draft_b));

    // Session A succeeds: must NOT clear Session B's in-flight slot.
    store.apply_bridge_event(
        BridgeEvent::SessionSubmitted {
            session_id: Some("s-a".into()),
            result: Ok(()),
        },
        None,
        now,
    );
    assert!(store.in_flight_submits.contains_key(&origin_b));

    // Session B fails: restores B's draft and bumps restore_draft_seq (P1 #1).
    let seq_before = store.restore_draft_seq;
    store.apply_bridge_event(
        BridgeEvent::SessionSubmitted {
            session_id: Some("s-b".into()),
            result: Err(RpcError::new("network error")),
        },
        None,
        now,
    );
    assert_eq!(store.drafts.get("s-b").text, "msg B");
    assert_eq!(store.restore_draft_seq, seq_before + 1);

    // Syncing composer restores empty input when restore_draft_seq advances (P1 #1).
    let mut app = crate::ui::DesktopApp::new();
    seed_test_store(&mut app.store);
    app.last_draft_key = app.store.draft_key().map(str::to_owned);
    app.composer.input = rune::TextEdit::new("");
    let origin_cur = origin_session(app.store.active_session_id());
    let key_cur = app.store.draft_key().unwrap().to_owned();
    app.store.in_flight_submits.insert(
        origin_cur,
        (
            key_cur,
            Draft {
                text: "restored prompt".into(),
                ..Draft::default()
            },
        ),
    );
    app.store.apply_bridge_event(
        BridgeEvent::SessionSubmitted {
            session_id: app.store.active_session_id().map(str::to_owned),
            result: Err(RpcError::new("boom")),
        },
        None,
        now,
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert_eq!(app.composer.input.text, "restored prompt");
}

#[test]
fn pruned_bootstrap_clears_latest_read_id_and_unblocks_stream() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    store.latest_read_id = Some(42);

    // Bootstrap arrives with empty workspaces, pruning selected_session_id (P1 #3).
    let mut empty_boot = test_bootstrap();
    empty_boot.revision += 5;
    empty_boot.workspaces.clear();
    empty_boot.sessions_by_workspace.clear();
    store.apply_bridge_event(BridgeEvent::Bootstrap { result: Ok(empty_boot) }, None, now);
    assert_eq!(store.latest_read_id, None);
    assert_eq!(store.active_session_id(), None);

    // Stream frames must not remain frozen behind a leaked latest_read_id.
    let next_rev = store.sync.revision + 1;
    assert!(store.apply_stream_frame(StreamEnvelope {
        revision: next_rev,
        event: StreamEvent::AppChanged { payload: test_bootstrap() },
    }));
    assert_eq!(store.sync.revision, next_rev);
}

#[test]
fn accept_session_read_never_regresses_live_sessions_when_session_is_none() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let read = test_session_read();
    let sid = read.history.summary.thread_id.clone();

    // Simulate select_session clearing state.session while live_sessions already has a newer revision (P1 #4).
    store.sync.session = None;
    store.sync.live_sessions.insert(
        sid.clone(),
        LiveSessionState {
            phase: SessionPhase::Running,
            failure: None,
            background_tasks: Vec::new(),
            revision: read.revision + 10,
        },
    );
    assert!(accept_session_read(&mut store.sync, read.clone()));
    assert!(store.sync.session.is_some());
    let live = store.sync.live_sessions.get(&sid).expect("live session");
    assert_eq!(live.revision, read.revision + 10);
    assert_eq!(live.phase, SessionPhase::Running);
}

#[test]
fn workspace_removed_cleans_collapsed_and_drafts_even_after_app_changed() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let ws_key = workspace_key(TEST_WORKSPACE_ROOT);
    store.prefs.sidebar_view.collapsed.push(ws_key.clone());
    store.drafts.set(TEST_SESSION_ID, Draft { text: "wip".into(), ..Draft::default() }, now);
    store.prefs.viewport_anchors.insert(
        TEST_SESSION_ID.into(),
        ViewportAnchor::Anchored {
            anchor_item_id: crate::state::prefs::SCROLL_ANCHOR_ID.into(),
            offset: 120.0,
        },
    );

    // AppChanged drops the workspace BEFORE WorkspaceRemoved arrives (P1 #9).
    let mut next_boot = test_bootstrap();
    next_boot.revision += 2;
    next_boot.workspaces.clear();
    next_boot.sessions_by_workspace.clear();
    assert!(store.apply_stream_frame(StreamEnvelope {
        revision: next_boot.revision,
        event: StreamEvent::AppChanged { payload: next_boot },
    }));

    store.apply_bridge_event(
        BridgeEvent::WorkspaceRemoved {
            root: TEST_WORKSPACE_ROOT.into(),
            result: Ok(()),
        },
        None,
        now,
    );
    assert!(!store.prefs.sidebar_view.collapsed.contains(&ws_key));
    assert!(!store.drafts.get(TEST_SESSION_ID).is_non_empty());
    assert!(!store.prefs.viewport_anchors.contains_key(TEST_SESSION_ID));
}

#[test]
fn active_timeline_matches_build_timeline_and_updates_revision() {
    let mut store = AppStore::new(false, 1280.0);
    assert!(store.active_timeline().is_empty());

    seed_test_store(&mut store);
    let rev_loaded = store.timeline_revision();
    assert!(rev_loaded > 0);
    let session = store.sync.session.as_ref().unwrap();
    assert_eq!(store.active_timeline(), build_timeline(&session.facts, Some(&session.runtime)).as_slice());

    // Stream delta updates cached timeline and bumps revision.
    let start_rev = store.sync.revision;
    store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 1,
        event: StreamEvent::TurnEvent {
            session_id: TEST_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t-cache".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TurnStarted {
                    started_at: "2026-12-20T09:00:00Z".into(),
                },
            }),
        },
    });
    assert!(store.timeline_revision() > rev_loaded);
    let session = store.sync.session.as_ref().unwrap();
    assert_eq!(store.active_timeline(), build_timeline(&session.facts, Some(&session.runtime)).as_slice());

    // Switching to new task clears cached timeline.
    store.new_task(Some(TEST_WORKSPACE_ROOT.into()), None);
    assert!(store.active_timeline().is_empty());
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

struct TempQaDir(std::path::PathBuf);

impl TempQaDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-desktop-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }
}

impl Drop for TempQaDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn poll_bridge_until(
    app: &mut crate::ui::DesktopApp,
    timeout: std::time::Duration,
    mut predicate: impl FnMut(&crate::ui::DesktopApp, &[BridgeEvent]) -> bool,
) -> Vec<BridgeEvent> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        let batch = app.bridge.as_ref().expect("bridge").poll();
        let now = Instant::now();
        for ev in &batch {
            // Apply events through the real store & dispatch sync path.
            app.store.apply_bridge_event(
                match ev {
                    BridgeEvent::Stream(f) => BridgeEvent::Stream(f.clone()),
                    _ => break,
                },
                app.bridge.as_ref(),
                now,
            );
        }
        // Actually drain via real poll path when predicate inspects batch directly.
        if !batch.is_empty() {
            seen.extend(batch);
            if predicate(app, &seen) {
                return seen;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    seen
}

fn drive_bridge_until(
    app: &mut crate::ui::DesktopApp,
    timeout: std::time::Duration,
    mut predicate: impl FnMut(&crate::ui::DesktopApp) -> bool,
) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let now = Instant::now();
        let events = app.bridge.as_ref().expect("bridge").poll();
        for event in events {
            app.store.apply_bridge_event(event, app.bridge.as_ref(), now);
        }
        app.store.flush_pending_delta();
        crate::ui::dispatch::sync_after_state_change(app);
        if predicate(app) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn retry_session_through_real_bridge_recovers_error_rejects_stale_and_buffers_frames() {
    let tmp = TempQaDir::new("d1-retry");
    let home = tmp.0.join("home");
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::write(
        home.join("config.json"),
        serde_json::json!({
            "default_model": { "provider": "local", "model": "test-m" },
            "providers": {
                "local": {
                    "api_key": "k-test",
                    "base_url": "http://127.0.0.1:1/v1",
                    "api_protocol": "messages",
                    "models": {
                        "test-m": { "max_context_tokens": 32768, "max_output_tokens": 1024 }
                    }
                }
            }
        })
        .to_string(),
    )
    .expect("write test config");

    let mut app = crate::ui::DesktopApp::new();
    let bridge = crate::bridge::Bridge::start_in(&home, true, None).expect("start isolated bridge");
    bridge.bootstrap();
    app.bridge = Some(bridge);
    drive_bridge_until(&mut app, std::time::Duration::from_secs(5), |a| {
        a.store.sync.bootstrap.is_some() && matches!(a.store.bootstrap_load, LoadStatus::Idle)
    });

    // 1. Retry on missing session updates error from "original" via real handle_conversation(RetrySession).
    let missing_sid = uuid::Uuid::now_v7().to_string();
    app.store.prefs.selected_session_id = Some(missing_sid.clone());
    app.store.session_load = LoadStatus::Error("original".into());
    app.store.latest_read_id = None;
    crate::ui::dispatch::handle_conversation(
        &mut app,
        crate::ui::conversation::ConversationAction::RetrySession,
    );
    assert!(app.store.session_load.is_loading());
    assert!(app.store.latest_read_id.is_some());
    drive_bridge_until(
        &mut app,
        std::time::Duration::from_secs(5),
        |a| matches!(&a.store.session_load, LoadStatus::Error(msg) if msg != "original"),
    );
    assert!(matches!(&app.store.session_load, LoadStatus::Error(msg) if msg != "original"));
    assert_eq!(app.store.latest_read_id, None);

    // 2. Create a real persisted session in the isolated store, simulate error state, then recover via RetrySession.
    let ws_str = ws.to_string_lossy().into_owned();
    app.bridge.as_ref().unwrap().add_workspace(ws_str);
    drive_bridge_until(&mut app, std::time::Duration::from_secs(5), |a| !a.store.workspaces().is_empty());
    let real_ws = app.store.workspaces()[0].root.clone();
    app.store.new_task(Some(real_ws), app.bridge.as_ref());
    app.store.set_draft_text("hello retry".into(), Instant::now());
    assert!(app.store.submit_draft(app.bridge.as_ref().unwrap(), Instant::now()));
    drive_bridge_until(&mut app, std::time::Duration::from_secs(5), |a| {
        a.store.active_session_id().is_some() && a.store.sync.session.is_some()
    });
    let real_sid = app.store.active_session_id().unwrap().to_owned();

    // Force load error state and recover via RetrySession; also verify frames buffer during retry.
    app.store.sync.session = None;
    app.store.session_load = LoadStatus::Error("transient read error".into());
    crate::ui::dispatch::handle_conversation(
        &mut app,
        crate::ui::conversation::ConversationAction::RetrySession,
    );
    assert!(app.store.session_load.is_loading());
    let buffered_rev = app.store.sync.revision + 50;
    assert!(
        !app.store.apply_stream_frame(StreamEnvelope {
            revision: buffered_rev,
            event: StreamEvent::Ready,
        }),
        "stream frame must buffer while retry read is in flight"
    );
    drive_bridge_until(&mut app, std::time::Duration::from_secs(5), |a| {
        matches!(a.store.session_load, LoadStatus::Idle)
            && a.store.sync.session.as_ref().is_some_and(|s| s.summary.thread_id == real_sid)
    });
    assert_eq!(app.store.latest_read_id, None);

    // 3. Stale SessionRead from session A after switching to B is rejected.
    let stale_id = app.bridge.as_ref().unwrap().next_request_id();
    assert!(!app.store.apply_bridge_event(
        BridgeEvent::SessionRead {
            request_id: stale_id,
            session_id: missing_sid,
            result: Err(RpcError::new("stale A")),
        },
        app.bridge.as_ref(),
        Instant::now(),
    ));
    assert!(matches!(app.store.session_load, LoadStatus::Idle));

    if let Some(b) = app.bridge.take() {
        b.shutdown();
    }
}

#[test]
fn control_actions_deduplicate_across_compact_entries_abort_and_question() {
    let tmp = TempQaDir::new("d2-controls");
    let home = tmp.0.join("home");
    std::fs::create_dir_all(&home).expect("home");

    let mut app = crate::ui::DesktopApp::new();
    let bridge = crate::bridge::Bridge::start_in(&home, true, None).expect("start isolated bridge");
    app.bridge = Some(bridge);
    let sid = uuid::Uuid::now_v7().to_string();
    app.store.prefs.selected_session_id = Some(sid.clone());

    // 1. Alternating clicks on header CompactContext and right-rail ConfirmCompact emit only 1 RPC.
    crate::ui::dispatch::handle_header(&mut app, crate::ui::header::HeaderAction::CompactContext);
    assert!(app.store.is_compacting_session(Some(&sid)));
    crate::ui::dispatch::handle_right_rail(&mut app, crate::ui::right_rail::RightRailAction::ConfirmCompact);
    crate::ui::dispatch::handle_header(&mut app, crate::ui::header::HeaderAction::CompactContext);

    let events = poll_bridge_until(&mut app, std::time::Duration::from_secs(3), |_, evs| {
        evs.iter().any(|e| matches!(e, BridgeEvent::SessionCompacted { .. }))
    });
    std::thread::sleep(std::time::Duration::from_millis(80));
    let extra = app.bridge.as_ref().unwrap().poll();
    let all_compact: Vec<_> = events
        .into_iter()
        .chain(extra)
        .filter(|e| matches!(e, BridgeEvent::SessionCompacted { .. }))
        .collect();
    assert_eq!(all_compact.len(), 1, "double-clicking both compact entries must send exactly one RPC");
    for ev in all_compact {
        app.store.apply_bridge_event(ev, app.bridge.as_ref(), Instant::now());
    }
    assert!(!app.store.is_compacting_session(Some(&sid)), "error must release compact pending state");

    // Subsequent compact retry is accepted again.
    crate::ui::dispatch::handle_right_rail(&mut app, crate::ui::right_rail::RightRailAction::ConfirmCompact);
    assert!(app.store.is_compacting_session(Some(&sid)));

    // 2. Abort deduplicates independently from AnswerQuestion.
    crate::ui::dispatch::handle_composer(&mut app, crate::ui::composer::ComposerAction::Abort);
    assert!(app.store.is_aborting_session(Some(&sid)));
    crate::ui::dispatch::handle_composer(&mut app, crate::ui::composer::ComposerAction::Abort);
    assert!(
        app.store
            .answer_question(sid.clone(), "q-1".into(), Vec::new(), app.bridge.as_ref().unwrap())
    );
    assert!(
        !app.store
            .answer_question(sid.clone(), "q-1".into(), Vec::new(), app.bridge.as_ref().unwrap())
    );

    let mut aborted = 0usize;
    let mut answered = 0usize;
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    while Instant::now() < deadline && (aborted == 0 || answered == 0) {
        for ev in app.bridge.as_ref().unwrap().poll() {
            match &ev {
                BridgeEvent::SessionAborted { .. } => aborted += 1,
                BridgeEvent::QuestionAnswered { .. } => answered += 1,
                _ => {}
            }
            app.store.apply_bridge_event(ev, app.bridge.as_ref(), Instant::now());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(80));
    for ev in app.bridge.as_ref().unwrap().poll() {
        match &ev {
            BridgeEvent::SessionAborted { .. } => aborted += 1,
            BridgeEvent::QuestionAnswered { .. } => answered += 1,
            _ => {}
        }
        app.store.apply_bridge_event(ev, app.bridge.as_ref(), Instant::now());
    }
    assert_eq!(aborted, 1, "abort must deduplicate while in flight");
    assert_eq!(answered, 1, "answer_question must deduplicate while in flight");
    assert!(!app.store.is_aborting_session(Some(&sid)));

    // 3. Per-session buffering: in-flight rewind on A does not block stream frames after selecting B.
    app.store.begin_buffering_session("sess-a");
    app.store.prefs.selected_session_id = Some("sess-b".into());
    app.store.sync.bootstrap = Some(test_bootstrap());
    let next_rev = app.store.sync.revision + 1;
    assert!(
        app.store.apply_stream_frame(StreamEnvelope {
            revision: next_rev,
            event: StreamEvent::AppChanged { payload: test_bootstrap() },
        }),
        "session B frames must not be blocked by session A's rewind buffering"
    );

    if let Some(b) = app.bridge.take() {
        b.shutdown();
    }
}

#[test]
fn rewind_completions_stay_scoped_across_sessions_reentry_and_same_batch() {
    let now = Instant::now();
    let mut app = crate::ui::DesktopApp::new();
    seed_test_store(&mut app.store);
    let sid_b = TEST_SESSION_ID.to_owned();
    app.last_session_id = Some(sid_b.clone());

    // User is editing msg-b in session B, and session B also has a buffered pending text delta.
    app.conversation.editing_message_id = Some("msg-b".into());
    app.conversation.inline_edit = rune::TextEdit::new("draft for B");
    app.conversation.inline_edit_submitting = true;
    app.conversation.inline_edit_request_seq = Some(20);
    let delta_rev = app.store.sync.revision + 1;
    app.store.apply_stream_frame(StreamEnvelope {
        revision: delta_rev,
        event: StreamEvent::TurnEvent {
            session_id: sid_b.clone(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t-b".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TurnStarted {
                    started_at: "2026-12-20T09:00:00Z".into(),
                },
            }),
        },
    });
    app.store.apply_stream_frame(StreamEnvelope {
        revision: delta_rev + 1,
        event: StreamEvent::TurnEvent {
            session_id: sid_b.clone(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t-b".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "a-b".into(),
                    thinking: false,
                    delta: "keep-me".into(),
                },
            }),
        },
    });

    // Session A's failed AND successful rewinds arrive in the SAME batch before sync_after_state_change.
    let mut read_a = test_session_read();
    read_a.history.summary.thread_id = "sess-a".into();
    app.store.apply_bridge_event(
        BridgeEvent::SessionRewound {
            session_id: "sess-a".into(),
            message_id: "msg-a".into(),
            edit_seq: 10,
            result: Err(RpcError::new("from A")),
        },
        None,
        now,
    );
    app.store.apply_bridge_event(
        BridgeEvent::SessionRewound {
            session_id: "sess-a".into(),
            message_id: "msg-a".into(),
            edit_seq: 11,
            result: Ok(read_a),
        },
        None,
        now,
    );
    // B's pending delta must survive A's apply_rewound_session!
    assert!(app.store.flush_pending_delta(), "B's pending_delta must not be cleared by A's rewind");
    crate::ui::dispatch::sync_after_state_change(&mut app);

    // Session B's editor is completely unaffected by A's completions.
    assert_eq!(app.conversation.editing_message_id.as_deref(), Some("msg-b"));
    assert_eq!(app.conversation.inline_edit.text, "draft for B");
    assert_eq!(app.conversation.inline_edit_error, None);
    assert!(app.conversation.inline_edit_submitting);
    assert_eq!(app.conversation.inline_edit_request_seq, Some(20));

    // Returning to B and editing a DIFFERENT message (or older seq=19) must not close seq=20.
    app.store.apply_bridge_event(
        BridgeEvent::SessionRewound {
            session_id: sid_b.clone(),
            message_id: "msg-b".into(),
            edit_seq: 19,
            result: Ok(test_session_read()),
        },
        None,
        now,
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert_eq!(app.conversation.editing_message_id.as_deref(), Some("msg-b"));
    assert!(app.conversation.inline_edit_submitting);

    // Same-batch: A fails and B (matching seq=20) succeeds -> Vec preserves B's completion.
    app.store.apply_bridge_event(
        BridgeEvent::SessionRewound {
            session_id: "sess-a".into(),
            message_id: "msg-a".into(),
            edit_seq: 12,
            result: Err(RpcError::new("err A")),
        },
        None,
        now,
    );
    app.store.apply_bridge_event(
        BridgeEvent::SessionRewound {
            session_id: sid_b,
            message_id: "msg-b".into(),
            edit_seq: 20,
            result: Ok(test_session_read()),
        },
        None,
        now,
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert_eq!(app.conversation.editing_message_id, None);
    assert!(!app.conversation.inline_edit_submitting);
    assert_eq!(app.conversation.inline_edit_error, None);
}

#[test]
fn search_jump_binds_to_selection_and_invalidates_on_navigation_or_error() {
    let tmp = TempQaDir::new("d4-search-jump");
    let home = tmp.0.join("home");
    std::fs::create_dir_all(&home).expect("home");

    let mut app = crate::ui::DesktopApp::new();
    let bridge = crate::bridge::Bridge::start_in(&home, true, None).expect("start isolated bridge");
    app.bridge = Some(bridge);
    seed_test_store(&mut app.store);

    // Seed two sessions A and B in bootstrap.
    let sid_a = TEST_SESSION_ID.to_owned();
    let sid_b = "sess-b-search".to_owned();
    let ws_key = workspace_key(TEST_WORKSPACE_ROOT);
    let mut sum_b = app.store.sync.session.as_ref().unwrap().summary.clone();
    sum_b.thread_id = sid_b.clone();
    app.store
        .sync
        .bootstrap
        .as_mut()
        .unwrap()
        .sessions_by_workspace
        .get_mut(&ws_key)
        .unwrap()
        .push(sum_b);

    // 1. Start on B, click search hit for A (not loaded yet), then switch back to B before A loads.
    app.store.prefs.selected_session_id = Some(sid_b.clone());
    app.store.sync.session = None;
    crate::ui::dispatch::handle_sidebar(
        &mut app,
        crate::ui::sidebar::SidebarAction::OpenSearchHit {
            session_id: sid_a.clone(),
            entry_id: "entry-target".into(),
        },
    );
    assert!(app.pending_branch_switch.is_some());

    // User selects B before A loads -> pending_branch_switch must be invalidated.
    crate::ui::dispatch::handle_sidebar(&mut app, crate::ui::sidebar::SidebarAction::SelectSession(sid_b));
    assert_eq!(app.pending_branch_switch, None);

    // Later normally selecting A and loading it must NOT trigger the old branch switch.
    crate::ui::dispatch::handle_sidebar(
        &mut app,
        crate::ui::sidebar::SidebarAction::SelectSession(sid_a.clone()),
    );
    let req_id = app.store.latest_read_id.unwrap();
    app.store.apply_bridge_event(
        BridgeEvent::SessionRead {
            request_id: req_id,
            session_id: sid_a.clone(),
            result: Ok(test_session_read()),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert!(!app.store.is_pending(&crate::state::PendingAction::SwitchBranch(sid_a.clone())));

    // 2. Clicking search hit on ALREADY loaded A executes switch_branch once immediately.
    crate::ui::dispatch::handle_sidebar(
        &mut app,
        crate::ui::sidebar::SidebarAction::OpenSearchHit {
            session_id: sid_a.clone(),
            entry_id: "entry-live".into(),
        },
    );
    assert_eq!(app.pending_branch_switch, None);
    assert!(app.store.is_pending(&crate::state::PendingAction::SwitchBranch(sid_a)));

    if let Some(b) = app.bridge.take() {
        b.shutdown();
    }
}

#[test]
fn discover_models_and_settings_saves_invalidate_stale_results() {
    let tmp = TempQaDir::new("d5-discover-settings");
    let home = tmp.0.join("home");
    std::fs::create_dir_all(&home).expect("home");

    let mut app = crate::ui::DesktopApp::new();
    let bridge = crate::bridge::Bridge::start_in(&home, true, None).expect("start isolated bridge");
    app.bridge = Some(bridge);
    seed_test_store(&mut app.store);
    app.store.settings_modal_open = true;

    // 1. Real bridge discover against unreachable 127.0.0.1:1 with empty provider_id, then user edits provider_id.
    crate::ui::dispatch::handle_settings(&mut app, crate::ui::settings::SettingsAction::OpenNewProvider);
    {
        let form = app.settings.provider_editor.as_mut().unwrap();
        form.base_url = rune::TextEdit::new("http://127.0.0.1:1/v1");
    }
    crate::ui::dispatch::handle_settings(&mut app, crate::ui::settings::SettingsAction::DiscoverModels);
    let seq1 = app.settings.provider_editor.as_ref().unwrap().discover_seq.unwrap();
    assert!(app.settings.provider_editor.as_ref().unwrap().fetching);

    // User fills provider_id while request is in flight -> immediately invalidates discovery and clears fetching!
    app.settings.provider_editor.as_mut().unwrap().provider_id = rune::TextEdit::new("my-provider");
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert!(
        !app.settings.provider_editor.as_ref().unwrap().fetching,
        "editing provider_id must release fetching immediately"
    );

    // Even when real bridge error for seq1 arrives, form stays clean and unlocked.
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    while Instant::now() < deadline {
        let batch = app.bridge.as_ref().unwrap().poll();
        let saw_disc = batch
            .iter()
            .any(|e| matches!(e, BridgeEvent::ModelsDiscovered { seq, .. } if *seq == seq1));
        for ev in batch {
            app.store.apply_bridge_event(ev, app.bridge.as_ref(), Instant::now());
        }
        crate::ui::dispatch::sync_after_state_change(&mut app);
        if saw_disc {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!app.settings.provider_editor.as_ref().unwrap().fetching);
    assert_eq!(app.settings.provider_editor.as_ref().unwrap().failure, None);

    // 2. Switching protocol or closing settings invalidates stale Ok(models) so it never pops up on reopen.
    crate::ui::dispatch::handle_settings(&mut app, crate::ui::settings::SettingsAction::DiscoverModels);
    let seq2 = app.settings.provider_editor.as_ref().unwrap().discover_seq.unwrap();
    crate::ui::dispatch::handle_settings(
        &mut app,
        crate::ui::settings::SettingsAction::SetProviderProtocol(protocol::ProviderApiProtocol::Responses),
    );
    assert!(!app.settings.provider_editor.as_ref().unwrap().fetching);
    app.store.apply_bridge_event(
        BridgeEvent::ModelsDiscovered {
            provider_id: "my-provider".into(),
            seq: seq2,
            result: Ok(vec!["stale-model".into()]),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert_eq!(app.settings.discovered_models, None);

    // Closing settings invalidates an in-flight discovery as well.
    crate::ui::dispatch::handle_settings(&mut app, crate::ui::settings::SettingsAction::DiscoverModels);
    let seq3 = app.settings.provider_editor.as_ref().unwrap().discover_seq.unwrap();
    crate::ui::dispatch::handle_settings(&mut app, crate::ui::settings::SettingsAction::Close);
    app.store.apply_bridge_event(
        BridgeEvent::ModelsDiscovered {
            provider_id: "my-provider".into(),
            seq: seq3,
            result: Ok(vec!["ghost-model".into()]),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert_eq!(app.settings.discovered_models, None);

    // 3. Adjacent saves: MCP form B is not closed by MCP A completion; instructions_saving survives unrelated sync.
    app.store.settings_modal_open = true;
    app.settings.mcp_editor = Some(crate::ui::settings::McpFormState::new_blank());
    app.settings.mcp_editor.as_mut().unwrap().server_id = rune::TextEdit::new("mcp-b");
    app.store.apply_bridge_event(
        BridgeEvent::McpSaved {
            workspace_root: None,
            server_id: "mcp-a".into(),
            result: Ok(Vec::new()),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert!(app.settings.mcp_editor.is_some(), "MCP A completion must not close MCP B editor");

    // Instructions saving must NOT be cleared prematurely by sync_instruction_draft on unrelated state sync.
    app.store.instructions.insert(
        None,
        protocol::TextDocument {
            path: "AGENTS.md".into(),
            content: "old".into(),
        },
    );
    app.settings.instructions_saving = true;
    app.settings.instructions_save_seq = Some(99);
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert!(
        app.settings.instructions_saving,
        "sync_instruction_draft must not prematurely clear instructions_saving"
    );

    // Concurrent instruction saves for different targets (global vs project) must NOT drop the earlier target's reply.
    let seq_global = app.store.begin_save_instructions(None);
    let seq_proj = app.store.begin_save_instructions(Some("D:/proj"));
    assert!(seq_proj > seq_global);
    let accepted_global = app.store.apply_bridge_event(
        BridgeEvent::InstructionsSaved {
            workspace_root: None,
            seq: seq_global,
            result: Ok(protocol::TextDocument {
                path: "AGENTS.md".into(),
                content: "global-updated".into(),
            }),
        },
        None,
        Instant::now(),
    );
    assert!(accepted_global, "different-target concurrent save must not drop global reply");
    assert_eq!(app.store.instructions.get(&None).map(|d| d.content.as_str()), Some("global-updated"));
    // Same-target older seq IS still dropped.
    let seq_global_2 = app.store.begin_save_instructions(None);
    assert!(seq_global_2 > seq_global);
    assert!(!app.store.apply_bridge_event(
        BridgeEvent::InstructionsSaved {
            workspace_root: None,
            seq: seq_global,
            result: Ok(protocol::TextDocument {
                path: "AGENTS.md".into(),
                content: "stale-global".into(),
            }),
        },
        None,
        Instant::now(),
    ));
    assert_eq!(app.store.instructions.get(&None).map(|d| d.content.as_str()), Some("global-updated"));

    if let Some(b) = app.bridge.take() {
        b.shutdown();
    }
}

#[test]
fn session_image_loading_stays_bounded_and_idle_across_33_and_60_images_failures_and_deletes() {
    let tmp = TempQaDir::new("d6-images");
    let home = tmp.0.join("home");
    std::fs::create_dir_all(&home).expect("home");

    let mut app = crate::ui::DesktopApp::new();
    let bridge = crate::bridge::Bridge::start_in(&home, true, None).expect("start isolated bridge");
    app.bridge = Some(bridge);
    seed_test_store(&mut app.store);
    let sid = TEST_SESSION_ID.to_owned();
    app.last_session_id = Some(sid.clone());

    // Populate 60 distinct images across user messages (plus a duplicate of img-59).
    {
        let session = app.store.sync.session.as_mut().unwrap();
        session.facts.push(protocol::ThreadTurn {
            started_at: "2026-12-20T09:00:00Z".into(),
            finished_at: None,
            turn_id: "turn-img".into(),
            status: TurnStatus::Completed,
            error: None,
            items: Vec::new(),
            stats: None,
        });
        let turn = &mut session.facts[0];
        for i in 0..60usize {
            let att = protocol::ImageAttachment {
                id: format!("img-{i:02}"),
                name: format!("pic-{i:02}.png"),
                mime_type: "image/png".into(),
                width: 4,
                height: 4,
            };
            turn.items.push(HistoryItem::Message {
                id: format!("m-img-{i:02}"),
                role: HistoryMessageRole::User,
                status: TurnStatus::Completed,
                text: format!("msg {i}"),
                images: vec![att],
                files: Vec::new(),
                annotations: Vec::new(),
                skills: Vec::new(),
                branch: None,
                stats: None,
                at: None,
            });
        }
        turn.items.push(HistoryItem::Message {
            id: "m-img-dup".into(),
            role: HistoryMessageRole::User,
            status: TurnStatus::Completed,
            text: "dup".into(),
            images: vec![protocol::ImageAttachment {
                id: "img-59".into(),
                name: "pic-59.png".into(),
                mime_type: "image/png".into(),
                width: 4,
                height: 4,
            }],
            files: Vec::new(),
            annotations: Vec::new(),
            skills: Vec::new(),
            branch: None,
            stats: None,
            at: None,
        });
    }

    // 1. Even if 40 images are marked simultaneously visible (> 32 cache cap), demand caps at 32 and reaches steady-state 0 work.
    for i in 20..60usize {
        crate::ui::dispatch::handle_conversation(
            &mut app,
            crate::ui::conversation::ConversationAction::ImageVisibilityChanged {
                session_id: sid.clone(),
                slot_key: format!("m-img-{i:02}:0"),
                image_id: format!("img-{i:02}"),
                visible: true,
            },
        );
    }
    let dummy_url = "data:image/png;base64,iVBORw0KGgo=".to_owned();
    for _ in 0..20 {
        crate::ui::dispatch::sync_after_state_change(&mut app);
        crate::ui::dispatch::ensure_data_loaded(&mut app);
        let reads: Vec<(String, String)> = app.store.pending_session_image_reads.iter().cloned().collect();
        for (s, iid) in reads {
            app.store.apply_bridge_event(
                BridgeEvent::SessionImageRead {
                    session_id: s,
                    image_id: iid,
                    result: Ok(dummy_url.clone()),
                },
                app.bridge.as_ref(),
                Instant::now(),
            );
        }
        crate::ui::dispatch::sync_after_state_change(&mut app);
        crate::ui::dispatch::ensure_data_loaded(&mut app);
        let decodes: Vec<crate::bridge::ImageDecodeKey> = app.pending_decode_keys.iter().cloned().collect();
        for key in decodes {
            app.store.apply_bridge_event(
                BridgeEvent::ImageDecoded { key, result: Ok((2, 2, vec![255; 16])) },
                app.bridge.as_ref(),
                Instant::now(),
            );
        }
    }
    assert_eq!(app.session_images_pixels.len(), 32, "cache must stay bounded at 32");
    for round in 0..5 {
        crate::ui::dispatch::sync_after_state_change(&mut app);
        crate::ui::dispatch::ensure_data_loaded(&mut app);
        assert!(
            app.store.pending_session_image_reads.is_empty(),
            "idle round {round} triggered unexpected image reads"
        );
        assert!(
            app.pending_decode_keys.is_empty(),
            "idle round {round} triggered unexpected image decodes"
        );
    }

    // 2. Duplicate slot visibility: hiding one slot of img-59 while another stays visible keeps it demanded.
    crate::ui::dispatch::handle_conversation(
        &mut app,
        crate::ui::conversation::ConversationAction::ImageVisibilityChanged {
            session_id: sid.clone(),
            slot_key: "m-img-dup:0".into(),
            image_id: "img-59".into(),
            visible: true,
        },
    );
    crate::ui::dispatch::handle_conversation(
        &mut app,
        crate::ui::conversation::ConversationAction::ImageVisibilityChanged {
            session_id: sid.clone(),
            slot_key: "m-img-59:0".into(),
            image_id: "img-59".into(),
            visible: false,
        },
    );
    assert!(app.visible_image_slots.iter().any(|(_, _, iid)| iid == "img-59"));

    // 3. Corrupt image decode failure releases pending_decode_keys and stops retrying until explicit open/retry.
    let bad_draft_key = crate::bridge::ImageDecodeKey::DraftThumb(1);
    app.pending_decode_keys.insert(bad_draft_key.clone());
    assert!(app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: bad_draft_key.clone(),
            result: Err("corrupt png".into()),
        },
        app.bridge.as_ref(),
        Instant::now(),
    ));
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert!(!app.pending_decode_keys.contains(&bad_draft_key));
    assert!(app.failed_decode_keys.contains(&bad_draft_key));

    for i in 20..60usize {
        app.visible_image_slots
            .remove(&(sid.clone(), format!("m-img-{i:02}:0"), format!("img-{i:02}")));
    }
    app.visible_image_slots.remove(&(sid.clone(), "m-img-dup:0".into(), "img-59".into()));
    crate::ui::dispatch::handle_conversation(
        &mut app,
        crate::ui::conversation::ConversationAction::ImageVisibilityChanged {
            session_id: sid.clone(),
            slot_key: "m-img-00:0".into(),
            image_id: "img-00".into(),
            visible: true,
        },
    );
    app.store.apply_bridge_event(
        BridgeEvent::SessionImageRead {
            session_id: sid.clone(),
            image_id: "img-00".into(),
            result: Ok(dummy_url.clone()),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    crate::ui::dispatch::ensure_data_loaded(&mut app);
    let img00_inline = crate::bridge::ImageDecodeKey::SessionInline {
        session_id: sid.clone(),
        image_id: "img-00".into(),
    };
    assert!(app.pending_decode_keys.contains(&img00_inline));
    app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: img00_inline.clone(),
            result: Err("bad data".into()),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    crate::ui::dispatch::ensure_data_loaded(&mut app);
    assert!(!app.pending_decode_keys.contains(&img00_inline), "failed image must not retry infinitely");
    assert!(app.failed_decode_keys.contains(&img00_inline));

    crate::ui::dispatch::handle_conversation(
        &mut app,
        crate::ui::conversation::ConversationAction::OpenImage {
            session_id: sid.clone(),
            image: protocol::ImageAttachment {
                id: "img-00".into(),
                name: "pic-00.png".into(),
                mime_type: "image/png".into(),
                width: 4,
                height: 4,
            },
        },
    );
    assert!(!app.failed_decode_keys.contains(&img00_inline));
    assert!(app.image_lightbox.is_some());

    // 4. Late read/decode after session deletion must NOT repopulate caches.
    app.store.sync.bootstrap.as_mut().unwrap().sessions_by_workspace.clear();
    assert!(!app.store.apply_bridge_event(
        BridgeEvent::SessionImageRead {
            session_id: sid.clone(),
            image_id: "late-img".into(),
            result: Ok(dummy_url),
        },
        app.bridge.as_ref(),
        Instant::now(),
    ));
    assert!(!app.store.session_images.contains_key(&(sid.clone(), "late-img".into())));
    app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: crate::bridge::ImageDecodeKey::SessionInline {
                session_id: sid.clone(),
                image_id: "late-img".into(),
            },
            result: Ok((2, 2, vec![1; 16])),
        },
        app.bridge.as_ref(),
        Instant::now(),
    );
    crate::ui::dispatch::sync_after_state_change(&mut app);
    assert!(!app.session_images_pixels.contains_key(&(sid, "late-img".into())));

    if let Some(b) = app.bridge.take() {
        b.shutdown();
    }
}
