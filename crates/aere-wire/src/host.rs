use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use crate::{
    AgentCommands, AgentSettings, AlertOffer, Artifact, ArtifactItem, Bytes, BytesMessage, Chat,
    ChatChange, FileState, Folders, GrantState, Id, KeyAnswer, Media, Notes, Options, Plugins,
    PortMessage, ProjectSettings, Projects, SignIn, Terminal, Usage,
};

/// A line from the host. Every line has the next number.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Numbered {
    pub n: i64,
    /// `None`: something this version doesn't know (a newer Aere said it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<Event>,
}

impl<'de> Deserialize<'de> for Numbered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Line<'a> {
            n: i64,
            #[serde(borrow, default)]
            event: Option<&'a RawValue>,
        }
        let line = Line::deserialize(deserializer)?;
        Ok(Self {
            n: line.n,
            event: line
                .event
                .and_then(|event| serde_json::from_str(event.get()).ok()),
        })
    }
}

/// What the host says. Where a field is called `_0`, `_1` on the line, today's Swift code gave it no name.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event {
    /// Every project there with its threads. Sent at the start and whenever it changed.
    Projects {
        #[serde(rename = "_0")]
        projects: Box<Projects>,
    },
    Chat {
        #[serde(rename = "_0")]
        chat: Box<Chat>,
    },
    Changed {
        #[serde(rename = "_0")]
        change: Box<ChatChange>,
    },
    /// The chat isn't there any more (deleted, or its project was).
    Gone {
        chat: Id,
    },
    /// `problem`: why it wasn't done, in plain words. `None`: done.
    Done {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        problem: Option<String>,
    },
    Folders {
        id: String,
        #[serde(rename = "_1")]
        folders: Folders,
    },
    /// `None`: that project isn't open there any more.
    ProjectSettings {
        id: String,
        #[serde(rename = "_1", skip_serializing_if = "Option::is_none")]
        settings: Option<ProjectSettings>,
    },
    /// (To a phone) The project whose settings it asked for last is set up differently now.
    ProjectSetup {
        project: Id,
        #[serde(rename = "_1")]
        settings: ProjectSettings,
    },
    Media {
        id: String,
        #[serde(rename = "_1")]
        media: Media,
    },
    Artifact {
        id: String,
        #[serde(rename = "_1")]
        artifact: Artifact,
    },
    /// (To a phone) One it asked about has another version, name or picture now, or is deleted or back.
    ArtifactChanged {
        #[serde(rename = "_0")]
        artifact: Id,
    },
    /// (To a phone) All that was made in a project, or in the chats outside projects ([`Id::NO_PROJECT`]), the newest change first.
    /// Said once for each, and again when it changed.
    Artifacts {
        project: Id,
        #[serde(rename = "_1")]
        items: Vec<ArtifactItem>,
    },
    File {
        id: String,
        #[serde(rename = "_1")]
        state: FileState,
    },
    /// (To a phone) What this chat's pictures wait for may have changed.
    MediaChanged {
        chat: Id,
    },
    /// (To a phone) What can be picked for an agent's next chat, or for one that is there. Said again when it changed.
    Options {
        #[serde(rename = "_0")]
        options: Options,
    },
    /// (To a phone) What "/" offers in a chat that it looks at, or in an agent's next one. Said again when it changed.
    Commands {
        #[serde(rename = "_0")]
        commands: AgentCommands,
    },
    /// (To a phone) How full a chat is that it looks at, or an agent's limits. Said again when it changed.
    Usage {
        #[serde(rename = "_0")]
        usage: Usage,
    },
    /// (To a phone that asked) What the agents there remember across chats.
    Notes {
        #[serde(rename = "_0")]
        notes: Notes,
    },
    /// `text` `None`: there is none by that name any more.
    Note {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// (To a phone that asked) How the agents there work.
    Settings {
        #[serde(rename = "_0")]
        settings: AgentSettings,
    },
    /// What became of a [`crate::Request::ChangeKey`].
    KeyChanged {
        id: String,
        #[serde(rename = "_1")]
        answer: KeyAnswer,
    },
    /// (To the phone that began it) How far a sign-in is, with every step, and once more when that phone comes back.
    SignIn {
        #[serde(rename = "_0")]
        sign_in: SignIn,
    },
    /// (To a phone that asked) What an agent there has for all of its chats.
    Plugins {
        #[serde(rename = "_0")]
        plugins: Plugins,
    },
    /// (The same, and with a project's settings) A small PNG, once per connection ([`crate::SmallPicture`]).
    KitPicture {
        /// [`crate::KitPicture::key`].
        key: String,
        #[serde(rename = "_1")]
        png: Bytes,
        #[serde(rename = "isWhole")]
        is_whole: bool,
    },
    Port {
        stream: i64,
        #[serde(rename = "_1")]
        message: PortMessage,
    },
    Stream {
        #[serde(rename = "_0")]
        stream: i64,
        #[serde(rename = "_1")]
        message: BytesMessage,
    },
    /// What this device may do there besides its projects. At the start, and whenever it changed.
    Grants {
        #[serde(rename = "_0")]
        state: GrantState,
    },
    /// The terminals there. Only to a device that may use them, at the start and whenever it changed.
    Terminals {
        #[serde(rename = "_0")]
        terminals: Vec<Terminal>,
    },
    Alerts {
        #[serde(rename = "_0")]
        offer: AlertOffer,
    },
    /// An agent of `chat` wants something done in the client's browser: one of the app's steps, as JSON. Only to a device that
    /// offered it ([`crate::Request::OffersBrowser`]), which asks its own person first.
    Browse {
        id: String,
        chat: Id,
        agent: String,
        step: String,
    },
    /// Nobody waits for that one any more.
    StopBrowsing {
        id: String,
    },
    /// `chat` ended there: what it had open in the client's browser is over.
    BrowsingDone {
        chat: Id,
    },
    /// Said when the client offers its browser again after a break: the only chats that still have something open there.
    BrowsingOpen {
        chats: Vec<Id>,
    },
    Pong {},
    /// The host ends the connection and says why; the client doesn't connect again by itself for these.
    Ended {
        #[serde(rename = "_0")]
        why: Ending,
    },
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::only_its_name(self, f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ending {
    /// The person switched sharing with their other devices off.
    SharingOff,
    /// The person removed this device in the host's list.
    Removed,
    /// Agents were switched off there.
    AgentsOff,
    /// Aere is quitting there.
    Quitting,
}
