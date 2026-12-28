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
        Message::User { .. } => protocol::HistoryMessageRole::User,
        Message::Assistant { .. } => protocol::HistoryMessageRole::Assistant,
        Message::Developer { .. } | Message::ToolResult { .. } | Message::Notification { .. } => {
            return Vec::new();
        }
    };
    let mut images = message.images().cloned().collect::<Vec<_>>();
    let (mut files, mut annotations, mut skills) = match display {
        Some(MessageDisplay::User { files, annotations, skills, .. }) => {
            (files.clone(), annotations.clone(), skills.clone())
        }
        _ => (Vec::new(), Vec::new(), Vec::new()),
    };
    let (mut text_index, mut thinking_index, mut call_index) = (0, 0, 0);
    message
        .content()
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            Some(match block {
                ContentBlock::Text { text, .. } => {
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
                ContentBlock::Thinking { thinking, .. } => {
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
                    tool_item(id, call.tool_name.clone(), call.arguments.clone(), tool_status)
                }
                ContentBlock::Image(_) => return None,
            })
        })
        .collect()
}

pub(crate) fn tool_item(
    id: String,
    name: String,
    args: serde_json::Value,
    status: protocol::ToolStatus,
) -> protocol::HistoryItem {
    let todos = (protocol::BuiltinToolName::from_name(&name) == Some(protocol::BuiltinToolName::Todo))
        .then(|| protocol::TodoItem::parse_list(&args))
        .flatten();
    protocol::HistoryItem::Tool {
        id,
        name,
        args,
        result: None,
        status,
        todos,
    }
}

pub fn attach_usage(items: &mut [protocol::HistoryItem], usage: &protocol::SessionModelUsage) {
    use protocol::HistoryItem;
    if let Some(HistoryItem::Message {
        role: protocol::HistoryMessageRole::Assistant,
        stats,
        ..
    }) = items.iter_mut().rfind(|item| matches!(item, HistoryItem::Message { .. }))
    {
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
