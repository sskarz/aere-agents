// Added for Aere Agents.
//! What was said in an earlier chat, from the items of its turns.

use super::{HarnessEvent, item_completed, item_started};
use loft_harness::ToolResult;
use loft_harness::earlier::{Said, when};
use loft_protocol::{ItemBody, ItemStatus};
use serde_json::Value;

/// `turn`'s items as they are in a thread of ours, the oldest first.
pub fn said_in(turn: &Value) -> Vec<Said> {
    let items = turn["items"].as_array().into_iter().flatten();
    let mut said: Vec<Said> = items.filter_map(item).collect();
    // Codex says the times of single items only of late.
    let begun = when(&turn["startedAt"]);
    for one in &mut said {
        one.at_ms = one.at_ms.or(begun);
    }
    said
}

fn item(item: &Value) -> Option<Said> {
    let at_ms = when(&item["startedAtMs"]);
    if item["type"] == "userMessage" {
        let parts = item["content"].as_array().into_iter().flatten();
        let texts = parts
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str());
        let texts: Vec<&str> = texts.filter(|text| !text.trim().is_empty()).collect();
        if texts.is_empty() {
            return None;
        }
        let text = texts.join("\n\n").trim_end().to_owned();
        let answer = crate::asked::readable(&text);
        let body = ItemBody::UserMessage {
            from: (answer.as_ref()).map(|_| loft_protocol::MessageFrom::Answer { said: None }),
            text: answer.unwrap_or(text),
            attachments: Vec::new(),
        };
        return Some(Said::new(body, at_ms));
    }
    let HarnessEvent::ItemStarted { body: begun, .. } = item_started(item, "")? else {
        return None;
    };
    let HarnessEvent::ItemCompleted {
        body,
        tool_result,
        status,
        ..
    } = item_completed(item, "")?
    else {
        return None;
    };
    let body = match body.unwrap_or(begun) {
        ItemBody::AssistantMessage { text } | ItemBody::Reasoning { text } if text.is_empty() => {
            return None;
        }
        // Said while it is done.
        ItemBody::Notice { level, .. } => ItemBody::Notice {
            level,
            text: "Compacted the conversation".into(),
        },
        body => body,
    };
    // A command that was cut off has no end.
    let is_open = item["status"] == "inProgress";
    Some(Said {
        body,
        result: tool_result.filter(|r: &ToolResult| !r.output.is_empty() || !r.images.is_empty()),
        status: if is_open { ItemStatus::Failed } else { status },
        at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What Codex 0.180.0 said of a turn (`thread/turns/list`), in short.
    #[test]
    fn a_recorded_turn() {
        let turn = json!({ "id": "t", "status": "completed", "startedAt": 1_798_548_136, "items": [
            { "type": "userMessage", "id": "u", "startedAtMs": 1_798_548_137_050_i64,
              "content": [{ "type": "text", "text": "Fix the login page\n" },
                          { "type": "localImage", "path": "/a.png" },
                          { "type": "text", "text": "and the footer" }] },
            { "type": "reasoning", "id": "r", "summary": [], "content": [] },
            { "type": "commandExecution", "id": "c", "command": "/bin/bash -lc 'echo hi there'",
              "status": "completed", "aggregatedOutput": "hi there\n", "exitCode": 0,
              "commandActions": [{ "type": "unknown", "command": "echo hi there" }] },
            { "type": "agentMessage", "id": "m", "text": "All **done**" },
            { "type": "somethingNew", "id": "n" },
        ]});
        let said = said_in(&turn);
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(said[0].by_person());
        assert_eq!(said[0].at_ms, Some(1_798_548_137_050));
        let ItemBody::UserMessage { text, .. } = &said[0].body else {
            panic!("{said:?}");
        };
        assert_eq!(text, "Fix the login page\n\n\nand the footer");
        let ItemBody::ToolCall { tool, title, .. } = &said[1].body else {
            panic!("{said:?}");
        };
        assert_eq!((tool.as_str(), title.as_str()), ("Shell", "echo hi there"));
        assert_eq!(said[1].result.as_ref().unwrap().output, "hi there\n");
        assert_eq!(said[1].at_ms, Some(1_798_548_136_000));
        assert_eq!(
            said[2].body,
            ItemBody::AssistantMessage {
                text: "All **done**".into()
            }
        );
    }

    #[test]
    fn a_step_that_was_cut_off_does_not_run_on() {
        let turn = json!({ "items": [
            { "type": "commandExecution", "id": "c", "command": "sleep 9", "status": "inProgress" },
        ]});
        assert_eq!(said_in(&turn)[0].status, ItemStatus::Failed);
    }

    #[test]
    fn odd_answers_are_nothing() {
        for turn in [
            json!(null),
            json!({ "items": 7 }),
            json!({ "items": [null, 7, {}, { "type": "userMessage" }, { "type": "agentMessage" },
                { "type": "userMessage", "content": [{ "type": "text", "text": "  " }] }] }),
        ] {
            assert!(said_in(&turn).is_empty(), "{turn}");
        }
    }
}
