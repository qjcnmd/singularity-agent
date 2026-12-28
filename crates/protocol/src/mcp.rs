use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
};

/// Placeholder returned over RPC for every configured secret value.
///
/// Saving the placeholder back reuses the stored value; sending a different value overrides it.
pub const MCP_REDACTED_SECRET: &str = "[configured]";

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpTransportConfig {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
}

impl fmt::Debug for McpTransportConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stdio { command, args, cwd, env } => f
                .debug_struct("Stdio")
                .field("command", command)
                .field("args_count", &args.len())
                .field("cwd", cwd)
                .field("env_keys", &env.keys().collect::<Vec<_>>())
                .finish(),
            Self::Http { url, headers } => f
                .debug_struct("Http")
                .field("url", &redact_url_for_debug(url))
                .field("header_keys", &headers.keys().collect::<Vec<_>>())
                .finish(),
        }
    }
}

fn redact_url_for_debug(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or("");
    let Some((scheme, rest)) = without_query.split_once("://") else {
        return "[redacted]".to_string();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}{path}")
}

fn url_authority(url: &str) -> Option<(usize, usize)> {
    let scheme_end = url.find("://")? + 3;
    let rest = url.get(scheme_end..)?;
    let authority_len = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some((scheme_end, scheme_end + authority_len))
}

/// Returns the raw userinfo component (before `@`) when the URL embeds credentials.
pub fn url_userinfo(url: &str) -> Option<&str> {
    let (start, end) = url_authority(url)?;
    let authority = url.get(start..end)?;
    let at = authority.rfind('@')?;
    authority.get(..at)
}

pub fn url_has_redacted_credentials(url: &str) -> bool {
    let userinfo_redacted = url_userinfo(url).is_some_and(|userinfo| {
        userinfo == MCP_REDACTED_SECRET || userinfo.eq_ignore_ascii_case("%5Bconfigured%5D")
    });
    userinfo_redacted || url_query(url).is_some_and(query_has_placeholder)
}

/// Replaces embedded credentials with the RPC placeholder, leaving scheme, host, path and query.
pub fn redact_url_credentials(url: &str) -> String {
    let mut redacted = match url_authority(url).and_then(|(start, end)| {
        let at = url.get(start..end)?.rfind('@')?;
        Some((start, at))
    }) {
        Some((start, at)) => {
            let (head, tail) = url.split_at(start);
            let (_, after) = tail.split_at(at + 1);
            format!("{head}{MCP_REDACTED_SECRET}@{after}")
        }
        None => url.to_owned(),
    };
    if let Some((query_start, query_end)) = query_bounds(&redacted) {
        let query = redacted.get(query_start..query_end).unwrap_or("").to_owned();
        let redacted_query = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((key, _)) => format!("{key}={MCP_REDACTED_SECRET}"),
                None => pair.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("&");
        redacted.replace_range(query_start..query_end, &redacted_query);
    }
    redacted
}

fn query_bounds(url: &str) -> Option<(usize, usize)> {
    let start = url.find('?')? + 1;
    let end = url.get(start..)?.find('#').map_or(url.len(), |offset| start + offset);
    Some((start, end))
}

fn url_query(url: &str) -> Option<&str> {
    let (start, end) = query_bounds(url)?;
    url.get(start..end)
}

fn query_value_is_placeholder(value: &str) -> bool {
    value == MCP_REDACTED_SECRET || value.eq_ignore_ascii_case("%5Bconfigured%5D")
}

fn query_has_placeholder(query: &str) -> bool {
    query
        .split('&')
        .any(|pair| pair.split_once('=').is_some_and(|(_, value)| query_value_is_placeholder(value)))
}

fn query_raw_values(query: &str) -> BTreeMap<&str, VecDeque<&str>> {
    let mut values = BTreeMap::new();
    for (key, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        values.entry(key).or_insert_with(VecDeque::new).push_back(value);
    }
    values
}

/// Restores stored userinfo/query values when `incoming` still carries RPC placeholders.
///
/// Returns `None` when the placeholder has no stored credential to reuse.
pub fn restore_redacted_url_credentials(stored: &str, incoming: &str) -> Option<String> {
    if !url_has_redacted_credentials(incoming) {
        return Some(incoming.to_owned());
    }
    let mut restored = incoming.to_owned();
    if let Some((start, end)) = url_authority(&restored)
        && let Some(at) = restored.get(start..end).and_then(|authority| authority.rfind('@'))
        && restored.get(start..start + at).is_some_and(query_value_is_placeholder)
    {
        let stored_userinfo = url_userinfo(stored)?;
        if stored_userinfo.is_empty() || query_value_is_placeholder(stored_userinfo) {
            return None;
        }
        restored.replace_range(start..start + at, stored_userinfo);
    }
    if let Some((start, end)) = query_bounds(&restored) {
        let mut stored_query = url_query(stored).map(query_raw_values).unwrap_or_default();
        let query = restored.get(start..end).unwrap_or("").to_owned();
        let mut rebuilt = Vec::new();
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=') {
                let previous = stored_query.get_mut(key).and_then(VecDeque::pop_front);
                if query_value_is_placeholder(value) {
                    rebuilt.push(format!("{key}={}", previous?));
                    continue;
                }
            }
            rebuilt.push(pair.to_owned());
        }
        restored.replace_range(start..end, &rebuilt.join("&"));
    }
    Some(restored)
}

impl McpTransportConfig {
    /// Redacted copy for RPC responses: env/header values and URL credentials are placeholders.
    #[must_use]
    pub fn redacted(&self) -> Self {
        match self {
            Self::Stdio { command, args, cwd, env } => Self::Stdio {
                command: command.clone(),
                args: args.clone(),
                cwd: cwd.clone(),
                env: env.keys().map(|key| (key.clone(), MCP_REDACTED_SECRET.to_owned())).collect(),
            },
            Self::Http { url, headers } => Self::Http {
                url: redact_url_credentials(url),
                headers: headers.keys().map(|key| (key.clone(), MCP_REDACTED_SECRET.to_owned())).collect(),
            },
        }
    }
}

impl McpServerInput {
    #[must_use]
    pub fn redacted(&self) -> Self {
        Self {
            server_id: self.server_id.clone(),
            startup_timeout_sec: self.startup_timeout_sec,
            tool_timeout_sec: self.tool_timeout_sec,
            transport: self.transport.redacted(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpServerInput {
    pub server_id: String,
    pub startup_timeout_sec: u64,
    pub tool_timeout_sec: u64,
    pub transport: McpTransportConfig,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpSaveParams {
    pub server: McpServerInput,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpServerParams {
    pub server_id: String,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum McpConnectionState {
    NotConnected,
    Connecting,
    Connected { tools: Vec<McpToolInfo> },
    Failed { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerState {
    pub server: McpServerInput,
    pub connection: McpConnectionState,
}
