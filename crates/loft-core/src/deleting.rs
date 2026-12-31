// Added for Aere Agents.
//! Deleting a chat, a thread, a project's coordinator chat or a project at
//! once, with Undo for a while.
//!
//! What is deleted is set aside first (`Event::ThreadAside`): nobody sees it
//! any more and its agents stop, and nothing of it is touched. Undo brings it
//! back as it was. Only then it is deleted for good, worktrees and the
//! agents' own copies of the chats too. A daemon that is killed before that
//! has deleted nothing. One that stops in an orderly way writes down what was
//! about to go, and the next one finishes it before anybody can see it.

use crate::chat_folders::copies_added;
use crate::forks::harness_display;
use crate::worktrees::{blocking, slug_or};
use crate::{Core, CoreResult, harness_config, internal, lock, workbenches};
use loft_git::contents::{self, Contents};
use loft_git::worktree as wt;
use loft_protocol::{
    Deletion, DeletionId, Doomed, ErrorBody, ErrorCode, Event, ForkSource, HarnessId, ItemBody,
    ItemId, Loses, Project, ProjectId, Response, Takes, Thread, ThreadId, ThreadStatus,
    ThreadWorkspace, UnsavedCopy, WorkbenchPart,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{Notify, OwnedMutexGuard, watch};
use tokio::time::Instant;

/// Somebody who takes it back at the last moment hears of it a little later.
pub(crate) const MARGIN: Duration = Duration::from_millis(250);
/// So long a new daemon waits for what is being deleted.
const TO_FINISH: Duration = Duration::from_secs(10);
/// How often an agent that doesn't start is asked to delete its own copies,
/// once for each start of the daemon.
const START_TRIES: u32 = 3;
/// So many of them are waited for at most: more than anybody deletes at once, and still a small file.
const MAX_OWED: usize = 10_000;
/// Worktrees looked into side by side.
const LOOKS_AT_ONCE: usize = 4;
const UNCOMMITTED: &str = "has changes that aren't committed";
const LOOSE: &str = "has files beside the project's folders";
const HAS_FILES: &str = "has files in it";
const THREADS: &str = "A thread's copy";
const CHATS: &str = "A chat's folder";

/// What the person deleted that isn't gone yet.
#[derive(Default)]
pub(crate) struct Deleting {
    /// Held while something is set aside: two windows that delete the same
    /// do it once.
    begins: tokio::sync::Mutex<()>,
    /// Held while an agent is asked to delete its own copies: how that went
    /// since the daemon started.
    asks: tokio::sync::Mutex<Failed>,
    open: Mutex<HashMap<DeletionId, Open>>,
    /// Told whenever there is no Undo for one any more, and when it is gone.
    pub closes: Notify,
    /// Those that are being finished.
    going: Mutex<HashMap<DeletionId, Going>>,
    /// Held while a thread goes for good: of two that work in one folder, the
    /// second sees that it is the last.
    pub last: tokio::sync::Mutex<()>,
    /// New coordinator chats that go because the ones before come back:
    /// nobody writes in them any more.
    leaves: Mutex<HashSet<ThreadId>>,
    saved: Mutex<Option<Saved>>,
    /// The windows of the person's that are there now, each with a number of
    /// its own. (Only changed with `saved` held.)
    windows: Mutex<BTreeSet<u64>>,
    /// Held while a fork gets what was said in the chat it is from: once.
    pub adds_summary: Mutex<()>,
}

/// The agents that couldn't start to delete their own copies.
#[derive(Default)]
struct Failed {
    /// The chats it was for: another try before the daemon starts anew doesn't
    /// count.
    counted: HashSet<(String, String)>,
    /// The person knows of it.
    said: HashSet<HarnessId>,
}

/// A window hears what happens as long as this is there.
pub struct WindowListens(Weak<Core>, u64);

impl Drop for WindowListens {
    fn drop(&mut self) {
        if let Some(core) = self.0.upgrade() {
            core.deleting_saved(|_| {
                lock(&core.deleting.windows).remove(&self.1);
                ((), false)
            });
        }
    }
}

/// One that Undo can still bring back.
struct Open {
    ending: Ending,
    /// Finish it now.
    now: Arc<Notify>,
    /// Held as long as its agents are being stopped.
    stops: Arc<tokio::sync::Mutex<()>>,
    is_gone: watch::Receiver<bool>,
    says_gone: watch::Sender<bool>,
    /// The windows that were there when it was deleted.
    windows: BTreeSet<u64>,
}

struct Going {
    project: ProjectId,
    thread: Option<ThreadId>,
    is_gone: watch::Receiver<bool>,
}

/// Who needs its folder or its project waits as long as this is there.
pub(crate) struct Goes {
    core: Arc<Core>,
    id: DeletionId,
    says_gone: watch::Sender<bool>,
}

impl Goes {
    fn new(core: &Arc<Core>, project: ProjectId, thread: Option<ThreadId>) -> Self {
        let (says_gone, is_gone) = watch::channel(false);
        let going = Going {
            project,
            thread,
            is_gone,
        };
        let id = DeletionId::new();
        lock(&core.deleting.going).insert(id.clone(), going);
        Self {
            core: core.clone(),
            id,
            says_gone,
        }
    }
}

impl Drop for Goes {
    fn drop(&mut self) {
        lock(&self.core.deleting.going).remove(&self.id);
        self.core.deleting.closes.notify_waiters();
        self.says_gone.send_replace(true);
    }
}

/// What it takes to finish one, also in the next daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Ending {
    project: ProjectId,
    /// `None`: the whole project.
    thread: Option<ThreadId>,
    /// The new coordinator chat in place of this one.
    #[serde(default)]
    new: Option<ThreadId>,
    /// Where its kept copies go: a folder of `<home>/kept`.
    folder: String,
    keep: bool,
    /// The copies the person was told of, by their paths, and what was in
    /// them.
    told: Vec<(String, String)>,
    /// So many files they were told go with the chat's own folder.
    #[serde(default)]
    files: FilesTold,
    /// The agents that they know keep their own copies.
    keepers: Vec<HarnessId>,
}

impl Ending {
    /// Whether `thread` goes with it.
    fn is_of(&self, thread: &Thread) -> bool {
        is_of(&self.project, self.thread.as_ref(), thread)
    }
}

/// Whether `thread` goes with `one`, or with all of `project`.
fn is_of(project: &ProjectId, one: Option<&ThreadId>, thread: &Thread) -> bool {
    *project == thread.project_id && one.is_none_or(|one| *one == thread.id)
}

impl Deleting {
    /// Whether `thread` is going for good now, too.
    pub(crate) fn goes_too(&self, thread: &Thread) -> bool {
        let is_it = |going: &Going| is_of(&going.project, going.thread.as_ref(), thread);
        lock(&self.going).values().any(is_it)
    }
}

/// The files in a chat's own folder, as the person was told of them.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct FilesTold {
    count: u32,
    has_more: bool,
    mark: String,
}

impl FilesTold {
    /// Whether these are the ones, as they were. (Of so many that they weren't
    /// all looked at, nobody knows.)
    fn are_all(&self, there: &workbenches::Beside) -> bool {
        !there.has_more && (there.files == 0 || there.mark == self.mark)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Owed {
    agent: String,
    /// The agent's own id of the chat.
    chat: String,
    /// The person was told that the agent keeps it.
    was_told: bool,
    failed_starts: u32,
}

impl Owed {
    fn key(&self) -> (String, String) {
        (self.agent.clone(), self.chat.clone())
    }
}

/// `<private>/deleting.json`
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    ending: Vec<Ending>,
    owed: Vec<Owed>,
    /// Whether an agent keeps its own copies, as it said the last time.
    keeps: BTreeMap<String, bool>,
    /// What the person has to be told once a window is there.
    unsaid: Vec<(String, bool)>,
}

/// What becomes of the worktrees of threads that are deleted for good, and of
/// chats' own folders.
pub(crate) struct Copies {
    /// `<home>/kept`
    root: PathBuf,
    folder: String,
    keep: bool,
    /// By path.
    told: HashMap<String, String>,
    files: FilesTold,
    /// Those that stayed though the person wasn't told so.
    kept: Vec<Kept>,
}

/// A copy (a git worktree) that a thread has.
#[derive(Debug, Clone)]
pub(crate) struct OwnCopy {
    pub repo: PathBuf,
    pub dir: PathBuf,
    pub branch: String,
    pub base: String,
    /// What it is called in the thread's workbench, if it is in one.
    pub part: Option<String>,
    /// The folder that the person gave this chat alone, if it is of one.
    pub called: Option<String>,
}

impl OwnCopy {
    /// The workbench it is in.
    fn bench(&self) -> Option<&Path> {
        self.part.as_ref().and_then(|_| self.dir.parent())
    }

    /// Whether what is at its path can be it. What stands in the place of its
    /// workbench can lead into another thread's.
    fn is_in_place(&self) -> bool {
        self.bench().is_none_or(workbenches::is_real)
    }

    /// What it is called among the kept ones.
    fn name(&self) -> String {
        let name = |dir: Option<&Path>| {
            let name = dir.and_then(Path::file_name).unwrap_or_default();
            name.to_string_lossy().into_owned()
        };
        match &self.part {
            Some(part) => format!("{}-{part}", name(self.bench())),
            None => name(Some(&self.dir)),
        }
    }
}

/// The branch of a copy that is gone goes too, if its work is in the base.
/// `merged`: where its pull request was merged.
pub(crate) async fn drop_done_branch(copy: OwnCopy, merged: Option<String>) {
    let _ = blocking(move || {
        let (repo, branch) = (&copy.repo, &copy.branch);
        // (Not one that a kept copy is on: git refuses that.)
        if loft_git::repo_root(repo).is_some()
            && wt::has_branch(repo, branch)
            && wt::branch_landed(repo, branch, &copy.base, merged.as_deref(), None)?
        {
            wt::delete_branch(repo, branch)?;
        }
        Ok(())
    })
    .await;
}

#[derive(Debug, PartialEq, Eq)]
struct Kept {
    path: PathBuf,
    what: &'static str,
    /// After `what`.
    because: String,
    is_problem: bool,
}

fn not_there() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "it isn't there (any more)")
}

/// "Aere Site-2026-12-14"
fn kept_folder(project: &str, day: &str) -> String {
    let is_odd = |c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c);
    let safe = project.replace(is_odd, "-");
    let safe = safe.trim_matches([' ', '.']);
    let mut safe = if safe.is_empty() { "Project" } else { safe };
    // A folder's name holds 255 bytes.
    while safe.len() > 200 {
        let last = safe.char_indices().next_back();
        safe = &safe[..last.map_or(0, |(at, _)| at)];
    }
    format!("{safe}-{day}")
}

fn mark(contents: &Contents) -> String {
    format!("{:x}", Sha256::digest(contents.said()))
}

/// The line of a person's error, short enough for a notice.
pub(crate) fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    crate::agent_limits::shorten(line.trim(), 200)
}

impl Copies {
    /// `copy`, in which nobody works any more, goes: away if nothing would be
    /// lost, else to the kept ones.
    pub(crate) async fn settle(&mut self, copy: OwnCopy) {
        let keep = self.keep;
        let at = copy.dir.clone();
        self.goes(at, move |to, told| settle(&copy, to, keep, told))
            .await;
    }

    /// The same for the workbench at `bench`, once its copies were settled.
    pub(crate) async fn settle_bench(&mut self, bench: PathBuf, parts: Vec<WorkbenchPart>) {
        let at = bench.clone();
        self.goes(at, move |to, told| {
            settle_bench(&bench, &parts, to, told.is_some())
        })
        .await;
    }

    /// The same for the folder `dir` that was made for a chat alone, which
    /// is called `title`.
    pub(crate) async fn settle_own(&mut self, dir: PathBuf, title: &str) {
        let (name, files) = (slug_or(title, "chat"), self.files.clone());
        self.goes(dir.clone(), move |to, _| {
            settle_own(&dir, to, &name, &files)
        })
        .await;
    }

    async fn goes(
        &mut self,
        at: PathBuf,
        settle: impl FnOnce(&Path, Option<String>) -> Option<Kept> + Send + 'static,
    ) {
        // (Read from a file, for one that the last daemon left.)
        let folder = Path::new(&self.folder);
        let to = self.root.join(
            folder
                .file_name()
                .unwrap_or(std::ffi::OsStr::new("Project")),
        );
        let told = self.told.get(&*at.to_string_lossy()).cloned();
        match tokio::task::spawn_blocking(move || settle(&to, told)).await {
            Ok(kept) => self.kept.extend(kept),
            Err(err) => tracing::error!(%err, copy = %at.display(), "a thread's copy stays"),
        }
    }

    /// What the person hasn't been told, and whether something went wrong.
    pub(crate) fn notice(&self) -> Option<(String, bool)> {
        let kept = &self.kept;
        let has_problem = kept.iter().any(|one| one.is_problem);
        let first = kept.iter().find(|one| one.is_problem).or(kept.first())?;
        let path = first.path.display();
        let (what, because) = (first.what, &first.because);
        let one = format!("{what} {because}, so it's kept in {path}.");
        // (Those of one project are kept side by side.)
        let rest = kept.iter().filter(|one| one.path != first.path);
        let folders: HashSet<_> = rest.filter_map(|one| one.path.parent()).collect();
        let folder = (folders.len() == 1).then(|| folders.into_iter().next());
        let folder = folder.flatten().filter(|it| !it.as_os_str().is_empty());
        let place = folder.map_or_else(|| "too".into(), |it| format!("in {}", it.display()));
        let more = match kept.len() - 1 {
            0 => String::new(),
            1 => format!(" 1 more is kept {place}."),
            n => format!(" {n} more are kept {place}."),
        };
        Some((one + &more, has_problem))
    }
}

fn stays(path: &Path, because: &str, is_problem: bool) -> Option<Kept> {
    Some(Kept {
        path: path.to_owned(),
        what: THREADS,
        because: because.to_owned(),
        is_problem,
    })
}

/// `None`: it is as the person was told.
fn settle(copy: &OwnCopy, to: &Path, keep: bool, told: Option<String>) -> Option<Kept> {
    let (repo, dir) = (&*copy.repo, &*copy.dir);
    if dir.symlink_metadata().is_err() || !copy.is_in_place() {
        return None;
    }
    // (Looked at again: the question may be a while ago.)
    let now = Contents::of(repo, dir);
    let because = now.kept_because();
    if !now.is_listed {
        return stays(dir, because.unwrap_or("can't be read by git"), true);
    }
    let remove = || {
        let holder = copy.bench().unwrap_or(dir);
        let gone = wt::remove_beside(repo, dir, holder, true).and_then(|()| wt::prune(repo));
        if let Err(err) = &gone {
            tracing::warn!(%err, "a deleted thread's copy stays");
        }
        match dir.exists() {
            true => stays(dir, "couldn't be removed", true),
            false => None,
        }
    };
    if now.files == 0 {
        return match because {
            Some(because) => stays(dir, because, false),
            None => remove(),
        };
    }
    let is_as_told = told.as_ref().is_some_and(|told| *told == mark(&now));
    // Exactly what they said may go.
    if !keep && now.is_only_files() && is_as_told {
        return remove();
    }
    let kept = place_for(to, &copy.name())
        .and_then(|place| contents::move_worktree(repo, dir, &place).map(|()| place));
    match kept {
        Ok(place) if keep && told.is_some() => {
            tracing::info!(place = %place.display(), "kept a deleted thread's copy");
            None
        }
        Ok(place) => {
            let changed = match told {
                Some(_) => "changed after you were asked",
                None => UNCOMMITTED,
            };
            stays(&place, because.unwrap_or(changed), false)
        }
        Err(err) => {
            tracing::warn!(%err, "a deleted thread's copy stays where it is");
            stays(dir, "couldn't be moved", true)
        }
    }
}

/// What is left of a workbench goes: links to the project's folders, never
/// those, and what agents keep for themselves. Files that somebody put beside
/// them are kept. `is_told`: the person knows of those.
fn settle_bench(bench: &Path, parts: &[WorkbenchPart], to: &Path, is_told: bool) -> Option<Kept> {
    if bench.symlink_metadata().is_err() {
        return None;
    }
    if !workbenches::is_real(bench) {
        return stays(bench, "was replaced by something else", true);
    }
    let mut copies = parts.iter().filter(|part| part.copy.is_some());
    if copies.any(|part| bench.join(&part.name).symlink_metadata().is_ok()) {
        // One had to stay where it is, and that was said.
        return None;
    }
    let beside = workbenches::look_beside(bench, parts);
    if beside.as_ref().is_ok_and(|it| it.is_known_to_git) {
        return stays(bench, "has another copy that git knows in it", false);
    }
    let beside = beside.and_then(|it| workbenches::unlink_all(bench, parts).map(|()| it));
    let gone = match beside {
        Ok(it) if it.files == 0 && !it.has_more => wt::set_aside(bench),
        // (There may be such a copy in what wasn't looked through.)
        Ok(it) if it.has_more => return stays(bench, LOOSE, false),
        Ok(_) => {
            let name = bench.file_name().unwrap_or_default().to_string_lossy();
            let kept = place_for(to, &name).and_then(|place| {
                std::fs::rename(bench, &place)?;
                Ok(place)
            });
            return match kept {
                Ok(_) if is_told => None,
                Ok(place) => stays(&place, LOOSE, false),
                Err(err) => {
                    tracing::warn!(%err, "a deleted thread's folder stays where it is");
                    stays(bench, "couldn't be moved", true)
                }
            };
        }
        Err(err) => Err(err.into()),
    };
    gone.err().and_then(|err| {
        tracing::warn!(%err, "a deleted thread's folder stays");
        stays(bench, "couldn't be removed", true)
    })
}

/// A chat's own folder goes with the files that the person was told of. One
/// with others in it is kept, called `name`.
fn settle_own(dir: &Path, to: &Path, name: &str, told: &FilesTold) -> Option<Kept> {
    let there = match workbenches::is_real(dir) {
        true => workbenches::look_beside(dir, &[]),
        // (Of a link only that itself goes.)
        false => Ok(workbenches::Beside::default()),
    };
    let stays = |path: &Path, because: &str, is_problem| {
        let kept = stays(path, because, is_problem)?;
        Some(Kept {
            what: CHATS,
            ..kept
        })
    };
    let is_known_to_git =
        |there: &workbenches::Beside| there.is_known_to_git || there.has_more && knows_git(dir);
    match there {
        Ok(there) if told.are_all(&there) => {
            let gone = std::fs::remove_dir_all(dir);
            let err = gone.err().filter(|_| dir.symlink_metadata().is_ok())?;
            tracing::warn!(%err, "a deleted chat's folder stays");
            stays(dir, "couldn't be removed", true)
        }
        Ok(there) if is_known_to_git(&there) => {
            stays(dir, "has a copy that git knows in it", false)
        }
        Ok(_) => {
            let kept = place_for(to, name).and_then(|place| {
                std::fs::rename(dir, &place)?;
                Ok(place)
            });
            match kept {
                // They were told that it is kept.
                Ok(_) if told.has_more => None,
                Ok(place) if told.count == 0 => stays(&place, HAS_FILES, false),
                Ok(place) => stays(&place, "changed after you were asked", false),
                Err(err) => {
                    tracing::warn!(%err, "a deleted chat's folder stays where it is");
                    stays(dir, "couldn't be moved", true)
                }
            }
        }
        Err(err) => {
            tracing::warn!(%err, "a deleted chat's folder can't be read");
            stays(dir, "couldn't be looked through", true)
        }
    }
}

/// Whether git remembers where something in `dir` is, however much there is
/// in it, or that can't be told.
fn knows_git(dir: &Path) -> bool {
    let mut look = vec![dir.to_owned()];
    while let Some(dir) = look.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return true;
        };
        for entry in entries {
            let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|kind| (e, kind))) else {
                return true;
            };
            if entry.file_name() != ".git" {
                look.extend(kind.is_dir().then(|| entry.path()));
            } else if workbenches::has_worktrees(&entry.path(), kind.is_dir()) {
                return true;
            }
        }
    }
    false
}

/// Where something called `own` can go in the folder `to`.
fn place_for(to: &Path, own: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(!own.is_empty(), "no name");
    make_private(to)?;
    let mut place = to.join(own);
    let mut n = 2;
    while place.symlink_metadata().is_ok() {
        place = to.join(format!("{own}-{n}"));
        n += 1;
    }
    Ok(place)
}

/// A folder that only this user can look into.
fn make_private(dir: &Path) -> std::io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)
}

impl Deleting {
    /// Reads or changes what is written down, and writes it down again if
    /// that changed it.
    fn saved<T>(&self, file: Option<&Path>, change: impl FnOnce(&mut Saved) -> (T, bool)) -> T {
        let mut saved = lock(&self.saved);
        let saved = saved.get_or_insert_with(|| {
            file.and_then(|file| std::fs::read(file).ok())
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default()
        });
        let (answer, is_changed) = change(saved);
        if is_changed
            && let Some(file) = file
            && let Err(err) = serde_json::to_vec_pretty(saved)
                .map_err(std::io::Error::other)
                .and_then(|json| loft_config::replace_private(file, &json))
        {
            tracing::warn!(%err, "couldn't write down what is being deleted");
        }
        answer
    }
}

/// The chats that go, and what the person has to know of that.
struct Doom {
    project: Project,
    /// All of them, the coordinator's too. For a project: those that aren't
    /// set aside already.
    threads: Vec<Thread>,
    is_project: bool,
}

impl Core {
    fn deleting_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("deleting.json"))
    }

    fn deleting_saved<T>(&self, change: impl FnOnce(&mut Saved) -> (T, bool)) -> T {
        crate::InStore::is_not_entered();
        self.deleting.saved(self.deleting_file().as_deref(), change)
    }

    // MARK: Looking

    fn doom(&self, what: &Doomed) -> CoreResult<Doom> {
        let of = |project_id: &ProjectId, threads, is_project| {
            Ok(Doom {
                project: self.project(project_id)?,
                threads,
                is_project,
            })
        };
        match what {
            Doomed::Thread { thread_id } => {
                self.check_no_coordinator(thread_id)?;
                let thread = self.load_thread(thread_id)?;
                of(&thread.project_id.clone(), vec![thread], false)
            }
            Doomed::Coordinator { project_id } => {
                let id = self.coordinator_of(project_id).ok_or_else(not_there)?;
                let thread = self.load_thread(&id)?;
                // Nothing to delete, and one more would be the same.
                if !thread.is_started() {
                    return Err(not_there());
                }
                of(project_id, vec![thread], false)
            }
            Doomed::Project { project_id } => {
                let threads = self.with_store(|s| s.threads_of(project_id))?;
                of(project_id, threads, true)
            }
        }
    }

    /// What Undo couldn't bring back, but for the copies.
    fn loses(&self, doom: &Doom) -> CoreResult<Loses> {
        let running = self.with_store(|s| s.running_turns())?;
        let mut loses = Loses::default();
        for thread in &doom.threads {
            let is_at_work = matches!(
                thread.status,
                ThreadStatus::Running | ThreadStatus::WaitingApproval
            ) || running.iter().any(|turn| turn.thread_id == thread.id)
                || self.plan_use.is_changing(&thread.id);
            let has_left_something = !thread.waiting_on.is_empty() || thread.starts_again;
            // A chat outside projects goes on in the background meanwhile.
            let stops = is_at_work || has_left_something && thread.role.is_some();
            if stops && doom.is_project && thread.is_coordinator() {
                loses.coordinator_works = true;
            } else if stops {
                loses.working += 1;
            } else if has_left_something {
                loses.background += 1;
            } else if thread.is_started()
                && sessions_of(thread).is_empty()
                && source_of(thread).is_none()
            {
                loses.unsaved += 1;
            }
        }
        Ok(loses)
    }

    /// The agents of these chats that keep their own copies.
    fn keepers(&self, threads: &[Thread]) -> Vec<HarnessId> {
        let agents: BTreeSet<_> = threads.iter().flat_map(sessions_of).map(|s| s.0).collect();
        let mut keepers: Vec<_> = agents.into_iter().map(HarnessId).collect();
        keepers.retain(|agent| self.keeps_chats(agent));
        keepers.sort_by_key(harness_display);
        keepers
    }

    pub(crate) fn keeps_chats(&self, agent: &HarnessId) -> bool {
        let said = self.deleting_saved(|saved| (saved.keeps.get(agent.as_str()).copied(), false));
        said.unwrap_or_else(|| self.harness(agent).is_some_and(|it| it.keeps_chats()))
    }

    /// Whether `agent` is asked to delete its own copies, and known to do it.
    pub(crate) fn deletes_chats(&self, agent: &HarnessId) -> bool {
        let said = self.deleting_saved(|saved| (saved.keeps.get(agent.as_str()).copied(), false));
        let Some(harness) = self.harness(agent) else {
            return false;
        };
        harness_config(&self.config(), agent).enabled
            && said.map_or(harness.deletes_chats(), |keeps| !keeps)
    }

    /// `agent` says that it can delete its own copies.
    pub(crate) fn can_delete_chats(&self, agent: &HarnessId) {
        self.deleting_saved(|saved| {
            let was = saved.keeps.insert(agent.to_string(), false);
            ((), was != Some(false))
        });
    }

    /// The agents of these chats, if every one of them deletes its own
    /// copies: none that another chat goes on with.
    fn deleters(&self, threads: &[Thread]) -> CoreResult<Vec<HarnessId>> {
        let goes: BTreeSet<_> = threads.iter().flat_map(sessions_of).collect();
        let all = self.with_store(|s| s.threads_and_aside())?;
        let stay = all.iter().filter(|t| threads.iter().all(|g| g.id != t.id));
        // (One that a fork has yet to read goes only once that has begun.)
        let mut held = stay.flat_map(|t| sessions_of(t).into_iter().chain(source_of(t)));
        if held.any(|one| goes.contains(&one)) {
            return Ok(Vec::new());
        }
        let agents: BTreeSet<_> = goes.into_iter().map(|(agent, _)| agent).collect();
        let mut deleters: Vec<_> = agents.into_iter().map(HarnessId).collect();
        if !deleters.iter().all(|agent| self.deletes_chats(agent)) {
            return Ok(Vec::new());
        }
        deleters.sort_by_key(harness_display);
        Ok(deleters)
    }

    fn kept_dir(&self) -> PathBuf {
        match &self.opts().paths {
            Some(paths) => paths.kept_dir(),
            // (Tests.)
            None => self.opts().worktrees_dir.with_extension("kept"),
        }
    }

    pub(crate) async fn look_at_delete(&self, what: &Doomed) -> CoreResult<Takes> {
        let mut doom = self.doom(what)?;
        let copies = self.unsaved_copies(&doom).await?;
        let files = self.files_that_go(&doom).await?;
        // (git took its time.)
        doom = self.doom(what)?;
        let mut loses = self.loses(&doom)?;
        loses.copies = copies;
        (loses.files, loses.has_more_files) = (files.count, files.has_more);
        loses.files_mark = files.mark;
        let kept_in = self.kept_dir();
        let home = std::env::home_dir();
        let own = home
            .as_deref()
            .and_then(|home| kept_in.strip_prefix(home).ok());
        let mut takes = Takes {
            keepers: self.keepers(&doom.threads),
            kept_in: match own {
                Some(own) => format!("~/{}", own.display()),
                None => kept_in.display().to_string(),
            },
            loses,
            ..Takes::default()
        };
        if doom.is_project {
            self.count_all(&doom, &mut takes).await;
        }
        Ok(takes)
    }

    /// Everything a project has.
    async fn count_all(&self, doom: &Doom, takes: &mut Takes) {
        let id = &doom.project.id;
        let is_there = |t: &&Thread| t.is_started() || t.status == ThreadStatus::Archived;
        takes.has_coordinator = doom.threads.iter().any(|t| t.is_coordinator());
        let threads = doom.threads.iter().filter(|t| !t.is_coordinator());
        takes.threads = threads.clone().filter(is_there).count() as u32;
        let automations = self.with_store(|s| s.automations()).unwrap_or_default();
        let its = automations.iter().filter(|a| a.spec.project_id == *id);
        takes.automations = its.count() as u32;
        takes.allowed = self.count_allowed(id);
        // What can't be read isn't counted, and goes all the same.
        if let Ok(Response::Notes { notes, .. }) = self.list_notes(id).await {
            takes.notes = notes.notes.len() as u32;
        }
        match self.moved_tools(id) {
            Ok(tools) => takes.moved_tools = tools,
            Err(_) => takes.tools_unread = true,
        }
        // (Their files are read, so not on the way of others.)
        let tools = self.with_kit(id, |kit| Ok(kit.tools()?.len()));
        takes.tools = tools.await.unwrap_or_default() as u32;
        let skills = self.with_kit(id, |kit| Ok(kit.skills()?.len()));
        takes.skills = skills.await.unwrap_or_default() as u32;
        if let Ok((count, bytes)) = self.count_artifacts(&doom.project).await {
            (takes.artifacts, takes.artifact_bytes) = (count, bytes);
        }
    }

    /// The tools of the project that are in no agent's settings any more since
    /// they moved there. An error: they can't be read.
    fn moved_tools(&self, project: &ProjectId) -> CoreResult<u32> {
        let Some(places) = &self.places else {
            return Ok(0);
        };
        let id = uuid::Uuid::parse_str(project.as_str()).map_err(internal)?;
        let tools = places.kits().of(id).tools();
        let tools = tools.map_err(|why| ErrorBody::new(ErrorCode::Conflict, why.0))?;
        Ok(tools.iter().filter(|it| it.origin.is_some()).count() as u32)
    }

    /// A project that goes with no Undo takes no tool along that is nowhere
    /// else: whoever asks from another device isn't told of it first.
    fn check_no_moved_tools(&self, project: &ProjectId) -> CoreResult<()> {
        let why = match self.moved_tools(project) {
            Ok(0) => return Ok(()),
            Ok(1) => "It has a tool that moved into it from your agents.",
            Ok(_) => "It has tools that moved into it from your agents.",
            Err(_) => "Its tools can’t be read.",
        };
        let why = format!("{why} Delete the project on its own computer.");
        Err(ErrorBody::new(ErrorCode::Conflict, why))
    }

    /// The copies that `thread` has: its worktree, or those in its workbench.
    pub(crate) fn own_copies(&self, thread: &Thread, project: Option<&Project>) -> Vec<OwnCopy> {
        match &thread.workspace {
            ThreadWorkspace::Worktree { path, branch, base } => {
                let repo = project.and_then(|project| self.repo_of(thread, project));
                let copy = repo.map(|repo| OwnCopy {
                    repo,
                    dir: PathBuf::from(path),
                    branch: branch.clone(),
                    base: base.clone(),
                    part: None,
                    called: None,
                });
                copy.into_iter().collect()
            }
            ThreadWorkspace::Workbench { path, parts } => (parts.iter())
                .filter_map(|part| {
                    let copy = part.copy.as_ref()?;
                    Some(OwnCopy {
                        repo: PathBuf::from(&copy.repo),
                        dir: Path::new(path).join(&part.name),
                        branch: copy.branch.clone(),
                        base: copy.base.clone(),
                        part: Some(part.name.clone()),
                        called: None,
                    })
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The copies that go with it and have changes nobody committed.
    async fn unsaved_copies(&self, doom: &Doom) -> CoreResult<Vec<UnsavedCopy>> {
        let gone: HashSet<&ThreadId> = doom.threads.iter().map(|t| &t.id).collect();
        let all = self.with_store(|s| s.threads_and_aside())?;
        let mut seen = HashSet::new();
        let mut looks = Vec::new();
        for thread in &doom.threads {
            let is_bench = matches!(thread.workspace, ThreadWorkspace::Workbench { .. });
            let copies = self.own_copies(thread, Some(&doom.project));
            let added = copies_added(thread).into_iter();
            looks.extend(added.map(|copy| (thread, Some(copy))));
            if copies.is_empty() && !is_bench {
                continue;
            }
            // Somebody else goes on in it.
            let is_shared = all.iter().any(|t| {
                !gone.contains(&t.id) && t.status != ThreadStatus::Archived && t.cwd == thread.cwd
            });
            if is_shared || !seen.insert(&thread.cwd) {
                continue;
            }
            looks.extend(copies.into_iter().map(|copy| (thread, Some(copy))));
            looks.extend(is_bench.then_some((thread, None)));
        }
        let mut copies = Vec::new();
        for some in looks.chunks(LOOKS_AT_ONCE) {
            let looking: Vec<_> = (some.iter().cloned())
                .map(|(thread, copy)| {
                    let thread = thread.clone();
                    tokio::task::spawn_blocking(move || match copy {
                        Some(copy) => look(&thread, &copy),
                        None => look_beside(&thread),
                    })
                })
                .collect();
            for look in looking {
                copies.extend(look.await.map_err(internal)?);
            }
        }
        // As the lists of them are: t1 first.
        copies.sort_by_key(|copy| copy.number);
        Ok(copies)
    }

    /// The files in the folder that was made for the chat alone.
    async fn files_that_go(&self, doom: &Doom) -> CoreResult<FilesTold> {
        let [chat] = &doom.threads[..] else {
            return Ok(FilesTold::default());
        };
        // (One that is set aside may be gone by the time this one goes.)
        let others = self.with_store(|s| s.threads())?;
        let others = others.iter().filter(|other| other.id != chat.id);
        let Some(own) = self.own_chat_folder(chat, others) else {
            return Ok(FilesTold::default());
        };
        let look = move || match workbenches::is_real(&own) {
            true => workbenches::look_beside(&own, &[]).unwrap_or_default(),
            false => workbenches::Beside::default(),
        };
        let there = tokio::task::spawn_blocking(look).await.map_err(internal)?;
        Ok(FilesTold {
            count: there.files,
            has_more: there.has_more,
            mark: there.mark,
        })
    }

    // MARK: Deleting

    /// `Request::Delete`
    pub(crate) async fn delete(
        self: &Arc<Self>,
        what: Doomed,
        told: Loses,
        keep: bool,
    ) -> CoreResult<Response> {
        let core = self.clone();
        // Whoever asked may be gone before it is done.
        let begun = tokio::spawn(async move { core.begin_delete(&what, told, keep).await });
        begun.await.map_err(internal)?
    }

    async fn begin_delete(
        self: &Arc<Self>,
        what: &Doomed,
        told: Loses,
        keep: bool,
    ) -> CoreResult<Response> {
        let _begins = self.deleting.begins.lock().await;
        let _opening = match what {
            Doomed::Coordinator { project_id } => Some(self.projects.opening(project_id).await),
            _ => None,
        };
        let doom = self.doom(what)?;
        if self.loses(&doom)?.is_more_than(&told) {
            let takes = self.look_at_delete(what).await?;
            return Ok(Response::Takes { takes });
        }
        let project = doom.project.id.clone();
        // One thread's changes always stay.
        let keep = keep || !doom.is_project;
        let files = FilesTold {
            count: told.files,
            has_more: told.has_more_files,
            mark: told.files_mark,
        };
        let copies = told.copies;
        let copies_kept = copies.iter().filter(|c| keep || c.always_kept).count() as u32;
        let keepers = self.keepers(&doom.threads);
        let deleters = self.deleters(&doom.threads)?;
        let new = match what {
            Doomed::Coordinator { .. } => {
                let agent = doom.threads[0].harness.clone();
                Some(self.new_coordinator(&doom.project, agent)?)
            }
            _ => None,
        };
        let ending = Ending {
            project: project.clone(),
            thread: (!doom.is_project).then(|| doom.threads[0].id.clone()),
            new: new.as_ref().map(|thread| thread.id.clone()),
            folder: today(&doom.project),
            keep,
            told: copies.into_iter().map(|c| (c.path, c.mark)).collect(),
            files,
            keepers: keepers.clone(),
        };
        let mut events = vec![match &ending.thread {
            Some(thread_id) => Event::ThreadAside {
                thread_id: thread_id.clone(),
            },
            None => Event::ProjectAside {
                project_id: project,
            },
        }];
        if let Some(thread) = new {
            events.push(Event::ThreadCreated { thread });
        }
        let id = DeletionId::new();
        let stops = Arc::new(tokio::sync::Mutex::new(()));
        let stopping = stops.clone().lock_owned().await;
        let (says_gone, is_gone) = watch::channel(false);
        let now = Arc::new(Notify::new());
        let open = Open {
            ending,
            now: now.clone(),
            stops,
            is_gone,
            says_gone,
            windows: lock(&self.deleting.windows).clone(),
        };
        lock(&self.deleting.open).insert(id.clone(), open);
        if let Err(err) = self.commit(events) {
            lock(&self.deleting.open).remove(&id);
            self.deleting.closes.notify_waiters();
            return Err(err);
        }
        let until = Instant::now() + self.opts().undo_wait + MARGIN;
        let stop = doom.threads.iter().filter(|t| stops_at_once(t));
        let stop: Vec<ThreadId> = stop.map(|t| t.id.clone()).collect();
        tokio::spawn(see_through(
            self.clone(),
            id.clone(),
            stop,
            stopping,
            until,
            now,
        ));
        Ok(Response::Deletion {
            deletion: Deletion {
                id,
                what: what.clone(),
                undo_ms: self.opts().undo_wait.as_millis() as u64,
                copies_kept,
                keepers,
                deleters,
            },
        })
    }

    /// The agents of what was set aside stop, and it is as after any stop.
    async fn stop_aside(self: &Arc<Self>, threads: Vec<ThreadId>) {
        let mut stopping = tokio::task::JoinSet::new();
        for id in threads {
            let core = self.clone();
            stopping.spawn(async move {
                if let Err(err) = core.stop_thread_actor(&id).await {
                    tracing::warn!(thread = %id, err = %err.message, "a deleted thread goes on");
                } else if let Err(err) = core.rest_aside(&id) {
                    tracing::warn!(thread = %id, err = %err.message, "what a deleted thread did");
                }
            });
        }
        while stopping.join_next().await.is_some() {}
    }

    fn rest_aside(&self, id: &ThreadId) -> CoreResult<()> {
        self.commit(self.end_what_ran(id)?)?;
        let Some(before) = self.with_store(|s| s.thread_even_aside(id))? else {
            return Ok(());
        };
        let mut thread = before.clone();
        thread.waiting_on.clear();
        thread.nothing_waits();
        thread.starts_again = false;
        thread.handover = None;
        thread.on_machines.clear();
        if matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        ) {
            thread.status = self.status_at_rest(&thread)?;
        }
        if thread != before {
            self.save_thread(&thread)?;
        }
        Ok(())
    }

    // MARK: Undo

    /// Whether somebody wrote in the chat `new`.
    fn has_begun(&self, new: &ThreadId) -> bool {
        let there = self.with_store(|s| Ok((s.thread(new)?, s.queue(new)?)));
        there.is_ok_and(|(thread, queue)| {
            thread.is_some_and(|thread| thread.is_started()) || !queue.is_empty()
        })
    }

    /// `Request::UndoDelete`
    pub(crate) async fn undo_delete(self: &Arc<Self>, id: &DeletionId) -> CoreResult<Response> {
        let of = |open: &Open| open.ending.new.clone();
        let new = lock(&self.deleting.open).get(id).and_then(of);
        // Somebody wrote in the new chat: both can't be there.
        if new.as_ref().is_some_and(|new| self.has_begun(new)) {
            self.end_now(id);
            return Err(not_there());
        }
        let open = {
            // In one of the two all the while: `is_in_place_of_another`.
            let mut all = lock(&self.deleting.open);
            let open = all.remove(id).ok_or_else(not_there)?;
            lock(&self.deleting.leaves).extend(new.clone());
            open
        };
        self.deleting.closes.notify_waiters();
        let (core, id) = (self.clone(), id.clone());
        let back = tokio::spawn(async move {
            let back = core.bring_back(&open).await;
            if let Some(new) = &new {
                lock(&core.deleting.leaves).remove(new);
            }
            // (Where that failed it stays out of sight, and is there again when the daemon starts anew: nothing is deleted that somebody wanted
            // back.)
            if back? {
                return Ok(());
            }
            let open = core.no_way_back(&id, open);
            tokio::spawn(async move {
                // What was written there still waits for its agent.
                if let Some(new) = &new
                    && let Err(err) = core.begin_waiting(new).await
                {
                    tracing::warn!(thread = %new, err = %err.message, "a new chat's first message");
                }
                core.finish(id, open).await;
            });
            Err(not_there())
        });
        back.await.map_err(internal)??;
        Ok(Response::Ok)
    }

    /// `false`: the new chat in its place was written in at the last moment.
    async fn bring_back(self: &Arc<Self>, open: &Open) -> CoreResult<bool> {
        let new = open.ending.new.as_ref();
        let _opening = match new {
            Some(_) => Some(self.projects.opening(&open.ending.project).await),
            None => None,
        };
        // Its agents may still be stopping.
        let _stopped = open.stops.lock().await;
        let mut events = Vec::new();
        if let Some(new) = new {
            // (Nobody writes in it from here on, but for who had begun.)
            if self.has_begun(new) {
                return Ok(false);
            }
            self.stop_thread_actor(new).await?;
            if self.has_begun(new) {
                // It stays after all, and rests as after any stop.
                self.rest_aside(new)?;
                return Ok(false);
            }
            events.push(Event::ThreadDeleted {
                thread_id: new.clone(),
            });
        }
        self.put_back(&open.ending, events)?;
        if let Some(new) = new {
            self.sites_thread_deleted(new);
            self.browser_thread_deleted(new);
            let files = self.opts().attachments_dir.join(new.as_str());
            let gone = blocking(move || Ok(std::fs::remove_dir_all(files).is_ok()));
            let _ = gone.await;
        }
        Ok(true)
    }

    fn put_back(&self, ending: &Ending, mut events: Vec<Event>) -> CoreResult<()> {
        match &ending.thread {
            Some(id) => {
                let thread = self.with_store(|s| s.thread_even_aside(id))?;
                let thread = thread.ok_or_else(not_there)?;
                events.push(Event::ThreadBack { thread });
            }
            None => {
                // One of its threads that was deleted before may still go.
                let mut gone: HashSet<ThreadId> = (lock(&self.deleting.open).values())
                    .filter_map(|other| other.ending.thread.clone())
                    .collect();
                let going = lock(&self.deleting.going);
                gone.extend(going.values().filter_map(|other| other.thread.clone()));
                drop(going);
                let id = &ending.project;
                let (project, threads, automations) = self.with_store(|s| {
                    Ok((
                        s.project_even_aside(id)?,
                        s.threads_of_and_aside(id)?,
                        s.automations_and_aside()?,
                    ))
                })?;
                let project = project.ok_or_else(not_there)?;
                events.push(Event::ProjectBack { project });
                let threads = threads.into_iter().filter(|t| !gone.contains(&t.id));
                events.extend(threads.map(|thread| Event::ThreadBack { thread }));
                let its = automations.into_iter();
                let its = its.filter(|automation| automation.spec.project_id == *id);
                events.extend(its.map(|automation| Event::AutomationUpdated { automation }));
            }
        }
        let threads: Vec<Thread> = (events.iter())
            .filter_map(|event| match event {
                Event::ThreadBack { thread } => Some(thread.clone()),
                _ => None,
            })
            .collect();
        self.commit(events)?;
        for thread in threads {
            self.limit_changed(&thread.id, thread.limit);
        }
        self.automation_wake.notify_one();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn is_coming_back(&self) -> bool {
        !lock(&self.deleting.leaves).is_empty()
    }

    // MARK: For good

    /// There is no Undo for it any more.
    pub(crate) fn end_now(&self, id: &DeletionId) {
        if let Some(open) = lock(&self.deleting.open).get(id) {
            open.now.notify_one();
        }
    }

    /// Somebody writes in thread `id`: if it is there for a coordinator chat
    /// that was deleted, that one can't come back beside it. If that one is
    /// just coming back, this one isn't there any more.
    pub(crate) fn takes_its_place(&self, id: &ThreadId) -> CoreResult<()> {
        if lock(&self.deleting.leaves).contains(id) {
            return Err(not_there());
        }
        for open in lock(&self.deleting.open).values() {
            if open.ending.new.as_ref() == Some(id) {
                open.now.notify_one();
            }
        }
        Ok(())
    }

    /// Whether `id` is there for a coordinator chat that the person can still bring back, or is just bringing back.
    pub(crate) fn is_in_place_of_another(&self, id: &ThreadId) -> bool {
        let open = lock(&self.deleting.open);
        let mut new = open.values().filter_map(|open| open.ending.new.as_ref());
        new.any(|new| new == id) || lock(&self.deleting.leaves).contains(id)
    }

    fn make_final(&self, id: &DeletionId) -> Option<Open> {
        let mut all = lock(&self.deleting.open);
        let open = all.remove(id)?;
        // (Whoever waits for all of them sees it in one or the other.)
        self.goes(id, &open);
        drop(all);
        self.deleting.closes.notify_waiters();
        Some(self.no_way_back(id, open))
    }

    fn goes(&self, id: &DeletionId, open: &Open) {
        let going = Going {
            project: open.ending.project.clone(),
            thread: open.ending.thread.clone(),
            is_gone: open.is_gone.clone(),
        };
        lock(&self.deleting.going).insert(id.clone(), going);
    }

    /// Nobody can take it back from here on, and it is finished in any case:
    /// the next daemon does it if this one can't.
    fn no_way_back(&self, id: &DeletionId, open: Open) -> Open {
        self.goes(id, &open);
        self.deleting_saved(|saved| (saved.ending.push(open.ending.clone()), true));
        open
    }

    /// Whatever was deleted in `project` before is gone after this.
    pub(crate) async fn finish_deletions(&self, project: &ProjectId, but: Option<&DeletionId>) {
        let mut waits = Vec::new();
        for (id, open) in lock(&self.deleting.open).iter() {
            if open.ending.project == *project && Some(id) != but {
                open.now.notify_one();
                waits.push(open.is_gone.clone());
            }
        }
        for (id, going) in lock(&self.deleting.going).iter() {
            if going.project == *project && Some(id) != but {
                waits.push(going.is_gone.clone());
            }
        }
        for mut is_gone in waits {
            // (An Undo that was faster ends the wait too.)
            let _ = is_gone.wait_for(|is| *is).await;
        }
    }

    async fn finish(self: &Arc<Self>, id: DeletionId, open: Open) {
        if open.ending.thread.is_none() {
            self.finish_deletions(&open.ending.project, Some(&id)).await;
        }
        let (said, _) = self.finish_one(&open.ending).await;
        open.says_gone.send_replace(true);
        self.say_settled(Some((&id, &open.windows)), said);
        lock(&self.deleting.going).remove(&id);
        self.deleting.closes.notify_waiters();
        let said = self.ask_agents(Asks::Now).await;
        self.say_settled(Some((&id, &open.windows)), said);
    }

    /// What the person has to be told about it, and whether it is gone.
    async fn finish_one(
        self: &Arc<Self>,
        ending: &Ending,
    ) -> (Option<(String, bool)>, CoreResult<()>) {
        let new = ending.new.as_ref();
        let mut copies = Copies {
            root: self.kept_dir(),
            folder: ending.folder.clone(),
            keep: ending.keep,
            told: ending.told.iter().cloned().collect(),
            files: ending.files.clone(),
            kept: Vec::new(),
        };
        let threads = self.with_store(|s| match &ending.thread {
            Some(id) => Ok(s.thread_even_aside(id)?.into_iter().collect()),
            None => s.threads_of_and_aside(&ending.project),
        });
        let threads: Vec<Thread> = threads.unwrap_or_default();
        self.owe(threads.iter().flat_map(sessions_of), &ending.keepers);
        let cards = match (new, &ending.thread) {
            (Some(_), Some(old)) => {
                let items = self.with_store(|s| s.items(old)).unwrap_or_default();
                Self::cards_that_wait(&items)
            }
            _ => Vec::new(),
        };
        let done = match &ending.thread {
            Some(id) => self.delete_thread_with(id, &mut copies).await,
            None => self.remove_project_with(&ending.project, &mut copies).await,
        };
        if let Err(err) = done
            && err.code != ErrorCode::NotFound
        {
            // It stays out of sight, and the next daemon tries it again.
            tracing::error!(project = %ending.project, err = %err.message, "couldn't delete it");
            return (copies.notice(), Err(err));
        }
        for thread in &threads {
            self.hide_sessions(thread);
        }
        self.is_finished(ending);
        if let Some(new) = new {
            self.carry_over(new, cards).await;
        }
        (copies.notice(), Ok(()))
    }

    /// The next daemon has nothing to do for it.
    fn is_finished(&self, ending: &Ending) {
        self.deleting_saved(|saved| {
            let is_it = |one: &Ending| one.project == ending.project && one.thread == ending.thread;
            saved.ending.retain(|one| !is_it(one));
            ((), true)
        });
    }

    /// What threads still ask stands in the coordinator's new chat too.
    async fn carry_over(self: &Arc<Self>, new: &ThreadId, cards: Vec<(ItemId, ItemBody)>) {
        for (id, body) in cards {
            let put = self.thread_call(new, |reply| crate::thread::ThreadCmd::PutCard {
                id,
                body,
                step: None,
                reply,
            });
            if let Err(err) = put.await {
                tracing::debug!(err = %err.message, "a card isn't in the new chat");
            }
        }
    }

    /// Delete it now, with no Undo: from the person's phone, which has none.
    pub(crate) async fn delete_now(self: &Arc<Self>, what: Doomed) -> CoreResult<Response> {
        let core = self.clone();
        // Whoever asked may be gone before it is done.
        let done = tokio::spawn(async move { core.delete_with_no_undo(what).await });
        done.await.map_err(internal)?
    }

    async fn delete_with_no_undo(self: &Arc<Self>, what: Doomed) -> CoreResult<Response> {
        let doom = self.doom(&what)?;
        if doom.is_project {
            self.check_no_moved_tools(&doom.project.id)?;
            self.finish_deletions(&doom.project.id, None).await;
        }
        let agents = doom.threads.iter().flat_map(sessions_of);
        let ending = Ending {
            project: doom.project.id.clone(),
            thread: (!doom.is_project).then(|| doom.threads[0].id.clone()),
            new: None,
            folder: today(&doom.project),
            keep: true,
            told: Vec::new(),
            files: FilesTold::default(),
            keepers: agents.map(|(agent, _)| HarnessId(agent)).collect(),
        };
        let goes = Goes::new(self, ending.project.clone(), ending.thread.clone());
        let done = self.goes_at_once(&ending).await;
        drop(goes);
        done?;
        let core = self.clone();
        tokio::spawn(async move {
            let said = core.ask_agents(Asks::Now).await;
            core.say_settled(None, said);
        });
        Ok(Response::Ok)
    }

    async fn goes_at_once(self: &Arc<Self>, ending: &Ending) -> CoreResult<()> {
        // Out of sight at once: a window that still showed a part of it would open that again.
        self.commit(vec![match &ending.thread {
            Some(thread_id) => Event::ThreadAside {
                thread_id: thread_id.clone(),
            },
            None => Event::ProjectAside {
                project_id: ending.project.clone(),
            },
        }])?;
        // (One may have come until then. None does from here on.)
        if ending.thread.is_none()
            && let Err(why) = self.check_no_moved_tools(&ending.project)
        {
            self.put_back(ending, Vec::new())?;
            return Err(why);
        }
        self.deleting_saved(|saved| (saved.ending.push(ending.clone()), true));
        let (said, done) = self.finish_one(ending).await;
        self.say_settled(None, said);
        if done.is_err() {
            // Whoever asked hears of it, and can try it again.
            self.is_finished(ending);
            self.put_back(ending, Vec::new())?;
        }
        done
    }

    /// Thread `id` goes by itself, if `goes` still says so. It is out of sight
    /// from here on: nobody writes in it, or deletes it and counts on Undo.
    /// `None`: it stays.
    pub(crate) async fn sets_aside(
        self: &Arc<Self>,
        id: &ThreadId,
        goes: impl Fn(&Thread) -> bool,
    ) -> CoreResult<Option<(Goes, Thread)>> {
        let _last = self.deleting.last.lock().await;
        // (The person is deleting something, maybe this: it is looked at again
        // later. Whoever does that may wait for `last`.)
        let Ok(_begins) = self.deleting.begins.try_lock() else {
            return Ok(None);
        };
        let Some(thread) = self.with_store(|s| s.thread(id))?.filter(goes) else {
            return Ok(None);
        };
        let goes = Goes::new(self, thread.project_id.clone(), Some(id.clone()));
        self.commit(vec![Event::ThreadAside {
            thread_id: id.clone(),
        }])?;
        Ok(Some((goes, thread)))
    }

    /// Thread `id`, which was set aside by [`Self::sets_aside`], doesn't go.
    /// (Where that can't be written, it is there again when the daemon starts
    /// anew.)
    pub(crate) fn stays_after_all(&self, id: &ThreadId) -> CoreResult<()> {
        self.sites.stays(id);
        // (One that couldn't be stopped writes it by itself.)
        let is_stopped = lock(&self.threads).get(id).is_none_or(|h| h.is_closed());
        if is_stopped && let Err(err) = self.rest_aside(id) {
            tracing::warn!(thread = %id, err = %err.message, "what a thread did that stays");
        }
        let Some(thread) = self.with_store(|s| s.thread_even_aside(id))? else {
            return Ok(());
        };
        let limit = thread.limit;
        self.commit(vec![Event::ThreadBack { thread }])?;
        self.limit_changed(id, limit);
        Ok(())
    }

    /// For threads that go without having been set aside.
    pub(crate) fn keeps_copies(&self, project: &ProjectId) -> CoreResult<Copies> {
        Ok(Copies {
            root: self.kept_dir(),
            folder: today(&self.project(project)?),
            keep: true,
            told: HashMap::new(),
            files: FilesTold::default(),
            kept: Vec::new(),
        })
    }

    // MARK: The daemon stops and starts

    /// Another daemon is to take this one's place: what can be taken back
    /// now can be until its time is over, and what goes then is gone.
    pub async fn wait_for_undo(&self) {
        let is_open = || !lock(&self.deleting.open).is_empty() || self.has_chats_to_take_back();
        let most = self.opts().undo_wait + 2 * MARGIN;
        // (Who deletes one after the other doesn't keep it from that.)
        self.wait_while(is_open, most).await;
        // (Cut short, it might not say where it keeps something.)
        let is_going = || !lock(&self.deleting.going).is_empty();
        self.wait_while(is_going, TO_FINISH).await;
    }

    async fn wait_while(&self, is: impl Fn() -> bool, most: Duration) {
        let is_over = async {
            loop {
                let closes = self.deleting.closes.notified();
                if !is() {
                    return;
                }
                closes.await;
            }
        };
        let _ = tokio::time::timeout(most, is_over).await;
    }

    /// The daemon stops: nobody can take anything back any more, and the next
    /// one finishes it.
    pub(crate) fn hand_on_deletions(&self) {
        for (agent, id) in self.chats_that_go() {
            self.owe_own(&agent, id);
        }
        let open = std::mem::take(&mut *lock(&self.deleting.open));
        if !open.is_empty() {
            let endings = open.into_values().map(|open| open.ending);
            self.deleting_saved(|saved| (saved.ending.extend(endings), true));
        }
    }

    /// The daemon starts: what the last one didn't finish is out of sight
    /// before anybody looks.
    pub(crate) fn take_up_deletions(&self) -> CoreResult<()> {
        let endings = self.deleting_saved(|saved| (saved.ending.clone(), false));
        let mut events = Vec::new();
        for ending in endings {
            let is_there = self.with_store(|s| {
                Ok(match &ending.thread {
                    Some(id) => s.thread_even_aside(id)?.is_some(),
                    None => s.project_even_aside(&ending.project)?.is_some(),
                })
            })?;
            events.extend(is_there.then_some(match ending.thread {
                Some(thread_id) => Event::ThreadAside { thread_id },
                None => Event::ProjectAside {
                    project_id: ending.project,
                },
            }));
        }
        self.commit(events)?;
        self.one_coordinator_each()
    }

    /// A daemon that was killed while a coordinator chat could still be had
    /// back leaves it beside the new one: that goes, if nothing is in it.
    fn one_coordinator_each(&self) -> CoreResult<()> {
        let mut events = Vec::new();
        for project in self.with_store(|s| s.projects())? {
            let mut chats = self.with_store(|s| s.threads_of(&project.id))?;
            chats.retain(|thread| thread.is_coordinator());
            let begun = chats.iter().find(|thread| self.has_begun(&thread.id));
            if let Some(mut stays) = begun.cloned()
                && chats.len() > 1
            {
                chats.retain(|thread| !self.has_begun(&thread.id));
                // What somebody typed in it goes on in the old one.
                let typed = chats.iter().filter_map(Thread::draft_text);
                let drafts: Vec<&str> = stays.draft_text().into_iter().chain(typed).collect();
                let draft = Some(drafts.join("\n\n")).filter(|draft| !draft.is_empty());
                if draft.as_deref() != stays.draft_text() {
                    stays.draft = draft;
                    events.push(Event::ThreadUpdated { thread: stays });
                }
                events.extend(chats.into_iter().map(|thread| Event::ThreadDeleted {
                    thread_id: thread.id,
                }));
            }
        }
        self.commit(events).map(|_| ())
    }

    /// Finish what the last daemon left, and ask the agents that didn't
    /// start. After [`Core::recover`].
    pub fn spawn_deletions(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let core = self.clone();
        tokio::spawn(async move {
            let mut endings = core.deleting_saved(|saved| (saved.ending.clone(), false));
            // A project's threads before the project.
            endings.sort_by_key(|ending| ending.thread.is_none());
            for ending in endings {
                let (said, _) = core.finish_one(&ending).await;
                core.say_settled(None, said);
            }
            let said = core.ask_agents(Asks::Again).await;
            core.say_settled(None, said);
        })
    }

    /// The person has to hear this: now, or as soon as a window is there.
    /// `of`: the deletion it is about, and the windows that were there then.
    /// The one it was deleted in says it, or any if that may be closed.
    pub(crate) fn say_settled(
        &self,
        of: Option<(&DeletionId, &BTreeSet<u64>)>,
        said: Option<(String, bool)>,
    ) {
        let Some(said) = said else { return };
        let now = self.deleting_saved(|saved| {
            let now = lock(&self.deleting.windows).clone();
            let is_heard = !now.is_empty();
            if !is_heard {
                saved.unsaid.push(said.clone());
            }
            (now, !is_heard)
        });
        if !now.is_empty() {
            let its = of.filter(|(_, then)| !then.is_empty() && then.is_subset(&now));
            self.say_now(its.map(|(id, _)| id), said);
        }
    }

    /// Whether a window of the person's is there.
    pub fn has_window(&self) -> bool {
        !lock(&self.deleting.windows).is_empty()
    }

    fn say_now(&self, id: Option<&DeletionId>, (text, is_problem): (String, bool)) {
        let id = id.cloned();
        let _ = self.commit(vec![Event::DeleteSettled {
            id,
            text,
            is_problem,
        }]);
    }

    /// A window of the person's hears what happens from here on.
    #[must_use]
    pub fn window_listens(self: &Arc<Self>) -> WindowListens {
        static NUMBERS: AtomicU64 = AtomicU64::new(0);
        let number = NUMBERS.fetch_add(1, Ordering::Relaxed);
        let unsaid = self.deleting_saved(|saved| {
            lock(&self.deleting.windows).insert(number);
            let unsaid = std::mem::take(&mut saved.unsaid);
            let is_changed = !unsaid.is_empty();
            (unsaid, is_changed)
        });
        for said in unsaid {
            self.say_now(None, said);
        }
        WindowListens(Arc::downgrade(self), number)
    }

    // MARK: The agents' own copies

    /// Their agents are to delete their own copies of these chats. The person
    /// was told that `keepers` keep them.
    fn owe(&self, sessions: impl IntoIterator<Item = (String, String)>, keepers: &[HarnessId]) {
        let sessions: BTreeSet<_> = sessions.into_iter().collect();
        if sessions.is_empty() {
            return;
        }
        self.deleting_saved(|saved| {
            for (agent, chat) in sessions {
                let was_told = keepers.iter().any(|keeper| keeper.as_str() == agent);
                let is_it = |one: &&mut Owed| one.agent == agent && one.chat == chat;
                match saved.owed.iter_mut().find(is_it) {
                    Some(there) => there.was_told |= was_told,
                    None => saved.owed.push(Owed {
                        agent,
                        chat,
                        was_told,
                        failed_starts: 0,
                    }),
                }
            }
            let many = saved.owed.len().saturating_sub(MAX_OWED);
            saved.owed.drain(..many);
            ((), true)
        });
    }

    /// The chats that `agent` is still to delete.
    pub(crate) fn owed_by(&self, agent: &HarnessId) -> HashSet<String> {
        self.deleting_saved(|saved| {
            let of_it = (saved.owed.iter()).filter(|one| one.agent == agent.as_str());
            (of_it.map(|one| one.chat.clone()).collect(), false)
        })
    }

    /// `agent` is to delete its chat `id`, which was deleted from the list of
    /// its own chats.
    pub(crate) async fn agent_deletes(self: &Arc<Self>, agent: HarnessId, id: String) {
        self.owe_own(&agent, id);
        let said = self.ask_agents(Asks::Now).await;
        self.say_settled(None, said);
    }

    fn owe_own(&self, agent: &HarnessId, id: String) {
        // (Whoever deleted it was told if the agent keeps it.)
        let keepers = (self.keeps_chats(agent)).then(|| agent.clone());
        self.owe([(agent.as_str().to_owned(), id)], keepers.as_slice());
    }

    /// A fork has begun, and doesn't need `source` any more: that may be of a
    /// chat that was deleted.
    pub(crate) fn source_was_read(self: &Arc<Self>, source: &ForkSource) {
        if (self.owed_by(&source.harness)).contains(&source.native_session_id) {
            let core = self.clone();
            let of = (source.harness.to_string(), source.native_session_id.clone());
            tokio::spawn(async move {
                let said = core.ask_agents(Asks::Late(of)).await;
                core.say_settled(None, said);
            });
        }
    }

    /// Ask the agents to delete what they still have of deleted chats. What
    /// the person has to know of that.
    async fn ask_agents(self: &Arc<Self>, asks: Asks) -> Option<(String, bool)> {
        let mut failed = self.deleting.asks.lock().await;
        let owed = self.deleting_saved(|saved| {
            // (Whoever isn't in `saved.ending` any more isn't there either.)
            let Ok(threads) = self.with_store(|s| s.threads_and_aside()) else {
                return (Vec::new(), false);
            };
            let is_going = |thread: &&Thread| saved.ending.iter().any(|one| one.is_of(thread));
            let (going, stay): (Vec<_>, Vec<_>) = threads.iter().partition(is_going);
            // Another chat may go on with the same one.
            let held: HashSet<_> = stay.into_iter().flat_map(sessions_of).collect();
            // A fork has yet to read it, or it is of one that is just being
            // deleted: its agent is asked after that.
            let mut later: HashSet<_> = threads.iter().filter_map(source_of).collect();
            later.extend(going.into_iter().flat_map(sessions_of));
            let before = saved.owed.len();
            saved.owed.retain(|one| !held.contains(&one.key()));
            let is_asked = |one: &&Owed| {
                let key = one.key();
                !later.contains(&key) && !matches!(&asks, Asks::Late(only) if *only != key)
            };
            let now = saved.owed.iter().filter(is_asked);
            (now.cloned().collect::<Vec<_>>(), saved.owed.len() != before)
        });
        let mut of_agents: BTreeMap<String, Vec<Owed>> = BTreeMap::new();
        for one in owed {
            of_agents.entry(one.agent.clone()).or_default().push(one);
        }
        let mut lines = Vec::new();
        // Nothing was deleted just now.
        let which = match asks {
            Asks::Again | Asks::Late(_) => " of a chat you deleted",
            Asks::Now => "",
        };
        for (agent, chats) in of_agents {
            let agent = HarnessId(agent);
            let name = harness_display(&agent);
            let was_told = chats.iter().all(|one| one.was_told);
            let asked = self.ask_agent_to_delete(&agent, chats, &mut failed).await;
            if let Some(why) = asked.refused {
                lines.push(format!("{name} couldn't delete its own copy{which}: {why}"));
            }
            lines.extend(match asked.rest {
                Rest::Nothing => None,
                Rest::Cant => (!was_told)
                    .then(|| format!("{name} can't delete chats, so it keeps its own copy{which}.")),
                // (Those are from earlier runs.)
                Rest::DidntStart { is_last: true, .. } => Some(format!(
                    "{name} couldn't start to delete its own copy of a chat you deleted, so it keeps it."
                )),
                // (Of the others the person was told in an earlier run.)
                Rest::DidntStart {
                    is_last: false,
                    is_new,
                } => {
                    let is_new = is_new && failed.said.insert(agent);
                    is_new.then(|| {
                        format!(
                            "{name} couldn't start to delete its own copy{which}. Aere asks it again \
                             the next time you open Aere."
                        )
                    })
                }
            });
        }
        let said = lines.join(" ");
        match asks {
            _ if said.is_empty() => None,
            Asks::Now => Some((format!("Deleted from Aere. {said}"), false)),
            Asks::Again | Asks::Late(_) => Some((said, false)),
        }
    }

    async fn ask_agent_to_delete(
        &self,
        agent: &HarnessId,
        chats: Vec<Owed>,
        failed: &mut Failed,
    ) -> Asked {
        // Nothing more is to be done for these.
        let done = |chats: &[String], keeps: Option<bool>| {
            let chats: HashSet<&String> = chats.iter().collect();
            self.deleting_saved(|saved| {
                (saved.owed)
                    .retain(|one| one.agent != agent.as_str() || !chats.contains(&one.chat));
                if let Some(keeps) = keeps {
                    saved.keeps.insert(agent.to_string(), keeps);
                }
                ((), true)
            });
        };
        let mut left: Vec<String> = chats.into_iter().map(|one| one.chat).collect();
        let mut asked = Asked::default();
        let config = harness_config(&self.config(), agent);
        let Some(harness) = self.harness(agent) else {
            done(&left, None);
            return asked;
        };
        if !config.enabled {
            // Once it is used again.
            return asked;
        }
        let env = self.env_with_keys(agent, &*self.env_async().await, &config);
        let binary = (config.path != "auto").then(|| PathBuf::from(&config.path));
        let mut said_nothing = false;
        let err = loop {
            let ask = {
                let (harness, env, binary) = (harness.clone(), env.clone(), binary.clone());
                let ids = left.clone();
                move || harness.delete_chats(&env, binary, &ids)
            };
            let answers = tokio::task::spawn_blocking(ask).await;
            match answers.map_err(anyhow::Error::from).flatten() {
                Err(err) => break err,
                Ok(None) => {
                    done(&left, Some(true));
                    asked.rest = Rest::Cant;
                    return asked;
                }
                // It may not get past this one: the others don't wait for it.
                Ok(Some(answers)) if answers.is_empty() => {
                    left.rotate_left(1);
                    if said_nothing || left.len() == 1 {
                        break anyhow::anyhow!("it doesn't answer");
                    }
                    said_nothing = true;
                }
                Ok(Some(answers)) => {
                    said_nothing = false;
                    let theirs: Vec<_> = left.drain(..answers.len().min(left.len())).collect();
                    done(&theirs, Some(false));
                    let refused = answers.into_iter().find_map(Result::err);
                    let refused = refused.map(|err| one_line(&format!("{err:#}")));
                    asked.refused = asked.refused.or(refused);
                    if left.is_empty() {
                        // The next time is a new one.
                        failed.said.remove(agent);
                        return asked;
                    }
                }
            }
        };
        tracing::warn!(%agent, err = %one_line(&format!("{err:#}")), "it didn't start to delete chats");
        asked.rest = self.deleting_saved(|saved| {
            let (mut is_last, mut is_new) = (false, false);
            for chat in &left {
                let is_it = |one: &Owed| one.agent == agent.as_str() && one.chat == *chat;
                let Some(at) = saved.owed.iter().position(is_it) else {
                    continue;
                };
                // (In the order in which it is asked the next time.)
                let mut one = saved.owed.remove(at);
                is_new |= one.failed_starts == 0;
                one.failed_starts += u32::from(failed.counted.insert(one.key()));
                if one.failed_starts >= START_TRIES {
                    is_last = true;
                } else {
                    saved.owed.push(one);
                }
            }
            (Rest::DidntStart { is_last, is_new }, true)
        });
        asked
    }
}

/// When the agents are asked to delete their own copies.
enum Asks {
    /// Of what was just deleted, and what is left from before.
    Now,
    /// The person was told about all but the last try.
    Again,
    /// Only of this chat, which a fork needed until now.
    Late((String, String)),
}

/// How an agent took it that it was asked to delete its own copies.
#[derive(Default)]
struct Asked {
    /// Why it didn't delete one of them.
    refused: Option<String>,
    rest: Rest,
}

/// What became of those that it said nothing about.
#[derive(Default)]
enum Rest {
    /// There are none, or it wasn't asked.
    #[default]
    Nothing,
    Cant,
    DidntStart {
        /// It isn't asked again for some of them.
        is_last: bool,
        /// Some were asked for the first time.
        is_new: bool,
    },
}

/// Waits as long as it can be taken back, and finishes it then.
async fn see_through(
    core: Arc<Core>,
    id: DeletionId,
    stop: Vec<ThreadId>,
    stopping: OwnedMutexGuard<()>,
    until: Instant,
    now: Arc<Notify>,
) {
    core.stop_aside(stop).await;
    drop(stopping);
    let core = {
        // Not kept from ending by this.
        let weak = Arc::downgrade(&core);
        drop(core);
        tokio::select! {
            () = tokio::time::sleep_until(until) => {}
            () = now.notified() => {}
        }
        weak.upgrade()
    };
    if let Some(core) = core
        && let Some(open) = core.make_final(&id)
    {
        core.finish(id, open).await;
    }
}

/// Whether its agent stops as soon as it is deleted. That of a chat outside
/// projects is left as it is, if it isn't at work: Undo loses nothing then.
fn stops_at_once(thread: &Thread) -> bool {
    thread.role.is_some()
        || matches!(
            thread.status,
            ThreadStatus::Running | ThreadStatus::WaitingApproval
        )
}

fn today(project: &Project) -> String {
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    kept_folder(&project.name, &day)
}

/// The agents that worked in it, and their own ids of the chat.
fn sessions_of(thread: &Thread) -> Vec<(String, String)> {
    let now = (thread.native_session_id.iter())
        .map(|id| (thread.harness.as_str().to_owned(), id.clone()));
    let earlier = (thread.harness_sessions.iter())
        .filter_map(|(agent, was)| Some((agent.clone(), was.native_session_id.clone()?)));
    let mut all: Vec<_> = now.chain(earlier).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The agent's chat that `thread` goes on from, as a fork that hasn't begun.
fn source_of(thread: &Thread) -> Option<(String, String)> {
    let source = thread.parent.as_ref()?.source.as_ref()?;
    Some((source.harness.0.clone(), source.native_session_id.clone()))
}

/// What lies in the workbench of `thread` beside the project's folders.
fn look_beside(thread: &Thread) -> Option<UnsavedCopy> {
    let ThreadWorkspace::Workbench { path, parts } = &thread.workspace else {
        return None;
    };
    let bench = Path::new(path);
    if !workbenches::is_real(bench) {
        return None;
    }
    let beside = workbenches::look_beside(bench, parts).ok()?;
    (beside.files > 0).then(|| UnsavedCopy {
        thread_id: thread.id.clone(),
        number: thread.number(),
        title: thread.title.clone(),
        path: path.clone(),
        files: beside.files,
        has_more: beside.has_more,
        always_kept: true,
        ..UnsavedCopy::default()
    })
}

/// What of `copy`, which `thread` has, nobody committed.
fn look(thread: &Thread, copy: &OwnCopy) -> Option<UnsavedCopy> {
    if !copy.is_in_place() {
        return None;
    }
    let dir = &copy.dir;
    let _lets = crate::git_filters::by_mode(thread);
    let is = Contents::of(&copy.repo, dir);
    (is.is_listed && is.files > 0).then(|| UnsavedCopy {
        thread_id: thread.id.clone(),
        number: thread.number(),
        title: thread.title.clone(),
        part: copy.part.clone().or(copy.called.clone()),
        path: dir.display().to_string(),
        files: is.files as u32,
        has_more: is.has_more,
        always_kept: is.kept_because().is_some(),
        mark: mark(&is),
    })
}

#[cfg(test)]
#[path = "deleting_tests.rs"]
mod tests;
