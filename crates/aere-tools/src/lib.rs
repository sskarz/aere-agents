//! What an agent can call in Aere: the names, inputs and words of its tools, and nothing that does what was asked.
//!
//! - [`Seat`] says which chat it is. [`Seat::tools`] is its list, [`Seat::instructions`] what its agent is told.
//! - [`read`] turns a call into a [`Call`] with every limit checked, or into a [`Refusal`] the agent can act on.
//! - [`answer`] has the words of every answer. [`Answer`] is written as the result of an MCP call.
//! - [`skill`] has the texts of the skills that go with the tools.
//!
//! The words are those of the Mac app (`Agents/Projects/ProjectMCPTools.swift` and its neighbours in sskarz/aere-browser);
//! the lists in `recorded/tools` were written by it, and the tests hold ours to the same bytes.
//!
//! # What the engine has to do
//!
//! - Give a connection the list of the seat it got first, and [`read`] each call against the seat as it is now.
//! - Check what only it knows: whether the thread is there, how many run, how often this chat wrote, whether a path is
//!   inside the chat's folders. A [`Call`] has none of that.
//! - Hand in the time ("5m ago" is made from seconds), and a new [`Nonce`] from real chance for each answer: it is what
//!   keeps a text from closing its own fence.
//! - Send a message to an agent as [`answer::Sender::deliver`] writes it, whoever it is from. The skill tells agents that a
//!   message without a line of Aere's is the person's own.
//! - Log a [`Call`], an [`Answer`] or a [`Refusal`] with `{:?}` only: that has no words of the person's or an agent's. The
//!   other types with words in them have no `Debug`.
//! - Find another project by the name an answer gave: there a double quotation mark is written `'`, and in a message a
//!   name longer than 60 characters ends in "…".
//! - Know a note by its name without its case: `Release.md` and `release.md` are one file on most Macs and on Windows.

pub mod answer;
mod call;
mod seat;
pub mod skill;
mod text;
mod tool;

pub use answer::{Answer, Nonce};
pub use call::{
    ArtifactId, BasedOn, Call, ChatAddress, Command, Content, Edit, Forward, MemoryFile, Models,
    PersonQuestion, Planned, ResolveComments, Setup, Start, ThreadId, To, Workplace, read,
    setup_fields,
};
pub use seat::{Place, Role, Seat, Sharer};
pub use text::{Words, hides_text};
pub use tool::{Name, Tool};

use std::fmt;

/// Why a call wasn't done, in words the agent can act on.
#[derive(Clone, Eq, PartialEq)]
pub struct Refusal(pub String);

/// Not what it says: it can name the person's projects and files.
impl fmt::Debug for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "refusal of {} bytes", self.0.len())
    }
}

impl Refusal {
    pub(crate) fn new(words: impl Into<String>) -> Self {
        Self(words.into())
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// The agents a thread can run.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
    Copilot,
    OpenCode,
    /// One that the person added themselves. No call names it.
    Other,
}

impl Agent {
    pub const ALL: [Self; 5] = [
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Copilot,
        Self::OpenCode,
    ];

    /// As a call names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Copilot => "copilot",
            Self::OpenCode => "opencode",
            Self::Other => "other",
        }
    }

    /// As people know it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Copilot => "GitHub Copilot",
            Self::OpenCode => "OpenCode",
            Self::Other => "Another agent",
        }
    }

    /// By its name or one that agents use for it.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "claude" | "claudecode" | "claude-code" | "cc" => Self::Claude,
            "codex" => Self::Codex,
            "antigravity" | "agy" | "gemini" => Self::Antigravity,
            "copilot" | "github-copilot" => Self::Copilot,
            "opencode" | "open-code" => Self::OpenCode,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ArtifactKind {
    Page,
    /// HTML frames on a canvas.
    Design,
    /// The same, one after another.
    Slides,
    Doc,
    Diagram,
    Image,
    Video,
}

impl ArtifactKind {
    pub const ALL: [Self; 7] = [
        Self::Page,
        Self::Design,
        Self::Slides,
        Self::Doc,
        Self::Diagram,
        Self::Image,
        Self::Video,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Design => "design",
            Self::Slides => "slides",
            Self::Doc => "doc",
            Self::Diagram => "diagram",
            Self::Image => "image",
            Self::Video => "video",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(name))
    }
}

/// Every limit an agent meets. "Characters" are counted as people count them, unless it says otherwise.
pub mod limits {
    pub const THREAD_TITLE: usize = 60;
    /// `notify_person`'s body and optional title.
    pub const NOTIFY_MESSAGE: usize = 500;
    pub const NOTIFY_TITLE: usize = 100;
    /// Why a save intentionally skipped a project spec's missing items.
    pub const SPEC_REASON: usize = 100;
    /// A message, a question to the coordinator, a report or a thread's task.
    pub const MESSAGE: usize = 8_000;
    /// Messages one agent sends to the same other one in a minute.
    pub const MESSAGES_A_MINUTE: usize = 3;
    pub const REPORTS_A_MINUTE: usize = 3;
    /// The same between two projects, or a project and a chat outside projects, both ways together.
    pub const ACROSS: usize = 20;
    /// And between one of those and all others.
    pub const ACROSS_IN_ALL: usize = 60;
    /// Messages of one sender that wait for one chat.
    pub const QUEUED: usize = 5;
    /// Threads in one plan: the person reads through it.
    pub const PLANNED_THREADS: usize = 40;
    /// Unicode scalars, all three: the person reads what a new tool runs and all of a new skill.
    pub const TOOL_TARGET: usize = 1_000;
    pub const SKILL_SUMMARY: usize = 500;
    pub const SKILL_TEXT: usize = 8_000;
    /// Unicode scalars: the plan's card shows the whole task.
    pub const PLANNED_TASK: usize = 1_000;
    pub const PLANNED_TITLE: usize = 80;
    /// Reports shown by one call.
    pub const REPORTS: usize = 100;

    /// Questions of one chat that wait for the person.
    pub const QUESTIONS: usize = 3;
    pub const QUESTION: usize = 1_000;
    pub const QUESTION_HEADER: usize = 40;
    pub const CHOICES: usize = 6;
    pub const CHOICE: usize = 120;

    /// Entries of one `read_thread`.
    pub const READ_ENTRIES: usize = 40;
    /// One entry of `read_thread`, or one message of `earlier_chat`.
    pub const READ_ENTRY: usize = 1_500;
    /// All of one `read_thread` or `earlier_chat`.
    pub const READ: usize = 12_000;
    /// All of one `read_reports`.
    pub const READ_REPORTS: usize = 24_000;
    pub const EARLIER_MESSAGES: usize = 30;
    pub const EARLIER_HITS: usize = 12;

    pub const ARTIFACT_TITLE: usize = 80;
    pub const ARTIFACT_SUMMARY: usize = 200;
    pub const ARTIFACT_NOTE: usize = 140;
    /// Bytes of its text, or of all the texts of one `edit_artifact`.
    pub const ARTIFACT_CONTENT: usize = 2_000_000;
    pub const EDITS: usize = 50;
    pub const LISTED_ARTIFACTS: usize = 50;
    /// The text of one `read_artifact` (aere-artifacts cuts it), or one whole message of `earlier_chat`.
    pub const READ_ARTIFACT: usize = 60_000;

    /// A note's file name.
    pub const NOTE_NAME: usize = 64;
    /// Bytes of one memory call's text. What a note or the index may have is less, and `aere-notes` holds them to it.
    pub const NOTE_TEXT: usize = 100_000;
    /// What the memory's index may have: lines, and bytes.
    pub const INDEX_LINES: usize = 200;
    pub const INDEX: usize = 25_000;
    /// Bytes of the longest note that `view /memories` shows whole outside projects, and of all of those together.
    pub const SHORT_NOTE: usize = 1_024;
    pub const SHORT_NOTES: usize = 6_144;

    /// Words to look for.
    pub const QUERY: usize = 500;
    /// Bytes of a file's or folder's path.
    pub const PATH: usize = 4_096;
    /// A path in the middle of a sentence.
    pub(crate) const SHOWN_PATH: usize = 500;
    /// A project's name.
    pub const PROJECT: usize = 200;
    pub const LISTED_PROJECTS: usize = 40;
    /// What a refusal says back of a call.
    pub(crate) const ECHO: usize = 80;
}
