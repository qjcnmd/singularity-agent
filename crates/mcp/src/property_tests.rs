use std::collections::BTreeMap;

use proptest::prelude::*;
use protocol::McpTransportConfig;
use serde_json::json;

use crate::config::ServerConfig;

fn token_strategy() -> impl Strategy<Value = String> {
    "sec_[a-zA-Z0-9_-]{6,20}"
}

fn server_config_strategy() -> impl Strategy<Value = ServerConfig> {
    let stdio = (
        1u64..=600,
        1u64..=600,
        "[a-zA-Z0-9_./-]{1,16}",
        prop::collection::vec("[a-zA-Z0-9_=-]{0,12}", 0..4),
        prop::option::of("[a-zA-Z0-9_./-]{1,16}"),
        prop::collection::btree_map("[A-Z_]{1,12}", "[a-zA-Z0-9_/-]{0,16}", 0..4),
    )
        .prop_map(|(startup_timeout_sec, tool_timeout_sec, command, args, cwd, env)| ServerConfig {
            startup_timeout_sec,
            tool_timeout_sec,
            transport: McpTransportConfig::Stdio { command, args, cwd, env },
        });

    let http = (
        1u64..=600,
        1u64..=600,
        "[a-z0-9-]{1,12}",
        prop::collection::btree_map("[A-Za-z-]{1,16}", "[a-zA-Z0-9_ .=:-]{1,24}", 0..4),
    )
        .prop_map(|(startup_timeout_sec, tool_timeout_sec, path, headers)| ServerConfig {
            startup_timeout_sec,
            tool_timeout_sec,
            transport: McpTransportConfig::Http {
                url: format!("https://mcp.example.com/{path}"),
                headers,
            },
        });

    prop_oneof![stdio, http]
}

#[test]
fn server_config_defaults_and_rejects_unknown_or_null_fields() {
    let stdio: ServerConfig =
        serde_json::from_value(json!({ "type": "stdio", "command": "node" })).expect("default stdio");
    assert_eq!(stdio.startup_timeout_sec, 30);
    assert_eq!(stdio.tool_timeout_sec, 120);

    let http: ServerConfig = serde_json::from_value(json!({
        "type": "http",
        "url": "https://mcp.example.com/rpc"
    }))
    .expect("default http");
    assert_eq!(http.startup_timeout_sec, 30);
    assert_eq!(http.tool_timeout_sec, 120);

    assert!(
        serde_json::from_value::<ServerConfig>(json!({
            "type": "stdio",
            "command": "node",
            "startupTimeoutSec": null
        }))
        .is_err(),
        "null startupTimeoutSec must be rejected"
    );
    assert!(
        serde_json::from_value::<ServerConfig>(json!({
            "type": "http",
            "url": "https://mcp.example.com/rpc",
            "unexpectedFlag": true
        }))
        .is_err(),
        "unknown field on http server must be rejected"
    );
    assert!(
        serde_json::from_value::<ServerConfig>(json!({
            "type": "stdio",
            "command": "node",
            "url": "https://wrong-variant.example.com"
        }))
        .is_err(),
        "cross-variant field on stdio server must be rejected"
    );
    assert!(
        serde_json::from_value::<ServerConfig>(json!({
            "type": "sse",
            "url": "https://mcp.example.com/sse"
        }))
        .is_err(),
        "unknown transport type must be rejected"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn server_config_serde_roundtrip_and_unknown_field_rejection(
        config in server_config_strategy(),
        unknown_key in "extra_[a-z]{3,10}",
    ) {
        let mut value = serde_json::to_value(&config).expect("serialize ServerConfig");
        let parsed: ServerConfig = serde_json::from_value(value.clone()).expect("roundtrip ServerConfig");
        prop_assert_eq!(parsed, config);

        value
            .as_object_mut()
            .expect("ServerConfig serializes as object")
            .insert(unknown_key, json!("bogus"));
        prop_assert!(serde_json::from_value::<ServerConfig>(value).is_err());
    }

    #[test]
    fn redact_strips_auth_scheme_tokens_and_query_values_without_corrupting_non_secret_headers(
        scheme in prop_oneof![
            Just("Bearer"),
            Just("bearer"),
            Just("BEARER"),
            Just("Basic"),
            Just("basic"),
            Just("Token"),
            Just("tOkEn"),
        ],
        auth_header in prop_oneof![
            Just("Authorization"),
            Just("authorization"),
            Just("X-Api-Key"),
            Just("X-Auth-Token"),
        ],
        header_secret in token_strategy(),
        query_secret_a in token_strategy(),
        query_secret_b in token_strategy(),
    ) {
        let mut headers = BTreeMap::new();
        headers.insert(auth_header.to_owned(), format!("{scheme} {header_secret}"));
        headers.insert("Accept-Language".to_owned(), "en".to_owned());
        headers.insert("X-Mode".to_owned(), "ro".to_owned());
        headers.insert("User-Agent".to_owned(), "probe-client".to_owned());

        let config = ServerConfig {
            startup_timeout_sec: 30,
            tool_timeout_sec: 120,
            transport: McpTransportConfig::Http {
                url: format!("https://mcp.example.com/rpc?api_key={query_secret_a}&v=1&sig={query_secret_b}"),
                headers,
            },
        };

        let bare_auth_err = config.redact(format!("rejected token {header_secret} on connection"));
        prop_assert!(!bare_auth_err.contains(&header_secret));
        prop_assert!(bare_auth_err.contains("[redacted]"));
        prop_assert!(bare_auth_err.contains("connection"));

        let full_auth_err = config.redact(format!("header failed: {scheme} {header_secret}"));
        prop_assert!(!full_auth_err.contains(&header_secret));
        prop_assert!(full_auth_err.contains("[redacted]"));

        let query_err = config.redact(format!(
            "upstream rejected {query_secret_a} and {query_secret_b} in ro mode for probe-client"
        ));
        prop_assert!(!query_err.contains(&query_secret_a));
        prop_assert!(!query_err.contains(&query_secret_b));
        prop_assert!(query_err.contains("in ro mode for probe-client"));

        let benign_err = config.redact("connection error in en/ro probe-client".to_owned());
        prop_assert_eq!(benign_err, "connection error in en/ro probe-client");
    }
}
