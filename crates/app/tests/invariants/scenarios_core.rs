use std::process::Stdio;

use serde_json::{Value, json};
use tokio::process::Command;

use crate::harness::{
    BackendClient, DEFAULT_TIMEOUT, MockModelServer, ScriptedResponse, TINY_PNG_DATA_URL, TestEnv,
    messages_text_sse, messages_tools_sse, provider_config_json, responses_sse,
};

#[tokio::test]
async fn workspace_config_and_single_instance_lock() {
    let env = TestEnv::new("core-config");
    let server = MockModelServer::start().await;
    server.set_models(vec!["alpha-model", "beta-model"]);

    let global_skill = env.home.join("skills").join("shared-skill");
    let project_skill = env.workspace.join(".singularity").join("skills").join("shared-skill");
    std::fs::create_dir_all(&global_skill).expect("create global skill dir");
    std::fs::create_dir_all(&project_skill).expect("create project skill dir");
    std::fs::write(
        global_skill.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: global version\n---\nglobal body\n",
    )
    .expect("write global skill");
    std::fs::write(
        project_skill.join("SKILL.md"),
        "---\nname: shared-skill\ndescription: project version\n---\nproject body\n",
    )
    .expect("write project skill");
    std::fs::write(env.workspace.join("hello.txt"), "workspace file content\n").expect("write sample file");

    let mut client = BackendClient::spawn(&env.home).await;

    let second = Command::new(env!("CARGO_BIN_EXE_singularity"))
        .env("SINGULARITY_HOME", &env.home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .expect("run second backend");
    assert!(!second.status.success(), "second process on same SINGULARITY_HOME must fail");

    let ws = env.workspace_str();
    client.rpc_ok("workspace.add", json!({ "root": ws })).await;
    client
        .rpc_ok("instructions.save", json!({ "workspaceRoot": ws, "content": "PROJECT_RULE_MARKER" }))
        .await;
    let doc = client.rpc_ok("instructions.read", json!({ "workspaceRoot": ws })).await;
    assert_eq!(doc.get("content").and_then(Value::as_str), Some("PROJECT_RULE_MARKER"));

    let read_file = client.rpc_ok("file.read", json!({ "cwd": ws, "path": "hello.txt" })).await;
    assert!(
        read_file
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|c| c.contains("workspace file content"))
    );

    let skills = client.rpc_ok("skills.list", json!({ "workspaceRoot": ws, "refresh": true })).await;
    let shared: Vec<&Value> = skills
        .get("skills")
        .and_then(Value::as_array)
        .expect("skills array")
        .iter()
        .filter(|s| s.get("name").and_then(Value::as_str) == Some("shared-skill"))
        .collect();
    assert_eq!(shared.len(), 1, "duplicate skill names must deduplicate: {shared:?}");
    assert_eq!(shared[0].get("description").and_then(Value::as_str), Some("project version"));
    assert_eq!(shared[0].get("userInvocable").and_then(Value::as_bool), Some(true));
    assert_eq!(shared[0].get("disableModelInvocation").and_then(Value::as_bool), Some(false));

    let saved = client
        .rpc_ok(
            "model.saveProvider",
            json!({
                "provider": provider_config_json("local", "messages", "Local", &server.base_url, "alpha-model", 32000, 4096),
                "apiKey": "sk-super-secret-value"
            }),
        )
        .await;
    assert!(
        !saved.to_string().contains("sk-super-secret-value"),
        "RPC response must never leak apiKey"
    );
    assert_eq!(
        saved.pointer("/catalog/providers/0/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );

    let updated = client
        .rpc_ok(
            "model.saveProvider",
            json!({
                "provider": provider_config_json("local", "messages", "Local Renamed", &server.base_url, "alpha-model", 64000, 4096)
            }),
        )
        .await;
    assert_eq!(
        updated.pointer("/catalog/providers/0/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );

    let discovered = client
        .rpc_ok(
            "model.discover",
            json!({ "providerId": "local", "apiProtocol": "messages", "baseUrl": server.base_url, "apiKey": null }),
        )
        .await;
    let ids: Vec<&str> =
        discovered.as_array().expect("discovered").iter().filter_map(Value::as_str).collect();
    assert_eq!(ids, vec!["alpha-model", "beta-model"]);

    let mut invalid =
        provider_config_json("local", "responses", "Local", &server.base_url, "alpha-model", 4096, 4096);
    client.rpc_err("model.saveProvider", json!({ "provider": invalid })).await;
    invalid["models"][0]["maxContextTokens"] = json!(64000);
    invalid["models"][0]["reasoningVariants"] = json!(["on"]);
    client.rpc_err("model.saveProvider", json!({ "provider": invalid })).await;

    for cross_origin in [
        "https://other-provider.example.invalid/v1",
        "http://127.0.0.1:1/v1",
    ] {
        let save_cross_err = client
            .rpc_err(
                "model.saveProvider",
                json!({
                    "provider": provider_config_json("local", "messages", "Local Cross Origin", cross_origin, "alpha-model", 64000, 4096)
                }),
            )
            .await;
        assert!(!save_cross_err.is_empty(), "saveProvider must reject cross-origin reuse: {cross_origin}");

        let discover_cross_err = client
            .rpc_err(
                "model.discover",
                json!({ "providerId": "local", "apiProtocol": "messages", "baseUrl": cross_origin, "apiKey": null }),
            )
            .await;
        assert!(!discover_cross_err.is_empty(), "discover must reject cross-origin reuse: {cross_origin}");
    }

    let preview_before = client.rpc_ok("context.preview", json!({ "workspaceRoot": ws })).await;
    assert!(
        !preview_before
            .as_array()
            .expect("preview modules")
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some("web")),
        "unconfigured web search must not expose web module"
    );

    let saved_web = client
        .rpc_ok(
            "model.saveWebSearch",
            json!({
                "baseUrl": "https://search.example.com/v1",
                "apiKey": "ws-super-secret-value"
            }),
        )
        .await;
    assert!(
        !saved_web.to_string().contains("ws-super-secret-value"),
        "model.saveWebSearch response must never leak apiKey"
    );
    assert_eq!(
        saved_web.pointer("/catalog/webSearch/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        saved_web.pointer("/catalog/webSearch/baseUrl").and_then(Value::as_str),
        Some("https://search.example.com/v1")
    );

    let same_origin_web = client
        .rpc_ok("model.saveWebSearch", json!({ "baseUrl": "https://search.example.com/v2" }))
        .await;
    assert_eq!(
        same_origin_web
            .pointer("/catalog/webSearch/credentialConfigured")
            .and_then(Value::as_bool),
        Some(true),
        "same-origin URL update must preserve stored web search credential"
    );

    let cross_origin_err = client
        .rpc_err("model.saveWebSearch", json!({ "baseUrl": "https://other.example.com/v1" }))
        .await;
    assert!(
        !cross_origin_err.is_empty(),
        "changing web search origin without providing a new apiKey must be rejected"
    );

    let preview_after = client.rpc_ok("context.preview", json!({ "workspaceRoot": ws })).await;
    assert!(
        preview_after
            .as_array()
            .expect("preview modules")
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some("web")),
        "configured web search must expose web module in context preview"
    );

    let cleared_web = client
        .rpc_ok("model.saveWebSearch", json!({ "baseUrl": "https://search.example.com/v2", "apiKey": "" }))
        .await;
    assert_eq!(
        cleared_web.pointer("/catalog/webSearch/credentialConfigured").and_then(Value::as_bool),
        Some(false)
    );
    let preview_cleared = client.rpc_ok("context.preview", json!({ "workspaceRoot": ws })).await;
    assert!(
        !preview_cleared
            .as_array()
            .expect("preview modules")
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some("web")),
        "clearing web search credential must hide web module"
    );

    client.shutdown().await;
}

#[tokio::test]
async fn dual_protocol_roundtrip_and_restart_persistence() {
    for (protocol, provider_id) in [("messages", "msg-provider"), ("responses", "resp-provider")] {
        let env = TestEnv::new(protocol);
        let server = MockModelServer::start().await;
        let ws = env.workspace_str();
        std::fs::write(env.workspace.join("probe.txt"), "PROBE_FILE_CONTENT\n").expect("write probe file");

        if protocol == "messages" {
            server.enqueue(ScriptedResponse::sse(messages_tools_sse(
                None,
                vec![("call_read_1", "read", json!({ "path": "probe.txt" }))],
                100,
                25,
                "tool_use",
            )));
            server.enqueue(ScriptedResponse::sse(messages_text_sse(
                Some(("first thought", "sig_round_1")),
                "first answer",
                120,
                30,
                40,
                "end_turn",
            )));
            server.enqueue(ScriptedResponse::sse(messages_text_sse(
                None,
                "second answer",
                200,
                50,
                25,
                "end_turn",
            )));
        } else {
            server.enqueue(ScriptedResponse::sse(responses_sse(
                None,
                None,
                vec![("call_read_1", "read", json!({ "path": "probe.txt" }))],
                100,
                0,
                25,
                false,
            )));
            server.enqueue(ScriptedResponse::sse(responses_sse(
                Some(("first thought", "enc_reasoning_1")),
                Some("first answer"),
                vec![],
                120,
                30,
                40,
                false,
            )));
            server.enqueue(ScriptedResponse::sse(responses_sse(
                None,
                Some("second answer"),
                vec![],
                200,
                50,
                25,
                false,
            )));
        }

        let mut client = BackendClient::spawn(&env.home).await;
        client
            .setup_workspace(
                &ws,
                &provider_config_json(
                    provider_id,
                    protocol,
                    provider_id,
                    &server.base_url,
                    "demo-model",
                    64000,
                    4096,
                ),
            )
            .await;

        let session_id = client
            .start_session(
                &ws,
                (provider_id, "demo-model"),
                Some("high"),
                "hello round 1",
                vec![json!({ "name": "img.png", "dataUrl": TINY_PNG_DATA_URL })],
                vec![],
            )
            .await;
        client.wait_settled(&session_id).await;

        client.submit(&session_id, "hello round 2").await;
        client.wait_settled(&session_id).await;

        let db = rusqlite::Connection::open(env.home.join("singularity.db")).expect("open session database");
        let recorded_definition_tokens: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM entries
                 WHERE session_id = ?1 AND json_extract(payload_json, '$.observation.definitionTokens') > 0",
                [&session_id],
                |row| row.get(0),
            )
            .expect("query persisted definition tokens");
        assert!(
            recorded_definition_tokens > 0,
            "{protocol}: generation observations must persist the request definition token baseline"
        );

        let reqs = server.model_requests();
        assert_eq!(reqs.len(), 3, "{protocol}: expected 3 requests (tool call + reply + round 2)");
        assert!(
            reqs[1].body.to_string().contains("PROBE_FILE_CONTENT"),
            "{protocol}: tool result must reach model"
        );
        let round2_text = reqs[2].body.to_string();
        if protocol == "messages" {
            assert!(
                round2_text.contains("sig_round_1"),
                "Messages protocol must echo thinking signature back to same provider"
            );
        } else {
            assert!(
                round2_text.contains("enc_reasoning_1"),
                "Responses protocol must echo encrypted reasoning back to same provider"
            );
        }

        let before_restart = client.read_session(&session_id).await;
        server.assert_no_protocol_violations();
        client.shutdown().await;

        let mut restarted = BackendClient::spawn(&env.home).await;
        let bootstrap = restarted.bootstrap().await;
        let has_session = bootstrap
            .get("sessionsByWorkspace")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|map| map.values())
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|s| s.get("threadId").and_then(Value::as_str))
            .any(|id| id == session_id);
        assert!(has_session, "{protocol}: restarted bootstrap must list session");

        let after_restart = restarted.read_session(&session_id).await;
        assert_eq!(
            before_restart.pointer("/history/turns"),
            after_restart.pointer("/history/turns"),
            "{protocol}: persisted history must match across restart"
        );
        assert_eq!(
            before_restart.pointer("/runtime/modelUsage"),
            after_restart.pointer("/runtime/modelUsage"),
            "{protocol}: runtime modelUsage must match across restart"
        );
        assert!(
            after_restart
                .pointer("/runtime/modelUsage/tokens/totalTokens")
                .and_then(Value::as_u64)
                .is_some_and(|total| total > 0),
            "{protocol}: settled session must report runtime modelUsage tokens"
        );
        let turns = after_restart.pointer("/history/turns").and_then(Value::as_array).expect("turns array");
        assert_eq!(turns.len(), 2, "{protocol}: should persist 2 turns");
        restarted.shutdown().await;
    }

    let env = TestEnv::new("cross-provider");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    std::fs::write(env.workspace.join("cross.txt"), "CROSS_PROTOCOL_FILE\n").expect("write cross file");

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace(
            &ws,
            &provider_config_json("msg-a", "messages", "msg-a", &server.base_url, "m-a", 64000, 4096),
        )
        .await;
    for (id, protocol, model) in [("resp-b", "responses", "r-b"), ("msg-c", "messages", "m-c")] {
        client
            .rpc_ok(
                "model.saveProvider",
                json!({
                    "provider": provider_config_json(id, protocol, id, &server.base_url, model, 64000, 4096),
                    "apiKey": "test-secret-key"
                }),
            )
            .await;
    }

    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        Some(("msg-a thought", "sig_private_to_msg_a")),
        "ANSWER_FROM_MSG_A",
        100,
        0,
        30,
        "end_turn",
    )));
    server.enqueue(ScriptedResponse::sse(responses_sse(
        None,
        None,
        vec![("resp_call_1", "read", json!({ "path": "cross.txt" }))],
        150,
        0,
        25,
        false,
    )));
    server.enqueue(ScriptedResponse::sse(responses_sse(
        Some(("resp-b thought", "enc_private_to_resp_b")),
        Some("ANSWER_FROM_RESP_B"),
        vec![],
        180,
        0,
        30,
        false,
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "ANSWER_FROM_MSG_C",
        220,
        0,
        20,
        "end_turn",
    )));

    let session_id = client
        .start_session(&ws, ("msg-a", "m-a"), Some("high"), "turn 1 on msg-a", vec![], vec![])
        .await;
    client.wait_settled(&session_id).await;

    client
        .rpc_ok(
            "session.updateSettings",
            json!({ "sessionId": session_id, "selection": { "provider": "resp-b", "model": "r-b", "reasoning": "high" } }),
        )
        .await;
    client.submit(&session_id, "turn 2 on resp-b").await;
    client.wait_settled(&session_id).await;

    client
        .rpc_ok(
            "session.updateSettings",
            json!({ "sessionId": session_id, "selection": { "provider": "msg-c", "model": "m-c", "reasoning": "high" } }),
        )
        .await;
    client.submit(&session_id, "turn 3 on msg-c").await;
    client.wait_settled(&session_id).await;

    let reqs = server.model_requests();
    assert_eq!(reqs.len(), 4, "cross-provider session expected 4 upstream requests");
    let resp_req_text = reqs[1].body.to_string();
    assert!(resp_req_text.contains("ANSWER_FROM_MSG_A"));
    assert!(
        !resp_req_text.contains("sig_private_to_msg_a"),
        "switching to Responses must not leak Messages thinking signature"
    );

    let msg_c_req_text = reqs[3].body.to_string();
    assert!(
        msg_c_req_text.contains("CROSS_PROTOCOL_FILE"),
        "tool output from Responses must carry over"
    );
    assert!(msg_c_req_text.contains("ANSWER_FROM_RESP_B"));
    assert!(
        !msg_c_req_text.contains("sig_private_to_msg_a"),
        "switching to another Messages provider must not leak old provider signature"
    );
    assert!(
        !msg_c_req_text.contains("enc_private_to_resp_b"),
        "switching from Responses to Messages must not leak encrypted_content"
    );

    server.assert_no_protocol_violations();
    client.shutdown().await;
}

#[tokio::test]
async fn concurrent_session_read_rapid_multi_tool_snapshot_invariants() {
    let env = TestEnv::new("concurrent-read-tools");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();

    for idx in 0..8 {
        std::fs::write(env.workspace.join(format!("f{idx}.txt")), format!("CONTENT_{idx}\n"))
            .expect("write fixture file");
    }
    let read_calls: Vec<(String, &str, Value)> = (0..8)
        .map(|idx| (format!("r_{idx}"), "read", json!({ "path": format!("f{idx}.txt") })))
        .collect();
    let write_calls: Vec<(String, &str, Value)> = (0..4)
        .map(|idx| {
            (
                format!("w_{idx}"),
                "write",
                json!({ "path": format!("out_{idx}.txt"), "content": format!("OUT_{idx}\n") }),
            )
        })
        .collect();

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        Some("reading 8 files in parallel"),
        read_calls.iter().map(|(id, name, args)| (id.as_str(), *name, args.clone())).collect(),
        100,
        40,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        Some("writing 4 files in parallel"),
        write_calls.iter().map(|(id, name, args)| (id.as_str(), *name, args.clone())).collect(),
        180,
        40,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "RAPID_MULTI_TOOL_FINAL_OK",
        240,
        0,
        20,
        "end_turn",
    )));

    let mut client = BackendClient::spawn(&env.home).await;
    client.setup_local(&ws, &server.base_url).await;
    let _ = client.drain_events();
    let sid = client.start_local(&ws, "run 12 rapid parallel tools").await;

    let mut pending_reads = Vec::new();
    for _ in 0..36 {
        pending_reads.push(client.rpc_send("session.read", json!({ "sessionId": sid })).await);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    let mut snapshots = Vec::with_capacity(pending_reads.len());
    for rx in pending_reads {
        let resp = tokio::time::timeout(DEFAULT_TIMEOUT, rx)
            .await
            .expect("concurrent session.read timeout")
            .expect("concurrent session.read closed");
        assert_eq!(resp.get("type").and_then(Value::as_str), Some("success"), "read failed: {resp}");
        snapshots.push(resp.get("result").cloned().expect("read result"));
    }

    let settled = client.wait_settled(&sid).await;
    assert_eq!(settled.pointer("/summary/status").and_then(Value::as_str), Some("completed"));
    let all_events = client.drain_events();
    let final_read = client.read_session(&sid).await;
    snapshots.push(final_read.clone());

    let final_tools: Vec<&str> = final_read
        .pointer("/history/turns/0/items")
        .and_then(Value::as_array)
        .expect("final turn items")
        .iter()
        .filter(|i| i.get("type").and_then(Value::as_str) == Some("tool"))
        .filter_map(|i| i.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(final_tools.len(), 12, "final snapshot must contain all 12 tools");

    let mut prev_completed_tools = std::collections::BTreeSet::<String>::new();
    snapshots.sort_by_key(|snap| snap.get("revision").and_then(Value::as_u64).unwrap_or(0));
    for snap in &snapshots {
        let rev = snap.get("revision").and_then(Value::as_u64).expect("snapshot revision");
        let phase = snap.pointer("/runtime/phase").and_then(Value::as_str).expect("phase");
        let turns = snap.pointer("/history/turns").and_then(Value::as_array).expect("turns");
        if let Some(turn) = turns.last() {
            if turn.get("finishedAt").and_then(Value::as_str).is_some() {
                assert_eq!(
                    phase, "idle",
                    "snapshot at rev {rev} must never combine finishedAt with non-idle phase: {snap}"
                );
            }
            let items = turn.get("items").and_then(Value::as_array).expect("turn items");
            let mut seen_ids = std::collections::HashSet::new();
            let mut completed_tools = std::collections::BTreeSet::new();
            for item in items {
                let id = item.get("id").and_then(Value::as_str).expect("item id");
                assert!(seen_ids.insert(id), "duplicate item id {id} in snapshot at rev {rev}");
                if item.get("type").and_then(Value::as_str) == Some("tool")
                    && item.get("result").is_some_and(|r| !r.is_null())
                    && item.get("status").and_then(Value::as_str) == Some("completed")
                {
                    completed_tools.insert(id.to_owned());
                }
            }
            for prior_id in &prev_completed_tools {
                assert!(
                    completed_tools.contains(prior_id),
                    "completed tool {prior_id} vanished in later snapshot at rev {rev}"
                );
            }
            prev_completed_tools = completed_tools;

            let later_finished_tools: std::collections::HashSet<&str> = all_events
                .iter()
                .filter(|e| {
                    e.get("revision").and_then(Value::as_u64).unwrap_or(0) > rev
                        && e.get("sessionId").and_then(Value::as_str) == Some(sid.as_str())
                        && e.pointer("/payload/method").and_then(Value::as_str) == Some("tool/finished")
                })
                .filter_map(|e| e.pointer("/payload/params/itemId").and_then(Value::as_str))
                .collect();
            for tool_id in &final_tools {
                assert!(
                    prev_completed_tools.contains(*tool_id) || later_finished_tools.contains(*tool_id),
                    "tool {tool_id} missing from both snapshot rev {rev} and subsequent events"
                );
            }
        }
    }

    assert!(final_read.to_string().contains("RAPID_MULTI_TOOL_FINAL_OK"));
    server.assert_no_protocol_violations();
    client.shutdown().await;
}

fn provider_ids(catalog: &Value) -> Vec<&str> {
    catalog
        .pointer("/catalog/providers")
        .and_then(Value::as_array)
        .expect("providers array")
        .iter()
        .filter_map(|p| p.get("providerId").and_then(Value::as_str))
        .collect()
}

#[tokio::test]
async fn model_remove_provider_invariants() {
    let env = TestEnv::new("model-remove-provider");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    server.enqueue(ScriptedResponse::sse(responses_sse(
        None,
        Some("SECONDARY_OK"),
        vec![],
        80,
        0,
        15,
        false,
    )));

    let mut client = BackendClient::spawn(&env.home).await;
    client.rpc_ok("workspace.add", json!({ "root": ws })).await;
    for (id, proto, model, key) in [
        ("primary", "messages", "m-primary", "sk-primary-secret"),
        ("secondary", "responses", "m-secondary", "sk-secondary-secret"),
    ] {
        let provider = provider_config_json(id, proto, id, &server.base_url, model, 64000, 4096);
        client.rpc_ok("model.saveProvider", json!({ "provider": provider, "apiKey": key })).await;
    }
    let web_cfg = json!({ "baseUrl": "https://search.example.com/v1", "apiKey": "sk-web-secret" });
    let saved = client.rpc_ok("model.saveWebSearch", web_cfg).await;

    let before = client.rpc_ok("model.read", json!({})).await;
    assert_eq!(before["revision"], saved["revision"], "reading the catalog preserves its revision");
    assert_eq!(provider_ids(&before), vec!["primary", "secondary"]);
    assert_eq!(
        before.pointer("/catalog/webSearch/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );

    let missing = client.rpc_err("model.removeProvider", json!({ "providerId": "missing" })).await;
    assert!(!missing.is_empty(), "removing nonexistent provider must fail explicitly");

    let after = client.rpc_ok("model.removeProvider", json!({ "providerId": "primary" })).await;
    assert_eq!(
        after["revision"].as_u64(),
        Some(before["revision"].as_u64().expect("catalog revision") + 1),
        "only the successful removal advances the revision"
    );
    let after_text = after.to_string();
    assert!(
        !after_text.contains("sk-primary-secret")
            && !after_text.contains("sk-secondary-secret")
            && !after_text.contains("sk-web-secret"),
        "model.removeProvider response must never leak credentials"
    );
    assert_eq!(provider_ids(&after), vec!["secondary"]);
    assert_eq!(
        after.pointer("/catalog/providers/0/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        after.pointer("/catalog/webSearch/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );

    let disk: Value = serde_json::from_str(
        &std::fs::read_to_string(env.home.join("config.json")).expect("read config.json"),
    )
    .expect("parse config.json");
    assert!(disk.pointer("/providers/primary").is_none());
    assert!(disk.pointer("/providers/secondary").is_some());
    assert_eq!(disk.pointer("/web_search/api_key").and_then(Value::as_str), Some("sk-web-secret"));

    let path = env.home.join("config.json");
    let mut damaged = disk.clone();
    damaged["web_search"]["api_key"] = json!(42);
    std::fs::write(&path, damaged.to_string()).unwrap();
    let catalog = client.rpc_ok("model.read", json!({})).await;
    assert_eq!(provider_ids(&catalog), vec!["secondary"]);
    assert_eq!(catalog["catalog"]["webSearch"]["credentialConfigured"], false);
    client.rpc_err("model.removeProvider", json!({"providerId":"secondary"})).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged.to_string());

    let sid = client
        .start_session(&ws, ("secondary", "m-secondary"), None, "use remaining", vec![], vec![])
        .await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    std::fs::write(&path, disk.to_string()).unwrap();
    let sel_err = client
        .rpc_err(
            "session.updateSettings",
            json!({ "sessionId": sid, "selection": { "provider": "primary", "model": "m-primary", "reasoning": null } }),
        )
        .await;
    assert!(!sel_err.is_empty(), "selecting removed provider must be rejected");

    server.assert_no_protocol_violations();
    client.shutdown().await;

    let mut restarted = BackendClient::spawn(&env.home).await;
    let boot = restarted.bootstrap().await;
    assert_eq!(boot.pointer("/modelCatalog/error"), Some(&Value::Null));
    let reread = restarted.rpc_ok("model.read", json!({})).await;
    assert_eq!(provider_ids(&reread), vec!["secondary"]);
    assert_eq!(
        reread.pointer("/catalog/webSearch/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );

    let emptied = restarted.rpc_ok("model.removeProvider", json!({ "providerId": "secondary" })).await;
    assert!(provider_ids(&emptied).is_empty());
    assert_eq!(
        emptied.pointer("/catalog/webSearch/credentialConfigured").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(restarted.bootstrap().await.pointer("/modelCatalog/error"), Some(&Value::Null));
    restarted.shutdown().await;
}
