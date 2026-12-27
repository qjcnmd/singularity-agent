use std::fmt::Write as _;
use std::sync::Arc;

use mcp::McpTool;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::registry::OutputBudget;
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
        description: "Inspect the full description and JSON input schema of specific MCP tools on a server."
            .into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "server": { "type": "string", "description": "MCP server ID" },
                "tools": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tool names on that server"
                }
            },
            "required": ["server", "tools"]
        }),
    }
}

pub(crate) fn call_spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::McpCall.as_str().into(),
        description: "Invoke an MCP tool by server ID and tool name. Call mcp_schema first for tools taking arguments; tools marked (no args) can be called directly.".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "server": { "type": "string", "description": "MCP server ID" },
                "tool": { "type": "string", "description": "Tool name" },
                "arguments": { "type": "object", "description": "JSON arguments matching the tool schema" }
            },
            "required": ["server", "tool"]
        }),
    }
}

pub(super) fn lookup_tool<'a>(tools: &'a [McpTool], server: &str, name: &str) -> Result<&'a McpTool, String> {
    if let Some(tool) = tools.iter().find(|tool| tool.name == name) {
        return Ok(tool);
    }
    let mut message = format!("Unknown tool '{name}' on MCP server '{server}'");
    let name_len = name.chars().count();
    let nearest = tools
        .iter()
        .filter_map(|tool| {
            let candidate = tool.name.as_str();
            let equal = |(a, b): &(char, char)| a.eq_ignore_ascii_case(b);
            let prefix = candidate.chars().zip(name.chars()).take_while(equal).count();
            let suffix = candidate.chars().rev().zip(name.chars().rev()).take_while(equal).count();
            let shared = prefix + suffix;
            let length = name_len.max(candidate.chars().count());
            (shared >= 2 && shared + 2 >= length).then_some((shared, candidate))
        })
        .max();
    if let Some((_, candidate)) = nearest {
        let _ = write!(message, ". Did you mean '{candidate}'?");
    }
    Err(message)
}

pub(crate) struct SchemaLookup {
    pub(super) tools: Arc<[McpTool]>,
    pub(super) args: McpSchemaArgs,
}

const MAX_MCP_SCHEMA_BYTES: usize = 16_000;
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
    let mut left = COMPACT_SCHEMA_DESC_CHARS;
    let mut truncated = false;
    'outer: for (i, word) in desc.split_whitespace().enumerate() {
        if i > 0 {
            if left == 0 {
                truncated = true;
                break;
            }
            out.push(' ');
            left -= 1;
        }
        for ch in word.chars() {
            if left == 0 {
                truncated = true;
                break 'outer;
            }
            out.push(ch);
            left -= 1;
        }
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
    overflowed: bool,
}

impl std::io::Write for BoundedJsonWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let next = self.len.saturating_add(data.len());
        if next > self.limit {
            self.len = next;
            self.overflowed = true;
            self.buf.clear();
            return Err(std::io::Error::other("schema byte limit exceeded"));
        }
        self.len = next;
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl BoundedJsonWriter {
    fn encode_if_fits(&mut self, value: &impl serde::Serialize) -> Result<String, usize> {
        self.buf.clear();
        self.len = 0;
        self.overflowed = false;
        match serde_json::to_writer(&mut *self, value) {
            Ok(()) if !self.overflowed => {
                Ok(String::from_utf8(std::mem::take(&mut self.buf)).expect("serde_json emits valid UTF-8"))
            }
            _ => Err(self.len),
        }
    }
}

fn serialize_bounded_schema(schema: &Map<String, Value>) -> String {
    let mut writer = BoundedJsonWriter {
        buf: Vec::with_capacity(MAX_MCP_SCHEMA_BYTES.min(1024)),
        len: 0,
        limit: MAX_MCP_SCHEMA_BYTES,
        overflowed: false,
    };
    if let Ok(s) = writer.encode_if_fits(schema) {
        return s;
    }
    let mut val = Value::Object(schema.clone());
    compact_schema_value(&mut val, true, false);
    if let Ok(s) = writer.encode_if_fits(&val) {
        return s;
    }
    compact_schema_value(&mut val, false, true);
    // Keep valid JSON even above MAX_MCP_SCHEMA_BYTES; execute_schema bounds display and spills the full schema to disk.
    serde_json::to_string(&val).expect("stripped schema is JSON")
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

pub(crate) fn execute_schema(
    lookup: &SchemaLookup,
    output_directory: &std::path::Path,
    output_budget: OutputBudget,
) -> ToolExecution {
    let mut joined = String::new();
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for name in &lookup.args.tools {
        if !seen.insert(name) {
            continue;
        }
        match lookup_tool(&lookup.tools, &lookup.args.server, name) {
            Ok(tool) => found.push(tool),
            Err(message) => {
                let _ = writeln!(joined, "{message}");
            }
        }
    }
    // Report misses first so a large schema cannot hide them behind the output limit.
    for tool in &found {
        if !joined.is_empty() {
            joined.push_str("\n\n---\n\n");
        }
        joined.push_str(&format_schema_section(
            &tool.name,
            &tool.description,
            tool.parameters_schema.as_ref(),
        ));
    }
    let mut result = match output_budget {
        OutputBudget::Model => {
            let bounded = super::output::format_head_bounded_with_spill(&joined, output_directory);
            ToolExecution::text(bounded.display).with_spill_path(bounded.spill_path)
        }
        OutputBudget::Sandbox { max_bytes } => {
            if joined.len() <= max_bytes {
                ToolExecution::text(joined)
            } else {
                let spill = super::output::spill_to_disk(&joined, output_directory);
                ToolExecution::error(format!(
                    "MCP schema output exceeded sandbox limit ({}; {} total).\n{}",
                    super::output::SizeDisplay(max_bytes as u64, ""),
                    super::output::SizeDisplay(joined.len() as u64, ""),
                    spill.note
                ))
                .with_spill_path(spill.path)
            }
        }
    };
    if found.is_empty() {
        result.mark_error();
    }
    result
}

pub(super) async fn execute(
    tool: McpTool,
    args: Map<String, Value>,
    output_directory: std::path::PathBuf,
    output_budget: OutputBudget,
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
                            execution.append_content(&format!("\n\nInvalid MCP image: {error}"));
                            execution.mark_error();
                        }
                    }
                }
                execution
            }
            Err(error) => {
                let invalidate = error.should_invalidate_prefix();
                let mut execution = error_result(error.to_string());
                if invalidate {
                    execution.mark_invalidate_prefix();
                }
                execution
            }
        };
        match output_budget {
            OutputBudget::Model => {
                let bounded = super::output::format_head_tail_bounded(execution.content(), &output_directory);
                execution.replace_content(bounded.content);
                execution.set_spill_path(bounded.spill_path);
            }
            OutputBudget::Sandbox { max_bytes } => {
                let len = execution.content().len();
                if len > max_bytes {
                    let spill = super::output::spill_to_disk(execution.content(), &output_directory);
                    execution.replace_content(format!(
                        "MCP tool '{}' output exceeded sandbox limit ({}; {} total).\n{}",
                        tool.name,
                        super::output::SizeDisplay(max_bytes as u64, ""),
                        super::output::SizeDisplay(len as u64, ""),
                        spill.note
                    ));
                    execution.set_spill_path(spill.path);
                    execution.mark_error();
                }
            }
        }
        execution.mcp_read_only = tool.read_only;
        execution
    })
    .await
    .expect("MCP result conversion completes while the runtime is running")
}
