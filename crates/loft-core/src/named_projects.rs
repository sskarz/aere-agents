// Added for Aere Agents.
//! A project is a name. Its folders are none, one or several, and this is where that is made into places to work: a folder that Aere made for a
//! project without one, its one folder (or a copy of it), or a workbench that holds them all (`workbenches.rs`). Chats outside projects can
//! have a folder too.

use crate::{Core, CoreResult, expand_tilde, internal, lock};
use loft_git::Versions;
use loft_protocol::{
    ErrorBody, ErrorCode, Event, MAX_ICON_BYTES, MAX_PROJECT_FOLDERS, NewIcon, PickedFolder,
    Project, ProjectId, Request, Response, Stamp, Thread, ThreadId, ThreadStatus, ThreadWorkspace,
    WorkFolder, folder_name, picture_kind, project_name,
};
use loft_store::now_ms;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const ARCHIVED: &str = "This project is archived. Unarchive it to go on.";
const NO_TOOLS: &str = "A copy of the folder needs Apple's developer tools, which aren't on this Mac yet, so this thread works right in it.";
const NO_COMMITS: &str = "This folder has no saved versions yet, so this thread works right in it.";

fn bad(text: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::BadRequest, text)
}

pub(crate) fn has_begun() -> ErrorBody {
    let why = "a chat keeps its folder once it has begun";
    ErrorBody::new(ErrorCode::Conflict, why)
}

/// Where a new thread works.
pub(crate) struct Place {
    pub cwd: String,
    /// The person's folder it is, or is a copy of.
    pub folder: Option<String>,
    pub workspace: ThreadWorkspace,
    /// What the person should know about it.
    pub notice: Option<String>,
}

impl Place {
    fn right_in(folder: &str, notice: Option<String>) -> Self {
        Self {
            cwd: folder.to_owned(),
            folder: Some(folder.to_owned()),
            workspace: ThreadWorkspace::Local,
            notice,
        }
    }

    pub fn give_to(self, thread: &mut Thread) {
        thread.cwd = self.cwd;
        thread.folder = self.folder;
        thread.workspace = self.workspace;
    }
}

/// Whether there can be copies of this folder. One that git can't tell now stays one: never taken for a folder without versions.
pub(crate) fn is_git(folder: &str) -> bool {
    !matches!(loft_git::versions(Path::new(folder)), Ok(Versions::NoGit))
}

/// Whether the folder the person picked is there, and still that one: a link put in its place can lead anywhere.
pub(crate) fn is_there(folder: &str) -> bool {
    let folder = Path::new(folder);
    folder.is_dir() && loft_config::canonicalize(folder).is_ok_and(|real| real == folder)
}

/// Whether what stands in the place of the folder the person picked is another one now.
pub(crate) fn leads_elsewhere(folder: &str) -> bool {
    Path::new(folder).exists() && !is_there(folder)
}

/// `path`, which is in Aere's folder `of`, without the links that lead to
/// that folder. The rest is as Aere made it.
fn without_links(path: &Path, of: &Path) -> Option<PathBuf> {
    let settled = loft_config::canonicalize(of).ok()?;
    let rest = path
        .strip_prefix(of)
        .or_else(|_| path.strip_prefix(&settled));
    Some(settled.join(rest.ok()?))
}

/// A folder of Aere's own, closed to other accounts of this computer.
pub(crate) fn make_own_folder(folder: &Path) -> CoreResult<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder).map_err(internal)
}

/// How long a folder that was taken out of a project can come back without being picked again: longer than Undo is there.
const CAN_COME_BACK: Duration = Duration::from_secs(60);

pub(crate) struct TakenOut {
    pub folder: WorkFolder,
    pub until: Instant,
}

/// A folder of the project that a thread works in beside the one it starts in.
pub(crate) struct Further {
    pub path: PathBuf,
    /// There is a link to it where the thread starts.
    pub is_linked: bool,
}

/// Those of `thread`, as the person picked them, and what to say of others that stand in the place of one. Not the ones it has a copy of: it works
/// in the copy. Blocking.
pub(crate) fn further_folders(thread: &Thread, project: &Project) -> (Vec<Further>, Vec<String>) {
    let (folders, is_linked): (Vec<&String>, bool) = match &thread.workspace {
        ThreadWorkspace::Workbench { parts, .. } => {
            let linked = parts.iter().filter(|part| part.copy.is_none());
            (linked.map(|part| &part.folder).collect(), true)
        }
        // It starts in the first.
        _ if thread.is_coordinator() => {
            let all = project.folders.iter().map(|folder| &folder.path);
            (all.filter(|path| **path != thread.cwd).collect(), false)
        }
        // It began when the project had one folder, or others.
        _ => {
            let is_its = |folder: &&WorkFolder| {
                folder.path == thread.cwd || thread.folder.as_ref() == Some(&folder.path)
            };
            let all = (project.folders.iter()).filter(|folder| !folder.own_copy && !is_its(folder));
            (all.map(|folder| &folder.path).collect(), false)
        }
    };
    let (mut further, mut led_away) = (Vec::new(), Vec::new());
    let cwd_real = loft_config::canonicalize(Path::new(&thread.cwd))
        .unwrap_or_else(|_| PathBuf::from(&thread.cwd));
    let mut seen = std::collections::HashSet::new();
    seen.insert(cwd_real);
    for folder in folders {
        // (One on a disk that is away is left out without a word: the project's list says so.)
        if leads_elsewhere(folder) {
            led_away.push(format!(
                "{folder} leads somewhere else now. Remove it from the project and add it again."
            ));
        } else if is_there(folder) {
            let path = PathBuf::from(folder);
            let real = loft_config::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.insert(real) {
                further.push(Further { path, is_linked });
            }
        }
    }
    (further, led_away)
}

impl Core {
    // MARK: Where things work

    /// Whether the folders the person picked for `thread` are still those: it was a while ago, and agents may have moved things since.
    pub(crate) fn check_place(&self, thread: &Thread) -> CoreResult<()> {
        let moved = match (&thread.workspace, &thread.folder) {
            // (A folder that is only gone is a link that leads nowhere.)
            (ThreadWorkspace::Workbench { parts, .. }, _) => (parts.iter())
                .filter(|part| part.copy.is_none())
                .map(|part| &part.folder)
                .find(|folder| leads_elsewhere(folder)),
            // It works in its copy.
            (ThreadWorkspace::Worktree { .. }, _) => None,
            (_, Some(folder)) => Some(folder).filter(|folder| !is_there(folder)),
            // A coordinator works right in the project's first folder.
            (_, None) if thread.is_coordinator() => {
                let project = self.project(&thread.project_id)?;
                let is_picked = project.folders.iter().any(|f| f.path == thread.cwd);
                Some(&thread.cwd).filter(|cwd| is_picked && leads_elsewhere(cwd))
            }
            _ => None,
        };
        let Some(folder) = moved else {
            return Ok(());
        };
        let name = folder_name(folder);
        let why = format!("{name} isn't where it was. Put it back at {folder} to carry on here.");
        Err(ErrorBody::new(ErrorCode::Conflict, why))
    }

    /// The folder Aere made for `project`, which has none of its own.
    fn made_folder(&self, project: &ProjectId) -> PathBuf {
        let name = format!("project-{}", project.as_str());
        self.opts().scratch_dir.join(name)
    }

    /// Whether Aere made the project's folder: it is nobody's work to copy, and a git project around it (somebody's whole home folder can be
    /// one) isn't the project's.
    pub(crate) fn works_in_made_folder(&self, project: &Project) -> bool {
        project.folders.is_empty()
            && Path::new(&project.root_path).parent() == Some(self.opts().scratch_dir.as_path())
    }

    /// The git project that `thread` works in or has its copy of, if it can be one.
    pub(crate) fn repo_of(&self, thread: &Thread, project: &Project) -> Option<PathBuf> {
        if let Some(folder) = &thread.folder {
            return Some(PathBuf::from(folder));
        }
        if self.is_chats(project) || self.works_in_made_folder(project) {
            return None;
        }
        // One from before the project had this folder works in one of its own.
        if thread.workspace == ThreadWorkspace::Local
            && !Path::new(&thread.cwd).starts_with(&project.root_path)
        {
            return None;
        }
        Some(PathBuf::from(&project.root_path))
    }

    /// The same, for what can't be done without one.
    pub(crate) fn repo_of_id(&self, thread: &Thread) -> CoreResult<PathBuf> {
        let project = self.project(&thread.project_id)?;
        self.repo_of(thread, &project)
            .ok_or_else(|| bad("there is no git project here"))
    }

    /// The folders that are `thread`'s to work in beside its own: the person gave them to its project, or picked it for the chat.
    pub(crate) fn given_to(&self, thread: &Thread, project: Option<&Project>) -> Vec<PathBuf> {
        let mut given: Vec<PathBuf> = thread.folder.iter().map(PathBuf::from).collect();
        if let ThreadWorkspace::Workbench { parts, .. } = &thread.workspace {
            given.extend(parts.iter().map(|part| PathBuf::from(&part.folder)));
        }
        for folder in thread.added_folders() {
            given.push(PathBuf::from(&folder.path));
            // (Not all of a copy, when the folder is only a part of that.)
            given.extend(crate::chat_folders::place_in(folder));
        }
        if let Some(project) = project.filter(|p| !self.is_chats(p)) {
            given.push(PathBuf::from(&project.root_path));
            given.extend(project.folders.iter().map(|f| PathBuf::from(&f.path)));
        }
        given.sort();
        given.dedup();
        given
    }

    /// Where a folder that Aere made for a thread or a project is, when nothing was put in its place. `None` for any other.
    pub(crate) fn in_aeres(&self, folder: &Path) -> Option<PathBuf> {
        let opts = self.opts();
        let own = [&opts.worktrees_dir, &opts.chats_dir, &opts.scratch_dir];
        own.into_iter().find_map(|of| without_links(folder, of))
    }

    /// The folders whose files the pages of `thread`'s agent may have: where it works, and those of [`Self::agreed_folders`]. Each by where it
    /// was when Aere made it or the person picked it. Blocking.
    pub(crate) fn page_folders(&self, thread: &Thread) -> Vec<PathBuf> {
        let mut folders = vec![PathBuf::from(&thread.cwd)];
        if let Ok(project) = self.project(&thread.project_id) {
            folders.extend(self.agreed_folders(thread, &project));
        }
        folders.retain(|folder| folder.is_absolute());
        for folder in &mut folders {
            if let Some(place) = self.in_aeres(folder) {
                *folder = place;
            }
        }
        folders.sort();
        folders.dedup();
        folders
    }

    /// Where a new thread of `project` works. `own_copy`: a copy or not, whatever its folders have.
    pub(crate) fn place_in(
        &self,
        project: &Project,
        thread: &ThreadId,
        own_copy: Option<bool>,
    ) -> CoreResult<Place> {
        if project.folders.is_empty() {
            // Each its own, so that they don't write over each other's files.
            return self.made_place(&project.root_path, thread, None);
        }
        let there: Vec<&WorkFolder> = (project.folders.iter())
            .filter(|f| is_there(&f.path))
            .collect();
        let missing = match (project.folders.len() - there.len(), there.is_empty()) {
            (0, _) => None,
            (1, true) => Some(format!(
                "{} isn't there any more, so this thread has no folder. Pick another under Folders in the project's menu.",
                project.folders[0].name()
            )),
            (1, false) => Some(
                "One of the project's folders isn't there any more, so this thread works without it."
                    .to_owned(),
            ),
            (n, _) => Some(format!(
                "{n} of the project's folders aren't there any more, so this thread works without them."
            )),
        };
        match there[..] {
            [] => {
                let made = self.made_folder(&project.id);
                self.made_place(&made.to_string_lossy(), thread, missing)
            }
            [folder] => {
                let mut place = place_at(&folder.path, own_copy.unwrap_or(folder.own_copy));
                if !folder.is_git && own_copy.is_none() {
                    // It never had versions, and nobody asked for a copy of it.
                    place.notice = None;
                }
                place.notice = missing.or(place.notice);
                Ok(place)
            }
            [first, ..] => Ok(Place {
                cwd: first.path.clone(),
                folder: None,
                workspace: ThreadWorkspace::NewWorkbench {
                    parts: (there.iter())
                        .map(|f| WorkFolder {
                            own_copy: own_copy.unwrap_or(f.own_copy) && f.is_git,
                            ..(*f).clone()
                        })
                        .collect(),
                },
                notice: missing,
            }),
        }
    }

    /// Where the coordinator works: right in the project's first folder.
    pub(crate) fn coordinators_place(&self, project: &Project) -> CoreResult<Place> {
        let first = project.folders.iter().find(|f| is_there(&f.path));
        let cwd = match first {
            Some(folder) => folder.path.clone(),
            None => {
                let made = self.made_folder(&project.id);
                make_own_folder(&made)?;
                made.to_string_lossy().into_owned()
            }
        };
        Ok(Place {
            cwd,
            folder: None,
            workspace: ThreadWorkspace::Local,
            notice: None,
        })
    }

    /// A folder for `thread` alone, in `inside`, which is Aere's own.
    fn made_place(
        &self,
        inside: &str,
        thread: &ThreadId,
        notice: Option<String>,
    ) -> CoreResult<Place> {
        let own = Path::new(inside).join(thread.as_str());
        make_own_folder(&own)?;
        Ok(Place {
            cwd: own.to_string_lossy().into_owned(),
            folder: None,
            workspace: ThreadWorkspace::Local,
            notice,
        })
    }

    /// The person reads `notice` with the thread's first message.
    pub(crate) fn say_at_start(&self, thread: &ThreadId, notice: Option<String>) {
        if let Some(notice) = notice {
            let mut all = lock(&self.pending_notes);
            let (said, _) = all.entry(thread.clone()).or_default();
            if !said.is_empty() {
                said.push(' ');
            }
            said.push_str(&notice);
        }
    }

    /// The folder Aere made for a project that is gone, unless something is in it: what agents left there is the person's.
    pub(crate) fn remove_made_folder(&self, project: &Project) {
        let _ = std::fs::remove_dir(self.made_folder(&project.id));
    }

    // MARK: Projects

    /// `work`, which looks at folders, beside everything else: a disk can take its time.
    pub(crate) async fn aside<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) -> CoreResult<T> + Send + 'static,
    ) -> CoreResult<T> {
        let core = self.clone();
        let done = tokio::task::spawn_blocking(move || work(&core)).await;
        done.map_err(internal)?
    }

    /// What is asked about projects, their folders and those of chats.
    pub(crate) async fn handle_named(self: &Arc<Self>, request: Request) -> CoreResult<Response> {
        match request {
            Request::NewProject {
                name,
                folders,
                icon,
            } => {
                self.aside(move |core| core.new_project(&name, folders, icon))
                    .await
            }
            Request::EditProject {
                project_id,
                name,
                folders,
                over,
                icon,
            } => {
                let (id, was) = (project_id.clone(), over.clone());
                let look = move |core: &Self| {
                    // (Those it has now decide which may stay.)
                    if core.has_other_folders(&id, was.as_deref())? {
                        return Ok(None);
                    }
                    let folders = folders.map(|picked| {
                        let mut had = core.project(&id)?.folders;
                        had.extend(core.taken_out(&id, &picked));
                        core.picked_folders(picked, &had)
                    });
                    folders.transpose()
                };
                let folders = self.aside(look).await?;
                // No thread gets its copy of the folders meanwhile.
                let _guard = self.worktree_lock.lock().await;
                self.aside(move |core| {
                    if core.has_other_folders(&project_id, over.as_deref())? {
                        let project = core.project(&project_id)?;
                        return Ok(Response::ProjectChanged { project });
                    }
                    core.edit_project(&project_id, name, folders, icon)
                })
                .await
            }
            Request::ArchiveProject {
                project_id,
                archived,
            } => self.archive_project(&project_id, archived),
            Request::LookAtFolder { path } => {
                (self.aside(move |core| Ok(core.look_at_folder(&path)))).await
            }
            Request::FindFolders { name } => self.find_folders(name).await,
            Request::CreateChat {
                harness,
                folder,
                own_copy,
            } => {
                self.aside(move |core| core.create_chat(harness, folder.as_deref(), own_copy))
                    .await
            }
            Request::SetChatFolder {
                thread_id,
                folder,
                own_copy,
            } => {
                let _guard = self.worktree_lock.lock().await;
                let id = thread_id.clone();
                let look =
                    move |core: &Self| core.place_for_chat(&thread_id, folder.as_deref(), own_copy);
                let place = self.aside(look).await?;
                // The chat itself moves: what is typed in it meanwhile is neither lost nor puts the folder before back.
                self.thread_call(&id, |reply| crate::ThreadCmd::Place { place, reply })
                    .await
            }
            Request::ChangeChatFolders { thread_id, change } => {
                self.change_chat_folders(&thread_id, change).await
            }
            _ => Err(internal("not about a project")),
        }
    }

    /// What can go on only in a project that isn't put away.
    pub(crate) fn check_not_archived(&self, project: &Project) -> CoreResult<()> {
        if project.is_archived {
            return Err(ErrorBody::new(ErrorCode::Conflict, ARCHIVED));
        }
        Ok(())
    }

    /// The same for what a thread is to do, whoever it is that wants it to.
    pub(crate) fn check_thread_goes_on(&self, thread: &ThreadId) -> CoreResult<()> {
        match self.with_store(|s| s.thread(thread))? {
            Some(thread) => self.check_not_archived(&self.project(&thread.project_id)?),
            // (Whoever does what is asked says so.)
            None => Ok(()),
        }
    }

    /// Whether `thread`'s project is put away: nothing begins in it by itself.
    pub(crate) fn is_put_away(&self, thread: &Thread) -> bool {
        self.project(&thread.project_id)
            .is_ok_and(|project| project.is_archived)
    }

    /// Whether nothing that the person asks for puts an agent to work in a project that is put away.
    pub(crate) fn check_goes_on(&self, request: &Request) -> CoreResult<()> {
        let thread = match request {
            Request::SendMessage { thread_id, .. }
            | Request::Enqueue { thread_id, .. }
            | Request::Steer { thread_id, .. }
            | Request::SendQueued { thread_id, .. }
            | Request::SendQueueNow { thread_id, .. }
            | Request::RetryTurn { thread_id, .. }
            | Request::UnarchiveThread { thread_id }
            | Request::ResumeAtReset {
                thread_id,
                on: true,
            }
            | Request::HandOff {
                thread_id,
                to: Some(_),
            } => thread_id,
            // (An answer begins a turn when the question has none: `ThreadActor::send` looks.)
            _ => return Ok(()),
        };
        self.check_thread_goes_on(thread)
    }

    /// What agents are kept out of.
    pub(crate) fn private_dir(&self) -> Option<PathBuf> {
        self.opts().paths.as_ref().map(|p| p.private_dir())
    }

    /// The folder as the disk has it, if the person may give it to a project or a chat.
    pub(crate) fn picked(&self, path: &str) -> CoreResult<String> {
        let path = expand_tilde(path.trim());
        let real = loft_config::canonicalize(&path)
            .map_err(|e| bad(format!("{}: {e}", path.display())))?;
        if !real.is_dir() {
            return Err(bad(format!("{} is not a directory", real.display())));
        }
        if real.parent().is_none() {
            return Err(bad("A whole disk can't be worked in"));
        }
        // What agents are kept out of isn't given to them. (A folder it lies in is, the home folder say: `copy_untracked` leaves it out.)
        let private = self.private_dir();
        let is_in =
            |dir: &Path| loft_config::canonicalize(dir).is_ok_and(|dir| real.starts_with(dir));
        if private.is_some_and(|private| is_in(&private)) {
            return Err(bad("Aere's own private folder can't be worked in"));
        }
        // What Aere makes for its threads goes with them, and what it starts or runs on (its agents' programs, say) isn't theirs to change. What
        // was made, kept or received for the person is their own.
        let opts = self.opts();
        let is_aeres = opts.paths.as_ref().is_some_and(|paths| {
            loft_config::canonicalize(&paths.home).is_ok_and(|home| home == real)
                || paths.own_dirs().iter().any(|dir| is_in(dir))
        });
        if is_aeres
            || [&opts.chats_dir, &opts.scratch_dir, &opts.worktrees_dir]
                .map(|d| is_in(d))
                .contains(&true)
        {
            return Err(bad("Aere keeps its own things in that folder"));
        }
        Ok(real.to_string_lossy().into_owned())
    }

    /// The picked folders, each once. One that `had` already has stays as it was, also when its disk isn't there now.
    pub(crate) fn picked_folders(
        &self,
        picked: Vec<PickedFolder>,
        had: &[WorkFolder],
    ) -> CoreResult<Vec<WorkFolder>> {
        if picked.len() > MAX_PROJECT_FOLDERS {
            return Err(bad(format!(
                "a project has at most {MAX_PROJECT_FOLDERS} folders"
            )));
        }
        let mut folders: Vec<(bool, WorkFolder)> = Vec::new();
        for one in picked {
            let before = had.iter().find(|f| f.path == one.path);
            let folder = match before {
                Some(before) if !is_there(&before.path) => WorkFolder {
                    own_copy: one.own_copy.unwrap_or(before.own_copy) && before.is_git,
                    ..before.clone()
                },
                _ => {
                    let path = self.picked(&one.path)?;
                    let is_git = is_git(&path);
                    let usual = before.is_none_or(|b| b.own_copy);
                    WorkFolder {
                        own_copy: one.own_copy.unwrap_or(usual) && is_git,
                        path,
                        is_git,
                    }
                }
            };
            // (Two names can lead to one folder. The one it had already says how threads work in it.)
            let same = folders.iter().position(|(_, f)| f.path == folder.path);
            match same {
                Some(at) if before.is_some() && !folders[at].0 => _ = folders.remove(at),
                Some(_) => continue,
                None => {}
            }
            folders.push((before.is_some(), folder));
        }
        Ok(folders.into_iter().map(|(_, folder)| folder).collect())
    }

    /// Give `project` these folders: where it works, and what its settings say about copies.
    fn put_folders(&self, project: &mut Project, folders: Vec<WorkFolder>) -> CoreResult<()> {
        project.root_path = match folders.first() {
            Some(first) => first.path.clone(),
            None => {
                let made = self.made_folder(&project.id);
                make_own_folder(&made)?;
                made.to_string_lossy().into_owned()
            }
        };
        project.defaults.worktree = match &folders[..] {
            [one] if one.is_git => Some(one.own_copy),
            _ => None,
        };
        project.folders = folders;
        Ok(())
    }

    /// `Request::NewProject`.
    pub(crate) fn new_project(
        &self,
        name: &str,
        folders: Vec<PickedFolder>,
        icon: Option<NewIcon>,
    ) -> CoreResult<Response> {
        let project = self.new_project_as(ProjectId::new(), name, folders, icon)?;
        Ok(Response::Project { project })
    }

    pub(crate) fn new_project_as(
        &self,
        id: ProjectId,
        name: &str,
        folders: Vec<PickedFolder>,
        icon: Option<NewIcon>,
    ) -> CoreResult<Project> {
        let folders = self.picked_folders(folders, &[])?;
        let mut project = Project {
            name: project_name(name),
            root_path: String::new(),
            created_at_ms: now_ms(),
            folders: Vec::new(),
            stamp: some_star(&id),
            is_archived: false,
            is_muted: false,
            defaults: Default::default(),
            icon: None,
            id,
        };
        self.put_folders(&mut project, folders)?;
        self.put_icon(&mut project, icon)?;
        self.commit(vec![Event::ProjectAdded {
            project: project.clone(),
        }])?;
        Ok(project)
    }

    /// Whether another window changed its folders since they were `over`.
    fn has_other_folders(&self, id: &ProjectId, over: Option<&[WorkFolder]>) -> CoreResult<bool> {
        let folders = self.project(id)?.folders;
        Ok(over.is_some_and(|over| *over != *folders))
    }

    /// `Request::EditProject`, with the folders as they were looked at. Whoever calls this holds the worktrees' lock.
    pub(crate) fn edit_project(
        &self,
        id: &ProjectId,
        name: Option<String>,
        folders: Option<Vec<WorkFolder>>,
        icon: Option<NewIcon>,
    ) -> CoreResult<Response> {
        let mut project = self.project(id)?;
        if self.is_chats(&project) {
            return Err(bad("chats outside projects are no project"));
        }
        if let Some(name) = name {
            project.name = project_name(&name);
        }
        let before = project.folders.clone();
        if let Some(folders) = folders.filter(|folders| *folders != before) {
            self.put_folders(&mut project, folders)?;
        }
        let old_picture = project.icon.clone();
        self.put_icon(&mut project, icon)?;
        self.commit(vec![Event::ProjectUpdated {
            project: project.clone(),
        }])?;
        if old_picture != project.icon {
            self.drop_picture(old_picture);
        }
        if project.folders != before {
            self.keep_taken_out(&project, before);
            self.place_unstarted(&project)?;
        }
        Ok(Response::Project { project })
    }

    /// Those of `picked` that were folders of the project before. (Undo says how threads worked in it. One that is added again is a new one.)
    pub(crate) fn taken_out(&self, id: &ProjectId, picked: &[PickedFolder]) -> Vec<WorkFolder> {
        let is_back = |folder: &&WorkFolder| {
            (picked.iter()).any(|one| one.path == folder.path && one.own_copy.is_some())
        };
        let all = lock(&self.folders_taken_out);
        let now = Instant::now();
        let out = all.get(id).into_iter().flatten();
        let out = out.filter(|out| out.until > now).map(|out| &out.folder);
        out.filter(is_back).cloned().collect()
    }

    /// Undo brings a folder back as it was. (Those the person picked last, no more than a project can have.)
    fn keep_taken_out(&self, project: &Project, before: Vec<WorkFolder>) {
        let has = |folder: &WorkFolder| project.folders.iter().any(|f| f.path == folder.path);
        let mut all = lock(&self.folders_taken_out);
        let out = all.entry(project.id.clone()).or_default();
        let is_new = |folder: &WorkFolder| before.iter().any(|f| f.path == folder.path);
        out.retain(|out| !has(&out.folder) && !is_new(&out.folder));
        let until = Instant::now() + CAN_COME_BACK;
        let gone = before.into_iter().filter(|folder| !has(folder));
        out.extend(gone.map(|folder| TakenOut { folder, until }));
        out.drain(..out.len().saturating_sub(MAX_PROJECT_FOLDERS));
    }

    /// Threads of `project` in which nothing was said yet work where the project does now.
    pub(crate) fn place_unstarted(&self, project: &Project) -> CoreResult<()> {
        for thread in self.with_store(|s| s.threads_of(&project.id))? {
            if !self.is_unstarted(&thread)? {
                continue;
            }
            let place = if thread.is_coordinator() {
                self.coordinators_place(project)?
            } else {
                self.place_in(project, &thread.id, None)?
            };
            // As it is after the look at the disk: its first message may have come.
            let Some(mut thread) = self.with_store(|s| s.thread(&thread.id))? else {
                continue;
            };
            if !self.is_unstarted(&thread)? {
                continue;
            }
            lock(&self.pending_notes).remove(&thread.id);
            self.say_at_start(&thread.id, place.notice.clone());
            place.give_to(&mut thread);
            // One that was started for its list of commands has the old folder.
            lock(&self.threads).remove(&thread.id);
            self.save_thread(&thread)?;
        }
        Ok(())
    }

    /// Whether nothing was said in `thread` yet, and it has no folder that was made for it.
    fn is_unstarted(&self, thread: &Thread) -> CoreResult<bool> {
        Ok(!thread.is_started()
            && thread.status == ThreadStatus::Idle
            && thread.parent.is_none()
            && matches!(
                thread.workspace,
                ThreadWorkspace::Local
                    | ThreadWorkspace::NewWorktree { .. }
                    | ThreadWorkspace::NewWorkbench { .. }
            )
            && self.with_store(|s| s.turns(&thread.id))?.is_empty())
    }

    /// `Request::ArchiveProject`.
    pub(crate) fn archive_project(
        self: &Arc<Self>,
        id: &ProjectId,
        archived: bool,
    ) -> CoreResult<Response> {
        let mut project = self.project(id)?;
        if self.is_chats(&project) {
            return Err(bad("chats outside projects are no project"));
        }
        if project.is_archived != archived {
            project.is_archived = archived;
            self.commit(vec![Event::ProjectUpdated {
                project: project.clone(),
            }])?;
            if !archived {
                // What waited for its limit to reset wasn't told meanwhile.
                for thread in self.with_store(|s| s.threads_of(id))? {
                    if thread.status != ThreadStatus::Archived {
                        self.limit_changed(&thread.id, thread.limit);
                        self.goes_on_with_project(&thread)?;
                    }
                }
            }
        }
        Ok(Response::Project { project })
    }

    /// Projects from before they had folders of their own, and stamps: what they work in is their one folder.
    pub(crate) fn give_old_projects_folders(&self) -> CoreResult<()> {
        for mut project in self.with_store(|s| s.projects())? {
            if !project.folders.is_empty()
                || self.works_in_made_folder(&project)
                || self.is_chats(&project)
            {
                continue;
            }
            let is_git = is_git(&project.root_path);
            let own_copy = self.wants_copies(&project.defaults);
            project.folders = vec![WorkFolder {
                path: project.root_path.clone(),
                own_copy: own_copy && is_git,
                is_git,
            }];
            // Its threads keep the folder they are of, whatever the project gets later.
            let of_it = |thread: &Thread| match &thread.workspace {
                ThreadWorkspace::Local => {
                    !thread.is_coordinator() && thread.cwd == project.root_path
                }
                ThreadWorkspace::NewWorktree { .. }
                | ThreadWorkspace::Worktree { .. }
                | ThreadWorkspace::Released { .. } => true,
                _ => false,
            };
            let mut events = Vec::new();
            for mut thread in self.with_store(|s| s.threads_of(&project.id))? {
                if thread.folder.is_none() && of_it(&thread) {
                    thread.folder = Some(project.root_path.clone());
                    events.push(Event::ThreadUpdated { thread });
                }
            }
            events.push(Event::ProjectUpdated { project });
            self.commit(events)?;
        }
        Ok(())
    }

    /// What a project's settings say about its folders, else `[worktrees] mode`.
    fn wants_copies(&self, defaults: &loft_protocol::ProjectDefaults) -> bool {
        defaults
            .worktree
            .unwrap_or_else(|| self.config().worktrees.mode == "worktree")
    }

    /// The settings of `project` changed: its folders follow what they say about copies.
    pub(crate) fn follow_defaults(&self, project: &mut Project) {
        let wants = self.wants_copies(&project.defaults);
        for folder in &mut project.folders {
            folder.own_copy = wants && folder.is_git;
        }
    }

    // MARK: Icons

    fn put_icon(&self, project: &mut Project, icon: Option<NewIcon>) -> CoreResult<()> {
        match icon {
            None => {}
            Some(NewIcon::Stamp { stamp }) => {
                project.stamp = stamp;
                project.icon = None;
            }
            Some(NewIcon::Picture { data }) => {
                project.icon = Some(self.keep_picture(&project.id, &data)?);
            }
        }
        Ok(())
    }

    /// A small picture that came in base64, kept as a file of Aere's.
    fn keep_picture(&self, project: &ProjectId, data: &str) -> CoreResult<String> {
        use base64::Engine as _;
        let home = (self.opts().paths.as_ref()).ok_or_else(|| bad("pictures aren't kept here"))?;
        let not_one = || bad("That isn't a picture Aere can show");
        if data.len() > MAX_ICON_BYTES.div_ceil(3) * 4 {
            return Err(bad("The picture is too large"));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| not_one())?;
        let ext = picture_kind(&bytes).ok_or_else(not_one)?;
        let dir = home.home.join("icons");
        std::fs::create_dir_all(&dir).map_err(internal)?;
        let mut at = now_ms();
        let mut file = dir.join(format!("{}-{at}.{ext}", project.as_str()));
        while file.exists() {
            at += 1;
            file = dir.join(format!("{}-{at}.{ext}", project.as_str()));
        }
        std::fs::write(&file, bytes).map_err(internal)?;
        Ok(file.to_string_lossy().into_owned())
    }

    /// A picture that no project shows any more, if it is a file of Aere's own.
    pub(crate) fn drop_picture(&self, picture: Option<String>) {
        let Some((picture, paths)) = picture.zip(self.opts().paths.as_ref()) else {
            return;
        };
        let picture = Path::new(&picture);
        let is_used = || {
            self.with_store(|s| s.projects()).map_or(true, |all| {
                (all.iter()).any(|p| p.icon.as_deref().map(Path::new) == Some(picture))
            })
        };
        if crate::already_an_icon(picture, &paths.home) && !is_used() {
            let _ = std::fs::remove_file(picture);
        }
    }

    // MARK: Chats outside projects

    /// Where chat `id` works, in `folder` or in one of its own.
    pub(crate) fn place_of_chat(
        &self,
        id: &ThreadId,
        folder: Option<&str>,
        own_copy: bool,
    ) -> CoreResult<Place> {
        match folder {
            Some(folder) => Ok(place_at(&self.picked(folder)?, own_copy)),
            None => {
                let chats = self.opts().chats_dir.clone();
                let chats = loft_config::canonicalize(&chats).unwrap_or(chats);
                self.made_place(&chats.to_string_lossy(), id, None)
            }
        }
    }

    /// Where a chat that hasn't begun is to work, for `Request::SetChatFolder`.
    fn place_for_chat(
        &self,
        id: &ThreadId,
        folder: Option<&str>,
        own_copy: bool,
    ) -> CoreResult<Place> {
        let thread = self.load_thread(id)?;
        let project = self.project(&thread.project_id)?;
        if !self.is_chats(&project) {
            return Err(bad("a project's threads work in the project's folders"));
        }
        self.check_is_new(&thread)?;
        self.place_of_chat(id, folder, own_copy)
    }

    fn check_is_new(&self, thread: &Thread) -> CoreResult<()> {
        if thread.is_started() || !self.with_store(|s| s.turns(&thread.id))?.is_empty() {
            return Err(has_begun());
        }
        Ok(())
    }

    /// `thread`, as its actor has it, works in `place` from now on.
    pub(crate) fn put_chat(&self, thread: &mut Thread, place: Place) -> CoreResult<Response> {
        self.check_is_new(thread)?;
        let notice = place.notice.clone();
        let mut there = thread.clone();
        place.give_to(&mut there);
        // It has that one already then.
        let its = there.folder.clone();
        there
            .added
            .retain(|added| Some(&added.path) != its.as_ref());
        there.updated_at_ms = now_ms();
        self.save_thread(&there)?;
        *thread = there.clone();
        lock(&self.pending_notes).remove(&thread.id);
        self.say_at_start(&thread.id, notice);
        Ok(Response::Thread { thread: there })
    }

    /// `Request::LookAtFolder`.
    pub(crate) fn look_at_folder(&self, path: &str) -> Response {
        let found = self.picked(path).ok();
        Response::Folders {
            folders: (found.into_iter())
                .map(|path| {
                    let is_git = is_git(&path);
                    loft_protocol::FoundFolder {
                        is_git,
                        needs_tools: is_git && loft_git::needs_tools(),
                        changed_at_ms: changed_at_ms(Path::new(&path)),
                        path,
                    }
                })
                .collect(),
        }
    }
}

/// When something in `folder` changed last, as far as it itself and git's list of its files say.
fn changed_at_ms(folder: &Path) -> Option<i64> {
    let of = |path: &Path| {
        let changed = std::fs::metadata(path).ok()?.modified().ok()?;
        let since = changed.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(since.as_millis()).ok()
    };
    of(folder).max(of(&folder.join(".git").join("index")))
}

/// In `folder`, or in a copy of it if there is something to copy. When git can't tell now, the copy is made with the first message, or that says
/// why not: never right in the folder of somebody who wanted a copy.
fn place_at(folder: &str, own_copy: bool) -> Place {
    if !own_copy {
        return Place::right_in(folder, None);
    }
    // (A folder without a repository has nothing to copy with git either.)
    if let Ok(Versions::NoGit | Versions::Nothing) = loft_git::versions(Path::new(folder)) {
        return Place::right_in(folder, Some(NO_COMMITS.to_owned()));
    }
    if loft_git::needs_tools() {
        return Place::right_in(folder, Some(NO_TOOLS.to_owned()));
    }
    Place {
        workspace: ThreadWorkspace::NewWorktree { base: None },
        ..Place::right_in(folder, None)
    }
}

/// A new project's stamp: a star, in one of the inks.
pub(crate) fn some_star(id: &ProjectId) -> Stamp {
    Stamp::star(id.as_str().bytes().map(usize::from).sum())
}

/// What a project made for `folder` alone is called.
pub(crate) fn named_after(folder: &str) -> String {
    project_name(folder_name(folder))
}
