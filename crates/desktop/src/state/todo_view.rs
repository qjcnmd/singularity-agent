use protocol::{TodoItem, TodoStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TodoProgress {
    pub done: usize,
    pub total: usize,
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
