use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use protocol::{
    AppBootstrap, ContextGroup, ContextModule, HistoryItem, HistoryMessageRole, ImageUpload, ModelSelection,
    RedactedModelCatalog, RedactedWebSearchConfig, RpcError, SessionFailure, SessionOperation, SessionPhase,
    SessionReadResult, SessionRuntime, SessionStatus, SkillCatalog, SkillMetadata, SkillReference,
    StreamEnvelope, StreamEvent, ThreadHistory, ThreadSummary, ThreadTurn, TodoItem, TodoStatus, ToolResult,
    ToolStatus, TurnErrorDetail, TurnEvent, TurnEventEnvelope, TurnStatus, Workspace,
};
use serde_json::json;

use crate::bridge::BridgeEvent;
use crate::state::annotations::{DraftAnnotation, capture_text_annotation};
use crate::state::drafts::{
    Draft, DraftStore, InputTriggerKind, SkillTextSegment, decode_data_url, encode_data_url,
    filter_file_candidates, filter_skill_candidates, input_trigger, tokenize_skill_message,
};
use crate::state::pending::ReadStatus;
use crate::state::prefs::ViewportAnchor;
use crate::state::sync::{LiveSessionState, accept_session_read};
use crate::state::todo_view::{TodoProgress, todo_progress, todo_summary};
use crate::state::workspace::workspace_key;
use crate::state::{AppStore, LoadStatus, TimelineItem, build_timeline, summarize_activity, timeline};

pub(crate) const TEST_WORKSPACE_ROOT: &str = "C:/demo/singularity";
pub(crate) const TEST_SESSION_ID: &str = "test-session-1";

pub(crate) fn test_summary() -> ThreadSummary {
    ThreadSummary {
        thread_id: TEST_SESSION_ID.into(),
        cwd: TEST_WORKSPACE_ROOT.into(),
        created_at: "2026-12-20T08:00:00Z".into(),
        updated_at: "2026-12-20T08:30:00Z".into(),
        title: Some("测试会话".into()),
        status: Some(TurnStatus::Completed),
    }
}

pub(crate) fn test_bootstrap() -> AppBootstrap {
    let ws_key = workspace_key(TEST_WORKSPACE_ROOT);
    AppBootstrap {
        drafts: None,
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

pub(crate) fn test_session_read() -> SessionReadResult {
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
            pending_selection: None,
            context_usage: None,
            model_usage: None,
            pending_question: None,
            pending_messages: Vec::new(),
            todos: Vec::new(),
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
        subagents: Vec::new(),
    }
}

pub(crate) fn seed_test_store(store: &mut AppStore) {
    store.apply_bootstrap_result(test_bootstrap());
    store.apply_session_read_ok(test_session_read());
    store.pending.bootstrap_load = LoadStatus::Idle;
    store.pending.session_load = LoadStatus::Idle;
}

#[test]
fn stream_delta_coalesces_and_bootstrap_error_freezes_stream() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let start_rev = store.backend.sync.revision;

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
    let delta = |step, thinking, text: &str| StreamEnvelope {
        revision: start_rev + step,
        event: StreamEvent::TurnEvent {
            session_id: TEST_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("turn-2".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "a2".into(),
                    thinking,
                    delta: text.into(),
                },
            }),
        },
    };
    assert!(store.apply_stream_frame(delta(2, false, "你好")));
    assert!(!store.apply_stream_frame(delta(3, false, "，世界")));
    assert!(!store.apply_stream_frame(delta(3, false, "重复")));
    assert_eq!(store.backend.sync.revision, start_rev + 1);
    assert!(store.flush_pending_delta());
    assert_eq!(store.backend.sync.revision, start_rev + 3);
    let text = store
        .backend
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

    assert!(store.apply_stream_frame(delta(4, true, "思考")));
    assert!(store.apply_stream_frame(delta(5, false, "正文")));
    assert_eq!(store.backend.sync.revision, start_rev + 4);

    store.apply_stream_frame(StreamEnvelope {
        revision: start_rev + 6,
        event: StreamEvent::AppReadFailed { error: RpcError::new("disk read failed") },
    });
    assert!(store.pending.bootstrap_load.is_error());
    let rev_before_freeze = store.backend.sync.revision;
    assert!(!store.apply_stream_frame(delta(10, false, "SHOULD_NOT_APPLY")));
    assert_eq!(store.backend.sync.revision, rev_before_freeze);
}

#[test]
fn draft_attachments_stay_with_their_session_until_removal() {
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
        images: vec![img.into()],
        files: vec!["src/main.rs".into()],
        annotations: vec![DraftAnnotation::new("m1", "正文", "批注", 0, 2, "", "")],
    };
    let target = store.attachment_target("s1");
    store.edit("s1", |current| *current = draft.clone());
    store.edit("s2", |other| other.text = "second".into());
    assert!(store.accepts_attachment(&target));
    assert_eq!(store.get("s1"), &draft);
    let stored = &store.get("s1").images[0];
    assert_eq!(stored.hash(), super::content_hash(&stored.upload().data_url));
    assert!(Arc::ptr_eq(stored.upload(), draft.images[0].upload()));
    assert_eq!(store.remove("s1"), Some(draft));
    assert!(!store.get("s1").has_content());
    assert_eq!(store.get("s2").text, "second");
    let next = store.attachment_target("s1");
    assert!(!store.accepts_attachment(&target));
    assert!(store.accepts_attachment(&next));
}

fn assert_cancelled_tools(turn: &ThreadTurn) {
    let mut interrupted = turn.clone();
    interrupted.status = TurnStatus::Interrupted;
    for (output, expected) in [("Cancelled", 2), ("No subagent can proceed.", 3)] {
        let Some(HistoryItem::Tool { status, result: Some(result), .. }) = interrupted.items.last_mut()
        else {
            unreachable!()
        };
        *status = ToolStatus::Failed;
        result.is_error = true;
        result.output = output.into();
        let history = build_timeline(&[Arc::new(interrupted.clone())], None, None);
        assert!(matches!(&history[1].item, TimelineItem::ActivityGroup { rows } if rows.len() == expected));
    }
    interrupted.status = TurnStatus::Stopped;
    for (output, expected) in [
        ("partial\n\nOperation aborted", ToolStatus::Interrupted),
        ("Operation aborted\n\nFull output: /tmp/log", ToolStatus::Interrupted),
        (
            "Operation aborted\n\n[output truncated: ...]\n\nFull output could not be saved: io",
            ToolStatus::Interrupted,
        ),
        ("Operation aborted\n\nCommand exited with code 1", ToolStatus::Failed),
    ] {
        let Some(HistoryItem::Tool { name, result: Some(result), .. }) = interrupted.items.last_mut() else {
            unreachable!()
        };
        *name = "bash".into();
        result.output = output.into();
        let history = build_timeline(&[Arc::new(interrupted.clone())], None, None);
        let TimelineItem::ActivityGroup { rows } = &history[1].item else {
            unreachable!()
        };
        assert!(
            matches!(&rows.last().unwrap().item, timeline::ActivityRowItem::History(item) if matches!(item.as_ref(), HistoryItem::Tool {status, ..} if *status == expected))
        );
    }
}

#[test]
fn timeline_grouping_ansi_strip_and_todo_progress() {
    let todos = vec![
        TodoItem {
            content: "A".into(),
            status: TodoStatus::Completed,
        },
        TodoItem {
            content: "B".into(),
            status: TodoStatus::InProgress,
        },
        TodoItem {
            content: "C".into(),
            status: TodoStatus::Pending,
        },
    ];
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
                todos: Some(todos.clone()),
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
                todos: None,
            },
        ],
    };
    let turn = std::sync::Arc::new(turn);
    assert!(protocol::editable_message_ids(std::slice::from_ref(&turn)).next().is_none());
    for (tool, args, editable) in [
        ("read", json!({}), true),
        ("grep", json!({}), true),
        ("bash", json!({"task_action": "output"}), true),
        ("bash", json!({"task_action": "stop"}), false),
        ("mcp_schema", json!({}), false),
        ("mcp_call", json!({}), false),
        ("code_exec", json!({}), false),
        ("subagent", json!({}), false),
    ] {
        let mut variant = (*turn).clone();
        let Some(HistoryItem::Tool { name, args: input, .. }) = variant.items.last_mut() else {
            unreachable!()
        };
        *name = tool.into();
        *input = args;
        assert_eq!(
            protocol::editable_message_ids(&[Arc::new(variant)]).any(|id| id == "u1"),
            editable,
            "{tool}"
        );
    }
    let mut mixed = (*turn).clone();
    let [
        ..,
        HistoryItem::Tool { name, result: Some(result), .. },
        HistoryItem::Tool { name: control, .. },
    ] = mixed.items.as_mut_slice()
    else {
        unreachable!()
    };
    *name = "subagent".into();
    result.output = "agent_id=a1".into();
    *control = "wait_agent".into();
    mixed.status = TurnStatus::Running;
    let mixed = [Arc::new(mixed)];
    let preparing = protocol::ToolPreparation {
        ordinal: 1,
        name: "send_message".into(),
        path: None,
        argument_bytes: 8,
    };
    let main = build_timeline(&mixed, None, Some(&preparing));
    let TimelineItem::ActivityGroup { rows } = &main[1].item else {
        unreachable!()
    };
    assert_eq!(main.len(), 2);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].delegated_id(), Some("a1"));
    assert_cancelled_tools(&mixed[0]);
    let child = timeline::build_subagent_timeline(&mixed, Some(&preparing));
    assert!(matches!(&child[1].item, TimelineItem::ActivityGroup { rows } if rows.len() == 4));
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    assert!(store.timeline_summary().todos.is_empty());
    store.backend.sync.session.as_mut().unwrap().facts = vec![std::sync::Arc::clone(&turn)];
    store.backend.sync.session.as_mut().unwrap().runtime.todos = todos.clone();
    store.refresh_timeline_cache();
    assert_eq!(store.timeline_summary().todos, todos);
    assert!(!store.timeline_summary().has_message_images);
    store.backend.sync.session = None;
    store.clear_timeline_cache();
    assert!(store.timeline_summary().todos.is_empty());
    assert_eq!(todo_progress(&todos), TodoProgress { done: 1, total: 3 });
    assert_eq!(todo_summary(&todos), "1/3 · B");
    let rows = build_timeline(std::slice::from_ref(&turn), None, None);
    assert_eq!(rows.len(), 2);
    match &rows[1].item {
        TimelineItem::ActivityGroup { rows: act } => {
            let summary = summarize_activity(act, &[]);
            assert_eq!(summary.step_count, 3);
            assert_eq!(summary.label, "已运行命令");
            let mut interrupted = (*turn).clone();
            interrupted.status = TurnStatus::Interrupted;
            interrupted.items.push(HistoryItem::Thinking {
                id: "th3".into(),
                status: TurnStatus::Interrupted,
                text: "review".into(),
            });
            let interrupted_rows = build_timeline(&[Arc::new(interrupted)], None, None);
            let TimelineItem::ActivityGroup { rows: steps } = &interrupted_rows[1].item else {
                unreachable!()
            };
            assert_eq!(interrupted_rows.len(), rows.len());
            assert_eq!(steps.len(), act.len() + 1);
            let stopped = summarize_activity(steps, &[]);
            assert_eq!(stopped.status, ToolStatus::Interrupted);
            assert_eq!(stopped.label, summary.label);
            assert_eq!(stopped.icon, summary.icon);
            // Only thinking precedes the rejected write. The successful todo is a separate action.
            let mut failed = (*turn).clone();
            failed
                .items
                .retain(|item| !matches!(item, HistoryItem::Tool { name, .. } if name == "todo"));
            let Some(HistoryItem::Tool { status, name, .. }) = failed.items.last_mut() else {
                unreachable!()
            };
            *name = "write".into();
            *status = ToolStatus::Failed;
            let rows = build_timeline(&[Arc::new(failed)], None, None);
            let TimelineItem::ActivityGroup { rows } = &rows[1].item else {
                unreachable!()
            };
            assert_eq!(summarize_activity(rows, &[]).status, ToolStatus::Failed);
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

    let files = [
        "crates/desktop/src/bridge.rs",
        "crates/desktop/src/state/mod.rs",
        "README.md",
    ];
    let hits = filter_file_candidates(files.into_iter(), "bridge");
    assert_eq!(hits.iter().map(|&i| files[i]).collect::<Vec<_>>(), vec!["crates/desktop/src/bridge.rs"]);
    let paths = ["bridge/x.rs", "myBridge.rs", "Bridge.rs"];
    assert_eq!(filter_file_candidates(paths.into_iter(), "bridge"), vec![2, 1, 0]);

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
    let text = "运行 /wf-qa 和 `/wf-qa`\r\n~~~\n/wf-qa\n~~~\n`x`/wf-qa\u{3000}/wf-qa";
    let segs = tokenize_skill_message(text, &skills);
    let highlighted: Vec<_> = segs
        .iter()
        .filter_map(|segment| match segment {
            SkillTextSegment::Skill { start, end, .. } => Some(*start..*end),
            SkillTextSegment::Text { .. } => None,
        })
        .collect();
    let first = "运行 ".len();
    let len = "/wf-qa".len();
    assert_eq!(highlighted, [first..first + len, text.len() - len..text.len()]);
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

    let first = store.request_context_preview(TEST_WORKSPACE_ROOT, None);
    let latest = store.request_context_preview(TEST_WORKSPACE_ROOT, None);
    let loaded = |seq| BridgeEvent::ContextPreviewLoaded {
        workspace_root: TEST_WORKSPACE_ROOT.into(),
        seq,
        result: Ok(Vec::new()),
    };
    assert!(!store.apply_bridge_event(loaded(first), None, Instant::now()));
    assert!(store.apply_bridge_event(loaded(latest), None, Instant::now()));
    assert!(!store.apply_bridge_event(loaded(first), None, Instant::now()));

    let seq = store.request_context_preview(TEST_WORKSPACE_ROOT, None);
    let failure = BridgeEvent::ContextPreviewLoaded {
        workspace_root: TEST_WORKSPACE_ROOT.into(),
        seq,
        result: Err(RpcError::new("unavailable")),
    };
    assert!(store.apply_bridge_event(failure, None, Instant::now()));
    assert_eq!(store.context_preview_error(), Some("unavailable"));
    assert!(!store.apply_bridge_event(loaded(seq), None, Instant::now()));
    let retry = store.request_context_preview(TEST_WORKSPACE_ROOT, None);
    assert_eq!(store.context_preview_error(), None);
    assert!(store.apply_bridge_event(loaded(retry), None, Instant::now()));

    let rev = store.backend.sync.revision;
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
    let session = store.backend.sync.session.as_ref().unwrap();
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
    assert_eq!(
        store.backend.sync.session.as_ref().unwrap().facts.last().unwrap().status,
        TurnStatus::Failed
    );
}

#[test]
fn annotation_add_edit_resolve_and_remove_through_store() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let ann = capture_text_annotation("a1", "第一句 中文批注 第二句", 4, 8).expect("capture annotation");
    let id = ann.id.clone();
    store.add_annotation(ann);
    assert_eq!(store.active_annotations().len(), 1);
    store.update_annotation(&id, "请细化".into());
    assert_eq!(store.active_annotations()[0].comment, "请细化");
    store.set_annotation_resolved(&id, true);
    assert!(store.active_annotations()[0].resolved);
    store.remove_annotation(&id);
    assert!(store.active_annotations().is_empty());
}

#[test]
fn failed_submit_restores_only_the_originating_draft() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);

    let draft_a = Draft { text: "msg A".into(), ..Draft::default() };
    let draft_b = Draft { text: "msg B".into(), ..Draft::default() };
    store.pending.in_flight_submits.insert("s-a".into(), draft_a);
    store.pending.in_flight_submits.insert("s-b".into(), draft_b);

    store.apply_bridge_event(
        BridgeEvent::SessionSubmitted {
            session_id: Some("s-a".into()),
            result: Ok(()),
        },
        None,
        now,
    );
    assert!(store.pending.in_flight_submits.contains_key("s-b"));

    store.apply_bridge_event(
        BridgeEvent::SessionSubmitted {
            session_id: Some("s-b".into()),
            result: Err(RpcError::new("network error")),
        },
        None,
        now,
    );
    assert_eq!(store.ui.drafts.get("s-b").text, "msg B");
    assert!(store.pending.in_flight_submits.is_empty());
    assert!(!store.ui.drafts.get("s-a").has_content());
    assert!(!store.input_draft().has_content());
    assert_eq!(store.ui.toasts.last().map(|t| t.message.as_str()), Some("network error"));

    let mut app = crate::ui::DesktopApp::new();
    seed_test_store(&mut app.store);
    app.last_draft_key = app.store.draft_key().map(str::to_owned);
    app.composer.input = rune::TextEdit::new("");
    let key_cur = app.store.draft_key().unwrap().to_owned();
    app.store.pending.in_flight_submits.insert(
        key_cur.clone(),
        Draft {
            text: "restored prompt".into(),
            ..Draft::default()
        },
    );
    assert_eq!(app.store.submission_state().blocked_reason, Some(super::copy::SUBMITTING_LABEL));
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

    app.store.pending.in_flight_submits.insert(
        key_cur.clone(),
        Draft {
            text: "older prompt".into(),
            ..Draft::default()
        },
    );
    app.store.set_draft_text("newer prompt".into());
    app.store.apply_bridge_event(
        BridgeEvent::SessionSubmitted {
            session_id: Some(key_cur),
            result: Err(RpcError::new("late error")),
        },
        None,
        now,
    );
    assert_eq!(app.store.input_draft().text, "newer prompt");
    assert!(app.store.pending.in_flight_submits.is_empty());
}

#[test]
fn pruned_bootstrap_clears_latest_read_id_and_unblocks_stream() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    store.pending.latest_read_id = Some(42);

    let mut empty_boot = test_bootstrap();
    empty_boot.revision += 5;
    empty_boot.workspaces.clear();
    empty_boot.sessions_by_workspace.clear();
    store.apply_bridge_event(BridgeEvent::Bootstrap { result: Ok(empty_boot) }, None, now);
    assert_eq!(store.pending.latest_read_id, None);
    assert_eq!(store.active_session_id(), None);

    let next_rev = store.backend.sync.revision + 1;
    assert!(store.apply_stream_frame(StreamEnvelope {
        revision: next_rev,
        event: StreamEvent::AppChanged { payload: test_bootstrap() },
    }));
    assert_eq!(store.backend.sync.revision, next_rev);
}

#[test]
fn accept_session_read_never_regresses_live_sessions_when_session_is_none() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let read = test_session_read();
    let sid = read.history.summary.thread_id.clone();

    store.backend.sync.session = None;
    store.backend.sync.live_sessions.insert(
        sid.clone(),
        LiveSessionState {
            phase: SessionPhase::Running,
            failure: None,
            background_tasks: Vec::new(),
            revision: read.revision + 10,
        },
    );
    assert!(!accept_session_read(&mut store.backend.sync, read.clone()));
    assert!(store.backend.sync.session.is_none());
    let live = store.backend.sync.live_sessions.get(&sid).expect("live session");
    assert_eq!(live.revision, read.revision + 10);
    assert_eq!(live.phase, SessionPhase::Running);

    store.apply_stream_frame(StreamEnvelope {
        revision: live.revision,
        event: StreamEvent::SessionChanged {
            session_id: sid.clone(),
            payload: read.runtime,
        },
    });
    assert_eq!(store.backend.sync.live_sessions[&sid].phase, SessionPhase::Running);
}

#[test]
fn workspace_removed_cleans_collapsed_and_drafts_even_after_app_changed() {
    let now = Instant::now();
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let ws_key = workspace_key(TEST_WORKSPACE_ROOT);
    store.backend.prefs.sidebar_view.collapsed.push(ws_key.clone());
    store
        .pending
        .file_reads
        .insert((ws_key.clone(), "src/main.rs".into()), ReadStatus::Loading(2));
    let failure = |seq| BridgeEvent::TextFileRead {
        cwd: TEST_WORKSPACE_ROOT.into(),
        path: "src\\main.rs".into(),
        seq,
        result: Err(RpcError::new("unavailable")),
    };
    assert!(!store.apply_bridge_event(failure(1), None, now));
    assert!(store.apply_bridge_event(failure(2), None, now));
    assert_eq!(store.document_and_error(TEST_WORKSPACE_ROOT, "src/main.rs").1, Some("unavailable"));
    store.set_draft_text("wip".into());
    let draft_key = store.ui.drafts.attachment_target(TEST_SESSION_ID);
    store.backend.prefs.viewport_anchors.insert(
        TEST_SESSION_ID.into(),
        ViewportAnchor::Anchored {
            anchor_item_id: crate::state::prefs::SCROLL_ANCHOR_ID.into(),
            offset: 120.0,
        },
    );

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
    store.apply_bridge_event(
        BridgeEvent::AttachmentRead {
            draft_key,
            path: "late.txt".into(),
            result: Ok(None),
        },
        None,
        now,
    );
    assert!(!store.backend.prefs.sidebar_view.collapsed.contains(&ws_key));
    assert!(!store.apply_bridge_event(failure(2), None, now));
    assert!(store.document_and_error(TEST_WORKSPACE_ROOT, "src/main.rs").1.is_none());
    assert!(!store.ui.drafts.get(TEST_SESSION_ID).has_content());
    assert!(!store.backend.prefs.viewport_anchors.contains_key(TEST_SESSION_ID));
}

#[test]
fn active_timeline_matches_build_timeline_and_updates_revision() {
    let mut store = AppStore::new(false, 1280.0);
    assert!(store.active_timeline().is_empty());

    seed_test_store(&mut store);
    let rev_loaded = store.timeline_revision();
    assert!(rev_loaded > 0);
    let session = store.backend.sync.session.as_ref().unwrap();
    assert_eq!(
        store.active_timeline(),
        build_timeline(&session.facts, Some(&session.runtime), session.preparing.as_ref()).as_slice()
    );

    let start_rev = store.backend.sync.revision;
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
    let session = store.backend.sync.session.as_ref().unwrap();
    assert_eq!(session.runtime.phase, SessionPhase::Running);
    assert_eq!(
        store.active_timeline(),
        build_timeline(&session.facts, Some(&session.runtime), session.preparing.as_ref()).as_slice()
    );

    let apply = |store: &mut AppStore, event| {
        let is_delta = matches!(event, TurnEvent::TextDelta { .. });
        store.apply_stream_frame(StreamEnvelope {
            revision: store.backend.sync.revision + 1,
            event: StreamEvent::TurnEvent {
                session_id: TEST_SESSION_ID.into(),
                payload: Box::new(TurnEventEnvelope {
                    turn_id: Some("t-cache".into()),
                    phase: SessionPhase::Running,
                    event,
                }),
            },
        });
        assert_eq!(store.flush_pending_delta(), is_delta);
        let session = store.backend.sync.session.as_ref().unwrap();
        assert_eq!(
            store.active_timeline(),
            build_timeline(&session.facts, Some(&session.runtime), session.preparing.as_ref())
        );
    };
    let user = HistoryItem::Message {
        id: "u-cache".into(),
        status: TurnStatus::Completed,
        role: HistoryMessageRole::User,
        text: "check".into(),
        branch: None,
        at: None,
        stats: None,
        images: vec![],
        files: vec![],
        annotations: vec![],
        skills: vec![],
    };
    apply(&mut store, TurnEvent::ItemUpdated { item: user });
    let progress = protocol::ToolPreparation {
        ordinal: 1,
        name: "write".into(),
        path: Some("out.rs".into()),
        argument_bytes: 2048,
    };
    for (id, thinking, delta) in [
        ("a", true, "想"),
        ("a", true, "法"),
        ("b", true, "继续"),
        ("b", true, "思考"),
        ("c", false, " "),
        ("c", false, "答"),
        ("c", false, "案"),
        ("a", true, "补充"),
    ] {
        apply(
            &mut store,
            TurnEvent::TextDelta {
                item_id: id.into(),
                thinking,
                delta: delta.into(),
            },
        );
        if delta == "想" {
            let group_key = store.active_timeline().last().unwrap().key.clone();
            apply(&mut store, TurnEvent::ToolPreparing(progress.clone()));
            let last = store.active_timeline().last().unwrap();
            assert_eq!(last.key, group_key);
            assert!(matches!(&last.item, TimelineItem::ActivityGroup { rows } if rows.len() == 2));
        }
    }
    let preparing = |store: &AppStore| {
        let TimelineItem::ActivityGroup { rows } = &store.active_timeline().last()?.item else {
            return None;
        };
        match &rows.last()?.item {
            timeline::ActivityRowItem::Typing(Some(p)) => Some(p.clone()),
            _ => None,
        }
    };
    apply(&mut store, TurnEvent::ToolPreparing(progress.clone()));
    assert_eq!(preparing(&store), Some(progress.clone()));

    let update_children = |store: &mut AppStore, id: &str, state| {
        let child = protocol::VisibleSubagent {
            agent_id: "child".into(),
            description: "审查".into(),
            selection: store.backend.sync.session.as_ref().unwrap().runtime.selection.clone(),
            state,
            activity: None,
            error: None,
            usage: None,
        };
        store.apply_stream_frame(StreamEnvelope {
            revision: store.backend.sync.revision + 1,
            event: StreamEvent::SubagentsUpdated {
                session_id: id.into(),
                phase: SessionPhase::Running,
                subagents: vec![child],
            },
        });
    };
    let revision = store.timeline_revision();
    update_children(&mut store, "other", protocol::SubagentState::Running);
    assert!(store.backend.sync.session.as_ref().unwrap().subagents.is_empty());
    update_children(&mut store, TEST_SESSION_ID, protocol::SubagentState::Running);
    let session = store.backend.sync.session.as_mut().unwrap();
    assert_eq!(session.subagents.len(), 1);
    let mut detail = super::execution::SubagentDetail::new("child".into());
    detail.seq = Some(7);
    session.subagent_detail = Some(detail);
    update_children(&mut store, TEST_SESSION_ID, protocol::SubagentState::Completed);
    assert!(!store.apply_bridge_event(
        BridgeEvent::SubagentRead {
            seq: 7,
            result: Ok(test_session_read().history)
        },
        None,
        Instant::now(),
    ));
    let session = store.backend.sync.session.as_mut().unwrap();
    let detail = session.subagent_detail.as_mut().unwrap();
    assert!(detail.seq.is_none() && detail.history().is_none());

    let mut history = test_session_read().history;
    history.turns.clone_from(&session.facts);
    detail.replace_history(Ok(history));
    assert!(!detail.timeline().is_empty());
    detail.update(Some(TurnEvent::TextDelta {
        item_id: "child-delta".into(),
        thinking: false,
        delta: "新进度".into(),
    }));
    assert!(
        detail
            .timeline()
            .iter()
            .any(|r| matches!(&r.item, TimelineItem::History(item) if item.id() == "child-delta"))
    );
    assert_eq!(store.timeline_revision(), revision);

    let update = |store: &mut AppStore, id: &str, phase, state| {
        store.apply_stream_frame(StreamEnvelope {
            revision: store.backend.sync.revision + 1,
            event: StreamEvent::BackgroundTaskUpdated {
                session_id: id.into(),
                payload: Box::new(protocol::BackgroundTaskUpdate {
                    phase,
                    task: protocol::VisibleBackgroundTask {
                        task_id: "job".into(),
                        command: "echo test".into(),
                        description: String::new(),
                        output: String::new(),
                        state,
                    },
                }),
            },
        });
    };
    update(&mut store, "other", SessionPhase::Idle, protocol::BackgroundTaskState::Running);
    assert_eq!(store.backend.sync.session.as_ref().unwrap().runtime.phase, SessionPhase::Running);
    assert!(store.active_background_tasks().is_empty());
    update(&mut store, TEST_SESSION_ID, SessionPhase::Running, protocol::BackgroundTaskState::Running);
    assert_eq!(store.active_background_tasks().len(), 1);
    let stopped = protocol::BackgroundTaskState::Stopped { duration_ms: 10 };
    update(&mut store, TEST_SESSION_ID, SessionPhase::Stopping, stopped.clone());
    assert_eq!(store.active_background_tasks().len(), 1);
    assert_eq!(store.active_background_tasks()[0].state, stopped);
    assert!(store.backend.sync.session.as_ref().unwrap().preparing.is_none());
    apply(
        &mut store,
        TurnEvent::ToolPreparing(protocol::ToolPreparation { argument_bytes: 4096, ..progress }),
    );
    apply(&mut store, TurnEvent::MessageDiscarded { message_id: "a".into() });
    assert_eq!(preparing(&store), None);
    apply(
        &mut store,
        TurnEvent::ItemUpdated {
            item: HistoryItem::Tool {
                id: "cmd".into(),
                status: ToolStatus::Running,
                name: "bash".into(),
                args: json!({"command": "echo test"}),
                result: None,
                todos: None,
            },
        },
    );
    apply(&mut store, TurnEvent::MessageDiscarded { message_id: "u-cache".into() });
    let session = store.backend.sync.session.as_mut().unwrap();
    session.runtime.pending_messages.push(protocol::PendingUserMessage {
        item_id: "queued".into(),
        text: "稍后发送".into(),
        images: vec![],
        files: vec![],
        annotations: vec![],
        skills: vec![],
    });
    store.refresh_timeline_cache();
    for output in ["first", "second"] {
        apply(
            &mut store,
            TurnEvent::ToolOutput {
                item_id: "cmd".into(),
                output: output.into(),
            },
        );
    }

    store.new_task(Some(TEST_WORKSPACE_ROOT.into()), None);
    assert!(store.active_timeline().is_empty());
}

#[test]
fn model_selection_prefers_pending_selection_while_running() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    let queued = ModelSelection {
        provider: "demo".into(),
        model: "m2".into(),
        reasoning: Some("high".into()),
    };
    let mut read = test_session_read();
    read.runtime.phase = SessionPhase::Running;
    read.runtime.pending_selection = Some(queued.clone());
    store.apply_session_read_ok(read);
    assert_eq!(store.model_selection(), Some(&queued));
}

#[test]
fn drafts_survive_session_switches_and_resync_only_in_the_current_app() {
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    store.set_draft_text("session".into());
    store.new_task(None, None);
    assert!(!store.input_draft().has_content());
    store.set_draft_text("new".into());
    store.trim_cold_caches(true);
    store.apply_bootstrap_result(test_bootstrap());
    assert_eq!(store.input_draft().text, "new");
    store.backend.prefs.selected_session_id = Some(TEST_SESSION_ID.into());
    assert_eq!(store.input_draft().text, "session");

    let mut reopened = AppStore::new(false, 1280.0);
    seed_test_store(&mut reopened);
    assert!(!reopened.input_draft().has_content());
    reopened.new_task(None, None);
    assert!(!reopened.input_draft().has_content());
}

#[test]
fn timeline_borrows_completed_items_and_tracks_math_presence() {
    let make_turn = |text: &str| {
        Arc::new(ThreadTurn {
            started_at: "2026-12-20T08:00:00Z".into(),
            finished_at: Some("2026-12-20T08:00:01Z".into()),
            turn_id: "t-math".into(),
            status: TurnStatus::Completed,
            error: None,
            stats: None,
            items: vec![HistoryItem::Message {
                id: "m1".into(),
                status: TurnStatus::Completed,
                role: HistoryMessageRole::Assistant,
                text: text.into(),
                branch: None,
                at: None,
                stats: None,
                images: Vec::new(),
                files: Vec::new(),
                annotations: Vec::new(),
                skills: Vec::new(),
            }],
        })
    };
    let mut store = AppStore::new(false, 1280.0);
    seed_test_store(&mut store);
    store.backend.sync.session.as_mut().unwrap().facts = vec![make_turn("plain reply")];
    store.refresh_timeline_cache();
    assert!(!store.timeline_summary().has_math);
    match &store.active_timeline()[0].item {
        TimelineItem::History(item) => {
            assert!(matches!(item, timeline::SharedHistoryItem::Borrowed { .. }));
        }
        other => panic!("expected borrowed History item, got {other:?}"),
    }

    store.backend.sync.session.as_mut().unwrap().facts = vec![make_turn("formula $x^2 + y^2 = z^2$")];
    store.refresh_timeline_cache();
    assert!(store.timeline_summary().has_math);

    let mut stream_store = AppStore::new(false, 1280.0);
    seed_test_store(&mut stream_store);
    let r = stream_store.backend.sync.revision;
    stream_store.apply_stream_frame(StreamEnvelope {
        revision: r + 1,
        event: StreamEvent::TurnEvent {
            session_id: TEST_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t-stream".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TurnStarted {
                    started_at: "2026-12-20T09:00:00Z".into(),
                },
            }),
        },
    });
    stream_store.apply_stream_frame(StreamEnvelope {
        revision: r + 2,
        event: StreamEvent::TurnEvent {
            session_id: TEST_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t-stream".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "m-stream".into(),
                    thinking: false,
                    delta: "hello ".into(),
                },
            }),
        },
    });
    assert!(stream_store.flush_pending_delta());
    assert!(!stream_store.timeline_summary().has_math);
    stream_store.apply_stream_frame(StreamEnvelope {
        revision: r + 3,
        event: StreamEvent::TurnEvent {
            session_id: TEST_SESSION_ID.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t-stream".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "m-stream".into(),
                    thinking: false,
                    delta: "$a + b$".into(),
                },
            }),
        },
    });
    assert!(stream_store.flush_pending_delta());
    assert!(stream_store.timeline_summary().has_math);
}
