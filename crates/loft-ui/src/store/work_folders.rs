// Changed for Aere Agents: new here.
//! The folders a project works in: what the person changes about them, and whether they are there.

use super::AppStore;
use gpui_kit::Context;
use loft_protocol::{PickedFolder, ProjectId, Request, Response, WorkFolder};
use std::collections::{HashMap, VecDeque};

/// What the engine said of the folders of projects.
#[derive(Default)]
pub(super) struct WorkFolders {
    /// By their paths. `None`: it was asked, and nobody could say yet.
    looks: HashMap<String, Option<Look>>,
    /// The first of them is on its way. The engine is told all the folders, so each waits for the one before, and is made again when another
    /// window's came in between: otherwise one of them would be lost.
    changes: HashMap<ProjectId, VecDeque<Waiting>>,
}

struct Waiting {
    change: FolderChange,
    then: Then,
}

type Then = Box<dyn FnOnce(&mut AppStore, Option<String>, &mut Context<AppStore>)>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Look {
    is_there: bool,
    is_git: bool,
    changed_at_ms: Option<i64>,
}

/// What the person does to one of a project's folders.
#[derive(Clone, Debug)]
pub(crate) enum FolderChange {
    Add {
        path: String,
    },
    Remove {
        path: String,
    },
    /// One that was removed, to where it was.
    PutBack {
        folder: WorkFolder,
        at: usize,
    },
    /// It is somewhere else now.
    Locate {
        path: String,
        now: String,
    },
    /// Each thread gets its own copy, or they all work right in it.
    Copies {
        path: String,
        own_copy: bool,
    },
}

impl FolderChange {
    fn make(self, folders: &mut Vec<PickedFolder>) {
        let at = |path: &str| folders.iter().position(|folder| folder.path == path);
        match self {
            Self::Add { path } => {
                if at(&path).is_none() {
                    let own_copy = None;
                    folders.push(PickedFolder { path, own_copy });
                }
            }
            Self::Remove { path } => folders.retain(|folder| folder.path != path),
            Self::PutBack { folder, at: place } => {
                if at(&folder.path).is_none() {
                    folders.insert(place.min(folders.len()), picked(&folder));
                }
            }
            Self::Locate { path, now } => match (at(&path), at(&now)) {
                (Some(old), None) => folders[old].path = now,
                // It has that one already.
                (Some(old), Some(_)) if path != now => _ = folders.remove(old),
                _ => {}
            },
            Self::Copies { path, own_copy } => {
                if let Some(at) = at(&path) {
                    folders[at].own_copy = Some(own_copy);
                }
            }
        }
    }
}

fn picked(folder: &WorkFolder) -> PickedFolder {
    PickedFolder {
        path: folder.path.clone(),
        own_copy: Some(folder.own_copy),
    }
}

impl AppStore {
    /// `then` hears what the engine says against it, if anything.
    pub(crate) fn change_folder(
        &mut self,
        project_id: ProjectId,
        change: FolderChange,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<String>, &mut Context<Self>) + 'static,
    ) {
        let changes = self.work_folders.changes.entry(project_id.clone());
        let changes = changes.or_default();
        let then = Box::new(then);
        changes.push_back(Waiting { change, then });
        if changes.len() == 1 {
            self.send_folder_change(project_id, cx);
        }
    }

    fn send_folder_change(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        let changes = self.work_folders.changes.get(&project_id);
        let Some(next) = changes.and_then(VecDeque::front) else {
            self.work_folders.changes.remove(&project_id);
            return;
        };
        let change = next.change.clone();
        let Some(project) = self.project(&project_id) else {
            let gone = Err("This project isn\u{2019}t there any more.".to_owned());
            // (Whoever asked for it may be in the middle of something.)
            let this = cx.entity();
            cx.defer(move |cx| {
                this.update(cx, |store, cx| store.folder_changed(project_id, gone, cx))
            });
            return;
        };
        let known = project.folders.clone();
        let mut folders: Vec<_> = known.iter().map(picked).collect();
        change.make(&mut folders);
        let request = Request::EditProject {
            project_id: project_id.clone(),
            name: None,
            folders: Some(folders),
            over: Some(known.clone()),
            icon: None,
        };
        self.request_result(request, cx, move |store, answer, cx| {
            let is_first = !matches!(&answer, Ok(Response::ProjectChanged { .. }));
            if let Ok(Response::Project { project } | Response::ProjectChanged { project }) =
                &answer
            {
                // The next change may come before the engine told everybody. (Another's change since then stays.)
                let mut all = store.workspace.projects.iter_mut();
                if let Some(shown) = all.find(|p| p.id == project_id)
                    && shown.folders == known
                {
                    shown.folders = project.folders.clone();
                }
            }
            if !is_first {
                return store.send_folder_change(project_id, cx);
            }
            let answer = answer.map(|_| ()).map_err(|err| err.message);
            store.folder_changed(project_id, answer, cx);
        });
    }

    /// The change that was on its way is done, or was refused. The next can go.
    fn folder_changed(
        &mut self,
        project_id: ProjectId,
        answer: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let changes = self.work_folders.changes.get_mut(&project_id);
        let Some(done) = changes.and_then(VecDeque::pop_front) else {
            return;
        };
        if self.work_folders.changes[&project_id].is_empty() && answer.is_ok() {
            self.look_at_folders(&project_id, cx);
        }
        self.send_folder_change(project_id, cx);
        (done.then)(self, answer.err(), cx);
        cx.notify();
    }

    /// Ask whether they are there, and when something in them changed.
    pub(crate) fn look_at_folders(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        self.look_at_those(project, |_, _| true, cx);
    }

    /// The same for those nobody asked about yet.
    pub(crate) fn look_at_new_folders(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        self.look_at_those(project, |all, path| !all.looks.contains_key(path), cx);
    }

    fn look_at_those(
        &mut self,
        project: &ProjectId,
        is_meant: impl Fn(&WorkFolders, &str) -> bool,
        cx: &mut Context<Self>,
    ) {
        let folders = self.project(project).map(|project| &project.folders);
        let paths: Vec<_> = (folders.into_iter().flatten())
            .filter(|folder| is_meant(&self.work_folders, &folder.path))
            .map(|folder| folder.path.clone())
            .collect();
        for path in paths {
            self.work_folders.looks.entry(path.clone()).or_default();
            let request = Request::LookAtFolder { path: path.clone() };
            self.request_result(request, cx, move |store, answer, cx| {
                // (Nobody can say while the engine is away.)
                let Ok(Response::Folders { folders }) = answer else {
                    return;
                };
                // What stands in its place may lead elsewhere.
                let found = folders.into_iter().find(|found| found.path == path);
                let look = Look {
                    is_there: found.is_some(),
                    is_git: found.as_ref().is_some_and(|found| found.is_git),
                    changed_at_ms: found.and_then(|found| found.changed_at_ms),
                };
                if store.work_folders.looks.insert(path, Some(look)) != Some(Some(look)) {
                    cx.notify();
                }
            });
        }
    }

    /// The engine looked, and it isn't.
    pub(crate) fn is_folder_missing(&self, path: &str) -> bool {
        let look = self.work_folders.looks.get(path).copied().flatten();
        look.is_some_and(|look| !look.is_there)
    }

    /// The folder as it is now: it may have become a repository since the project got it, and then its threads can have copies of it.
    pub(crate) fn as_found(&self, folder: &WorkFolder) -> WorkFolder {
        let look = self.work_folders.looks.get(&folder.path).copied().flatten();
        WorkFolder {
            is_git: folder.is_git || look.is_some_and(|look| look.is_git),
            ..folder.clone()
        }
    }

    pub(crate) fn folder_changed_at(&self, path: &str) -> Option<i64> {
        self.work_folders.looks.get(path)?.as_ref()?.changed_at_ms
    }
}
