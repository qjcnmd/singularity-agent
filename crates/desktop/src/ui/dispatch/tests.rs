use std::path::PathBuf;
use std::time::{Duration, Instant};

use protocol::{
    HistoryItem, HistoryMessageRole, ImageAttachment, ProviderApiProtocol, RpcError, SessionPhase,
    StreamEnvelope, StreamEvent, TextDocument, ThreadTurn, TurnEvent, TurnEventEnvelope, TurnStatus,
};

use crate::bridge::{Bridge, BridgeEvent, ImageDecodeKey};
use crate::state::tests::{
    TEST_SESSION_ID, TEST_WORKSPACE_ROOT, seed_test_store, test_bootstrap, test_session_read,
};
use crate::state::workspace::workspace_key;
use crate::state::{LoadStatus, PendingAction};
use crate::ui::DesktopApp;
use crate::ui::composer::ComposerAction;
use crate::ui::conversation::ConversationAction;
use crate::ui::dispatch::{
    ensure_data_loaded, handle_composer, handle_conversation, handle_header, handle_right_rail,
    handle_settings, handle_sidebar, sync_after_state_change,
};
use crate::ui::header::HeaderAction;
use crate::ui::right_rail::RightRailAction;
use crate::ui::settings::{McpFormState, McpSave, SettingsAction};
use crate::ui::sidebar::SidebarAction;

struct TempQaDir(PathBuf);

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

struct IsolatedAppHarness {
    app: DesktopApp,
    ws: PathBuf,
    _tmp: TempQaDir,
}

impl IsolatedAppHarness {
    fn start(tag: &str, with_test_model_config: bool) -> Self {
        let tmp = TempQaDir::new(tag);
        let home = tmp.0.join("home");
        let ws = tmp.0.join("ws");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&ws).expect("ws");
        if with_test_model_config {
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
        }
        let mut app = DesktopApp::new();
        let bridge = Bridge::start_in(&home, true, None).expect("start isolated bridge");
        app.bridge = Some(bridge);
        Self { app, ws, _tmp: tmp }
    }

    fn seeded(tag: &str) -> Self {
        let mut h = Self::start(tag, false);
        seed_test_store(&mut h.app.store);
        h
    }

    fn bridge(&self) -> &Bridge {
        self.app.bridge.as_ref().expect("bridge active")
    }

    fn drive_until(&mut self, timeout: Duration, mut pred: impl FnMut(&DesktopApp) -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let now = Instant::now();
            self.app.store.poll_bridge(self.app.bridge.as_ref().expect("active bridge"), now);
            sync_after_state_change(&mut self.app);
            if pred(&self.app) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn poll_events_until(&mut self, timeout: Duration, mut on_event: impl FnMut(&BridgeEvent) -> bool) {
        let deadline = Instant::now() + timeout;
        let mut done = false;
        while Instant::now() < deadline && !done {
            let now = Instant::now();
            for ev in self.bridge().poll() {
                done |= on_event(&ev);
                self.app.store.apply_bridge_event(ev, self.app.bridge.as_ref(), now);
            }
            sync_after_state_change(&mut self.app);
            if !done {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        std::thread::sleep(Duration::from_millis(80));
        let now = Instant::now();
        for ev in self.bridge().poll() {
            let _ = on_event(&ev);
            self.app.store.apply_bridge_event(ev, self.app.bridge.as_ref(), now);
        }
        sync_after_state_change(&mut self.app);
    }
}

impl Drop for IsolatedAppHarness {
    fn drop(&mut self) {
        if let Some(b) = self.app.bridge.take() {
            b.shutdown();
        }
    }
}

fn seed_session_images(app: &mut DesktopApp, count: usize, add_duplicate_last: bool) {
    let session = app.store.backend.sync.session.as_mut().expect("seeded session");
    session.facts.push(std::sync::Arc::new(ThreadTurn {
        started_at: "2026-12-20T09:00:00Z".into(),
        finished_at: None,
        turn_id: "turn-img".into(),
        status: TurnStatus::Completed,
        error: None,
        items: Vec::new(),
        stats: None,
    }));
    let turn = std::sync::Arc::make_mut(&mut session.facts[0]);
    let make_msg = |msg_id: String, idx: usize| HistoryItem::Message {
        id: msg_id,
        role: HistoryMessageRole::User,
        status: TurnStatus::Completed,
        text: format!("msg {idx}"),
        images: vec![ImageAttachment {
            id: format!("img-{idx:02}"),
            name: format!("pic-{idx:02}.png"),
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
    };
    for i in 0..count {
        turn.items.push(make_msg(format!("m-img-{i:02}"), i));
    }
    if add_duplicate_last && count > 0 {
        turn.items.push(make_msg("m-img-dup".into(), count - 1));
    }
}

#[test]
fn retry_session_through_real_bridge_recovers_error_rejects_stale_and_buffers_frames() {
    let mut h = IsolatedAppHarness::start("d1-retry", true);
    h.bridge().bootstrap();
    h.drive_until(Duration::from_secs(5), |a| {
        a.store.backend.sync.bootstrap.is_some() && matches!(a.store.pending.bootstrap_load, LoadStatus::Idle)
    });

    let missing_sid = uuid::Uuid::now_v7().to_string();
    h.app.store.backend.prefs.selected_session_id = Some(missing_sid.clone());
    h.app.store.pending.session_load = LoadStatus::Error("original".into());
    handle_conversation(&mut h.app, ConversationAction::RetrySession);
    assert!(h.app.store.pending.session_load.is_loading());
    h.drive_until(
        Duration::from_secs(5),
        |a| matches!(&a.store.pending.session_load, LoadStatus::Error(msg) if msg != "original"),
    );
    assert!(matches!(&h.app.store.pending.session_load, LoadStatus::Error(msg) if msg != "original"));

    let ws_str = h.ws.to_string_lossy().into_owned();
    h.bridge().add_workspace(ws_str);
    h.drive_until(Duration::from_secs(5), |a| !a.store.workspaces().is_empty());
    let real_ws = h.app.store.workspaces()[0].root.clone();
    h.app.store.new_task(Some(real_ws), h.app.bridge.as_ref());
    h.app.store.set_draft_text("hello retry".into());
    assert!(h.app.store.submit_draft(h.app.bridge.as_ref().unwrap(), Instant::now()));
    h.drive_until(Duration::from_secs(5), |a| {
        a.store.active_session_id().is_some() && a.store.backend.sync.session.is_some()
    });
    let real_sid = h.app.store.active_session_id().unwrap().to_owned();

    h.app.store.backend.sync.session = None;
    h.app.store.pending.session_load = LoadStatus::Error("transient read error".into());
    handle_conversation(&mut h.app, ConversationAction::RetrySession);
    assert!(h.app.store.pending.session_load.is_loading());
    let buffered_rev = h.app.store.backend.sync.revision + 50;
    assert!(
        !h.app.store.apply_stream_frame(StreamEnvelope {
            revision: buffered_rev,
            event: StreamEvent::Ready,
        }),
        "stream frame must buffer while retry read is in flight"
    );
    h.drive_until(Duration::from_secs(5), |a| {
        matches!(a.store.pending.session_load, LoadStatus::Idle)
            && a.store.backend.sync.session.as_ref().is_some_and(|s| s.summary.thread_id == real_sid)
    });

    let stale_id = h.bridge().next_request_id();
    assert!(!h.app.store.apply_bridge_event(
        BridgeEvent::SessionRead {
            request_id: stale_id,
            session_id: missing_sid,
            result: Err(RpcError::new("stale A")),
        },
        h.app.bridge.as_ref(),
        Instant::now(),
    ));
    assert!(matches!(h.app.store.pending.session_load, LoadStatus::Idle));
}

#[test]
fn control_actions_deduplicate_across_compact_entries_abort_and_question() {
    let mut h = IsolatedAppHarness::start("d2-controls", false);
    let sid = uuid::Uuid::now_v7().to_string();
    h.app.store.backend.prefs.selected_session_id = Some(sid.clone());

    h.app.reduced_motion.set(true);
    h.app.store.backend.file_tabs.open_subagent(&sid, "a".into(), "审查".into());
    let tab = h.app.store.backend.file_tabs.active_id.clone().unwrap();
    for open in [true, false, true] {
        handle_header(&mut h.app, HeaderAction::ToggleStatusPanel);
        assert!(h.app.file_panel_open());
        assert_eq!(h.app.store.backend.file_tabs.active_id.as_ref(), Some(&tab));
        handle_right_rail(&mut h.app, RightRailAction::OpenFileTab(tab.clone()));
        super::sync_right_rail_open(&mut h.app);
        assert_eq!(h.app.right_rail.is_visible(), open);
    }

    handle_header(&mut h.app, HeaderAction::CompactContext);
    assert!(h.app.store.is_compacting_session(Some(&sid)));
    handle_right_rail(&mut h.app, RightRailAction::ConfirmCompact);
    handle_header(&mut h.app, HeaderAction::CompactContext);

    let mut compacted = 0usize;
    h.poll_events_until(Duration::from_secs(3), |ev| {
        if matches!(ev, BridgeEvent::SessionCompacted { .. }) {
            compacted += 1;
        }
        compacted > 0
    });
    assert_eq!(compacted, 1, "double-clicking both compact entries must send exactly one RPC");
    assert!(!h.app.store.is_compacting_session(Some(&sid)), "error must release compact pending state");

    handle_right_rail(&mut h.app, RightRailAction::ConfirmCompact);
    assert!(h.app.store.is_compacting_session(Some(&sid)));

    handle_composer(&mut h.app, ComposerAction::Abort);
    assert!(h.app.store.is_aborting_session(Some(&sid)));
    handle_composer(&mut h.app, ComposerAction::Abort);
    assert!(h.app.store.answer_question(
        sid.clone(),
        "q-1".into(),
        Vec::new(),
        h.app.bridge.as_ref().unwrap()
    ));
    assert!(!h.app.store.answer_question(
        sid.clone(),
        "q-1".into(),
        Vec::new(),
        h.app.bridge.as_ref().unwrap()
    ));

    let mut aborted = 0usize;
    let mut answered = 0usize;
    h.poll_events_until(Duration::from_secs(3), |ev| {
        match ev {
            BridgeEvent::SessionAborted { .. } => aborted += 1,
            BridgeEvent::QuestionAnswered { .. } => answered += 1,
            _ => {}
        }
        aborted > 0 && answered > 0
    });
    assert_eq!(aborted, 1, "abort must deduplicate while in flight");
    assert_eq!(answered, 1, "answer_question must deduplicate while in flight");
    assert!(!h.app.store.is_aborting_session(Some(&sid)));
    let answer = PendingAction::AnswerQuestion {
        session_id: sid.clone(),
        item_id: "q-1".into(),
    };
    assert!(h.app.store.pending.action_errors.contains_key(&answer));
    assert!(
        h.app
            .store
            .begin_pending(PendingAction::StopBackgroundTask { session_id: sid, task_id: "q-1".into() })
    );
    assert!(h.app.store.pending.action_errors.contains_key(&answer));
    assert!(h.app.store.begin_pending(answer.clone()));
    assert!(!h.app.store.pending.action_errors.contains_key(&answer));
}

#[test]
fn per_session_buffering_derived_from_pending_actions_does_not_block_other_session() {
    let mut app = DesktopApp::new();
    app.store.backend.sync.bootstrap = Some(test_bootstrap());
    assert!(app.store.begin_pending(PendingAction::RewindSession("sess-a".into())));

    app.store.backend.prefs.selected_session_id = Some("sess-a".into());
    let next_rev = app.store.backend.sync.revision + 1;
    assert!(!app.store.apply_stream_frame(StreamEnvelope {
        revision: next_rev,
        event: StreamEvent::AppChanged { payload: test_bootstrap() },
    }));

    app.store.backend.prefs.selected_session_id = Some("sess-b".into());
    assert!(
        app.store.apply_stream_frame(StreamEnvelope {
            revision: next_rev + 1,
            event: StreamEvent::AppChanged { payload: test_bootstrap() },
        }),
        "session B frames must not be blocked by session A's rewind buffering"
    );
}

#[test]
fn rewind_completions_stay_scoped_across_sessions_reentry_and_same_batch() {
    let now = Instant::now();
    let mut app = DesktopApp::new();
    seed_test_store(&mut app.store);
    let sid_b = TEST_SESSION_ID.to_owned();
    app.last_session_id = Some(sid_b.clone());

    app.conversation.editing_message_id = Some("msg-b".into());
    app.conversation.inline_edit = rune::TextEdit::new("draft for B");
    app.conversation.inline_edit_request_seq = Some(20);
    let delta_rev = app.store.backend.sync.revision + 1;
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
    assert!(app.store.flush_pending_delta(), "B's pending_delta must not be cleared by A's rewind");
    sync_after_state_change(&mut app);

    assert_eq!(app.conversation.editing_message_id.as_deref(), Some("msg-b"));
    assert_eq!(app.conversation.inline_edit.text, "draft for B");
    assert_eq!(app.conversation.inline_edit_error, None);
    assert_eq!(app.conversation.inline_edit_request_seq, Some(20));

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
    sync_after_state_change(&mut app);
    assert_eq!(app.conversation.editing_message_id.as_deref(), Some("msg-b"));
    assert_eq!(app.conversation.inline_edit_request_seq, Some(20));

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
    sync_after_state_change(&mut app);
    assert_eq!(app.conversation.editing_message_id, None);
    assert_eq!(app.conversation.inline_edit_request_seq, None);
    assert_eq!(app.conversation.inline_edit_error, None);
}

#[test]
fn search_jump_binds_to_selection_and_invalidates_on_navigation_or_error() {
    let mut h = IsolatedAppHarness::seeded("d4-search-jump");
    let sid_a = TEST_SESSION_ID.to_owned();
    let sid_b = "sess-b-search".to_owned();
    let ws_key = workspace_key(TEST_WORKSPACE_ROOT);
    let mut sum_b = h.app.store.backend.sync.session.as_ref().unwrap().summary.clone();
    sum_b.thread_id = sid_b.clone();
    h.app
        .store
        .backend
        .sync
        .bootstrap
        .as_mut()
        .unwrap()
        .sessions_by_workspace
        .get_mut(&ws_key)
        .unwrap()
        .push(sum_b);

    h.app.store.backend.prefs.selected_session_id = Some(sid_b.clone());
    h.app.store.backend.sync.session = None;
    handle_sidebar(
        &mut h.app,
        SidebarAction::OpenSearchHit {
            session_id: sid_a.clone(),
            entry_id: "entry-target".into(),
        },
    );
    assert!(!h.app.search_landing.as_ref().unwrap().branch_requested);

    handle_sidebar(&mut h.app, SidebarAction::SelectSession(sid_b));
    assert!(h.app.search_landing.is_none());

    handle_sidebar(&mut h.app, SidebarAction::SelectSession(sid_a.clone()));
    h.drive_until(Duration::from_secs(2), |a| !a.store.pending.session_load.is_loading());
    h.app.store.apply_session_read_ok(test_session_read());
    h.app.store.pending.session_load = LoadStatus::Idle;
    sync_after_state_change(&mut h.app);
    assert!(!h.app.store.is_pending(&PendingAction::SwitchBranch(sid_a.clone())));

    seed_session_images(&mut h.app, 1, false);
    let session = h.app.store.backend.sync.session.as_mut().unwrap();
    let turn = std::sync::Arc::make_mut(&mut session.facts[0]);
    let HistoryItem::Message { id, text, .. } = &mut turn.items[0] else {
        unreachable!()
    };
    *id = "shared:text:0".into();
    *text = "1\n2\n3\n4\n5\n6\n7\n8\nneedle".into();
    h.app.store.refresh_timeline_cache();
    let annotation =
        |id: &str| crate::state::annotations::DraftAnnotation::new(id, "needle", "note", 16, 22, "", "");
    let shared = annotation("shared:text:0");
    h.app.store.add_annotation(shared.clone());
    h.app.store.add_annotation(annotation("other:text:0"));
    let mut read = test_session_read();
    read.history.turns = h.app.store.backend.sync.session.as_ref().unwrap().facts.clone();
    h.app.store.pending.latest_read_id = Some(1);
    h.app.store.apply_bridge_event(
        BridgeEvent::SessionRead {
            request_id: 1,
            session_id: sid_a.clone(),
            result: Ok(read),
        },
        None,
        Instant::now(),
    );
    assert_eq!(h.app.store.active_annotations(), &[shared]);
    h.app.store.backend.search_query = "old".into();
    h.app.store.backend.search_results = Some(vec![]);
    h.app.sidebar.search = rune::TextEdit::new("needle");
    handle_sidebar(&mut h.app, SidebarAction::SearchChanged);
    assert!(h.app.store.backend.search_results.is_none());
    h.app.store.apply_bridge_event(
        BridgeEvent::SessionsSearched { query: "old".into(), result: Ok(vec![]) },
        None,
        Instant::now(),
    );
    assert!(h.app.store.backend.search_results.is_none());
    handle_sidebar(
        &mut h.app,
        SidebarAction::OpenSearchHit {
            session_id: sid_a.clone(),
            entry_id: "shared".into(),
        },
    );
    assert!(h.app.search_landing.is_none());
    assert!(h.app.conversation.expanded_keys.contains("user:shared:text:0"));
    assert!(!h.app.store.is_pending(&PendingAction::SwitchBranch(sid_a.clone())));

    handle_sidebar(
        &mut h.app,
        SidebarAction::OpenSearchHit {
            session_id: sid_a.clone(),
            entry_id: "entry-live".into(),
        },
    );
    assert!(h.app.search_landing.as_ref().unwrap().branch_requested);
    assert!(h.app.store.is_pending(&PendingAction::SwitchBranch(sid_a)));
    assert_eq!(h.app.search_landing.as_ref().unwrap().entry_id, "entry-live");
    handle_sidebar(
        &mut h.app,
        SidebarAction::OpenSearchHit {
            session_id: TEST_SESSION_ID.into(),
            entry_id: "entry-next".into(),
        },
    );
    handle_sidebar(&mut h.app, SidebarAction::ClearSearch);
    let next = h.app.search_landing.as_ref().unwrap();
    assert!(!next.branch_requested);
    assert_eq!(next.entry_id, "entry-next");
    assert_eq!(next.query, "needle");
    handle_sidebar(&mut h.app, SidebarAction::SelectSession("sess-b-search".into()));
    assert!(h.app.search_landing.is_none());
}

#[test]
fn discover_models_invalidates_on_edit_protocol_switch_and_modal_close() {
    let mut h = IsolatedAppHarness::seeded("d5-discover");
    h.app.store.ui.settings_modal_open = true;

    handle_settings(&mut h.app, SettingsAction::OpenNewProvider);
    h.app.settings.provider_editor.as_mut().unwrap().base_url = rune::TextEdit::new("http://127.0.0.1:1/v1");
    handle_settings(&mut h.app, SettingsAction::DiscoverModels);
    let seq1 = h.app.store.pending.discovery.as_ref().unwrap().seq;
    assert!(h.app.store.pending.discovery.is_some());

    h.app.settings.provider_editor.as_mut().unwrap().provider_id = rune::TextEdit::new("my-provider");
    sync_after_state_change(&mut h.app);
    assert!(
        h.app.store.pending.discovery.is_none(),
        "editing provider_id must release fetching immediately"
    );

    h.poll_events_until(
        Duration::from_secs(3),
        |ev| matches!(ev, BridgeEvent::ModelsDiscovered { seq, .. } if *seq == seq1),
    );
    assert!(h.app.store.pending.discovery.is_none());
    assert_eq!(h.app.settings.provider_editor.as_ref().unwrap().failure, None);

    handle_settings(&mut h.app, SettingsAction::DiscoverModels);
    let seq2 = h.app.store.pending.discovery.as_ref().unwrap().seq;
    handle_settings(&mut h.app, SettingsAction::SetProviderProtocol(ProviderApiProtocol::Responses));
    assert!(h.app.store.pending.discovery.is_none());
    let stale = || BridgeEvent::ModelsDiscovered {
        provider_id: "my-provider".into(),
        seq: seq2,
        result: Ok(vec!["stale-model".into()]),
    };
    assert!(!h.app.store.apply_bridge_event(stale(), h.app.bridge.as_ref(), Instant::now()));
    sync_after_state_change(&mut h.app);
    assert!(h.app.settings.discovered_models.is_none());

    handle_settings(&mut h.app, SettingsAction::DiscoverModels);
    let seq3 = h.app.store.pending.discovery.as_ref().unwrap().seq;
    assert!(!h.app.store.apply_bridge_event(stale(), h.app.bridge.as_ref(), Instant::now()));
    assert_eq!(h.app.store.pending.discovery.as_ref().unwrap().seq, seq3);
    handle_settings(&mut h.app, SettingsAction::Close);
    assert!(h.app.store.pending.discovery.is_none());
    h.app.store.apply_bridge_event(
        BridgeEvent::ModelsDiscovered {
            provider_id: "my-provider".into(),
            seq: seq3,
            result: Ok(vec!["ghost-model".into()]),
        },
        h.app.bridge.as_ref(),
        Instant::now(),
    );
    sync_after_state_change(&mut h.app);
    assert!(h.app.settings.discovered_models.is_none());
}

#[test]
fn settings_saves_stay_scoped_across_mcp_and_concurrent_instructions_targets() {
    let mut app = DesktopApp::new();
    seed_test_store(&mut app.store);
    app.store.ui.settings_modal_open = true;

    app.settings.mcp_editor = Some(McpFormState::new_blank());
    app.settings.mcp_editor.as_mut().unwrap().server_id = rune::TextEdit::new("mcp-b");
    app.store.apply_bridge_event(
        BridgeEvent::McpSaved {
            workspace_root: None,
            server_id: "mcp-a".into(),
            result: Ok(Vec::new()),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert!(app.settings.mcp_editor.is_some(), "MCP A completion must not close MCP B editor");
    app.store.apply_bridge_event(
        BridgeEvent::McpSaved {
            workspace_root: None,
            server_id: "mcp-b".into(),
            result: Err(RpcError::new("previous save failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.settings.mcp_editor.as_ref().unwrap().save, McpSave::Idle);
    assert!(app.store.ui.toasts.iter().any(|toast| toast.message == "previous save failed"));

    let toast_count = app.store.ui.toasts.len();
    handle_settings(&mut app, SettingsAction::CloseMcpEditor);
    handle_settings(&mut app, SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Mcp));
    app.store.apply_bridge_event(
        BridgeEvent::McpSaved {
            workspace_root: None,
            server_id: "mcp-a".into(),
            result: Err(RpcError::new("closed editor save failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.settings.mcp_list_error.as_deref(), Some("closed editor save failed"));
    assert_eq!(
        app.store.ui.toasts.len(),
        toast_count,
        "on-page MCP failure must not duplicate as a toast"
    );
    handle_settings(
        &mut app,
        SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Appearance),
    );
    handle_settings(&mut app, SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Mcp));
    assert_eq!(app.settings.mcp_list_error.as_deref(), Some("closed editor save failed"));
    handle_settings(&mut app, SettingsAction::RetryLoadMcp);
    assert_eq!(app.settings.mcp_list_error, None);

    handle_settings(
        &mut app,
        SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Appearance),
    );
    app.store.apply_bridge_event(
        BridgeEvent::McpSaved {
            workspace_root: None,
            server_id: "mcp-a".into(),
            result: Err(RpcError::new("off-tab save failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.settings.mcp_list_error, None);
    assert!(app.store.ui.toasts.iter().any(|toast| toast.message == "off-tab save failed"));

    app.store.backend.instructions.insert(
        None,
        TextDocument {
            path: "AGENTS.md".into(),
            content: "old".into(),
        },
    );
    let global = PendingAction::SaveInstructions(None);
    let project = PendingAction::SaveInstructions(Some(workspace_key("D:/proj")));
    assert!(app.store.begin_pending(global.clone()));
    sync_after_state_change(&mut app);
    assert!(
        app.store.is_pending(&global),
        "sync_instruction_draft must not prematurely clear instructions saving state"
    );

    let seq_global = app.store.begin_save_instructions(None);
    assert!(app.store.begin_pending(project.clone()));
    let seq_proj = app.store.begin_save_instructions(Some("D:/proj"));
    assert!(seq_proj > seq_global);
    assert!(app.store.apply_bridge_event(
        BridgeEvent::InstructionsSaved {
            workspace_root: None,
            seq: seq_global,
            result: Ok(TextDocument {
                path: "AGENTS.md".into(),
                content: "global-updated".into(),
            }),
        },
        None,
        Instant::now(),
    ));
    assert_eq!(
        app.store.backend.instructions.get(&None).map(|d| d.content.as_str()),
        Some("global-updated")
    );
    sync_after_state_change(&mut app);
    let draft = &app.settings.instructions_drafts[&None];
    assert_eq!(draft.saved, "global-updated");
    assert_eq!(draft.editor.text, "old");

    assert!(!app.store.is_pending(&global));
    assert!(app.store.is_pending(&project));
    assert!(app.store.begin_pending(global.clone()));
    let seq_global_2 = app.store.begin_save_instructions(None);
    assert!(seq_global_2 > seq_global);
    assert!(!app.store.apply_bridge_event(
        BridgeEvent::InstructionsSaved {
            workspace_root: None,
            seq: seq_global,
            result: Ok(TextDocument {
                path: "AGENTS.md".into(),
                content: "stale-global".into(),
            }),
        },
        None,
        Instant::now(),
    ));
    assert!(app.store.is_pending(&global));
    assert_eq!(
        app.store.backend.instructions.get(&None).map(|d| d.content.as_str()),
        Some("global-updated")
    );
}

#[test]
fn settings_close_waits_for_every_save_item() {
    fn assert_blocked(label: &str, configure: impl FnOnce(&mut DesktopApp)) {
        let mut app = DesktopApp::new();
        seed_test_store(&mut app.store);
        app.store.open_settings();
        configure(&mut app);
        assert!(app.store.pending.has_pending_settings_save(), "{label} must be tracked as pending");
        handle_settings(&mut app, SettingsAction::Close);
        assert!(app.store.ui.settings_modal_open, "{label} must block closing Settings");
        assert!(
            app.store
                .ui
                .toasts
                .iter()
                .any(|toast| toast.message == "请等待当前设置保存完成后再关闭。"),
            "{label} must tell the user why Settings stayed open"
        );
    }
    assert_blocked("save provider", |app| {
        assert!(app.store.begin_pending(PendingAction::SaveProvider("p".into())));
    });
    assert_blocked("remove provider", |app| {
        assert!(app.store.begin_pending(PendingAction::RemoveProvider("p".into())));
    });
    assert_blocked("save web search", |app| {
        assert!(app.store.begin_pending(PendingAction::SaveWebSearch));
    });
    assert_blocked("save mcp", |app| {
        assert!(app.store.begin_pending(PendingAction::SaveMcp("mcp-a".into())));
    });
    assert_blocked("save instructions", |app| {
        assert!(app.store.begin_pending(PendingAction::SaveInstructions(None)));
    });
    assert_blocked("web search reply", |app| {
        app.store.pending.web_search_saving = Some((1, 0));
    });
    assert_blocked("instructions reply", |app| {
        app.store
            .pending
            .settings_completions
            .push(crate::state::SettingsCompletion::InstructionsSaved {
                target: None,
                content: String::new(),
            });
    });
    assert_blocked("remove mcp", |app| {
        assert!(app.store.begin_pending(PendingAction::RemoveMcp("mcp-a".into())));
    });
    assert_blocked("pending completion", |app| {
        app.store
            .pending
            .settings_completions
            .push(crate::state::SettingsCompletion::ProviderSaved("p".into()));
    });

    let mut app = DesktopApp::new();
    seed_test_store(&mut app.store);
    app.store.open_settings();
    assert!(app.store.begin_pending(PendingAction::SaveProvider("p".into())));
    app.store.finish_pending(&PendingAction::SaveProvider("p".into()));
    handle_settings(&mut app, SettingsAction::Close);
    assert!(!app.store.ui.settings_modal_open, "settled saves allow closing Settings");

    app.store.open_settings();
    handle_settings(&mut app, SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Subagents));
    app.store.pending.subagent_settings_seq = Some(1);
    app.store.apply_bridge_event(
        BridgeEvent::SubagentSettings {
            seq: 1,
            result: Err(RpcError::new("subagent read failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.store.pending.subagent_settings_error.as_deref(), Some("subagent read failed"));
    assert!(app.store.ui.toasts.iter().all(|toast| toast.message != "subagent read failed"));

    app.store.pending.subagent_settings_seq = Some(2);
    app.store.ui.subagent_draft = Some(protocol::SubagentSettings::default());
    app.store.apply_bridge_event(
        BridgeEvent::SubagentSettings {
            seq: 2,
            result: Err(RpcError::new("subagent on-tab save failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.store.pending.subagent_settings_error.as_deref(), Some("subagent on-tab save failed"));
    assert!(app.store.ui.toasts.iter().all(|toast| toast.message != "subagent on-tab save failed"));

    handle_settings(
        &mut app,
        SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Appearance),
    );
    app.store.pending.subagent_settings_seq = Some(3);
    app.store.apply_bridge_event(
        BridgeEvent::SubagentSettings {
            seq: 3,
            result: Err(RpcError::new("subagent off-tab save failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.store.pending.subagent_settings_error.as_deref(), Some("subagent off-tab save failed"));
    assert!(app.store.ui.toasts.iter().any(|toast| toast.message == "subagent off-tab save failed"));

    app.store.ui.subagent_draft = None;
    app.store.pending.subagent_settings_seq = Some(4);
    handle_settings(&mut app, SettingsAction::Close);
    assert!(!app.store.ui.settings_modal_open, "reading subagent settings allows closing Settings");
    app.store.apply_bridge_event(
        BridgeEvent::SubagentSettings {
            seq: 4,
            result: Err(RpcError::new("subagent closed read failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert!(app.store.ui.toasts.iter().all(|toast| toast.message != "subagent closed read failed"));

    app.store.pending.subagent_settings_seq = Some(5);
    app.store.ui.subagent_draft = Some(protocol::SubagentSettings::default());
    app.store.apply_bridge_event(
        BridgeEvent::SubagentSettings {
            seq: 5,
            result: Err(RpcError::new("subagent save failed")),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert_eq!(app.store.pending.subagent_settings_error.as_deref(), Some("subagent save failed"));
    assert!(
        app.store.ui.toasts.iter().any(|toast| toast.message == "subagent save failed"),
        "background subagent save failure must still notify after Settings closes"
    );

    app.store.open_settings();
    assert!(app.store.begin_pending(PendingAction::SaveWebSearch));
    app.store.pending.web_search_saving = Some((2, 0));
    app.settings.web_search_key = rune::TextEdit::new("unsaved-key");
    let failed = |seq| BridgeEvent::WebSearchSaved {
        seq,
        result: Err(RpcError::new("save failed")),
    };
    assert!(!app.store.apply_bridge_event(failed(1), None, Instant::now()));
    assert!(app.store.is_pending(&PendingAction::SaveWebSearch));
    assert!(app.store.apply_bridge_event(failed(2), None, Instant::now()));
    sync_after_state_change(&mut app);
    assert_eq!(app.settings.web_search_key.text, "unsaved-key");
    handle_settings(&mut app, SettingsAction::Close);
    assert!(!app.store.ui.settings_modal_open, "failed web search save allows closing Settings");
}

#[test]
fn subagent_fallback_can_be_saved_without_edits() {
    let mut h = IsolatedAppHarness::start("subagent-fallback", false);
    let config = h._tmp.0.join("home").join("subagents.json");
    std::fs::write(
        &config,
        r#"{"mcp":["missing"],"forkContext":true,"skills":false,"locked":["fork_context","skills"]}"#,
    )
    .unwrap();
    handle_settings(
        &mut h.app,
        SettingsAction::SelectSection(crate::ui::settings::SettingsSection::Subagents),
    );
    h.drive_until(Duration::from_secs(5), |app| app.store.pending.subagent_settings_seq.is_none());
    let options = h.app.store.backend.subagent_options.as_ref().expect("loaded");
    assert!(options.notice.is_some());
    assert_eq!(options.settings.skills, Some(false));
    assert_eq!(options.settings.mcp, Some(std::collections::BTreeSet::new()));
    assert!(h.app.store.ui.subagent_draft.is_none());
    let resolved = options.settings.clone();
    handle_settings(&mut h.app, SettingsAction::EditSubagents(Box::new(resolved.clone())));
    assert!(h.app.store.pending.subagent_settings_seq.is_some());
    h.drive_until(Duration::from_secs(5), |app| app.store.pending.subagent_settings_seq.is_none());
    assert!(h.app.store.backend.subagent_options.as_ref().unwrap().notice.is_none());
    assert!(h.app.store.ui.subagent_draft.is_none());
    let saved: protocol::SubagentSettings = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    assert_eq!(saved, resolved);
    let mut latest = resolved;
    latest.skills = Some(true);
    handle_settings(&mut h.app, SettingsAction::EditSubagents(Box::new(latest.clone())));
    latest.skills = Some(false);
    handle_settings(&mut h.app, SettingsAction::EditSubagents(Box::new(latest.clone())));
    h.app.store.open_settings();
    handle_settings(&mut h.app, SettingsAction::Close);
    assert!(!h.app.store.ui.settings_modal_open);
    h.drive_until(Duration::from_secs(5), |app| app.store.pending.subagent_settings_seq.is_none());
    assert!(h.app.store.ui.subagent_draft.is_none());
    let persisted: protocol::SubagentSettings =
        serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    assert_eq!(persisted, latest);
}

#[test]
fn session_image_loading_caps_working_set_at_32_and_stays_idle() {
    let mut h = IsolatedAppHarness::seeded("d6-image-cap");
    let sid = TEST_SESSION_ID.to_owned();
    h.app.last_session_id = Some(sid.clone());
    seed_session_images(&mut h.app, 60, false);

    for i in 20..60usize {
        handle_conversation(
            &mut h.app,
            ConversationAction::ImageVisibilityChanged {
                session_id: sid.clone(),
                slot_key: format!("m-img-{i:02}:0"),
                image_id: format!("img-{i:02}"),
                visible: true,
            },
        );
    }
    for _ in 0..20 {
        sync_after_state_change(&mut h.app);
        ensure_data_loaded(&mut h.app);
        let decodes: Vec<ImageDecodeKey> = h.app.images.pending_decode_keys.iter().cloned().collect();
        for key in decodes {
            h.app.store.apply_bridge_event(
                BridgeEvent::ImageDecoded { key, result: Ok((2, 2, vec![255; 16])) },
                h.app.bridge.as_ref(),
                Instant::now(),
            );
        }
    }
    assert_eq!(h.app.images.session_pixels_map().len(), 32, "cache must stay bounded at 32");
    for round in 0..5 {
        sync_after_state_change(&mut h.app);
        ensure_data_loaded(&mut h.app);
        assert!(h.app.images.pending_decode_keys.is_empty(), "idle round {round} triggered decodes");
    }
}

#[test]
fn session_image_duplicate_slots_failures_retry_and_post_delete_isolation() {
    let mut h = IsolatedAppHarness::seeded("d6-image-edge");
    let sid = TEST_SESSION_ID.to_owned();
    h.app.last_session_id = Some(sid.clone());
    seed_session_images(&mut h.app, 2, true);

    for (slot, vis) in [("m-img-01:0", true), ("m-img-dup:0", true), ("m-img-01:0", false)] {
        handle_conversation(
            &mut h.app,
            ConversationAction::ImageVisibilityChanged {
                session_id: sid.clone(),
                slot_key: slot.into(),
                image_id: "img-01".into(),
                visible: vis,
            },
        );
    }
    assert!(h.app.images.visible_image_slots.iter().any(|(_, _, iid)| iid == "img-01"));

    let bad_draft_key = ImageDecodeKey::DraftThumb(1);
    h.app.images.pending_decode_keys.insert(bad_draft_key.clone());
    assert!(h.app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: bad_draft_key.clone(),
            result: Err("corrupt png".into())
        },
        h.app.bridge.as_ref(),
        Instant::now(),
    ));
    sync_after_state_change(&mut h.app);
    assert!(!h.app.images.pending_decode_keys.contains(&bad_draft_key));
    assert!(h.app.images.failed_decode_keys.contains(&bad_draft_key));

    handle_conversation(
        &mut h.app,
        ConversationAction::ImageVisibilityChanged {
            session_id: sid.clone(),
            slot_key: "m-img-00:0".into(),
            image_id: "img-00".into(),
            visible: true,
        },
    );
    sync_after_state_change(&mut h.app);
    ensure_data_loaded(&mut h.app);
    let img00_inline = ImageDecodeKey::SessionInline {
        session_id: sid.clone(),
        image_id: "img-00".into(),
    };
    assert!(h.app.images.pending_decode_keys.contains(&img00_inline));
    h.app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: img00_inline.clone(),
            result: Err("bad data".into()),
        },
        h.app.bridge.as_ref(),
        Instant::now(),
    );
    sync_after_state_change(&mut h.app);
    ensure_data_loaded(&mut h.app);
    assert!(
        !h.app.images.pending_decode_keys.contains(&img00_inline),
        "failed image must not retry infinitely"
    );
    assert!(h.app.images.failed_decode_keys.contains(&img00_inline));

    handle_conversation(
        &mut h.app,
        ConversationAction::OpenImage {
            session_id: sid.clone(),
            image: ImageAttachment {
                id: "img-00".into(),
                name: "pic-00.png".into(),
                mime_type: "image/png".into(),
                width: 4,
                height: 4,
            },
        },
    );
    assert!(!h.app.images.failed_decode_keys.contains(&img00_inline));
    assert!(h.app.image_lightbox.is_some());

    h.app.store.backend.sync.bootstrap.as_mut().unwrap().sessions_by_workspace.clear();
    h.app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: ImageDecodeKey::SessionInline {
                session_id: sid.clone(),
                image_id: "late-img".into(),
            },
            result: Ok((2, 2, vec![1; 16])),
        },
        h.app.bridge.as_ref(),
        Instant::now(),
    );
    sync_after_state_change(&mut h.app);
    assert!(!h.app.images.session_pixels_map().contains_key(&(sid, "late-img".into())));
}

#[test]
fn hidden_group_capsule_prunes_stale_rect_and_blocks_reopen() {
    let mut app = DesktopApp::new();
    seed_test_store(&mut app.store);
    app.store.new_task(Some(crate::state::tests::TEST_WORKSPACE_ROOT.into()), None);
    let ws = crate::state::workspace::workspace_key(crate::state::tests::TEST_WORKSPACE_ROOT);
    let system_only = vec![protocol::ContextModule {
        id: "system".into(),
        group: protocol::ContextGroup::Instructions,
        label: "系统提示词".into(),
        detail: String::new(),
        tokens: 100,
        locked: true,
        enabled: true,
    }];
    app.store.backend.context_preview.insert(ws, system_only);
    assert!(crate::ui::composer::capsule_visible(
        &app.store,
        crate::ui::composer::CapsulePopover::Group(protocol::ContextGroup::Instructions),
    ));
    let empty_skills = crate::ui::composer::CapsulePopover::Group(protocol::ContextGroup::Skills);
    app.composer.open_capsule = Some(empty_skills);
    app.composer.hovered_capsule = Some(empty_skills);
    app.composer.capsule_rects.push((empty_skills, [10.0, 10.0, 60.0, 24.0]));
    app.composer
        .capsule_rects
        .push((crate::ui::composer::CapsulePopover::Project, [0.0, 0.0, 60.0, 24.0]));

    app.composer.close_empty_group_popover(&app.store, true);
    assert_eq!(app.composer.open_capsule, None);
    assert_eq!(app.composer.hovered_capsule, None);
    assert_eq!(app.composer.capsule_rects.len(), 1);
    assert_eq!(app.composer.capsule_rects[0].0, crate::ui::composer::CapsulePopover::Project);

    handle_composer(&mut app, crate::ui::composer::ComposerAction::ToggleCapsulePopover(empty_skills));
    handle_composer(
        &mut app,
        crate::ui::composer::ComposerAction::ToggleCapsulePopover(
            crate::ui::composer::CapsulePopover::Group(protocol::ContextGroup::Tools),
        ),
    );
    assert_eq!(app.composer.open_capsule, None);
}

#[test]
fn image_cache_budget_protects_visible_and_close_lightbox_clears_pixels() {
    let mut app = DesktopApp::new();
    seed_test_store(&mut app.store);
    let sid = TEST_SESSION_ID.to_owned();
    let visible_key = (sid.clone(), "img-vis".into());
    app.images.set_slot_visible(sid.clone(), "m0:0".into(), "img-vis".into(), true);
    app.images.session_pixels.insert_with_budget(
        &visible_key,
        rune::Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]),
        4 * 1024 * 1024,
        32,
        24 * 1024 * 1024,
        |_| false,
    );
    for idx in 0..8 {
        let k = (sid.clone(), format!("img-{idx}"));
        app.images.session_pixels.insert_with_budget(
            &k,
            rune::Pixels::from_rgba(1, 1, vec![0, 0, 0, 255]),
            4 * 1024 * 1024,
            32,
            24 * 1024 * 1024,
            |cand| cand == &visible_key,
        );
    }
    assert!(
        app.images.session_pixels.contains_key(&visible_key),
        "visible image must survive eviction"
    );
    assert!(app.images.session_pixel_bytes() <= 24 * 1024 * 1024);

    let lb_key = ImageDecodeKey::SessionLightbox {
        session_id: sid,
        image_id: "img-vis".into(),
    };
    app.image_lightbox = Some(crate::ui::ImageLightboxState {
        key: lb_key.clone(),
        name: "v.png".into(),
        dimensions: Some((1, 1)),
        pixels: None,
    });
    app.store.apply_bridge_event(
        BridgeEvent::ImageDecoded {
            key: lb_key.clone(),
            result: Ok((1, 1, vec![0, 0, 0, 255])),
        },
        None,
        Instant::now(),
    );
    sync_after_state_change(&mut app);
    assert!(app.images.lightbox_pixels(&lb_key).is_some());
    assert!(app.image_lightbox.as_ref().unwrap().pixels.is_some());
    app.close_lightbox();
    assert!(app.image_lightbox.is_none());
    assert!(app.images.lightbox_pixels(&lb_key).is_none());

    let stale_key = (TEST_SESSION_ID.to_owned(), "img-vis".to_owned());
    app.window_minimized = true;
    app.store.ui.reload_image_queue.push(ImageDecodeKey::SessionInline {
        session_id: stale_key.0.clone(),
        image_id: stale_key.1.clone(),
    });
    sync_after_state_change(&mut app);
    assert!(!app.images.session_pixels.contains_key(&stale_key));
    assert!(app.images.pending_decode_keys.is_empty());
    assert!(app.images_deferred_while_minimized);
}
