// Changed for Aere Agents: new here.
//! The chat's own folders (`crate::chat_folders`), as the agent that runs has
//! them and as the next one gets them.

use super::{Setup, ThreadActor};
use crate::CoreResult;
use crate::chat_folders::{
    Change, Maker, Making, bad, conflict, copies_added, place_in, wants_copy,
};
use crate::deleting::one_line;
use crate::fetches::Remotes;
use crate::worktrees::{blocking, slug_or};
use loft_protocol::{
    AddedFolder, ErrorBody, ErrorCode, Event, ItemBody, ItemStatus, MAX_PROJECT_FOLDERS,
    NoticeLevel, Response, Thread, ThreadWorkspace, folder_name,
};
use std::path::Path;
use std::sync::Arc;

impl ThreadActor {
    /// `ThreadCmd::Folders`
    pub(super) fn change_folders(&mut self, change: Change) -> CoreResult<Response> {
        let before = self.thread.added.clone();
        let is_changed = self.put_change(change)?;
        if self.thread.added == before {
            return self.answer_thread();
        }
        if is_changed && self.session.is_some() {
            // Ended by the loop, at once if it has nothing to do.
            self.session_flow.rests_soon = true;
        }
        if let Err(err) = self.save_thread() {
            self.thread.added = before;
            return Err(err);
        }
        self.answer_thread()
    }

    fn answer_thread(&self) -> CoreResult<Response> {
        Ok(Response::Thread {
            thread: self.thread.clone(),
        })
    }

    /// Whether the agent has to start anew for it.
    fn put_change(&mut self, change: Change) -> CoreResult<bool> {
        let waits = self.session.is_some() && !self.can_rest();
        let added = &mut self.thread.added;
        let not_there = || ErrorBody::new(ErrorCode::NotFound, "the chat doesn't have this folder");
        match change {
            Change::Add(folder) => {
                if let Some(there) = added.iter_mut().find(|f| f.path == folder.path) {
                    // It was on its way out: it stays as it is. (The agent
                    // that runs has it still, if it ever did.)
                    if there.leaves {
                        (there.leaves, there.waits) = (false, waits && !there.is_used);
                        there.is_projects = false;
                    }
                    return Ok(false);
                }
                if added.iter().filter(|f| !f.leaves).count() >= MAX_PROJECT_FOLDERS {
                    return Err(bad(format!(
                        "a chat has at most {MAX_PROJECT_FOLDERS} folders"
                    )));
                }
                added.push(AddedFolder { waits, ..*folder });
                Ok(true)
            }
            Change::Copies { path, own_copy } => {
                let folder = added.iter_mut().find(|f| f.path == path && !f.leaves);
                let folder = folder.ok_or_else(not_there)?;
                if own_copy && !folder.is_git {
                    return Err(bad("copies need a git project"));
                }
                if folder.own_copy != own_copy && (folder.is_used || folder.copy.is_some()) {
                    return Err(conflict("a chat goes on in a folder as it began there"));
                }
                if folder.own_copy == own_copy {
                    return Ok(false);
                }
                folder.own_copy = own_copy;
                // (An agent may run without it, when its copy couldn't be made.)
                folder.waits = waits;
                self.not_copied.remove(&path);
                Ok(true)
            }
            Change::Remove { path } => {
                let folder = added.iter_mut().find(|f| f.path == path && !f.leaves);
                let folder = folder.ok_or_else(not_there)?;
                (folder.leaves, folder.waits) = (true, waits);
                Ok(true)
            }
            Change::IsProjects { path } => {
                let folder = added.iter_mut().find(|f| f.path == path && !f.leaves);
                folder.ok_or_else(not_there)?.is_projects = true;
                Ok(false)
            }
        }
    }

    /// No agent runs that has the folders as they were: those that were to
    /// come are in, and those that were to go are out.
    pub(super) fn folders_are_in(&mut self) {
        if !self.thread.added.iter().any(|f| f.waits || f.leaves) {
            return;
        }
        let before = self.thread.added.clone();
        let mut gone = self.thread.clone();
        gone.added.retain(|folder| folder.leaves);
        self.thread.added.retain(|folder| !folder.leaves);
        for folder in &mut self.thread.added {
            folder.waits = false;
        }
        if let Err(err) = self.save_thread() {
            // Looked at again after whatever comes next.
            self.thread.added = before;
            tracing::warn!(thread = %self.thread.id, err = %err.message, "save a chat's folders");
            return;
        }
        self.settle(gone);
    }

    /// `gone` has the folders that aren't the chat's any more.
    fn settle(&self, gone: Thread) {
        let (core, copies) = (self.core.clone(), copies_added(&gone));
        if gone.added.is_empty() {
            return;
        }
        tokio::spawn(async move {
            core.let_go_of_starts(&gone.added).await;
            if !copies.is_empty() {
                core.settle_added(&gone, copies).await;
            }
        });
    }

    /// The copies of folders that aren't among the added ones any more go.
    pub(super) fn settle_what_went(&self, mut before: Thread) {
        let has = |path: &String| self.thread.added.iter().any(|f| f.path == *path);
        before.added.retain(|folder| !has(&folder.path));
        self.settle(before);
    }

    /// Whether a copy of an added folder isn't there yet.
    fn lacks_copies(&self) -> bool {
        self.thread.added.iter().any(wants_copy)
    }

    /// Whether no turn had one of the added folders yet.
    pub(super) fn has_unused(&self) -> bool {
        self.thread.added_folders().any(|folder| !folder.is_used)
    }

    /// The chat as its agent gets it. Started for a question alone, it has
    /// only what it had: the person can take out again what is new, and then
    /// it was never open to an agent.
    pub(super) fn as_it_starts(&self) -> Thread {
        let mut thread = self.thread.clone();
        if self.session_flow.folders_left {
            thread.added.retain(|folder| folder.is_used);
        }
        thread
    }

    /// What the copies of added folders want run first, one after the other.
    pub(super) fn added_setup(&self) -> Option<Setup> {
        let mut added = self.thread.added.iter();
        added.find_map(|folder| {
            let is_there = folder.own_copy && !folder.leaves && folder.copy.is_some();
            let command = folder.setup.clone().filter(|_| is_there)?;
            let of = Some(folder.path.clone());
            Some(Setup { command, of })
        })
    }

    pub(super) fn added_is_set_up(&mut self, path: &str) -> CoreResult<()> {
        let mut added = self.thread.added.iter_mut();
        if let Some(folder) = added.find(|folder| folder.path == path) {
            folder.setup = None;
        }
        self.save_thread()
    }

    /// Where a setup runs: in the copy it is for.
    pub(super) fn setup_place(&self, setup: &Setup) -> String {
        let mut added = self.thread.added.iter();
        let of = added.find(|folder| Some(&folder.path) == setup.of.as_ref());
        let copy = of.and_then(|folder| folder.copy.as_ref());
        copy.map_or(&self.thread.cwd, |copy| &copy.path).clone()
    }

    /// Makes the copies of added folders that aren't there, before an agent
    /// starts. `words`: what the chat begins with, if it does.
    pub(super) async fn make_copies(&mut self, words: Option<&str>) {
        if self.session.is_some() {
            return;
        }
        self.session_flow.folders_left = false;
        self.folders_are_in();
        if !self.lacks_copies() {
            return;
        }
        let env = self.core.env_async().await;
        let maker = Arc::new(Maker {
            dir: self.core.opts().worktrees_dir.clone(),
            prefix: self.core.config().worktrees.branch_prefix.clone(),
            slug: self.slug(words),
            remotes: Remotes::new(env),
            private: self.core.private_dir(),
        });
        let _lets = self.core.filters_by_mode(&self.thread).await;
        let (mut says, mut starts) = (Vec::new(), Vec::new());
        for at in 0..self.thread.added.len() {
            if !wants_copy(&self.thread.added[at]) {
                continue;
            }
            let _one_by_one = self.core.added_copies.lock().await;
            let (maker, folder) = (maker.clone(), self.thread.added[at].clone());
            let name = one_line(folder_name(&folder.path));
            let made = blocking(move || maker.make(&folder)).await;
            let folder = &mut self.thread.added[at];
            match made {
                Ok(Making::Made(made)) => {
                    folder.setup = made.setup;
                    says.extend(made.says.iter().map(|text| format!("{name}: {text}")));
                    folder.copy = Some(made.copy);
                    // (Its branch keeps that commit now.)
                    starts.push(folder.clone());
                    folder.from = None;
                }
                Ok(Making::NotInIt) => {
                    folder.own_copy = false;
                    says.push(format!(
                        "{name} isn't in the version (git) that a copy starts from, so this chat works right in it."
                    ));
                }
                Ok(Making::NoCommit) => {
                    folder.own_copy = false;
                    says.push(format!(
                        "{name} has no saved versions (git) to copy yet, so this chat works right in it."
                    ));
                }
                Err(err) if self.not_copied.insert(folder.path.clone()) => says.push(format!(
                    "{name} couldn't be copied, so this chat goes on without it: {}",
                    one_line(&err.message)
                )),
                Err(_) => {}
            }
        }
        if let Err(err) = self.save_thread() {
            tracing::error!(thread = %self.thread.id, err = %err.message, "keep the copies of a chat's folders");
        } else {
            self.core.let_go_of_starts(&starts).await;
        }
        for text in says {
            self.say(text);
        }
    }

    pub(super) fn say(&mut self, text: String) {
        let level = NoticeLevel::Warning;
        let notice = ItemBody::Notice { level, text };
        let told = self
            .new_item(None, notice, ItemStatus::Completed)
            .and_then(|item| self.core.commit(vec![Event::ItemUpserted { item }]));
        if let Err(err) = told {
            tracing::error!(thread = %self.thread.id, err = %err.message, "say how a folder was added");
        }
    }

    /// What the chat's branches are called: as the one it has, or after what
    /// it is about.
    fn slug(&self, words: Option<&str>) -> String {
        let thread = &self.thread;
        let bench = match &thread.workspace {
            ThreadWorkspace::Workbench { path, .. } => {
                let name = Path::new(path).file_name();
                name.map(|name| name.to_string_lossy().into_owned())
            }
            _ => None,
        };
        let branch = thread.workspace.branch();
        let own = branch.and_then(|branch| branch.rsplit('/').next());
        match own.map(str::to_owned).or(bench) {
            Some(own) => own,
            None if thread.is_started() => slug_or(&thread.title, "chat"),
            None => slug_or(words.unwrap_or_default(), "chat"),
        }
    }

    /// The agent has started with its folders.
    pub(super) fn folders_are_used(&mut self) {
        if self.session_flow.folders_left || self.thread.added.iter().all(|f| f.is_used) {
            return;
        }
        for folder in &mut self.thread.added {
            // (One whose copy couldn't be made isn't among them.)
            folder.is_used |= place_in(folder).is_some();
        }
        if let Err(err) = self.save_thread() {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "save that a chat's folders are used");
        }
    }
}
