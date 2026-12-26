use serde::{Deserialize, Serialize};

use crate::{Entry, Id, Question};

/// The `tool_kind` of a card about a plan to approve. It is answered in its thread only: there the whole plan can be read.
pub const PLAN_KIND: &str = "plan";

/// What a press on a card of a plan sends ([`crate::Request::Card`]).
pub const START_ALL: &str = "startAll";
pub fn start(step: usize) -> String {
    format!("start.{step}")
}

/// One of Aere's cards in a chat. It travels as JSON in [`Entry::card`]; the entry's `text` says the same in words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: Id,
    pub kind: CardKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CardKind {
    ThreadStarted {
        thread: Id,
        label: String,
        #[serde(default)]
        agent: String,
        title: String,
    },
    Asked {
        thread: Id,
        name: String,
        text: String,
    },
    /// `at`: in seconds since the start of 2001, unlike every other time on the line: so today's apps write it on a card.
    ReportedBack {
        at: f64,
    },
    /// A thread's report.
    Report {
        #[serde(skip_serializing_if = "Option::is_none")]
        thread: Option<Id>,
        from: String,
        text: String,
    },
    /// Its last words when it ended without one.
    Ended {
        #[serde(skip_serializing_if = "Option::is_none")]
        thread: Option<Id>,
        from: String,
        text: String,
        how: String,
    },
    /// A thread waits for the person. The card only names what it wants; all of it is in the thread. `answer` `None`: it still waits.
    #[serde(rename_all = "camelCase")]
    Permission {
        thread: Id,
        thread_title: String,
        #[serde(rename = "requestID")]
        request: String,
        tool: String,
        tool_kind: String,
        offers_always: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Question {
        thread: Id,
        thread_title: String,
        #[serde(rename = "requestID")]
        request: String,
        question: Question,
        #[serde(skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
    },
    /// In the chat that asked: what the person answered, once all was asked.
    Answered {
        agent: String,
        answers: Vec<AnsweredTopic>,
    },
    /// What the coordinator proposes to start.
    Plan {
        items: Vec<PlanStep>,
    },
    Artifact {
        #[serde(rename = "_0")]
        artifact: ArtifactCard,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnsweredTopic {
    pub topic: String,
    /// Empty and not skipped: an answer that is never shown.
    pub words: Vec<String>,
    pub is_skipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub title: String,
    pub task: String,
    /// The thread it became ("t3"; "…" while it starts).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
}

/// Something an agent made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactCard {
    /// "making", "saved", "updated" or "refused".
    pub state: String,
    /// `None`: it isn't there, or not yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<Id>,
    /// Then. It may have been renamed since.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub version: i64,
    /// Who made it ("t3").
    pub by: String,
    /// What changed.
    pub note: String,
    /// The coordinator's card of something a thread made.
    pub is_from_thread: bool,
}

impl Card {
    /// `None`: not a card, or a kind this version doesn't know: show the entry's words.
    pub fn read(entry: &Entry) -> Option<Self> {
        serde_json::from_str(entry.card.as_deref()?).ok()
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    /// The card as a line of a chat.
    pub fn entry(&self, id: i64) -> Entry {
        let mut entry = Entry::new(id, "card", self.words());
        entry.card = Some(self.json());
        entry
    }

    /// For an app that can't draw it.
    pub fn words(&self) -> String {
        let answered = |answer: &Option<String>| answer.as_ref().map(|answer| format!(" \u{B7} {answer}")).unwrap_or_default();
        match &self.kind {
            CardKind::ThreadStarted { label, title, .. } => format!("Started {label} \u{B7} {title}"),
            CardKind::Asked { name, text, .. } => format!("Wrote to {name}: {text}"),
            CardKind::ReportedBack { .. } => "Reported back".into(),
            CardKind::Report { from, text, .. } => format!("{from}: {text}"),
            CardKind::Ended { from, text, how, .. } => format!("{how} \u{B7} {from}: {text}"),
            CardKind::Permission { thread_title, tool, answer, .. } => format!("{thread_title} asks: {tool}{}", answered(answer)),
            CardKind::Question { thread_title, question, answer, .. } => {
                format!("{thread_title} asks: {}{}", question.text, answered(answer))
            }
            CardKind::Answered { answers, .. } => answers
                .iter()
                .map(|one| {
                    let words = if one.is_skipped {
                        "Skipped".into()
                    } else if one.words.is_empty() {
                        "Answered (not shown)".into()
                    } else {
                        one.words.join(" \u{B7} ")
                    };
                    format!("{}: {words}", one.topic)
                })
                .collect::<Vec<_>>()
                .join("\n"),
            CardKind::Plan { items } => items.iter().map(|item| item.title.as_str()).collect::<Vec<_>>().join("\n"),
            CardKind::Artifact { artifact } => artifact.title.clone(),
        }
    }
}
