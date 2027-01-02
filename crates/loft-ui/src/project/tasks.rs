// Changed for Aere Agents: new here.
//! The agent's own to-do list (Claude Code's `TodoWrite`, ACP/OpenCode plans), shown live beside its chat.

use loft_client::model::ThreadModel;
use loft_protocol::{ItemBody, ToolKind};

const MAX_TASKS: usize = 24;
const MAX_TASK_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskState {
    Done,
    Now,
    Todo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Task {
    pub text: String,
    pub state: TaskState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tasks {
    pub items: Vec<Task>,
    pub done: usize,
    pub total: usize,
}

impl Tasks {
    /// The newest to-do update in the thread, if it has one.
    pub(crate) fn of(model: &ThreadModel) -> Option<Self> {
        for item in model.items.iter().rev() {
            if let ItemBody::ToolCall {
                tool_kind: ToolKind::Todo,
                input,
                ..
            } = &item.body
            {
                return Self::from_input(input);
            }
        }
        None
    }

    pub(crate) fn from_input(input: &serde_json::Value) -> Option<Self> {
        let todos = input.get("todos")?.as_array()?;
        let mut items = Vec::new();
        for todo in todos.iter().take(MAX_TASKS) {
            let raw = todo
                .get("content")
                .or_else(|| todo.get("title"))
                .and_then(serde_json::Value::as_str);
            let Some(raw) = raw else {
                continue;
            };
            let text = clean(raw);
            if text.is_empty() {
                continue;
            }
            let state = match todo.get("status").and_then(serde_json::Value::as_str) {
                Some("completed") => TaskState::Done,
                Some("in_progress") => TaskState::Now,
                _ => TaskState::Todo,
            };
            items.push(Task { text, state });
        }
        if items.is_empty() {
            return None;
        }
        let done = items
            .iter()
            .filter(|task| task.state == TaskState::Done)
            .count();
        let total = items.len();
        Some(Self { items, done, total })
    }

    pub(crate) fn is_done(&self) -> bool {
        self.total > 0 && self.done == self.total
    }

    pub(crate) fn current(&self) -> Option<&str> {
        self.items
            .iter()
            .find(|task| task.state == TaskState::Now)
            .or_else(|| self.items.iter().find(|task| task.state == TaskState::Todo))
            .map(|task| task.text.as_str())
    }

    pub(crate) fn label(&self) -> String {
        if self.is_done() {
            return format!("All {} tasks complete", self.total);
        }
        self.current().unwrap_or("Working on tasks").to_owned()
    }

    pub(crate) fn count(&self) -> String {
        format!("{}/{}", self.done, self.total)
    }

    pub(crate) fn heading(&self) -> String {
        if self.is_done() {
            format!("{}/{} tasks complete", self.done, self.total)
        } else {
            format!("{}/{} tasks in progress", self.done, self.total)
        }
    }

    pub(crate) fn accessible(&self) -> String {
        format!(
            "Tasks, {} of {} done, {}",
            self.done,
            self.total,
            self.label()
        )
    }
}

fn clean(raw: &str) -> String {
    crate::text::plain_summary(raw, MAX_TASK_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tasks_parse_done_now_and_todo_from_the_harness_todo_list() {
        let input = json!({
            "todos": [
                {"content": "Read the rules", "status": "completed"},
                {"content": "Wire the pill", "status": "in_progress"},
                {"content": "Run checks", "status": "pending"}
            ]
        });
        let tasks = Tasks::from_input(&input).unwrap();
        assert_eq!(tasks.done, 1);
        assert_eq!(tasks.total, 3);
        assert_eq!(tasks.count(), "1/3");
        assert_eq!(tasks.heading(), "1/3 tasks in progress");
        assert_eq!(tasks.label(), "Wire the pill");
        assert_eq!(tasks.items[1].state, TaskState::Now);
        assert_eq!(tasks.items[2].state, TaskState::Todo);
        assert_eq!(tasks.accessible(), "Tasks, 1 of 3 done, Wire the pill");
    }

    #[test]
    fn all_done_says_so_and_empty_lists_are_ignored() {
        let done = Tasks::from_input(&json!({
            "todos": [
                {"content": "One", "status": "completed"},
                {"content": "Two", "status": "completed"}
            ]
        }))
        .unwrap();
        assert!(done.is_done());
        assert_eq!(done.heading(), "2/2 tasks complete");
        assert_eq!(done.label(), "All 2 tasks complete");
        assert!(Tasks::from_input(&json!({"todos": []})).is_none());
        assert!(Tasks::from_input(&json!({})).is_none());
    }

    #[test]
    fn tasks_strip_raw_markdown_marks() {
        let input = json!({
            "todos": [
                {"content": "Fix **Memory Notes** in `project_memory.rs`", "status": "in_progress"}
            ]
        });
        let tasks = Tasks::from_input(&input).unwrap();
        assert_eq!(tasks.label(), "Fix Memory Notes in project_memory.rs");
    }
}
