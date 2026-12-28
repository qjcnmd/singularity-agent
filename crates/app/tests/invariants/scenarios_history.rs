use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::harness::{
    BackendClient, DEFAULT_TIMEOUT, MockModelServer, ScriptedResponse, TINY_PNG_DATA_URL, TestEnv,
    messages_text_sse, messages_tools_sse,
};

fn run_git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed");
}

#[tokio::test]
async fn git_diff_and_rewind_invariants() {
    let env = TestEnv::new("rewind-invariants");
    let server = MockModelServer::start().await;
    let ws = env.workspace_str();
    let plain_dir = env.home.join("non-git-workspace");
    std::fs::create_dir_all(&plain_dir).expect("create non-git workspace");
    let plain_ws = app_core::display_path(&plain_dir);

    let tracked = env.workspace.join("tracked.txt");
    let extra = env.workspace.join("extra.txt");
    let mv_old = env.workspace.join("mv_old.txt");
    let mv_new = env.workspace.join("mv_new.txt");
    let bracket_file = env.workspace.join("src").join("[id]").join("page.ts");
    let plain_i_file = env.workspace.join("src").join("i").join("page.ts");
    std::fs::create_dir_all(bracket_file.parent().expect("bracket parent")).expect("mkdir [id]");
    std::fs::create_dir_all(plain_i_file.parent().expect("i parent")).expect("mkdir i");
    std::fs::write(&tracked, "v1\n").expect("write tracked baseline");
    std::fs::write(&mv_old, "old1\nold2\nold3\nold4\n").expect("write mv_old baseline");
    std::fs::write(&bracket_file, "export const id = 1\n").expect("write [id] baseline");
    std::fs::write(&plain_i_file, "export const i = 1\n").expect("write i baseline");
    run_git(&env.workspace, &["init", "-q"]);
    run_git(&env.workspace, &["config", "user.email", "test@example.invalid"]);
    run_git(&env.workspace, &["config", "user.name", "Test"]);
    run_git(&env.workspace, &["add", "-A"]);
    run_git(&env.workspace, &["commit", "-q", "-m", "baseline"]);
    run_git(&env.workspace, &["config", "diff.noprefix", "true"]);
    run_git(&env.workspace, &["config", "diff.mnemonicPrefix", "true"]);
    run_git(&env.workspace, &["config", "diff.relative", "true"]);

    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "NON_GIT_OK", 40, 0, 10, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![
            ("r_tracked", "read", json!({ "path": "tracked.txt" })),
            ("w_tracked", "write", json!({ "path": "tracked.txt", "content": "v2\n" })),
            ("w_extra", "write", json!({ "path": "extra.txt", "content": "extra\n" })),
            ("w_noop", "write", json!({ "path": "tracked.txt", "content": "v2\n" })),
        ],
        60,
        30,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "TURN_1_MUTATED", 80, 0, 15, "end_turn")));
    server.enqueue(ScriptedResponse::sse(messages_tools_sse(
        None,
        vec![("r_after", "read", json!({ "path": "tracked.txt" }))],
        90,
        10,
        "tool_use",
    )));
    server.enqueue(ScriptedResponse::sse(messages_text_sse(
        None,
        "TURN_2_REVIEW 压缩报错 \"quoted\"",
        100,
        0,
        15,
        "end_turn",
    )));

    let mut client = BackendClient::spawn(&env.home).await;
    client
        .setup_workspace_and_provider(&ws, "local", "messages", &server.base_url, "demo", 64000, 4096)
        .await;
    client.rpc_ok("workspace.add", json!({ "root": plain_ws })).await;

    let s_plain = client.start_session(&plain_ws, "local", "demo", None, "plain turn", vec![], vec![]).await;
    client.wait_settled(&s_plain).await;
    let plain_changed = client.rpc_ok("session.changedFiles", json!({ "workspaceRoot": plain_ws })).await;
    assert_eq!(plain_changed.as_array().map(Vec::len), Some(0));

    let s_git = client
        .start_session(&ws, "local", "demo", None, "mutate tracked files", vec![], vec![])
        .await;
    client.wait_settled(&s_git).await;

    client
        .rpc_ok(
            "session.submit",
            json!({
                "sessionId": s_git, "text": "review tracked files",
                "images": [{"name": "old-branch.png", "dataUrl": TINY_PNG_DATA_URL}]
            }),
        )
        .await;
    client.wait_settled(&s_git).await;
    assert_eq!(std::fs::read_to_string(&tracked).expect("read mutated file"), "v2\n");
    assert!(extra.exists(), "extra.txt must exist after turn 2");

    client.rpc_ok("session.rename", json!({ "sessionId": s_git, "name": "Keep Title" })).await;

    let before_rewind = client.read_session(&s_git).await;
    let turns = before_rewind.pointer("/history/turns").and_then(Value::as_array).expect("turns");
    assert_eq!(turns.len(), 2);
    let turn2_items = turns[1].get("items").and_then(Value::as_array).expect("turn 2 items");
    let turn1_items = turns[0].get("items").and_then(Value::as_array).expect("turn 1 items");
    let blocked = client
        .rpc_err(
            "session.rewind",
            json!({
                "sessionId": s_git, "messageId": turn1_items[0]["id"], "text": "skip writing"
            }),
        )
        .await;
    assert!(blocked.contains("无法编辑"), "{blocked}");
    assert_eq!(client.read_session(&s_git).await["history"]["turns"], before_rewind["history"]["turns"]);
    let created_flags: Vec<(&str, Option<bool>)> = turn1_items
        .iter()
        .filter(|item| {
            item.get("type").and_then(Value::as_str) == Some("tool")
                && item.get("name").and_then(Value::as_str) == Some("write")
        })
        .map(|item| {
            (
                item.pointer("/args/path").and_then(Value::as_str).unwrap_or_default(),
                item.pointer("/result/fileCreated").and_then(Value::as_bool),
            )
        })
        .collect();
    assert_eq!(
        created_flags,
        vec![
            ("tracked.txt", Some(false)),
            ("extra.txt", Some(true)),
            ("tracked.txt", Some(false))
        ],
        "write tool must accurately report fileCreated for new vs overwritten/no-op files"
    );
    let turn2_user = turn2_items
        .iter()
        .find(|item| {
            item.get("type").and_then(Value::as_str) == Some("message")
                && item.get("role").and_then(Value::as_str) == Some("user")
        })
        .expect("turn 2 user message");
    let turn2_user_msg_id = turn2_user["id"].as_str().expect("user message id");
    let old_image = turn2_user["images"][0]["id"].as_str().expect("old branch image id");

    run_git(&env.workspace, &["mv", "mv_old.txt", "mv_new.txt"]);
    let moved = client.rpc_ok("session.changedFiles", json!({ "workspaceRoot": ws })).await;
    let moved = moved.as_array().expect("changed files");
    assert!(moved.iter().any(|f| f["path"] == "mv_old.txt" && f["deleted"] == 4), "{moved:?}");
    assert!(moved.iter().any(|f| f["path"] == "mv_new.txt" && f["added"] == 4), "{moved:?}");
    assert!(client.file_diff(&ws, "mv_new.txt").await.starts_with("+4 -0\n"));
    std::fs::write(&mv_new, "completely\ndifferent\nrewritten\nbody\nnow\n").expect("rewrite mv_new");
    std::fs::write(&bracket_file, "export const id = 2\n").expect("modify [id]");
    std::fs::write(&plain_i_file, "export const i = 2\n").expect("modify i");

    let changed = client.rpc_ok("session.changedFiles", json!({ "workspaceRoot": ws })).await;
    let changed_items = changed.as_array().expect("changed files");
    let changed_paths: Vec<&str> =
        changed_items.iter().filter_map(|f| f.get("path").and_then(Value::as_str)).collect();
    assert!(changed_paths.contains(&"tracked.txt"), "changedFiles: {changed_paths:?}");
    assert!(changed_paths.contains(&"extra.txt"), "changedFiles: {changed_paths:?}");
    assert!(changed_paths.contains(&"mv_old.txt"), "split mv must include deletion: {changed_paths:?}");
    assert!(changed_paths.contains(&"mv_new.txt"), "split mv must include addition: {changed_paths:?}");
    let mv_old_entry = changed_items
        .iter()
        .find(|f| f.get("path").and_then(Value::as_str) == Some("mv_old.txt"))
        .expect("mv_old.txt entry");
    assert_eq!(mv_old_entry.get("status").and_then(Value::as_str), Some("deleted"));
    let mv_old_diff = client.file_diff(&ws, "mv_old.txt").await;
    assert!(mv_old_diff.contains("-old1"));

    let bracket_out = client.file_diff(&ws, "src/[id]/page.ts").await;
    assert!(
        bracket_out.contains("+export const id = 2") && !bracket_out.contains("export const i = 2"),
        "literal pathspec must not glob src/i/page.ts: {bracket_out}"
    );

    let unborn_dir = env.home.join("unborn_git");
    std::fs::create_dir_all(&unborn_dir).expect("mkdir unborn");
    let unborn_ws = app_core::display_path(&unborn_dir);
    run_git(&unborn_dir, &["init", "-q"]);
    std::fs::write(unborn_dir.join("am.txt"), "staged\n").expect("write staged am.txt");
    run_git(&unborn_dir, &["add", "am.txt"]);
    std::fs::write(unborn_dir.join("am.txt"), "staged\nworktree\n").expect("edit am.txt");
    client.rpc_ok("workspace.add", json!({ "root": unborn_ws })).await;
    let unborn_changed = client.rpc_ok("session.changedFiles", json!({ "workspaceRoot": unborn_ws })).await;
    assert!(
        unborn_changed
            .as_array()
            .is_some_and(|arr| arr.iter().any(|f| f.get("path").and_then(Value::as_str) == Some("am.txt"))),
        "unborn AM file must appear in changedFiles: {unborn_changed}"
    );
    let am_diff = client.file_diff(&unborn_ws, "am.txt").await;
    assert!(
        am_diff.contains("+staged") && am_diff.contains("+worktree"),
        "unborn AM file must reflect working tree content: {am_diff}"
    );

    let diff_out = client.file_diff(&ws, "tracked.txt").await;
    assert!(diff_out.contains("-v1") && diff_out.contains("+v2"), "unexpected diff: {diff_out}");
    #[cfg(windows)]
    {
        let mod_case_diff = client.file_diff(&ws, "TRACKED.TXT").await;
        assert!(
            mod_case_diff.contains("-v1") && mod_case_diff.contains("+v2"),
            "Windows case-mismatched modified path must resolve diff: {mod_case_diff}"
        );
        let del_case_diff = client.file_diff(&ws, "MV_OLD.TXT").await;
        assert!(
            del_case_diff.contains("-old1"),
            "Windows case-mismatched deleted path must resolve diff: {del_case_diff}"
        );
    }

    let untracked_out = client.file_diff(&ws, "extra.txt").await;
    assert!(untracked_out.contains("+extra"), "unexpected untracked diff: {untracked_out}");

    std::fs::write(&mv_new, "large_diff_payload_line_0123456789abcdef\n".repeat(8000))
        .expect("write oversized tracked diff");
    let large_diff = client.file_diff(&ws, "mv_new.txt").await;
    assert!(
        large_diff.contains("+large_diff_payload_line_") && large_diff.contains("[Diff truncated]"),
        "oversized tracked diff must bound stdout and mark truncation: {large_diff}"
    );

    let fail_gate = Arc::new(Notify::new());
    server.enqueue(ScriptedResponse::sse_gated(
        vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_fail\",\"usage\":{\"input_tokens\":20}}}\n\n".into(),
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"bad prompt\"}}\n\n".into(),
        ],
        Arc::clone(&fail_gate),
    ));
    let reqs_before_fail = server.model_requests().len();
    client.submit(&s_git, "will fail").await;
    server.wait_for_request_count(reqs_before_fail + 1).await;
    client.submit(&s_git, "stale steering input").await;
    fail_gate.notify_one();
    client.wait_settled(&s_git).await;
    let after_fail = client.read_session(&s_git).await;
    assert_eq!(
        after_fail.pointer("/runtime/pendingMessages").and_then(Value::as_array).map(Vec::len),
        Some(0),
        "failed turn must clear unconsumed steering input"
    );

    let missing_file = app_core::display_path(&env.workspace.join("missing_file.txt"));
    let invalid_err = client
        .rpc_err(
            "session.rewind",
            json!({
                "sessionId": s_git,
                "messageId": turn2_user_msg_id,
                "text": "edited text",
                "files": [missing_file]
            }),
        )
        .await;
    assert!(
        !invalid_err.is_empty(),
        "missing attachment must fail rewind before changing the active branch"
    );
    let untouched = client.read_session(&s_git).await;
    assert_eq!(
        untouched.pointer("/history/turns").and_then(Value::as_array).map(Vec::len),
        Some(3),
        "failed atomic rewind must leave session history intact"
    );

    server.enqueue(ScriptedResponse::sse(messages_text_sse(None, "TURN_2_EDITED_OK", 70, 0, 15, "end_turn")));
    let tracked_abs = app_core::display_path(&tracked);
    let atomic_resubmit = client
        .rpc_ok(
            "session.rewind",
            json!({
                "sessionId": s_git,
                "messageId": turn2_user_msg_id,
                "text": "edited prompt",
                "files": [tracked_abs],
                "keepImageIds": [old_image]
            }),
        )
        .await;
    assert_eq!(atomic_resubmit["runtime"]["phase"], "running");
    let running_turns = atomic_resubmit["history"]["turns"].as_array().expect("rewound turns");
    assert_eq!(running_turns.len(), 2);
    assert_eq!(running_turns[1]["items"][0]["text"], "edited prompt");
    client.wait_settled(&s_git).await;
    let rewind_req = server.model_requests().into_iter().last().expect("rewind model request");
    assert!(
        rewind_req.body["messages"]
            .as_array()
            .and_then(|m| m.last())
            .and_then(|m| m["content"].as_array())
            .is_some_and(|blocks| blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("image"))),
        "session.rewind keepImageIds must forward the stored image to the model without re-uploading base64"
    );
    let after_edit = client.read_session(&s_git).await;
    let edited_turns = after_edit.pointer("/history/turns").and_then(Value::as_array).expect("edited turns");
    assert_eq!(edited_turns.len(), 2, "edited session must contain turn 1 plus replacement turn 2");
    let kept_img = &edited_turns[1]["items"][0]["images"][0];
    assert_eq!(kept_img["name"].as_str(), Some("old-branch.png"));
    assert_eq!(
        client
            .rpc_ok("session.imageRead", json!({ "sessionId": s_git, "imageId": kept_img["id"] }))
            .await,
        TINY_PNG_DATA_URL
    );
    assert!(after_edit.to_string().contains("TURN_2_EDITED_OK"));
    assert!(!after_edit.to_string().contains("TURN_2_REVIEW"));
    assert_eq!(after_edit.pointer("/history/summary/title").and_then(Value::as_str), Some("Keep Title"));
    assert_eq!(std::fs::read_to_string(&tracked).expect("read tracked after rewind"), "v2\n");
    assert!(extra.exists(), "rewind must leave extra.txt untouched");

    server.assert_no_protocol_violations();
    client.shutdown().await;

    let mut restarted = BackendClient::spawn(&env.home).await;
    let mut pending_reads = Vec::with_capacity(4);
    for _ in 0..4 {
        pending_reads.push(restarted.rpc_send("session.read", json!({ "sessionId": s_git })).await);
    }
    let mut cold_reads = Vec::with_capacity(4);
    for rx in pending_reads {
        let resp = tokio::time::timeout(DEFAULT_TIMEOUT, rx)
            .await
            .unwrap_or_else(|_| {
                panic!("concurrent cold-open timed out; stderr:\n{}", restarted.stderr_text())
            })
            .unwrap_or_else(|_| panic!("concurrent cold-open closed; stderr:\n{}", restarted.stderr_text()));
        assert_eq!(resp.get("type").and_then(Value::as_str), Some("success"), "cold read failed: {resp}");
        cold_reads.push(resp.get("result").cloned().unwrap_or(Value::Null));
    }
    let after_restart = cold_reads.swap_remove(0);
    for other in &cold_reads {
        assert_eq!(other["history"]["turns"], after_restart["history"]["turns"]);
    }
    assert_eq!(
        after_edit.pointer("/history/turns"),
        after_restart.pointer("/history/turns"),
        "rewound session history must persist identically across restart"
    );
    assert_eq!(
        after_restart.pointer("/history/summary/title").and_then(Value::as_str),
        Some("Keep Title")
    );
    for query in ["压", "压缩", "压缩报错", r#""quoted""#] {
        let hits = restarted.rpc_ok("session.search", json!({ "query": query, "workspaceRoot": ws })).await;
        assert_eq!(
            hits,
            json!([]),
            "discarded branch content must not match active-branch search for {query}"
        );
    }
    for query in ["edited", "edited prompt"] {
        let hits = restarted.rpc_ok("session.search", json!({ "query": query, "workspaceRoot": ws })).await;
        assert_eq!(hits.as_array().expect("search hits").len(), 1, "query {query}");
        assert_eq!(hits[0]["sessionId"], s_git, "query {query}");
        assert!(
            hits[0]["snippet"]
                .as_str()
                .is_some_and(|snippet| snippet.to_lowercase().contains(&query.to_lowercase()))
        );
    }
    let elsewhere = restarted
        .rpc_ok("session.search", json!({"query": "压缩", "workspaceRoot": plain_ws}))
        .await;
    assert_eq!(elsewhere, json!([]));
    let edited = after_restart["history"]["turns"][1]["items"].as_array().expect("edited items");
    let family = &edited[0]["branch"];
    assert_eq!(family["index"], 2);
    assert_eq!(family["total"], 2);
    let ids = &family["siblingEntryIds"];
    let original = restarted
        .rpc_ok("session.switchBranch", json!({"sessionId": s_git, "entryId": ids[0]}))
        .await;
    assert!(original["history"].to_string().contains("TURN_2_REVIEW"));
    assert!(!original["history"].to_string().contains("TURN_2_EDITED_OK"));
    let original_hits = restarted
        .rpc_ok("session.search", json!({"query": "压缩报错", "workspaceRoot": ws}))
        .await;
    assert_eq!(original_hits.as_array().map(Vec::len), Some(1));
    assert_eq!(original_hits[0]["sessionId"], s_git);
    assert!(original_hits[0]["snippet"].as_str().is_some_and(|snippet| snippet.contains("压缩报错")));
    let image = restarted
        .rpc_ok("session.imageRead", json!({"sessionId": s_git, "imageId": old_image}))
        .await;
    assert_eq!(image, TINY_PNG_DATA_URL);
    let replacement = restarted
        .rpc_ok("session.switchBranch", json!({"sessionId": s_git, "entryId": ids[1]}))
        .await;
    assert_eq!(replacement["history"]["turns"], after_restart["history"]["turns"]);
    let replacement_hits = restarted
        .rpc_ok("session.search", json!({"query": "压缩报错", "workspaceRoot": ws}))
        .await;
    assert_eq!(replacement_hits, json!([]));
    restarted.rpc_ok("session.delete", json!({"sessionId": s_git})).await;
    let hits = restarted.rpc_ok("session.search", json!({"query": "压缩报错"})).await;
    assert_eq!(hits, json!([]));
    let db = rusqlite::Connection::open(env.home.join("singularity.db")).expect("open session database");
    let removed: i64 = db
        .query_row("SELECT count(*) FROM entries_fts WHERE entries_fts MATCH '压缩报错'", [], |row| {
            row.get(0)
        })
        .expect("check physical FTS rows");
    assert_eq!(removed, 0);
    restarted.shutdown().await;

    let mut localized =
        BackendClient::spawn_with_env(&env.home, &[("LC_ALL", "zh_CN.UTF-8"), ("LANGUAGE", "zh_CN:zh")])
            .await;
    let loc_plain = localized.rpc_ok("session.changedFiles", json!({ "workspaceRoot": plain_ws })).await;
    assert_eq!(loc_plain.as_array().map(Vec::len), Some(0));
    let loc_plain_diff = localized.file_diff(&plain_ws, "any.txt").await;
    assert!(
        loc_plain_diff.contains("不是 Git 仓库"),
        "non-git fileDiff under LC_ALL/LANGUAGE must classify cleanly: {loc_plain_diff}"
    );
    let loc_unborn = localized.rpc_ok("session.changedFiles", json!({ "workspaceRoot": unborn_ws })).await;
    assert!(
        loc_unborn
            .as_array()
            .is_some_and(|arr| arr.iter().any(|f| f.get("path").and_then(Value::as_str) == Some("am.txt"))),
        "unborn HEAD changedFiles under LC_ALL/LANGUAGE must succeed: {loc_unborn}"
    );
    let loc_am_diff = localized.file_diff(&unborn_ws, "am.txt").await;
    assert!(
        loc_am_diff.contains("+staged") && loc_am_diff.contains("+worktree"),
        "unborn HEAD fileDiff under LC_ALL/LANGUAGE must succeed: {loc_am_diff}"
    );
    localized.shutdown().await;
}
