use crate::session::{MessageDisplay, user_visible_text};
use crate::tools::ToolExecution;
use model::{ContentBlock, Message};

pub fn public_items(
    message: &Message,
    display: Option<&MessageDisplay>,
    entry_id: &str,
    status: protocol::TurnStatus,
    tool_status: protocol::ToolStatus,
    saved_at: &str,
) -> Vec<protocol::HistoryItem> {
    use protocol::HistoryItem;
    let role = match message {
        Message::User { content: _ } => protocol::HistoryMessageRole::User,
        Message::Assistant { content: _, provider_metadata: _ } => protocol::HistoryMessageRole::Assistant,
        Message::Developer { content: _ }
        | Message::ToolResult { content: _, tool_call_id: _, is_error: _ }
        | Message::Notification { content: _ } => {
            return Vec::new();
        }
    };
    let mut images = message.images().cloned().collect::<Vec<_>>();
    let (mut files, mut annotations, mut skills) = match display {
        Some(MessageDisplay::User {
            display_text: _,
            files,
            annotations,
            skills,
        }) => (files.clone(), annotations.clone(), skills.clone()),
        _ => (Vec::new(), Vec::new(), Vec::new()),
    };
    let (mut text_index, mut thinking_index, mut call_index) = (0, 0, 0);
    message
        .content()
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            Some(match block {
                ContentBlock::Text {
                    text,
                    metadata: _,
                    cache_breakpoint: _,
                    injected: _,
                } => {
                    let text = if role == protocol::HistoryMessageRole::User {
                        user_visible_text(display, index, block)?
                    } else {
                        text.as_str()
                    };
                    let empty = match role {
                        protocol::HistoryMessageRole::Assistant => text.trim().is_empty(),
                        protocol::HistoryMessageRole::User => text.is_empty(),
                    };
                    if empty
                        && (text_index != 0
                            || (images.is_empty() && files.is_empty() && annotations.is_empty()))
                    {
                        return None;
                    }
                    let id = crate::session::text_item_id(entry_id, text_index);
                    text_index += 1;
                    HistoryItem::Message {
                        status,
                        id,
                        role,
                        text: text.to_string(),
                        at: Some(saved_at.to_owned()),
                        stats: None,
                        branch: None,
                        images: std::mem::take(&mut images),
                        files: std::mem::take(&mut files),
                        annotations: std::mem::take(&mut annotations),
                        skills: std::mem::take(&mut skills),
                    }
                }
                ContentBlock::Thinking { thinking, metadata: _ } => {
                    if thinking.is_empty() {
                        return None;
                    }
                    let id = crate::session::thinking_item_id(entry_id, thinking_index);
                    thinking_index += 1;
                    HistoryItem::Thinking { id, text: thinking.clone(), status }
                }
                ContentBlock::ToolCall(call) => {
                    let id = crate::session::tool_item_id(entry_id, call_index);
                    call_index += 1;
                    HistoryItem::Tool {
                        status: tool_status,
                        id,
                        name: call.tool_name.clone(),
                        args: call.arguments.clone(),
                        result: None,
                        todos: (protocol::BuiltinToolName::from_name(&call.tool_name)
                            == Some(protocol::BuiltinToolName::Todo))
                        .then(|| protocol::TodoItem::parse_list(&call.arguments))
                        .flatten(),
                    }
                }
                ContentBlock::Image(_) => return None,
            })
        })
        .collect()
}

pub fn attach_usage(items: &mut [protocol::HistoryItem], usage: &protocol::SessionModelUsage) {
    if let Some(protocol::HistoryItem::Message {
        id: _,
        status: _,
        role: protocol::HistoryMessageRole::Assistant,
        text: _,
        branch: _,
        at: _,
        stats,
        images: _,
        files: _,
        annotations: _,
        skills: _,
    }) = items.iter_mut().rev().find(|item| {
        matches!(
            item,
            protocol::HistoryItem::Message {
                id: _,
                status: _,
                role: _,
                text: _,
                branch: _,
                at: _,
                stats: _,
                images: _,
                files: _,
                annotations: _,
                skills: _,
            }
        )
    }) {
        *stats = Some(usage.clone());
    }
}

pub(crate) fn tool_result_message(
    tool_call_id: String,
    mut execution: ToolExecution,
) -> (Message, Option<MessageDisplay>, Vec<crate::image::InputImage>) {
    let images = execution.take_images();
    let mut content = Vec::with_capacity(1 + images.len());
    let mut block = ContentBlock::text(execution.take_content());
    if let Some(injected) = execution.take_injected() {
        block = block.with_injection(*injected);
    }
    content.push(block);
    content.extend(images.iter().map(|image| ContentBlock::Image(image.attachment.clone())));
    let (output, background_task_id) = execution
        .take_display()
        .map_or((None, None), |display| (Some(display.output), display.background_task_id));
    let record = crate::session::ToolDisplayRecord {
        output,
        background_task_id,
        duration_ms: execution.duration_ms(),
        read_source: execution.read_source(),
        file_created: execution.file_created(),
        diff_stats: execution.diff_stats(),
        spill_path: execution.spill_path().map(str::to_owned),
        bash_status: execution.bash_status(),
        task_header: execution.task_header().map(str::to_owned),
        mcp_read_only: execution.mcp_read_only,
    };
    let display = (!record.is_empty()).then_some(MessageDisplay::Tool(record));
    let message = Message::ToolResult {
        content,
        tool_call_id,
        is_error: execution.is_error(),
    };
    (message, display, images)
}

pub fn public_tool_result(
    message: &Message,
    display: Option<&MessageDisplay>,
) -> Option<protocol::ToolResult> {
    let Message::ToolResult { content: _, tool_call_id: _, is_error } = message else {
        return None;
    };
    let (output, background_task_id, duration_ms, read_source, file_created, diff_stats) = match display {
        Some(MessageDisplay::Tool(record)) => (
            record.output.clone().unwrap_or_else(|| message.content_text()),
            record.background_task_id.clone(),
            record.duration_ms,
            record.read_source,
            record.file_created,
            record.diff_stats,
        ),
        _ => (message.content_text(), None, None, None, None, None),
    };
    Some(protocol::ToolResult {
        mcp_read_only: matches!(display, Some(MessageDisplay::Tool(record)) if record.mcp_read_only),
        output,
        background_task_id,
        images: message.images().cloned().collect(),
        is_error: *is_error,
        duration_ms,
        read_source,
        file_created,
        diff_stats,
    })
}
