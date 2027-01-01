use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;

use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    About, ArtifactAsk, ArtifactEdit, Bytes, BytesMessage, FilePart, FolderChange, GrantAsk, Id,
    KeyChange, MAX_ID_CHARACTERS, MAX_KEY_CHARACTERS, MAX_MESSAGE_CHARACTERS, MAX_PART_BYTES,
    MAX_SENT_FILE_BYTES, MAX_SENT_FILES, MAX_TARGET_BYTES, Mark, MediaAsk, NoteChange, OwnKey,
    PartChange, PluginChange, SettingChange, SignInAsk, prefix,
};

/// More typed answers or picked choices than any question has.
const MAX_ANSWER_WORDS: usize = 100;
/// More keys than any tool wants.
const MAX_KEYS: usize = 100;

/// What an app asks. `id`: made by the app, one per press. The host answers it once ([`crate::Event::Done`]) and acts once, also
/// when the app sends it again because the connection dropped before the answer came ([`crate::Presses`]).
///
/// "Only where … is said" names a field of [`crate::Projects`]: an older host doesn't know the request.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Request {
    /// Show this chat from now on: the host sends all of it, then its changes. `have`: how far this device is with it already.
    /// `most`: only so many of its newest entries. More: `watch` again with a higher number.
    Watch {
        chat: Id,
        #[serde(skip_serializing_if = "Option::is_none")]
        have: Option<Mark>,
        #[serde(skip_serializing_if = "Option::is_none")]
        most: Option<i64>,
    },
    Unwatch {
        chat: Id,
    },
    /// The person looked at this chat after its turn ended.
    Seen {
        chat: Id,
    },
    /// `chat` `None`: the project's coordinator, started if the project has none yet. `files`: given with `File` before. `next`: another
    /// agent does the work from this message on. Only where `switches_project_agents` is said.
    Send {
        id: String,
        project: Id,
        #[serde(skip_serializing_if = "Option::is_none")]
        chat: Option<Id>,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        files: Option<Vec<Id>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        next: Option<NextAgent>,
    },
    Stop {
        id: String,
        chat: Id,
    },
    /// The person's answer to a question on screen: one of its options, or their own words / several choices.
    Answer {
        id: String,
        chat: Id,
        request: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        option: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        words: Option<Vec<String>>,
    },
    /// The person's yes to a change that a chat's agent asked for ([`crate::Question::change`]): only from a card that shows all of it.
    /// `keys`: what they typed for its tool, by name.
    Approve {
        id: String,
        chat: Id,
        request: String,
        keys: BTreeMap<String, OwnKey>,
    },
    /// A button on one of Aere's cards in a chat, or words typed into it. The buttons: `allowOnce`, `allowAlways` and `deny` (not
    /// ACP's spelling), `choice.0`, `skip`, `startAll`, `start.0`, `use`, `decline`, `undo`. What a phone may press: [`crate::phone_may_press`].
    Card {
        id: String,
        chat: Id,
        card: Id,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        words: Option<Vec<String>>,
    },
    /// Back to the question before, or on with the answer it has.
    Move {
        id: String,
        chat: Id,
        request: String,
        back: bool,
    },
    /// This device's own SSH key, to let it in from now on. Only after the person allowed it.
    Register {
        id: String,
        key: String,
    },
    /// Only where `agents` is said.
    Project {
        id: String,
        #[serde(rename = "_1")]
        change: ProjectChange,
    },
    /// `path` `None`: where to begin. Answered once with [`crate::Event::Folders`]. Only where `agents` is said.
    Folders {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Answered once with [`crate::Event::ProjectSettings`]. Where `sets_up_projects` is said, the project asked about last is followed too:
    /// each change comes as [`crate::Event::ProjectSetup`], until another one is asked about, or [`Id::NO_PROJECT`]. Only where
    /// `changes_projects` is said.
    ProjectSettings {
        id: String,
        project: Id,
    },
    /// Only where `shows_media` is said.
    Media {
        id: String,
        chat: Id,
        #[serde(rename = "_2")]
        ask: MediaAsk,
    },
    /// Only where `shows_artifacts` is said.
    Artifact {
        id: String,
        chat: Id,
        #[serde(rename = "_2")]
        ask: ArtifactAsk,
    },
    /// `project`: or [`Id::NO_PROJECT`]. Only where `lists_artifacts` is said.
    ArtifactEdit {
        id: String,
        project: Id,
        artifact: Id,
        #[serde(rename = "_3")]
        edit: ArtifactEdit,
    },
    /// Only where `takes_files` is said.
    File {
        id: String,
        #[serde(rename = "_1")]
        part: FilePart,
    },
    /// A chat of its own there. `chat`: its key, made here, so that it is made once and can be opened at once. Only where `chats` is
    /// said. `project`: a thread of that project instead. Only where `starts_threads` is said.
    NewChat {
        id: String,
        chat: Id,
        #[serde(skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        setup: Option<ChatSetup>,
        #[serde(skip_serializing_if = "Option::is_none")]
        files: Option<Vec<Id>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        project: Option<Id>,
    },
    /// Another model, mode or amount of thinking for a chat: one of the choices it has. `is_sure`: as in [`ChatSetup`].
    Option {
        id: String,
        chat: Id,
        option: String,
        value: String,
        #[serde(rename = "isSure", skip_serializing_if = "Option::is_none")]
        is_sure: Option<bool>,
    },
    /// Only where `takes_edits` is said.
    Edit {
        id: String,
        chat: Id,
        #[serde(rename = "_2")]
        edit: ChatEdit,
    },
    /// One of the person's messages that wait there. `text`: what it says, so that it is never another one.
    Queue {
        id: String,
        chat: Id,
        item: i64,
        text: String,
        #[serde(rename = "_4")]
        edit: QueueEdit,
    },
    /// Tell this phone, or not any more, when an agent needs the person while the app is closed.
    Alerts {
        id: String,
        on: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// One alert in a few seconds, to see that they arrive.
    TryAlert {
        id: String,
    },
    /// Only where `says_usage` is said.
    Usage {},
    /// What the agents there remember, now and whenever it changes, until it says false. Only where `keeps_notes` is said, and so for
    /// the next two.
    Notes {
        #[serde(rename = "_0")]
        on: bool,
    },
    Note {
        id: String,
        owner: Id,
        file: String,
    },
    ChangeNote {
        id: String,
        #[serde(rename = "_1")]
        change: NoteChange,
    },
    /// How the agents there work ([`crate::Event::Settings`]), now and whenever it changes, until it says false. Only where
    /// `takes_settings` is said, and so for the next two.
    Settings {
        #[serde(rename = "_0")]
        on: bool,
    },
    ChangeSetting {
        id: String,
        #[serde(rename = "_1")]
        change: SettingChange,
    },
    /// Answered once with [`crate::Event::KeyChanged`]. It has a key in it, so it is no press: those are kept until they are done.
    ChangeKey {
        id: String,
        #[serde(rename = "_1")]
        change: KeyChange,
    },
    /// (A phone) Signs an agent in again there. `run`: made by the phone, one for each start. How far it is comes as
    /// [`crate::Event::SignIn`]. Only where `sign_ins` is said.
    SignIn {
        id: String,
        run: Id,
        #[serde(rename = "_2")]
        ask: SignInAsk,
    },
    /// (A phone) What this agent there has for all of its chats ([`crate::Event::Plugins`]), now and whenever it changes, until another
    /// one is asked for or none (`None`). `agent`: one of [`crate::Projects::plugin_agents`]; only where that is said, and so for the
    /// next one.
    Plugins {
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    /// `item`: [`crate::PluginItem::id`].
    ChangePlugin {
        id: String,
        agent: String,
        item: String,
        #[serde(rename = "_3")]
        change: PluginChange,
    },
    /// A page here loads from a server there. Only where `opens_ports` says so.
    Port {
        stream: i64,
        #[serde(rename = "_1")]
        message: PortMessage,
    },
    /// A terminal there, or its screen ([`crate::Desk`]). Only after [`crate::Event::Grants`] said that this device may.
    Stream {
        #[serde(rename = "_0")]
        stream: i64,
        #[serde(rename = "_1")]
        message: BytesMessage,
    },
    /// The person here wants that: the person there is asked. Answered at once, before they answer: what they say is
    /// [`crate::Event::Grants`]. Only after that was said.
    AskGrant {
        id: String,
        #[serde(rename = "_1")]
        ask: GrantAsk,
    },
    /// "Stop Working There": one of [`crate::ChatState::machines`].
    StopWork {
        id: String,
        chat: Id,
        machine: Id,
    },
    /// Whether the agents there may use this device's browser.
    OffersBrowser {
        #[serde(rename = "_0")]
        offers: bool,
    },
    /// The person here is being asked something (true), or answered it, before the step with this id can go on.
    BrowseWaits {
        id: String,
        #[serde(rename = "_1")]
        waits: bool,
    },
    /// What came of it, as JSON. `may_read`: the page it left may be read without asking again.
    Browsed {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(rename = "mayRead")]
        may_read: bool,
    },
    /// (Direct connection) The person allowed the host here too, so it may open this one's projects now.
    Mutual {
        #[serde(rename = "_0")]
        about: About,
    },
    /// This device doesn't know the host any more. It is to forget this one too, or where that can only come over SSH, what it allowed it.
    ForgetMe {},
    /// (Direct connection) The person there is to be asked once more, so that both see the digits.
    AskAgain {},
    Ping {},
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::only_its_name(self, f)
    }
}

impl Request {
    /// The press this is, for the ones that do something. Those are done once.
    pub fn press(&self) -> Option<&str> {
        match self {
            Self::Send { id, .. }
            | Self::Stop { id, .. }
            | Self::Answer { id, .. }
            | Self::Approve { id, .. }
            | Self::Card { id, .. }
            | Self::Move { id, .. }
            | Self::Register { id, .. }
            | Self::Project { id, .. }
            | Self::NewChat { id, .. }
            | Self::Option { id, .. }
            | Self::Edit { id, .. }
            | Self::Queue { id, .. }
            | Self::Alerts { id, .. }
            | Self::TryAlert { id }
            | Self::ArtifactEdit { id, .. }
            | Self::ChangeSetting { id, .. }
            | Self::ChangeNote { id, .. }
            | Self::SignIn { id, .. }
            | Self::ChangePlugin { id, .. }
            | Self::AskGrant { id, .. }
            | Self::StopWork { id, .. } => Some(id),
            Self::Watch { .. }
            | Self::Unwatch { .. }
            | Self::Seen { .. }
            | Self::Folders { .. }
            | Self::ProjectSettings { .. }
            | Self::Media { .. }
            | Self::Artifact { .. }
            | Self::File { .. }
            | Self::Usage {}
            | Self::Notes { .. }
            | Self::Note { .. }
            | Self::Settings { .. }
            | Self::ChangeKey { .. }
            | Self::Plugins { .. }
            | Self::Port { .. }
            | Self::Stream { .. }
            | Self::OffersBrowser { .. }
            | Self::BrowseWaits { .. }
            | Self::Browsed { .. }
            | Self::Mutual { .. }
            | Self::ForgetMe {}
            | Self::AskAgain {}
            | Self::Ping {} => None,
        }
    }

    /// Whether its lengths and counts are ones an app of ours would send. The host asks this first:
    /// ids are kept and sent back, and a line may be as long as 8 MB. If not, a press gets a [`crate::Event::Done`] that says why, or
    /// the person's message stays "sending", and an [`PortMessage::Open`] a [`PortProblem::Refused`]. Only one whose id itself is
    /// too long ([`Request::has_short_id`]) gets no answer.
    ///
    /// What only the host can tell is left to it: that a chat, file or folder is there and this device may see it, how long a name,
    /// a folder's path or a note may be, that a chat is watched before its media is given, and how much one device has open at once.
    pub fn is_within_limits(&self) -> bool {
        // As people count them, which is how the apps do.
        let said = |text: &str| prefix(text, MAX_MESSAGE_CHARACTERS).len() == text.len();
        let words = |words: &Option<Vec<String>>| {
            words.iter().flatten().count() <= MAX_ANSWER_WORDS
                && words.iter().flatten().all(|word| said(word))
        };
        let files = |files: &Option<Vec<Id>>| {
            let files = files.as_deref().unwrap_or_default();
            files.len() <= MAX_SENT_FILES
                && files
                    .iter()
                    .enumerate()
                    .all(|(n, file)| !files[..n].contains(file))
        };
        self.has_short_id()
            && match self {
                Self::Send {
                    text, files: sent, ..
                } => said(text) && files(sent),
                Self::NewChat {
                    chat,
                    text,
                    files: sent,
                    ..
                } => *chat != Id::NO_PROJECT && said(text) && files(sent),
                Self::Answer { words: typed, .. } | Self::Card { words: typed, .. } => words(typed),
                Self::Approve { keys, .. } => {
                    let is_short =
                        |text: &str| prefix(text, MAX_KEY_CHARACTERS).len() == text.len();
                    keys.len() <= MAX_KEYS
                        && keys.iter().all(|(name, key)| {
                            name.len() <= MAX_ID_CHARACTERS * 10 && is_short(key.expose())
                        })
                }
                Self::Queue { text, .. } => said(text),
                Self::ChangeKey { change, .. } => change.is_within_limits(),
                Self::SignIn { ask, .. } => ask.is_within_limits(),
                Self::ChangePlugin { change, .. } => change.is_within_limits(),
                Self::Media { ask, .. } => ask.target.len() <= MAX_TARGET_BYTES,
                Self::File { part, .. } => {
                    let (Ok(total), Ok(from)) =
                        (usize::try_from(part.total), usize::try_from(part.from))
                    else {
                        return false;
                    };
                    let data = part.data.0.len();
                    data <= MAX_PART_BYTES
                        && total <= MAX_SENT_FILE_BYTES
                        && from.checked_add(data).is_some_and(|end| end <= total)
                }
                Self::Port {
                    message: PortMessage::Open { port },
                    ..
                } => may_open(*port),
                Self::Port {
                    message: PortMessage::Bytes { bytes },
                    ..
                } => bytes.0.len() <= MAX_PIECE_BYTES,
                Self::Port {
                    message: PortMessage::Took { count },
                    ..
                } => *count >= 0,
                Self::ArtifactEdit { edit, .. } => edit.is_within_limits(),
                _ => true,
            }
    }

    /// Whether every id in it that the app made may be kept and sent back.
    pub fn has_short_id(&self) -> bool {
        let short = |id: &str| id.chars().count() <= MAX_ID_CHARACTERS;
        match self {
            Self::Answer { id, request, .. }
            | Self::Approve { id, request, .. }
            | Self::Move { id, request, .. } => short(id) && short(request),
            Self::ChangePlugin {
                id, agent, item, ..
            } => short(id) && short(agent) && short(item),
            Self::Folders { id, .. }
            | Self::ProjectSettings { id, .. }
            | Self::Media { id, .. }
            | Self::Artifact { id, .. }
            | Self::File { id, .. }
            | Self::Note { id, .. }
            | Self::ChangeKey { id, .. }
            | Self::BrowseWaits { id, .. }
            | Self::Browsed { id, .. } => short(id),
            _ => self.press().is_none_or(short),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectChange {
    /// `folder`: on that machine, "~/code/app". `agent`: for its coordinator; `None`: the first that is ready. `icon`: as in
    /// [`crate::Project`].
    /// `id`: what it is to be known by. From a phone only where `makes_projects` is said, and only in a folder it was offered.
    Add {
        folder: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
    },
    Rename {
        project: Id,
        name: String,
    },
    /// The project and its chats. Its folder stays.
    Remove {
        project: Id,
    },
    /// A new empty folder, inside a folder that is there. From a phone only where `makes_folders` is said, and only in one it was offered.
    MakeFolder {
        path: String,
    },
    /// No alerts from it, or again.
    Mute {
        project: Id,
        #[serde(rename = "_1")]
        muted: bool,
    },
    /// Out of the list. Nothing of it goes, and it is brought back on that machine, or as below.
    Archive {
        project: Id,
    },
    /// Back into the list. Only where `sets_up_projects` is said, and so for those down to `Disallow`.
    Unarchive {
        project: Id,
    },
    /// [`crate::Project::icon`]: one of the apps' stamps, not a picture.
    Icon {
        project: Id,
        #[serde(rename = "_1")]
        icon: String,
    },
    /// Its coordinator starts over: `chat`, the old one, is deleted as a thread is. The threads stay.
    NewCoordinator {
        project: Id,
        chat: Id,
    },
    /// `path`: one of [`crate::ProjectFolder`], or one that the phone was offered.
    Folder {
        project: Id,
        path: String,
        #[serde(rename = "_2")]
        change: FolderChange,
    },
    /// `part`: [`crate::ProjectPart::id`].
    Part {
        project: Id,
        part: String,
        #[serde(rename = "_2")]
        change: PartChange,
    },
    /// Something its agents have for every chat, on or off in this project's: `item` is [`crate::AgentItem::id`]. Only where
    /// [`crate::ProjectSettings::agent_items`] is said.
    AgentItem {
        project: Id,
        item: String,
        on: bool,
    },
    /// Its threads ask again for this. `rule`: [`crate::AllowedRule::id`].
    Disallow {
        project: Id,
        rule: String,
    },
    /// What its new chats start with. `before`: what stood there, so that words written there meanwhile aren't lost.
    Instruct {
        project: Id,
        #[serde(rename = "_1")]
        text: String,
        before: String,
    },
    /// One of the models it uses: the id of an option in [`crate::ProjectSettings::models`], and one of its choices.
    Model {
        project: Id,
        option: String,
        value: String,
    },
    /// (Only where [`crate::ProjectSettings::agents_may`] is said, and so for the next.) Whether its agents may change it: "ask", "alone"
    /// or "never".
    AgentsMay {
        project: Id,
        #[serde(rename = "_1")]
        may: String,
    },
    /// Undoes what an agent changed about it, or puts it back. `change`: [`crate::AgentChange::id`].
    AgentChange {
        project: Id,
        change: Id,
        #[serde(rename = "isUndone")]
        is_undone: bool,
    },
    /// Looks again which agents are there: the person has installed one.
    LookForAgents {},
}

/// What the person does with a chat in a list. A project's coordinator goes only with its project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatEdit {
    Rename {
        #[serde(rename = "_0")]
        title: String,
    },
    /// (A thread) It is done and rests, or is open again.
    Resolve {},
    Reopen {},
    /// (Outside projects) Out of the list. Its agent keeps it.
    Close {},
    /// For good. What nobody committed in its own copy is kept on that machine.
    Delete {},
    /// (A thread) Its work up to `commit` is merged into `into`, the branch its folder is on: what the person was shown.
    BringIn {
        into: String,
        commit: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueueEdit {
    /// What runs stops, and it goes next.
    SendNow,
    /// Back to whoever asks, to be changed: it doesn't wait there any more.
    TakeBack,
    Remove,
}

/// How a new chat is to start, besides its agent and folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSetup {
    /// An option's id and the choice picked. What the agent doesn't offer any more is passed over.
    pub picks: BTreeMap<String, String>,
    /// In a git project: its own copy of it, or right in the folder. `None`: as that machine did last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_copy: Option<bool>,
    /// The chat there that this one goes on from, with another agent. Only where `switches_agents` is said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goes_on_from: Option<Id>,
    /// The person was warned that the picked mode never asks, or may not. Without it a choice that is `only_there` isn't taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_sure: Option<bool>,
}

/// Another agent for a chat of a project, from the person's next message on. The chat stays the same one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextAgent {
    /// [`crate::Agent::kind`].
    pub agent: String,
    /// As in [`ChatSetup`], and so is the next.
    pub picks: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_sure: Option<bool>,
}

/// The ports below are the system's own (SSH, file sharing, printers).
const OPEN_PORTS: RangeInclusive<i64> = 1_024..=65_535;
/// Where an app puts the sites of other machines on this one. Those said yes to this machine only.
const PAGE_PORTS: RangeInclusive<i64> = 43_000..=43_999;
/// Connections one device may have open together. A page uses six per server.
pub const MAX_STREAMS: usize = 96;
/// What travels in one line, how much of a stream may be under way, and of all streams of one device together.
pub const MAX_PIECE_BYTES: usize = 64 * 1024;
pub const STREAM_WINDOW: usize = 512 * 1024;
pub const LINE_WINDOW: usize = 1024 * 1024;

/// Whether another machine may be let to this port here.
pub fn may_open(port: i64) -> bool {
    OPEN_PORTS.contains(&port) && !PAGE_PORTS.contains(&port)
}

/// One connection of a page here to a server there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PortMessage {
    /// Only from the client, first: connect to this port of the host's own loopback address. Only where [`may_open`] says so, for at
    /// most [`MAX_STREAMS`] at once, and never for a phone.
    Open { port: i64 },
    Bytes {
        #[serde(rename = "_0")]
        bytes: Bytes,
    },
    /// This many of the bytes it was sent are through, so as many more may come.
    Took {
        #[serde(rename = "_0")]
        count: i64,
    },
    /// Nothing more comes from this side. `problem`: the stream broke, and nothing more is taken either.
    Shut {
        #[serde(skip_serializing_if = "Option::is_none")]
        problem: Option<PortProblem>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PortProblem {
    /// No server answers on that port.
    NothingThere,
    /// Not a port that is opened for others, or too many at once.
    Refused,
    /// Also one that a newer Aere may say.
    Lost,
}

impl<'de> Deserialize<'de> for PortProblem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "nothingThere" => Self::NothingThere,
            "refused" => Self::Refused,
            _ => Self::Lost,
        })
    }
}
