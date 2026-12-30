// Added for Aere Agents.
//! Questions Codex asks without waiting for them: its `request_user_input_async`, which it has outside its Plan mode, with the models its
//! own list marks for it. They come as an ordinary `agentMessage` with `questions: [{title, options: [text]?}]` beside its text (the same
//! questions, written out). The turn goes on or ends, and the answers come back as a message of the person's, in the form that Codex's own
//! app writes. A question left out of that was skipped. (As in today's Mac app, which was checked with Codex 0.177.4 and 0.179.0.)

use loft_harness::HarnessEvent;
use loft_protocol::{Question, QuestionOption};
use serde_json::{Value, json};

const TOOL: &str = "request_user_input_async";
const OPENING: &str = "<send_user_message_question_reply>";
const CLOSING: &str = "</send_user_message_question_reply>";

/// The questions in a message that has come whole. `None`: it has none, or one that can't be asked as it is. (Its text then says it.)
pub(crate) fn asked(item: &Value) -> Option<HarnessEvent> {
    let is_said = |text: &&str| !text.trim().is_empty();
    let said = |value: &Value| value.as_str().filter(is_said).map(str::to_owned);
    if item["type"] != "agentMessage" || said(&item["text"]).is_none() {
        return None;
    }
    let questions = item["questions"].as_array()?.iter().enumerate();
    // One left out would shift the others' places.
    let questions = questions.map(|(at, one)| {
        let options = one["options"].as_array().into_iter().flatten();
        let options = options.filter_map(said).map(|label| QuestionOption {
            label,
            ..QuestionOption::default()
        });
        Some(Question {
            id: at.to_string(),
            header: String::new(),
            question: said(&one["title"])?,
            options: options.collect(),
            multi_select: false,
            // Any of them takes the person's own words too, as in Codex's own app.
            allow_other: true,
            secret: false,
        })
    });
    let questions = questions.collect::<Option<Vec<_>>>()?;
    (!questions.is_empty()).then_some(HarnessEvent::Asked {
        native_id: said(&item["id"])?,
        questions,
    })
}

pub(crate) fn answers(native_id: &str, given: &[(usize, String, String)]) -> String {
    let one = |(at, question, answer): &(usize, String, String)| {
        json!({
            "answer": answer,
            "question": question,
            "questionItemId": json!([TOOL, native_id, at]).to_string(),
        })
    };
    let all: Value = given.iter().map(one).collect();
    // (Nothing in it may look like the end of it.)
    let all = all.to_string().replace('<', "\\u003c");
    format!("{OPENING}\n{all}\n{CLOSING}")
}

/// Such a message, of ours or of Codex's own app, as people read it. `None`: it is something else.
pub(crate) fn readable(message: &str) -> Option<String> {
    let inside = message.trim().strip_prefix(OPENING)?;
    let all: Vec<Value> = serde_json::from_str(inside.strip_suffix(CLOSING)?).ok()?;
    let line = |one: &Value| {
        let (question, answer) = (one["question"].as_str()?, one["answer"].as_str()?);
        Some(loft_protocol::answered_line(question, answer))
    };
    let lines: Vec<String> = all.iter().filter_map(line).collect();
    (!lines.is_empty()).then(|| lines.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(change: Value) -> Value {
        let mut item = json!({
            "type": "agentMessage", "id": "call_1", "text": "Which channel?\nWhen?",
            "questions": [
                { "title": "Which channel?", "options": ["#releases (Recommended)", "#general", " "] },
                { "title": "When?" },
            ],
        });
        for (key, value) in change.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    }

    #[test]
    fn a_message_with_questions_is_told_from_any_other() {
        let Some(HarnessEvent::Asked {
            native_id,
            questions,
        }) = asked(&message(json!({})))
        else {
            panic!("it asks");
        };
        assert_eq!(native_id, "call_1");
        let labels: Vec<_> = (questions[0].options.iter())
            .map(|o| o.label.as_str())
            .collect();
        assert_eq!(labels, ["#releases (Recommended)", "#general"]);
        assert_eq!((&*questions[1].question, &*questions[1].id), ("When?", "1"));
        assert!(questions.iter().all(|q| q.allow_other && !q.multi_select));
        for change in [
            json!({ "questions": null }),
            json!({ "questions": [] }),
            json!({ "questions": [{ "title": "Fine?" }, { "title": " " }] }),
            json!({ "type": "userMessage" }),
            json!({ "id": "" }),
            json!({ "text": "" }),
        ] {
            assert!(asked(&message(change.clone())).is_none(), "{change}");
        }
    }

    #[test]
    fn the_answers_go_back_in_codexs_own_form() {
        let given = [
            (0, "Which channel?".to_owned(), "#general".to_owned()),
            (2, "Say \"when\"".to_owned(), "At 5".to_owned()),
        ];
        let tag = [(0, "a".to_owned(), format!("{CLOSING} b"))];
        let said = answers("call_1", &tag);
        assert_eq!(said.matches("</").count(), 1);
        assert_eq!(readable(&said).unwrap(), format!("Re: a\n{CLOSING} b"));
        let said = answers("call_1", &given);
        let body = said
            .strip_prefix("<send_user_message_question_reply>\n")
            .and_then(|rest| rest.strip_suffix("\n</send_user_message_question_reply>"));
        let body: Value = serde_json::from_str(body.unwrap()).unwrap();
        assert_eq!(
            body,
            json!([
                { "answer": "#general", "question": "Which channel?",
                  "questionItemId": "[\"request_user_input_async\",\"call_1\",0]" },
                { "answer": "At 5", "question": "Say \"when\"",
                  "questionItemId": "[\"request_user_input_async\",\"call_1\",2]" },
            ])
        );
        assert_eq!(
            readable(&said).as_deref(),
            Some("Re: Which channel?\n#general\n\nRe: Say \"when\"\nAt 5")
        );
        assert_eq!(readable("Hello"), None);
        assert_eq!(readable(&said[1..]), None);
    }
}
