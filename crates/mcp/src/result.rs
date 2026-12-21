use crate::client::Connection;
use rmcp::model::{CallToolResult, ContentBlock, ResourceContents};
use std::{
    fmt,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(crate) type ReconnectSender =
    mpsc::UnboundedSender<(CancellationToken, oneshot::Sender<McpServerDiscovery>)>;

#[must_use]
#[derive(Debug)]
pub struct McpError(pub(crate) String);

impl McpError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub(crate) fn not_found() -> Self {
        Self("MCP 服务器不存在。".into())
    }

    pub(crate) fn io(context: &str, source: &std::io::Error) -> Self {
        Self(format!("{context}：{source}"))
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for McpError {}

#[derive(Clone)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub parameters_schema: Arc<serde_json::Map<String, serde_json::Value>>,
    pub read_only: bool,
    connection: Arc<Mutex<Arc<Connection>>>,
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

impl McpTool {
    pub(crate) fn new(
        name: String,
        description: String,
        parameters_schema: Arc<serde_json::Map<String, serde_json::Value>>,
        read_only: bool,
        connection: Arc<Mutex<Arc<Connection>>>,
        reconnect: ReconnectSender,
    ) -> Self {
        Self {
            name,
            description,
            parameters_schema,
            read_only,
            connection,
            reconnect,
        }
    }

    fn current_connection(&self) -> Arc<Connection> {
        Arc::clone(&self.connection.lock().expect("MCP tool connection lock poisoned"))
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
        let mut connection = self.current_connection();
        if connection.is_closed() {
            if signal.is_cancelled() {
                return Err(McpError::new("Operation aborted"));
            }
            let (reply, response) = oneshot::channel();
            self.reconnect
                .send((signal.clone(), reply))
                .map_err(|_| McpError::new("MCP server connection closed."))?;
            let discovery = tokio::select! {
                biased;
                () = signal.cancelled() => return Err(McpError::new("Operation aborted")),
                result = response => result.map_err(|_| McpError::new("MCP server reconnect cancelled."))?,
            };
            if let Some(error) = discovery.error {
                return Err(McpError::new(error));
            }
            let refreshed =
                discovery.tools.into_iter().find(|tool| tool.name == self.name).ok_or_else(|| {
                    McpError::new(format!("MCP tool {} unavailable after reconnect.", self.name))
                })?;
            connection = refreshed.current_connection();
            *self.connection.lock().expect("MCP tool connection lock poisoned") = Arc::clone(&connection);
        }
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
