// Changed for Aere Agents: new here.
//! What the person changes about a project, putting projects away, and the folder of a chat outside projects.

use super::{AppStore, StoreEvent, load_list};
use gpui_kit::Context;
use loft_protocol::{NewIcon, Project, ProjectId, Request, Response, ThreadId};
use std::collections::HashSet;

/// So many folders are offered again.
const RECENT: usize = 5;
/// In the window's own file: how new chats work in a folder, once the person picked "Your files".
pub(super) const FOLDER_MODE: &str = "chats_work_in";
const YOUR_FILES: &str = "your_files";
/// There too: the folders picked last.
pub(super) const FOLDERS: &str = "folders_picked";

/// Where chats outside projects work.
pub(super) struct ChatFolders {
    /// Whether new chats get a copy of their own of a folder with saved versions.
    copies_own: bool,
    /// The ones picked last, the newest first.
    recent: Vec<String>,
    /// Chats whose folder the engine was asked to change and hasn't yet.
    placing: HashSet<ThreadId>,
}

impl ChatFolders {
    pub fn load(paths: &loft_config::Paths) -> Self {
        let said = load_list::<String>(paths, FOLDER_MODE);
        let mut recent = load_list::<String>(paths, FOLDERS);
        recent.truncate(RECENT);
        Self {
            copies_own: !said.iter().any(|mode| mode == YOUR_FILES),
            recent,
            placing: HashSet::new(),
        }
    }

    pub fn mode(&self) -> Vec<&'static str> {
        match self.copies_own {
            true => vec![],
            false => vec![YOUR_FILES],
        }
    }

    pub fn recent(&self) -> &[String] {
        &self.recent
    }
}

impl AppStore {
    pub(crate) fn project(&self, id: &ProjectId) -> Option<&Project> {
        self.workspace.projects.iter().find(|p| &p.id == id)
    }

    /// The projects that were put away, by name.
    pub(crate) fn archived_projects(&self) -> Vec<&Project> {
        let mut away: Vec<&Project> = (self.workspace.projects.iter())
            .filter(|p| p.is_archived && !self.is_chats(p))
            .collect();
        away.sort_by_cached_key(|p| p.name.to_lowercase());
        away
    }

    /// The project's page can be read, but nothing goes on in it.
    pub(crate) fn is_put_away(&self, thread: &ThreadId) -> bool {
        (self.workspace.thread(thread))
            .and_then(|thread| self.project(&thread.project_id))
            .is_some_and(|project| project.is_archived)
    }

    /// What the window's own file has for this.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn kept(&self, key: &str) -> Vec<String> {
        load_list(&self.paths, key)
    }

    /// The projects that were put away.
    pub(crate) fn away(&self) -> HashSet<&ProjectId> {
        let away = self.workspace.projects.iter().filter(|p| p.is_archived);
        away.map(|p| &p.id).collect()
    }

    pub(crate) fn change_project_icon(
        &mut self,
        project_id: ProjectId,
        icon: NewIcon,
        cx: &mut Context<Self>,
    ) {
        let change = Request::EditProject {
            project_id,
            name: None,
            folders: None,
            icon: Some(icon),
        };
        self.request(change, cx, |_, _, _| {});
    }

    pub(crate) fn archive_project(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        let request = Request::ArchiveProject {
            project_id,
            archived: true,
        };
        self.request(request, cx, |store, answer, cx| {
            if let Response::Project { project } = answer {
                let name = &project.name;
                let words =
                    format!("{name} is archived. Find it under Archived at the end of Projects.");
                store.tell(words, cx);
            }
        });
    }

    pub(crate) fn bring_back_project(
        &mut self,
        project_id: ProjectId,
        opens: bool,
        cx: &mut Context<Self>,
    ) {
        let request = Request::ArchiveProject {
            project_id: project_id.clone(),
            archived: false,
        };
        self.request(request, cx, move |store, answer, cx| {
            if opens {
                store.open_project(project_id, cx);
            } else if let Response::Project { project } = answer {
                store.tell(format!("{} is back.", project.name), cx);
            }
        });
    }

    /// Something the person asked for is done.
    pub(crate) fn tell(&mut self, message: String, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::Notify {
            message,
            error: false,
        });
    }

    /// The folders the person picked last, the newest first.
    pub(crate) fn recent_folders(&self) -> Vec<String> {
        self.chat_folders.recent.clone()
    }

    /// The projects' folders, the newest project's first.
    pub(crate) fn projects_folders(&self) -> Vec<String> {
        let mut projects: Vec<&Project> = self.workspace.projects.iter().collect();
        projects.sort_by_key(|project| std::cmp::Reverse(project.created_at_ms));
        let folders = projects.into_iter().flat_map(|p| &p.folders);
        folders.map(|folder| folder.path.clone()).collect()
    }

    /// The person picked this folder: it is offered again.
    pub(crate) fn picked_folder(&mut self, path: &str) {
        let recent = &mut self.chat_folders.recent;
        if recent.first().is_some_and(|first| first == path) {
            return;
        }
        recent.retain(|it| it != path);
        recent.insert(0, path.to_owned());
        recent.truncate(RECENT);
        self.save_sidebar();
    }

    /// Where it works isn't settled yet.
    pub(crate) fn is_placing(&self, thread: &ThreadId) -> bool {
        self.chat_folders.placing.contains(thread)
    }

    /// Where a chat that hasn't begun works. `own_copy` is what the person picked, which new chats keep to.
    pub(crate) fn set_chat_folder(
        &mut self,
        thread_id: ThreadId,
        folder: Option<String>,
        own_copy: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if let Some(own_copy) = own_copy
            && own_copy != self.chat_folders.copies_own
        {
            self.chat_folders.copies_own = own_copy;
            self.save_sidebar();
        }
        let request = Request::SetChatFolder {
            thread_id: thread_id.clone(),
            own_copy: folder.is_some() && self.chat_folders.copies_own,
            folder,
        };
        self.chat_folders.placing.insert(thread_id.clone());
        self.request_result(request, cx, move |store, answer, cx| {
            store.chat_folders.placing.remove(&thread_id);
            match answer {
                Ok(Response::Thread { thread }) => {
                    if let Some(folder) = &thread.folder {
                        store.picked_folder(folder);
                    }
                }
                Ok(_) => {}
                Err(err) => store.fail(err.message, cx),
            }
            cx.notify();
        });
    }
}
