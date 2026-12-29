// Changed for Aere Agents: new here.
//! What the person changes about a project, putting projects away, and the folder of a chat outside projects.

use super::{AppStore, StoreEvent, load_list};
use gpui_kit::Context;
use loft_protocol::{NewIcon, Project, ProjectId, Request, Response, ThreadId};
use std::cmp::Reverse;
use std::path::Path;

/// So many folders are offered again.
const RECENT: usize = 5;
/// In the window's own file: how new chats work in a folder, once the person picked "Your files".
pub(super) const FOLDER_MODE: &str = "chats_work_in";
const YOUR_FILES: &str = "your_files";

/// Whether new chats get a copy of their own of a folder with saved versions.
pub(super) struct CopiesOwn(pub bool);

impl CopiesOwn {
    pub fn load(paths: &loft_config::Paths) -> Self {
        let said = load_list::<String>(paths, FOLDER_MODE);
        Self(!said.iter().any(|mode| mode == YOUR_FILES))
    }

    pub fn saved(&self) -> Vec<&'static str> {
        match self.0 {
            true => vec![],
            false => vec![YOUR_FILES],
        }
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
        self.request(request, cx, move |store, _, cx| {
            if opens {
                store.open_project(project_id, cx);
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

    /// The folders chats outside projects worked in last, then the projects', each once.
    pub(crate) fn recent_folders(&self) -> Vec<String> {
        let mut chats: Vec<_> = (self.workspace.threads.iter())
            .filter_map(|thread| Some((thread.created_at_ms, thread.folder.as_ref()?)))
            .collect();
        chats.sort_by_key(|(at, _)| Reverse(*at));
        let mut projects: Vec<&Project> = self.workspace.projects.iter().collect();
        projects.sort_by_key(|project| Reverse(project.created_at_ms));
        let theirs = projects.into_iter().flat_map(|p| &p.folders);
        let all = (chats.into_iter().map(|(_, folder)| folder)).chain(theirs.map(|f| &f.path));
        let mut recent: Vec<String> = Vec::new();
        for folder in all {
            if recent.len() == RECENT {
                break;
            }
            if !recent.contains(folder) && (self.is_elsewhere() || Path::new(folder).is_dir()) {
                recent.push(folder.clone());
            }
        }
        recent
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
            && own_copy != self.copies_own.0
        {
            self.copies_own.0 = own_copy;
            self.save_sidebar();
        }
        let request = Request::SetChatFolder {
            thread_id,
            own_copy: folder.is_some() && self.copies_own.0,
            folder,
        };
        self.request(request, cx, |_, _, _| {});
    }
}
