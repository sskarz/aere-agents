//! What an agent waits for from the person, and how the person answers.

use std::fmt;

use aere_wire::{Card, CardKind, Choice, Id, MAX_CHOICES, PLAN_KIND, Question};
use serde::{Deserialize, Serialize};

use crate::text::{readable, single_line};

const TOOL_CHARACTERS: usize = 200;
const LABEL_CHARACTERS: usize = 300;

/// A chat of the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Chat {
    Coordinator,
    Thread(Id),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Wants {
    /// To do something it may not do by itself.
    Permission {
        /// What exactly, all of it. What doesn't fit on a card as it is can only be allowed in the thread's own chat.
        tool: String,
        /// The kind of tool, or [`PLAN_KIND`]: from the protocol, not from the agent's words.
        kind: String,
        /// "Always allow in this project" would hold for it.
        offers_always: bool,
        /// Why it isn't offered, where it otherwise would be.
        no_always: Option<String>,
    },
    Question(Question),
}

/// Kinds that are allowed for good as a whole: all changes to the project's files, not this one.
const WHOLE_KINDS: [&str; 4] = ["read", "search", "edit", "memory"];

/// What a permission's words end with where a card doesn't say all there is to allow: it takes only a no.
pub const NOT_ALL: &str = " (not all of it: read it in the thread)";

impl Wants {
    /// The agent's words, as short as a card takes them, and whether that is all of what a permission is about.
    pub(crate) fn fitted(self) -> (Self, bool) {
        match self {
            Self::Permission {
                tool,
                kind,
                offers_always,
                no_always,
            } => {
                let line = single_line(&tool, TOOL_CHARACTERS);
                let kind = single_line(&kind, 40);
                let is_whole = !line.is_empty() && line == tool.trim() && kind != PLAN_KIND;
                let tool = if is_whole || kind == PLAN_KIND {
                    line
                } else {
                    // Its end, or a second line, could be the part that matters.
                    format!("{line}{NOT_ALL}")
                };
                // Such a yes isn't about what this card leaves out.
                let offers_always =
                    offers_always && (is_whole || WHOLE_KINDS.contains(&kind.as_str()));
                let no_always = no_always.map(|why| single_line(&why, 200));
                (
                    Self::Permission {
                        tool,
                        kind,
                        offers_always,
                        no_always,
                    },
                    is_whole,
                )
            }
            Self::Question(question) => {
                let options = question.options.into_iter().take(MAX_CHOICES);
                let options = options.map(|option| Choice {
                    label: single_line(&option.label, LABEL_CHARACTERS),
                    detail: option.detail.map(|detail| readable(&detail, 500)),
                });
                let question = Question {
                    header: question.header.map(|header| single_line(&header, 80)),
                    text: readable(&question.text, 2_000),
                    options: options.collect(),
                    source: question.source.map(|source| single_line(&source, 80)),
                    earlier_answer: None,
                    ..question
                };
                (Self::Question(question), true)
            }
        }
    }

    /// "Always" would hold for it. Never for a plan.
    pub(crate) fn can_be_allowed_for_good(&self) -> bool {
        matches!(self, Self::Permission { kind, offers_always: true, .. } if single_line(kind, 40) != PLAN_KIND)
    }
}

/// The words of a notification about it. It can stand on a locked screen: what exactly the agent wants to do isn't in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub line: String,
}

/// What the person pressed on a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press<'a> {
    AllowOnce,
    /// Always allow in this project.
    AllowHere,
    Deny,
    /// Which of the question's choices, from 0.
    Choices(&'a [usize]),
    Skip,
}

/// The person's answer, for the agent that asked.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    /// The agent's "allow once", never its "always".
    AllowOnce,
    /// The same, and the project's own rule is added. The agent isn't told of the rule, so taking it back works at once.
    AllowHere,
    Deny,
    Choices(Vec<usize>),
    /// In the person's own words.
    Words(String),
    /// The same, to a question that hides its answer. It is only in memory: never write it down, nor show it.
    Hidden(String),
    Skip,
}

/// An answer may be a password.
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AllowOnce => "AllowOnce",
            Self::AllowHere => "AllowHere",
            Self::Deny => "Deny",
            Self::Choices(_) => "Choices",
            Self::Words(_) => "Words",
            Self::Hidden(_) => "Hidden",
            Self::Skip => "Skip",
        })
    }
}

/// How a question or permission ended somewhere else than on its card.
#[derive(Clone, PartialEq, Eq)]
pub enum Settled {
    AllowedOnce,
    /// The agent's own "always".
    Allowed,
    Denied,
    /// The words are not kept when the question hides its answer.
    Answered(String),
    Skipped,
    /// Back to the question before.
    WentBack,
    /// The agent took it back, or its turn ended.
    TurnEnded,
    ThreadEnded,
}

/// Something that waits for the person.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Ask {
    pub chat: Chat,
    pub request: Id,
    /// The thread's, as it was when it asked.
    pub title: String,
    pub wants: Wants,
    /// It goes when the turn ends. Not so what an agent asked with Aere's `ask_person`, or doesn't wait for.
    pub holds_turn: bool,
    /// The card says all there is to allow.
    pub is_whole: bool,
    /// The agent asked for something that can be allowed for good.
    pub offers_always: bool,
    /// Its card in the coordinator's chat.
    pub card: Option<Id>,
    pub is_notified: bool,
}

impl Ask {
    pub fn question(&self) -> Option<&Question> {
        match &self.wants {
            Wants::Question(question) => Some(question),
            Wants::Permission { .. } => None,
        }
    }

    /// The answer isn't for anybody else's eyes, nor for the disk.
    pub fn hides_answer(&self) -> bool {
        self.question().is_some_and(Question::hides_answer)
    }

    /// Whether the person may write their own answer, in `place`. A secret is only typed into the field of its own chat, which
    /// hides it.
    pub fn takes_words(&self, place: Chat) -> bool {
        self.question().is_some_and(|question| {
            question.allows_other
                && (place == self.chat || place == Chat::Coordinator && !question.is_secret)
        })
    }

    /// `None`: what was pressed isn't on the card in `place`.
    pub fn reply(&self, place: Chat, press: Press<'_>) -> Option<Reply> {
        if place != self.chat && place != Chat::Coordinator {
            return None;
        }
        // Nothing is allowed that the card doesn't show: a plan it only names, or a command it cuts. Its own chat shows all of it.
        let shows_all = place == self.chat || self.is_whole;
        match (&self.wants, press) {
            (Wants::Permission { .. }, Press::Deny) => Some(Reply::Deny),
            (Wants::Permission { .. }, Press::AllowOnce) if shows_all => Some(Reply::AllowOnce),
            (Wants::Permission { kind, .. }, Press::AllowHere)
                if self.offers_always && (shows_all || WHOLE_KINDS.contains(&kind.as_str())) =>
            {
                Some(Reply::AllowHere)
            }
            (Wants::Question(_), Press::Skip) => Some(Reply::Skip),
            (Wants::Question(question), Press::Choices(picked)) => {
                let mut picked = picked.to_vec();
                picked.sort_unstable();
                picked.dedup();
                let fits = picked.last().is_some_and(|at| *at < question.options.len())
                    && (picked.len() == 1 || question.multi_select);
                fits.then_some(Reply::Choices(picked))
            }
            _ => None,
        }
    }

    /// The card, or `None` for the coordinator's own question: that stands in its chat already.
    pub fn as_card(&self, id: Id, answer: Option<String>) -> Option<Card> {
        let Chat::Thread(thread) = self.chat else {
            return None;
        };
        let (thread_title, request) = (self.title.clone(), self.request.to_string());
        let kind = match &self.wants {
            Wants::Permission {
                tool,
                kind,
                offers_always,
                no_always,
            } => CardKind::Permission {
                thread,
                thread_title,
                request,
                tool: tool.clone(),
                tool_kind: kind.clone(),
                offers_always: *offers_always,
                no_always: no_always.clone().filter(|_| answer.is_none()),
                answer,
            },
            Wants::Question(question) => CardKind::Question {
                thread,
                thread_title,
                request,
                question: question.clone(),
                answer,
            },
        };
        Some(Card { id, kind })
    }

    /// What the card says after `reply`.
    pub fn said(&self, reply: &Reply) -> String {
        match reply {
            Reply::AllowOnce => "Allowed once".into(),
            Reply::AllowHere => "Always allowed in this project".into(),
            Reply::Deny => "Denied".into(),
            Reply::Skip => "Skipped".into(),
            Reply::Words(words) => self.answered(words),
            Reply::Hidden(_) => self.answered(""),
            Reply::Choices(picked) => self.answered(&labels(self.question(), picked)),
        }
    }

    pub fn ended(&self, how: &Settled) -> String {
        match how {
            Settled::AllowedOnce => "Allowed once".into(),
            Settled::Allowed => "Allowed".into(),
            Settled::Denied => "Denied".into(),
            Settled::Answered(words) => self.answered(words),
            Settled::Skipped => "Skipped".into(),
            Settled::WentBack => "Went back a question".into(),
            Settled::TurnEnded => "No longer asked (its turn ended)".into(),
            Settled::ThreadEnded => "No longer asked (the thread ended)".into(),
        }
    }

    fn answered(&self, words: &str) -> String {
        let words = single_line(words, 80);
        if self.hides_answer() || words.is_empty() {
            "Answered".into()
        } else {
            format!("Answered: {words}")
        }
    }
}

/// As the card showed them.
fn labels(question: Option<&Question>, picked: &[usize]) -> String {
    let options = question.map_or(&[][..], |question| &question.options);
    let labels: Vec<String> = picked
        .iter()
        .filter_map(|at| options.get(*at))
        .map(|option| single_line(&option.label, LABEL_CHARACTERS))
        .collect();
    labels.join(", ")
}

/// The person's answer to a question asked with `ask_person`, as the message its agent gets next. It comes from
/// [`crate::ANSWER_SOURCE`]: the labels are the agent's own words, so it is neither written as the person's message nor counted as
/// one, and it doesn't repeat the question. It may hold a secret, when the question hides its answer: then it belongs in no chat, log or
/// file. `None`: not an answer to a question.
pub fn ask_person_answer(question: &Question, reply: &Reply) -> Option<String> {
    match reply {
        Reply::Choices(picked) => Some(format!("They picked: {}", labels(Some(question), picked))),
        Reply::Words(words) | Reply::Hidden(words) => {
            Some(format!("They answered in their own words: {words}"))
        }
        Reply::Skip => Some("They skipped the question without answering.".into()),
        Reply::AllowOnce | Reply::AllowHere | Reply::Deny => None,
    }
}
