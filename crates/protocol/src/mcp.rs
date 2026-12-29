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
                .field("env_count", &env.len())
                .finish(),
            Self::Http { headers, .. } => {
                f.debug_struct("Http").field("header_count", &headers.len()).finish_non_exhaustive()
            }
        }
    }
}

/// Returns the raw userinfo component (before `@`) when the URL embeds credentials.
pub fn url_userinfo(url: &str) -> Option<&str> {
    // HTTP URL parsing accepts missing, repeated and mixed slashes after the scheme.
    let base = url.split(['?', '#']).next()?;
    let authority = base
        .split_once(':')?
        .1
        .trim_start_matches(['/', '\\', '\t', '\r', '\n'])
        .split(['/', '\\'])
        .next()?;
    Some(authority.rsplit_once('@')?.0)
}

fn is_placeholder(value: &str) -> bool {
    value == MCP_REDACTED_SECRET || value.eq_ignore_ascii_case("%5Bconfigured%5D")
}

// None identifies userinfo. Query values retain their raw key and occurrence order.
fn url_credentials(url: &str) -> impl Iterator<Item = (Option<&str>, &str)> {
    let userinfo = url_userinfo(url).map(|value| (None, value));
    let query = url.split_once('?').map_or("", |(_, query)| query);
    let query = query.split_once('#').map_or(query, |(query, _)| query);
    userinfo.into_iter().chain(query.split('&').filter_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        Some((Some(key), value))
    }))
}

pub fn url_has_redacted_credentials(url: &str) -> bool {
    url_credentials(url).any(|(_, value)| is_placeholder(value))
}

fn rewrite_credentials<'a>(
    url: &'a str,
    mut replace: impl FnMut(Option<&'a str>, &'a str) -> Option<&'a str>,
) -> Option<String> {
    let mut output = String::with_capacity(url.len());
    let mut rest = url;
    for (key, value) in url_credentials(url) {
        let range = rest.substr_range(value).expect("credentials are ordered slices of the URL");
        output.push_str(rest.split_at(range.start).0);
        output.push_str(replace(key, value)?);
        rest = rest.split_at(range.end).1;
    }
    output.push_str(rest);
    Some(output)
}

/// Replaces embedded credentials with the RPC placeholder, preserving the original URL spelling.
pub fn redact_url_credentials(url: &str) -> String {
    rewrite_credentials(url, |_, _| Some(MCP_REDACTED_SECRET)).expect("redaction always has a replacement")
}

/// Restores stored userinfo/query values when `incoming` still carries RPC placeholders.
///
/// Returns `None` when the placeholder has no stored credential to reuse.
pub fn restore_redacted_url_credentials(stored: &str, incoming: &str) -> Option<String> {
    let mut previous = BTreeMap::new();
    for (key, value) in url_credentials(stored) {
        previous.entry(key).or_insert_with(VecDeque::new).push_back(value);
    }
    rewrite_credentials(incoming, |key, value| {
        // Explicit changes still consume a position among repeated keys.
        let old = previous.get_mut(&key).and_then(VecDeque::pop_front);
        if !is_placeholder(value) {
            return Some(value);
        }
        old.filter(|raw| key.is_some() || (!raw.is_empty() && !is_placeholder(raw)))
    })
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
