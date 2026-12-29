use std::collections::BTreeMap;

use protocol::McpTransportConfig;
use serde_json::json;

use crate::config::{Credentials, ServerConfig};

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
        config.clone().validate("test", Credentials::OnDisk).expect("valid configuration");
        for (startup_timeout_sec, tool_timeout_sec) in [(0, 1), (1, 0)] {
            let invalid = ServerConfig {
                startup_timeout_sec,
                tool_timeout_sec,
                ..config.clone()
            };
            assert!(invalid.validate("test", Credentials::OnDisk).is_err());
        }
        let mut encoded = serde_json::to_value(&config).expect("serialize ServerConfig");
        let parsed: ServerConfig = serde_json::from_value(encoded.clone()).expect("roundtrip ServerConfig");
        assert_eq!(parsed, config);
        encoded
            .as_object_mut()
            .expect("ServerConfig object")
            .insert("unexpectedFlag".into(), json!(true));
        assert!(serde_json::from_value::<ServerConfig>(encoded).is_err());
    }

    let duplicate: ServerConfig = serde_json::from_value(json!({
        "type": "http", "url": "https://mcp.example.com/rpc",
        "headers": { "X-Api-Key": "first", "x-api-key": "second" }
    }))
    .expect("HTTP configuration");
    assert!(duplicate.validate("test", Credentials::OnDisk).is_err());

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
    appendFileSync(callsFile, `list:${readMode()}\n`);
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

fn find_tool<'a>(tools: &'a [crate::McpTool], name: &str) -> &'a crate::McpTool {
    tools.iter().find(|tool| tool.name == name).expect("expected MCP tool")
}

struct StatefulMcpHarness {
    _tmp: TempDirGuard,
    ws: std::path::PathBuf,
    script: std::path::PathBuf,
    mode_file: std::path::PathBuf,
    calls_file: std::path::PathBuf,
    exited_file: std::path::PathBuf,
    manager: crate::McpManager,
    cancel: tokio_util::sync::CancellationToken,
}

impl StatefulMcpHarness {
    async fn start(prefix: &str, initial_mode: &str) -> Self {
        let tmp = TempDirGuard::new(prefix);
        let home = tmp.0.join("home");
        let ws = tmp.0.join("ws");
        std::fs::create_dir_all(&home).expect("create home");
        std::fs::create_dir_all(&ws).expect("create ws");

        let mode_file = tmp.0.join("mode.txt");
        let calls_file = tmp.0.join("calls.log");
        let exited_file = tmp.0.join("exited.txt");
        std::fs::write(&mode_file, initial_mode).expect("write initial mode");
        let script = write_stateful_mcp_script(&tmp.0);

        let harness = Self {
            _tmp: tmp,
            ws,
            script,
            mode_file,
            calls_file,
            exited_file,
            manager: crate::McpManager::open(home),
            cancel: tokio_util::sync::CancellationToken::new(),
        };
        harness.save(15).await;
        harness
    }

    async fn save(&self, tool_timeout_sec: u64) {
        let env = BTreeMap::from([
            ("MCP_MODE_FILE".into(), self.mode_file.to_string_lossy().into_owned()),
            ("MCP_CALLS_FILE".into(), self.calls_file.to_string_lossy().into_owned()),
            ("MCP_EXITED_FILE".into(), self.exited_file.to_string_lossy().into_owned()),
        ]);
        let server = protocol::McpServerInput {
            server_id: "stateful".into(),
            startup_timeout_sec: 15,
            tool_timeout_sec,
            transport: McpTransportConfig::Stdio {
                command: "node".into(),
                args: vec![self.script.to_string_lossy().into_owned()],
                cwd: None,
                env,
            },
        };
        self.manager.save(server, &self.ws).await.expect("save stateful mcp server");
    }

    async fn discover(&self) -> Vec<crate::McpTool> {
        self.manager.discover(&self.ws, &self.cancel, &[]).await.servers.remove(0).tools
    }

    fn set_mode(&self, mode: &str) {
        std::fs::write(&self.mode_file, mode).expect("write mode");
    }

    async fn wait_for_exit(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let servers = self.manager.list(&self.ws).await.expect("read server status");
                if self.exited_file.exists()
                    && matches!(servers[0].connection, protocol::McpConnectionState::Failed { .. })
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("server exited and transport closed");
    }

    async fn exit_server_and_switch(&self, tools: &[crate::McpTool], next_mode: &str) {
        let _ = find_tool(tools, "exit_after")
            .call(serde_json::Map::new(), &self.cancel)
            .await
            .expect("exit_after succeeds");
        self.wait_for_exit().await;
        let _ = std::fs::remove_file(&self.exited_file);
        self.set_mode(next_mode);
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(&self.calls_file).unwrap_or_default()
    }

    async fn shutdown(self) {
        self.manager.shutdown().await;
    }
}

#[tokio::test]
async fn reconnect_transparently_reuses_connection_when_contract_unchanged() {
    let h = StatefulMcpHarness::start("mcp-same-contract", "gen1").await;
    let excluded = h.manager.discover_only(&h.ws, &h.cancel, &["other".into()]).await;
    assert!(excluded.error.is_none() && excluded.servers.is_empty());
    let tools = h.discover().await;
    let selected = h.manager.discover_only(&h.ws, &h.cancel, &["stateful".into()]).await;
    assert!(selected.servers.iter().any(|s| s.id == "stateful" && s.error.is_none()));
    assert!(find_tool(&tools, "alpha").read_only && find_tool(&tools, "beta").read_only);
    assert!(!find_tool(&tools, "alpha").has_no_args());
    assert!(find_tool(&tools, "exit_after").has_no_args());
    let cancelled = h.cancel.child_token();
    cancelled.cancel();
    assert!(find_tool(&tools, "alpha").call(serde_json::Map::new(), &cancelled).await.is_err());
    assert!(!h.calls().contains("gen1:alpha"));

    h.exit_server_and_switch(&tools, "same_reordered_desc").await;

    let alpha = find_tool(&tools, "alpha")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect("reordered + description-only change must reconnect transparently");
    assert_eq!(alpha.content, "OK:same_reordered_desc:alpha");
    assert!(!alpha.is_error);
    let beta = find_tool(&tools, "beta")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect("sibling beta reuses transparent reconnect");
    assert_eq!(beta.content, "OK:same_reordered_desc:beta");
    h.shutdown().await;
}

#[tokio::test]
async fn reconnect_contract_drift_latches_slot_blocks_siblings_and_handles_removal() {
    let h = StatefulMcpHarness::start("mcp-drift", "gen1").await;
    let tools1 = h.discover().await;

    h.exit_server_and_switch(&tools1, "beta_mutating").await;
    let alpha_err = find_tool(&tools1, "alpha")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect_err("sibling read_only change must reject stale snapshot");
    assert!(
        alpha_err.is_contract_changed()
            && alpha_err.to_string().contains("beta")
            && alpha_err.to_string().contains("read_only")
    );
    let beta_err = find_tool(&tools1, "beta")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect_err("latched slot must reject stale sibling beta immediately");
    assert!(beta_err.is_contract_changed());
    assert_eq!(h.calls().lines().filter(|line| *line == "list:beta_mutating").count(), 1);
    assert!(
        !h.calls().contains("beta_mutating:"),
        "stale snapshot must never send tools/call: {}",
        h.calls()
    );

    let tools2 = h.discover().await;
    assert!(!find_tool(&tools2, "beta").read_only);
    let beta_fresh = find_tool(&tools2, "beta")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect("fresh beta succeeds");
    assert_eq!(beta_fresh.content, "OK:beta_mutating:beta");

    h.exit_server_and_switch(&tools2, "beta_removed").await;
    let removed_err = find_tool(&tools2, "alpha")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect_err("sibling removal must latch contract drift");
    assert!(removed_err.is_contract_changed() && removed_err.to_string().contains("removed 'beta'"));
    assert!(
        !h.calls().contains("beta_removed:"),
        "sibling removal must block stale execution: {}",
        h.calls()
    );
    let tools3 = h.discover().await;
    h.exit_server_and_switch(&tools3, "empty").await;
    let empty = find_tool(&tools3, "alpha")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect_err("empty list must invalidate every stale tool");
    assert!(empty.is_contract_changed() && empty.to_string().contains("removed 'alpha'"));
    assert!(!h.calls().contains("empty:"));
    h.shutdown().await;
}

#[tokio::test]
async fn mid_call_crash_never_replays_and_concurrent_schema_drift_rejects_all() {
    let h = StatefulMcpHarness::start("mcp-crash-concurrent", "beta_mutating").await;
    let tools = h.discover().await;

    let crash_err = find_tool(&tools, "crash_mid_call")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect_err("mid-call crash must fail");
    assert!(!crash_err.is_contract_changed(), "mid-call crash is not contract change: {crash_err}");
    h.wait_for_exit().await;
    assert_eq!(
        h.calls().lines().filter(|line| *line == "beta_mutating:crash_mid_call").count(),
        1,
        "mid-call crash must never auto-replay: {}",
        h.calls()
    );

    h.set_mode("beta_schema_changed");
    let (res_a, res_b) = tokio::join!(
        find_tool(&tools, "alpha").call(serde_json::Map::new(), &h.cancel),
        find_tool(&tools, "beta").call(serde_json::Map::new(), &h.cancel),
    );
    assert!(res_a.expect_err("concurrent alpha must fail").is_contract_changed());
    assert!(res_b.expect_err("concurrent beta must fail").is_contract_changed());
    assert_eq!(h.calls().lines().filter(|line| *line == "list:beta_schema_changed").count(), 1);
    assert!(
        !h.calls().contains("beta_schema_changed:"),
        "concurrent reconnect on schema drift must never execute tools/call: {}",
        h.calls()
    );
    h.shutdown().await;
}

#[tokio::test]
async fn retired_slot_requires_prefix_invalidation_and_rediscovers() {
    let h = StatefulMcpHarness::start("mcp-retired", "gen1").await;
    let tools = h.discover().await;
    assert_eq!(
        find_tool(&tools, "alpha")
            .call(serde_json::Map::new(), &h.cancel)
            .await
            .expect("initial call")
            .content,
        "OK:gen1:alpha"
    );
    h.save(16).await;
    let retired = find_tool(&tools, "alpha")
        .call(serde_json::Map::new(), &h.cancel)
        .await
        .expect_err("retired slot must reject the stale tool");
    assert!(
        retired.should_invalidate_prefix(),
        "a retired slot must invalidate the prefix cache: {retired}"
    );
    assert!(!retired.is_contract_changed(), "retirement is not a tool contract change: {retired}");
    let fresh = h.discover().await;
    assert_eq!(
        find_tool(&fresh, "alpha")
            .call(serde_json::Map::new(), &h.cancel)
            .await
            .expect("rediscovers after retirement")
            .content,
        "OK:gen1:alpha"
    );
    h.shutdown().await;
}

#[tokio::test]
async fn rpc_redacts_mcp_credentials_reuses_them_and_isolates_bad_entries() {
    let tmp = TempDirGuard::new("mcp-config-isolation");
    let home = tmp.0.join("home");
    let ws = tmp.0.join("ws");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&ws).expect("create workspace");
    let raw = json!({
        "mcpServers": {
            "remote": {
                "type": "http",
                "url": "https://alice:topsecret@mcp.example.com/rpc?scope=read&api_key=querysecret&scope=write",
                "headers": {
                    "Authorization": "Bearer bearer-secret",
                    "X-Trace": "trace-value"
                },
                "startupTimeoutSec": 10,
                "toolTimeoutSec": 20
            },
            "shortcut": { "type": "http", "url": "https:/alice:shortcut-secret@mcp.example.com/" },
            "Authorization: Bearer id-secret": { "type": "http", "url": false },
            "broken": { "type": "stdio", "command": 123 },
            "badheaders": { "type": "http", "url": "https://example.com", "headers": "Bearer header-secret" },
            "badenv": { "type": "stdio", "command": "node", "env": "API_KEY=env-secret" },
            "badname": {
                "type": "http", "url": "https://example.com",
                "headers": { "Authorization: Bearer misplaced-secret": "" }
            },
            "badurl": { "type": "http", "url": "ftp://mcp.example.com/rpc" },
            "unparsed": { "type": "http", "url": "bad", "headers": { "Authorization": "Bearer bearer-secret" } }
        }
    });
    std::fs::write(home.join("mcp.json"), raw.to_string()).expect("write mcp.json");
    let manager = crate::McpManager::open(home.clone());
    let states = manager.list(&ws).await.expect("a malformed entry must not fail the list");
    let serialized = serde_json::to_string(&states).expect("serialize states");
    for leaked in [
        "topsecret",
        "shortcut-secret",
        "querysecret",
        "bearer-secret",
        "trace-value",
        "header-secret",
        "env-secret",
    ] {
        assert!(!serialized.contains(leaked), "RPC state leaked `{leaked}`: {serialized}");
    }
    let malformed = [
        ("broken", "MCP 配置无效。"),
        ("badheaders", "MCP 配置无效。"),
        ("badenv", "MCP 配置无效。"),
        ("badname", "请求头名称无效。"),
        ("badurl", "请填写完整的 HTTP 或 HTTPS 地址。"),
        ("unparsed", "请填写完整的 HTTP 或 HTTPS 地址。"),
        ("Authorization: Bearer id-secret", "MCP 配置无效。"),
    ];
    let ids = malformed.map(|(id, _)| id.to_owned());
    let discovery = manager.discover_only(&ws, &tokio_util::sync::CancellationToken::new(), &ids).await;
    assert_eq!(discovery.servers.len(), malformed.len());
    for (id, expected) in malformed {
        let state = states.iter().find(|state| state.server.server_id == id).expect("entry state");
        assert!(
            matches!(&state.connection, protocol::McpConnectionState::Failed { error } if error == expected),
            "{id} must carry its own configuration error"
        );
        let server = discovery.servers.iter().find(|server| server.id == id).expect("discovery");
        assert_eq!(server.error.as_deref(), Some(expected));
        let prompt = server.prompt.as_deref().expect("unavailable server prompt");
        assert_eq!(prompt.lines().last(), Some(expected));
        assert!(!prompt.contains("-secret"), "MCP discovery leaked a malformed credential");
    }
    let remote = states.iter().find(|state| state.server.server_id == "remote").expect("remote state");
    assert_eq!(remote.server.startup_timeout_sec, 10);
    assert_eq!(remote.server.tool_timeout_sec, 20);
    let McpTransportConfig::Http { url, headers } = &remote.server.transport else {
        panic!("remote must stay HTTP");
    };
    assert!(protocol::url_has_redacted_credentials(url) && !url.contains("alice"));
    for value in headers.values() {
        assert_eq!(value, protocol::MCP_REDACTED_SECRET);
    }
    assert_eq!(headers.len(), 2);

    for (id, target, reuse_headers) in [
        ("remote", "https://other.example.com/rpc", true),
        ("remote", "http://[configured]@mcp.example.com/rpc", false),
        ("remote", "https://mcp.example.com:8443/rpc?api_key=%5Bconfigured%5D", false),
        ("unparsed", "https://mcp.example.com/rpc", true),
    ] {
        let mut changed = remote.server.clone();
        changed.server_id = id.into();
        changed.transport = McpTransportConfig::Http {
            url: target.into(),
            headers: if reuse_headers {
                headers.clone()
            } else {
                BTreeMap::new()
            },
        };
        let error = manager.save(changed, &ws).await.expect_err("cannot reuse credentials across origins");
        assert!(error.to_string().contains("重新填写凭据"));
    }

    let shortcut = states.iter().find(|s| s.server.server_id == "shortcut").unwrap();
    assert!(!format!("{shortcut:?}").contains("shortcut-secret"));
    manager.save(shortcut.server.clone(), &ws).await.expect("reuse URL credentials");

    let mut same_origin = remote.server.clone();
    if let McpTransportConfig::Http { url, .. } = &mut same_origin.transport {
        *url = url.replace("/rpc", ":443/v2");
    }
    manager
        .save(same_origin, &ws)
        .await
        .expect("saving the redacted form must reuse stored secrets");
    let disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("mcp.json")).expect("read disk"))
            .expect("parse disk");
    assert_eq!(disk["mcpServers"]["shortcut"]["url"], raw["mcpServers"]["shortcut"]["url"]);
    for id in &ids {
        assert_eq!(disk["mcpServers"][id], raw["mcpServers"][id], "preserve invalid entry {id}");
    }
    assert_eq!(
        disk.pointer("/mcpServers/remote/url").and_then(serde_json::Value::as_str),
        Some("https://alice:topsecret@mcp.example.com:443/v2?scope=read&api_key=querysecret&scope=write")
    );
    assert_eq!(
        disk.pointer("/mcpServers/remote/headers/Authorization")
            .and_then(serde_json::Value::as_str),
        Some("Bearer bearer-secret")
    );
    assert_eq!(
        disk.pointer("/mcpServers/remote/headers/X-Trace").and_then(serde_json::Value::as_str),
        Some("trace-value")
    );

    let mut changed = remote.server.clone();
    if let McpTransportConfig::Http { headers, .. } = &mut changed.transport {
        headers.insert("Authorization".into(), "Bearer new-secret".into());
    }
    manager.save(changed, &ws).await.expect("explicit new secret overrides stored value");
    let disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("mcp.json")).expect("read disk"))
            .expect("parse disk");
    assert_eq!(
        disk.pointer("/mcpServers/remote/headers/Authorization")
            .and_then(serde_json::Value::as_str),
        Some("Bearer new-secret")
    );
    assert_eq!(
        disk.pointer("/mcpServers/remote/headers/X-Trace").and_then(serde_json::Value::as_str),
        Some("trace-value")
    );

    let mut replaced = remote.server.clone();
    replaced.transport = McpTransportConfig::Http {
        url: "https://other.example.com/rpc".into(),
        headers: BTreeMap::from([("Authorization".into(), "Bearer replacement".into())]),
    };
    manager.save(replaced, &ws).await.expect("new credentials allow a different origin");

    manager
        .save(
            protocol::McpServerInput {
                server_id: "broken".into(),
                startup_timeout_sec: 30,
                tool_timeout_sec: 120,
                transport: McpTransportConfig::Stdio {
                    command: "node".into(),
                    args: Vec::new(),
                    cwd: None,
                    env: BTreeMap::new(),
                },
            },
            &ws,
        )
        .await
        .expect("a broken entry must not block saving its repair");
    let repaired = manager.list(&ws).await.expect("list after repair");
    let broken = repaired.iter().find(|state| state.server.server_id == "broken").expect("repaired entry");
    assert!(matches!(broken.connection, protocol::McpConnectionState::NotConnected));
    let new_with_placeholder = protocol::McpServerInput {
        server_id: "fresh".into(),
        startup_timeout_sec: 30,
        tool_timeout_sec: 120,
        transport: McpTransportConfig::Http {
            url: "https://fresh.example.com/rpc".into(),
            headers: BTreeMap::from([("Authorization".into(), protocol::MCP_REDACTED_SECRET.into())]),
        },
    };
    assert!(
        manager.save(new_with_placeholder, &ws).await.is_err(),
        "a placeholder without a stored credential must be rejected, not persisted"
    );
    manager.shutdown().await;
}
