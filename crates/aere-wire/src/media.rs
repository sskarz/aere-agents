use serde::{Deserialize, Serialize};

use crate::{Bytes, Id};

/// Before the id of a file that went with the person's message, in [`MediaName::target`].
pub const SENT_SCHEME: &str = "aere-file:";

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MediaName {
    /// What to ask for it by. For what the host keeps itself no path, only a name.
    pub target: String,
    pub words: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaPress {
    /// The person pressed one that waited. For a video or sound: play it.
    Show,
    /// Look once more: it couldn't be reached.
    Again,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaSize {
    /// A still picture, large enough for a phone's page.
    Small,
    /// The file.
    Whole,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAskPart {
    pub of: MediaSize,
    /// The first byte that is wanted.
    pub from: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAsk {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press: Option<MediaPress>,
    /// `None`: only what it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<MediaAskPart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaState {
    /// The host has it, and gives it.
    Here,
    /// A video or sound on the web. Its `address` only after a press.
    Web,
    /// A press shows it.
    Asks,
    /// Nothing to show: a press opens its address.
    Link,
    /// It couldn't be reached, or took too long: a press tries again.
    Offline,
    /// There is no such thing, or it is broken.
    Missing,
    /// Only to be seen at that machine.
    There,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPart {
    pub from: i64,
    /// Of the whole of it.
    pub total: i64,
    /// Another one when the file is another by now: what came before doesn't belong to this.
    pub mark: String,
    /// "jpeg", "mp4", "mp3" (Swift's `AgentMediaType`).
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Bytes,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Media {
    pub state: MediaState,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Its own size, upright. `None`: a sound, or a video no picture can be made of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    /// The file's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<i64>,
    /// Which version of the file it is: another one is another picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<String>,
    /// It has more than one frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moves: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<MediaPart>,
}

impl Media {
    pub fn new(state: MediaState) -> Self {
        Self {
            state,
            kind: None,
            width: None,
            height: None,
            bytes: None,
            mark: None,
            moves: None,
            address: None,
            part: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactAskPart {
    pub version: i64,
    /// As its page names it, or one of Aere's own.
    pub file: String,
    /// The first byte that is wanted.
    pub from: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactAsk {
    pub artifact: Id,
    /// `None`: what it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<ArtifactAskPart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ArtifactState {
    Here,
    /// The person deleted it. It may come back: there is an Undo.
    Gone,
    /// This chat names no such artifact, or it has no such file.
    Missing,
    /// The chat is only being opened there: ask again.
    Later,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactPart {
    pub from: i64,
    /// Of the whole file.
    pub total: i64,
    /// "text/html"
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Bytes,
}

/// Something an agent made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub state: ArtifactState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// "page", "doc", "diagram" or "image".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The newest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// The file that shows it: its own page, or the one Aere writes for the other kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// The agent's own file ("doc.md").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// That one is all there is to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_alone: Option<bool>,
    /// A small one of it, once the host has drawn it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<Bytes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<ArtifactPart>,
    /// Those that are kept, the newest first. Only where [`crate::Projects::lists_artifacts`] is said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<ArtifactVersion>>,
}

impl Artifact {
    pub fn new(state: ArtifactState) -> Self {
        Self {
            state,
            title: None,
            kind: None,
            version: None,
            view: None,
            file: None,
            is_alone: None,
            picture: None,
            part: None,
            versions: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtifactVersion {
    pub version: i64,
    /// "t3", "coordinator", "chat" or "you".
    pub by: String,
    /// What is new in it. Empty: the agent didn't say.
    pub note: String,
    /// In seconds since 1970.
    pub made: f64,
    /// As in [`Artifact`].
    pub view: String,
    pub file: String,
}

/// One of a list ([`crate::Event::Artifacts`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtifactItem {
    pub id: Id,
    /// "a4" is 4.
    pub number: i64,
    pub title: String,
    /// "page", "doc", "diagram" or "image".
    pub kind: String,
    /// The newest.
    pub version: i64,
    /// "t3", "coordinator" or "chat", also one that was deleted since.
    pub by: String,
    /// The chat that made it. It may not be there any more.
    pub chat: Id,
    /// In seconds since 1970.
    pub changed: f64,
    /// Another one whenever its small picture is. 0: there is none yet.
    pub picture: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ArtifactEdit {
    Rename {
        #[serde(rename = "_0")]
        title: String,
    },
    /// For good, with its versions.
    Delete {},
    /// Copied forward as a new version.
    MakeLatest { version: i64 },
    /// Another one with its newest version, known by this id: asked twice, there is still one. The app offers it only where a project
    /// can be set up from it, which no machine of this engine's says.
    Duplicate {
        #[serde(rename = "as")]
        id: Id,
    },
}

/// A part of a file for the person's next message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePart {
    /// Made by the phone. Later it is the file's in the chat ([`SENT_SCHEME`]).
    pub file: Id,
    pub name: String,
    /// Of the whole of it.
    pub total: i64,
    pub from: i64,
    /// At most [`crate::MAX_PART_BYTES`].
    pub data: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    /// So much of it is there: the next part starts here.
    pub have: i64,
    /// Why it isn't taken, in plain words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}
