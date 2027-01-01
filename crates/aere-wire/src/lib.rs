//! What Aere's engine and its apps say to each other: the language the iPhone app and the Mac browser speak today
//! (`RemoteWire` in sskarz/aere-browser), version 2.
//!
//! One JSON object per line, both ways. First the greeting ([`Greeting`]), then [`Request`] lines from the app and
//! [`Numbered`] lines from the engine. A line that one side doesn't know is skipped, never an error: a newer Aere may say
//! more. So a field or a case may be added here, but what is there never changes its name or meaning. A new field goes inside its
//! case (`{"ping":{"at":1}}`): a line with something beside the case is not read here.
//!
//! The lines in `recorded/` were written by today's Swift code. The tests here read and write those of this crate; the others are
//! `aere-secure`'s.
//!
//! What an entry, a tool, a question, a card, a request, an event or a greeting says is not in its `{:?}`, only what it is: an answer
//! may be a password, and a key is one. The lists (projects, notes, options, settings) do print their words. Log none of them.
//!
//! # What the host has to do with a line from another machine
//!
//! - Read one line at a time per device, with [`read_from_stranger`] until the person has allowed it: a line can take many times
//!   its length in memory.
//! - Refuse a request that isn't [`Request::is_within_limits`], with an answer; do a [`Request::press`] once ([`Presses`]).
//! - A stream of bytes ([`Desk`]) is a terminal or the screen here: ask at every message whether the person at this machine allows that
//!   device that kind ([`Grants`]).
//! - A phone may do less: [`phone_may_answer`], [`phone_may_pick`], [`phone_may_press`], no ports, a project only in a folder it was
//!   offered.
//! - Names and addresses a machine says of itself, and all that agents ask, may hold hidden or turned characters: clean them
//!   before a person sees them.
//! - Send only chats that are [`Chat::fitted`]: anything longer than [`MAX_LINE_BYTES`] is lost there.

mod bytes;
mod card;
mod change;
mod chat;
mod direct;
mod grants;
mod greeting;
mod hands;
mod host;
mod id;
mod media;
mod phone;
mod plugins;
mod project;
mod project_setup;
mod question;
mod request;
mod screen;
mod settings;
mod sign_in;
mod stream;
mod terminal;
mod transcript;
mod work;

pub use bytes::{BytesKind, BytesMessage, BytesProblem, Desk, Heard};
pub use card::{
    AnsweredTopic, ArtifactCard, Card, CardKind, PLAN_KIND, PlanStep, START_ALL, UNDO, start,
};
pub use change::{
    AskedChange, AskedInstructions, AskedModel, AskedSkill, AskedTool, MAX_KEY_CHARACTERS,
};
pub use chat::{
    Activity, Ask, AskOption, Chat, ChatChange, ChatMachine, ChatState, Entry, FileChange, Held,
    Mark, Step, Tool,
};
pub use direct::{About, DirectWord, MAX_ADDRESSES, Nearby, PORTS, Route};
pub use grants::{GrantAsk, GrantState, Grants, ScreenGrant};
pub use greeting::{DeviceKind, Greeting, Refusal};
pub use hands::{
    ControlState, Hand, HandAct, HandsBudget, HandsHeld, HandsRule, HandsSender, ScreenButton,
    ScreenClip, ScreenModifiers, ScreenPoint,
};
pub use host::{Ending, Event, Numbered};
pub use id::{Bytes, Id};
pub use media::{
    Artifact, ArtifactAsk, ArtifactAskPart, ArtifactEdit, ArtifactItem, ArtifactPart,
    ArtifactState, ArtifactVersion, DesignChange, DesignComment, DesignEdit, DesignPart, FilePart,
    FileState, Media, MediaAsk, MediaAskPart, MediaName, MediaPart, MediaPress, MediaSize,
    MediaState, SENT_SCHEME,
};
pub use phone::{ONLY_ON_THE_HOST, phone_may_answer, phone_may_pick, phone_may_press};
pub use plugins::{
    KitDrawing, KitGroup, KitPicture, PluginChange, PluginItem, Plugins, Removal, SmallPicture,
};
pub use project::{
    Agent, AgentCommand, AgentCommands, Alert, AlertKey, AlertOffer, CHANGED_MEANWHILE, DayTokens,
    Folder, Folders, Limits, Merge, Meter, ModelPay, ModelTokens, Note, NoteChange, NoteGroup,
    Notes, OptionChoice, Options, PickOption, Project, Projects, Thread, Tokens, Usage,
};
pub use project_setup::{
    AgentChange, AgentItem, AllowedRule, FolderChange, PartChange, ProjectFolder, ProjectPart,
    ProjectSettings,
};
pub use question::{Choice, MAX_CHOICES, Question, SKIP};
pub use request::{
    ChatEdit, ChatSetup, LINE_WINDOW, MAX_PIECE_BYTES, MAX_STREAMS, NextAgent, PortMessage,
    PortProblem, ProjectChange, QueueEdit, Request, STREAM_WINDOW, may_open,
};
pub use screen::{
    DisplayInfo, MAX_DISPLAYS, MAX_SIDE, MIN_SIDE, Picture, PictureReader, ScreenAway,
    ScreenOpening, ScreenPace, ScreenSightState, ScreenSize, ScreenWord,
};
pub use settings::{
    AgentSetting, AgentSettings, KeyAnswer, KeyChange, KeyService, Keys, OwnKey, SettingChange,
};
pub use sign_in::{SignIn, SignInAsk, SignInChoice, SignInOffer, SignInPage, SignInStep};
pub use stream::{Presses, Stream};
pub use terminal::{Terminal, TerminalModes, TerminalOpening, TerminalSize, TerminalWord};
pub use work::{WorkHere, WorkOpening, WorkRule};

use std::fmt;

use serde::{Serialize, de::DeserializeOwned};
use unicode_segmentation::UnicodeSegmentation;

/// Both sides send theirs; the lower one is spoken.
pub const VERSION: i64 = 2;
pub const OLDEST_VERSION: i64 = 1;

/// The longest line either side reads.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// The same from a machine that nobody has allowed yet.
pub const MAX_STRANGER_BYTES: usize = 64 * 1024;
/// What one chat's lines are fitted under, so a line never comes near [`MAX_LINE_BYTES`].
pub const MAX_CHAT_BYTES: usize = 3 * 1024 * 1024;
/// The same for a phone, which asks for the end of a chat only: for each [`ENDING_ENTRIES`] it asks for.
pub const MAX_ENDING_BYTES: usize = 400 * 1024;
pub const ENDING_ENTRIES: usize = 40;
/// The newest entries of a chat that travel.
pub const MAX_ENTRIES: usize = 200;
/// The newest steps of one activity that travel.
pub const MAX_TOOLS: usize = 200;
/// Of a [`Request`]'s id.
pub const MAX_ID_CHARACTERS: usize = 100;
pub const MAX_TOOL_CHARACTERS: usize = 4_000;
pub const MAX_TEXT_CHARACTERS: usize = 60_000;
/// Above this (as it is on the line, where a quote takes two bytes) what an agent asks isn't sent whole, so it can't be answered from another machine.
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
    read_within(line, MAX_LINE_BYTES)
}

/// [`read`] for a [`Greeting`] or [`DirectWord`] from a machine that nobody has allowed yet.
pub fn read_from_stranger<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    read_within(line, MAX_STRANGER_BYTES)
}

fn read_within<T: DeserializeOwned>(line: &[u8], limit: usize) -> Option<T> {
    if line.len() > limit {
        None
    } else {
        serde_json::from_slice(line).ok()
    }
}

/// What may be written to a log of something people or agents said: which case it is, and its id.
pub(crate) fn only_its_name(value: &impl Serialize, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let value = serde_json::to_value(value).unwrap_or_default();
    let Some((name, inside)) = value.as_object().and_then(|value| value.iter().next()) else {
        return f.write_str("?");
    };
    match inside.get("id").and_then(|id| id.as_str()) {
        Some(id) => write!(f, "{name} {}", prefix(id, MAX_ID_CHARACTERS).escape_debug()),
        None => f.write_str(name),
    }
}

/// At most `limit` characters of `text`, as people count them, saying that it was cut.
pub fn clipped(text: &str, limit: usize) -> String {
    // A character has at least one byte.
    if text.len() <= limit {
        return text.to_owned();
    }
    match prefix(text, limit) {
        kept if kept.len() < text.len() => {
            format!("{kept}\n\u{2026} (cut here, the rest is on that Mac)")
        }
        _ => text.to_owned(),
    }
}

/// The first `limit` characters of `text`. One character can go on for megabytes (a letter with a million accents), so there is a
/// limit on the bytes too, one that no real text comes to.
pub(crate) fn prefix(text: &str, limit: usize) -> &str {
    let most = limit.saturating_mul(12).saturating_add(256);
    let mut characters = text.grapheme_indices(true).enumerate();
    match characters.find(|(count, (start, one))| *count == limit || start + one.len() > most) {
        Some((_, (end, _))) => &text[..end],
        None => text,
    }
}

/// What a message says that has only files. The person didn't write it.
pub fn files_only(count: usize) -> &'static str {
    if count == 1 {
        "Take a look at this file."
    } else {
        "Take a look at these files."
    }
}
