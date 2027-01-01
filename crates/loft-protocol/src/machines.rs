// Added for Aere Agents.
//! The person's other machines that are connected to this one: their projects and chats, and what is done there from here.
//!
//! All of it is what those machines say. The daemon has bounded and cleaned it, and nothing in it is a thing of this computer's: no path, no
//! id of a project, a thread or an item here.
//!
//! A chat there is followed as [`crate::Topic::Thread`] with the id that [`ThreadId::there`] makes. It comes as any other thread does, and
//! [`crate::Snapshot::MachineChat`] with it, which says what stands around it.

use crate::{Bytes, HarnessId, OnMachine, SecretString, ThreadId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const THERE: &str = "there:";

impl ThreadId {
    /// A chat of another machine's, by that machine's key and its id there.
    pub fn there(machine: &str, chat: &str) -> Self {
        Self(format!("{THERE}{machine}:{chat}"))
    }

    /// The other machine's key and the chat's id there. `None`: a thread here.
    pub fn is_there(&self) -> Option<(&str, &str)> {
        self.0.strip_prefix(THERE)?.rsplit_once(':')
    }

    /// By what an agent of another project answers a chat that wrote to it: "chat-1a2b3c4d". The last of its bits, which are chance:
    /// the first ones say when it was made, and two made together have the same.
    pub fn address(&self) -> u32 {
        let id = uuid::Uuid::parse_str(&self.0).map_or(0, |id| id.as_u128());
        (id & u128::from(u32::MAX)) as u32
    }
}

/// Whether agents may work on a machine by `ssh`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MayWork {
    /// The person is asked once in each chat.
    #[default]
    Ask,
    Always,
    Never,
}

/// Where agents may work besides the machine they run on ([`crate::Request::MachineWork`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineWork {
    /// What the agents of the person's other machines may do on this one. `None`: it has no `sshd` to let them in with.
    pub here: Option<MayWork>,
    pub machines: Vec<MachineRule>,
}

/// For the agents of this machine, on another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineRule {
    /// As in [`Machine::id`].
    pub id: String,
    pub name: String,
    pub may: MayWork,
    /// That one lets nobody, whatever is said here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_shut: bool,
    /// That one lets every chat, whatever is said here, but for Never.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_open: bool,
}

/// One of the person's machines ([`crate::Topic::Machines`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Machine {
    /// Its public key, as in [`crate::DoorDevice::id`].
    pub id: String,
    /// What it calls itself, or what the person calls it here.
    pub name: String,
    /// "macMini", "linux" and so on, for its picture.
    pub kind: String,
    pub state: MachineState,
    /// Connected by its address over SSH: it can't open this computer.
    #[serde(default)]
    pub is_one_way: bool,
    /// Since when what is here is no news any more, in milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_since_ms: Option<i64>,
    /// When it was here last. `None`: it is, or nobody knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    /// Both have Tailscale.
    #[serde(default)]
    pub has_tailscale: bool,
    /// A project there needs a folder, and every chat a project.
    #[serde(default)]
    pub needs_folder: bool,
    /// What can be started there. `None`: it hasn't said, or its Aere is too old for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<MachineAgent>>,
    /// It just started and doesn't know its agents yet.
    #[serde(default)]
    pub looks_for_agents: bool,
    /// As it last said, also while it is away.
    pub projects: Vec<MachineProject>,
    /// Outside projects.
    pub chats: Vec<MachineChat>,
    /// `None`: it hasn't said anything of them since it is there, or its Aere is too old for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminals: Option<MachineTerminals>,
    /// Where Tailscale SSH asked for a sign-in there, while that is why it is away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_url: Option<String>,
    /// An agent there asks to use this computer's browser for one of its chats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_ask: Option<MachineBrowserAsk>,
}

/// An agent on another machine asks to open or use a page in this computer's browser.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineBrowserAsk {
    /// For [`MachineAct::AnswerBrowser`].
    pub id: String,
    /// The chat there it is for.
    pub chat: String,
    /// What the agent is called.
    pub agent: String,
    /// The site it wants, by the address it has there.
    pub origin: String,
}

/// The terminals of another machine, as far as they are this one's business.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MachineTerminals {
    /// It has some to offer.
    pub is_offered: bool,
    /// The person there allowed them to this computer. Without that `all` is empty.
    pub is_allowed: bool,
    /// The question is on that machine's screen.
    pub is_asking: bool,
    /// The last one got a no.
    pub said_no: bool,
    /// Those that run, whichever machine opened them. One that is being closed isn't among them any more.
    pub all: Vec<MachineTerminal>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MachineTerminal {
    pub id: String,
    /// The program in front, "zsh" or "npm".
    pub name: String,
    /// "~/code/app": where it was opened.
    pub folder: String,
    /// The chat it was opened from, and the project that is of.
    pub chat: Option<String>,
    pub project: Option<String>,
    pub began_ms: i64,
    /// Something else than its shell runs in it.
    pub is_busy: bool,
}

/// One terminal of another machine on a screen here ([`crate::Topic::TerminalThere`]). It is taken up again by itself after the line was gone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct TerminalLook {
    pub machine: String,
    /// Made by the window, for [`crate::Request::TerminalThere`].
    pub view: String,
    /// Made here for a new one, so that one asked for twice is opened once.
    pub terminal: String,
    /// A new one starts where this chat works, or else in the project's folder. Neither: in the home folder there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// It is there already: it is never made anew.
    pub is_known: bool,
    /// It comes back on screen by itself, without a press of the person's: whoever uses it there by now goes on with it.
    #[serde(default)]
    pub is_back: bool,
    pub cols: u16,
    pub rows: u16,
}

/// What comes of a [`TerminalLook`], in this order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalTold {
    /// The screen is to be empty, as a new one.
    Reset,
    Bytes {
        data: Bytes,
        /// It was written before: a program that asked its terminal something in there waits for no answer any more.
        is_old: bool,
    },
    /// Another device uses it, and lines break as they do there.
    Size { cols: u16, rows: u16 },
    /// Whether it is this one that uses it. Where it is, it is still as large as it was: this one says its own size then.
    InUse { is: bool },
    /// Its shell ended.
    Ended { code: Option<i32> },
    /// There is nothing to show.
    Over { why: TerminalOver },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerminalOver {
    /// It isn't there any more.
    Gone,
    TooMany,
    Refused,
}

/// From the window that has it on screen ([`crate::Request::TerminalThere`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum TerminalThereAct {
    /// What the person types or pastes.
    Type { data: Bytes },
    /// What the terminal itself says to a program that asked it something. It counts only where it is in use here.
    Answer { data: Bytes },
    /// The person works here now, in a window of this size.
    Size { cols: u16, rows: u16 },
}

impl Machine {
    pub fn is_on(&self) -> bool {
        self.state == MachineState::On
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MachineState {
    /// Nobody needed it until now.
    Off,
    Connecting {
        /// It was reached before.
        again: bool,
    },
    /// Its person is asked: both show these digits.
    Waits {
        code: String,
    },
    On,
    Trouble {
        why: MachineTrouble,
    },
}

/// Why it isn't there.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MachineTrouble {
    /// It should be reached from here, so it isn't there.
    Asleep,
    /// The two aren't on the same network, and nothing connects them.
    Elsewhere,
    /// They aren't, and Tailscale, which would connect them, is off here.
    TailscaleOff,
    /// This computer is on no network.
    Offline,
    /// It was there, and then the line broke.
    Lost,
    /// The computer answers, Aere on it doesn't.
    Closed,
    NeedsUpdate,
    ThisNeedsUpdate,
    SharingOff,
    AgentsOff,
    SaidNo,
    /// Nobody pressed Allow in time.
    Unanswered,
    /// It doesn't know this computer.
    NotLooking,
    /// It took this computer off its list.
    Removed,
    Busy,
    /// Another machine answers in its place.
    OtherMachine,
    /// It couldn't prove who it is.
    Unsafe,
    /// Over SSH: no machine has that name.
    UnknownName,
    /// It answers, and takes no SSH.
    LoginOff,
    /// It doesn't take this person's SSH key.
    KeyRefused,
    /// SSH never connected to it, and wants a yes that only a terminal can take.
    FirstTime,
    /// It shows another SSH key than before.
    KeyChanged,
    /// There is no Aere on it.
    Missing,
    /// Tailscale SSH asked the person to sign in on a page there.
    TailscaleAuth,
    /// SSH ended for a reason of its own.
    Ssh,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineAgent {
    pub kind: HarnessId,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MachineProject {
    pub id: String,
    pub name: String,
    /// The name of an icon, or "picture", a line end and the picture in Base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// "aere-docs · own copy per thread".
    #[serde(default)]
    pub folder_line: String,
    /// So many of its chats wait for the person.
    #[serde(default)]
    pub needs_you: u32,
    /// `None`: nobody has written to it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<MachineChat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<MachineChat>,
}

/// One line of a list of threads or chats there.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineChat {
    /// There. For this computer it is [`ThreadId::there`].
    pub id: String,
    /// "t3".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub title: String,
    pub agent: HarnessId,
    pub agent_name: String,
    /// "needsYou", "review", "working", "idle", "resolved".
    pub group: String,
    /// "Working · 6 min", in that machine's words.
    pub line: String,
    /// When it was used last. `None`: it was just opened there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
    /// It finished, and the person hasn't looked at it since.
    #[serde(default)]
    pub is_unseen: bool,
    /// The branch it works on, when it has its own copy of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The addresses of its pull requests, the newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<String>,
}

impl MachineChat {
    pub fn needs_you(&self) -> bool {
        self.group == "needsYou"
    }
}

/// What stands around a chat of another machine's.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MachineChatState {
    /// It isn't there any more, or was never.
    pub is_gone: bool,
    pub title: String,
    pub agent: String,
    pub agent_name: String,
    pub is_coordinator: bool,
    /// "ready", "working", "needsYou", "waiting", "resting", "starting", "failed".
    pub status: String,
    pub line: String,
    /// Messages of the person's that wait for the agent, oldest first.
    pub waiting: Vec<String>,
    /// The question that waits for the person, as `aere-wire`'s `Ask` is written. Its options are that machine's: they go back to it as they
    /// are, and are never taken for this one's.
    pub ask: Option<serde_json::Value>,
    /// So many come after it.
    pub asks_more: u32,
    /// Why nothing can be sent to it now.
    pub closed: Option<String>,
    /// Earlier messages stayed there.
    pub is_cut: bool,
    /// The person hasn't looked at it since its last turn ended.
    pub is_unseen: bool,
    /// The machines its agent works on from there, by that machine's ids ([`MachineAct::StopWork`]).
    pub on_machines: Vec<OnMachine>,
}

/// What the person does on another machine from here ([`crate::Request::Machine`]). Ids are that machine's.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum MachineAct {
    /// Connect now, without waiting for its turn.
    TryAgain,
    /// What it is called here. Empty: as it calls itself.
    Rename {
        name: String,
    },
    LookForAgents,
    /// The person there is asked whether this computer may use a terminal.
    AskTerminal,
    /// What runs in it ends. While its machine is away it is closed once that is there again.
    CloseTerminal {
        terminal: String,
    },
    AddProject {
        /// "": none.
        folder: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<HarnessId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        /// What it is to be known by.
        id: String,
    },
    RenameProject {
        project: String,
        name: String,
    },
    /// The project and its chats. Its folder stays.
    RemoveProject {
        project: String,
    },
    MakeFolder {
        path: String,
    },
    /// Answers [`crate::Response::MachineFolders`]. `path` `None`: where to begin.
    Folders {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// A chat outside projects, with its first message.
    NewChat {
        /// What it is to be known by.
        chat: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<HarnessId>,
        text: String,
    },
    /// `chat` `None`: to the project's coordinator, which nobody has written to yet.
    Send {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<String>,
        text: String,
    },
    /// What the chat's agent has running on that one ends ([`MachineChatState::on_machines`]).
    StopWork {
        chat: String,
        machine: String,
    },
    Stop {
        chat: String,
    },
    /// The person looked at it.
    Seen {
        chat: String,
    },
    /// To the question in [`MachineChatState::ask`]: one of its options, or the person's words.
    Answer {
        chat: String,
        request: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        words: Option<Vec<String>>,
    },
    /// The person's yes to a change that an agent there asked for, with the keys they typed for it. Only from a card that shows all of it.
    Approve {
        chat: String,
        request: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        keys: BTreeMap<String, SecretString>,
    },
    /// Of several questions asked at once: the one before, or the next.
    Move {
        chat: String,
        request: String,
        back: bool,
    },
    /// A button on a card in a chat.
    Card {
        chat: String,
        card: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        words: Option<Vec<String>>,
    },
    /// One site of that machine, opened from here at a port on this computer's loopback address
    /// ([`Machine`]). Answered with `Response::Json`: `{ "url": "http://localhost:43000/", "label": "localhost:3000 on Mac mini" }`.
    OpenSite {
        port: u16,
        #[serde(default)]
        secure: bool,
    },
    /// The person's answer to [`Machine::browser_ask`]: whether an agent there may use this computer's browser there for that chat.
    AnswerBrowser {
        id: String,
        allow: bool,
    },
}

/// What is in a folder of another machine.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MachineFolders {
    pub path: Option<String>,
    pub parent: Option<String>,
    /// Those that were used there last. Only where nothing was asked for.
    pub recent: Vec<MachineFolder>,
    pub folders: Vec<MachineFolder>,
    /// There are more.
    pub is_cut: bool,
    /// Why there is nothing to show, for the person.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineFolder {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub is_git: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_there_is_never_taken_for_one_here() {
        // Keys are Base64, which has no colon.
        let id = ThreadId::there("ab+/c=", "AB12");
        assert_eq!(id.is_there(), Some(("ab+/c=", "AB12")));
        assert_eq!(ThreadId::new().is_there(), None);
        assert_eq!(ThreadId("there:".into()).is_there(), None);
    }
}
