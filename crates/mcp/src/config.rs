#![deny(clippy::indexing_slicing, clippy::string_slice)]

use crate::McpError;
use protocol::{MCP_REDACTED_SECRET, McpServerInput, McpTransportConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{borrow::Cow, collections::BTreeMap, path::Path};

const DEFAULT_STARTUP_TIMEOUT_SEC: u64 = 30;
const DEFAULT_TOOL_TIMEOUT_SEC: u64 = 120;

#[derive(Default, Serialize)]
pub(crate) struct Configuration {
    #[serde(rename = "mcpServers")]
    pub(crate) servers: BTreeMap<String, Entry>,
}

pub(crate) enum Entry {
    Valid(ServerConfig),
    Invalid { raw: Value, error: McpError },
}

impl Serialize for Entry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // Keep the on-disk field order of serde_json::Map for both valid and malformed entries.
            Self::Valid(server) => {
                serde_json::to_value(server).map_err(serde::ser::Error::custom)?.serialize(serializer)
            }
            Self::Invalid { raw, .. } => raw.serialize(serializer),
        }
    }
}

impl Entry {
    fn parse(id: &str, raw: Value) -> Self {
        let parsed = ServerConfig::deserialize(&raw)
            // Serde type errors can quote credentials verbatim in the discovery prompt.
            .map_err(|_| McpError::new(format!("MCP 服务器 {id} 的配置字段无效。")))
            .and_then(|server| server.validate(id).map(|()| server));
        match parsed {
            Ok(server) => Self::Valid(server),
            Err(error) => Self::Invalid {
                raw,
                error: McpError::new(format!("MCP 配置无效：{error}")),
            },
        }
    }

    pub(crate) fn valid(&self) -> Option<&ServerConfig> {
        match self {
            Self::Valid(server) => Some(server),
            Self::Invalid { .. } => None,
        }
    }

    /// Recover editable fields and stored credentials together, even for an invalid entry.
    fn form_values(&self) -> Cow<'_, ServerConfig> {
        match self {
            Self::Valid(server) => Cow::Borrowed(server),
            Self::Invalid { raw, .. } => Cow::Owned(ServerConfig {
                startup_timeout_sec: raw
                    .get("startupTimeoutSec")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_STARTUP_TIMEOUT_SEC),
                tool_timeout_sec: raw
                    .get("toolTimeoutSec")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_TOOL_TIMEOUT_SEC),
                transport: transport_from_raw(raw),
            }),
        }
    }

    pub(crate) fn input(&self, id: &str) -> McpServerInput {
        let server = self.form_values();
        McpServerInput {
            server_id: id.to_owned(),
            startup_timeout_sec: server.startup_timeout_sec,
            tool_timeout_sec: server.tool_timeout_sec,
            transport: server.transport.redacted(),
        }
    }
}

fn transport_from_raw(raw: &Value) -> McpTransportConfig {
    match raw.get("type").and_then(Value::as_str) {
        Some("http") => McpTransportConfig::Http {
            url: raw.get("url").and_then(Value::as_str).unwrap_or("").to_owned(),
            headers: string_map(raw.get("headers")),
        },
        _ => McpTransportConfig::Stdio {
            command: raw.get("command").and_then(Value::as_str).unwrap_or("").to_owned(),
            args: raw
                .get("args")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
            cwd: raw.get("cwd").and_then(Value::as_str).map(str::to_owned),
            env: string_map(raw.get("env")),
        },
    }
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerConfig {
    pub(crate) startup_timeout_sec: u64,
    pub(crate) tool_timeout_sec: u64,
    #[serde(flatten)]
    pub(crate) transport: McpTransportConfig,
}

impl<'de> Deserialize<'de> for ServerConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let startup_timeout_sec = take_timeout(&mut map, "startupTimeoutSec", DEFAULT_STARTUP_TIMEOUT_SEC)?;
        let tool_timeout_sec = take_timeout(&mut map, "toolTimeoutSec", DEFAULT_TOOL_TIMEOUT_SEC)?;
        let transport = McpTransportConfig::deserialize(serde_json::Value::Object(map))
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            startup_timeout_sec,
            tool_timeout_sec,
            transport,
        })
    }
}

fn take_timeout<E: serde::de::Error>(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    default: u64,
) -> Result<u64, E> {
    map.remove(key)
        .map(u64::deserialize)
        .transpose()
        .map_err(E::custom)
        .map(|v| v.unwrap_or(default))
}

impl ServerConfig {
    pub(crate) fn from_input(input: McpServerInput) -> (String, Self) {
        let server = Self {
            startup_timeout_sec: input.startup_timeout_sec,
            tool_timeout_sec: input.tool_timeout_sec,
            transport: input.transport,
        };
        (input.server_id, server)
    }

    pub(crate) fn validate(&self, id: &str) -> Result<(), McpError> {
        if id.is_empty()
            || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(McpError::new("MCP 名称只能包含英文字母、数字、下划线和连字符。"));
        }
        if self.startup_timeout_sec == 0 || self.tool_timeout_sec == 0 {
            return Err(McpError::new("MCP 超时必须大于零秒。"));
        }
        match &self.transport {
            McpTransportConfig::Stdio { command, args, cwd, env } => {
                if command.trim().is_empty()
                    || command.contains('\0')
                    || args.iter().any(|arg| arg.contains('\0'))
                {
                    return Err(McpError::new("MCP 启动命令或参数无效。"));
                }
                if cwd.as_ref().is_some_and(|cwd| cwd.trim().is_empty() || cwd.contains('\0')) {
                    return Err(McpError::new("MCP 工作目录无效。"));
                }
                if env
                    .iter()
                    .any(|(key, value)| key.is_empty() || key.contains(['=', '\0']) || value.contains('\0'))
                {
                    return Err(McpError::new("MCP 环境变量无效。"));
                }
            }
            McpTransportConfig::Http { url, headers } => {
                let parsed = reqwest::Url::parse(url)
                    .map_err(|error| McpError::new(format!("MCP 服务器 {id} 地址无效：{error}")))?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(McpError::new(format!(
                        "MCP 服务器 {id} 地址必须是有效的 HTTP 或 HTTPS URL。"
                    )));
                }
                let mut seen_headers = std::collections::HashSet::with_capacity(headers.len());
                for (key, value) in headers {
                    // A malformed key may contain an entire pasted Authorization header.
                    let name = reqwest::header::HeaderName::from_bytes(key.as_bytes())
                        .map_err(|error| McpError::new(format!("MCP 服务器 {id} 请求头名称无效：{error}")))?;
                    if !seen_headers.insert(name) {
                        return Err(McpError::new(format!("MCP 服务器 {id} 请求头名称重复（{key}）。")));
                    }
                    reqwest::header::HeaderValue::from_str(value).map_err(|error| {
                        McpError::new(format!("MCP 服务器 {id} 请求头值无效（{key}）：{error}"))
                    })?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn redact(&self, mut error: String) -> String {
        const SECRET_KEYS: &[&str] = &["token", "secret", "key", "pass", "auth", "cookie", "credential"];
        const MIN_REDACT_NEEDLE_LEN: usize = 4;

        let mut needles = Vec::new();
        let fields = match &self.transport {
            McpTransportConfig::Http { url, headers } => {
                push_url_secrets(&mut needles, url);
                headers
            }
            McpTransportConfig::Stdio { env, .. } => env,
        };
        for (name, value) in fields {
            let lower = name.to_ascii_lowercase();
            if SECRET_KEYS.iter().any(|key| lower.contains(key)) {
                push_secret_value(&mut needles, value);
            }
        }
        needles.retain(|needle| needle.len() >= MIN_REDACT_NEEDLE_LEN);
        needles.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        needles.dedup();
        for needle in needles {
            if error.contains(&needle) {
                error = error.replace(&needle, "[redacted]");
            }
        }
        error
    }
}

/// Replaces RPC placeholders with stored credentials; explicit new values are kept.
pub(crate) fn resolve_reuse(
    old: Option<&Entry>,
    mut incoming: ServerConfig,
) -> Result<ServerConfig, McpError> {
    let Some(old) = old.map(Entry::form_values) else {
        if placeholder_field(&incoming.transport).is_some() {
            return Err(McpError::new("凭据占位符没有可复用的原值，请填写实际值。"));
        }
        return Ok(incoming);
    };
    match (&mut incoming.transport, &old.transport) {
        (McpTransportConfig::Stdio { env, .. }, McpTransportConfig::Stdio { env: old_env, .. }) => {
            for (key, value) in env.iter_mut() {
                if value == MCP_REDACTED_SECRET {
                    *value = old_env.get(key).cloned().ok_or_else(|| {
                        McpError::new(format!("环境变量 {key} 未提供新值，且原配置没有可复用的值。"))
                    })?;
                }
            }
        }
        (
            McpTransportConfig::Http { url, headers },
            McpTransportConfig::Http { url: old_url, headers: old_headers },
        ) => {
            let reuse_url = protocol::url_has_redacted_credentials(url);
            if (reuse_url || headers.values().any(|value| value == MCP_REDACTED_SECRET))
                && !matches!(
                    (reqwest::Url::parse(old_url), reqwest::Url::parse(url)),
                    (Ok(old), Ok(new)) if old.origin() == new.origin()
                )
            {
                return Err(McpError::new("更改 MCP 服务地址时，请重新填写凭据。"));
            }
            if reuse_url {
                *url = protocol::restore_redacted_url_credentials(old_url, url).ok_or_else(|| {
                    McpError::new("MCP 地址中的凭据占位符没有可复用的原值，请重新填写地址。")
                })?;
            }
            for (key, value) in headers.iter_mut() {
                if value == MCP_REDACTED_SECRET {
                    let previous = old_headers.get(key).or_else(|| {
                        old_headers
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(key))
                            .map(|(_, value)| value)
                    });
                    *value = previous.cloned().ok_or_else(|| {
                        McpError::new(format!("请求头 {key} 未提供新值，且原配置没有可复用的值。"))
                    })?;
                }
            }
        }
        (transport, _) => {
            if let Some(field) = placeholder_field(transport) {
                return Err(McpError::new(format!("{field} 的占位符没有可复用的原值，请填写实际值。")));
            }
        }
    }
    Ok(incoming)
}

fn placeholder_field(transport: &McpTransportConfig) -> Option<String> {
    match transport {
        McpTransportConfig::Stdio { env, .. } => env
            .iter()
            .find(|(_, value)| value.as_str() == MCP_REDACTED_SECRET)
            .map(|(key, _)| format!("环境变量 {key}")),
        McpTransportConfig::Http { url, headers } => {
            if protocol::url_has_redacted_credentials(url) {
                return Some("MCP 地址凭据".into());
            }
            headers
                .iter()
                .find(|(_, value)| value.as_str() == MCP_REDACTED_SECRET)
                .map(|(key, _)| format!("请求头 {key}"))
        }
    }
}

fn push_url_secrets(needles: &mut Vec<String>, url: &str) {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        needles.push(url.to_owned());
        return;
    };
    needles.push(parsed.username().to_owned());
    if let Some(password) = parsed.password() {
        needles.push(password.to_owned());
    }
    if let Some(query) = parsed.query() {
        // Errors may quote the whole query, individual raw values or their decoded form.
        needles.push(query.to_owned());
        for pair in query.split('&') {
            if let Some((_, raw_value)) = pair.split_once('=') {
                needles.push(raw_value.trim().to_owned());
            }
        }
        needles.extend(parsed.query_pairs().map(|(_, value)| value.trim().to_owned()));
    }
}

fn push_secret_value(needles: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    needles.push(trimmed.to_owned());
    if let Some((scheme, credential)) = trimmed.split_once(char::is_whitespace)
        && ["bearer", "basic", "token"].iter().any(|name| scheme.eq_ignore_ascii_case(name))
    {
        needles.push(credential.trim().to_owned());
    }
}

pub(crate) fn read(home: &Path) -> Result<Configuration, McpError> {
    let path = home.join("mcp.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Configuration::default());
        }
        Err(source) => {
            return Err(McpError::io(&format!("无法读取 {}", path.display()), &source));
        }
    };
    let bytes = app_core::strip_utf8_bom_bytes(&bytes);
    let root: Value = serde_json::from_slice(bytes).map_err(|error| {
        McpError::new(format!("mcp.json 格式无效（第 {} 行，第 {} 列）。", error.line(), error.column()))
    })?;
    let Value::Object(mut object) = root else {
        return Err(McpError::new("mcp.json 格式无效：顶层必须是对象。"));
    };
    if let Some(unknown) = object.keys().find(|key| key.as_str() != "mcpServers") {
        return Err(McpError::new(format!("mcp.json 包含未知字段：{unknown}")));
    }
    let Some(raw_servers) = object.remove("mcpServers") else {
        return Ok(Configuration::default());
    };
    let Value::Object(raw_servers) = raw_servers else {
        return Err(McpError::new("mcp.json 格式无效：mcpServers 必须是对象。"));
    };
    let mut servers = BTreeMap::new();
    for (id, raw) in raw_servers {
        let entry = Entry::parse(&id, raw);
        servers.insert(id, entry);
    }
    Ok(Configuration { servers })
}

pub(crate) fn write(home: &Path, config: &Configuration) -> Result<(), McpError> {
    app_core::write_json_atomic(&home.join("mcp.json"), config)
        .map_err(|source| McpError::io("无法保存 mcp.json", &source))
}
