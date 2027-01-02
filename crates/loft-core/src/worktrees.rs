// Changed for Aere Agents.
//! Per-thread worktrees (ADR-0008, PLAN §5.2): chosen before the first
//! message, created when it is sent (branch named after it), squash-merged
//! back into the base branch, removed on archive or once its work is in the
//! base (`crate::cleanup`), and made again by the next message.

use crate::chat_folders::copies_added;
use crate::deleting::{Copies, OwnCopy, drop_done_branch};
use crate::fetches::Remotes;
use crate::forks::native_parent;
use crate::named_projects::is_there;
use crate::thread::ThreadCmd;
use crate::workbenches::repo_to_copy;
use crate::{Core, CoreResult, internal, lock};
use loft_git::worktree as wt;
use loft_protocol::{
    ErrorBody, ErrorCode, Event, ForkSource, ItemBody, ItemStatus, MergeLook, ProjectId,
    RequestStatus, Response, Thread, ThreadId, ThreadStatus, ThreadWorkspace, TurnId, TurnStatus,
    WorktreeBase,
};
use loft_store::now_ms;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn not_found() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "thread not found")
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> CoreResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(internal)?
        .map_err(|e| ErrorBody::new(ErrorCode::Conflict, format!("{e:#}")))
}

/// Where a new worktree starts (`start`, a rev) and the branch it merges
/// back into (`base`). A remote base is fetched first; offline, the last
/// fetched copy is used. No choice means the main branch, from `origin`
/// when the repository has one. What the person has to know about that goes
/// into `says`.
pub(crate) fn worktree_start(
    repo: &Path,
    requested: Option<WorktreeBase>,
    remotes: &Remotes,
    says: &mut Vec<String>,
) -> anyhow::Result<(String, String)> {
    let mut from_remote = |remote: &str, branch: &str| -> anyhow::Result<String> {
        let rev = wt::remote_ref(remote, branch);
        if let Err(err) = remotes.fetch(repo, remote, branch) {
            if !wt::rev_exists(repo, &rev) {
                anyhow::bail!("couldn't fetch {remote}/{branch}: {err:#}");
            }
            tracing::warn!("fetch {rev} failed, using the last fetched copy: {err:#}");
            if err.is::<wt::NotAsSet>() {
                says.push(format!(
                    "Couldn't get the newest {remote}/{branch} without the repository's own git \
                     settings, so this starts from the last one on this computer."
                ));
            } else if err.is::<loft_git::TookTooLong>() {
                says.push(format!(
                    "Getting the newest {remote}/{branch} took too long, so this starts from the \
                     last one on this computer."
                ));
            }
        }
        Ok(rev)
    };
    match requested {
        Some(WorktreeBase {
            branch,
            remote: Some(remote),
        }) => Ok((from_remote(&remote, &branch)?, branch)),
        Some(WorktreeBase {
            branch,
            remote: None,
        }) => {
            anyhow::ensure!(wt::rev_exists(repo, &branch), "no branch `{branch}`");
            Ok((branch.clone(), branch))
        }
        None => match wt::default_branch(repo) {
            Some(branch) if wt::rev_exists(repo, &wt::remote_ref("origin", &branch)) => {
                Ok((from_remote("origin", &branch)?, branch))
            }
            Some(branch) => Ok((branch.clone(), branch)),
            // No branches yet (or detached): start from the commit.
            None => {
                loft_git::repo_root(repo).ok_or_else(|| anyhow::anyhow!("not a git repository"))?;
                Ok(("HEAD".to_owned(), "HEAD".to_owned()))
            }
        },
    }
}

/// The remote and the branch there that [`worktree_start`] fetches.
fn fetched_for(repo: &Path, requested: Option<WorktreeBase>) -> Option<(String, String)> {
    if let Some(WorktreeBase { branch, remote }) = requested {
        return Some((remote?, branch));
    }
    let branch = wt::default_branch(repo)?;
    let is_there = wt::rev_exists(repo, &wt::remote_ref("origin", &branch));
    is_there.then(|| ("origin".to_owned(), branch))
}

/// What a copy made anew starts from: its `base` as the remote has it now, if
/// it has it.
fn base_again(repo: &Path, base: &str) -> Option<WorktreeBase> {
    (base != "HEAD").then(|| WorktreeBase {
        branch: base.to_owned(),
        remote: wt::base_remote(repo, base)
            .filter(|r| wt::rev_exists(repo, &wt::remote_ref(r, base))),
    })
}

impl Core {
    pub(crate) async fn list_branches(&self, project_id: &ProjectId) -> CoreResult<Response> {
        let repo = PathBuf::from(self.project(project_id)?.root_path);
        let list = blocking(move || wt::branches(&repo)).await?;
        Ok(Response::Branches {
            branches: loft_protocol::BranchList {
                local: list.local,
                remote: list
                    .remote
                    .into_iter()
                    .map(|(remote, branch)| loft_protocol::RemoteBranch { remote, branch })
                    .collect(),
                default_branch: list.default,
                current: list.current,
            },
        })
    }

    pub(crate) fn load_thread(&self, id: &ThreadId) -> CoreResult<Thread> {
        self.with_store(|s| s.thread(id))?.ok_or_else(not_found)
    }

    pub(crate) fn save_thread(&self, thread: &Thread) -> CoreResult<()> {
        self.commit(vec![Event::ThreadUpdated {
            thread: thread.clone(),
        }])
        .map(|_| ())
    }

    pub(crate) fn set_thread_workspace(
        &self,
        id: &ThreadId,
        worktree: bool,
        base: Option<WorktreeBase>,
    ) -> CoreResult<Response> {
        let mut thread = self.load_thread(id)?;
        if !self.with_store(|s| s.turns(id))?.is_empty() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "a thread keeps its workspace once it has started; fork it instead",
            ));
        }
        if let ThreadWorkspace::NewWorkbench { .. } = thread.workspace {
            // Of all its folders, or right in them.
            let project = self.project(&thread.project_id)?;
            let place = self.place_in(&project, id, Some(worktree))?;
            place.give_to(&mut thread);
            thread.updated_at_ms = now_ms();
            lock(&self.threads).remove(id);
            self.save_thread(&thread)?;
            return Ok(Response::Thread { thread });
        }
        let project = self.project(&thread.project_id)?;
        let has_repo = (self.repo_of(&thread, &project))
            .is_some_and(|repo| loft_git::repo_root(&repo).is_some());
        if worktree && !has_repo {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "worktrees need a git repository",
            ));
        }
        thread.workspace = if worktree {
            ThreadWorkspace::NewWorktree { base }
        } else {
            ThreadWorkspace::Local
        };
        thread.updated_at_ms = now_ms();
        lock(&self.threads).remove(id);
        self.save_thread(&thread)?;
        Ok(Response::Thread { thread })
    }

    /// Before a thread's first message: create its pending worktree, named
    /// after the message, and move the thread into it. A thread whose
    /// worktree was cleaned up gets a new one, at the same folder, from its
    /// base as it is now.
    pub(crate) async fn ensure_workspace(
        self: &Arc<Self>,
        id: &ThreadId,
        text: &str,
    ) -> CoreResult<()> {
        self.takes_its_place(id)?;
        // Most messages go to a thread with nothing to set up: they never
        // wait on another thread's worktree being made or cleaned up.
        if !needs_workspace(&self.load_thread(id)?.workspace) {
            return Ok(());
        }
        // (A second message meanwhile is the second.)
        let _its_turn = self.place_turn(id).await;
        let thread = self.load_thread(id)?;
        if !needs_workspace(&thread.workspace) {
            return Ok(());
        }
        // Before the lock that all share: a remote may be slow.
        let remotes = self.fetch_ahead(thread).await;
        let _guard = self.worktree_lock.lock().await;
        let mut thread = self.load_thread(id)?;
        let (requested, again) = match thread.workspace.clone() {
            ThreadWorkspace::NewWorkbench { parts } => {
                // (Boxed: whoever waits for this needn't have room for it.)
                Box::pin(self.first_bench(&mut thread, parts, slug_or(text, "thread"), remotes))
                    .await?;
                thread = self.as_it_is_now(thread);
                thread.updated_at_ms = now_ms();
                lock(&self.threads).remove(id);
                return self.save_thread(&thread);
            }
            ThreadWorkspace::NewWorktree { base } => (base, None),
            ThreadWorkspace::Released {
                path, branch, base, ..
            } => (None, Some((path, branch, base))),
            _ => return Ok(()),
        };
        self.check_place(&thread)?;
        let project = self.project(&thread.project_id)?;
        let repo = self.repo_of_id(&thread)?;
        let prefix = self.config().worktrees.branch_prefix.clone();
        let dir = self.copies_dir(&thread, &project);
        let slug = match &again {
            // The old branch's name (`-2` if it is still there).
            Some((_, branch, _)) => branch
                .strip_prefix(&format!("{prefix}/"))
                .or_else(|| branch.rsplit('/').next())
                .unwrap_or("thread")
                .to_owned(),
            None => slug_or(text, "thread"),
        };
        let project_cfg = loft_config::ProjectConfig::load(&repo);
        let setup = project_cfg.worktree.setup.clone();
        let private = self.private_dir();
        let wanted = again
            .as_ref()
            .map(|(path, _, base)| (path.clone(), base.clone()));
        let _lets = self.filters_by_mode(&thread).await;
        let (workspace, start, says) = blocking(move || {
            let mut says = Vec::new();
            let requested = match &wanted {
                Some((_, base)) => base_again(&repo, base),
                None => requested,
            };
            let (start, base) = worktree_start(&repo, requested, &remotes, &mut says)?;
            let branch = wt::unique_branch(&repo, &prefix, &slug);
            let leaf = branch.rsplit('/').next().unwrap_or(&slug).to_owned();
            // The same folder as before, so the agent's session (kept per
            // folder) carries on.
            let mut path = match &wanted {
                Some((old, _)) if !Path::new(old).exists() => PathBuf::from(old),
                _ => dir.join(&leaf),
            };
            let mut n = 2;
            while path.exists() {
                path = dir.join(format!("{leaf}-{n}"));
                n += 1;
            }
            wt::add(&repo, &path, &branch, &start)?;
            let copied =
                wt::copy_untracked(&repo, &path, &project_cfg.worktree.copy, private.as_deref());
            tracing::info!(branch, path = %path.display(), ?copied, "worktree created");
            Ok((
                ThreadWorkspace::Worktree {
                    path: path.to_string_lossy().into_owned(),
                    branch,
                    base,
                },
                start,
                says.join(" "),
            ))
        })
        .await?;
        if let (Some((old_path, old_branch, _)), ThreadWorkspace::Worktree { path, branch, .. }) =
            (&again, &workspace)
        {
            let mut notice = format!("New worktree on {branch} from {start}");
            if !says.is_empty() {
                notice.push_str(&format!(". {says}"));
            }
            let moved = if old_path == path {
                String::new()
            } else {
                format!(" at {path}")
            };
            let note = format!(
                "[Aere Agents: this thread's worktree (branch `{old_branch}`) was removed once its work was in {start}. You are in a new worktree{moved} on branch `{branch}`, made from {start} as it is now. Files may differ from what you saw earlier.]"
            );
            lock(&self.pending_notes).insert(id.clone(), (notice, note));
        } else if !says.is_empty() {
            self.say_at_start(id, Some(says));
        }
        if let ThreadWorkspace::Worktree { path, .. } = &workspace {
            thread.cwd = path.clone();
        }
        thread.workspace = workspace;
        thread = self.as_it_is_now(thread);
        thread.updated_at_ms = now_ms();
        // Before the worktree is the thread's: stopped in between, it is
        // made anew, and never used without its setup.
        let setup = setup.filter(|c| !c.trim().is_empty());
        self.with_store(|s| s.set_setup(id, setup.as_deref()))?;
        // An actor spawned earlier (e.g. by a model switch) has the old cwd.
        lock(&self.threads).remove(id);
        self.save_thread(&thread)
    }

    /// Held while a chat gets its place, from the fetch to the copy.
    pub(crate) async fn place_turn(&self, id: &ThreadId) -> tokio::sync::OwnedMutexGuard<()> {
        let turn = {
            let mut all = lock(&self.placing);
            all.retain(|_, turn| Arc::strong_count(turn) > 1);
            all.entry(id.clone()).or_default().clone()
        };
        turn.lock_owned().await
    }

    /// The remotes that the copies `thread` is about to get start from, with
    /// the newest of them fetched. What fails is said when they are made.
    async fn fetch_ahead(&self, thread: Thread) -> Remotes {
        // (Right after a start the login shell is still busy.)
        let env = self.env_async().await;
        let mut remotes = Remotes::new(env.clone());
        if self.check_place(&thread).is_err() {
            return remotes;
        }
        let repo = self.repo_of_id(&thread).ok();
        let fetch = move || {
            let mut fetch = |repo: &Path, requested| {
                if let Some((remote, branch)) = fetched_for(repo, requested) {
                    remotes.fetch_ahead(&thread, repo, &remote, &branch);
                }
            };
            match (&thread.workspace, repo) {
                (ThreadWorkspace::NewWorkbench { parts }, _) => {
                    let repos = parts.iter().filter_map(repo_to_copy);
                    repos.for_each(|repo| fetch(&repo, None));
                }
                (ThreadWorkspace::Workbench { path, parts }, _) if !Path::new(path).exists() => {
                    for copy in parts.iter().filter_map(|part| part.copy.as_ref()) {
                        let repo = Path::new(&copy.repo);
                        if is_there(&copy.repo) && !wt::has_branch(repo, &copy.branch) {
                            fetch(repo, base_again(repo, &copy.base));
                        }
                    }
                }
                (ThreadWorkspace::NewWorktree { base }, Some(repo)) => fetch(&repo, base.clone()),
                (ThreadWorkspace::Released { base, .. }, Some(repo)) => {
                    fetch(&repo, base_again(&repo, base));
                }
                _ => {}
            }
            remotes
        };
        let fetched = tokio::task::spawn_blocking(fetch).await;
        fetched.unwrap_or_else(|_| Remotes::new(env))
    }

    /// `made` with what changed while its place was made (it may have been
    /// renamed, or given a folder). One that is being deleted stays as it was,
    /// so that its copy is known and goes too.
    fn as_it_is_now(&self, made: Thread) -> Thread {
        match self.load_thread(&made.id) {
            Ok(now) => Thread {
                cwd: made.cwd,
                workspace: made.workspace,
                ..now
            },
            Err(_) => made,
        }
    }

    /// What merging the thread's copy would do now. It is refused for what
    /// [`Self::merge_thread`] is refused for.
    pub(crate) async fn look_at_merge(self: &Arc<Self>, id: &ThreadId) -> CoreResult<MergeLook> {
        let thread = self.load_thread(id)?;
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "wait for the turn to finish before merging",
            ));
        }
        let look = self.merge_look(&thread, true).await?;
        self.note_work(&thread, !look.is_nothing).await;
        Ok(look)
    }

    /// `for_now`: the person is asked about it next.
    pub(crate) async fn merge_look(&self, thread: &Thread, for_now: bool) -> CoreResult<MergeLook> {
        /// So many files are named.
        const NAMED: usize = 20;
        let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone() else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "only worktree threads can be merged back",
            ));
        };
        let repo = self.repo_of_id(thread)?;
        let patience = self.opts().git_wait;
        let thread = thread.clone();
        blocking(move || {
            let _lets = crate::git_filters::by_mode(&thread);
            let looked =
                wt::look_at_merge(&repo, Path::new(&path), &branch, &base, for_now, patience)?;
            Ok(MergeLook {
                folder: repo.display().to_string(),
                commits: looked.commits,
                uncommitted: u32::try_from(looked.uncommitted).unwrap_or(u32::MAX),
                is_nothing: looked.is_nothing(),
                conflicts: looked.conflicts.into_iter().take(NAMED).collect(),
                branch,
                base,
            })
        })
        .await
    }

    pub(crate) async fn merge_thread(
        self: &Arc<Self>,
        id: &ThreadId,
        message: Option<String>,
    ) -> CoreResult<Response> {
        let thread = self.load_thread(id)?;
        let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone() else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "only worktree threads can be merged back",
            ));
        };
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "wait for the turn to finish before merging",
            ));
        }
        let repo = self.repo_of_id(&thread)?;
        let first_prompt =
            self.with_store(|s| s.items(id))?
                .into_iter()
                .find_map(|i| match i.body {
                    ItemBody::UserMessage { text, .. } => Some(text),
                    _ => None,
                });
        let message = message
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| commit_message(first_prompt.as_deref(), &thread.title));
        let base2 = base.clone();
        let out = blocking(move || {
            let _lets = crate::git_filters::by_mode(&thread);
            wt::squash_merge(&repo, Path::new(&path), &branch, &base2, &message)
        })
        .await?;
        // Now in the base: the thread may offer (or do) its cleanup.
        let (core, tid) = (self.clone(), id.clone());
        tokio::spawn(async move {
            core.check_work(&tid, false).await;
        });
        let short = &out.commit[..out.commit.len().min(7)];
        let files = if out.files == 1 { "file" } else { "files" };
        Ok(Response::Text {
            text: format!("Merged {} {files} into {base} ({short})", out.files),
        })
    }

    /// Restore files to a turn's before-checkpoint (PLAN §5.3).
    pub(crate) async fn revert_turn(
        self: &Arc<Self>,
        id: &ThreadId,
        turn_id: &loft_protocol::TurnId,
    ) -> CoreResult<Response> {
        let thread = self.load_thread(id)?;
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "stop the running turn before reverting",
            ));
        }
        if matches!(thread.workspace, ThreadWorkspace::Released { .. }) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "this thread's worktree was cleaned up; its next message gets a new one",
            ));
        }
        let turn = self
            .with_store(|s| s.turns(id))?
            .into_iter()
            .find(|t| &t.id == turn_id)
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "turn not found"))?;
        let before = turn.checkpoint_before.clone().ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::BadRequest,
                "this turn has no checkpoint (not a git repository?)",
            )
        })?;
        let dir = PathBuf::from(&thread.cwd);
        let of = thread.clone();
        let changed = blocking(move || {
            let _lets = crate::git_filters::by_mode(&of);
            loft_git::restore_worktree(&dir, &before)
        })
        .await?;
        let ordinal = turn.ordinal;
        let files = changed.len();
        self.thread_call(id, |reply| ThreadCmd::Reverted {
            ordinal,
            files,
            reply,
        })
        .await
    }

    /// Commit + push the branch, then `gh pr create` (PLAN §5.2).
    pub(crate) async fn create_pull_request(
        self: &Arc<Self>,
        id: &ThreadId,
    ) -> CoreResult<Response> {
        let thread = self.load_thread(id)?;
        let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone() else {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "only worktree threads can open a pull request",
            ));
        };
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "wait for the turn to finish before opening a pull request",
            ));
        }
        let env = self.env_async().await;
        let gh = loft_config::which("gh", env.get("PATH").map(String::as_str).unwrap_or(""))
            .ok_or_else(|| {
                ErrorBody::new(
                    ErrorCode::BadRequest,
                    "GitHub CLI (`gh`) not found — install it and run `gh auth login`",
                )
            })?;
        let (turns, items) = self.with_store(|s| Ok((s.turns(id)?, s.items(id)?)))?;
        let items = crate::handoff::without_held(&turns, items);
        let first_prompt = items.iter().find_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        });
        let message = commit_message(first_prompt.as_deref(), &thread.title);
        let title = message.lines().next().unwrap_or(&thread.title).to_owned();
        let files = self
            .diff(id, loft_protocol::DiffScope::Thread)
            .await
            .map(|d| d.files)
            .unwrap_or_default();
        let body = crate::handoff::pr_body(
            &thread,
            &crate::forks::harness_display(&thread.harness),
            &items,
            &files,
        );
        let pr_title = title.clone();
        let url = blocking(move || {
            let dir = Path::new(&path);
            let _lets = crate::git_filters::by_mode(&thread);
            wt::commit_and_push(dir, &branch, &base, &message, &env, Some(&gh))?;
            gh_pr_create(&gh, dir, &branch, &base, &title, &body, &env)
        })
        .await?;
        // On the thread before the answer; its checks and review follow.
        self.pull_request_created(id, &url, &pr_title).await;
        Ok(Response::Text { text: url })
    }

    pub(crate) async fn unarchive_thread(self: &Arc<Self>, id: &ThreadId) -> CoreResult<Response> {
        let mut thread = self.load_thread(id)?;
        if thread.status != ThreadStatus::Archived {
            return Ok(Response::Thread { thread });
        }
        let remotes = match thread.workspace {
            ThreadWorkspace::Workbench { .. } => self.fetch_ahead(thread).await,
            _ => Remotes::default(),
        };
        // It doesn't go for good meanwhile.
        let _last = self.deleting.last.lock().await;
        thread = self.load_thread(id)?;
        let making = match thread.workspace {
            ThreadWorkspace::Worktree { .. } | ThreadWorkspace::Workbench { .. } => {
                let making = self.worktree_lock.lock().await;
                // (That can take a while.)
                thread = self.load_thread(id)?;
                Some(making)
            }
            _ => None,
        };
        // Another window was faster.
        if thread.status != ThreadStatus::Archived {
            return Ok(Response::Thread { thread });
        }
        if let ThreadWorkspace::Worktree { path, branch, base } = &thread.workspace
            && !Path::new(path).exists()
        {
            let (repo, dir, b) = (
                self.repo_of_id(&thread)?,
                PathBuf::from(path),
                branch.clone(),
            );
            let restored = blocking(move || {
                wt::prune(&repo)?;
                if !wt::has_branch(&repo, &b) {
                    return Ok(false);
                }
                wt::add_existing(&repo, &dir, &b)?;
                Ok(true)
            })
            .await?;
            // Its branch is gone: the next message makes a new worktree.
            if !restored {
                thread.workspace = ThreadWorkspace::Released {
                    path: path.clone(),
                    branch: branch.clone(),
                    base: base.clone(),
                    tip: None,
                };
            }
        }
        if let ThreadWorkspace::Workbench { path, parts } = thread.workspace.clone()
            && !Path::new(&path).exists()
        {
            Box::pin(self.bench_again(&mut thread, path, parts, remotes)).await?;
        }
        drop(making);
        thread.status = self.status_at_rest(&thread)?;
        thread.updated_at_ms = now_ms();
        self.save_thread(&thread)?;
        // Its limit may have reset meanwhile: nobody waits for that of an
        // archived one.
        self.limit_changed(id, thread.limit);
        Ok(Response::Thread { thread })
    }

    pub(crate) async fn archive_thread(
        self: &Arc<Self>,
        id: &ThreadId,
        force: bool,
    ) -> CoreResult<Response> {
        self.archive_and(id, force, Vec::new).await
    }

    /// Another chat has gone on from thread `id`, in the same place and with
    /// what its added folders' copies held. So what nobody committed in those
    /// keeps it from nothing: it is kept where such files are.
    pub(crate) async fn archive_gone_on(self: &Arc<Self>, id: &ThreadId) -> CoreResult<Response> {
        self.archive_with(id, Added::Settle, Vec::new).await
    }

    /// `also`: what is written down with it, in one stroke.
    pub(crate) async fn archive_and(
        self: &Arc<Self>,
        id: &ThreadId,
        force: bool,
        also: impl FnOnce() -> Vec<Event> + Send,
    ) -> CoreResult<Response> {
        self.archive_with(id, Added::AsItsOwn { force }, also).await
    }

    async fn archive_with(
        self: &Arc<Self>,
        id: &ThreadId,
        how: Added,
        also: impl FnOnce() -> Vec<Event> + Send,
    ) -> CoreResult<Response> {
        let force = matches!(how, Added::AsItsOwn { force: true });
        let thread = self.load_thread(id)?;
        let _lets = self.filters_by_mode(&thread).await;
        // A fork sharing this worktree keeps it alive.
        let shared = self.shares_folder(&thread)?;
        if let ThreadWorkspace::Worktree { path, .. } = &thread.workspace
            && !shared
        {
            let dir = PathBuf::from(path);
            if !force && dir.exists() {
                let d = dir.clone();
                if blocking(move || wt::is_dirty(&d)).await? {
                    return Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "The worktree has uncommitted changes",
                    ));
                }
            }
        }
        if let ThreadWorkspace::Workbench { path, parts } = &thread.workspace
            && !shared
            && !force
        {
            let (bench, parts) = (PathBuf::from(path), parts.clone());
            if blocking(move || Ok(crate::workbenches::holds_work(&bench, &parts))).await? {
                return Err(ErrorBody::new(
                    ErrorCode::Conflict,
                    "The worktree has uncommitted changes",
                ));
            }
        }
        let added = copies_added(&thread);
        if matches!(how, Added::AsItsOwn { force: false }) && !added.is_empty() {
            let dirs: Vec<PathBuf> = added.iter().map(|copy| copy.dir.clone()).collect();
            let is_dirty = |dir: &PathBuf| dir.exists() && wt::is_dirty(dir).unwrap_or(true);
            if blocking(move || Ok(dirs.iter().any(is_dirty))).await? {
                return Err(ErrorBody::new(
                    ErrorCode::Conflict,
                    "The worktree has uncommitted changes",
                ));
            }
        }
        // Everything in it is in the base: its branch can go too.
        let cfg = self.config().worktrees.clone();
        let drop_added = cfg.cleans_up() && cfg.delete_branch;
        let drop_branch = cfg.cleans_up() && cfg.delete_branch && !shared;
        // Stop the agent session, then the thread's shell.
        self.stop_thread_actor(id).await?;
        let mut thread = self.load_thread(id)?;
        if let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone()
            && !shared
        {
            let (repo, dir, b) = (
                self.repo_of_id(&thread)?,
                PathBuf::from(&path),
                branch.clone(),
            );
            let head = thread
                .pull_request
                .as_ref()
                .filter(|pr| pr.state == loft_protocol::PullRequestState::Merged)
                .and_then(|pr| pr.head.clone());
            let base2 = base.clone();
            let tip = blocking(move || {
                // Looked at again on the spot: nothing new since.
                let landed = drop_branch
                    && wt::worktree_landed(&repo, &dir, &b, &base2, head.as_deref(), None)
                        .unwrap_or(false);
                if dir.exists() {
                    wt::remove(&repo, &dir, force)?;
                }
                if let Err(err) = wt::prune(&repo) {
                    // (Its repository is gone, say. The copy is too, and mustn't hold the thread.)
                    tracing::warn!(repo = %repo.display(), "git keeps a worktree in mind: {err:#}");
                }
                if !landed {
                    return Ok(None);
                }
                let tip = wt::tip(&repo, &b)?;
                wt::delete_branch(&repo, &b)?;
                Ok(Some(tip))
            })
            .await?;
            if tip.is_some() {
                thread.workspace = ThreadWorkspace::Released {
                    path,
                    branch,
                    base,
                    tip,
                };
            }
        }
        if let ThreadWorkspace::Workbench { path, parts } = thread.workspace.clone()
            && !shared
        {
            let bench = PathBuf::from(path);
            blocking(move || crate::workbenches::remove(&bench, &parts, force, drop_branch))
                .await?;
        }
        // (Its next message makes them again.)
        match how {
            Added::Settle => self.settle_added(&thread, copies_added(&thread)).await,
            Added::AsItsOwn { .. } => {
                for copy in copies_added(&thread) {
                    put_away(copy, force, drop_added).await?;
                }
            }
        }
        thread.landed = false;
        thread.status = ThreadStatus::Archived;
        thread.updated_at_ms = now_ms();
        thread.waiting_on.clear();
        thread.nothing_waits();
        thread.on_machines.clear();
        let mut events = self.end_what_ran(id)?;
        events.push(Event::ThreadUpdated {
            thread: thread.clone(),
        });
        {
            // (A plan's card is among it, and changes only under this.)
            let _starting = crate::lock(&self.starting_threads);
            events.extend(also());
            self.commit(events)?;
        }
        Ok(Response::Thread { thread })
    }
}

impl Core {
    /// Where the copies for `thread` go: a folder for each project, or for
    /// the folder that a chat outside projects was given.
    pub(crate) fn copies_dir(&self, thread: &Thread, project: &loft_protocol::Project) -> PathBuf {
        let name = match &thread.folder {
            Some(folder) if self.is_chats(project) => loft_protocol::folder_name(folder),
            _ => &project.name,
        };
        self.opts().worktrees_dir.join(slug_or(name, "project"))
    }

    /// Every repository that remembers something of `thread`.
    fn repos_of(&self, thread: &Thread) -> CoreResult<Vec<PathBuf>> {
        // (Its project may be set aside already.)
        let project = self.with_store(|s| s.project_even_aside(&thread.project_id))?;
        let mut repos: Vec<PathBuf> = (project.iter())
            .filter_map(|project| self.repo_of(thread, project))
            .collect();
        if let ThreadWorkspace::Workbench { parts, .. } = &thread.workspace {
            let copies = parts.iter().filter_map(|part| part.copy.as_ref());
            repos.extend(copies.map(|copy| PathBuf::from(&copy.repo)));
        }
        repos.extend(copies_added(thread).into_iter().map(|copy| copy.repo));
        let starts = thread.added.iter().filter_map(|f| f.from.as_ref());
        repos.extend(starts.map(|from| PathBuf::from(&from.repo)));
        repos.retain(|repo| !repo.as_os_str().is_empty());
        repos.sort();
        repos.dedup();
        Ok(repos)
    }

    /// What thread `id` was doing ended with its actor: neither the next
    /// start of the daemon nor its coordinator has to take it for cut off.
    pub(crate) fn end_what_ran(&self, id: &ThreadId) -> CoreResult<Vec<Event>> {
        let (turns, items, requests, line) = self.with_store(|s| {
            let ran = (s.running_turns()?, s.in_progress_items()?);
            Ok((ran.0, ran.1, s.requests(id)?, s.queue(id)?))
        })?;
        let items = items.into_iter().filter(|item| item.thread_id == *id);
        let mut events: Vec<Event> = items
            .map(|mut item| {
                item.status = ItemStatus::Completed;
                item.updated_at_ms = now_ms();
                Event::ItemUpserted { item }
            })
            .collect();
        let (open, answered): (Vec<_>, Vec<_>) = requests
            .into_iter()
            .partition(|r| r.status == RequestStatus::Open);
        events.extend(crate::thread::held::put_away(id, answered, &line));
        events.extend(open.into_iter().map(|mut request| {
            request.status = RequestStatus::Expired;
            Event::RequestUpdated { request }
        }));
        let turns = turns.into_iter().filter(|turn| turn.thread_id == *id);
        events.extend(turns.map(|mut turn| {
            turn.status = TurnStatus::Interrupted;
            turn.ended_at_ms = Some(now_ms());
            Event::TurnUpdated { turn }
        }));
        Ok(events)
    }

    /// Delete a thread for good: stop it, remove its worktree (keeping the
    /// branch, and what isn't committed) and checkpoint refs, then erase it
    /// from the store.
    pub(crate) async fn delete_thread(self: &Arc<Self>, id: &ThreadId) -> CoreResult<Response> {
        let project = self.load_thread(id)?.project_id;
        let mut copies = self.keeps_copies(&project)?;
        self.delete_thread_with(id, &mut copies).await?;
        Ok(Response::Ok)
    }

    /// The same, also for one that was set aside. `copies`: what becomes of
    /// its worktree.
    pub(crate) async fn delete_thread_with(
        self: &Arc<Self>,
        id: &ThreadId,
        copies: &mut Copies,
    ) -> CoreResult<()> {
        self.delete_thread_if(id, copies, |_| true).await.map(drop)
    }

    /// [`Self::delete_thread_with`], if `goes` still says so once nobody works
    /// in it any more: whether it went.
    async fn delete_thread_if(
        self: &Arc<Self>,
        id: &ThreadId,
        copies: &mut Copies,
        goes: impl Fn(&Thread) -> bool,
    ) -> CoreResult<bool> {
        self.thread_even_aside(id)?;
        self.stop_thread_actor(id).await?;
        self.keep_sources_of(id).await;
        // A place it is getting is known first. (Not once nothing else can be
        // deleted: a remote may be slow.)
        let _its_turn = self.place_turn(id).await;
        // From here on it has no actor that would write it anew.
        let _last = self.deleting.last.lock().await;
        self.delete_stopped(id, copies, goes).await
    }

    fn thread_even_aside(&self, id: &ThreadId) -> CoreResult<Thread> {
        self.with_store(|s| s.thread_even_aside(id))?
            .ok_or_else(not_found)
    }

    /// Thread `id`, which nobody works on any more, goes, if `goes` still says
    /// so: whether it did. `last` is held.
    async fn delete_stopped(
        self: &Arc<Self>,
        id: &ThreadId,
        copies: &mut Copies,
        goes: impl Fn(&Thread) -> bool,
    ) -> CoreResult<bool> {
        let mut thread = self.thread_even_aside(id)?;
        if thread.workspace != ThreadWorkspace::Local {
            // Its folders may be on their way: they go with it.
            drop(self.worktree_lock.lock().await);
            thread = self.thread_even_aside(id)?;
        }
        if !goes(&thread) {
            return Ok(false);
        }
        self.commit(self.end_what_ran(id)?)?;
        let project = self.with_store(|s| s.project_even_aside(&thread.project_id))?;
        let is_free = !self.shares_folder(&thread)?;
        let others: Vec<Thread> = (self.with_store(|s| s.threads_and_aside())?.into_iter())
            .filter(|other| other.id != *id)
            .collect();
        let mut own = self.own_copies(&thread, project.as_ref());
        let added = copies_added(&thread);
        for copy in &added {
            copies.settle(copy.clone()).await;
        }
        if is_free {
            for copy in &own {
                copies.settle(copy.clone()).await;
            }
            if let ThreadWorkspace::Workbench { path, parts } = &thread.workspace {
                copies.settle_bench(path.into(), parts.clone()).await;
            }
        }
        for repo in self.repos_of(&thread)? {
            let prefix = format!("{}/{}", loft_git::REF_PREFIX, id.as_str());
            let _ = blocking(move || {
                if loft_git::repo_root(&repo).is_some() {
                    loft_git::delete_refs(&repo, &prefix)?;
                }
                Ok(())
            })
            .await;
        }
        // Its copy is gone: the branch goes too if its work is in the base
        // (and nobody else is on it).
        let cfg = self.config().worktrees.clone();
        own.retain(|_| is_free);
        own.extend(added);
        own.retain(|copy| {
            let is_on_it = |other: &Thread| {
                let is_works = match &other.workspace {
                    ThreadWorkspace::Workbench { parts, .. } => {
                        let mut copies = parts.iter().filter_map(|part| part.copy.as_ref());
                        copies.any(|its| its.branch == copy.branch)
                    }
                    workspace => workspace.branch() == Some(copy.branch.as_str()),
                };
                is_works || (copies_added(other).iter()).any(|its| its.branch == copy.branch)
            };
            let is_done = cfg.cleans_up() && cfg.delete_branch && !copy.dir.exists();
            is_done && !others.iter().any(is_on_it)
        });
        let merged = (thread.pull_request.as_ref())
            .filter(|pr| pr.state == loft_protocol::PullRequestState::Merged)
            .and_then(|pr| pr.head.clone());
        for copy in own {
            // (Which of several copies a pull request is of isn't known.)
            let is_its = copy.part.is_none() && copy.called.is_none();
            let head = merged.clone().filter(|_| is_its);
            drop_done_branch(copy, head).await;
        }
        // A chat outside projects may have worked in a repository.
        let (dir, prefix) = (
            PathBuf::from(&thread.cwd),
            format!("{}/{}", loft_git::REF_PREFIX, id.as_str()),
        );
        let _ = blocking(move || {
            if loft_git::repo_root(&dir).is_some() {
                loft_git::delete_refs(&dir, &prefix)?;
            }
            Ok(())
        })
        .await;
        // Its uploaded images, what its tabs' tools saved, and a chat's own
        // folder: with the last who worked in it. (Nothing makes it anew for
        // one that is archived.)
        let attachments = self.opts().attachments_dir.join(id.as_str());
        if let Some(own) = self.own_chat_folder(&thread, &others) {
            copies.settle_own(own, &thread.title).await;
        }
        let cwd = PathBuf::from(&thread.cwd);
        let is_own = is_made_for(&thread, &others);
        let scratch = self.opts().scratch_dir.clone();
        let own_made_dir = is_own
            && (cwd.parent().and_then(Path::parent)).is_some_and(|above| same_dir(above, &scratch));
        let of_thread = id.clone();
        let _ = blocking(move || {
            let _ = std::fs::remove_dir_all(&attachments);
            crate::pages::capture::delete_all(&of_thread);
            // In a project without a folder, what was made there may be all
            // there is of the work: only an empty one goes.
            if own_made_dir {
                let _ = std::fs::remove_dir(&cwd);
            }
            Ok(())
        })
        .await;
        self.tell_forks_of(id).await;
        self.commit(vec![Event::ThreadDeleted {
            thread_id: id.clone(),
        }])?;
        self.clear_cards_about(&thread.project_id, id);
        self.sites_thread_deleted(id);
        self.media.thread_deleted(id);
        self.who_pays.forget_chat(id);
        self.browser_thread_deleted(id);
        Ok(true)
    }

    /// The chat `id` goes for good: for an agent that wasn't there, its forks
    /// keep what was said in it. (`last` is held: none of them goes meanwhile.)
    async fn tell_forks_of(self: &Arc<Self>, id: &ThreadId) {
        let core = self.clone();
        let of = id.clone();
        let tell = move || {
            let all = core.with_store(|s| s.threads_and_aside())?;
            let told = needed(&all, |t| core.deleting.goes_too(t));
            let mut said: HashMap<Option<&TurnId>, Option<String>> = HashMap::new();
            for fork in all.iter().filter(|t| told.contains(&t.id)) {
                let Some(from) = native_parent(fork).filter(|p| p.thread_id == of) else {
                    continue;
                };
                if core.with_store(|s| s.context_summary(&fork.id))?.is_some() {
                    continue;
                }
                let text = match said.entry(from.turn_id.as_ref()) {
                    Entry::Occupied(there) => there.into_mut(),
                    Entry::Vacant(new) => new.insert(core.inherited(fork, true)?),
                };
                if let Some(text) = text.clone() {
                    core.add_summary(&fork.id, text)?;
                }
            }
            CoreResult::Ok(())
        };
        let told = tokio::task::spawn_blocking(tell).await;
        if let Err(err) = told.map_err(internal).flatten() {
            tracing::warn!(thread = %id, err = %err.message, "its forks don't know what was said in it");
        }
    }

    /// The chat `id` goes for good: for the agent that was there, its forks
    /// that haven't begun keep where they go on from.
    async fn keep_sources_of(self: &Arc<Self>, id: &ThreadId) {
        let is_from = |t: &Thread| native_parent(t).is_some_and(|p| p.thread_id == *id);
        let all = self.with_store(|s| s.threads_and_aside());
        for fork in all.unwrap_or_default().into_iter().filter(is_from) {
            if self.deleting.goes_too(&fork) {
                continue;
            }
            if let Err(err) = self.keep_source_of(&fork).await {
                tracing::warn!(thread = %fork.id, err = %err.message, "it doesn't know what it was forked from");
            }
        }
    }

    async fn keep_source_of(self: &Arc<Self>, fork: &Thread) -> CoreResult<()> {
        let Some(source) = self.source_to_keep(fork) else {
            return Ok(());
        };
        let its = {
            let threads = lock(&self.threads);
            let its = threads.get(&fork.id).filter(|h| !h.is_closed()).cloned();
            if its.is_none() {
                // (None starts while this is written.)
                self.write_source(&fork.id, source.clone())?;
            }
            its
        };
        if let Some(its) = its {
            let (reply, is_kept) = tokio::sync::oneshot::channel();
            let keep = ThreadCmd::KeepSource {
                source: source.clone(),
                reply,
            };
            // One that was just ending doesn't answer.
            match its.send(keep).is_ok().then_some(is_kept) {
                Some(is_kept) => match is_kept.await {
                    Ok(kept) => kept.map(drop)?,
                    Err(_) => self.write_source(&fork.id, source)?,
                },
                None => self.write_source(&fork.id, source)?,
            }
        }
        Ok(())
    }

    /// For a fork that nobody works on now.
    fn write_source(&self, fork: &ThreadId, source: ForkSource) -> CoreResult<()> {
        let there = self.with_store(|s| s.thread_even_aside(fork))?;
        let Some(mut there) = there else {
            return Ok(());
        };
        if let Some(parent) = there.parent.as_mut()
            && (parent.source.is_some() || there.native_session_id.is_none())
        {
            parent.source = Some(Box::new(source));
            self.save_thread(&there)?;
        }
        Ok(())
    }

    /// The folder that was made for `chat` alone, if none of `others` works
    /// in it.
    pub(crate) fn own_chat_folder<'a>(
        &self,
        chat: &Thread,
        others: impl IntoIterator<Item = &'a Thread>,
    ) -> Option<PathBuf> {
        let cwd = PathBuf::from(&chat.cwd);
        let is_ours = cwd
            .parent()
            .is_some_and(|at| same_dir(at, &self.opts().chats_dir));
        (is_ours && is_made_for(chat, others)).then_some(cwd)
    }

    /// Delete the archived threads that have been archived for longer than
    /// `threads.delete_archived_after_days` (0 = keep them). Returns how
    /// many went.
    pub async fn delete_expired_archived(self: &Arc<Self>) -> usize {
        let days = self.config().threads.delete_archived_after_days;
        if days == 0 {
            return 0;
        }
        let cutoff = now_ms() - i64::from(days) * 24 * 60 * 60 * 1000;
        // Archiving stamps `updated_at_ms`.
        let is_expired =
            |t: &Thread| t.status == ThreadStatus::Archived && t.updated_at_ms < cutoff;
        let expired: Vec<(ThreadId, ProjectId)> = match self.with_store(|s| s.threads()) {
            Ok(threads) => threads
                .into_iter()
                .filter(is_expired)
                .map(|t| (t.id, t.project_id))
                .collect(),
            Err(_) => return 0,
        };
        let mut deleted = 0;
        let mut copies: HashMap<ProjectId, Copies> = HashMap::new();
        for (id, project) in expired {
            let goes = async {
                let copies = match copies.entry(project) {
                    Entry::Occupied(there) => there.into_mut(),
                    Entry::Vacant(new) => {
                        let its = self.keeps_copies(new.key())?;
                        new.insert(its)
                    }
                };
                // Those before it took their time: it may be out of the
                // archive, or the person has just deleted it.
                let Some((_goes, thread)) = self.sets_aside(&id, is_expired).await? else {
                    return Ok(false);
                };
                // (Somebody's message may have been on its way.)
                let is_gone = self.delete_thread_if(&id, copies, is_expired).await;
                if matches!(is_gone, Ok(true)) {
                    // (Its agents keep their own copies: nobody asked for
                    // those to go.)
                    self.hide_sessions(&thread);
                } else if let Err(err) = self.stays_after_all(&id) {
                    tracing::warn!(thread = %id, err = %err.message, "a thread that stays is out of sight");
                }
                is_gone
            };
            match goes.await {
                Ok(is_gone) => deleted += usize::from(is_gone),
                Err(err) => {
                    tracing::warn!(thread = %id.as_str(), err = %err.message, "couldn't delete expired archived thread")
                }
            }
        }
        // Where the files are that nobody was asked about.
        for copies in copies.values() {
            self.say_settled(None, copies.notice());
        }
        if deleted > 0 {
            tracing::info!(deleted, days, "deleted expired archived threads");
        }
        deleted
    }

    /// Run [`Self::delete_expired_archived`] now, every hour, and whenever
    /// the config is reloaded; [`Self::check_all_landed`] now and hourly. Ends when the core is dropped (or abort it).
    pub fn spawn_archive_cleanup(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        // Worktrees removed just before the daemon last stopped.
        let worktrees_dir = self.opts().worktrees_dir.clone();
        tokio::task::spawn_blocking(move || wt::sweep_aside(&worktrees_dir));
        self.tidy_media();
        self.look_at_all_left();
        let core = Arc::downgrade(self);
        let mut changes = self.config_changes();
        tokio::spawn(async move {
            if let Some(core) = core.upgrade() {
                core.takes_up_aside();
                core.recall_last_words().await;
            }
            let mut swept: Option<std::time::Instant> = None;
            loop {
                let Some(c) = core.upgrade() else { return };
                c.delete_expired_archived().await;
                // Worktrees whose work went into their base meanwhile
                // (merged on GitHub, or elsewhere). Hourly, not on every
                // settings change: it fetches.
                if swept.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(55 * 60)) {
                    swept = Some(std::time::Instant::now());
                    c.check_all_landed().await;
                    let core = c.clone();
                    tokio::task::spawn_blocking(move || core.tidy_copies());
                }
                drop(c);
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_secs(60 * 60)) => {}
                    changed = changes.changed() => if changed.is_err() { return },
                }
            }
        })
    }
}

impl Core {
    /// The copies of a chat's added folders go with it, if nothing would be
    /// lost with them.
    pub(crate) async fn puts_away_added(&self, thread: &Thread, drops_branch: bool) -> bool {
        let _lets = self.filters_by_mode(thread).await;
        let added = copies_added(thread);
        let dirs: Vec<PathBuf> = added.iter().map(|copy| copy.dir.clone()).collect();
        let is_dirty = |dir: &PathBuf| dir.exists() && wt::is_dirty(dir).unwrap_or(true);
        if !matches!(
            blocking(move || Ok(dirs.iter().any(is_dirty))).await,
            Ok(false)
        ) {
            return false;
        }
        for copy in added {
            if let Err(err) = put_away(copy, false, drops_branch).await {
                // (What is gone already is made again with the next message.)
                tracing::warn!(thread = %thread.id, err = %err.message, "a folder's copy stays");
                return false;
            }
        }
        true
    }
}

/// What becomes of the copies of a chat's added folders when it is archived.
enum Added {
    /// The same as of its own: work that nobody committed stops it, if not
    /// `force`.
    AsItsOwn { force: bool },
    /// What nobody committed is kept elsewhere.
    Settle,
}

/// Takes away a chat's own copy of a folder it was given.
async fn put_away(copy: OwnCopy, force: bool, drops_branch: bool) -> CoreResult<()> {
    let gone = copy.clone();
    blocking(move || {
        if gone.dir.exists() {
            wt::remove(&gone.repo, &gone.dir, force)?;
        }
        if let Err(err) = wt::prune(&gone.repo) {
            tracing::warn!(repo = %gone.repo.display(), "git keeps a worktree in mind: {err:#}");
        }
        Ok(())
    })
    .await?;
    if drops_branch {
        drop_done_branch(copy, None).await;
    }
    Ok(())
}

/// Who of `all` is told what was said in the chat it is from, when that goes:
/// every native fork that stays, and those between it and that chat, from
/// which it gets that in turn when they go themselves.
fn needed(all: &[Thread], goes: impl Fn(&Thread) -> bool) -> HashSet<&ThreadId> {
    let by_id: HashMap<_, _> = all.iter().map(|t| (&t.id, t)).collect();
    let mut needed = HashSet::new();
    for stays in all.iter().filter(|t| !goes(t)) {
        let mut next = Some(stays);
        while let Some(fork) = next
            && let Some(parent) = native_parent(fork)
            && needed.insert(&fork.id)
        {
            next = by_id.get(&parent.thread_id).copied();
        }
    }
    needed
}

/// Whether the folder `thread` works in has its name, and none of `others`
/// works there.
fn is_made_for<'a>(thread: &Thread, others: impl IntoIterator<Item = &'a Thread>) -> bool {
    let name = Path::new(&thread.cwd).file_name();
    // (A fork is in the one of the chat it is from.)
    (thread.parent.is_some() || name.is_some_and(|name| name == thread.id.as_str()))
        && !others.into_iter().any(|other| other.cwd == thread.cwd)
}

/// Whether a thread's next message must first make it a worktree: a new
/// one, or again after a cleanup.
pub(crate) fn needs_workspace(workspace: &ThreadWorkspace) -> bool {
    matches!(
        workspace,
        ThreadWorkspace::NewWorktree { .. }
            | ThreadWorkspace::Released { .. }
            | ThreadWorkspace::NewWorkbench { .. }
    )
}

/// Whether two paths name the same folder (following symlinks when they
/// exist, e.g. /tmp vs /private/tmp).
fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// `gh pr create`; an already-open PR for the branch is returned instead.
fn gh_pr_create(
    gh: &Path,
    dir: &Path,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
    env: &std::collections::HashMap<String, String>,
) -> anyhow::Result<String> {
    use std::io::Write as _;
    // (It starts git to see whether something isn't committed.)
    let git = loft_git::for_another(dir, env)?;
    let mut child = std::process::Command::new(gh)
        .current_dir(dir)
        .env_clear()
        .envs(env)
        .envs(git)
        .env("GH_PROMPT_DISABLED", "1")
        .args([
            "pr", "create", "--base", base, "--head", branch, "--title", title,
        ])
        .args(["--body-file", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let url = |text: &str| {
        text.split_whitespace()
            .find(|w| w.starts_with("https://"))
            .map(str::to_owned)
    };
    if out.status.success() {
        return url(&stdout).ok_or_else(|| anyhow::anyhow!("gh printed no URL: {stdout}"));
    }
    // "a pull request for branch … already exists: https://…"
    if stderr.contains("already exists")
        && let Some(existing) = url(&stderr)
    {
        return Ok(existing);
    }
    anyhow::bail!("gh pr create failed: {}", stderr.trim())
}

/// Squash commit message: the first prompt's first line as the subject
/// (≤72 chars, cut at a word), the rest of the prompt as the body.
fn commit_message(prompt: Option<&str>, title: &str) -> String {
    let Some(prompt) = prompt.map(str::trim).filter(|p| !p.is_empty()) else {
        return title.to_owned();
    };
    let (first, rest) = prompt.split_once('\n').unwrap_or((prompt, ""));
    let first = first.trim();
    let subject = if first.chars().count() <= 72 {
        first.to_owned()
    } else {
        let cut: String = first.chars().take(72).collect();
        match cut.rfind(' ') {
            Some(i) if i > 30 => cut[..i].trim_end_matches([',', '.', ':', ';']).to_owned(),
            _ => cut,
        }
    };
    let mut msg = subject.clone();
    let body = if subject == first {
        rest.trim()
    } else {
        prompt
    };
    if !body.is_empty() {
        msg.push_str("\n\n");
        msg.push_str(body);
    }
    msg.push_str("\n\nMerged from an Aere Agents worktree thread.");
    msg
}

pub(crate) fn slug_or(text: &str, fallback: &str) -> String {
    let slug = wt::slugify(text, 40);
    if slug.is_empty() {
        fallback.to_owned()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::{WorktreeBase, commit_message, worktree_start};
    use crate::fetches::Remotes;
    use std::path::Path;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn worktree_start_points() {
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path();
        git(r, &["init", "-q", "-b", "main"]);
        git(r, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let remotes = Remotes::new(std::sync::Arc::new(std::env::vars().collect()));
        let mut says = Vec::new();
        // No remote: the main branch, as the local copy has it.
        assert_eq!(
            worktree_start(r, None, &remotes, &mut says).unwrap(),
            ("main".into(), "main".into())
        );
        let remote = tempfile::tempdir().unwrap();
        git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
        git(
            r,
            &["remote", "add", "origin", &remote.path().to_string_lossy()],
        );
        git(r, &["push", "-q", "origin", "main"]);
        let _lets = crate::git_filters::all_allowed(r);
        // With origin: fetched, from origin/main; merges back into main.
        assert_eq!(
            worktree_start(r, None, &remotes, &mut says).unwrap(),
            ("refs/remotes/origin/main".into(), "main".into())
        );
        let local = WorktreeBase {
            branch: "main".into(),
            remote: None,
        };
        assert_eq!(
            worktree_start(r, Some(local), &remotes, &mut says).unwrap(),
            ("main".into(), "main".into())
        );
        let missing = WorktreeBase {
            branch: "nope".into(),
            remote: Some("origin".into()),
        };
        assert!(worktree_start(r, Some(missing), &remotes, &mut says).is_err());
        assert!(says.is_empty(), "{says:?}");
    }

    #[test]
    fn commit_messages() {
        assert_eq!(
            commit_message(Some("Add a greet function"), "t"),
            "Add a greet function\n\nMerged from an Aere Agents worktree thread."
        );
        let long =
            "Create hello.py with a function hello(name) that returns a greeting, plus a tiny test";
        let msg = commit_message(Some(long), "t");
        let subject = msg.lines().next().unwrap();
        assert_eq!(
            subject,
            "Create hello.py with a function hello(name) that returns a greeting"
        );
        assert!(msg.contains(long), "full prompt kept in the body");
        assert_eq!(commit_message(None, "Title"), "Title");
    }
}
