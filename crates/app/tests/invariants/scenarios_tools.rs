use serde_json::{Value, json};

use crate::harness::{
    BackendClient, MockModelServer, ScriptedResponse, TINY_PNG_DATA_URL, TestEnv, find_tool_result,
    messages_text_sse, messages_tools_sse,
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
                    "edits": [{ "old_text": "ATTACHED_FILE_BODY", "new_text": "SHOULD_FAIL" }]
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
            (
                "call_b_sh1",
                "bash",
                json!({ "command": "cat barrier.txt", "description": "read stage one" }),
            ),
            (
                "call_b_e",
                "edit",
                json!({
                    "path": "barrier.txt",
                    "edits": [{ "old_text": "STAGE_ONE", "new_text": "STAGE_TWO" }]
                }),
            ),
            (
                "call_b_sh2",
                "bash",
                json!({ "command": "cat barrier.txt", "description": "read stage two" }),
            ),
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
                    "command": "printf 'BASH_OK\\n'; yes '0123456789abcdef0123456789abcdef' | head -n 4000",
                    "description": "produce large stdout"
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
    assert_eq!(
        unread_res.get("is_error").and_then(Value::as_bool),
        Some(true),
        "editing an unread existing file must be rejected: {unread_res}"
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
    restarted.shutdown().await;
}
