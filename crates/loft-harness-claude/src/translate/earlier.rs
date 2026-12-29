// Added for Aere Agents.
//! What was said in an earlier chat, from the entries of its file.

use super::{str_at, tool_kind, tool_result_images, tool_result_text, tool_title};
use loft_harness::earlier::{MOST_BYTES, MOST_ITEMS, Past, Said, when};
use loft_harness::{ToolImage, ToolResult};
use loft_protocol::{ItemBody, ItemStatus, NoticeLevel};
use serde_json::Value;
use std::collections::HashMap;

/// What Claude Code wraps in these isn't the person's: marks of the commands
/// it ran by itself, and what it adds for the model.
const NOT_SAID: &[&str] = &[
    "command-name",
    "command-message",
    "command-args",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "bash-stdout",
    "bash-stderr",
    "system-reminder",
    "task-notification",
];

/// Commands that say nothing to the model.
const QUIET: &[&str] = &[
    "/clear", "/compact", "/config", "/context", "/exit", "/login", "/logout", "/mcp", "/model",
    "/resume", "/status", "/usage",
];

/// Puts a chat together from its end, so that nothing older than what is
/// kept has to be held.
#[derive(Default)]
pub struct Backwards {
    /// The newest first.
    said: Vec<Said>,
    bytes: usize,
    /// What steps gave back, until the step itself comes.
    results: HashMap<String, ToolResult>,
}

impl Backwards {
    /// Whether no more of it would be kept.
    pub fn is_full(&self) -> bool {
        self.said.len() >= MOST_ITEMS || self.bytes >= MOST_BYTES
    }

    /// The entry before the last one given.
    pub fn entry(&mut self, entry: &Value) {
        let at_ms = when(&entry["timestamp"]);
        let mut said = match str_at(entry, "type") {
            Some("user") => self.user(entry, at_ms),
            Some("assistant") => self.assistant(entry, at_ms),
            Some("system") if str_at(entry, "subtype") == Some("compact_boundary") => {
                let body = ItemBody::Notice {
                    level: NoticeLevel::Info,
                    text: "Compacted the conversation".into(),
                };
                vec![Said::new(body, at_ms)]
            }
            _ => return,
        };
        self.bytes += said.iter_mut().map(Said::fit).sum::<usize>();
        self.said.extend(said.into_iter().rev());
    }

    pub fn into_past(self) -> Past {
        let mut past = Past::default();
        self.said.into_iter().rev().for_each(|said| past.push(said));
        past
    }

    fn user(&mut self, entry: &Value, at_ms: Option<i64>) -> Vec<Said> {
        let content = &entry["message"]["content"];
        let blocks = content.as_array().map_or(&[][..], Vec::as_slice);
        for block in blocks {
            if str_at(block, "type") != Some("tool_result") {
                continue;
            }
            let Some(id) = str_at(block, "tool_use_id") else {
                continue;
            };
            let result = ToolResult {
                output: tool_result_text(block.get("content")),
                is_error: block["is_error"] == true,
                images: tool_result_images(block.get("content")),
            };
            self.bytes += size(&result);
            self.results.insert(id.to_owned(), result);
        }
        // Not the person's: skills' texts, a summary, another agent's words.
        if entry["isMeta"] == true || entry["isCompactSummary"] == true {
            return Vec::new();
        }
        let texts = blocks
            .iter()
            .filter(|b| str_at(b, "type") == Some("text"))
            .filter_map(|b| str_at(b, "text"));
        let texts: Vec<String> = content
            .as_str()
            .into_iter()
            .chain(texts)
            .filter_map(spoken)
            .collect();
        let images: Vec<ToolImage> = blocks.iter().filter_map(ToolImage::from_block).collect();
        if texts.is_empty() && images.is_empty() {
            return Vec::new();
        }
        let body = ItemBody::UserMessage {
            text: texts.join("\n\n"),
            attachments: Vec::new(),
            from: None,
        };
        let mut said = Said::new(body, at_ms);
        said.result = (!images.is_empty()).then(|| ToolResult {
            images,
            ..Default::default()
        });
        vec![said]
    }

    fn assistant(&mut self, entry: &Value, at_ms: Option<i64>) -> Vec<Said> {
        let message = &entry["message"];
        let blocks = message["content"].as_array().map_or(&[][..], Vec::as_slice);
        let by_program = message["model"] == "<synthetic>";
        let said = blocks.iter().filter_map(|block| {
            let text = |key: &str| {
                let text = str_at(block, key)?;
                (!text.trim().is_empty()).then(|| text.to_owned())
            };
            let body = match str_at(block, "type")? {
                "text" => {
                    let text = text("text")?;
                    // What Claude Code says to its terminal, not a reply.
                    if by_program && (text.contains("/login") || text == "No response requested.") {
                        return None;
                    }
                    ItemBody::AssistantMessage { text }
                }
                "thinking" => ItemBody::Reasoning {
                    text: text("thinking")?,
                },
                "tool_use" => return self.step(block, at_ms),
                _ => return None,
            };
            Some(Said::new(body, at_ms))
        });
        said.collect()
    }

    fn step(&mut self, block: &Value, at_ms: Option<i64>) -> Option<Said> {
        let name = str_at(block, "name").unwrap_or("tool");
        let input = block.get("input").cloned().unwrap_or(Value::Null);
        let mut said = Said::new(
            ItemBody::ToolCall {
                title: tool_title(name, &input),
                tool_kind: tool_kind(name),
                tool: name.to_owned(),
                input,
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            at_ms,
        );
        said.result = self.results.remove(str_at(block, "id")?);
        // From here on it counts with its step.
        self.bytes -= said.result.as_ref().map_or(0, size);
        // Without an end it was cut off.
        if said.result.as_ref().is_none_or(|result| result.is_error) {
            said.status = ItemStatus::Failed;
        }
        Some(said)
    }
}

fn size(result: &ToolResult) -> usize {
    let images = result.images.iter().map(|image| image.data.len());
    result.output.len() + images.sum::<usize>()
}

/// What the person typed of a text that is written down as theirs.
pub fn spoken(text: &str) -> Option<String> {
    if text
        .trim_start()
        .starts_with("[Request interrupted by user")
    {
        return None;
    }
    if let Some(command) = within(text, "bash-input") {
        return Some(format!("! {}", command.trim()));
    }
    let mut left = String::with_capacity(text.len());
    let mut rest = text;
    'text: while let Some(at) = rest.find('<') {
        let (before, tagged) = rest.split_at(at);
        left.push_str(before);
        for tag in NOT_SAID {
            let inner = tagged[1..]
                .strip_prefix(tag)
                .and_then(|r| r.strip_prefix('>'));
            let end = format!("</{tag}>");
            if let Some(inner) = inner
                && let Some(at) = inner.find(&end)
            {
                rest = &inner[at + end.len()..];
                continue 'text;
            }
        }
        left.push('<');
        rest = &tagged[1..];
    }
    left.push_str(rest);
    let left = left.trim();
    if !left.is_empty() {
        return Some(left.to_owned());
    }
    // A command of the person's: "/review the page".
    let name = within(text, "command-name")?.trim();
    if !name.starts_with('/') || QUIET.contains(&name) {
        return None;
    }
    let args = within(text, "command-args").unwrap_or_default().trim();
    Some(format!("{name} {args}").trim_end().to_owned())
}

fn within<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let begin = format!("<{tag}>");
    let from = &text[text.find(&begin)? + begin.len()..];
    Some(&from[..from.find(&format!("</{tag}>"))?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chat(entries: &[Value]) -> Vec<Said> {
        let mut chat = Backwards::default();
        entries.iter().rev().for_each(|entry| chat.entry(entry));
        chat.into_past().into_said().collect()
    }

    fn user(content: Value) -> Value {
        json!({ "type": "user", "timestamp": "2026-12-29T12:42:19.557Z",
            "message": { "role": "user", "content": content } })
    }

    fn assistant(content: Value) -> Value {
        json!({ "type": "assistant", "message": { "role": "assistant", "content": content } })
    }

    fn text(said: &Said) -> &str {
        match &said.body {
            ItemBody::UserMessage { text, .. }
            | ItemBody::AssistantMessage { text }
            | ItemBody::Reasoning { text }
            | ItemBody::Notice { text, .. } => text,
            ItemBody::ToolCall { title, .. } => title,
            other => panic!("{other:?}"),
        }
    }

    /// What Claude Code 2.1.358 wrote down of one, in short.
    #[test]
    fn a_recorded_chat() {
        let call = |id: &str, command: &str| {
            assistant(json!([{ "type": "tool_use", "id": id, "name": "Bash",
                "input": { "command": command, "description": "Say hi" } }]))
        };
        let gave = |id: &str, text: &str, is_error: bool| {
            user(
                json!([{ "type": "tool_result", "tool_use_id": id, "content": text,
                "is_error": is_error }]),
            )
        };
        let said = chat(&[
            user(json!("Fix the login page")),
            json!({ "type": "attachment", "attachment": { "type": "date" } }),
            assistant(json!([{ "type": "thinking", "thinking": "Hm", "signature": "x" }])),
            // Two at once: what they gave comes after both.
            call("a", "echo hi there"),
            call("b", "false"),
            gave("a", "hi there", false),
            gave("b", "exit 1", true),
            assistant(json!([{ "type": "text", "text": "All **done**" }])),
            call("c", "sleep 9"),
        ]);
        let words: Vec<_> = said.iter().map(text).collect();
        assert_eq!(
            words,
            [
                "Fix the login page",
                "Hm",
                "echo hi there",
                "false",
                "All **done**",
                "sleep 9"
            ]
        );
        assert_eq!(said[0].at_ms, Some(1_798_548_139_557));
        let output = |at: usize| said[at].result.as_ref().unwrap().output.as_str();
        assert_eq!((output(2), output(3)), ("hi there", "exit 1"));
        let how = |at: usize| said[at].status;
        assert_eq!(
            (how(2), how(3)),
            (ItemStatus::Completed, ItemStatus::Failed)
        );
        // Nothing came of it: it doesn't run on.
        assert_eq!(
            (how(5), said[5].result.is_none()),
            (ItemStatus::Failed, true)
        );
    }

    #[test]
    fn only_what_the_person_said_is_theirs() {
        for (written, said) in [
            ("Hello", Some("Hello")),
            ("a < b", Some("a < b")),
            ("Fix <b>this</b>", Some("Fix <b>this</b>")),
            ("hi<system-reminder>secret</system-reminder>", Some("hi")),
            (
                "<system-reminder>not closed",
                Some("<system-reminder>not closed"),
            ),
            ("<task-notification><id>1</id></task-notification>", None),
            ("[Request interrupted by user for tool use]", None),
            ("<bash-input>ls -l</bash-input>", Some("! ls -l")),
            (
                "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>",
                None,
            ),
            (
                "<command-name>/model</command-name><command-args></command-args>",
                None,
            ),
            (
                "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>the page</command-args>",
                Some("/review the page"),
            ),
            (
                "<local-command-stdout>Set model</local-command-stdout>",
                None,
            ),
            ("  ", None),
        ] {
            assert_eq!(spoken(written).as_deref(), said, "{written}");
        }
    }

    #[test]
    fn what_is_not_the_persons_is_left_out() {
        let mut meta = user(json!("Base directory for this skill"));
        meta["isMeta"] = true.into();
        let mut summary = user(json!("This session is being continued"));
        summary["isCompactSummary"] = true.into();
        let mut login = assistant(json!([{ "type": "text", "text": "Please run /login" }]));
        login["message"]["model"] = "<synthetic>".into();
        let compacted = json!({ "type": "system", "subtype": "compact_boundary" });
        let said = chat(&[
            meta,
            compacted,
            summary,
            login,
            json!(null),
            json!({ "type": 7 }),
        ]);
        assert_eq!(
            said.iter().map(text).collect::<Vec<_>>(),
            ["Compacted the conversation"]
        );
    }

    #[test]
    fn what_a_step_gave_counts_once() {
        let mut chat = Backwards::default();
        let output = "x".repeat(10_000);
        chat.entry(&user(
            json!([{ "type": "tool_result", "tool_use_id": "t", "content": output }]),
        ));
        assert!(chat.bytes >= 10_000, "also before its step is there");
        chat.entry(&assistant(
            json!([{ "type": "tool_use", "id": "t", "name": "Read", "input": {} }]),
        ));
        assert!((10_000..11_000).contains(&chat.bytes), "{}", chat.bytes);
    }

    #[test]
    fn a_picture_comes_with_its_message() {
        let image = json!({ "type": "image",
            "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } });
        let said = chat(&[user(json!([{ "type": "text", "text": "Look" }, image]))]);
        assert_eq!((said.len(), text(&said[0])), (1, "Look"));
        assert_eq!(said[0].result.as_ref().unwrap().images.len(), 1);
    }

    #[test]
    fn a_long_chat_is_full_at_some_point() {
        let mut chat = Backwards::default();
        while !chat.is_full() {
            chat.entry(&user(json!("x")));
        }
        assert_eq!(chat.into_past().len(), MOST_ITEMS);
    }
}
