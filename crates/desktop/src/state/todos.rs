use std::sync::Arc;

use protocol::{BuiltinToolName, HistoryItem, ThreadTurn, ToolStatus};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

impl TodoStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Completed => "已完成",
            Self::InProgress => "进行中",
            Self::Pending => "待办",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TodoProgress {
    pub done: usize,
    pub total: usize,
}

pub fn parse_todos(args: &Value) -> Option<Vec<TodoItem>> {
    let raw = args.as_object()?.get("todos")?.as_array()?;
    let mut items = Vec::with_capacity(raw.len());
    for entry in raw {
        let obj = entry.as_object()?;
        let content = obj.get("content")?.as_str()?.trim();
        let status = TodoStatus::parse(obj.get("status")?.as_str()?)?;
        if !content.is_empty() {
            items.push(TodoItem { content: content.to_owned(), status });
        }
    }
    Some(items)
}

pub fn latest_todo_snapshot(facts: &[Arc<ThreadTurn>]) -> Option<(String, Vec<TodoItem>)> {
    let todo_name = BuiltinToolName::Todo.as_str();
    for turn in facts.iter().rev() {
        for item in turn.items.iter().rev() {
            if let HistoryItem::Tool {
                id,
                status: ToolStatus::Completed,
                name,
                args,
                result,
            } = item
                && name == todo_name
                && !result.as_ref().is_some_and(|r| r.is_error)
                && let Some(todos) = parse_todos(args)
            {
                return Some((id.clone(), todos));
            }
        }
    }
    None
}

pub fn latest_todos(facts: &[Arc<ThreadTurn>]) -> Vec<TodoItem> {
    latest_todo_snapshot(facts).map(|(_, todos)| todos).unwrap_or_default()
}

pub fn todo_progress(todos: &[TodoItem]) -> TodoProgress {
    let done = todos.iter().filter(|item| item.status == TodoStatus::Completed).count();
    TodoProgress { done, total: todos.len() }
}

pub fn todo_summary(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "已清空".to_owned();
    }
    let progress = todo_progress(todos);
    match todos.iter().find(|item| item.status == TodoStatus::InProgress) {
        Some(active) => format!("{}/{} · {}", progress.done, progress.total, active.content),
        None => format!("{}/{}", progress.done, progress.total),
    }
}
