//! What an agent does, step by step, as a device draws it.

use aere_wire::{
    Activity, AnsweredTopic, Card, CardKind, Entry, FileChange, MAX_TOOLS, Step, Tool,
};
use loft_protocol::{Item, ItemBody, ItemStatus, QUESTION_TOOL, ToolKind, answer_in_output};
use serde_json::Value;

use crate::text::{counted, one_line};

pub(crate) fn is_step(item: &Item) -> bool {
    match &item.body {
        ItemBody::ToolCall { .. } => questions(item).is_none(),
        ItemBody::Reasoning { .. } => true,
        _ => false,
    }
}

/// What the agent asked the person in the middle of its turn, once that is over.
fn questions(item: &Item) -> Option<impl Iterator<Item = &Value>> {
    let ItemBody::ToolCall { tool, input, .. } = &item.body else {
        return None;
    };
    let is_over = matches!(item.status, ItemStatus::Completed | ItemStatus::Failed);
    let asked = input["questions"].as_array().filter(|asked| {
        let is_question = |one: &Value| one["question"].is_string();
        tool == QUESTION_TOOL && is_over && !asked.is_empty() && asked.iter().all(is_question)
    });
    asked.map(|asked| asked.iter())
}

/// "You answered Claude Code", with each answer: a device shows what the agent says after it even where the chat folds what came
/// before. `None`: something else.
pub(crate) fn answered(place: i64, item: &Item, agent: &str) -> Option<Entry> {
    let ItemBody::ToolCall {
        output, is_error, ..
    } = &item.body
    else {
        return None;
    };
    let output = output.as_deref().filter(|_| !is_error).unwrap_or_default();
    let given = |one: &Value| answer_in_output(output, one["question"].as_str()?);
    // (An agent whose result reads otherwise: that it was answered is known, not how.)
    let is_read = questions(item)?.any(|one| given(one).is_some());
    let answers = questions(item)?.map(|one| {
        let header = one["header"].as_str().unwrap_or_default().trim();
        let topic = match header {
            "" => one["question"].as_str().unwrap_or_default(),
            header => header,
        };
        let words = given(one);
        AnsweredTopic {
            topic: one_line(topic, 1_200),
            is_skipped: *is_error || (is_read && words.is_none()),
            words: words.iter().map(|words| one_line(words, 400)).collect(),
        }
    });
    let kind = CardKind::Answered {
        agent: agent.to_owned(),
        answers: answers.collect(),
    };
    let id = crate::chat::wire_id(item.id.as_str());
    Some(Card { id, kind }.entry(place))
}

/// `None`: not a step with a tool.
pub(crate) fn tool(item: &Item) -> Option<Tool> {
    let ItemBody::ToolCall {
        tool: name,
        tool_kind,
        title,
        input,
        output,
        is_error,
        images: _,
    } = &item.body
    else {
        return None;
    };
    let mut tool = Tool {
        id: item.id.to_string(),
        title: one_line(if title.is_empty() { name } else { title }, 1_000),
        kind: kind(*tool_kind).into(),
        status: match item.status {
            ItemStatus::InProgress => "inProgress",
            ItemStatus::Completed if !is_error => "completed",
            _ => "failed",
        }
        .into(),
        output: output.clone().filter(|output| !output.is_empty()),
        ..Tool::default()
    };
    match tool_kind {
        ToolKind::Command => {
            tool.detail = text(input, "command").map(str::to_owned);
            tool.summary = text(input, "description").map(|text| one_line(text, 300));
        }
        ToolKind::Mcp => {
            // "mcp__discord__send_message" says nothing to a person.
            if let Some((server, call)) = name
                .strip_prefix("mcp__")
                .and_then(|name| name.split_once("__"))
            {
                let words = |text: &str| one_line(&text.replace(['_', '-'], " "), 100);
                let server = aere_steps::server(server);
                tool.words = Some(format!("{}: {}", words(&server), words(call)));
            }
            tool.detail = json(input);
        }
        ToolKind::FileChange => {
            let mut all = changes(input);
            if all.is_empty()
                && let Some(diff) = tool.output.take_if(|output| is_patch(output))
            {
                all.push(patch(Some(input), &diff));
            }
            tool.changes = (!all.is_empty()).then_some(all);
        }
        _ => tool.detail = json(input),
    }
    let paths: Vec<_> = match input.get("paths").and_then(Value::as_array) {
        Some(paths) => paths.iter().filter_map(Value::as_str).collect(),
        None => path(input).into_iter().collect(),
    };
    if !paths.is_empty() {
        tool.paths = Some(paths.into_iter().map(str::to_owned).collect());
    }
    Some(tool)
}

/// ACP's names.
fn kind(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Command => "execute",
        ToolKind::FileChange => "edit",
        ToolKind::FileRead => "read",
        ToolKind::Search => "search",
        ToolKind::WebFetch => "fetch",
        ToolKind::Todo => "think",
        ToolKind::Mcp | ToolKind::Subagent | ToolKind::Other => "other",
    }
}

fn text<'a>(input: &'a Value, name: &str) -> Option<&'a str> {
    input.get(name).and_then(Value::as_str)
}

fn json(input: &Value) -> Option<String> {
    match input {
        Value::Object(all) if !all.is_empty() => Some(input.to_string()),
        _ => None,
    }
}

fn path(input: &Value) -> Option<&str> {
    ["file_path", "path", "notebook_path"]
        .iter()
        .find_map(|name| text(input, name))
        .filter(|path| !path.is_empty())
}

fn is_patch(text: &str) -> bool {
    text.starts_with("@@ ") || text.contains("\n@@ ")
}

pub(crate) fn patch(input: Option<&Value>, diff: &str) -> FileChange {
    FileChange {
        path: input.and_then(path).unwrap_or_default().to_owned(),
        old: None,
        new: diff.to_owned(),
        is_patch: Some(true),
    }
}

/// What an input says about how a file changes: one text for another, several of them, or all of a file.
pub(crate) fn changes(input: &Value) -> Vec<FileChange> {
    let Some(path) = path(input) else {
        return Vec::new();
    };
    let change = |old: Option<&str>, new: &str| FileChange {
        path: path.to_owned(),
        old: old.map(str::to_owned),
        new: new.to_owned(),
        is_patch: None,
    };
    let one = |edit: &Value| {
        let new = text(edit, "new_string")?;
        Some(change(text(edit, "old_string"), new))
    };
    if let Some(edits) = input.get("edits").and_then(Value::as_array) {
        return edits.iter().filter_map(one).collect();
    }
    one(input)
        .or_else(|| text(input, "content").map(|new| change(None, new)))
        .into_iter()
        .collect()
}

/// Steps one after the other with nothing said between them are one line of the chat.
pub(crate) fn activity(id: i64, items: &[&Item]) -> Entry {
    let mut all = Activity::default();
    let mut thinking_ms = 0;
    let is_tool = |item: &&&Item| matches!(item.body, ItemBody::ToolCall { .. });
    let tools = items.iter().filter(is_tool).count();
    let mut older = tools.saturating_sub(MAX_TOOLS);
    all.dropped = older as i64;
    for item in items {
        let is_running = item.status == ItemStatus::InProgress;
        all.is_running |= is_running;
        if let ItemBody::Reasoning { text } = &item.body {
            if !all.thought.is_empty() && !text.is_empty() {
                all.thought.push_str("\n\n");
            }
            all.thought.push_str(text);
            if !is_running && let Some(started) = item.started_at_ms {
                thinking_ms += (item.updated_at_ms - started).max(0);
            }
        }
        if is_tool(&item) && older > 0 {
            older -= 1;
        } else {
            all.tools.extend(tool(item));
        }
    }
    let mut words = String::new();
    if !all.is_running {
        // Only when it is over: a number that changes each second would never be quiet.
        let seconds = (thinking_ms + 500) / 1_000;
        all.thought_seconds = (thinking_ms > 0).then_some(seconds);
        let mut said = Vec::new();
        if tools > 0 {
            said.push(counted(tools, "step"));
        }
        match all.thought_seconds {
            Some(seconds) if seconds > 0 => said.push(format!("thought {seconds} s")),
            _ if tools == 0 => said.push("thought".into()),
            _ => {}
        }
        words = said.join(" \u{00B7} ");
    }
    let mut entry = Entry::new(id, "activity", words);
    entry.activity = Some(all);
    entry
}

/// The list an agent keeps of what it has to do.
pub(crate) fn to_do(item: &Item) -> Option<Vec<Step>> {
    let ItemBody::ToolCall {
        tool_kind: ToolKind::Todo,
        input,
        ..
    } = &item.body
    else {
        return None;
    };
    let list = ["todos", "entries", "plan"]
        .iter()
        .find_map(|name| input.get(name).and_then(Value::as_array))?;
    let steps: Vec<_> = list
        .iter()
        .filter_map(|one| {
            let words = ["content", "step", "title", "text"]
                .iter()
                .find_map(|name| text(one, name))?;
            let state = match text(one, "status") {
                Some("in_progress" | "inProgress") => Some(Step::NOW),
                Some("completed" | "done") => Some(Step::DONE),
                _ => None,
            };
            Some(Step {
                text: one_line(words, 200),
                state: state.map(str::to_owned),
            })
        })
        .collect();
    (!steps.is_empty()).then_some(steps)
}
