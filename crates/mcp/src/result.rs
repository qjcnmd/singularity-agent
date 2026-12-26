use crate::client::Connection;
use rmcp::model::{CallToolResult, ContentBlock, ResourceContents};
use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex},
};
use tokio::sync::{OnceCell, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(crate) type DiscoveryResult = Result<McpServerDiscovery, (String, McpError)>;
pub(crate) type DiscoveryRequest = (CancellationToken, oneshot::Sender<DiscoveryResult>);
pub(crate) type ReconnectSender = mpsc::UnboundedSender<DiscoveryRequest>;

#[must_use]
#[derive(Debug, Clone)]
pub struct McpError {
    message: String,
    contract_changed: bool,
    needs_rediscovery: bool,
}

impl McpError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            contract_changed: false,
            needs_rediscovery: false,
        }
    }

    pub(crate) fn contract_changed(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            contract_changed: true,
            needs_rediscovery: false,
        }
    }

    pub(crate) fn retired(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            contract_changed: false,
            needs_rediscovery: true,
        }
    }

    pub fn is_contract_changed(&self) -> bool {
        self.contract_changed
    }

    pub fn should_invalidate_prefix(&self) -> bool {
        self.contract_changed || self.needs_rediscovery
    }

    pub(crate) fn not_found() -> Self {
        Self::new("MCP 服务器不存在。")
    }

    pub(crate) fn io(context: &str, source: &std::io::Error) -> Self {
        Self::new(format!("{context}：{source}"))
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolContract {
    pub(crate) parameters_schema: Arc<serde_json::Map<String, serde_json::Value>>,
    pub(crate) read_only: bool,
}

pub(crate) type ServerContract = BTreeMap<String, ToolContract>;

type ConnectionAttempt = OnceCell<Result<Arc<Connection>, McpError>>;

pub(crate) struct SharedServerSlot {
    server_id: String,
    contract: ServerContract,
    attempt: Mutex<Arc<ConnectionAttempt>>,
}

impl SharedServerSlot {
    pub(crate) fn new(server_id: String, contract: ServerContract, connection: Arc<Connection>) -> Self {
        Self {
            server_id,
            contract,
            attempt: Mutex::new(Arc::new(OnceCell::new_with(Some(Ok(connection))))),
        }
    }
}

#[derive(Clone)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub parameters_schema: Arc<serde_json::Map<String, serde_json::Value>>,
    pub read_only: bool,
    slot: Arc<SharedServerSlot>,
    reconnect: ReconnectSender,
}

impl fmt::Debug for McpTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpTool")
            .field("name", &self.name)
            .field("description", &self.description)
            .field("parameters_schema", &self.parameters_schema)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

fn describe_contract_diff(old: &ServerContract, new: &ServerContract) -> String {
    let mut changes = Vec::new();
    for (name, old_tool) in old {
        match new.get(name) {
            None => changes.push(format!("removed '{name}'")),
            Some(new_tool) => {
                let ToolContract {
                    parameters_schema: old_schema,
                    read_only: old_read_only,
                } = old_tool;
                let ToolContract {
                    parameters_schema: new_schema,
                    read_only: new_read_only,
                } = new_tool;
                if old_read_only != new_read_only {
                    changes.push(format!("'{name}' read_only {old_read_only} -> {new_read_only}"));
                }
                if old_schema != new_schema {
                    changes.push(format!("'{name}' schema changed"));
                }
            }
        }
    }
    for name in new.keys() {
        if !old.contains_key(name) {
            changes.push(format!("added '{name}'"));
        }
    }
    changes.join(", ")
}

impl McpTool {
    pub(crate) fn new(
        name: String,
        description: String,
        parameters_schema: Arc<serde_json::Map<String, serde_json::Value>>,
        read_only: bool,
        slot: Arc<SharedServerSlot>,
        reconnect: ReconnectSender,
    ) -> Self {
        Self {
            name,
            description,
            parameters_schema,
            read_only,
            slot,
            reconnect,
        }
    }

    async fn connection(&self, signal: &CancellationToken) -> Result<Arc<Connection>, McpError> {
        let attempt = {
            let mut current = self.slot.attempt.lock().expect("MCP tool slot lock poisoned");
            match current.get() {
                Some(Ok(connection)) if !connection.is_closed() => return Ok(Arc::clone(connection)),
                Some(Err(error)) if error.is_contract_changed() => return Err(error.clone()),
                Some(_) => *current = Arc::new(OnceCell::new()),
                None => {}
            }
            Arc::clone(&current)
        };
        // Concurrent siblings share one result. A cancelled initializer yields to the next live caller.
        tokio::select! {
            biased;
            () = signal.cancelled() => Err(McpError::new("Operation aborted")),
            result = attempt.get_or_init(|| self.rediscover()) => result.clone(),
        }
    }

    async fn rediscover(&self) -> Result<Arc<Connection>, McpError> {
        let (reply, response) = oneshot::channel();
        let signal = CancellationToken::new();
        let _cancel_on_drop = signal.clone().drop_guard();
        self.reconnect
            .send((signal, reply))
            .map_err(|_| McpError::retired("MCP server connection closed."))?;
        let discovery = response
            .await
            .map_err(|_| McpError::retired("MCP server reconnect cancelled."))?
            .map_err(|(_, error)| error)?;
        let empty_contract = ServerContract::new();
        let refreshed_contract = discovery.tools.first().map_or(&empty_contract, |tool| &tool.slot.contract);
        if *refreshed_contract != self.slot.contract {
            let diff = describe_contract_diff(&self.slot.contract, refreshed_contract);
            return Err(McpError::contract_changed(format!(
                "MCP server '{}' tool contract changed after reconnect ({diff}); tool snapshot invalidated, retry on the next turn.",
                self.slot.server_id
            )));
        }
        let refreshed = discovery.tools.first().expect("matching contract includes the requested tool");
        let current = refreshed.slot.attempt.lock().expect("MCP tool slot lock poisoned");
        current.get().expect("fresh discovery owns an initialized connection").clone()
    }

    pub fn has_no_args(&self) -> bool {
        let object = &self.parameters_schema;
        let required_empty =
            object.get("required").and_then(serde_json::Value::as_array).is_none_or(Vec::is_empty);
        let props_empty = object
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .is_none_or(serde_json::Map::is_empty);
        let has_dynamic_or_composed = ["anyOf", "oneOf", "allOf", "patternProperties", "$ref"]
            .iter()
            .any(|key| object.contains_key(*key))
            || matches!(
                object.get("additionalProperties"),
                Some(value) if *value != serde_json::Value::Bool(false)
            );
        required_empty && props_empty && !has_dynamic_or_composed
    }

    pub async fn call(
        &self,
        arguments: serde_json::Map<String, serde_json::Value>,
        signal: &CancellationToken,
    ) -> Result<McpToolResult, McpError> {
        let connection = self.connection(signal).await?;
        let result = connection.call(&self.name, arguments, signal).await?;
        Ok(convert(result))
    }
}

#[derive(Debug)]
pub struct McpServerDiscovery {
    pub id: String,
    pub tools: Vec<McpTool>,
    pub prompt: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct McpDiscovery {
    pub servers: Vec<McpServerDiscovery>,
    pub error: Option<String>,
    /// Every server ID present in `mcp.json`, including skipped or invalid entries.
    pub configured: Vec<String>,
}

#[derive(Debug)]
pub struct McpToolResult {
    pub content: String,
    pub images: Vec<String>,
    pub is_error: bool,
}

fn convert(result: CallToolResult) -> McpToolResult {
    let mut text = Vec::new();
    let mut images = Vec::new();
    let mut is_error = result.is_error.unwrap_or(false);
    for block in result.content {
        match block {
            ContentBlock::Text(content) => text.push(content.text),
            ContentBlock::Image(content) => {
                images.push(content.data);
            }
            ContentBlock::Resource(content) => match content.resource {
                ResourceContents::TextResourceContents { text: content, .. } => text.push(content),
                ResourceContents::BlobResourceContents { uri, mime_type, blob, .. } => match mime_type {
                    Some(mime) if mime.len() >= 6 && mime.as_bytes()[..6].eq_ignore_ascii_case(b"image/") => {
                        images.push(blob);
                    }
                    mime => {
                        text.push(format!(
                            "Unsupported embedded binary resource: {uri} ({})",
                            mime.as_deref().unwrap_or("unknown MIME type")
                        ));
                        is_error = true;
                    }
                },
                _ => {
                    text.push("MCP returned an unsupported resource.".into());
                    is_error = true;
                }
            },
            ContentBlock::ResourceLink(_) => {
                text.push(serde_json::to_string(&block).expect("resource link is JSON"));
            }
            ContentBlock::Audio(content) => {
                text.push(format!(
                    "MCP returned audio ({}); this model input supports text and images.",
                    content.mime_type
                ));
                is_error = true;
            }
            _ => {
                text.push("MCP returned an unsupported content block.".into());
                is_error = true;
            }
        }
    }
    if let Some(content) = result.structured_content {
        let serialized = serde_json::to_string(&content).expect("structured content is JSON");
        let already_present = text.iter().any(|entry| {
            entry.trim() == serialized
                || serde_json::from_str::<serde_json::Value>(entry).ok().as_ref() == Some(&content)
        });
        if !already_present {
            text.push(serialized);
        }
    }
    McpToolResult {
        content: text.join("\n\n"),
        images,
        is_error,
    }
}
