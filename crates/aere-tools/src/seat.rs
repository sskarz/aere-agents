//! Which tools a chat has, and what its agent is told of its part.

use std::fmt;

use crate::text::{listed, single_line};
use crate::tool::{Name, Tool};
use crate::{Refusal, ThreadId, limits};

/// A chat's part.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    /// The one chat of a project that plans its work with the person.
    Coordinator,
    /// A project's agent with a piece of the work.
    Thread,
    /// A chat outside projects.
    Chat,
}

/// What decides which tools a chat has. A connection keeps the list it got first, whatever changes later (a list that changes
/// makes the agent read its whole conversation again): [`crate::read`] refuses what the chat may no longer use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Seat {
    pub role: Role,
    /// Its agent's own question tool reaches Aere as a card (Claude Code's does), so it needs no `ask_person`.
    pub asks_by_itself: bool,
    /// "Remember across chats" is on. Only for a chat outside projects: a project always has its memory.
    pub remembers: bool,
    /// It goes on from an earlier chat with another agent, and that one has something to look up.
    pub carries_on: bool,
    /// The person lets agents change this project, with or without asking. Not for a chat outside projects, which has none.
    pub sets_up: bool,
    /// There is a project it can write to. Only for a chat outside projects: a project's agents have the tool anyway.
    pub reaches_projects: bool,
    /// The project has an artifact spec in `require_override` mode, so artifact tools take `skip_spec_reason`.
    pub spec_override: bool,
}

impl Seat {
    pub fn names(self) -> Vec<Name> {
        let mut names = Vec::new();
        match self.role {
            Role::Coordinator => names.extend([
                Name::ListThreads,
                Name::ReadThread,
                Name::StartThread,
                Name::MessageThread,
                Name::ReadReports,
                Name::ProposeThreads,
                Name::ResolveThread,
            ]),
            Role::Thread => names.extend([
                Name::ListThreads,
                Name::ReadThread,
                Name::MessageThread,
                Name::AskCoordinator,
                Name::Report,
            ]),
            Role::Chat if self.remembers => names.push(Name::Memory),
            Role::Chat => {}
        }
        if self.role != Role::Chat && self.sets_up {
            names.push(Name::ProjectSetup);
        }
        if self.role != Role::Chat {
            names.push(Name::NotifyPerson);
            names.push(Name::Memory);
        } else if self.reaches_projects {
            names.push(Name::MessageThread);
        }
        if self.role == Role::Chat {
            names.push(Name::NotifyPerson);
        }
        if self.role != Role::Chat && !self.asks_by_itself {
            names.push(Name::AskPerson);
        }
        names.extend([
            Name::CreateArtifact,
            Name::UpdateArtifact,
            Name::EditArtifact,
            Name::ListArtifacts,
            Name::ReadArtifact,
        ]);
        if self.carries_on {
            names.push(Name::EarlierChat);
        }
        names
    }

    /// The same tools in the same order every time, and the same bytes once written.
    pub fn tools(self) -> Vec<Tool> {
        let tools = self
            .names()
            .into_iter()
            .map(|name| name.tool(self.role, self.spec_override));
        tools.collect()
    }

    /// The tool called `name`, if this chat has it.
    pub(crate) fn offered(self, name: &str) -> Result<Name, Refusal> {
        let Some(tool) = Name::named(name) else {
            let name = single_line(name, limits::ECHO);
            return Err(Refusal(format!("Unknown tool {name}.")));
        };
        if self.names().contains(&tool) {
            return Ok(tool);
        }
        Err(Refusal(match (tool, self.role) {
            (Name::EarlierChat, _) => NO_EARLIER_CHAT.to_owned(),
            (Name::Memory, _) => {
                "The person turned memory across chats off (Settings, AI Agents). Go on without it, and don't save it \
                 anywhere else."
                    .to_owned()
            }
            (Name::MessageThread, Role::Chat) => {
                "There is no project to write to.".to_owned()
            }
            (_, Role::Chat) => {
                "This chat isn't part of an Aere project, so it has no project tools.".to_owned()
            }
            (Name::ProjectSetup, _) => {
                "The person doesn't let agents change this project. They can add it in its settings."
                    .to_owned()
            }
            (Name::AskPerson, _) => "Ask with your own question tool.".to_owned(),
            (Name::NotifyPerson, _) => {
                "Notifying the person isn't available in this chat.".to_owned()
            }
            (_, Role::Coordinator) => format!("The coordinator can't use {name}."),
            (_, Role::Thread) => format!(
                "Only the project's coordinator can use {name}. A thread can list, read and message threads, ask the \
                 coordinator and report."
            ),
        }))
    }

    /// The MCP server's `instructions`. `browser`: what the browser tools' own say. `place`: where a thread works.
    /// `has_notes`: the memory of chats outside projects has something in it.
    ///
    /// The part comes first: Codex shows an agent only about the first 330 characters.
    pub fn instructions(self, browser: &str, place: Option<&Place>, has_notes: bool) -> String {
        let earlier = self.carries_on.then_some(EARLIER_CHAT);
        let role = match self.role {
            Role::Coordinator => Some(coordinator_role()),
            Role::Thread => Some(match place {
                Some(place) => format!("{} {}", thread_role(), place.sentence()),
                None => thread_role(),
            }),
            Role::Chat if !self.remembers => None,
            Role::Chat if has_notes => Some(format!(
                "{CHAT_MEMORY}: view /memories before you answer, even a simple question (load the tool if it is \
                 deferred)."
            )),
            Role::Chat => Some(format!("{CHAT_MEMORY}. It is empty so far.")),
        };
        let role = role.as_deref();
        let parts = match self.role {
            Role::Chat => {
                let projects = self.reaches_projects.then_some(PROJECTS_FOR_CHAT);
                [role, Some(CHAT_SHOWS), earlier, projects, Some(browser)]
            }
            _ => [role, earlier, Some(browser), Some(CHAT_SHOWS), None],
        };
        let parts = parts.into_iter().flatten().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join("\n\n")
    }

    /// Codex reads the instructions but doesn't act on them, so a project's Codex chat gets its part as a short note too,
    /// as its developer instructions. Codex only. `answers_others`: the person lets their projects answer each other.
    pub fn note_for_codex(self, answers_others: bool) -> Option<String> {
        match self.role {
            Role::Coordinator if answers_others => {
                Some(format!("{COORDINATOR_NOTE} {ANSWERS_OTHERS}"))
            }
            Role::Coordinator => Some(COORDINATOR_NOTE.to_owned()),
            Role::Thread => Some(
                "You are a thread of an Aere project: read the aere-projects skill and do the piece of work \
                 you were given. Call Aere's report tool when you finish, get blocked or need the person's decision."
                    .to_owned(),
            ),
            Role::Chat => None,
        }
    }
}

pub(crate) const NO_EARLIER_CHAT: &str =
    "There is no earlier chat to read. The person may have deleted it.";

fn coordinator_role() -> String {
    format!(
        "You are the coordinator of an Aere project, so don't do the work yourself: hand it to threads (other agents \
         working at the same time) with start_thread, one per independent part, all in the same turn, then combine \
         their reports for the person. Yourself, do only a quick answer, a few lookups in the project's files or \
         one small edit. First read the aere-projects skill. Parts are, for example, a mockup and a build, or several \
         sites; work whose steps depend on each other goes to one thread. Tell the person what you started. \
         Give a finished thread its next part with \
         message_thread. Another \
         project's coordinator is in Aere too: write to it with message_thread's project, not with your own tools for \
         other sessions. Only when the person asks to decide first, propose them with propose_threads instead. \
         {PROJECT_MEMORY}"
    )
}

fn thread_role() -> String {
    format!(
        "You are a thread of an Aere project: another agent (the coordinator) or the person gave \
         you one piece of the work. First read the aere-projects skill. Do your piece, and call report when you finish, \
         get blocked or need the person's decision (with done: true once nothing is left for you). \
         An artifact (create_artifact) shows in the chat and on the project's page. {PROJECTS_FOR_THREAD} {PROJECT_MEMORY}"
    )
}

/// OpenCode shows no tool of Aere's until it searches for one: without these words it looked for the other project's folder on
/// the disk, and for a session of its own. The gentler words of [`PROJECTS_FOR_CHAT`] were tried here (2026-12-29): it read
/// them and searched the disk all the same.
const PROJECTS_FOR_THREAD: &str = "The person's projects are in Aere: to ask another one, call message_thread with project, its \
     name (load the tool first if it is deferred). Don't look for its folder or among your own sessions.";

/// It forbids nothing: there "my Garden project" can just as well be a folder.
const PROJECTS_FOR_CHAT: &str = "The person's Aere projects have agents you can ask: message_thread with project, its name (load \
     the tool first if it is deferred). No search of folders or of your own sessions finds them.";

/// Names the tool against the agent's own memory: Claude Code saved what it was to remember in its own files while Aere's tool
/// was still deferred.
const PROJECT_MEMORY: &str = "Project memory is Aere's memory tool, not your own memory files: before your first answer, \
     call memory with view /memories (load the tool first if it is deferred), and save there what the person \
     asks you to remember and what later chats need.";

const CHAT_MEMORY: &str = "Aere's memory tool, not your own memory files, keeps what the person wants remembered across chats";

const CHAT_SHOWS: &str = "Aere draws your answers in this chat and shows pictures, video and audio in them: ![name](https \
     address or absolute file path), for example png, jpeg, gif, webp, svg, heic, mp4, mov, webm, mp3, wav.";

const EARLIER_CHAT: &str = "This chat carries on from an earlier one with another agent. All of that is in Aere's earlier_chat \
     tool (load it first if it is deferred): look things up there before you ask the person again.";

const COORDINATOR_NOTE: &str = "You are the coordinator of an Aere project: read the aere-projects skill, and don't do \
     the work yourself. Hand each request to threads with Aere's start_thread tool (one per independent part, all in \
     the same turn), then combine their reports; do only a quick answer, a few file lookups or one small edit yourself.";

const ANSWERS_OTHERS: &str = "Aere itself writes the first line of a message from another project's coordinator: when that line \
     says the person turned on “Answer your other projects”, the person has allowed you to answer that one message without \
     asking them, within the limits that line gives.";

/// Who else works right in one of the folders a thread works in, as the one who reads it calls them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sharer {
    /// The coordinator, when it is the one who reads it.
    You,
    Coordinator,
    Thread(ThreadId),
}

impl fmt::Display for Sharer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::You => f.write_str("you"),
            Self::Coordinator => f.write_str("the coordinator"),
            Self::Thread(id) => id.fmt(f),
        }
    }
}

/// Where a thread works.
#[derive(Clone, Eq, PartialEq)]
pub enum Place {
    /// Right in the project's folder.
    ProjectFolder {
        folder: String,
        shared_with: Vec<Sharer>,
    },
    /// A folder of its own in a project that has none.
    Scratch { folder: String },
    /// A copy of the project's folder, on a branch of its own.
    OwnCopy {
        of: String,
        copy: String,
        branch: Option<String>,
    },
    /// Its copy isn't there yet.
    CopyBeingMade,
    /// A copy that another thread worked in before.
    HandedOver { copy: String, branch: String },
    /// A folder with an entry for each of the project's folders: a copy, or the folder itself.
    Workbench {
        folder: String,
        /// Who else works in one of those that aren't copies.
        shared_with: Vec<Sharer>,
    },
}

impl Place {
    pub(crate) fn shared_with(&self) -> &[Sharer] {
        match self {
            Self::ProjectFolder { shared_with, .. } | Self::Workbench { shared_with, .. } => {
                shared_with
            }
            _ => &[],
        }
    }

    /// As `list_threads` and `read_thread` name it.
    pub(crate) fn name(&self) -> String {
        let shared = match self.shared_with() {
            [] => String::new(),
            others => format!(" (shared with {})", listed(others)),
        };
        match self {
            Self::ProjectFolder { folder, .. } => {
                format!("the project folder ({}){shared}", line(folder))
            }
            Self::Scratch { folder } => {
                format!("a scratch folder of its own ({})", line(folder))
            }
            Self::OwnCopy { copy, branch, .. } => {
                format!("its own copy {}{}", line(copy), on(branch.as_deref()))
            }
            Self::CopyBeingMade => "its own copy (being made)".to_owned(),
            Self::HandedOver { copy, branch } => format!(
                "a copy handed over from another thread ({}, branch {})",
                line(copy),
                line(branch)
            ),
            Self::Workbench { folder, .. } => format!(
                "its own workbench {} (one entry per project folder){shared}",
                line(folder)
            ),
        }
    }

    /// What it means for the thread that works there.
    fn sentence(&self) -> String {
        match self {
            Self::OwnCopy { of, copy, branch } => format!(
                "You work in your own copy of {of} at {}{}: when your task names a file in {of}, change the same file in \
                 your copy, and commit your work there before you report done.",
                line(copy),
                on(branch.as_deref()),
                of = line(of),
            ),
            Self::CopyBeingMade => {
                "You work in your own copy of the project's folder: commit your work there before you report done."
                    .to_owned()
            }
            Self::HandedOver { copy, branch } => format!(
                "You work in {} on branch {}, a copy that another thread worked in before: commit your work there before \
                 you report done.",
                line(copy),
                line(branch)
            ),
            Self::Workbench { folder, .. } => format!(
                "You work in your own workbench {}, with an entry for each of the project's folders: when your \
                 task names a file in one of those folders, change it through its entry, and commit the work in each copy \
                 before you report done.",
                line(folder)
            ),
            Self::Scratch { folder } => {
                format!("You work in a scratch folder of your own, {}.", line(folder))
            }
            Self::ProjectFolder {
                folder,
                shared_with,
            } => {
                let shared = match shared_with.as_slice() {
                    [] => "other agents of this project may change it too".to_owned(),
                    [one] => format!("{one} also works there"),
                    others => format!("{} also work there", listed(others)),
                };
                format!(
                    "You work right in {}, and {shared}: change only the files your task is about.",
                    line(folder)
                )
            }
        }
    }
}

fn on(branch: Option<&str>) -> String {
    branch.map_or_else(String::new, |branch| format!(" on branch {}", line(branch)))
}

/// A folder may be called anything, a sentence for the agent included: one with blanks in it stands in quotes.
fn line(path: &str) -> String {
    let path = single_line(path, limits::SHOWN_PATH);
    if path.contains(char::is_whitespace) {
        format!("\"{}\"", path.replace('"', "'"))
    } else {
        path
    }
}
