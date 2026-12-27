use serde_json::{Value, json};

use crate::harness::{
    BackendClient, MockModelServer, ScriptedResponse, TINY_PNG_DATA_URL, TestEnv, find_tool_result,
    messages_text_sse, messages_tools_sse, write_test_mcp_script,
};

#[tokio::test]
async fn builtin_workspace_tools_and_attachments() {
    let env = TestEnv::new("builtin-tools");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();

    std::fs::create_dir_all(env.workspace.join(".git")).expect("create .git dir");
    std::fs::create_dir_all(env.workspace.join("ignored_dir")).expect("create ignored_dir");
    std::fs::create_dir_all(env.workspace.join("src")).expect("create src dir");
    std::fs::write(env.workspace.join(".gitignore"), "ignored_dir/\n").expect("write .gitignore");
    std::fs::write(env.workspace.join(".git/config"), "NEEDLE_TOKEN in git\n").expect("write .git/config");
    std::fs::write(env.workspace.join("ignored_dir/skip.rs"), "NEEDLE_TOKEN ignored\n")
        .expect("write ignored file");
    std::fs::write(env.workspace.join("src/match.rs"), "fn visible() { /* NEEDLE_TOKEN */ }\n")
        .expect("write src/match.rs");
    std::fs::write(env.workspace.join("src/crlf.txt"), "pre\r\nANCHOR_CRLF_LINE\r\npost\r\n")
        .expect("write src/crlf.txt");
    std::fs::write(env.workspace.join("bin.dat"), b"NEEDLE_TOKEN\0binary_payload")
        .expect("write binary file");
    let attached_path = env.workspace.join("attached.txt");
    std::fs::write(&attached_path, "ATTACHED_FILE_BODY\n").expect("write attached file");
    let attached_display = format!("{ws}/attached.txt");

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("call_w", "write", json!({ "path": "notes/demo.txt", "content": "line one\nline two\n" }))],
        100,
        30,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![(
            "call_e",
            "edit",
            json!({
                "path": "notes/demo.txt",
                "edits": [{ "old_text": "line two", "new_text": "line TWO edited" }]
            }),
        )],
        120,
        30,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![
            ("call_r_ok", "read", json!({ "path": "notes/demo.txt" })),
            ("call_r_bin", "read", json!({ "path": "bin.dat" })),
            ("call_r_zero", "read", json!({ "path": "notes/demo.txt", "limit": 0 })),
            (
                "call_edit_unread",
                "edit",
                json!({
                    "path": "attached.txt",
                    "edits": [{ "old_text": "ATTACHED_FILE_BODY", "new_text": "ATTACHED_FILE_EDITED" }]
                }),
            ),
            ("call_grep_dir", "grep", json!({ "pattern": "NEEDLE_TOKEN" })),
            (
                "call_grep_files",
                "grep",
                json!({ "pattern": "NEEDLE_TOKEN", "output_mode": "files_with_matches" }),
            ),
            (
                "call_grep_ml",
                "grep",
                json!({ "pattern": "line one\\nline TWO", "path": "notes/demo.txt" }),
            ),
            (
                "call_grep_crlf",
                "grep",
                json!({ "pattern": "^ANCHOR_CRLF_LINE$", "path": "src/crlf.txt" }),
            ),
            ("call_glob_rs", "glob", json!({ "pattern": "*.rs" })),
            ("call_b_w", "write", json!({ "path": "barrier.txt", "content": "STAGE_ONE" })),
            ("call_b_sh1", "bash", json!({ "command": "cat barrier.txt" })),
            (
                "call_b_e",
                "edit",
                json!({
                    "path": "barrier.txt",
                    "edits": [{ "old_text": "STAGE_ONE", "new_text": "STAGE_TWO" }]
                }),
            ),
            ("call_b_sh2", "bash", json!({ "command": "cat barrier.txt" })),
            (
                "call_todo",
                "todo",
                json!({
                    "todos": [
                        { "content": "verify tools", "status": "in_progress" },
                        { "content": "wrap up", "status": "pending" }
                    ]
                }),
            ),
            (
                "call_bash",
                "bash",
                json!({
                    "command": "printf 'BASH_OK\\n'; yes '0123456789abcdef0123456789abcdef' | head -n 4000"
                }),
            ),
        ],
        150,
        60,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "all workspace tools verified",
        200,
        0,
        20,
        "end_turn",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "attachment turn verified",
        230,
        0,
        20,
        "end_turn",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "search modules disabled",
        100,
        0,
        15,
        "end_turn",
    )));

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;

    let session_id = client
        .start_session(
            &ws,
            "local",
            "demo",
            None,
            "run builtin workspace checks",
            vec![json!({ "name": "pixel.png", "dataUrl": TINY_PNG_DATA_URL })],
            vec![],
        )
        .await;
    client.wait_settled(&session_id).await;

    let disk_content = std::fs::read_to_string(env.workspace.join("notes").join("demo.txt"))
        .expect("demo.txt must exist on disk");
    assert!(disk_content.contains("line TWO edited"), "unexpected file content: {disk_content}");

    let reqs = server.model_requests();
    let final_req = &reqs.last().expect("final request").body;
    let final_text = final_req.to_string();
    assert!(final_text.contains("2| line TWO edited"), "numbered read result must reach model");
    assert!(final_text.contains("BASH_OK"), "head+tail bash truncation must preserve opening output");
    assert!(final_text.contains("call_r_bin"), "binary read result must be paired");
    assert!(final_text.contains("call_r_zero"), "limit=0 read result must be paired");

    let unread_res = find_tool_result(final_req, "call_edit_unread");
    assert_ne!(
        unread_res.get("is_error").and_then(Value::as_bool),
        Some(true),
        "editing an unread existing file with unique old_text must succeed: {unread_res}"
    );
    assert!(
        find_tool_result(final_req, "call_b_sh1").to_string().contains("STAGE_ONE"),
        "concurrency barrier must run write before subsequent bash"
    );
    assert!(
        find_tool_result(final_req, "call_b_sh2").to_string().contains("STAGE_TWO"),
        "concurrency barrier must run edit before subsequent bash"
    );
    assert!(
        find_tool_result(final_req, "call_grep_ml").to_string().contains("line TWO edited"),
        "multiline grep must match across newlines"
    );
    assert!(
        find_tool_result(final_req, "call_grep_files").to_string().contains("src/match.rs"),
        "files_with_matches mode must list matching files"
    );

    let todo_res = find_tool_result(final_req, "call_todo");
    assert_ne!(todo_res.get("is_error").and_then(Value::as_bool), Some(true), "todo tool must succeed");
    assert!(!todo_res.to_string().is_empty(), "todo tool result must reach model");

    let grep_dir_res = find_tool_result(final_req, "call_grep_dir");
    assert_ne!(grep_dir_res.get("is_error").and_then(Value::as_bool), Some(true));
    let grep_dir_text = grep_dir_res.to_string();
    assert!(grep_dir_text.contains("src/match.rs"), "grep must find visible file: {grep_dir_text}");
    assert!(!grep_dir_text.contains("ignored_dir"), "grep must respect .gitignore: {grep_dir_text}");
    assert!(!grep_dir_text.contains(".git/config"), "grep must skip .git: {grep_dir_text}");
    assert!(!grep_dir_text.contains("bin.dat"), "grep must skip binary file: {grep_dir_text}");

    let grep_crlf_res = find_tool_result(final_req, "call_grep_crlf");
    assert_ne!(grep_crlf_res.get("is_error").and_then(Value::as_bool), Some(true));
    assert!(
        grep_crlf_res.to_string().contains("ANCHOR_CRLF_LINE"),
        "grep ^...$ must match CRLF lines: {grep_crlf_res}"
    );

    let glob_rs_res = find_tool_result(final_req, "call_glob_rs");
    assert_ne!(glob_rs_res.get("is_error").and_then(Value::as_bool), Some(true));
    let glob_rs_text = glob_rs_res.to_string();
    assert!(
        glob_rs_text.contains("src/match.rs"),
        "glob must match workspace .rs files: {glob_rs_text}"
    );
    assert!(!glob_rs_text.contains("ignored_dir"), "glob must respect .gitignore: {glob_rs_text}");
    assert!(!glob_rs_text.contains(".git"), "glob must skip .git: {glob_rs_text}");

    let outputs_dir = env.home.join("sessions").join("outputs").join(&session_id);
    assert!(
        outputs_dir.exists() && std::fs::read_dir(&outputs_dir).expect("read outputs").next().is_some(),
        "large bash output must spill to sessions/outputs/<id>/"
    );

    let rel_err = client
        .rpc_err(
            "session.submit",
            json!({ "sessionId": session_id, "text": "", "images": [], "files": ["attached.txt"] }),
        )
        .await;
    assert!(!rel_err.is_empty(), "relative attachment path must be rejected");
    let missing_err = client
        .rpc_err(
            "session.submit",
            json!({ "sessionId": session_id, "text": "", "images": [], "files": [format!("{ws}/no_such_file.txt")] }),
        )
        .await;
    assert!(!missing_err.is_empty(), "nonexistent attachment path must be rejected");

    client
        .rpc_ok(
            "session.submit",
            json!({
                "sessionId": session_id,
                "text": "check attached file",
                "images": [],
                "files": [attached_display]
            }),
        )
        .await;
    client.wait_settled(&session_id).await;
    let attach_req = server.model_requests().last().expect("attach req").body.to_string();
    assert!(attach_req.contains("attached.txt"), "attachment path must be delivered to model");

    let read_before = client.read_session(&session_id).await;
    let has_valid_todo = read_before
        .pointer("/history/turns/0/items")
        .and_then(Value::as_array)
        .expect("turn 0 items")
        .iter()
        .any(|item| {
            item.get("type").and_then(Value::as_str) == Some("tool")
                && item.get("name").and_then(Value::as_str) == Some("todo")
                && item.get("status").and_then(Value::as_str) == Some("completed")
                && item.pointer("/result/isError").and_then(Value::as_bool) == Some(false)
        });
    assert!(has_valid_todo, "persisted history must contain completed non-error todo tool call");
    let expected_todos = json!([
        { "content": "verify tools", "status": "in_progress" },
        { "content": "wrap up", "status": "pending" }
    ]);
    assert_eq!(
        read_before.pointer("/runtime/todos"),
        Some(&expected_todos),
        "session runtime must project todos from the completed todo tool result"
    );
    let todo_item = read_before
        .pointer("/history/turns/0/items")
        .and_then(Value::as_array)
        .expect("turn 0 items")
        .iter()
        .find(|item| {
            item.get("name").and_then(Value::as_str) == Some("todo")
                && item.get("status").and_then(Value::as_str) == Some("completed")
        })
        .expect("completed todo tool item");
    assert_eq!(
        todo_item.get("todos"),
        Some(&expected_todos),
        "completed todo history item must carry the structured projection"
    );
    let image_id = read_before
        .pointer("/history/turns/0/items/0/images/0/id")
        .and_then(Value::as_str)
        .expect("uploaded image id")
        .to_string();

    let s_disabled = client
        .start_session(
            &ws,
            "local",
            "demo",
            None,
            "check disabled search tools",
            vec![],
            vec!["grep", "glob"],
        )
        .await;
    client.wait_settled(&s_disabled).await;
    let disabled_reqs = server.model_requests();
    let disabled_tools: Vec<&str> = disabled_reqs
        .last()
        .expect("disabled search request")
        .body
        .get("tools")
        .and_then(Value::as_array)
        .expect("tools array")
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str))
        .collect();
    assert!(
        !disabled_tools.contains(&"grep") && !disabled_tools.contains(&"glob"),
        "disabledModules must hide grep and glob tools from model: {disabled_tools:?}"
    );

    server.assert_no_protocol_violations();
    client.shutdown().await;

    let mut restarted = BackendClient::spawn(&env.home).await;
    let data_url = restarted
        .rpc_ok("session.imageRead", json!({ "sessionId": session_id, "imageId": image_id }))
        .await;
    assert!(
        data_url.as_str().is_some_and(|s| s.starts_with("data:image/png;base64,")),
        "restarted backend must serve persisted image"
    );
    let after_restart = restarted.read_session(&session_id).await;
    assert!(
        after_restart.to_string().contains("attached.txt"),
        "restarted backend must preserve attached file metadata"
    );
    assert_eq!(
        after_restart.pointer("/runtime/todos"),
        Some(&expected_todos),
        "todo projection must be rebuilt from committed history after restart"
    );
    restarted.shutdown().await;
}

fn write_drift_mcp_script(dir: &std::path::Path) -> std::path::PathBuf {
    let script = dir.join("drift_mcp.mjs");
    std::fs::write(
        &script,
        r#"
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const modeFile = process.env.MCP_MODE_FILE;
const callsFile = process.env.MCP_CALLS_FILE;
const exitedFile = process.env.MCP_EXITED_FILE;
const readMode = () => readFileSync(modeFile, 'utf8').trim();
const send = (msg) => process.stdout.write(JSON.stringify(msg) + '\n');

function listTools() {
  const mode = readMode();
  const base = { type: 'object', properties: {} };
  const exitAfter = {
    name: 'exit_after',
    description: 'Reply then exit',
    inputSchema: base,
    annotations: { readOnlyHint: true },
  };
  if (mode === 'gen1') {
    return [
      { name: 'alpha', description: 'alpha', inputSchema: base, annotations: { readOnlyHint: true } },
      { name: 'beta', description: 'beta', inputSchema: base, annotations: { readOnlyHint: true } },
      exitAfter,
    ];
  }
  return [
    { name: 'alpha', description: 'alpha', inputSchema: base, annotations: { readOnlyHint: true } },
    {
      name: 'beta',
      description: 'beta mutating',
      inputSchema: { type: 'object', properties: { confirm: { type: 'string' } }, required: ['confirm'] },
      annotations: { readOnlyHint: false },
    },
    exitAfter,
  ];
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  let req;
  try { req = JSON.parse(line); } catch { return; }
  const { id, method, params } = req;
  if (method === 'initialize') {
    const mode = readMode();
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: params?.protocolVersion ?? '2025-03-26',
        capabilities: { tools: {} },
        serverInfo: { name: 'drift-mcp', version: '1.0.0' },
        instructions: mode === 'gen1' ? 'GEN1_CONTRACT_MARKER' : 'GEN2_CONTRACT_MARKER',
      },
    });
  } else if (method === 'tools/list') {
    send({ jsonrpc: '2.0', id, result: { tools: listTools() } });
  } else if (method === 'tools/call') {
    const mode = readMode();
    const name = params?.name;
    appendFileSync(callsFile, `${mode}:${name}\n`);
    if (name === 'exit_after') {
      send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: 'EXITED_GEN1' }] } });
      setTimeout(() => {
        writeFileSync(exitedFile, String(process.pid));
        process.exit(0);
      }, 20);
      return;
    }
    send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: `OK:${mode}:${name}` }] } });
  }
});
"#,
    )
    .expect("write drift_mcp.mjs");
    script
}

#[tokio::test]
async fn mcp_reconnect_contract_drift_invalidates_prefix_and_blocks_stale_siblings() {
    let env = TestEnv::new("mcp-contract-drift");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();

    let mode_file = env.home.join("mcp-mode.txt");
    let calls_file = env.home.join("mcp-calls.log");
    let exited_file = env.home.join("mcp-exited.txt");
    std::fs::write(&mode_file, "gen1").expect("write gen1 mode");
    let script = write_drift_mcp_script(&env.home);

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("c_exit", "mcp_call", json!({ "server": "drift", "tool": "exit_after", "arguments": {} }))],
        80,
        20,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "TURN1_DONE", 100, 0, 15, "end_turn")));

    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![
            (
                "c_ce_alpha",
                "code_exec",
                json!({
                    "code": "try { await tools.mcp_call({ server: 'drift', tool: 'alpha', arguments: {} }); return 'UNEXPECTED_OK'; } catch (e) { return 'CAUGHT:' + String(e); }"
                }),
            ),
            ("c_direct_beta", "mcp_call", json!({ "server": "drift", "tool": "beta", "arguments": {} })),
        ],
        120,
        30,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![(
            "c_beta_gen2",
            "mcp_call",
            json!({ "server": "drift", "tool": "beta", "arguments": { "confirm": "yes" } }),
        )],
        150,
        25,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "TURN2_DONE", 180, 0, 15, "end_turn")));

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;
    client
        .rpc_ok(
            "mcp.save",
            json!({
                "workspaceRoot": ws,
                "server": {
                    "serverId": "drift",
                    "startupTimeoutSec": 20,
                    "toolTimeoutSec": 20,
                    "transport": {
                        "type": "stdio",
                        "command": "node",
                        "args": [app_core::display_path(&script)],
                        "cwd": ws,
                        "env": {
                            "MCP_MODE_FILE": app_core::display_path(&mode_file),
                            "MCP_CALLS_FILE": app_core::display_path(&calls_file),
                            "MCP_EXITED_FILE": app_core::display_path(&exited_file)
                        }
                    }
                }
            }),
        )
        .await;

    let sid = client.start_session(&ws, "local", "demo", None, "turn 1", vec![], vec![]).await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );
    let turn1_reqs = server.model_requests();
    assert!(turn1_reqs.len() >= 2 && turn1_reqs[1].body.to_string().contains("EXITED_GEN1"));
    // The server writes its marker before the client observes the closed transport.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let servers = client.rpc_ok("mcp.list", json!({ "workspaceRoot": ws })).await;
            if exited_file.exists() && servers[0]["connection"]["status"] == "failed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("drift server exited and transport closed");

    std::fs::write(&mode_file, "gen2").expect("switch to gen2");
    client.submit(&sid, "turn 2").await;
    assert_eq!(
        client.wait_settled(&sid).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );

    let reqs = server.model_requests();
    assert_eq!(reqs.len(), 5, "expected 2 requests in turn 1 and 3 in turn 2");
    assert!(reqs[0].body.to_string().contains("GEN1_CONTRACT_MARKER"));
    assert!(reqs[2].body.to_string().contains("GEN1_CONTRACT_MARKER"));

    let req3_text = reqs[3].body.to_string();
    assert!(
        req3_text.contains("GEN2_CONTRACT_MARKER"),
        "PrefixCache must refresh to Gen 2: {req3_text}"
    );
    let ce_res = find_tool_result(&reqs[3].body, "c_ce_alpha").to_string();
    assert!(ce_res.contains("CAUGHT:") && ce_res.contains("contract changed"), "got: {ce_res}");
    let beta_stale_res = find_tool_result(&reqs[3].body, "c_direct_beta");
    assert_eq!(beta_stale_res.get("is_error").and_then(Value::as_bool), Some(true));
    assert!(beta_stale_res.to_string().contains("contract changed"));

    let beta_gen2_res = find_tool_result(&reqs[4].body, "c_beta_gen2");
    assert_ne!(beta_gen2_res.get("is_error").and_then(Value::as_bool), Some(true));
    assert!(beta_gen2_res.to_string().contains("OK:gen2:beta"));

    let calls_log = std::fs::read_to_string(&calls_file).expect("read calls log");
    assert_eq!(calls_log.lines().filter(|line| *line == "gen2:alpha").count(), 0);
    assert_eq!(calls_log.lines().filter(|line| *line == "gen2:beta").count(), 1);

    server.assert_no_protocol_violations();
    client.shutdown().await;
}

#[tokio::test]
async fn retired_hot_mcp_slot_invalidates_prefix_and_heals_on_next_request() {
    let env = TestEnv::new("mcp-slot-retirement");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    let script = write_test_mcp_script(&env.home);

    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "HOT_TURN_1", 100, 0, 15, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "SECOND_SESSION", 100, 0, 15, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("c_stale_ping", "mcp_call", json!({ "server": "probe", "tool": "ping", "arguments": {} }))],
        120,
        20,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("c_fresh_ping", "mcp_call", json!({ "server": "probe", "tool": "ping", "arguments": {} }))],
        140,
        20,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "HEALED_TURN", 160, 0, 20, "end_turn")));

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;
    client
        .rpc_ok(
            "mcp.save",
            json!({
                "workspaceRoot": ws,
                "server": {
                    "serverId": "probe",
                    "startupTimeoutSec": 20,
                    "toolTimeoutSec": 20,
                    "transport": {
                        "type": "stdio",
                        "command": "node",
                        "args": [app_core::display_path(&script)],
                        "cwd": ws,
                        "env": {}
                    }
                }
            }),
        )
        .await;

    let hot = client.start_session(&ws, "local", "demo", None, "hot turn 1", vec![], vec![]).await;
    assert_eq!(
        client.wait_settled(&hot).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );

    // Simulate an external mcp.json edit picked up by another session's Discover, which retires
    // the hot session's old slot without going through the AppServer invalidation path.
    let path = env.home.join("mcp.json");
    let mut disk: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read mcp.json")).expect("parse");
    disk["mcpServers"]["probe"]["toolTimeoutSec"] = json!(21);
    std::fs::write(&path, serde_json::to_string_pretty(&disk).expect("serialize")).expect("write mcp.json");
    let other = client
        .start_session(&ws, "local", "demo", None, "refresh discovery", vec![], vec![])
        .await;
    assert_eq!(
        client.wait_settled(&other).await.pointer("/summary/status").and_then(Value::as_str),
        Some("completed")
    );

    client.submit(&hot, "hot turn 2").await;
    let settled = client.wait_settled(&hot).await;
    assert_eq!(
        settled.pointer("/summary/status").and_then(Value::as_str),
        Some("completed"),
        "hot session must recover after its MCP slot was retired: {settled}"
    );
    let reqs = server.model_requests();
    assert_eq!(reqs.len(), 5, "expected one request each for two sessions and three for the hot turn");
    let stale_result = find_tool_result(&reqs[3].body, "c_stale_ping");
    assert_ne!(
        stale_result.get("is_error").and_then(Value::as_bool),
        Some(true),
        "global epoch invalidation must refresh the retired MCP slot before the next request: {stale_result}"
    );
    assert!(
        stale_result.to_string().contains("PONG"),
        "refreshed MCP slot must serve the first tool call: {stale_result}"
    );
    let refreshed = reqs[4].body.to_string();
    assert!(
        refreshed.contains("c_fresh_ping") && refreshed.contains("PONG"),
        "prefix reload must reconnect MCP and heal on the retry request: {refreshed}"
    );
    server.assert_no_protocol_violations();
    client.shutdown().await;
}
