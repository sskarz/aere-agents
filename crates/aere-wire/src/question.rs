use std::fmt;

use serde::{Deserialize, Serialize};

use crate::AskedChange;

/// The answer that leaves a question open.
pub const SKIP: &str = "skip";
/// At most this many choices are shown.
pub const MAX_CHOICES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// An agent's own question to the person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// A short title ("Library"), if the agent gave one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub text: String,
    pub options: Vec<Choice>,
    /// Several choices may be picked.
    pub multi_select: bool,
    /// The person may write their own answer (always so when there are no choices).
    pub allows_other: bool,
    /// Typed into a field that hides it, and never shown in a card.
    pub is_secret: bool,
    /// What is typed goes to no agent: that machine writes it where the first line of `text` says, and wrote that line itself. Only then may
    /// an app show that line as the place: any other words here are the agent's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_stored: Option<bool>,
    /// Who really asks, when it isn't the agent itself: an MCP server. Its answers are never shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// What the person answered before they went back to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earlier_answer: Option<Vec<String>>,
    /// They answered or skipped this one before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_before: Option<bool>,
    /// Which of how many questions asked at once this is, from 0.
    pub position_index: i64,
    pub position_count: i64,
    /// A yes makes this change to the project. Its card shows all of it, and only [`crate::Request::Approve`] says yes: every other answer
    /// can only say no.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Box<AskedChange>>,
}

impl fmt::Debug for Question {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Question, {} options", self.options.len())
    }
}

impl Question {
    pub fn new(text: impl Into<String>, options: Vec<Choice>) -> Self {
        let mut options = options;
        options.truncate(MAX_CHOICES);
        Self {
            header: None,
            text: text.into(),
            multi_select: false,
            allows_other: options.is_empty(),
            options,
            is_secret: false,
            is_stored: None,
            source: None,
            earlier_answer: None,
            answered_before: None,
            position_index: 0,
            position_count: 1,
            change: None,
        }
    }

    /// What the person answers is never shown again.
    pub fn hides_answer(&self) -> bool {
        self.is_secret || self.source.is_some()
    }
}
