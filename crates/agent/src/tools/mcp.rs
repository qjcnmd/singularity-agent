use std::collections::BTreeMap;

use mcp::McpTool;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{ToolExecution, error_result};
use crate::image::InputImage;
use protocol::BuiltinToolName;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct McpSchemaArgs {
    pub(crate) server: String,
    pub(crate) tools: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct McpCallArgs {
    pub(crate) server: String,
    pub(crate) tool: String,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) arguments: Map<String, Value>,
}

pub(crate) fn schema_spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::McpSchema.as_str().into(),
        description: "Inspect the full description and JSON input schema of one or more specific MCP tools on a server before invoking them via mcp_call. Only request the tools you need.".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "server": { "type": "string", "description": "MCP server ID from the developer instructions" },
                "tools": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string" },
                    "description": "One or more specific tool names exposed by that MCP server"
                }
            },
            "required": ["server", "tools"],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn call_spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::McpCall.as_str().into(),
        description: "Invoke an MCP tool by server ID and tool name. Call mcp_schema first if the tool takes arguments whose schema you have not yet inspected; tools marked (no args) can be called directly.".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "server": { "type": "string", "description": "MCP server ID" },
                "tool": { "type": "string", "description": "Tool name exposed by that MCP server" },
                "arguments": { "type": "object", "description": "JSON object arguments matching the tool input schema (omit or pass {} if the tool takes no arguments)" }
            },
            "required": ["server", "tool"],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn lookup_tool<'a>(
    servers: &'a BTreeMap<String, Vec<McpTool>>,
    server: &str,
    tool: &str,
) -> Result<&'a McpTool, ToolExecution> {
    let tools = servers.get(server).ok_or_else(|| error_result(format!("Unknown MCP server: {server}")))?;
    tools
        .iter()
        .find(|candidate| candidate.name == tool)
        .ok_or_else(|| error_result(format!("Unknown tool '{tool}' on MCP server '{server}'")))
}

pub(crate) fn lookup_tools(
    servers: &BTreeMap<String, Vec<McpTool>>,
    server: &str,
    names: &[String],
) -> Result<Vec<McpTool>, ToolExecution> {
    if names.is_empty() {
        return Err(error_result("tools must contain at least one tool name"));
    }
    let mut resolved = Vec::with_capacity(names.len());
    let mut seen = std::collections::HashSet::new();
    for name in names {
        if !seen.insert(name.as_str()) {
            continue;
        }
        resolved.push(lookup_tool(servers, server, name)?.clone());
    }
    Ok(resolved)
}

const MAX_MCP_SCHEMA_BYTES: usize = 5_000;
const COMPACT_SCHEMA_DESC_CHARS: usize = 120;
const SCHEMA_MAP_KEYS: &[&str] = &[
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
    "dependencies",
];
const SCHEMA_DATA_KEYS: &[&str] = &["default", "const", "enum", "dependentRequired"];

fn compact_description(desc: &mut String) {
    let mut out = String::with_capacity(desc.len().min(COMPACT_SCHEMA_DESC_CHARS * 4 + 4));
    let mut count = 0usize;
    let mut truncated = false;
    let mut pending_space = false;
    for word in desc.split_whitespace() {
        if pending_space {
            if count >= COMPACT_SCHEMA_DESC_CHARS {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= COMPACT_SCHEMA_DESC_CHARS {
                truncated = true;
                break;
            }
            out.push(ch);
            count += 1;
        }
        if truncated {
            break;
        }
        pending_space = true;
    }
    if truncated {
        out.push('…');
    }
    *desc = out;
}

fn compact_schema_value(value: &mut Value, strip_metadata: bool, strip_descriptions: bool) {
    match value {
        Value::Object(map) => {
            if strip_metadata {
                for key in ["$schema", "$comment", "title", "examples", "example"] {
                    map.remove(key);
                }
            }
            if strip_descriptions {
                map.remove("description");
            } else if let Some(Value::String(desc)) = map.get_mut("description") {
                compact_description(desc);
            }
            for (key, child) in map.iter_mut() {
                if SCHEMA_DATA_KEYS.contains(&key.as_str()) {
                    continue;
                }
                if SCHEMA_MAP_KEYS.contains(&key.as_str()) {
                    if let Value::Object(entries) = child {
                        for subschema in entries.values_mut() {
                            compact_schema_value(subschema, strip_metadata, strip_descriptions);
                        }
                    }
                } else {
                    compact_schema_value(child, strip_metadata, strip_descriptions);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                compact_schema_value(item, strip_metadata, strip_descriptions);
            }
        }
        _ => {}
    }
}

struct BoundedJsonWriter {
    buf: Vec<u8>,
    len: usize,
    limit: usize,
}

impl std::io::Write for BoundedJsonWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.len += data.len();
        if self.len <= self.limit {
            self.buf.extend_from_slice(data);
        } else {
            self.buf.clear();
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialize_bounded_schema(schema: &Map<String, Value>) -> String {
    let mut writer = BoundedJsonWriter {
        buf: Vec::with_capacity(MAX_MCP_SCHEMA_BYTES.min(1024)),
        len: 0,
        limit: MAX_MCP_SCHEMA_BYTES,
    };
    serde_json::to_writer(&mut writer, schema).expect("tool schema is JSON");
    if writer.len <= MAX_MCP_SCHEMA_BYTES {
        return String::from_utf8(writer.buf).expect("serde_json emits valid UTF-8");
    }
    let orig_len = writer.len;
    let mut val = Value::Object(schema.clone());
    compact_schema_value(&mut val, true, false);
    writer.buf.clear();
    writer.len = 0;
    serde_json::to_writer(&mut writer, &val).expect("compacted schema is JSON");
    if writer.len <= MAX_MCP_SCHEMA_BYTES {
        return String::from_utf8(writer.buf).expect("serde_json emits valid UTF-8");
    }
    compact_schema_value(&mut val, false, true);
    let pass2 = serde_json::to_string(&val).expect("stripped schema is JSON");
    if pass2.len() <= MAX_MCP_SCHEMA_BYTES {
        return pass2;
    }
    let suffix = format!("… [schema truncated from {orig_len} bytes]");
    let budget = MAX_MCP_SCHEMA_BYTES.saturating_sub(suffix.len());
    let cut = pass2.floor_char_boundary(budget);
    format!("{}{suffix}", &pass2[..cut])
}

pub(super) fn format_schema_section(name: &str, description: &str, schema: &Map<String, Value>) -> String {
    let schema = serialize_bounded_schema(schema);
    let description = if description.trim().is_empty() {
        "(no description)"
    } else {
        description.trim()
    };
    format!("Tool: {name}\nDescription: {description}\nInput schema:\n{schema}")
}

pub(crate) fn execute_schema(tools: &[McpTool], output_directory: &std::path::Path) -> ToolExecution {
    let mut joined = String::new();
    for (idx, tool) in tools.iter().enumerate() {
        if idx > 0 {
            joined.push_str("\n\n---\n\n");
        }
        joined.push_str(&format_schema_section(
            &tool.name,
            &tool.description,
            tool.parameters_schema.as_ref(),
        ));
    }
    let bounded = super::output::format_head_bounded_with_spill(&joined, output_directory);
    ToolExecution::text(bounded.display).with_spill_path(bounded.spill_path)
}

pub(super) async fn execute(
    tool: McpTool,
    args: Map<String, Value>,
    output_directory: std::path::PathBuf,
    signal: &CancellationToken,
) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(super::ABORTED_MESSAGE);
    }
    let result = tool.call(args, signal).await;
    tokio::task::spawn_blocking(move || {
        let mut execution = match result {
            Ok(result) => {
                let mut execution = if result.is_error {
                    ToolExecution::error(result.content)
                } else {
                    ToolExecution::text(result.content)
                };
                for data in result.images {
                    match InputImage::from_base64(format!("{}.image", tool.name), &data) {
                        Ok(image) => execution.push_image(image),
                        Err(error) => {
                            execution.append_content(&format!("\n\nMCP 图片无效：{error}"));
                            execution.mark_error();
                        }
                    }
                }
                execution
            }
            Err(error) => error_result(error.to_string()),
        };
        let bounded = super::output::format_head_tail_bounded(execution.content(), &output_directory);
        execution.replace_content(bounded.content);
        execution.set_spill_path(bounded.spill_path);
        execution
    })
    .await
    .expect("MCP result conversion completes while the runtime is running")
}
