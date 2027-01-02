// Changed for Aere Agents.
//! Cleaning up worktrees whose work is already in their base branch
//! (`[worktrees] cleanup`). A worktree thread is *landed* when nothing is
//! uncommitted in its worktree and its branch's work is in the base (merged
//! back, squashed or not, or its pull request merged). Then its worktree,
//! and per the settings its branch, can go without losing anything. The
//! thread stays (`ThreadWorkspace::Released`); its next message gets a new
//! worktree at the same folder, from the base as it is then.
//!
//! Looked at when a turn ends (nothing fetched), when its pull request is
//! merged, after Merge, and every hour for every worktree thread (the base
//! fetched once per repository). `offer` shows it on the thread; `auto`
//! cleans up there and then, as long as nothing runs in the worktree.
//! Only local worktrees and branches go by themselves: a remote branch is
//! deleted only when the user cleans up and has asked for that.

use crate::thread::ThreadCmd;
use crate::worktrees::blocking;
use crate::{Core, CoreResult, lock};
use loft_git::worktree as wt;
use loft_protocol::{
    ErrorBody, ErrorCode, Event, ItemBody, ProjectId, PullRequestState, Response, Thread, ThreadId,
    ThreadStatus, ThreadWorkspace, WorktreeLeftover,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::oneshot;

/// A turn ended: did the agent's work land (it may have merged it
/// itself)? Nothing is fetched.
pub(crate) fn turn_ended(core: &Arc<Core>, thread: &Thread) {
    if !matches!(thread.workspace, ThreadWorkspace::Worktree { .. }) {
        return;
    }
    let (core, id) = (core.clone(), thread.id.clone());
    tokio::spawn(async move {
        core.check_work(&id, false).await;
    });
}

/// The head of the thread's merged pull request, if it has one.
fn merged_head(thread: &Thread) -> Option<String> {
    thread
        .pull_request
        .as_ref()
        .filter(|pr| pr.state == PullRequestState::Merged)
        .and_then(|pr| pr.head.clone())
}

fn conflict(text: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, text)
}

impl Core {
    /// Another thread that isn't archived works in this thread's folder (a
    /// fork sharing its worktree), or will again if the person takes its
    /// deletion back.
    pub(crate) fn shares_folder(&self, thread: &Thread) -> CoreResult<bool> {
        Ok(self.with_store(|s| s.threads_and_aside())?.iter().any(|t| {
            t.id != thread.id && t.status != ThreadStatus::Archived && t.cwd == thread.cwd
        }))
    }

    /// Stop the thread's agent session (its actor) and its terminals.
    /// Fails, with all left as it is, if it knows of something that can't be
    /// written down now.
    pub(crate) async fn stop_thread_actor(self: &Arc<Self>, id: &ThreadId) -> CoreResult<()> {
        // Before the next actor can be asked for something.
        self.sites.stopping(id);
        let is_there = lock(&self.threads).get(id).is_some_and(|h| !h.is_closed());
        if is_there {
            let settle = |reply| ThreadCmd::Settle { reply };
            if let Err(err) = self.thread_call(id, settle).await {
                self.sites.stays(id);
                return Err(err);
            }
        }
        self.end_machine_work(id);
        let handle = lock(&self.threads).remove(id);
        if let Some(handle) = handle {
            let (tx, rx) = oneshot::channel();
            if handle.send(ThreadCmd::Shutdown { done: tx }).is_ok() {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(10), rx).await;
            }
        }
        self.terminals
            .close_prefix(&format!("thread:{}", id.as_str()));
        Ok(())
    }

    /// Whether the thread's worktree can go now without losing anything.
    /// `fetch`: bring the base up to date from its remote first.
    async fn look_landed(&self, thread: &Thread, fetch: bool) -> CoreResult<bool> {
        let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone() else {
            return Ok(false);
        };
        if matches!(
            thread.status,
            ThreadStatus::Archived | ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) || !thread.waiting_on.is_empty()
            || thread.starts_again
            || self.plan_use.is_changing(&thread.id)
            || self.shares_folder(thread)?
        {
            return Ok(false);
        }
        let Some(project) = self.with_store(|s| s.project(&thread.project_id))? else {
            return Ok(false);
        };
        let Some(repo) = self.repo_of(thread, &project) else {
            return Ok(false);
        };
        let head = merged_head(thread);
        let env = match fetch {
            true => Some(self.env_async().await),
            false => None,
        };
        let _lets = self.filters_by_mode(thread).await;
        blocking(move || {
            wt::worktree_landed(
                &repo,
                Path::new(&path),
                &branch,
                &base,
                head.as_deref(),
                env.as_deref(),
            )
        })
        .await
    }

    /// Look whether a worktree thread's work has landed and record it on
    /// the thread; with `cleanup = "auto"`, clean up. Quiet: what fails is
    /// logged.
    pub(crate) async fn check_landed(self: &Arc<Self>, id: &ThreadId, fetch: bool) {
        let Ok(thread) = self.load_thread(id) else {
            return;
        };
        if !matches!(thread.workspace, ThreadWorkspace::Worktree { .. })
            || thread.status == ThreadStatus::Archived
        {
            return;
        }
        let cleans_up = self.config().worktrees.cleans_up();
        let landed = match self.look_landed(&thread, fetch && cleans_up).await {
            // Only shown (and acted on) when cleaning up is on.
            Ok(landed) => landed && cleans_up,
            Err(err) => {
                tracing::debug!(thread = %id.as_str(), err = %err.message, "landed check");
                return;
            }
        };
        if landed != thread.landed
            && let Err(err) = self
                .thread_call(id, |reply| ThreadCmd::SetLanded { landed, reply })
                .await
        {
            tracing::debug!(thread = %id.as_str(), err = %err.message, "landed not saved");
            return;
        }
        if landed && self.config().worktrees.cleans_up_automatically() {
            match self.clean_up_worktree(id, false).await {
                Ok(_) => tracing::info!(thread = %id.as_str(), "cleaned up a merged worktree"),
                Err(err) => {
                    tracing::debug!(thread = %id.as_str(), err = %err.message, "no automatic cleanup")
                }
            }
        }
    }

    /// Where a thread's work is: in the base, or still to be merged.
    pub(crate) async fn check_work(self: &Arc<Self>, id: &ThreadId, fetch: bool) {
        self.check_landed(id, fetch).await;
        self.check_has_work(id).await;
    }

    /// Look whether there is something to merge from a thread's copy, for its
    /// menu. Quiet, as [`Self::check_landed`].
    pub(crate) async fn check_has_work(self: &Arc<Self>, id: &ThreadId) {
        let Ok(thread) = self.load_thread(id) else {
            return;
        };
        // (Looked at again when its turn ends.)
        if matches!(
            thread.status,
            ThreadStatus::Archived | ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            return;
        }
        let has_work = match (&thread.workspace, thread.landed) {
            (ThreadWorkspace::Worktree { .. }, false) => {
                match self.merge_look(&thread, false).await {
                    Ok(look) => !look.is_nothing,
                    Err(err) => {
                        tracing::debug!(thread = %id.as_str(), err = %err.message, "look for work");
                        return;
                    }
                }
            }
            _ => false,
        };
        self.note_work(&thread, has_work).await;
    }

    pub(crate) async fn note_work(self: &Arc<Self>, thread: &Thread, has_work: bool) {
        if has_work != thread.glance.has_work
            && let Err(err) = self
                .thread_call(&thread.id, |reply| ThreadCmd::SetHasWork {
                    has_work,
                    reply,
                })
                .await
        {
            tracing::debug!(thread = %thread.id.as_str(), err = %err.message, "that it has work isn't saved");
        }
    }

    /// Threads from before their last words were kept get them from their
    /// chats, once.
    pub(crate) async fn recall_last_words(self: &Arc<Self>) {
        let Ok(threads) = self.with_store(|s| s.threads()) else {
            return;
        };
        for thread in threads {
            let has_some = thread.glance.said.is_some() || thread.glance.reported.is_some();
            if has_some || thread.number().is_none() || thread.status != ThreadStatus::Idle {
                continue;
            }
            let last = |item: loft_protocol::Item| match item.body {
                ItemBody::AssistantMessage { text } if item.parent_id.is_none() => {
                    crate::thread::beginning(&text)
                }
                _ => None,
            };
            let found =
                self.with_store(|s| s.find_item_with(&thread.id, "\"assistant_message\"", last));
            let Ok(Some(said)) = found else { continue };
            let told = self.thread_call(&thread.id, |reply| ThreadCmd::Recalls { said, reply });
            if let Err(err) = told.await {
                tracing::debug!(thread = %thread.id.as_str(), err = %err.message, "its last words aren't kept");
            }
        }
    }

    /// Look at every worktree thread (the hourly sweep): each repository's
    /// bases are fetched once, then each thread is looked at. With cleaning
    /// up turned off nothing would be shown or done, so nothing is fetched.
    pub async fn check_all_landed(self: &Arc<Self>) {
        let fetches = self.config().worktrees.cleans_up();
        let Ok(threads) = self.with_store(|s| s.threads()) else {
            return;
        };
        let threads: Vec<Thread> = threads
            .into_iter()
            .filter(|t| {
                t.status != ThreadStatus::Archived
                    && matches!(t.workspace, ThreadWorkspace::Worktree { .. })
            })
            .collect();
        let mut fetched: HashSet<(PathBuf, String)> = HashSet::new();
        for thread in &threads {
            let ThreadWorkspace::Worktree { base, .. } = &thread.workspace else {
                continue;
            };
            if !fetches {
                continue;
            }
            let Ok(Some(project)) = self.with_store(|s| s.project(&thread.project_id)) else {
                continue;
            };
            let Some(repo) = self.repo_of(thread, &project) else {
                continue;
            };
            if !fetched.insert((repo.clone(), base.clone())) {
                continue;
            }
            let env = self.env_async().await;
            let base = base.clone();
            let _ = blocking(move || {
                wt::base_revs(&repo, &base, Some(&env));
                Ok(())
            })
            .await;
        }
        for thread in threads {
            self.check_work(&thread.id, false).await;
        }
    }

    /// Remove a landed worktree (and per the settings its branch); the
    /// thread is then `Released`. `by_user`: the user asked for it now, so
    /// the base is fetched first (the automatic cleanup comes right after a
    /// look that did) and, with `delete_remote_branch`, the remote branch
    /// goes too. Nothing on a remote is ever deleted unasked.
    pub(crate) async fn clean_up_worktree(
        self: &Arc<Self>,
        id: &ThreadId,
        by_user: bool,
    ) -> CoreResult<Response> {
        if by_user {
            // Outside the lock: other threads' worktrees needn't wait on
            // the network.
            let thread = self.load_thread(id)?;
            let _ = self.look_landed(&thread, true).await;
        }
        // Before the lock: right after a start the login shell is still busy.
        let env = self.env_async().await;
        let _guard = self.worktree_lock.lock().await;
        let thread = self.load_thread(id)?;
        let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone() else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "only a worktree thread has a worktree to clean up",
            ));
        };
        if thread.status == ThreadStatus::Archived {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "an archived thread's worktree is already gone",
            ));
        }
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) || self.plan_use.is_changing(id)
        {
            return Err(conflict("wait for the turn to finish before cleaning up"));
        }
        if !thread.waiting_on.is_empty() || thread.starts_again {
            return Err(conflict(
                "the agent still has work running in the background there",
            ));
        }
        if self.shares_folder(&thread)? {
            return Err(conflict("another thread works in this worktree"));
        }
        let prefix = format!("thread:{}", id.as_str());
        if self.terminals.busy_prefix(&prefix) {
            return Err(conflict(
                "a terminal of this thread is running something; stop it first",
            ));
        }
        // Decided on what is true now.
        if !self.look_landed(&thread, false).await? {
            if thread.landed {
                let _ = self
                    .thread_call(id, |reply| ThreadCmd::SetLanded {
                        landed: false,
                        reply,
                    })
                    .await;
            }
            return Err(conflict(format!(
                "not everything in this worktree is in {base} yet"
            )));
        }
        self.stop_thread_actor(id).await?;
        // A message may have come in while the agent was stopping.
        let thread = self.load_thread(id)?;
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            return Err(conflict("a turn started; try again when it ends"));
        }
        let cfg = self.config().worktrees.clone();
        let gh = loft_config::which("gh", env.get("PATH").map(String::as_str).unwrap_or(""));
        let pr_merged = merged_head(&thread).is_some();
        let (repo, dir, b) = (
            self.repo_of_id(&thread)?,
            PathBuf::from(&path),
            branch.clone(),
        );
        let _lets = self.filters_by_mode(&thread).await;
        let tip = blocking(move || {
            let tip = wt::tip(&repo, &b)?;
            wt::remove(&repo, &dir, false)?;
            let _ = wt::prune(&repo);
            if !cfg.delete_branch {
                return Ok(None);
            }
            if by_user
                && cfg.delete_remote_branch
                && pr_merged
                && let Some(remote) = wt::pushed_to(&repo, &b)
                && let Err(err) = wt::delete_remote_branch(&repo, &remote, &b, &env, gh.as_deref())
            {
                tracing::warn!(branch = b, "couldn't delete the remote branch: {err:#}");
            }
            wt::delete_branch(&repo, &b)?;
            Ok(Some(tip))
        })
        .await?;
        let mut thread = self.load_thread(id)?;
        thread.workspace = ThreadWorkspace::Released {
            path,
            branch,
            base,
            tip,
        };
        thread.landed = false;
        thread.on_machines.clear();
        if cfg.archive_after_cleanup && self.puts_away_added(&thread, cfg.delete_branch).await {
            thread.nothing_waits();
            thread.status = ThreadStatus::Archived;
            // Archiving stamps the time (for `delete_archived_after_days`).
            thread.updated_at_ms = loft_store::now_ms();
        }
        let mut events = match thread.status {
            ThreadStatus::Archived => self.end_what_ran(id)?,
            _ => Vec::new(),
        };
        events.push(Event::ThreadUpdated {
            thread: thread.clone(),
        });
        self.commit(events)?;
        Ok(Response::Thread { thread })
    }

    /// Put back the branch a cleanup deleted.
    pub(crate) async fn restore_branch(self: &Arc<Self>, id: &ThreadId) -> CoreResult<Response> {
        let _guard = self.worktree_lock.lock().await;
        let mut thread = self.load_thread(id)?;
        let ThreadWorkspace::Released {
            path,
            branch,
            base,
            tip: Some(tip),
        } = thread.workspace.clone()
        else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "this thread has no deleted branch to bring back",
            ));
        };
        let (repo, b) = (self.repo_of_id(&thread)?, branch.clone());
        blocking(move || {
            anyhow::ensure!(!wt::has_branch(&repo, &b), "a branch `{b}` exists already");
            wt::restore_branch(&repo, &b, &tip)
        })
        .await?;
        thread.workspace = ThreadWorkspace::Released {
            path,
            branch,
            base,
            tip: None,
        };
        self.save_thread(&thread)?;
        Ok(Response::Thread { thread })
    }

    /// Worktree folders and Aere Agents branches no active thread works in.
    pub(crate) async fn worktree_leftovers(&self) -> CoreResult<Response> {
        let mut leftovers = Vec::new();
        for (project, scan) in self.leftover_scans().await? {
            let repo = scan.repo.clone();
            let found = blocking(move || scan.run(true)).await;
            match found {
                Ok(found) => {
                    leftovers.extend(found.into_iter().map(|f| f.into_leftover(&project, &repo)))
                }
                Err(err) => {
                    tracing::debug!(project = %project.as_str(), err = %err.message, "leftovers")
                }
            }
        }
        Ok(Response::WorktreeLeftovers { leftovers })
    }

    /// Remove leftovers, each checked again first.
    pub(crate) async fn remove_worktree_leftovers(
        &self,
        wanted: Vec<WorktreeLeftover>,
    ) -> CoreResult<Response> {
        // Waits for the login shell, before the lock.
        self.env_async().await;
        let _guard = self.worktree_lock.lock().await;
        let (mut folders, mut branches, mut kept) = (0, 0, 0);
        for (project, scan) in self.leftover_scans().await? {
            let mine: Vec<&WorktreeLeftover> = (wanted.iter())
                .filter(|w| w.project_id == project)
                .filter(|w| (w.repo.as_deref()).is_none_or(|repo| Path::new(repo) == scan.repo))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let repo = scan.repo.clone();
            let found = blocking(move || scan.run(false)).await?;
            for want in mine {
                let Some(now) = found
                    .iter()
                    .find(|f| f.path == want.path && f.branch == want.branch)
                else {
                    continue;
                };
                if !now.landed {
                    kept += 1;
                    continue;
                }
                let (repo, path, branch) = (repo.clone(), now.path.clone(), now.branch.clone());
                let removed = blocking(move || {
                    if let Some(path) = &path {
                        wt::remove(&repo, Path::new(path), false)?;
                        let _ = wt::prune(&repo);
                    }
                    let tip = match &branch {
                        Some(b) if wt::has_branch(&repo, b) => {
                            let tip = wt::tip(&repo, b)?;
                            wt::delete_branch(&repo, b)?;
                            Some(tip)
                        }
                        _ => None,
                    };
                    Ok(tip)
                })
                .await;
                let tip = match removed {
                    Ok(tip) => tip,
                    Err(err) => {
                        tracing::warn!(err = %err.message, "couldn't remove a leftover");
                        kept += 1;
                        continue;
                    }
                };
                folders += usize::from(now.path.is_some());
                branches += usize::from(tip.is_some());
                // An archived thread's branch: it comes back as Released.
                if let Some(thread_id) = &now.thread_id
                    && let Ok(mut thread) = self.load_thread(thread_id)
                    && let ThreadWorkspace::Worktree { path, branch, base } =
                        thread.workspace.clone()
                    && now.branch.as_deref() == Some(branch.as_str())
                {
                    thread.workspace = ThreadWorkspace::Released {
                        path,
                        branch,
                        base,
                        tip,
                    };
                    self.save_thread(&thread)?;
                }
            }
        }
        let mut parts = Vec::new();
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        if folders > 0 {
            parts.push(plural(folders, "worktree", "worktrees"));
        }
        if branches > 0 {
            parts.push(plural(branches, "branch", "branches"));
        }
        let mut text = if parts.is_empty() {
            "Nothing removed".to_owned()
        } else {
            format!("Removed {}", parts.join(" and "))
        };
        if kept > 0 {
            text.push_str(&format!(
                "; kept {} with work not in the main branch",
                plural(kept, "other", "others")
            ));
        }
        Ok(Response::Text { text })
    }

    /// What to look through in each repository that threads have copies of.
    async fn leftover_scans(&self) -> CoreResult<Vec<(ProjectId, LeftoverScan)>> {
        // What can still be taken back isn't left over.
        let (projects, threads) =
            self.with_store(|s| Ok((s.projects_and_aside()?, s.threads_and_aside()?)))?;
        let prefix = self.config().worktrees.branch_prefix.clone();
        let worktrees_dir = self.opts().worktrees_dir.clone();
        let env = self.env_async().await;
        // Whose folder it is, and which.
        let mut folders: Vec<(ProjectId, PathBuf)> = Vec::new();
        for project in projects.iter().filter(|p| !self.is_chats(p)) {
            if !self.works_in_made_folder(project) {
                folders.push((project.id.clone(), PathBuf::from(&project.root_path)));
            }
            let more = project.folders.iter().filter(|f| f.is_git);
            folders.extend(more.map(|f| (project.id.clone(), PathBuf::from(&f.path))));
        }
        // Each thread's copies: of what, its branch, and where it is.
        let mut copies: Vec<(PathBuf, String, PathBuf, &Thread)> = Vec::new();
        for thread in &threads {
            let project = projects.iter().find(|p| p.id == thread.project_id);
            match &thread.workspace {
                ThreadWorkspace::Worktree { path, branch, .. } => {
                    if let Some(repo) = project.and_then(|p| self.repo_of(thread, p)) {
                        copies.push((repo, branch.clone(), PathBuf::from(path), thread));
                    }
                }
                ThreadWorkspace::Workbench { path, parts } => {
                    for part in parts {
                        if let Some(copy) = &part.copy {
                            let at = Path::new(path).join(&part.name);
                            let repo = PathBuf::from(&copy.repo);
                            copies.push((repo, copy.branch.clone(), at, thread));
                        }
                    }
                }
                _ => {}
            }
            let added = crate::chat_folders::copies_added(thread).into_iter();
            copies.extend(added.map(|copy| (copy.repo, copy.branch, copy.dir, thread)));
        }
        folders.extend(
            copies
                .iter()
                .map(|(repo, _, _, t)| (t.project_id.clone(), repo.clone())),
        );
        // A folder in a bigger repository, or two projects with the same:
        // each repository once.
        let asked: HashSet<PathBuf> = folders.iter().map(|(_, folder)| folder.clone()).collect();
        let roots: HashMap<PathBuf, PathBuf> = blocking(move || {
            let root = |folder: PathBuf| {
                let root = loft_git::repo_root(&folder)?;
                Some((folder, loft_config::canonicalize(&root).unwrap_or(root)))
            };
            Ok(asked.into_iter().filter_map(root).collect())
        })
        .await?;
        let mut scans: Vec<(ProjectId, LeftoverScan)> = Vec::new();
        for (project, folder) in folders {
            let Some(repo) = roots.get(&folder) else {
                continue;
            };
            if scans.iter().any(|(_, scan)| scan.repo == *repo) {
                continue;
            }
            let mut scan = LeftoverScan {
                repo: repo.clone(),
                worktrees_dir: worktrees_dir.clone(),
                prefix: prefix.clone(),
                active_folders: HashSet::new(),
                active_branches: HashSet::new(),
                archived: HashMap::new(),
                env: env.clone(),
            };
            for (_, branch, at, thread) in (copies.iter()).filter(|c| roots.get(&c.0) == Some(repo))
            {
                if thread.status == ThreadStatus::Archived {
                    if matches!(thread.workspace, ThreadWorkspace::Worktree { .. }) {
                        scan.archived.insert(branch.clone(), thread.id.clone());
                    }
                } else {
                    let at = at.to_string_lossy().into_owned();
                    scan.active_folders.insert(at);
                    scan.active_branches.insert(branch.clone());
                }
            }
            let live = threads
                .iter()
                .filter(|t| t.status != ThreadStatus::Archived);
            scan.active_folders.extend(live.map(|t| t.cwd.clone()));
            scans.push((project, scan));
        }
        Ok(scans)
    }
}

/// One project's leftovers, worked out off the async runtime.
struct LeftoverScan {
    repo: PathBuf,
    worktrees_dir: PathBuf,
    prefix: String,
    /// Folders and branches threads that aren't archived work in.
    active_folders: HashSet<String>,
    active_branches: HashSet<String>,
    /// Archived threads' branches.
    archived: HashMap<String, ThreadId>,
    /// The login environment, for fetching.
    env: Arc<HashMap<String, String>>,
}

struct Found {
    path: Option<String>,
    branch: Option<String>,
    thread_id: Option<ThreadId>,
    landed: bool,
    ahead: u32,
    dirty: bool,
}

impl Found {
    fn into_leftover(self, project: &ProjectId, repo: &Path) -> WorktreeLeftover {
        WorktreeLeftover {
            project_id: project.clone(),
            repo: Some(repo.to_string_lossy().into_owned()),
            path: self.path,
            branch: self.branch,
            thread_id: self.thread_id,
            landed: self.landed,
            ahead: self.ahead,
            dirty: self.dirty,
        }
    }
}

impl LeftoverScan {
    fn run(self, fetch: bool) -> anyhow::Result<Vec<Found>> {
        if loft_git::repo_root(&self.repo).is_none() {
            return Ok(Vec::new());
        }
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let ours = canon(&self.worktrees_dir);
        let active: HashSet<PathBuf> = self
            .active_folders
            .iter()
            .map(|f| canon(Path::new(f)))
            .collect();
        let main = wt::default_branch(&self.repo);
        let into: Vec<String> = match &main {
            Some(main) => wt::base_revs(&self.repo, main, fetch.then_some(&self.env)),
            None => Vec::new(),
        };
        let best = into.first().cloned();
        let judge = |rev: &str| -> (bool, u32) {
            let Some(best) = &best else {
                return (false, 0);
            };
            let Ok(ahead) = wt::ahead(&self.repo, rev, best) else {
                return (false, 0);
            };
            // Nothing of its own, or its work is in the main branch.
            let landed = ahead == 0
                || into
                    .iter()
                    .any(|i| wt::landed(&self.repo, rev, i).unwrap_or(false));
            (landed, ahead)
        };
        let mut found = Vec::new();
        let mut checked_out = HashSet::new();
        for entry in wt::list(&self.repo)?.into_iter().skip(1) {
            checked_out.extend(entry.branch.clone());
            let path = canon(&entry.path);
            if !path.starts_with(&ours) || active.contains(&path) {
                continue;
            }
            let dirty = !entry.path.exists() || wt::is_dirty(&entry.path).unwrap_or(true);
            let rev = entry.branch.clone().unwrap_or_else(|| {
                wt::tip(&entry.path, "HEAD").unwrap_or_else(|_| "HEAD".to_owned())
            });
            let (landed, ahead) = judge(&rev);
            found.push(Found {
                thread_id: entry
                    .branch
                    .as_ref()
                    .and_then(|b| self.archived.get(b).cloned()),
                path: Some(entry.path.to_string_lossy().into_owned()),
                branch: entry.branch,
                landed: landed && !dirty,
                ahead,
                dirty,
            });
        }
        for branch in wt::branches_under(&self.repo, &self.prefix)? {
            if checked_out.contains(&branch) || self.active_branches.contains(&branch) {
                continue;
            }
            let (landed, ahead) = judge(&branch);
            found.push(Found {
                path: None,
                thread_id: self.archived.get(&branch).cloned(),
                branch: Some(branch),
                landed,
                ahead,
                dirty: false,
            });
        }
        Ok(found)
    }
}
