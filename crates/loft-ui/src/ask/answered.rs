// Changed for Aere Agents: new here.
//! What the person answered to an agent's questions stays in the chat: "You answered Codex", then each question's topic with its answer.
//! A press folds it to its first line.

use super::answer_in_output;
use super::run::split_recommended;
use super::sheet::{Paint, points, without_marks};
use crate::command_text::words_on_a_line;
use crate::reader::Says as _;
use crate::store::ThreadState;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use loft_client::model::ThreadModel;
use loft_protocol::{DecisionKind, Item, ItemBody, Question, RequestStatus, RuntimeRequest};

/// Longer topics stand above their answers.
const SHORT_TOPIC: usize = 40;

#[derive(Debug, PartialEq)]
struct Answered {
    topic: String,
    /// `None`: skipped. Empty: it isn't shown.
    words: Option<Vec<String>>,
}

impl Answered {
    fn line(&self) -> String {
        match &self.words {
            None => "Skipped".into(),
            Some(words) if words.is_empty() => "Answered (not shown)".into(),
            Some(words) => words.join(" · "),
        }
    }
}

fn title(agent: &str, answers: &[Answered]) -> String {
    match answers {
        _ if answers.iter().any(|a| a.words.is_some()) => format!("You answered {agent}"),
        [_] => format!("You skipped {agent}’s question"),
        _ => format!("You skipped {agent}’s questions"),
    }
}

/// What became of the questions. `None`: they still wait, or nobody answered before the turn was over.
fn answers(request: Option<&RuntimeRequest>, item: &Item) -> Option<Vec<Answered>> {
    let (input, output) = match &item.body {
        ItemBody::ToolCall { input, output, .. } => (input, output.as_deref()),
        // A message whose questions were on a card.
        _ if request.is_some() => (&serde_json::Value::Null, None),
        _ => return None,
    };
    let output = output.unwrap_or_default();
    let is_over = |request: &RuntimeRequest| {
        request.status == RequestStatus::Resolved
            && (request.decision).is_some_and(|d| d != DecisionKind::DenyAndStop)
    };
    if request.is_some_and(|request| !is_over(request)) {
        return None;
    }
    let questions = request.map(|r| r.questions()).filter(|q| !q.is_empty());
    let questions = questions.unwrap_or_else(|| {
        let asked = input.get("questions").and_then(|v| v.as_array());
        let read = |q: &serde_json::Value| {
            let text = |key: &str| Some(q.get(key)?.as_str()?.to_owned());
            let question = text("question")?;
            Some(Question {
                id: question.clone(),
                header: text("header").unwrap_or_default(),
                question,
                ..Question::default()
            })
        };
        asked.into_iter().flatten().filter_map(read).collect()
    });
    let reply = request.and_then(|r| r.reply.as_ref());
    let shown = |word: &String| without_marks(&words_on_a_line(split_recommended(word).0, 400));
    let answers: Vec<Answered> = (questions.iter())
        .map(|question| {
            let topic = match question.header.trim() {
                "" => &question.question,
                _ => &question.header,
            };
            let given = reply.and_then(|r| r.answers.iter().find(|a| a.id == question.id));
            let given = given.map(|a| a.answers.clone()).or_else(|| {
                // Older ones: the tool's own result says it.
                answer_in_output(output, &question.question).map(|answer| vec![answer])
            });
            Answered {
                topic: without_marks(&words_on_a_line(topic, 1200)),
                words: given.map(|given| match question.secret {
                    true => Vec::new(),
                    false => given.iter().map(shown).collect(),
                }),
            }
        })
        .collect();
    // (Without its request, only the tool's result tells that somebody was there.)
    let is_known = request.is_some() || answers.iter().any(|a| a.words.is_some());
    (is_known && !answers.is_empty()).then_some(answers)
}

/// A message of the agent's whose questions the person answered on a card: that stands in its place.
pub(super) fn is_in_place_of(model: &ThreadModel, item: &Item) -> bool {
    let request = model.request_for_item(&item.id);
    let request = request.filter(|request| request.asked_in().is_some());
    request.is_some_and(|request| answers(Some(request), item).is_some())
}

pub(super) fn row(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    item: &Item,
    p: &Palette,
) -> AnyElement {
    let model = state.model.as_ref();
    let request = model.and_then(|m| m.request_for_item(&item.id));
    let Some(answers) = answers(request, item) else {
        return div().into_any_element();
    };
    let agent = model.map_or("the agent", |m| {
        // (The chat may have another one since.)
        let turn = m
            .turns
            .iter()
            .find(|turn| item.turn_id.as_ref() == Some(&turn.id));
        let asked = turn.and_then(|turn| turn.harness.as_ref());
        crate::workspace::harness_name(asked.unwrap_or(&m.thread.harness))
    });
    let fold = loft_protocol::ItemId(format!("fold:{}", item.id.0));
    let is_open = state.is_expanded(&fold, true);
    let paint = Paint::of(p);
    let is_wide = answers
        .iter()
        .all(|a| a.topic.chars().count() <= SHORT_TOPIC);
    let line = |answered: &Answered| {
        let topic = div()
            .text_color(p.muted_foreground)
            .child(answered.topic.clone());
        let is_shown = answered.words.as_ref().is_some_and(|w| !w.is_empty());
        let answer = div()
            .font_weight(FontWeight::MEDIUM)
            .when(!is_shown, |d| d.text_color(p.muted_foreground))
            .child(answered.line());
        match is_wide {
            // (Under it when there is no room for both.)
            true => h_flex()
                .flex_wrap()
                .items_start()
                .gap_x(px(12.))
                .child(topic.w(relative(0.34)).max_w(px(150.)))
                .child(answer.flex_1().min_w(px(199.))),
            false => v_flex().child(topic).child(answer.min_w_0()),
        }
    };
    let toggled = thread.clone();
    let chevron = match is_open {
        true => IconName::ChevronUp,
        false => IconName::ChevronDown,
    };
    let head = h_flex()
        .id(SharedString::from(format!("answered-{}", item.id)))
        .h(px(36.))
        .pl(px(13.))
        .pr(px(12.))
        .gap(px(8.))
        .items_center()
        .cursor_pointer()
        .child(
            Icon::new(IconName::Check)
                .size(px(15.))
                .flex_none()
                .text_color(p.red),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(points(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title(agent, &answers)),
        )
        .child(
            Icon::new(chevron)
                .size(px(16.))
                .flex_none()
                .text_color(p.muted_foreground),
        )
        .unfolds(title(agent, &answers), is_open)
        .on_click(move |_, _: &mut Window, cx: &mut App| {
            toggled.update(cx, |t, cx| t.toggle(fold.clone(), true, cx));
        });
    #[cfg(all(test, feature = "test-support"))]
    let head = head.debug_selector(|| "you answered".into());
    v_flex()
        .w_full()
        .rounded(px(13.))
        .border_1()
        .border_color(paint.edge)
        .bg(p.background)
        .child(head)
        .when(is_open, |d| {
            d.child(
                v_flex()
                    .pl(px(36.))
                    .pr(px(12.))
                    .pb(px(12.))
                    .gap(px(6.))
                    .text_size(points(12.5))
                    .line_height(relative(1.3))
                    .children(answers.iter().map(line)),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(output: Option<&str>) -> Item {
        serde_json::from_value(json!({
            "id": "i", "thread_id": "t", "turn_id": "u", "ordinal": 0, "status": "completed", "updated_at_ms": 0,
            "body": {
                "kind": "tool_call", "tool": "AskUserQuestion", "tool_kind": "other", "title": "", "output": output, "is_error": false,
                "input": {"questions": [{"question": "Which `DB`?", "header": "DB"}, {"question": "Extras?"}]},
            },
        }))
        .unwrap()
    }

    fn request(status: &str, decision: Option<&str>, answers: serde_json::Value) -> RuntimeRequest {
        serde_json::from_value(json!({
            "id": "r", "thread_id": "t", "turn_id": null, "item_id": "i", "kind": "question", "title": "", "options": [],
            "status": status, "decision": decision, "opened_at_ms": 0, "reply": {"answers": answers},
            "detail": {"questions": [
                {"id": "a", "question": "Which DB?", "header": "DB"},
                {"id": "b", "question": "Which key?", "header": "", "secret": true},
                {"id": "c", "question": "More?"},
            ]},
        }))
        .unwrap()
    }

    fn lines(answers: &[Answered]) -> Vec<(String, String)> {
        let pair = |a: &Answered| (a.topic.clone(), a.line());
        answers.iter().map(pair).collect()
    }

    fn pair(topic: &str, line: &str) -> (String, String) {
        (topic.into(), line.into())
    }

    #[test]
    fn each_topic_has_its_answer_and_a_secret_is_not_shown() {
        let given = json!([
            {"id": "a", "answers": ["SQLite (Recommended)", "on\ndisk"]},
            {"id": "b", "answers": ["hunter2"]},
        ]);
        let request = request("resolved", Some("allow_once"), given);
        let answers = answers(Some(&request), &item(None)).unwrap();
        assert_eq!(title("Codex", &answers), "You answered Codex");
        assert_eq!(
            lines(&answers),
            [
                pair("DB", "SQLite · on disk"),
                pair("Which key?", "Answered (not shown)"),
                pair("More?", "Skipped"),
            ]
        );
    }

    #[test]
    fn skipping_all_says_so_and_what_waits_or_was_stopped_says_nothing() {
        let skipped = request("resolved", Some("deny"), json!([]));
        let all = answers(Some(&skipped), &item(None)).unwrap();
        assert_eq!(
            title("Claude Code", &all),
            "You skipped Claude Code’s questions"
        );
        assert_eq!(title("Codex", &all[..1]), "You skipped Codex’s question");
        for (status, decision) in [
            ("open", None),
            ("expired", None),
            ("resolved", Some("deny_and_stop")),
            // The agent closed it by itself, or never got the answer.
            ("resolved", None),
        ] {
            let request = request(status, decision, json!([]));
            assert_eq!(answers(Some(&request), &item(None)), None, "{status}");
        }
    }

    #[test]
    fn without_its_request_the_tools_result_tells() {
        assert_eq!(answers(None, &item(None)), None);
        let output = r#"User has answered: "Which `DB`?"="SQLite"."#;
        let answers = answers(None, &item(Some(output))).unwrap();
        assert_eq!(
            lines(&answers),
            [pair("DB", "SQLite"), pair("Extras?", "Skipped")]
        );
    }
}
