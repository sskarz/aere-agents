// Added for Aere Agents.
//! What was said in an earlier chat, from what an agent tells while it loads
//! it (`session/load`): the same updates as in a turn, all at once.

use super::{
    ToolState, content_text, helpers, mcp_tool_name, str_at, tool_body, tool_images, tool_output,
};
use loft_harness::earlier::{Past, Said, when};
use loft_harness::{ToolImage, ToolResult};
use loft_protocol::{HarnessId, ItemBody, ItemStatus};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Person,
    Agent,
    Thought,
}

/// A message whose parts still come.
struct Open {
    who: Who,
    /// The agent's id for it, if it gives one.
    id: String,
    text: String,
    images: Vec<ToolImage>,
    at_ms: Option<i64>,
}

/// More steps are never open at once: the ends of the others were lost.
const MAX_OPEN: usize = 200;
/// The longest a message grows while it is put together.
const LONGEST: usize = 2 * loft_harness::earlier::LONGEST_TEXT;

/// As many pictures of one message are kept.
const MAX_IMAGES: usize = 10;

pub struct Replay {
    session: String,
    cwd: String,
    is_kiro: bool,
    past: Past,
    open: Option<Open>,
    /// Steps that haven't ended, in the order they came.
    steps: Vec<(String, ToolState, Option<i64>)>,
    /// Those that have, which some agents go on about.
    ended: HashSet<String>,
}

impl Replay {
    pub fn new(agent: &str, session: &str, cwd: &str) -> Self {
        Self {
            session: session.to_owned(),
            cwd: cwd.to_owned(),
            is_kiro: agent == HarnessId::KIRO,
            past: Past::default(),
            open: None,
            steps: Vec::new(),
            ended: HashSet::new(),
        }
    }

    /// Anything the agent says while it loads the chat.
    pub fn on_message(&mut self, message: &Value) {
        let params = &message["params"];
        if message["method"] != "session/update" || params["sessionId"] != self.session.as_str() {
            return;
        }
        let update = &params["update"];
        if helpers::of(update).is_some() {
            return; // no part of what was said here
        }
        let at = when(update.pointer("/_meta/timestamp").unwrap_or(&Value::Null));
        match update["sessionUpdate"].as_str() {
            Some("user_message_chunk") => self.chunk(Who::Person, update, at),
            Some("agent_message_chunk") => self.chunk(Who::Agent, update, at),
            Some("agent_thought_chunk") => self.chunk(Who::Thought, update, at),
            Some("tool_call" | "tool_call_update") => self.step(update, at),
            _ => {}
        }
    }

    pub fn into_past(mut self) -> Past {
        self.end_message();
        self.end_steps();
        self.past
    }

    fn chunk(&mut self, who: Who, update: &Value, at_ms: Option<i64>) {
        let content = &update["content"];
        let (text, image) = (content_text(content), ToolImage::from_block(content));
        if text.is_empty() && image.is_none() {
            return;
        }
        let id = str_at(update, "messageId");
        let goes_on = self
            .open
            .as_ref()
            .is_some_and(|o| o.who == who && o.id == id);
        if !goes_on {
            self.end_message();
            if who == Who::Person {
                self.end_steps();
            }
        }
        let open = self.open.get_or_insert_with(|| Open {
            who,
            id,
            text: String::new(),
            images: Vec::new(),
            at_ms,
        });
        if open.text.len() < LONGEST {
            open.text.push_str(&text);
        }
        if open.images.len() < MAX_IMAGES {
            open.images.extend(image);
        }
    }

    fn end_message(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let text = open.text;
        if text.trim().is_empty() && open.images.is_empty() {
            return;
        }
        let body = match open.who {
            Who::Person => ItemBody::UserMessage {
                text,
                attachments: Vec::new(),
                from: None,
            },
            Who::Agent => ItemBody::AssistantMessage { text },
            Who::Thought => ItemBody::Reasoning { text },
        };
        let mut said = Said::new(body, open.at_ms);
        said.result = (open.who == Who::Person && !open.images.is_empty()).then(|| ToolResult {
            images: open.images,
            ..Default::default()
        });
        self.past.push(said);
    }

    fn step(&mut self, update: &Value, at_ms: Option<i64>) {
        let id = str_at(update, "toolCallId");
        if id.is_empty() || (self.ended.contains(&id) && update["sessionUpdate"] != "tool_call") {
            return;
        }
        self.end_message();
        let at = self.steps.iter().position(|(known, ..)| *known == id);
        let at = at.unwrap_or_else(|| {
            if self.steps.len() >= MAX_OPEN {
                self.end_step(0);
            }
            self.ended.remove(&id);
            self.steps.push((id, ToolState::default(), at_ms));
            self.steps.len() - 1
        });
        let tool = &mut self.steps[at].1;
        tool.merge(update);
        if matches!(tool.status.as_deref(), Some("completed" | "failed")) {
            // In the order they began: one ends after those before it.
            while let Some((_, first, _)) = self.steps.first()
                && matches!(first.status.as_deref(), Some("completed" | "failed"))
            {
                self.end_step(0);
            }
        }
    }

    fn end_steps(&mut self) {
        while !self.steps.is_empty() {
            self.end_step(0);
        }
    }

    fn end_step(&mut self, at: usize) {
        let (id, tool, at_ms) = self.steps.remove(at);
        self.ended.insert(id);
        let mcp = mcp_tool_name(&tool, &[], self.is_kiro);
        let mut said = Said::new(tool_body(&tool, &self.cwd, mcp), at_ms);
        let failed = tool.status.as_deref() != Some("completed");
        let output = tool_output(&tool, &self.cwd);
        let images = tool_images(&tool);
        if !output.is_empty() || !images.is_empty() || failed {
            said.result = Some(ToolResult {
                output,
                is_error: failed,
                images,
            });
        }
        if failed {
            said.status = ItemStatus::Failed;
        }
        self.past.push(said);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn told(updates: &[Value]) -> Vec<Said> {
        let mut replay = Replay::new(HarnessId::OPENCODE, "s", "/repo");
        for update in updates {
            replay.on_message(&json!({ "method": "session/update",
                "params": { "sessionId": "s", "update": update } }));
        }
        replay.into_past().into_said().collect()
    }

    fn says(kind: &str, id: Value, text: &str) -> Value {
        json!({ "sessionUpdate": kind, "messageId": id, "content": { "type": "text", "text": text } })
    }

    fn text(said: &Said) -> &str {
        match &said.body {
            ItemBody::UserMessage { text, .. }
            | ItemBody::AssistantMessage { text }
            | ItemBody::Reasoning { text } => text,
            ItemBody::ToolCall { title, .. } => title,
            other => panic!("{other:?}"),
        }
    }

    /// What OpenCode 1.19.6 said of one, in short.
    #[test]
    fn a_recorded_chat() {
        let said = told(&[
            says("user_message_chunk", json!("m1"), "Fix the login page"),
            json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "title": "echo hi there",
                "kind": "execute", "status": "pending", "locations": [{ "path": "/repo" }],
                "rawInput": { "command": "echo hi there", "cwd": "/repo" } }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed",
                "title": "echo hi there",
                "content": [{ "type": "content", "content": { "type": "text", "text": "hi there\n" } }] }),
            says("agent_message_chunk", json!("m2"), "All "),
            says("agent_message_chunk", json!("m2"), "**done**"),
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": [] }),
        ]);
        let words: Vec<_> = said.iter().map(text).collect();
        assert_eq!(
            words,
            ["Fix the login page", "echo hi there", "All **done**"]
        );
        assert!(said[0].by_person());
        assert_eq!(said[1].result.as_ref().unwrap().output, "hi there\n");
        assert_eq!(said[1].status, ItemStatus::Completed);
    }

    /// (OpenCode 2.7.0 leaves them out.)
    #[test]
    fn what_a_helper_said_is_no_part_of_the_answer() {
        let mut its = says("agent_message_chunk", json!("m1"), "Reading");
        its["_meta"] = json!({ "opencode/child-session": { "id": "c", "title": "Read" } });
        let said = told(&[
            says("agent_message_chunk", json!("m1"), "All "),
            its,
            says("agent_message_chunk", json!("m1"), "done"),
        ]);
        assert_eq!(said.iter().map(text).collect::<Vec<_>>(), ["All done"]);
    }

    #[test]
    fn messages_without_ids_go_by_who_speaks() {
        let none = Value::Null;
        let said = told(&[
            says("user_message_chunk", none.clone(), "a"),
            says("user_message_chunk", none.clone(), "b"),
            says("agent_thought_chunk", none.clone(), "c"),
            says("agent_message_chunk", none.clone(), "d"),
            says("user_message_chunk", none, "e"),
        ]);
        assert_eq!(
            said.iter().map(text).collect::<Vec<_>>(),
            ["ab", "c", "d", "e"]
        );
    }

    #[test]
    fn two_messages_in_a_row_stay_two() {
        let said = told(&[
            says("agent_message_chunk", json!("1"), "a"),
            says("agent_message_chunk", json!("2"), "b"),
        ]);
        assert_eq!(said.len(), 2);
    }

    #[test]
    fn a_step_without_an_end_failed_before_the_next_message() {
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "kind": "execute",
            "title": "sleep", "status": "in_progress" });
        let said = told(&[call.clone(), says("user_message_chunk", json!("m"), "Stop")]);
        assert_eq!(
            (said[0].status, text(&said[1])),
            (ItemStatus::Failed, "Stop")
        );
        // What comes of it later isn't a second step.
        let late = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c",
            "status": "completed" });
        let said = told(&[call, says("user_message_chunk", json!("m"), "Stop"), late]);
        assert_eq!(said.len(), 2);
    }

    #[test]
    fn other_sessions_and_odd_words_are_left_out() {
        let mut replay = Replay::new(HarnessId::OPENCODE, "s", "/");
        let other = json!({ "method": "session/update", "params": { "sessionId": "child",
            "update": says("agent_message_chunk", json!("1"), "a") } });
        replay.on_message(&other);
        for odd in [json!(null), json!({ "method": "session/update" }), json!(7)] {
            replay.on_message(&odd);
        }
        assert!(replay.into_past().is_empty());
        assert!(
            told(&[
                json!({ "sessionUpdate": "tool_call" }),
                says("agent_message_chunk", json!(1), " ")
            ])
            .is_empty()
        );
    }

    #[test]
    fn a_picture_the_person_sent_comes_with_the_message() {
        let said = told(&[
            says("user_message_chunk", json!("m"), "Look"),
            json!({ "sessionUpdate": "user_message_chunk", "messageId": "m",
                "content": { "type": "image", "mimeType": "image/png", "data": "AAAA" } }),
        ]);
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].result.as_ref().unwrap().images.len(), 1);
    }
}
