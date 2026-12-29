// Changed for Aere Agents: new here.
//! What the person changes about a project, putting projects away, and the folder of a chat outside projects.

use super::{AppStore, Outgoing, StoreEvent, load_list};
use gpui_kit::Context;
use loft_protocol::{NewIcon, Project, ProjectId, Request, Response, Thread, ThreadId};
use std::collections::{HashMap, HashSet};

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
    /// Chats whose folder the engine was asked to change and hasn't yet, with what was picked since.
    placing: HashMap<ThreadId, Option<Place>>,
    /// Sent meanwhile: it goes once the chat is there, for its agent would start in the folder before.
    waits: HashMap<ThreadId, Waiting>,
}

struct Waiting {
    message: Outgoing,
    /// What is in the message box now.
    typed: String,
}

impl Waiting {
    /// The chat's draft meanwhile: whoever quits finds it all there again.
    fn draft(&self) -> String {
        joined([&self.message.text, &self.typed])
    }
}

/// One below the other.
fn joined(texts: [&String; 2]) -> String {
    let texts = texts.into_iter().filter(|text| !text.trim().is_empty());
    let texts: Vec<&str> = texts.map(|text| text.as_str()).collect();
    texts.join("\n\n")
}

/// A folder, or none, and whether it is worked on in a copy.
type Place = (Option<String>, bool);

impl ChatFolders {
    /// `is_elsewhere`: the window shows another computer, whose folders aren't those that this one's file has.
    pub fn load(paths: &loft_config::Paths, is_elsewhere: bool) -> Self {
        let said = load_list::<String>(paths, FOLDER_MODE);
        let mut recent = match is_elsewhere {
            true => vec![],
            false => load_list::<String>(paths, FOLDERS),
        };
        recent.truncate(RECENT);
        Self {
            copies_own: !said.iter().any(|mode| mode == YOUR_FILES),
            recent,
            placing: HashMap::new(),
            waits: HashMap::new(),
        }
    }

    pub fn mode(&self) -> Vec<&'static str> {
        match self.copies_own {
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
            over: None,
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

    /// What the window's file is to have of them.
    pub(super) fn kept_folders(&self) -> Vec<String> {
        match self.remote {
            Some(_) => load_list(&self.paths, FOLDERS),
            None => self.chat_folders.recent.clone(),
        }
    }

    /// A chat outside projects that the person began in a folder, here or from another machine.
    pub(super) fn notes_folder(&mut self, chat: &Thread) {
        let is_persons =
            chat.parent.is_none() && chat.automation_id.is_none() && chat.role.is_none();
        let is_outside = (self.project(&chat.project_id)).is_some_and(|p| self.is_chats(p));
        if let Some(folder) = chat.folder.as_deref().filter(|_| is_persons && is_outside) {
            self.picked_folder(folder);
        }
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
        self.chat_folders.placing.contains_key(thread)
    }

    /// Keeps `message` until the chat is where it is to work, if that isn't settled yet. Else it comes back.
    pub(super) fn once_placed(
        &mut self,
        thread: &ThreadId,
        message: Outgoing,
        cx: &mut Context<Self>,
    ) -> Option<Outgoing> {
        if !self.is_placing(thread) {
            return Some(message);
        }
        match self.chat_folders.waits.get_mut(thread) {
            // Only one can begin a chat.
            Some(Waiting { message: first, .. }) => {
                first.text = joined([&first.text, &message.text]);
                first.images.extend(message.images);
            }
            None => {
                let typed = String::new();
                let waiting = Waiting { message, typed };
                self.chat_folders.waits.insert(thread.clone(), waiting);
            }
        }
        // It has just left the box.
        self.set_draft(thread.clone(), String::new(), cx);
        None
    }

    /// What is kept as the draft of a chat with `typed` in its message box.
    pub(super) fn draft_of(&mut self, thread: &ThreadId, typed: String) -> String {
        match self.chat_folders.waits.get_mut(thread) {
            Some(waiting) => {
                waiting.typed = typed;
                waiting.draft()
            }
            None => typed,
        }
    }

    /// Something was sent in it, which hasn't gone yet: it is nobody's empty chat.
    pub(super) fn begins_once_placed(&self, thread: &ThreadId) -> bool {
        self.chat_folders.waits.contains_key(thread)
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
        let own_copy = folder.is_some() && self.chat_folders.copies_own;
        // One after the other: the engine keeps no order, and the last pick counts.
        match self.chat_folders.placing.get_mut(&thread_id) {
            Some(next) => *next = Some((folder, own_copy)),
            None => self.places_chat(thread_id, (folder, own_copy), cx),
        }
    }

    fn places_chat(
        &mut self,
        thread_id: ThreadId,
        (folder, own_copy): Place,
        cx: &mut Context<Self>,
    ) {
        let request = Request::SetChatFolder {
            thread_id: thread_id.clone(),
            own_copy,
            folder,
        };
        self.chat_folders.placing.insert(thread_id.clone(), None);
        self.request_result(request, cx, move |store, answer, cx| {
            if let Some(Some(next)) = store.chat_folders.placing.remove(&thread_id) {
                return store.places_chat(thread_id, next, cx);
            }
            let waited = store.chat_folders.waits.remove(&thread_id);
            let is_there = answer.is_ok();
            match answer {
                Ok(Response::Thread { thread }) => {
                    if let Some(folder) = &thread.folder {
                        store.picked_folder(folder);
                    }
                }
                Ok(_) => {}
                Err(err) => store.fail(err.message, cx),
            }
            match waited.map(|waiting| waiting.message) {
                Some(message) if is_there => store.send_outgoing(thread_id, message, cx),
                Some(message) => store.give_back(thread_id, message, cx),
                None => {}
            }
            cx.notify();
        });
    }
}
