//! The projects and chats of this machine, as the engine says them, and the list a device gets.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use aere_wire::{Id, Project as WireProject, Thread as WireThread};
use loft_protocol::project_models::Seat;
use loft_protocol::{
    Event, EventEnvelope, ItemBody, ItemStatus, Project, ProjectId, RuntimeRequest, Snapshot,
    Thread, ThreadId, ThreadStatus, TurnId, WorkFolder, picture_kind,
};

use crate::asks::Asks;
use crate::chat::{ASLEEP, title, wire_id};
use crate::engine::Engine;
use crate::settings::{Agents, begins_with};
use crate::text::{agent_name, one_line};

/// A bigger picture stays here, and the device draws a stamp.
const MAX_PICTURE: u64 = 100_000;
/// Resolved threads of one project, and chats outside projects.
const MAX_RESOLVED: usize = 50;
const MAX_CHATS: usize = 200;
const MAX_WORDS: usize = 160;

#[derive(Default)]
pub(crate) struct Work {
    seq: u64,
    pub projects: Vec<Project>,
    pub threads: HashMap<ThreadId, Thread>,
    /// The project of the chats outside projects.
    chats: Option<ProjectId>,
    pub asks: Asks,
    /// What each agent said last.
    words: HashMap<ThreadId, String>,
    /// Ended, and nobody looked at it on a device since.
    unseen: HashSet<ThreadId>,
    /// The turn that began last. Something of an earlier one can change long after it ended.
    last_turn: HashMap<ThreadId, TurnId>,
    /// The projects' pictures as they travel, by the file each is in. It gets another name with every other picture.
    pictures: HashMap<String, Option<String>>,
}

impl Work {
    /// Everything anew. What was seen and said stays, and so do answers to some of several questions. `open` was asked for after the
    /// snapshot was made: what changed in between comes once more.
    pub fn load(&mut self, snapshot: Snapshot, open: Vec<RuntimeRequest>, engine: &dyn Engine) {
        let Snapshot::Workspace {
            seq,
            projects,
            threads,
            ..
        } = snapshot
        else {
            return;
        };
        self.seq = seq;
        self.chats = projects
            .iter()
            .find(|project| engine.is_chats(project))
            .map(|project| project.id.clone());
        self.projects = projects;
        self.read_pictures();
        self.threads = threads
            .into_iter()
            .map(|thread| (thread.id.clone(), thread))
            .collect();
        self.words.retain(|id, _| self.threads.contains_key(id));
        self.unseen.retain(|id| self.threads.contains_key(id));
        self.last_turn.retain(|id, _| self.threads.contains_key(id));
        self.asks.load(open);
    }

    pub fn threads_of(&self, project: &ProjectId) -> Vec<ThreadId> {
        let its = self.threads.values().filter(|it| it.project_id == *project);
        its.map(|thread| thread.id.clone()).collect()
    }

    fn forget(&mut self, thread: &ThreadId) {
        self.threads.remove(thread);
        self.words.remove(thread);
        self.unseen.remove(thread);
        self.last_turn.remove(thread);
        self.asks.remove(thread);
    }

    /// Returns whether the list may look different. `is_watched`: a device shows that chat now.
    pub fn hear(
        &mut self,
        envelope: &EventEnvelope,
        engine: &dyn Engine,
        is_watched: bool,
    ) -> bool {
        // One that the snapshot had already.
        if envelope.seq <= self.seq {
            return false;
        }
        match &envelope.event {
            Event::ProjectAdded { project }
            | Event::ProjectUpdated { project }
            | Event::ProjectBack { project } => {
                if engine.is_chats(project) {
                    self.chats = Some(project.id.clone());
                }
                match self.projects.iter_mut().find(|one| one.id == project.id) {
                    Some(one) => one.clone_from(project),
                    None => self.projects.push(project.clone()),
                }
                self.read_pictures();
            }
            Event::ProjectRemoved { project_id } => {
                self.projects.retain(|project| project.id != *project_id);
            }
            // Its threads go with it, and nothing more is said of them.
            Event::ProjectAside { project_id } => {
                self.projects.retain(|project| project.id != *project_id);
                for thread in self.threads_of(project_id) {
                    self.forget(&thread);
                }
            }
            Event::ThreadCreated { thread }
            | Event::ThreadUpdated { thread }
            | Event::ThreadBack { thread } => {
                self.threads.insert(thread.id.clone(), thread.clone());
            }
            Event::ThreadDeleted { thread_id } | Event::ThreadAside { thread_id } => {
                self.forget(thread_id);
            }
            Event::TurnUpdated { turn } if turn.status.is_terminal() => {
                let last = self.last_turn.get(&turn.thread_id);
                let is_last = last.is_none_or(|last| *last == turn.id);
                return is_last && !is_watched && self.unseen.insert(turn.thread_id.clone());
            }
            Event::TurnStarted { turn } => {
                self.last_turn
                    .insert(turn.thread_id.clone(), turn.id.clone());
                return self.unseen.remove(&turn.thread_id);
            }
            Event::ItemUpserted { item } => {
                let ItemBody::AssistantMessage { text } = &item.body else {
                    return false;
                };
                if item.status == ItemStatus::InProgress || item.parent_id.is_some() {
                    return false;
                }
                let words = one_line(text, MAX_WORDS);
                if words.is_empty() {
                    return false;
                }
                self.words.insert(item.thread_id.clone(), words);
            }
            Event::RequestOpened { request } | Event::RequestUpdated { request } => {
                return self.asks.put(request);
            }
            _ => return false,
        }
        true
    }

    /// Small files of Aere's own.
    fn read_pictures(&mut self) {
        let files: HashSet<&String> = self
            .projects
            .iter()
            .filter_map(|it| it.icon.as_ref())
            .collect();
        self.pictures.retain(|file, _| files.contains(file));
        for file in files {
            if !self.pictures.contains_key(file) {
                self.pictures.insert(file.clone(), picture(file));
            }
        }
    }

    /// Its stamp's name or its picture, as today's apps write them.
    fn icon(&self, project: &Project) -> Option<String> {
        match &project.icon {
            None => Some(project.stamp.name()),
            // (One that can't travel leaves the stamp that stands behind it.)
            Some(file) => {
                let picture = self.pictures.get(file).cloned().flatten();
                picture.or_else(|| Some(project.stamp.name()))
            }
        }
    }

    /// Returns whether it was unseen.
    pub fn saw(&mut self, thread: &ThreadId) -> bool {
        self.unseen.remove(thread)
    }

    pub fn is_unseen(&self, thread: &ThreadId) -> bool {
        self.unseen.contains(thread)
    }

    /// As a device names it: [`Id::NO_PROJECT`] for one outside projects.
    pub fn project_of(&self, thread: &Thread) -> Id {
        self.place(&thread.project_id)
    }

    /// `None`: nobody has opened it yet.
    pub fn coordinator(&self, project: &ProjectId) -> Option<&Thread> {
        let mut threads = self.threads.values();
        threads.find(|thread| thread.is_coordinator() && thread.project_id == *project)
    }

    pub fn is_plain(&self, thread: &Thread) -> bool {
        self.chats.as_ref() == Some(&thread.project_id)
    }

    /// One that a device was told about.
    pub fn project(&self, id: &str) -> Option<&Project> {
        self.shown_projects()
            .find(|project| project.id.as_str() == id)
    }

    /// Those that were put away, by their names.
    pub fn archived(&self) -> Vec<WireProject> {
        let away = self.projects.iter().filter(|project| project.is_archived);
        let mut away: Vec<_> = away
            .filter(|project| self.chats.as_ref() != Some(&project.id))
            .map(|project| WireProject {
                id: wire_id(project.id.as_str()),
                name: one_line(&project.name, 200),
                icon: self.icon(project),
                folder_line: String::new(),
                profile: None,
                needs_you: 0,
                coordinator: None,
                threads: Vec::new(),
                thread_agent: None,
                thread_models: None,
                coordinator_models: None,
                is_muted: None,
            })
            .collect();
        away.sort_by_cached_key(|project| (project.name.to_lowercase(), project.id));
        away
    }

    /// One of those too.
    pub fn any_project(&self, id: &str) -> Option<&Project> {
        let mut all = self.projects.iter();
        all.find(|project| project.id.as_str() == id && self.chats.as_ref() != Some(&project.id))
    }

    /// The project of the chats outside projects. `None`: there was no such chat yet.
    pub fn chats(&self) -> Option<&ProjectId> {
        self.chats.as_ref()
    }

    /// As a device names that project.
    pub fn place(&self, project: &ProjectId) -> Id {
        if self.chats() == Some(project) {
            Id::NO_PROJECT
        } else {
            wire_id(project.as_str())
        }
    }

    pub fn shown_projects(&self) -> impl Iterator<Item = &Project> {
        self.projects
            .iter()
            .filter(|project| self.chats.as_ref() != Some(&project.id) && !project.is_archived)
    }

    /// The folders used here, in front those used last.
    pub fn recent(&self) -> Vec<PathBuf> {
        let used = |project: &Project| {
            let threads = self.threads.values();
            let of_it = threads.filter(|thread| thread.project_id == project.id);
            let last = of_it.map(|thread| thread.updated_at_ms).max();
            last.unwrap_or(project.created_at_ms)
        };
        let of_projects = self.shown_projects().flat_map(|project| {
            let used = used(project);
            project.folders.iter().map(move |one| (used, &one.path))
        });
        let of_chats = self.threads.values().filter(|thread| self.is_plain(thread));
        let of_chats =
            of_chats.filter_map(|chat| Some((chat.updated_at_ms, chat.folder.as_ref()?)));
        let mut folders: Vec<_> = of_projects.chain(of_chats).collect();
        folders.sort_by_key(|(used, folder)| (std::cmp::Reverse(*used), *folder));
        let mut seen = HashSet::new();
        folders.retain(|(_, folder)| seen.insert(*folder));
        folders
            .into_iter()
            .map(|(_, it)| PathBuf::from(it))
            .collect()
    }

    /// The projects, and the chats outside them.
    pub fn list(&self, agents: &Agents) -> (Vec<WireProject>, Vec<WireThread>) {
        let mut by_project: HashMap<&ProjectId, Vec<&Thread>> = HashMap::new();
        for thread in self.threads.values().filter(|thread| is_begun(thread)) {
            by_project
                .entry(&thread.project_id)
                .or_default()
                .push(thread);
        }
        let mut of = |project: &ProjectId| by_project.remove(project).unwrap_or_default();
        let projects = self.shown_projects().map(|project| {
            let mut threads = of(&project.id);
            threads.sort_by(|a, b| (a.created_at_ms, &a.id).cmp(&(b.created_at_ms, &b.id)));
            let coordinator = threads.iter().find(|thread| thread.is_coordinator());
            let coordinator = coordinator.map(|thread| self.row(thread));
            threads.retain(|thread| !thread.is_coordinator());
            let is_resolved = |thread: &&Thread| self.is_resolved(thread);
            let (resolved, open): (Vec<_>, Vec<_>) = threads.into_iter().partition(is_resolved);
            let resolved = &resolved[resolved.len().saturating_sub(MAX_RESOLVED)..];
            let threads: Vec<_> = open
                .iter()
                .chain(resolved)
                .map(|one| self.row(one))
                .collect();
            let rows = threads.iter().chain(&coordinator);
            WireProject {
                id: wire_id(project.id.as_str()),
                name: one_line(&project.name, 200),
                icon: self.icon(project),
                folder_line: one_line(&folder_line(&project.folders), 160),
                profile: None,
                needs_you: rows.filter(|row| row.group == "needsYou").count() as i64,
                coordinator,
                threads,
                thread_agent: project.defaults.agent.as_ref().map(ToString::to_string),
                thread_models: begins_with(project, Seat::Threads, agents),
                coordinator_models: begins_with(project, Seat::Coordinator, agents),
                is_muted: project.is_muted.then_some(true),
            }
        });
        let projects = projects.collect();
        let mut chats = self.chats.as_ref().map(of).unwrap_or_default();
        // The newest first.
        chats.sort_by(|a, b| (b.updated_at_ms, &b.id).cmp(&(a.updated_at_ms, &a.id)));
        chats.retain(|chat| !self.is_resolved(chat));
        chats.truncate(MAX_CHATS);
        (
            projects,
            chats.into_iter().map(|one| self.row(one)).collect(),
        )
    }

    /// With a question open it waits for the person, whatever it said before.
    fn is_resolved(&self, thread: &Thread) -> bool {
        thread.status == ThreadStatus::Archived
            || thread.is_resolved() && self.asks.of(&thread.id).is_empty()
    }

    fn row(&self, thread: &Thread) -> WireThread {
        let ask = self.asks.of(&thread.id).first();
        // The coordinator's chat is the project's own: it is never one to look through.
        let is_unseen = self.is_unseen(&thread.id) && !thread.is_coordinator();
        let said = self.words.get(&thread.id).cloned();
        let doing = |otherwise: &str| {
            let its_own = thread
                .doing
                .as_ref()
                .map(|doing| one_line(&doing.text, MAX_WORDS));
            let its_own = its_own.filter(|line| !line.is_empty());
            ("working", its_own.unwrap_or_else(|| otherwise.to_owned()))
        };
        let (group, line) = if let Some(ask) = ask {
            ("needsYou", format!("Needs you \u{00B7} {}", ask.words()))
        } else if self.is_resolved(thread) {
            ("resolved", "Resolved".into())
        } else {
            match thread.status {
                ThreadStatus::WaitingApproval => ("needsYou", "Needs you".to_owned()),
                ThreadStatus::Error if thread.limit.is_some() => {
                    ("needsYou", "Its plan\u{2019}s limit is reached".into())
                }
                ThreadStatus::Error => ("needsYou", "It stopped with a problem".into()),
                ThreadStatus::Running => doing("Working\u{2026}"),
                ThreadStatus::Idle if thread.is_waiting() => {
                    doing("Working in the background\u{2026}")
                }
                ThreadStatus::Idle | ThreadStatus::Archived => {
                    let group = if is_unseen { "review" } else { "idle" };
                    (group, said.unwrap_or_else(|| ASLEEP.into()))
                }
            }
        };
        let id = wire_id(thread.id.as_str());
        let pull = thread.pull_request.as_ref().map(|pull| pull.url.clone());
        WireThread {
            id,
            label: thread.number().map(|number| format!("t{number}")),
            title: title(thread),
            agent: thread.harness.to_string(),
            agent_name: agent_name(thread.harness.as_str()),
            group: group.into(),
            line,
            since: Some(thread.updated_at_ms as f64 / 1_000.0),
            question: ask.map(|ask| format!("{id}|{}", ask.id())),
            is_unseen: is_unseen.then_some(true),
            branch: thread.workspace.branch().map(|name| one_line(name, 200)),
            pulls: pull.map(|url| vec![url]),
            merge: None,
        }
    }
}

/// A thread that somebody only opened, with nothing said in it yet, is that window's own.
fn is_begun(thread: &Thread) -> bool {
    thread.is_started() || !matches!(thread.status, ThreadStatus::Idle | ThreadStatus::Archived)
}

/// Words, never a path.
fn folder_line(folders: &[WorkFolder]) -> String {
    match folders {
        [] => "No folder \u{00B7} a scratch folder".into(),
        [one] if !one.is_git => one.name().into(),
        [one] if one.own_copy => format!("{} \u{00B7} own copy per thread", one.name()),
        [one] => format!("{} \u{00B7} works in the folder", one.name()),
        several => format!("{} folders", several.len()),
    }
}

/// The picture in `file` as it travels, if it is a small one.
fn picture(file: &str) -> Option<String> {
    use base64::Engine as _;
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let file = std::fs::File::open(file).ok()?;
    file.take(MAX_PICTURE + 1).read_to_end(&mut bytes).ok()?;
    let is_fine = picture_kind(&bytes).is_some() && bytes.len() as u64 <= MAX_PICTURE;
    let data = is_fine.then(|| base64::engine::general_purpose::STANDARD.encode(bytes))?;
    Some(format!("picture\n{data}"))
}
