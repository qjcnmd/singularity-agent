use std::collections::BTreeMap;

use protocol::McpTransportConfig;
use serde_json::json;

use crate::config::ServerConfig;

#[test]
fn server_config_serde_defaults_roundtrips_and_rejects_invalid_fields() {
    let stdio_default: ServerConfig =
        serde_json::from_value(json!({ "type": "stdio", "command": "node" })).expect("default stdio");
    assert_eq!(stdio_default.startup_timeout_sec, 30);
    assert_eq!(stdio_default.tool_timeout_sec, 120);

    let http_default: ServerConfig = serde_json::from_value(json!({
        "type": "http",
        "url": "https://mcp.example.com/rpc"
    }))
    .expect("default http");
    assert_eq!(http_default.startup_timeout_sec, 30);
    assert_eq!(http_default.tool_timeout_sec, 120);

    let full_stdio = ServerConfig {
        startup_timeout_sec: 45,
        tool_timeout_sec: 180,
        transport: McpTransportConfig::Stdio {
            command: "node".into(),
            args: vec!["server.js".into(), "--port=3000".into()],
            cwd: Some("/workspace".into()),
            env: BTreeMap::from([("API_TOKEN".into(), "sec_env_1234".into())]),
        },
    };
    let full_http = ServerConfig {
        startup_timeout_sec: 15,
        tool_timeout_sec: 90,
        transport: McpTransportConfig::Http {
            url: "https://mcp.example.com/rpc".into(),
            headers: BTreeMap::from([("Authorization".into(), "Bearer sec_http_1234".into())]),
        },
    };
    for config in [full_stdio, full_http] {
        let mut encoded = serde_json::to_value(&config).expect("serialize ServerConfig");
        let parsed: ServerConfig = serde_json::from_value(encoded.clone()).expect("roundtrip ServerConfig");
        assert_eq!(parsed, config);
        encoded
            .as_object_mut()
            .expect("ServerConfig object")
            .insert("unexpectedFlag".into(), json!(true));
        assert!(serde_json::from_value::<ServerConfig>(encoded).is_err());
    }

    for invalid in [
        json!({ "type": "stdio", "command": "node", "startupTimeoutSec": null }),
        json!({ "type": "http", "url": "https://mcp.example.com/rpc", "toolTimeoutSec": null }),
        json!({ "type": "stdio", "command": "node", "url": "https://wrong-variant.example.com" }),
        json!({ "type": "http", "url": "https://mcp.example.com/rpc", "command": "node" }),
        json!({ "type": "sse", "url": "https://mcp.example.com/sse" }),
    ] {
        assert!(
            serde_json::from_value::<ServerConfig>(invalid.clone()).is_err(),
            "ServerConfig must reject {invalid}"
        );
    }
}

#[test]
fn redact_covers_auth_schemes_encoded_queries_prefix_ordering_and_stdio_env() {
    for (scheme, header) in [
        ("Bearer", "Authorization"),
        ("bearer", "authorization"),
        ("Basic", "X-Auth-Token"),
        ("tOkEn", "X-Api-Key"),
    ] {
        let secret = "sec_auth_98765";
        let config = ServerConfig {
            startup_timeout_sec: 30,
            tool_timeout_sec: 120,
            transport: McpTransportConfig::Http {
                url: "https://mcp.example.com/rpc".into(),
                headers: BTreeMap::from([
                    (header.into(), format!("{scheme} {secret}")),
                    ("Accept-Language".into(), "en".into()),
                    ("User-Agent".into(), "probe-client".into()),
                ]),
            },
        };
        let bare = config.redact(format!("rejected {secret} on connect"));
        assert!(!bare.contains(secret) && bare.contains("[redacted]") && bare.contains("on connect"));
        let full = config.redact(format!("header failed: {scheme} {secret}"));
        assert!(!full.contains(secret) && full.contains("[redacted]"));
        assert_eq!(config.redact("benign en probe-client".into()), "benign en probe-client");
    }

    // Raw + percent-encoded query values and overlapping-prefix longest-first sorting.
    let http_config = ServerConfig {
        startup_timeout_sec: 30,
        tool_timeout_sec: 120,
        transport: McpTransportConfig::Http {
            url: "https://user_secret:pass_secret@mcp.example.com/rpc?api_key=sec%2Falpha&short=sec_tok&long=sec_tok_extended".into(),
            headers: BTreeMap::new(),
        },
    };
    let query_err = http_config.redact(
        "failed for sec%2Falpha and decoded sec/alpha with sec_tok_extended and sec_tok (user_secret:pass_secret)"
            .into(),
    );
    for leaked in [
        "sec%2Falpha",
        "sec/alpha",
        "sec_tok_extended",
        "sec_tok",
        "_extended",
        "user_secret",
        "pass_secret",
    ] {
        assert!(!query_err.contains(leaked), "leaked `{leaked}` in `{query_err}`");
    }

    // Stdio secret env redaction preserves non-secret env values.
    let stdio_config = ServerConfig {
        startup_timeout_sec: 30,
        tool_timeout_sec: 120,
        transport: McpTransportConfig::Stdio {
            command: "node".into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::from([
                ("MY_SECRET_TOKEN".into(), "Bearer sec_stdio_long".into()),
                ("SHORT_KEY".into(), "sec_stdio".into()),
                ("LOG_LEVEL".into(), "debug_mode".into()),
            ]),
        },
    };
    let stdio_err = stdio_config
        .redact("stderr: Bearer sec_stdio_long / sec_stdio_long / sec_stdio in debug_mode".into());
    for leaked in ["sec_stdio_long", "sec_stdio", "_long"] {
        assert!(!stdio_err.contains(leaked), "leaked `{leaked}` in `{stdio_err}`");
    }
    assert!(stdio_err.contains("debug_mode"), "non-secret env must stay intact: {stdio_err}");
}

struct TempDirGuard(std::path::PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let unique = format!(
            "{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_stateful_mcp_script(dir: &std::path::Path) -> std::path::PathBuf {
    let script = dir.join("stateful_mcp.mjs");
    let source = r#"
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const modeFile = process.env.MCP_MODE_FILE;
const callsFile = process.env.MCP_CALLS_FILE;
const exitedFile = process.env.MCP_EXITED_FILE;

function readMode() {
  return readFileSync(modeFile, 'utf8').trim();
}

function listTools() {
  const mode = readMode();
  const baseSchema = { type: 'object', properties: { tag: { type: 'string' } } };
  const exitTool = {
    name: 'exit_after',
    description: 'Reply then exit',
    inputSchema: { type: 'object', properties: {} },
    annotations: { readOnlyHint: true },
  };
  const crashTool = {
    name: 'crash_mid_call',
    description: 'Exit before replying',
    inputSchema: { type: 'object', properties: {} },
    annotations: { readOnlyHint: false },
  };
  if (mode === 'gen1') {
    return [
      { name: 'alpha', description: 'alpha v1', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
      { name: 'beta', description: 'beta v1', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
      exitTool,
      crashTool,
    ];
  }
  if (mode === 'same_reordered_desc') {
    return [
      crashTool,
      { name: 'beta', description: 'beta updated description only', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
      exitTool,
      { name: 'alpha', description: 'alpha updated description only', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
    ];
  }
  if (mode === 'beta_mutating') {
    return [
      { name: 'alpha', description: 'alpha v1', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
      { name: 'beta', description: 'beta now mutating', inputSchema: baseSchema, annotations: { readOnlyHint: false } },
      exitTool,
      crashTool,
    ];
  }
  if (mode === 'beta_schema_changed') {
    return [
      { name: 'alpha', description: 'alpha v1', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
      {
        name: 'beta',
        description: 'beta schema v2',
        inputSchema: { type: 'object', properties: { confirm: { type: 'string' } }, required: ['confirm'] },
        annotations: { readOnlyHint: false },
      },
      exitTool,
      crashTool,
    ];
  }
  if (mode === 'beta_removed') {
    return [
      { name: 'alpha', description: 'alpha v1', inputSchema: baseSchema, annotations: { readOnlyHint: true } },
      exitTool,
      crashTool,
    ];
  }
  return [];
}

function send(msg) {
  process.stdout.write(JSON.stringify(msg) + '\n');
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  let req;
  try { req = JSON.parse(line); } catch { return; }
  const { id, method, params } = req;
  if (method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion: params?.protocolVersion ?? '2025-03-26',
        capabilities: { tools: {} },
        serverInfo: { name: 'stateful-mcp', version: '1.0.0' },
        instructions: `MODE=${readMode()}`,
      },
    });
  } else if (method === 'notifications/initialized') {
    // no-op
  } else if (method === 'tools/list') {
    send({ jsonrpc: '2.0', id, result: { tools: listTools() } });
  } else if (method === 'tools/call') {
    const mode = readMode();
    const name = params?.name;
    appendFileSync(callsFile, `${mode}:${name}\n`);
    if (name === 'exit_after') {
      send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: 'EXITING' }] } });
      setTimeout(() => {
        if (exitedFile) writeFileSync(exitedFile, `${mode}:${process.pid}`);
        process.exit(0);
      }, 20);
      return;
    }
    if (name === 'crash_mid_call') {
      if (exitedFile) writeFileSync(exitedFile, `${mode}:${process.pid}`);
      process.exit(1);
    }
    send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: `OK:${mode}:${name}` }] } });
  }
});
"#;
    std::fs::write(&script, source).expect("write stateful mcp script");
    script
}

async fn wait_for_file(path: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !path.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(path.exists(), "expected file {} to appear before timeout", path.display());
    // Give the transport reader a moment to observe EOF on stdout/stdin.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
}

fn find_tool<'a>(tools: &'a [crate::McpTool], name: &str) -> &'a crate::McpTool {
    tools.iter().find(|tool| tool.name == name).expect("expected MCP tool")
}

#[tokio::test]
async fn reconnect_validates_whole_server_contract_latches_drift_and_never_replays_mid_call() {
    let tmp = TempDirGuard::new("mcp-contract");
    let home = tmp.0.join("home");
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&ws).expect("create ws");

    let mode_file = tmp.0.join("mode.txt");
    let calls_file = tmp.0.join("calls.log");
    let exited_file = tmp.0.join("exited.txt");
    std::fs::write(&mode_file, "gen1").expect("write gen1 mode");
    let script = write_stateful_mcp_script(&tmp.0);

    let manager = crate::McpManager::open(home);
    manager
        .save(
            protocol::McpServerInput {
                server_id: "stateful".into(),
                startup_timeout_sec: 15,
                tool_timeout_sec: 15,
                transport: McpTransportConfig::Stdio {
                    command: "node".into(),
                    args: vec![script.to_string_lossy().into_owned()],
                    cwd: None,
                    env: BTreeMap::from([
                        ("MCP_MODE_FILE".into(), mode_file.to_string_lossy().into_owned()),
                        ("MCP_CALLS_FILE".into(), calls_file.to_string_lossy().into_owned()),
                        ("MCP_EXITED_FILE".into(), exited_file.to_string_lossy().into_owned()),
                    ]),
                },
            },
            &ws,
        )
        .await
        .expect("save stateful mcp server");

    let cancel = tokio_util::sync::CancellationToken::new();

    // 1. Same contract (reordered tools + description-only change) reconnects transparently.
    let disc1 = manager.discover(&ws, &cancel, &[]).await;
    let tools1 = &disc1.servers[0].tools;
    assert!(find_tool(tools1, "alpha").read_only);
    assert!(find_tool(tools1, "beta").read_only);

    let _ = find_tool(tools1, "exit_after")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect("exit_after succeeds");
    wait_for_file(&exited_file).await;
    let _ = std::fs::remove_file(&exited_file);
    std::fs::write(&mode_file, "same_reordered_desc").expect("write same_reordered_desc");

    let alpha_res = find_tool(tools1, "alpha")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect("reordered + description-only change must reconnect transparently");
    assert_eq!(alpha_res.content, "OK:same_reordered_desc:alpha");
    let beta_res = find_tool(tools1, "beta")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect("sibling beta reuses transparent reconnect");
    assert_eq!(beta_res.content, "OK:same_reordered_desc:beta");

    // 2. Sibling beta flips read_only true -> false: unchanged alpha detects drift, latches slot,
    //    and prevents BOTH alpha and stale beta from executing on the new server.
    let _ = find_tool(tools1, "exit_after")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect("exit_after succeeds");
    wait_for_file(&exited_file).await;
    let _ = std::fs::remove_file(&exited_file);
    std::fs::write(&mode_file, "beta_mutating").expect("write beta_mutating");

    let alpha_err = find_tool(tools1, "alpha")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect_err("sibling read_only change must reject stale snapshot");
    assert!(alpha_err.is_contract_changed(), "must flag contract change: {alpha_err}");
    assert!(
        alpha_err.to_string().contains("beta") && alpha_err.to_string().contains("read_only"),
        "error should name changed sibling: {alpha_err}"
    );
    let beta_err = find_tool(tools1, "beta")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect_err("latched slot must reject stale sibling beta immediately");
    assert!(beta_err.is_contract_changed(), "stale beta must also flag contract change: {beta_err}");
    let calls_log = std::fs::read_to_string(&calls_file).expect("read calls log");
    assert!(
        !calls_log.contains("beta_mutating:"),
        "stale snapshot must never send tools/call after contract drift: {calls_log}"
    );

    // Fresh discovery sees updated read_only = false and succeeds.
    let disc2 = manager.discover(&ws, &cancel, &[]).await;
    let tools2 = &disc2.servers[0].tools;
    assert!(!find_tool(tools2, "beta").read_only, "fresh discovery must reflect read_only=false");
    let beta_fresh = find_tool(tools2, "beta")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect("fresh beta succeeds");
    assert_eq!(beta_fresh.content, "OK:beta_mutating:beta");

    // 3. Mid-call crash does NOT auto-replay; subsequent concurrent reconnect with schema change
    //    rejects both callers and never sends tools/call.
    let crash_err = find_tool(tools2, "crash_mid_call")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect_err("mid-call crash must fail");
    assert!(!crash_err.is_contract_changed(), "mid-call crash is not contract change: {crash_err}");
    wait_for_file(&exited_file).await;
    let _ = std::fs::remove_file(&exited_file);
    let calls_after_crash = std::fs::read_to_string(&calls_file).expect("read calls log");
    assert_eq!(
        calls_after_crash.lines().filter(|line| *line == "beta_mutating:crash_mid_call").count(),
        1,
        "mid-call crash must never auto-replay: {calls_after_crash}"
    );

    std::fs::write(&mode_file, "beta_schema_changed").expect("write beta_schema_changed");
    let (res_a, res_b) = tokio::join!(
        find_tool(tools2, "alpha").call(serde_json::Map::new(), &cancel),
        find_tool(tools2, "beta").call(serde_json::Map::new(), &cancel),
    );
    let err_a = res_a.expect_err("concurrent alpha must fail on schema change");
    let err_b = res_b.expect_err("concurrent beta must fail on schema change");
    assert!(err_a.is_contract_changed() && err_b.is_contract_changed());
    let calls_after_schema = std::fs::read_to_string(&calls_file).expect("read calls log");
    assert!(
        !calls_after_schema.contains("beta_schema_changed:"),
        "concurrent reconnect on schema drift must never execute tools/call: {calls_after_schema}"
    );

    // 4. Sibling removal on reconnect latches drift even when surviving tool is called.
    let disc3 = manager.discover(&ws, &cancel, &[]).await;
    let tools3 = &disc3.servers[0].tools;
    let _ = find_tool(tools3, "exit_after")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect("exit_after succeeds");
    wait_for_file(&exited_file).await;
    std::fs::write(&mode_file, "beta_removed").expect("write beta_removed");

    let removed_err = find_tool(tools3, "alpha")
        .call(serde_json::Map::new(), &cancel)
        .await
        .expect_err("sibling removal must latch contract drift");
    assert!(removed_err.is_contract_changed());
    assert!(removed_err.to_string().contains("removed 'beta'"));
    let calls_after_remove = std::fs::read_to_string(&calls_file).expect("read calls log");
    assert!(
        !calls_after_remove.contains("beta_removed:"),
        "sibling removal must block stale execution: {calls_after_remove}"
    );

    manager.shutdown().await;
}
