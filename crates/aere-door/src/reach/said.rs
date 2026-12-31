//! What another machine says of its projects, chats and folders, as this one keeps it: with a limit on every length and count, and nothing in
//! it that hides or turns text around.

use aere_wire::{Folder, Folders, Project, Projects, Terminal, Thread};
use loft_protocol::{
    HarnessId, MachineAgent, MachineChat, MachineFolder, MachineFolders, MachineProject,
    MachineTerminal,
};
use serde::{Deserialize, Serialize};

use crate::text::{agent_name, one_line, visible};

const MAX_PROJECTS: usize = 500;
/// Chats and threads of all its projects together.
const MAX_ROWS: usize = 3_000;
const MAX_AGENTS: usize = 32;
const MAX_NAME: usize = 200;
/// One is a small picture at most.
const MAX_ICON_BYTES: usize = 96 * 1024;
const MAX_ICONS_BYTES: usize = 2 * 1024 * 1024;
/// More than any system takes.
const MAX_PATH: usize = 4_096;

/// All that is known of a machine but how it is reached.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Said {
    pub projects: Vec<MachineProject>,
    pub chats: Vec<MachineChat>,
    /// `None`: its Aere is from before it could say so.
    pub agents: Option<Vec<MachineAgent>>,
    pub looks_for_agents: bool,
    /// It has no screen, only Aere's program for Linux.
    pub needs_folder: bool,
}

/// What is kept of a project on the disk, for as long as its machine isn't there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Known {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl Known {
    /// A picture isn't worth the disk.
    const MAX_ICON: usize = 4_000;
    const MAX: usize = 100;

    pub fn project(&self) -> MachineProject {
        MachineProject {
            id: self.id.clone(),
            name: self.name.clone(),
            icon: self.icon.clone(),
            folder_line: String::new(),
            needs_you: 0,
            coordinator: None,
            threads: Vec::new(),
        }
    }
}

impl Said {
    pub fn new(all: Projects) -> Self {
        let mut rows = MAX_ROWS;
        let mut icons = MAX_ICONS_BYTES;
        // Before those of the projects: each is a row of its own in the sidebar.
        let chats = chats(all.chats.unwrap_or_default(), &mut rows);
        let projects = all.projects.into_iter().take(MAX_PROJECTS);
        let projects = projects
            .map(|one| project(one, &mut rows, &mut icons))
            .collect();
        let agent = |one: aere_wire::Agent| MachineAgent {
            kind: HarnessId(one_line(&one.kind, 60)),
            name: one_line(&one.name, 60),
        };
        let agents = all
            .agents
            .map(|agents| agents.into_iter().take(MAX_AGENTS).map(agent).collect());
        Self {
            projects,
            chats,
            agents,
            looks_for_agents: all.looks_for_agents == Some(true),
            needs_folder: all.linux_program.is_some(),
        }
    }

    pub fn known(&self) -> Vec<Known> {
        let known = |project: &MachineProject| Known {
            id: project.id.clone(),
            name: project.name.clone(),
            icon: (project.icon.clone()).filter(|icon| icon.len() <= Known::MAX_ICON),
        };
        self.projects.iter().take(Known::MAX).map(known).collect()
    }
}

/// Beside one chat's line.
const MAX_PULLS: usize = 3;

fn chats(all: Vec<Thread>, rows: &mut usize) -> Vec<MachineChat> {
    let kept = all.len().min(*rows);
    *rows -= kept;
    all.into_iter().take(kept).map(chat).collect()
}

fn project(one: Project, rows: &mut usize, icons: &mut usize) -> MachineProject {
    let icon = one
        .icon
        .filter(|icon| icon.len() <= MAX_ICON_BYTES.min(*icons));
    *icons -= icon.as_ref().map_or(0, String::len);
    MachineProject {
        id: one.id.to_string(),
        name: match one_line(&one.name, MAX_NAME) {
            name if name.is_empty() => "Project".to_owned(),
            name => name,
        },
        icon,
        folder_line: one_line(&one.folder_line, MAX_NAME),
        needs_you: u32::try_from(one.needs_you.clamp(0, 9_999)).unwrap_or(0),
        coordinator: one.coordinator.map(chat),
        threads: chats(one.threads, rows),
    }
}

fn chat(one: Thread) -> MachineChat {
    let at_ms = one.since.filter(|at| at.is_finite());
    MachineChat {
        id: one.id.to_string(),
        label: one.label.map(|label| one_line(&label, 20)),
        title: one_line(&one.title, MAX_NAME),
        agent_name: match one_line(&one.agent_name, 60) {
            name if name.is_empty() => agent_name(&one.agent),
            name => name,
        },
        agent: HarnessId(one_line(&one.agent, 60)),
        group: one_line(&one.group, 20),
        line: one_line(&one.line, MAX_NAME),
        at_ms: at_ms.map(|at| (at * 1_000.0) as i64),
        is_unseen: one.is_unseen == Some(true),
        // (It is copied as it is: one with something hidden in it is left out.)
        branch: one
            .branch
            .filter(|branch| branch.len() <= 255 && one_line(branch, 255) == *branch),
        pulls: (one.pulls.into_iter().flatten())
            .filter(|pull| is_address(pull))
            .take(MAX_PULLS)
            .collect(),
    }
}

pub(crate) fn terminals(all: Vec<Terminal>) -> Vec<MachineTerminal> {
    let one = |one: Terminal| MachineTerminal {
        id: one.id.to_string(),
        name: match one_line(&one.name, 60) {
            name if name.is_empty() => "Terminal".to_owned(),
            name => name,
        },
        folder: one_line(&one.folder, MAX_NAME),
        chat: one.chat.map(|chat| chat.to_string()),
        project: one.project.map(|project| project.to_string()),
        began_ms: match one.began {
            at if at.is_finite() => (at * 1_000.0) as i64,
            _ => 0,
        },
        is_busy: one.is_busy,
    };
    Terminal::list(all).into_iter().map(one).collect()
}

/// One that says where it leads: "https://github.com@evil.example" doesn't.
fn is_address(text: &str) -> bool {
    let host = text
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next());
    let is_plain = |host: &str| !host.is_empty() && !host.contains(['@', '\\']);
    text.len() <= 1_000 && host.is_some_and(is_plain) && one_line(text, 1_000) == *text
}

/// A path goes back to that machine as it is, so one with something hidden in it is left out rather than changed.
pub(crate) fn folders(all: Folders) -> MachineFolders {
    let is_shown = |path: &String| {
        path.len() <= MAX_PATH && !path.contains(['\n', '\t']) && visible(path) == *path
    };
    let folder = |one: Folder| {
        is_shown(&one.path).then(|| MachineFolder {
            name: one_line(&one.name, 255),
            is_git: one.is_git == Some(true),
            path: one.path,
        })
    };
    let list = |all: Vec<Folder>| all.into_iter().take(Folders::MAX).filter_map(folder);
    MachineFolders {
        path: all.path.filter(is_shown),
        parent: all.parent.filter(is_shown),
        recent: list(all.recent.unwrap_or_default()).collect(),
        is_cut: all.is_cut == Some(true) || all.folders.len() > Folders::MAX,
        folders: list(all.folders).collect(),
        problem: all.problem.map(|problem| one_line(&problem, 300)),
    }
}
