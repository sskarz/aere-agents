//! What Aere's engine and its apps say to each other: the language the iPhone app and the Mac browser speak today
//! (`RemoteWire` in sskarz/aere-browser), version 2.
//!
//! One JSON object per line, both ways. First the greeting ([`Greeting`]), then [`Request`] lines from the app and
//! [`Numbered`] lines from the engine. A line that one side doesn't know is skipped, never an error: a newer Aere may say
//! more. So a field or a case may be added here, but what is there never changes its name or meaning.
//!
//! The lines in `recorded/` were written by today's Swift code, and the tests read and write every one of them.

mod card;
mod chat;
mod direct;
mod greeting;
mod host;
mod id;
mod media;
mod phone;
mod project;
mod question;
mod request;
mod stream;
mod transcript;

pub use card::{AnsweredTopic, ArtifactCard, Card, CardKind, PLAN_KIND, PlanStep, START_ALL, start};
pub use chat::{Activity, Ask, AskOption, Chat, ChatChange, ChatState, Entry, FileChange, Held, Mark, Step, Tool};
pub use direct::{About, DirectWord, MAX_ADDRESSES, Nearby, PORTS, Route};
pub use greeting::{DeviceKind, Greeting, Refusal};
pub use host::{Ending, Event, Numbered};
pub use id::{Bytes, Id};
pub use media::{
    Artifact, ArtifactAsk, ArtifactAskPart, ArtifactPart, ArtifactState, FilePart, FileState, Media, MediaAsk, MediaAskPart,
    MediaName, MediaPart, MediaPress, MediaSize, MediaState, SENT_SCHEME,
};
pub use phone::{ONLY_ON_THE_HOST, phone_may_answer, phone_may_pick, phone_may_press};
pub use project::{
    Agent, AgentCommand, AgentCommands, Alert, AlertKey, AlertOffer, CHANGED_MEANWHILE, Folder, Folders, Limits, Merge, Meter,
    Note, NoteChange, NoteGroup, Notes, OptionChoice, Options, PickOption, Project, ProjectSettings, Projects, Thread, Usage,
};
pub use question::{Choice, MAX_CHOICES, Question, SKIP};
pub use request::{ChatEdit, ChatSetup, PortMessage, PortProblem, ProjectChange, QueueEdit, Request};
pub use stream::{Presses, Stream};

use serde::{Serialize, de::DeserializeOwned};
use unicode_segmentation::UnicodeSegmentation;

/// Both sides send theirs; the lower one is spoken.
pub const VERSION: i64 = 2;
pub const OLDEST_VERSION: i64 = 1;

/// The longest line either side reads.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// What one chat's lines are fitted under, so a line never comes near [`MAX_LINE_BYTES`].
pub const MAX_CHAT_BYTES: usize = 3 * 1024 * 1024;
/// The same for a phone, which asks for the end of a chat only: for each [`ENDING_ENTRIES`] it asks for.
pub const MAX_ENDING_BYTES: usize = 400 * 1024;
pub const ENDING_ENTRIES: usize = 40;
/// The newest entries of a chat that travel.
pub const MAX_ENTRIES: usize = 200;
pub const MAX_TOOL_CHARACTERS: usize = 4_000;
pub const MAX_TEXT_CHARACTERS: usize = 60_000;
/// Above this what an agent asks isn't sent whole, so it can't be answered from another machine.
pub const MAX_ASK_BYTES: usize = 1_000_000;
/// What the person may send in one message.
pub const MAX_MESSAGE_CHARACTERS: usize = 100_000;
/// Of one part of a file, before it is written as text for the line.
pub const MAX_PART_BYTES: usize = 256 * 1024;
/// Bigger files stay on their machine.
pub const MAX_FILE_BYTES: usize = 200 * 1024 * 1024;
/// The pictures, videos and sounds of one step or message that travel by name.
pub const MAX_MEDIA: usize = 40;
/// An address longer than this isn't asked for (a `data:` one has the picture in it).
pub const MAX_TARGET_BYTES: usize = 256 * 1024;
/// Files that go with one message.
pub const MAX_SENT_FILES: usize = 10;
pub const MAX_SENT_FILE_BYTES: usize = 50 * 1024 * 1024;

/// `value` as one line, without its newline.
pub fn line(value: &impl Serialize) -> Vec<u8> {
    // Nothing in this crate can fail to be written: every key is text.
    serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec())
}

/// `None` for a line that this version doesn't know, or one that is too long.
pub fn read<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    serde_json::from_slice(line).ok()
}

/// At most `limit` characters of `text`, as people count them, saying that it was cut.
pub fn clipped(text: &str, limit: usize) -> String {
    // A character has at least one byte.
    if text.len() <= limit {
        return text.to_owned();
    }
    match text.grapheme_indices(true).nth(limit) {
        Some((end, _)) => format!("{}\n\u{2026} (cut here, the rest is on that Mac)", &text[..end]),
        None => text.to_owned(),
    }
}

/// The first `limit` characters of `text`.
pub(crate) fn prefix(text: &str, limit: usize) -> &str {
    match text.grapheme_indices(true).nth(limit) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// What a message says that has only files. The person didn't write it.
pub fn files_only(count: usize) -> &'static str {
    if count == 1 { "Take a look at this file." } else { "Take a look at these files." }
}
