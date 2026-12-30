use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Id, MediaName, Question};

/// How far a device is with a chat: all up to `revision` of that stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub stream: String,
    pub revision: i64,
}

/// One line of an agent's own list of what it has to do.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    /// `None`: not begun, or something newer than this Aere knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Step {:?}", self.state)
    }
}

impl Step {
    pub const NOW: &str = "now";
    pub const DONE: &str = "done";
}

/// Another machine of the person's that a chat's agent works on. `kind`: "macMini", "laptop" and so on, for its picture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMachine {
    /// For [`crate::Request::StopWork`].
    pub id: Id,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A message of the person's that the engine still holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    /// Of the messages in this chat.
    pub id: i64,
    /// Files, something of a page or the end of its text, which only the host has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    /// The files that go with it: a phone knows its own by them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<Id>>,
}

/// What stands around a chat's entries.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatState {
    pub title: String,
    pub agent: String,
    pub agent_name: String,
    pub is_coordinator: bool,
    /// "ready", "working", "needsYou", "waiting", "resting", "starting", "failed".
    pub status: String,
    /// "Working · 6 min", in the host's words.
    pub line: String,
    /// Seconds the running turn has taken when this was sent (each machine has its own clock). `None`: none runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_seconds: Option<f64>,
    /// Another number for every turn, so its clock is only set again for a new one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<i64>,
    /// Messages of the person's that wait for the agent, oldest first.
    pub waiting: Vec<String>,
    /// For each of `waiting`: how it can be sent now, changed or taken away. `None` in it: it can't, the agent has it already.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<Vec<Option<Held>>>,
    /// The question on screen; `asks_more` more come after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
    pub asks_more: i64,
    /// Why nothing can be sent to it now ("This project is archived."). `None`: it takes messages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
    /// A turn ended and the person hasn't looked at it since, on any device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_unseen: Option<bool>,
    /// The last turn did what it was asked: not stopped, nor ended by a problem.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub went_well: Option<bool>,
    /// The folder its agent works in, "~/code/app". `None`: none of the person's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// It works in a copy of its own of that folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_own_copy: Option<bool>,
    /// The chat outside projects that this one went on from, with another agent, as long as it is there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earlier: Option<Id>,
    /// `None`: it made none this turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Step>>,
    /// The person's other machines its agent may work on now. `None`: none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<ChatMachine>>,
}

impl fmt::Debug for ChatState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ChatState {}, {} waiting, {} asked",
            self.status,
            self.waiting.len(),
            usize::from(self.ask.is_some())
        )
    }
}

/// All of a chat (its newest entries).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: Id,
    /// [`Id::NO_PROJECT`] for one outside projects.
    pub project: Id,
    /// Which run of revisions `revision` belongs to ([`crate::Stream`]).
    pub stream: String,
    /// What the next change builds on.
    pub revision: i64,
    pub state: ChatState,
    pub entries: Vec<Entry>,
    /// Earlier entries stayed on the host.
    pub is_cut: bool,
    /// This many more are to be had there: only the end was asked for ([`crate::Request::Watch`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<i64>,
    /// (To a phone) How large its pictures are, width and height by target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sizes: Option<BTreeMap<String, Vec<f64>>>,
}

impl Chat {
    pub fn mark(&self) -> Mark {
        Mark {
            stream: self.stream.clone(),
            revision: self.revision,
        }
    }
}

/// From `revision - 1` to `revision`. See [`Chat::change`] and [`Chat::apply`].
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatChange {
    pub chat: Id,
    pub revision: i64,
    /// `None`: unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ChatState>,
    /// This many entries went from the front.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<i64>,
    /// Then the entries from here on are `entries`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<Vec<Entry>>,
    /// Or only the last entry's text grew by this (an answer coming in).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grew: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_cut: Option<bool>,
}

impl fmt::Debug for ChatChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ChatChange {} of {}, dropped {:?}, from {:?}, {:?}",
            self.revision, self.chat, self.dropped, self.from, self.entries
        )
    }
}

impl ChatChange {
    pub fn new(chat: Id, revision: i64) -> Self {
        Self {
            chat,
            revision,
            state: None,
            dropped: None,
            from: None,
            entries: None,
            grew: None,
            is_cut: None,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// "user", "agent", "activity", "notice", "card".
    pub kind: String,
    pub id: i64,
    pub text: String,
    /// Who sent a "user" entry that isn't the person ("the coordinator").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Of a note to a coordinator while other threads still work: what it writes after it is folded into the note's line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folds_answer: Option<bool>,
    /// The chips that went with a message ("This tab").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Names of the files that went with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    /// Those of them a phone can show, by the same names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<MediaName>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_problem: Option<bool>,
    /// Its questions are on the card: the transcript leaves it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on_card: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
    /// A [`crate::Card`] as JSON; `text` says the same in words for an app that can't draw it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Entry {} {}, {} bytes",
            self.id,
            self.kind,
            self.text.len()
        )
    }
}

impl Entry {
    /// `from` of notes to a coordinator about its threads, and of what the person picked on a question card, as the agent gets
    /// them: not for people to read.
    pub const THREAD_UPDATES: &str = "Aere \u{00B7} thread updates";
    pub const CARD_ANSWERS: &str = "Aere \u{00B7} answers on the question card";

    pub fn new(id: i64, kind: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id,
            kind: kind.into(),
            text: text.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub tools: Vec<Tool>,
    pub dropped: i64,
    pub thought: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought_seconds: Option<i64>,
    pub is_running: bool,
}

impl fmt::Debug for Activity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Activity {:?}", self.tools)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    pub new: String,
    /// `new` is a patch, with a sign before each line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_patch: Option<bool>,
}

impl fmt::Debug for FileChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileChange")
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub id: String,
    pub title: String,
    /// What the host calls it, where it knows better than the title: "Discord: send message".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    pub kind: String,
    /// "pending", "inProgress", "completed", "failed". Not ACP's spelling: the iPhone looks for "inProgress".
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<FileChange>>,
    /// Only on what is asked: the input as JSON where `detail` hasn't all of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// Only on what is asked: part of what it would do is not in here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_cut: Option<bool>,
    /// The plan it asks to approve (Markdown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The pictures, videos and sounds it came back with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<MediaName>>,
}

impl fmt::Debug for Tool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tool {} {}", self.kind, self.status)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    pub id: String,
    pub name: String,
    /// ACP's: "allow_once", "allow_always", "reject_once", "reject_always".
    pub kind: String,
}

/// A question that waits on the person: a permission, or the agent's own question.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub id: String,
    pub tool: Tool,
    pub options: Vec<AskOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<Question>,
    /// Questions asked together share it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
    /// `Some(false)`: the agent works on while it waits, so nothing says "waiting for you".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holds_turn: Option<bool>,
    /// The agent's own reviewer refused it, and the person may allow it once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_held: Option<bool>,
}

impl fmt::Debug for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ask {:?}, {} options", self.tool, self.options.len())
    }
}
