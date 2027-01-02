use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Bytes, Id, MAX_ID_CHARACTERS, MAX_MESSAGE_CHARACTERS};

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
    /// "page", "design", "slides", "doc", "diagram", "image" or "video".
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
    /// Of what is in the newest version, or with a part, in the one it is of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
    /// (A design or a document) The change of a phone's that made the newest version what it is, and nothing else did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Id>,
    /// (A design) Those that aren't resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<Vec<DesignComment>>,
    /// (A design) Its agent is drawing it: a frame without its page isn't broken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_working: Option<bool>,
    /// A doc whose page can be typed in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_typed_in: Option<bool>,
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
            stamp: None,
            change: None,
            comments: None,
            is_working: None,
            is_typed_in: None,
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
    /// As in [`Artifact`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
}

/// One of a list ([`crate::Event::Artifacts`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtifactItem {
    pub id: Id,
    /// "a4" is 4.
    pub number: i64,
    pub title: String,
    /// "page", "design", "slides", "doc", "diagram", "image" or "video".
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

/// What is picked on the canvas, and where a comment is: as `it.described` in canvas.js tells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignPart {
    /// "Button on Checkout".
    pub name: String,
    /// The frame's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Of a comment: where in the part, and where in its frame, 0…1 across and down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<Vec<f64>>,
}

impl DesignPart {
    /// Whether it names a part that can be used: Aere's own canvas ignores one without a name.
    pub fn is_named(&self) -> bool {
        !self.name.trim().is_empty()
    }

    pub fn is_within_limits(&self) -> bool {
        let said = |text: Option<&str>| {
            text.is_none_or(|text| crate::prefix(text, MAX_MESSAGE_CHARACTERS).len() == text.len())
        };
        let numbers = |list: Option<&[f64]>| list.is_none_or(|list| list.len() <= 16);
        said(Some(self.name.as_str()))
            && said(self.frame.as_deref())
            && said(self.frame_name.as_deref())
            && said(self.file.as_deref())
            && said(self.kind.as_deref())
            && said(self.words.as_deref())
            && said(self.selector.as_deref())
            && numbers(self.at.as_deref())
            && numbers(self.on.as_deref())
    }
}

/// A design's, a slide deck's or a document's change from a phone's canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignChange {
    /// Made up by the phone: where the newest version is this one's alone, [`Artifact::change`] says so.
    pub id: Id,
    /// The whole design.json, and the frames' pages that changed. `gone`: files that went.
    pub design: String,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub gone: Vec<String>,
    /// How many things were changed. An undo takes one off.
    #[serde(default = "one_change")]
    pub steps: i64,
    /// The design.json it was made on, and [`Artifact::stamp`] of the version the canvas showed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub on: String,
}

fn one_change() -> i64 {
    1
}

/// What the person does on a design's canvas, a document's page or slides, as a phone sends it.
#[allow(
    clippy::large_enum_variant,
    reason = "wire enum keeps its serde fields whole; built once per line"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesignEdit {
    Change {
        #[serde(rename = "_0")]
        change: DesignChange,
    },
    /// The person's words on it, to the chat it is from. `about`: what is picked.
    Say {
        #[serde(rename = "_0")]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<DesignPart>,
    },
    /// A comment, sent at once. Its answer comes with [`Artifact::comments`].
    Comment {
        #[serde(rename = "_0")]
        text: String,
        #[serde(rename = "_1")]
        part: DesignPart,
    },
    /// Again: the first time nobody answered.
    SendComment {
        #[serde(rename = "_0")]
        comment: Id,
    },
    ResolveComment {
        #[serde(rename = "_0")]
        comment: Id,
    },
    /// A coding thread gets its frames (their files) and builds them.
    Build {
        frames: Vec<String>,
        version: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
}

impl DesignEdit {
    pub fn is_within_limits(&self) -> bool {
        match self {
            Self::Change { change } => change.is_within_limits(),
            Self::Say { text, about } => {
                crate::prefix(text, MAX_MESSAGE_CHARACTERS).len() == text.len()
                    && about.as_ref().is_none_or(DesignPart::is_within_limits)
            }
            Self::Comment { text, part } => {
                crate::prefix(text, MAX_MESSAGE_CHARACTERS).len() == text.len()
                    && part.is_within_limits()
            }
            Self::SendComment { .. } | Self::ResolveComment { .. } => true,
            Self::Build {
                frames,
                version,
                agent,
            } => {
                frames.len() <= MAX_BUILD_FRAMES
                    && frames
                        .iter()
                        .all(|frame| frame.len() <= MAX_BUILD_FRAME_BYTES)
                    && *version >= 0
                    && agent
                        .as_ref()
                        .is_none_or(|agent| agent.len() <= MAX_ID_CHARACTERS)
            }
        }
    }
}

impl DesignChange {
    pub fn is_within_limits(&self) -> bool {
        let names_ok = self.files.len() <= MAX_CHANGE_FILES
            && self.gone.len() <= MAX_CHANGE_FILES
            && self.on.len() <= MAX_STAMP_BYTES
            && self
                .files
                .keys()
                .all(|name| name.len() <= MAX_CHANGE_NAME_BYTES)
            && self
                .gone
                .iter()
                .all(|name| name.len() <= MAX_CHANGE_NAME_BYTES);
        if !names_ok {
            return false;
        }
        let files = self
            .files
            .values()
            .try_fold(0usize, |sum, value| sum.checked_add(value.len()));
        let base = self.base.as_ref().map_or(0, String::len);
        let total = self
            .design
            .len()
            .checked_add(base)
            .and_then(|total| files.and_then(|files| total.checked_add(files)));
        total.is_some_and(|total| total <= MAX_CHANGE_BYTES)
    }
}

/// Of a design's or slides' frames built from a phone.
const MAX_BUILD_FRAMES: usize = 40;
const MAX_BUILD_FRAME_BYTES: usize = 256;
/// Of one change of a design or a document, as the phone sends it.
const MAX_CHANGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_CHANGE_FILES: usize = 200;
const MAX_CHANGE_NAME_BYTES: usize = 1_024;
/// The stamp of a version the canvas showed: a SHA-256, kept with room to grow.
const MAX_STAMP_BYTES: usize = 128;

/// A comment on a design (`RemoteDesignComment`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignComment {
    pub id: Id,
    pub number: i64,
    /// "open", "sent" or "answered".
    pub state: String,
    pub text: String,
    pub frame: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    pub at: [f64; 2],
    pub on: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "wire enum keeps its serde fields whole; built once per line"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    /// What the person does on a design's canvas, a document's page or slides.
    Design {
        #[serde(rename = "_0")]
        edit: DesignEdit,
    },
}

impl ArtifactEdit {
    pub fn is_within_limits(&self) -> bool {
        match self {
            Self::Rename { .. }
            | Self::Delete {}
            | Self::MakeLatest { .. }
            | Self::Duplicate { .. } => true,
            Self::Design { edit } => edit.is_within_limits(),
        }
    }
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
