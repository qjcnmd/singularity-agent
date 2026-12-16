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
