// Changed for Aere Agents: new here.
//! Folders that the person gave one chat (`Thread::added`), whatever its part
//! and whether it has begun. They are that chat's alone: a yes that holds for
//! its project (`allowed_here.rs`) doesn't reach into them.
//!
//! An agent is told its folders as it starts, and changing them while it
//! works would end its turn. So a change waits until the agent has nothing
//! left to do: it is ended then, and the next message starts it again with
//! the same conversation and the folders as they are.

use crate::deleting::{OwnCopy, drop_done_branch};
use crate::fetches::Remotes;
use crate::named_projects::{Further, further_folders, is_git, is_there, leads_elsewhere};
use crate::workbenches::{entry_name, is_real};
use crate::worktrees::{blocking, needs_workspace, slug_or, worktree_start};
use crate::{Core, CoreResult, ThreadCmd};
use loft_git::{Versions, worktree as wt};
use loft_protocol::{
    AddedCopy, AddedFolder, ChatFolderChange, CopyStart, ErrorBody, ErrorCode, PickedFolder,
    Project, Response, Thread, ThreadId, ThreadStatus, ThreadWorkspace, WorktreeBase, folder_name,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) fn bad(text: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::BadRequest, text)
}

pub(crate) fn conflict(text: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, text)
}

/// Where the chat works in `folder`: in it, or in its copy. `None`: that isn't
/// made yet.
pub(crate) fn place_in(folder: &AddedFolder) -> Option<PathBuf> {
    if !folder.own_copy {
        return Some(PathBuf::from(&folder.path));
    }
    let copy = folder.copy.as_ref()?;
    // (The copy is of the whole git project the folder is in.)
    let inside = Path::new(&folder.path).strip_prefix(&copy.repo);
    Some(match inside {
        Ok(inside) if !inside.as_os_str().is_empty() => Path::new(&copy.path).join(inside),
        _ => PathBuf::from(&copy.path),
    })
}

/// Where an agent that starts in `thread` finds its added folders, and what to
/// say of others that stand in the place of one. Blocking.
pub(crate) fn places_added(thread: &Thread) -> (Vec<PathBuf>, Vec<String>) {
    let (mut places, mut led_away) = (Vec::new(), Vec::new());
    for folder in thread.added_folders() {
        let Some(place) = place_in(folder) else {
            continue;
        };
        let is_moved = match &folder.copy {
            Some(copy) if folder.own_copy => leads_out(Path::new(&copy.path), &place),
            _ => leads_elsewhere(&folder.path),
        };
        if is_moved {
            led_away.push(format!(
                "{} leads somewhere else now. Remove it from this chat and add it again.",
                folder.path
            ));
        } else if place.is_dir() {
            places.push(place);
        }
    }
    (places, led_away)
}

/// Whether a link leads from `place`, which is in `copy` or is it, to
/// somewhere else. (Aere's folder with the copies can be behind one.)
fn leads_out(copy: &Path, place: &Path) -> bool {
    if copy.symlink_metadata().is_err() {
        return false;
    }
    let settled = || {
        let above = loft_config::canonicalize(copy.parent()?).ok()?;
        let copy_is = above.join(copy.file_name()?);
        Some(copy_is.join(place.strip_prefix(copy).ok()?))
    };
    place.exists() && loft_config::canonicalize(place).ok() != settled()
}

/// The copies `thread` has of its added folders. They are never another
/// chat's too.
pub(crate) fn copies_added(thread: &Thread) -> Vec<OwnCopy> {
    let copy_of = |folder: &AddedFolder| {
        let copy = folder.copy.as_ref()?;
        Some(OwnCopy {
            repo: PathBuf::from(&copy.repo),
            dir: PathBuf::from(&copy.path),
            branch: copy.branch.clone(),
            base: copy.base.clone(),
            part: None,
            called: Some(folder_name(&folder.path).to_owned()),
        })
    };
    thread.added.iter().filter_map(copy_of).collect()
}

/// A copy that was made, and what it wants run first.
pub(crate) struct Made {
    pub copy: AddedCopy,
    /// As it stands in the repository.
    pub setup: Option<String>,
    /// What the person has to know about it.
    pub says: Vec<String>,
}

/// What came of making a copy.
pub(crate) enum Making {
    Made(Made),
    /// Nothing was committed there yet.
    NoCommit,
    /// The folder isn't in the commit that a copy starts from: a copy would
    /// be without it.
    NotInIt,
}

/// What it takes to make the copies of one chat.
pub(crate) struct Maker {
    /// `<home>/worktrees`
    pub dir: PathBuf,
    pub prefix: String,
    /// What the chat is called in the names of its branches.
    pub slug: String,
    pub remotes: Remotes,
    pub private: Option<PathBuf>,
}

impl Maker {
    pub fn make(&self, folder: &AddedFolder) -> anyhow::Result<Making> {
        let name = folder_name(&folder.path);
        if !is_there(&folder.path) {
            anyhow::bail!("it isn't where it was");
        }
        if loft_git::versions(Path::new(&folder.path))? != Versions::Some {
            return Ok(Making::NoCommit);
        }
        let repo = loft_git::repo_root(Path::new(&folder.path))
            .ok_or_else(|| anyhow::anyhow!("git doesn't know it"))?;
        let repo = loft_config::canonicalize(&repo).unwrap_or(repo);
        let before = folder.copy.as_ref();
        let again = before.filter(|copy| Path::new(&copy.repo) == repo);
        if let Some(copy) = again {
            wt::prune(&repo)?;
            if !Path::new(&copy.path).exists() && wt::has_branch(&repo, &copy.branch) {
                // It was put away with the chat.
                let path = Path::new(&copy.path);
                let mut copy = copy.clone();
                if wt::add_existing(&repo, path, &copy.branch).is_err() {
                    // Its branch is with the files that were kept.
                    let branch = wt::unique_branch(&repo, &self.prefix, &self.slug);
                    wt::add(&repo, path, &branch, &copy.branch)?;
                    copy.branch = branch;
                }
                let setup = self.fill(&repo, path);
                let says = Vec::new();
                return Ok(Making::Made(Made { copy, setup, says }));
            }
        }
        let mut says = Vec::new();
        let (start, base) = match (&folder.from, again) {
            (Some(from), None) if wt::rev_exists(&repo, &from.commit) => {
                (from.commit.clone(), from.base.clone())
            }
            // Its work is in the base, or it had none.
            (_, Some(copy)) if copy.base != "HEAD" => {
                let remote = wt::base_remote(&repo, &copy.base);
                let wanted = WorktreeBase {
                    remote: remote
                        .filter(|r| wt::rev_exists(&repo, &wt::remote_ref(r, &copy.base))),
                    branch: copy.base.clone(),
                };
                worktree_start(&repo, Some(wanted), &self.remotes, &mut says)?
            }
            _ => worktree_start(&repo, None, &self.remotes, &mut says)?,
        };
        // Ignored, not committed, or only on another branch.
        let inside = Path::new(&folder.path).strip_prefix(&repo);
        if inside.is_ok_and(|inside| !loft_git::has_folder(&repo, &start, inside)) {
            // The chat, or the one it is a fork of, had a copy: it never gets
            // the folder itself in its place.
            if folder.from.is_some() || again.is_some() {
                anyhow::bail!("it isn't in the version that its copy starts from any more");
            }
            return Ok(Making::NotInIt);
        }
        let branch = wt::unique_branch(&repo, &self.prefix, &self.slug);
        let leaf = branch.rsplit('/').next().unwrap_or(&self.slug);
        let name = entry_name(name, &mut HashSet::new());
        let dir = self.dir.join(slug_or(&name, "folder"));
        // The same place as before, which its agent knows.
        let mut path = match again {
            Some(copy) if !Path::new(&copy.path).exists() => PathBuf::from(&copy.path),
            _ => dir.join(format!("{name}-{leaf}")),
        };
        let mut n = 2;
        while path.symlink_metadata().is_ok() {
            path = dir.join(format!("{name}-{leaf}-{n}"));
            n += 1;
        }
        if let Err(err) = wt::add(&repo, &path, &branch, &start) {
            let _ = wt::set_aside(&path);
            let _ = wt::prune(&repo);
            if wt::has_branch(&repo, &branch) {
                let _ = wt::delete_branch(&repo, &branch);
            }
            return Err(err);
        }
        let setup = self.fill(&repo, &path);
        Ok(Making::Made(Made {
            copy: AddedCopy {
                path: path.to_string_lossy().into_owned(),
                repo: repo.to_string_lossy().into_owned(),
                branch,
                base,
            },
            setup,
            says,
        }))
    }

    /// Brings along what git doesn't have, and says what sets the copy up.
    fn fill(&self, repo: &Path, copy: &Path) -> Option<String> {
        let config = loft_config::ProjectConfig::load(repo);
        wt::copy_untracked(repo, copy, &config.worktree.copy, self.private.as_deref());
        config.worktree.setup.filter(|c| !c.trim().is_empty())
    }
}

impl Core {
    /// `Request::ChangeChatFolders`
    pub(crate) async fn change_chat_folders(
        self: &Arc<Self>,
        id: &ThreadId,
        change: ChatFolderChange,
    ) -> CoreResult<Response> {
        let thread = self.load_thread(id)?;
        let project = self.project(&thread.project_id)?;
        let takes_out = matches!(change, ChatFolderChange::Remove { .. });
        if !takes_out {
            self.check_not_archived(&project)?;
            if thread.status == ThreadStatus::Archived {
                return Err(conflict("This chat is archived. Unarchive it to go on."));
            }
        }
        let change = match change {
            ChatFolderChange::Add { path, own_copy } => {
                let look = move |core: &Self| {
                    let path = core.picked(&path)?;
                    let is_git = is_git(&path);
                    let folder = AddedFolder {
                        own_copy: is_git && own_copy.unwrap_or(!loft_git::needs_tools()),
                        is_git,
                        path,
                        ..AddedFolder::default()
                    };
                    let has = core.has_already(&thread, &project, &folder.path);
                    Ok((folder, has))
                };
                let (folder, has) = self.aside(look).await?;
                if has {
                    let thread = self.load_thread(id)?;
                    return Ok(Response::Thread { thread });
                }
                Change::Add(Box::new(folder))
            }
            ChatFolderChange::Copies { path, own_copy } => Change::Copies { path, own_copy },
            ChatFolderChange::Remove { path } => Change::Remove { path },
            ChatFolderChange::ToProject { path } => {
                self.give_to_project(&thread, &project, &path).await?;
                Change::IsProjects { path }
            }
        };
        // Its first message may be making the place it works in right now, and
        // says then where that is: in the chat as it was before.
        let is_open = |thread: &Thread| {
            needs_workspace(&thread.workspace) || thread.status == ThreadStatus::Archived
        };
        let _made = match is_open(&self.load_thread(id)?) {
            true => Some(self.worktree_lock.lock().await),
            false => None,
        };
        self.thread_call(id, |reply| ThreadCmd::Folders { change, reply })
            .await
    }

    /// Whether `thread` works in this folder without being given it. Blocking.
    fn has_already(&self, thread: &Thread, project: &Project, path: &str) -> bool {
        let is_part = match &thread.workspace {
            ThreadWorkspace::Workbench { parts, .. } => parts.iter().any(|p| p.folder == path),
            ThreadWorkspace::NewWorkbench { parts } => parts.iter().any(|p| p.path == path),
            _ => false,
        };
        let is_further = || {
            let (further, _) = further_folders(thread, project);
            further.iter().any(|folder| folder.path == Path::new(path))
        };
        is_part
            || thread.folder.as_deref() == Some(path)
            || thread.cwd == path
            || !self.is_chats(project) && is_further()
    }

    /// The project gets the folder too, used as the chat does.
    async fn give_to_project(
        self: &Arc<Self>,
        thread: &Thread,
        project: &Project,
        path: &str,
    ) -> CoreResult<()> {
        if self.is_chats(project) {
            return Err(bad("this chat is in no project"));
        }
        let folder = thread.added_folders().find(|folder| folder.path == path);
        let folder = folder.ok_or_else(|| bad("the chat doesn't have this folder"))?;
        let own_copy = folder.own_copy;
        let _guard = self.worktree_lock.lock().await;
        let (id, path) = (project.id.clone(), path.to_owned());
        self.aside(move |core| {
            let had = core.project(&id)?.folders;
            if had.iter().any(|folder| folder.path == path) {
                return Ok(());
            }
            // An agent may have put a link in its place since it was picked.
            let is_another = || {
                let why =
                    "This folder isn't where it was. Remove it from this chat and add it again.";
                Err(conflict(why))
            };
            if !is_there(&path) {
                return is_another();
            }
            let mut picked: Vec<PickedFolder> = (had.iter())
                .map(|folder| PickedFolder {
                    path: folder.path.clone(),
                    own_copy: Some(folder.own_copy),
                })
                .collect();
            picked.push(PickedFolder {
                path: path.clone(),
                own_copy: Some(own_copy),
            });
            let folders = core.picked_folders(picked, &had)?;
            if folders.iter().all(|folder| folder.path != path) {
                return is_another();
            }
            core.edit_project(&id, None, Some(folders), None).map(drop)
        })
        .await
    }

    /// The further folders of its project that `thread` works in, and its
    /// added ones, with what to say of those that can't be given. Blocking.
    pub(crate) fn all_folders(
        &self,
        thread: &Thread,
        project: &Project,
    ) -> (Vec<Further>, Vec<String>) {
        let (mut all, mut led_away) = match self.is_chats(project) {
            true => Default::default(),
            false => further_folders(thread, project),
        };
        let (added, moved) = places_added(thread);
        // It works in its copy of it, not in the folder.
        let has_copy = |path: &Path| {
            (thread.added_folders()).any(|f| f.own_copy && Path::new(&f.path) == path)
        };
        all.retain(|folder| !has_copy(&folder.path));
        for path in added {
            if all.iter().all(|folder| folder.path != path) {
                all.push(Further {
                    path,
                    is_linked: false,
                });
            }
        }
        led_away.extend(moved);
        (all, led_away)
    }

    /// The added folders of a fork of `parent`: its own copies begin with what
    /// the parent's hold now.
    pub(crate) async fn fork_added(
        &self,
        parent: &Thread,
        child: &ThreadId,
    ) -> CoreResult<Vec<AddedFolder>> {
        let mut added: Vec<_> = parent.added_folders().cloned().collect();
        for n in 0..added.len() {
            let folder = &mut added[n];
            folder.waits = false;
            folder.is_used = false;
            folder.setup = None;
            let (copy, from) = (folder.copy.take(), folder.from.take());
            let keeps_as = format!("{}/{child}/added-{n}", loft_git::REF_PREFIX);
            match blocking(move || start_of(copy, from, keeps_as)).await {
                Ok(from) => added[n].from = from,
                Err(err) => {
                    self.let_go_of_starts(&added).await;
                    return Err(err);
                }
            }
        }
        Ok(added)
    }

    /// What was kept for copies of `folders` that nobody makes any more goes
    /// from the person's repositories.
    pub(crate) async fn let_go_of_starts(&self, folders: &[AddedFolder]) {
        let starts = folders.iter().filter_map(|folder| folder.from.clone());
        let starts: Vec<CopyStart> = starts.filter(|from| from.kept_as.is_some()).collect();
        if starts.is_empty() {
            return;
        }
        let _ = blocking(move || {
            for from in starts {
                let (repo, name) = (Path::new(&from.repo), from.kept_as.unwrap_or_default());
                if let Err(err) = loft_git::delete_refs(repo, &name) {
                    tracing::warn!(repo = from.repo, "what a copy starts from stays: {err:#}");
                }
            }
            Ok(())
        })
        .await;
    }

    /// What the person took out of a chat whose agent ended with the engine
    /// goes now.
    pub fn let_go_of_folders(self: &Arc<Self>) {
        let threads = self.with_store(|s| s.threads()).unwrap_or_default();
        let has_left = |thread: &&Thread| thread.added.iter().any(|folder| folder.leaves);
        for thread in threads.iter().filter(has_left) {
            // (It looks at its folders after whatever comes.)
            let told = self.thread_handle(&thread.id);
            if let Ok(handle) = told {
                let _ = handle.send(ThreadCmd::WriteEnd);
            }
        }
    }

    /// The copies of folders that the person took out of a chat go, but for
    /// what nobody committed there.
    pub(crate) async fn settle_added(&self, thread: &Thread, own: Vec<OwnCopy>) {
        let mut copies = match self.keeps_copies(&thread.project_id) {
            Ok(copies) => copies,
            Err(err) => {
                tracing::warn!(thread = %thread.id, err = %err.message, "a folder's copy stays");
                return;
            }
        };
        let cfg = self.config().worktrees.clone();
        for copy in own {
            copies.settle(copy.clone()).await;
            if cfg.cleans_up() && cfg.delete_branch && !copy.dir.exists() {
                drop_done_branch(copy, None).await;
            }
        }
        self.say_settled(None, copies.notice());
    }
}

/// What the copy in a fork starts from: what this one holds, or what it was
/// to start from itself. Blocking.
fn start_of(
    copy: Option<AddedCopy>,
    from: Option<CopyStart>,
    keeps_as: String,
) -> anyhow::Result<Option<CopyStart>> {
    let Some(copy) = copy else {
        // (Kept twice: either chat can go first.)
        return Ok(from.and_then(|from| {
            loft_git::keep_as(Path::new(&from.repo), &keeps_as, &from.commit).ok()?;
            Some(CopyStart {
                kept_as: Some(keeps_as),
                ..from
            })
        }));
    };
    let (dir, repo) = (Path::new(&copy.path), Path::new(&copy.repo));
    let (commit, kept_as) = if is_real(dir) {
        let commit = loft_git::checkpoint(dir, &keeps_as, "Aere Agents fork point")?;
        (commit, Some(keeps_as))
    } else if wt::has_branch(repo, &copy.branch) {
        // Put away with the chat: what it held is on its branch.
        let Ok(commit) = wt::tip(repo, &copy.branch) else {
            return Ok(None);
        };
        loft_git::keep_as(repo, &keeps_as, &commit)?;
        (commit, Some(keeps_as))
    } else {
        return Ok(None);
    };
    Ok(Some(CopyStart {
        commit,
        base: copy.base,
        repo: copy.repo,
        kept_as,
    }))
}

/// Whether an agent of `thread` is given one that it hasn't started with yet.
pub(crate) fn has_new_folders(thread: &Thread) -> bool {
    thread
        .added_folders()
        .any(|folder| !folder.is_used && place_in(folder).is_some())
}

/// Whether the chat's copy of it isn't there yet.
pub(crate) fn wants_copy(folder: &AddedFolder) -> bool {
    let has = |copy: &AddedCopy| Path::new(&copy.path).symlink_metadata().is_ok();
    folder.own_copy && !folder.leaves && !folder.copy.as_ref().is_some_and(has)
}

/// `ChatFolderChange`, after a look at the disk.
#[derive(Debug)]
pub(crate) enum Change {
    Add(Box<AddedFolder>),
    Copies { path: String, own_copy: bool },
    Remove { path: String },
    IsProjects { path: String },
}
