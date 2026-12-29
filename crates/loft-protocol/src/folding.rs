// Added for Aere Agents.
//! The person hears once, when a project's work is done: what the coordinator
//! writes to the news while other threads still work is folded into the line
//! of that news. The engine marks its own message so
//! ([`MessageFrom::Updates`]); nothing that anybody wrote decides it.

use crate::{Item, ItemBody, ItemId, ItemStatus, MessageFrom};

/// The tool of an agent that asks the person in the middle of its turn, by
/// the name that every harness gives it.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

/// Goes through a chat's items in their order, and says which are folded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Folding {
    is_on: bool,
}

impl Folding {
    /// Whether `item` is an answer of the coordinator's that is folded.
    pub fn takes(&mut self, item: &Item) -> bool {
        if item.parent_id.is_some() {
            return false;
        }
        match &item.body {
            ItemBody::UserMessage { from, .. } => {
                self.is_on = matches!(from, Some(MessageFrom::Updates { folds_answer: true }));
            }
            // It asked the person in that turn: what it says to the answer is
            // for them.
            ItemBody::ToolCall { tool, .. }
                if tool == QUESTION_TOOL && item.status != ItemStatus::InProgress =>
            {
                self.is_on = false;
            }
            // The same, as another machine tells it.
            ItemBody::Card { card, .. } if !card["kind"]["answered"].is_null() => {
                self.is_on = false;
            }
            ItemBody::AssistantMessage { .. } => return self.is_on,
            _ => {}
        }
        false
    }

    /// Whether what comes next is folded.
    pub fn is_on(self) -> bool {
        self.is_on
    }

    /// Whether what comes after all of `items` is folded.
    pub fn after<'a>(items: impl IntoIterator<Item = &'a Item>) -> bool {
        let mut folding = Self::default();
        for item in items {
            folding.takes(item);
        }
        folding.is_on
    }
}

/// The messages that lose their mark for the newest folded words to stand in
/// the chat: the one they answer, and the marked ones after it, which nobody
/// said anything to. What comes next would be folded under those.
pub fn to_unfold<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<&'a ItemId> {
    let (mut folding, mut news, mut found) = (Folding::default(), None, Vec::new());
    for item in items {
        let is_folded = folding.takes(item);
        match &item.body {
            ItemBody::UserMessage { .. } => {
                news = Some(&item.id);
                if folding.is_on() && !found.is_empty() {
                    found.push(&item.id);
                }
            }
            ItemBody::AssistantMessage { text } if is_folded && !text.trim().is_empty() => {
                found = news.into_iter().collect();
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn items(bodies: &[Value]) -> Vec<Item> {
        let item = |(at, body): (usize, &Value)| {
            let status = body["status"].as_str().unwrap_or("completed");
            let item = json!({
                "id": at.to_string(), "thread_id": "t", "turn_id": "u", "ordinal": at, "status": status,
                "body": body, "updated_at_ms": 0, "parent_id": body["parent"],
            });
            serde_json::from_value(item).unwrap()
        };
        bodies.iter().enumerate().map(item).collect()
    }

    fn news(folds: bool) -> Value {
        json!({"kind": "user_message", "text": "", "from": {"who": "updates", "folds_answer": folds}})
    }

    fn says(text: &str) -> Value {
        json!({"kind": "assistant_message", "text": text})
    }

    fn question(status: &str) -> Value {
        json!({"kind": "tool_call", "tool": "AskUserQuestion", "tool_kind": "other", "title": "", "input": {},
               "output": null, "is_error": false, "status": status})
    }

    fn folded(bodies: &[Value]) -> Vec<usize> {
        let mut folding = Folding::default();
        let items = items(bodies);
        let is_folded = items.iter().map(|item| folding.takes(item));
        let at = is_folded.enumerate().filter(|(_, is)| *is);
        at.map(|(at, _)| at).collect()
    }

    #[test]
    fn what_follows_marked_news_is_folded_up_to_the_next_message() {
        let person = json!({"kind": "user_message", "text": "And?"});
        let thread =
            json!({"kind": "user_message", "text": "", "from": {"who": "thread", "number": 2}});
        let card = json!({"kind": "card", "card": null, "words": "t2 started"});
        let helper = json!({"kind": "assistant_message", "text": "", "parent": "x"});
        let chat = [
            says("a"),
            news(true),
            says("b"),
            card,
            helper,
            says("c"),
            person,
            says("d"),
            news(true),
            says("e"),
            thread,
            says("f"),
            news(true),
            news(false),
            says("g"),
        ];
        assert_eq!(folded(&chat), [2, 5, 9]);
        assert!(!Folding::after(&items(&chat)));
        assert!(Folding::after(&items(&chat[..3])));
    }

    #[test]
    fn what_is_said_to_the_answer_of_a_question_is_not_folded() {
        let chat = |status| [news(true), says("a"), question(status), says("b")];
        assert_eq!(folded(&chat("completed")), [1]);
        assert_eq!(folded(&chat("failed")), [1]);
        assert_eq!(folded(&chat("in_progress")), [1, 3]);
        // Another machine tells of it with a card. No other card says that.
        let there = |kind: &str| {
            let card = json!({"kind": "card", "card": {"id": "", "kind": {kind: {}}}, "words": ""});
            folded(&[news(true), says("a"), card, says("b")])
        };
        assert_eq!(there("answered"), [1]);
        assert_eq!(there("question"), [1, 3]);
    }

    #[test]
    fn the_newest_that_says_something_unfolds() {
        let found = |bodies: &[Value]| {
            let items = items(bodies);
            let ids = to_unfold(&items).into_iter().map(|id| id.0.clone());
            ids.collect::<Vec<_>>()
        };
        let chat = [
            news(true),
            says("a"),
            news(true),
            says("b"),
            news(true),
            says(" "),
            news(false),
            says("c"),
        ];
        // Nothing was said to the third.
        assert_eq!(found(&chat), ["2", "4"]);
        assert_eq!(found(&chat[..2]), ["0"]);
        assert_eq!(found(&chat[4..]), [""; 0]);
    }

    /// Chats from before, and an app from before, know no mark.
    #[test]
    fn a_message_without_the_mark_is_as_it_was() {
        let plain = json!({"who": "updates"});
        let read: MessageFrom = serde_json::from_value(plain.clone()).unwrap();
        assert_eq!(
            read,
            MessageFrom::Updates {
                folds_answer: false
            }
        );
        assert_eq!(serde_json::to_value(&read).unwrap(), plain);
    }
}
