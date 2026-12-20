use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::harness::{
    BackendClient, DEFAULT_TIMEOUT, MockModelServer, ScriptedResponse, TINY_PNG_DATA_URL, TestEnv,
    messages_text_sse, messages_tools_sse, provider_config_json, write_test_mcp_script,
};

#[tokio::test]
async fn stream_fault_recovery_and_truncation_invariants() {
    let env = TestEnv::new("fault-invariants");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();

    server.enqueue(ScriptedResponse::json_with_headers(
        429,
        vec![("retry-after-ms", "10")],
        json!({ "error": { "code": "rate_limit_exceeded", "message": "slow down" } }),
    ));
    server.enqueue(ScriptedResponse::sse_truncated_drop(vec![
        format!(
            "data: {}\n\n",
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 50, "output_tokens": 1 } } })
        ),
        format!(
            "data: {}\n\n",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "TRANSIENT_GARBAGE" } })
        ),
    ]));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "CLEAN_RECOVERED_ANSWER",
        60,
        0,
        20,
        "end_turn",
    )));

    server.enqueue(ScriptedResponse::sse(vec![
        format!(
            "data: {}\n\n",
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 80, "output_tokens": 1 } } })
        ),
        format!(
            "data: {}\n\n",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "FAILED_PARTIAL_LEAK" } })
        ),
        format!(
            "data: {}\n\n",
            json!({ "type": "error", "error": { "code": "insufficient_quota", "message": "quota exhausted" } })
        ),
    ]));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "POST_FAILURE_OK", 90, 0, 15, "end_turn")));

    server.enqueue(ScriptedResponse::json_with_headers(
        429,
        vec![("retry-after", "120")],
        json!({ "error": { "code": "rate_limit_exceeded", "message": "too long wait" } }),
    ));

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        Some("cut off"),
        vec![("trunc_call", "write", json!({ "path": "should_not_exist.txt", "content": "bad" }))],
        100,
        40,
        "max_tokens",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "RECOVERED_AFTER_TRUNCATION",
        140,
        0,
        20,
        "end_turn",
    )));
    for _ in 0..4 {
        server.enqueue(ScriptedResponse::sse(messages_text_sse(
            None,
            "still truncated",
            160,
            0,
            40,
            "max_tokens",
        )));
    }

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;

    let session_id = client
        .start_session(&ws, "local", "demo", None, "trigger transient retry", vec![], vec![])
        .await;
    let settled1 = client.wait_settled(&session_id).await;
    assert_eq!(settled1.pointer("/summary/status").and_then(Value::as_str), Some("completed"));
    let events1 = client.drain_events();
    assert!(
        events1
            .iter()
            .any(|e| e.pointer("/payload/method").and_then(Value::as_str) == Some("message/discarded")),
        "retry after partial output must emit message/discarded"
    );
    let read1 = client.read_session(&session_id).await;
    let read1_text = read1.to_string();
    assert!(read1_text.contains("CLEAN_RECOVERED_ANSWER"));
    assert!(
        !read1_text.contains("TRANSIENT_GARBAGE"),
        "discarded partial output must not persist in history"
    );

    client.submit(&session_id, "trigger quota fail").await;
    let settled2 = client.wait_settled(&session_id).await;
    assert_eq!(settled2.pointer("/summary/status").and_then(Value::as_str), Some("failed"));

    client.submit(&session_id, "continue after failure").await;
    let settled3 = client.wait_settled(&session_id).await;
    assert_eq!(settled3.pointer("/summary/status").and_then(Value::as_str), Some("completed"));

    let reqs_after_3 = server.model_requests();
    let req_continue = reqs_after_3.last().expect("continue request").body.to_string();
    assert!(
        !req_continue.contains("FAILED_PARTIAL_LEAK"),
        "failed partial assistant message must never enter subsequent model context"
    );

    let start_fast_fail = std::time::Instant::now();
    client.submit(&session_id, "trigger long retry-after").await;
    let settled4 = client.wait_settled(&session_id).await;
    assert_eq!(settled4.pointer("/summary/status").and_then(Value::as_str), Some("failed"));
    assert!(
        start_fast_fail.elapsed().as_secs() < 10,
        "Retry-After exceeding cap must fail promptly without sleeping"
    );

    client.submit(&session_id, "trigger truncated tool").await;
    let settled5 = client.wait_settled(&session_id).await;
    assert_eq!(settled5.pointer("/summary/status").and_then(Value::as_str), Some("completed"));
    assert!(
        !env.workspace.join("should_not_exist.txt").exists(),
        "truncated tool call must never execute side effects"
    );
    let read5 = client.read_session(&session_id).await;
    assert!(
        read5.to_string().contains("RECOVERED_AFTER_TRUNCATION"),
        "single max_tokens truncation should auto-continue and recover"
    );

    client.submit(&session_id, "trigger repeated truncation").await;
    let settled6 = client.wait_settled(&session_id).await;
    assert_eq!(
        settled6.pointer("/summary/status").and_then(Value::as_str),
        Some("failed"),
        "repeated max_tokens beyond continuation cap must fail cleanly"
    );

    client.shutdown().await;
}

#[tokio::test]
async fn abort_delete_persistence_and_focus_invariants() {
    let env = TestEnv::new("lifecycle-invariants");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;

    let abort_gate = Arc::new(Notify::new());
    server.enqueue(ScriptedResponse::sse_gated(
        messages_text_sse(None, "partial before abort", 50, 0, 10, "end_turn"),
        Arc::clone(&abort_gate),
    ));
    let s_abort = client.start_session(&ws, "local", "demo", None, "will abort", vec![], vec![]).await;
    server.wait_for_request_count(1).await;
    let busy_remove_err = client.rpc_err("workspace.remove", json!({ "workspaceRoot": ws })).await;
    assert!(!busy_remove_err.is_empty(), "workspace.remove must reject while a session is running");
    client.rpc_ok("session.abort", json!({ "sessionId": s_abort })).await;
    let aborted = client.wait_settled(&s_abort).await;
    assert_eq!(aborted.pointer("/summary/status").and_then(Value::as_str), Some("stopped"));
    abort_gate.notify_one();

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("abort_slow_bash", "bash", json!({ "command": "sleep 30" }))],
        60,
        20,
        "tool_use",
    )));
    client.submit(&s_abort, "run slow bash then abort").await;
    client
        .wait_event(DEFAULT_TIMEOUT, |frame| {
            frame.get("sessionId").and_then(Value::as_str) == Some(s_abort.as_str())
                && frame.pointer("/payload/method").and_then(Value::as_str) == Some("item/updated")
                && frame.pointer("/payload/params/item/type").and_then(Value::as_str) == Some("tool")
                && frame.pointer("/payload/params/item/status").and_then(Value::as_str) == Some("running")
        })
        .await;
    let tool_abort_started = std::time::Instant::now();
    client.rpc_ok("session.abort", json!({ "sessionId": s_abort })).await;
    let tool_aborted = client.wait_settled(&s_abort).await;
    assert_eq!(tool_aborted.pointer("/summary/status").and_then(Value::as_str), Some("stopped"));
    assert!(
        tool_abort_started.elapsed().as_secs() < 10,
        "aborting a running bash tool must terminate promptly"
    );

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![(
            "abort_pending_ask",
            "ask_user_question",
            json!({
                "questions": [{
                    "id": "q_abort",
                    "question": "Pending question to abort",
                    "options": [{ "label": "yes" }, { "label": "no" }]
                }]
            }),
        )],
        70,
        20,
        "tool_use",
    )));
    client.submit(&s_abort, "ask then abort").await;
    client
        .wait_event(DEFAULT_TIMEOUT, |frame| {
            frame.get("type").and_then(Value::as_str) == Some("session_changed")
                && frame.get("sessionId").and_then(Value::as_str) == Some(s_abort.as_str())
                && frame.pointer("/payload/pendingQuestion/itemId").and_then(Value::as_str).is_some()
        })
        .await;
    let _ = client.drain_events();
    client.rpc_ok("session.abort", json!({ "sessionId": s_abort })).await;
    let stopping_frame = client
        .wait_event(DEFAULT_TIMEOUT, |frame| {
            frame.get("type").and_then(Value::as_str) == Some("session_changed")
                && frame.get("sessionId").and_then(Value::as_str) == Some(s_abort.as_str())
                && frame.pointer("/payload/phase").and_then(Value::as_str) == Some("stopping")
        })
        .await;
    assert!(
        stopping_frame.pointer("/payload/pendingQuestion").is_some_and(Value::is_null),
        "stopping phase must immediately clear pendingQuestion: {stopping_frame}"
    );
    let ask_aborted = client.wait_settled(&s_abort).await;
    assert_eq!(ask_aborted.pointer("/summary/status").and_then(Value::as_str), Some("stopped"));

    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "CONTINUED_AFTER_TOOL_AND_QUESTION_ABORTS",
        90,
        0,
        20,
        "end_turn",
    )));
    client.submit(&s_abort, "continue after aborts").await;
    let continued = client.wait_settled(&s_abort).await;
    assert_eq!(
        continued.pointer("/summary/status").and_then(Value::as_str),
        Some("completed"),
        "session must recover cleanly after stream/tool/question aborts"
    );

    let delete_gate = Arc::new(Notify::new());
    server.enqueue(ScriptedResponse::sse_gated(
        messages_text_sse(None, "partial before delete", 50, 0, 10, "end_turn"),
        Arc::clone(&delete_gate),
    ));
    let expected_del_reqs = server.model_requests().len() + 1;
    let s_del = client
        .start_session(
            &ws,
            "local",
            "demo",
            None,
            "will delete while running",
            vec![json!({ "name": "del.png", "dataUrl": TINY_PNG_DATA_URL })],
            vec![],
        )
        .await;
    server.wait_for_request_count(expected_del_reqs).await;
    let del_images = env.home.join("sessions").join("images").join(&s_del);
    assert!(del_images.exists(), "session images must be persisted before model I/O");

    client.rpc_ok("session.delete", json!({ "sessionId": s_del })).await;
    delete_gate.notify_one();
    client.rpc_err("session.read", json!({ "sessionId": s_del })).await;
    assert!(!del_images.exists(), "deleted session images directory must be removed");

    let focus_gate = Arc::new(Notify::new());
    server.enqueue(ScriptedResponse::sse_gated(
        messages_text_sse(None, "unfocused stream delta", 50, 0, 10, "end_turn"),
        Arc::clone(&focus_gate),
    ));
    let expected_focus_reqs = server.model_requests().len() + 1;
    let s_unfocused = client
        .start_session(&ws, "local", "demo", None, "check focus filter", vec![], vec![])
        .await;
    client.rpc_ok("session.focus", json!({ "sessionId": s_abort })).await;
    let _ = client.drain_events();
    server.wait_for_request_count(expected_focus_reqs).await;
    focus_gate.notify_one();
    client.wait_settled(&s_unfocused).await;

    let unfocused_events = client.drain_events();
    let leaked_delta = unfocused_events.iter().any(|e| {
        e.get("sessionId").and_then(Value::as_str) == Some(s_unfocused.as_str())
            && e.pointer("/payload/method").and_then(Value::as_str) == Some("item/textDelta")
    });
    assert!(!leaked_delta, "non-focused session must suppress high-frequency TextDelta frames");

    client.rpc_ok("workspace.remove", json!({ "workspaceRoot": ws })).await;
    let boot_removed = client.bootstrap().await;
    assert!(
        boot_removed.get("workspaces").and_then(Value::as_array).is_some_and(Vec::is_empty),
        "removed workspace must disappear from bootstrap"
    );
    let detached_err = client
        .rpc_err("session.rename", json!({ "sessionId": s_abort, "name": "Detached Rename" }))
        .await;
    assert!(
        detached_err.contains("项目不存在或已移除"),
        "registered-only RPC on detached session must fail: {detached_err}"
    );
    let boot_after_rejected = client.bootstrap().await;
    assert!(
        boot_after_rejected.pointer(&format!("/sessionStates/{s_abort}")).is_none(),
        "rejected RequireRegistered open must not insert detached session into LRU cache: {boot_after_rejected}"
    );
    client.read_session(&s_abort).await;

    client.rpc_ok("workspace.add", json!({ "root": ws })).await;
    let boot_readded = client.bootstrap().await;
    assert!(
        boot_readded.to_string().contains(&s_abort),
        "re-adding workspace must restore historical sessions in bootstrap"
    );

    client.rpc_ok("app.saveDraft", json!({
        "sessionKey": s_abort, "draftJson": {"text": "unsent", "images": [], "files": [], "annotations": []}
    })).await;
    client
        .rpc_ok("app.savePrefs", json!({ "prefsJson": {"theme": "dark", "selectedSessionId": s_abort} }))
        .await;
    server.assert_no_protocol_violations();
    client.shutdown().await;

    let mut restarted = BackendClient::spawn(&env.home).await;
    let history = restarted.read_session(&s_abort).await;
    assert!(history.to_string().contains("CONTINUED_AFTER_TOOL_AND_QUESTION_ABORTS"));
    let boot = restarted.bootstrap().await;
    assert_eq!(boot["drafts"][&s_abort]["text"], "unsent");
    assert_eq!(boot["uiPrefs"]["theme"], "dark");
    assert_eq!(boot["uiPrefs"]["selectedSessionId"], s_abort);
    restarted.rpc_ok("app.removeDrafts", json!({ "sessionKeys": [s_abort] })).await;
    let boot = restarted.bootstrap().await;
    assert!(boot["drafts"][&s_abort].is_null());
    restarted.shutdown().await;
}

#[tokio::test]
async fn session_cache_lru_eviction_invariants() {
    let env = TestEnv::new("lru-eviction");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();

    let busy_gate = Arc::new(Notify::new());
    server.enqueue(ScriptedResponse::sse_gated(
        messages_text_sse(None, "BUSY_SESSION_ANSWER", 60, 0, 15, "end_turn"),
        Arc::clone(&busy_gate),
    ));
    server.set_fallback(|_, _| {
        ScriptedResponse::sse(messages_text_sse(None, "IDLE_SESSION_OK", 40, 0, 10, "end_turn"))
    });

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;

    // Start the busy session first so it is the oldest entry in SessionCache and must not be evicted while running.
    let busy_id = client
        .start_session(&ws, "local", "demo", None, "BUSY_SESSION_PROMPT", vec![], vec![])
        .await;
    server.wait_for_request_count(1).await;

    // Dynamically probe until SessionCache reaches capacity and triggers its first LRU eviction.
    const MAX_CACHE_PROBE: usize = 64;
    let mut idle_ids: Vec<String> = Vec::new();
    let mut evicted_turns_before = Value::Null;
    let mut evicted_rev_before = 0u64;
    let mut detected_capacity = None;
    let mut after_states = serde_json::Map::new();
    for idx in 0..MAX_CACHE_PROBE {
        if idle_ids.len() >= 2 {
            // Keep idle[0] MRU before each insert so idle[1] stays the oldest un-refreshed idle candidate.
            let refreshed = client.read_session(&idle_ids[0]).await;
            assert!(
                refreshed.get("context").is_some_and(|v| !v.is_null()),
                "refreshed idle[0] must stay warm before eviction inflection"
            );
        }
        let prompt = format!("IDLE_SESSION_PROMPT_{idx}");
        let id = client.start_session(&ws, "local", "demo", None, &prompt, vec![], vec![]).await;
        let settled = client.wait_settled(&id).await;
        assert_eq!(settled.pointer("/summary/status").and_then(Value::as_str), Some("completed"));
        let _ = client.drain_events();
        if idx == 1 {
            let before = client.read_session(&id).await;
            assert!(
                before.get("context").is_some_and(|v| !v.is_null()),
                "active cached session should retain loaded context before eviction"
            );
            evicted_turns_before = before.pointer("/history/turns").cloned().expect("idle[1] turns");
            evicted_rev_before = before.get("revision").and_then(Value::as_u64).expect("idle[1] revision");
        }
        idle_ids.push(id);
        let boot = client.bootstrap().await;
        let states = boot.get("sessionStates").and_then(Value::as_object).expect("sessionStates").clone();
        if states.len() < 1 + idle_ids.len() {
            detected_capacity = Some(states.len());
            after_states = states;
            break;
        }
    }

    let capacity = detected_capacity.expect("SessionCache must trigger eviction within probe bound");
    assert!(
        capacity >= 3,
        "detected SessionCache capacity must hold busy + >=2 idle sessions, got {capacity}"
    );
    assert_eq!(after_states.len(), capacity);
    assert!(after_states.contains_key(&busy_id), "busy session must remain cached");
    assert!(
        after_states.contains_key(&idle_ids[0]),
        "refreshed older session idle[0] must be retained (proves LRU, not FIFO)"
    );
    assert!(
        !after_states.contains_key(&idle_ids[1]),
        "un-refreshed LRU session idle[1] must be evicted at detected capacity {capacity}"
    );
    let kept = client.read_session(&idle_ids[0]).await;
    assert!(
        kept.get("context").is_some_and(|v| !v.is_null()),
        "retained idle[0] must stay warm in cache"
    );

    // Busy session must remain intact in cache and complete cleanly once unblocked.
    let busy_running = client.read_session(&busy_id).await;
    assert_eq!(
        busy_running.pointer("/runtime/phase").and_then(Value::as_str),
        Some("running"),
        "busy session must not be evicted while actively running"
    );
    busy_gate.notify_one();
    let busy_settled = client.wait_settled(&busy_id).await;
    assert_eq!(busy_settled.pointer("/summary/status").and_then(Value::as_str), Some("completed"));
    let busy_done = client.read_session(&busy_id).await;
    assert!(busy_done.to_string().contains("BUSY_SESSION_ANSWER"));

    // Evicted LRU idle session must reopen cleanly from disk with full history and monotonic revision.
    let evicted_id = &idle_ids[1];
    let reopened = client.read_session(evicted_id).await;
    assert!(
        reopened.get("context").is_some_and(Value::is_null),
        "evicted idle session must reopen cold from disk with lazily deferred context"
    );
    assert_eq!(
        reopened.pointer("/history/turns"),
        Some(&evicted_turns_before),
        "reopened evicted session must preserve full persisted history"
    );
    let rev_reopened = reopened.get("revision").and_then(Value::as_u64).expect("reopened revision");
    assert!(
        rev_reopened >= evicted_rev_before,
        "reopened session revision must be monotonic ({rev_reopened} < {evicted_rev_before})"
    );

    client.submit(evicted_id, "EVICTED_FOLLOWUP_PROMPT").await;
    let followup_settled = client.wait_settled(evicted_id).await;
    assert_eq!(followup_settled.pointer("/summary/status").and_then(Value::as_str), Some("completed"));
    let reopened_after = client.read_session(evicted_id).await;
    assert_eq!(
        reopened_after.pointer("/history/turns").and_then(Value::as_array).map(Vec::len),
        Some(2),
        "reopened session must support follow-up turns seamlessly"
    );
    let rev_after = reopened_after.get("revision").and_then(Value::as_u64).expect("after revision");
    assert!(
        rev_after > rev_reopened,
        "follow-up turn must advance session revision monotonically ({rev_after} <= {rev_reopened})"
    );

    let bootstrap = client.bootstrap().await;
    let listed_count = bootstrap
        .get("sessionsByWorkspace")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_array)
        .flatten()
        .count();
    assert_eq!(listed_count, 1 + idle_ids.len(), "bootstrap must retain all created sessions");

    server.assert_no_protocol_violations();
    client.shutdown().await;
}

#[tokio::test]
async fn failed_session_cache_cap_invariants() {
    let env = TestEnv::new("failed-eviction");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64_000, 4_096)
        .await;
    let provider =
        provider_config_json("local", "messages", "local", &server.base_url, "demo", 64_000, 4_096);

    let mut session_ids = Vec::new();
    for index in 0..17 {
        if index > 0 {
            client
                .rpc_ok("model.saveProvider", json!({ "provider": provider, "apiKey": "test-secret-key" }))
                .await;
        }
        server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "ok", 100, 0, 10, "end_turn")));
        let id = client
            .rpc_ok(
                "session.start",
                json!({
                    "workspaceRoot": ws,
                    "selection": { "provider": "local", "model": "demo", "reasoning": null },
                    "text": format!("failure probe {index}"),
                    "images": [],
                    "files": [],
                    "disabledModules": []
                }),
            )
            .await
            .pointer("/summary/threadId")
            .and_then(Value::as_str)
            .expect("threadId")
            .to_owned();
        client.wait_settled(&id).await;
        client.rpc_ok("model.removeProvider", json!({ "providerId": "local" })).await;
        client.rpc_ok("session.compact", json!({ "sessionId": id })).await;
        let settled = client.wait_settled(&id).await;
        assert!(
            settled.pointer("/payload/failure").is_some_and(|failure| !failure.is_null()),
            "manual compaction without its provider must leave a runtime failure: {settled}"
        );
        session_ids.push(id);
    }

    let bootstrap = client.bootstrap().await;
    let states = bootstrap.get("sessionStates").and_then(Value::as_object).expect("sessionStates object");
    assert!(
        states.len() <= 16,
        "failed idle sessions must not exceed the 16-session cache cap, got {}",
        states.len()
    );
    assert!(states.len() >= 2, "cache must keep more than one session warm, got {}", states.len());

    client
        .rpc_ok("model.saveProvider", json!({ "provider": provider, "apiKey": "test-secret-key" }))
        .await;
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "recovered", 120, 0, 10, "end_turn")));
    client.submit(&session_ids[0], "continue after failure").await;
    let reopened = client.wait_settled(&session_ids[0]).await;
    assert_eq!(
        reopened.pointer("/summary/status").and_then(Value::as_str),
        Some("completed"),
        "evicted failed session must reopen and accept follow-up turns"
    );

    server.assert_no_protocol_violations();
    client.shutdown().await;
}

#[tokio::test]
async fn workspace_remove_reclaims_cached_mcp_child_invariants() {
    let env = TestEnv::new("ws-remove-mcp");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    let mcp_script = write_test_mcp_script(&env.home);
    let exit_file = env.home.join("ws-remove-mcp.exited");

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("c_ping", "mcp_call", json!({ "server": "cached", "tool": "ping", "arguments": {} }))],
        100,
        25,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "CACHED_MCP_OK", 140, 0, 20, "end_turn")));

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;
    let cfg = json!({
        "serverId": "cached", "startupTimeoutSec": 20, "toolTimeoutSec": 20,
        "transport": {
            "type": "stdio", "command": "node", "args": [mcp_script.to_string_lossy()],
            "cwd": ws, "env": {
                "TEST_MCP_EXIT_FILE": exit_file.to_string_lossy(),
                "TEST_MCP_EXIT_DELAY_MS": "400"
            }
        }
    });
    client.rpc_ok("mcp.save", json!({ "workspaceRoot": ws, "server": cfg })).await;

    let session_id = client.start_session(&ws, "local", "demo", None, "cache mcp", vec![], vec![]).await;
    assert_eq!(
        client.wait_settled(&session_id).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    assert!(server.model_requests()[1].body.to_string().contains("PONG"));
    assert!(
        !exit_file.exists(),
        "MCP child must stay alive while session prefix cache holds connection"
    );

    client.rpc_ok("workspace.remove", json!({ "workspaceRoot": ws })).await;
    assert!(exit_file.exists(), "workspace.remove must reclaim cached MCP child before RPC returns");

    server.assert_no_protocol_violations();
    client.shutdown().await;
}

#[tokio::test]
async fn hot_session_instructions_save_and_mcp_reconnect_invariants() {
    let env = TestEnv::new("hot-inst-mcp");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    let mcp_script = write_test_mcp_script(&env.home);
    let exit_file = env.home.join("hot-mcp.exited");

    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "TURN1_OK", 60, 0, 15, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "TURN2_OK", 70, 0, 15, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("c_ping1", "mcp_call", json!({ "server": "probe", "tool": "ping", "arguments": {} }))],
        80,
        20,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "MCP1_OK", 100, 0, 15, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("c_ping2", "mcp_call", json!({ "server": "probe", "tool": "ping", "arguments": {} }))],
        110,
        20,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "MCP2_OK", 130, 0, 15, "end_turn")));

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;

    // 1. Hot-session instructions.save must invalidate PrefixCache & cached view.context immediately.
    let sid = client.start_session(&ws, "local", "demo", None, "turn 1", vec![], vec![]).await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    assert!(!server.model_requests()[0].body.to_string().contains("HOT_UPDATED_RULE_XYZ"));

    client.rpc_ok("session.context", json!({ "sessionId": sid })).await;
    let ctx_before = client.read_session(&sid).await;
    let inst_before = ctx_before
        .get("context")
        .and_then(Value::as_array)
        .and_then(|mods| {
            mods.iter().find(|m| m.get("id").and_then(Value::as_str) == Some("project-instructions"))
        })
        .and_then(|m| m.get("tokens").and_then(Value::as_u64))
        .unwrap_or(0);

    let _ = client.drain_events();
    client
        .rpc_ok(
            "instructions.save",
            json!({ "workspaceRoot": ws, "content": "HOT_UPDATED_RULE_XYZ ".repeat(40) }),
        )
        .await;
    client
        .wait_event(DEFAULT_TIMEOUT, |frame| {
            frame.get("sessionId").and_then(Value::as_str) == Some(sid.as_str())
                && frame.pointer("/payload/method").and_then(Value::as_str) == Some("context/invalidated")
        })
        .await;
    client.rpc_ok("session.context", json!({ "sessionId": sid })).await;
    client
        .wait_event(DEFAULT_TIMEOUT, |frame| {
            frame.get("sessionId").and_then(Value::as_str) == Some(sid.as_str())
                && frame.pointer("/payload/method").and_then(Value::as_str) == Some("context/loaded")
        })
        .await;
    let ctx_after = client.read_session(&sid).await;
    let inst_after = ctx_after
        .get("context")
        .and_then(Value::as_array)
        .and_then(|mods| {
            mods.iter().find(|m| m.get("id").and_then(Value::as_str) == Some("project-instructions"))
        })
        .and_then(|m| m.get("tokens").and_then(Value::as_u64))
        .unwrap_or(0);
    assert!(
        inst_after > inst_before,
        "instructions.save must invalidate cached session.context immediately ({inst_after} <= {inst_before})"
    );

    // Updating maxContextTokens via model.saveProvider must push live context/invalidated + updated contextUsage
    // without calling session.read first, and model.read must not bump global revision.
    let read_rev_1 = client
        .rpc_ok("model.read", json!({}))
        .await
        .get("revision")
        .and_then(Value::as_u64)
        .expect("model.read rev 1");
    let read_rev_2 = client
        .rpc_ok("model.read", json!({}))
        .await
        .get("revision")
        .and_then(Value::as_u64)
        .expect("model.read rev 2");
    assert_eq!(read_rev_1, read_rev_2, "read-only model.read must not bump global stream revision");

    let _ = client.drain_events();
    client
        .rpc_ok(
            "model.saveProvider",
            json!({
                "provider": provider_config_json("local", "messages", "local", &server.base_url, "demo", 128_000, 4096),
                "apiKey": null
            }),
        )
        .await;
    let mut saw_invalidated = false;
    let mut saw_updated_usage = false;
    while !saw_invalidated || !saw_updated_usage {
        let frame = client
            .wait_event(DEFAULT_TIMEOUT, |frame| {
                frame.get("sessionId").and_then(Value::as_str) == Some(sid.as_str())
                    && (frame.pointer("/payload/method").and_then(Value::as_str)
                        == Some("context/invalidated")
                        || frame.get("type").and_then(Value::as_str) == Some("session_changed"))
            })
            .await;
        if frame.pointer("/payload/method").and_then(Value::as_str) == Some("context/invalidated") {
            saw_invalidated = true;
        }
        if frame.get("type").and_then(Value::as_str) == Some("session_changed")
            && frame.pointer("/payload/contextUsage/capacity").and_then(Value::as_u64) == Some(128_000)
            && frame.pointer("/payload/contextUsage/used").and_then(Value::as_u64) == Some(60)
        {
            saw_updated_usage = true;
        }
    }

    client.submit(&sid, "turn 2").await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    assert!(
        server.model_requests()[1].body.to_string().contains("HOT_UPDATED_RULE_XYZ"),
        "hot session must pick up saved AGENTS.md on the very next turn"
    );

    // 2. mcp.reconnect & mcp.remove must exit the previous MCP child cleanly even while hot session holds PrefixCache.
    let cfg = json!({
        "serverId": "probe", "startupTimeoutSec": 20, "toolTimeoutSec": 20,
        "transport": {
            "type": "stdio", "command": "node", "args": [mcp_script.to_string_lossy()],
            "cwd": ws, "env": {
                "TEST_MCP_EXIT_FILE": exit_file.to_string_lossy(),
                "TEST_MCP_EXIT_DELAY_MS": "200"
            }
        }
    });
    client.rpc_ok("mcp.save", json!({ "workspaceRoot": ws, "server": cfg })).await;
    client.submit(&sid, "use mcp 1").await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    assert!(server.model_requests()[3].body.to_string().contains("PONG"));
    assert!(!exit_file.exists(), "MCP child must stay alive while hot session holds PrefixCache");

    let reconnected =
        client.rpc_ok("mcp.reconnect", json!({ "workspaceRoot": ws, "serverId": "probe" })).await;
    assert_eq!(reconnected.pointer("/connection/status").and_then(Value::as_str), Some("connected"));
    assert!(
        exit_file.exists(),
        "mcp.reconnect must deterministically close previous MCP child even while hot session cached it"
    );

    let _ = std::fs::remove_file(&exit_file);
    client.submit(&sid, "use mcp 2").await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    assert!(server.model_requests()[5].body.to_string().contains("PONG"));
    assert!(!exit_file.exists(), "reconnected MCP child must be alive");

    client.rpc_ok("mcp.remove", json!({ "workspaceRoot": ws, "serverId": "probe" })).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !exit_file.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(exit_file.exists(), "mcp.remove must terminate retired MCP child with zero orphans");

    server.assert_no_protocol_violations();
    client.shutdown().await;
}
