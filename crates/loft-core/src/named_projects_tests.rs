//! Projects that are only a name, have several folders or are put away, and chats in a folder, with the stand-in agent.

use crate::tests::{git, thread_snapshot, wait_for};
use crate::{Core, CoreOptions};
use loft_harness::fake::FakeHarness;
use loft_protocol::{
    ErrorCode, HarnessId, NewIcon, PickedFolder, Project, Request, Response, Stamp, StampInk,
    StampShape, Thread, ThreadId, ThreadStatus, ThreadWorkspace, WorkFolder,
};
use loft_store::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct Home {
    pub core: Arc<Core>,
    pub dir: tempfile::TempDir,
}

impl Home {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let core = Self::start(dir.path());
        Self { core, dir }
    }

    pub(crate) fn start(dir: &Path) -> Arc<Core> {
        let paths = loft_config::Paths::new(dir.join("home"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        Core::new(
            Store::open(&dir.join("db.sqlite")).unwrap(),
            vec![Arc::new(FakeHarness)],
            CoreOptions {
                flush_interval: Duration::from_millis(20),
                worktrees_dir: dir.join("home/worktrees"),
                chats_dir: dir.join("home/chats"),
                scratch_dir: dir.join("home/scratch"),
                projects_dir: dir.join("home/projects"),
                secrets_dir: dir.join("home/secrets"),
                attachments_dir: dir.join("home/attachments"),
                paths: Some(paths),
                ..Default::default()
            },
        )
    }

    /// A folder with a file in it, as the engine writes it.
    pub(crate) fn folder(&self, name: &str) -> String {
        let at = self.dir.path().join("work").join(name);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("a.txt"), format!("{name}\n")).unwrap();
        real(&at)
    }

    pub(crate) fn repo(&self, name: &str) -> String {
        let at = self.folder(name);
        let run = |args: &[&str]| git(Path::new(&at), args);
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "t"]);
        run(&["config", "user.email", "t@t"]);
        run(&["add", "."]);
        run(&["commit", "-qm", "init"]);
        at
    }

    pub(crate) async fn project(&self, name: &str, folders: &[&str]) -> Project {
        let new = Request::NewProject {
            name: name.into(),
            folders: folders.iter().map(|f| picked(f)).collect(),
            icon: None,
        };
        project_in(self.core.handle(new).await.unwrap())
    }

    pub(crate) async fn edit(&self, project: &Project, folders: Vec<PickedFolder>) -> Project {
        let edit = Request::EditProject {
            project_id: project.id.clone(),
            name: None,
            folders: Some(folders),
            over: None,
            icon: None,
        };
        project_in(self.core.handle(edit).await.unwrap())
    }

    pub(crate) async fn thread(&self, project: &Project) -> Thread {
        let new = Request::CreateThread {
            project_id: project.id.clone(),
            harness: fake(),
            title: None,
        };
        thread_in(self.core.handle(new).await.unwrap())
    }

    pub(crate) async fn chat(&self, folder: Option<&str>, own_copy: bool) -> Thread {
        let new = Request::CreateChat {
            harness: fake(),
            folder: folder.map(str::to_owned),
            own_copy,
        };
        thread_in(self.core.handle(new).await.unwrap())
    }

    /// The thread once the agent answered `text`.
    pub(crate) async fn say(&self, thread: &ThreadId, text: &str) -> Thread {
        let before = thread_snapshot(&self.core, thread).1.len();
        self.send(thread, text).await.unwrap();
        wait_for(&self.core, thread, |_, turns| {
            turns.len() > before && turns.last().is_some_and(|t| t.status.is_terminal())
        })
        .await;
        self.now(thread)
    }

    pub(crate) async fn send(&self, thread: &ThreadId, text: &str) -> crate::CoreResult<Response> {
        let send = Request::SendMessage {
            thread_id: thread.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.core.handle(send).await
    }

    pub(crate) fn now(&self, thread: &ThreadId) -> Thread {
        thread_snapshot(&self.core, thread).0
    }

    pub(crate) async fn archive(
        &self,
        thread: &ThreadId,
        force: bool,
    ) -> crate::CoreResult<Response> {
        let thread_id = thread.clone();
        (self
            .core
            .handle(Request::ArchiveThread { thread_id, force }))
        .await
    }
}

pub(crate) fn fake() -> HarnessId {
    HarnessId(HarnessId::FAKE.into())
}

pub(crate) fn real(at: &Path) -> String {
    let at = loft_config::canonicalize(at).unwrap();
    at.to_string_lossy().into_owned()
}

pub(crate) fn picked(path: &str) -> PickedFolder {
    PickedFolder {
        path: path.into(),
        own_copy: None,
    }
}

pub(crate) fn project_in(answer: Response) -> Project {
    match answer {
        Response::Project { project } => project,
        other => panic!("{other:?}"),
    }
}

pub(crate) fn thread_in(answer: Response) -> Thread {
    match answer {
        Response::Thread { thread } => thread,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_project_needs_only_a_name() {
    let home = Home::new();
    let project = home.project("  Garden\nplans ", &[]).await;
    assert_eq!(project.name, "Garden plans");
    assert_eq!(project.folders, []);
    assert_eq!(project.stamp.shape, StampShape::Star);
    let scratch = home.dir.path().join("home/scratch");
    assert!(Path::new(&project.root_path).starts_with(&scratch));

    // Each thread has a folder of its own there, and no copy is made of it.
    let (one, two) = (home.thread(&project).await, home.thread(&project).await);
    for thread in [&one, &two] {
        assert!(Path::new(&thread.cwd).starts_with(&project.root_path));
        assert!(Path::new(&thread.cwd).is_dir());
        assert_eq!(thread.workspace, ThreadWorkspace::Local);
        assert_eq!(thread.folder, None);
    }
    assert_ne!(one.cwd, two.cwd);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&one.cwd).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "closed to other accounts");
    }
    let said = home.say(&one.id, "hello").await;
    assert_eq!(said.cwd, one.cwd);

    // A name with nothing in it is still one.
    let nameless = home.project(" \u{202e}\n", &[]).await;
    assert!(!nameless.name.trim().is_empty());

    // What agents left there stays when the project goes.
    std::fs::write(Path::new(&one.cwd).join("poem.txt"), "roses").unwrap();
    let project_id = project.id.clone();
    (home.core.handle(Request::RemoveProject { project_id }))
        .await
        .unwrap();
    assert!(Path::new(&one.cwd).join("poem.txt").exists());
}

#[tokio::test]
async fn a_folder_with_git_is_copied_for_each_thread_unless_the_person_says_otherwise() {
    let home = Home::new();
    let (repo, plain) = (home.repo("app"), home.folder("notes"));
    let project = home.project("App", &[&repo]).await;
    let folder = |path: &str, own_copy, is_git| WorkFolder {
        path: path.into(),
        own_copy,
        is_git,
    };
    assert_eq!(project.folders, [folder(&repo, true, true)]);
    assert_eq!(project.root_path, repo);
    let thread = home.thread(&project).await;
    assert_eq!(
        thread.workspace,
        ThreadWorkspace::NewWorktree { base: None }
    );
    assert_eq!(thread.folder.as_deref(), Some(&*repo));

    // What nothing was said in yet follows what the project has now.
    let shared = PickedFolder {
        own_copy: Some(false),
        ..picked(&repo)
    };
    let project = home.edit(&project, vec![shared]).await;
    assert_eq!(project.folders, [folder(&repo, false, true)]);
    assert_eq!(home.now(&thread.id).workspace, ThreadWorkspace::Local);
    assert_eq!(home.now(&thread.id).cwd, repo);

    // A folder without git can't be copied, whoever asks for it.
    let wants = PickedFolder {
        own_copy: Some(true),
        ..picked(&plain)
    };
    let project = home.edit(&project, vec![wants]).await;
    assert_eq!(project.folders, [folder(&plain, false, false)]);
    assert_eq!(home.now(&thread.id).cwd, plain);

    // None at all is fine too, and one that was said something in stays.
    home.say(&thread.id, "hello").await;
    let project = home.edit(&project, vec![]).await;
    assert_eq!(project.folders, []);
    assert!(Path::new(&project.root_path).is_dir());
    assert_eq!(home.now(&thread.id).cwd, plain);
}

#[tokio::test]
async fn several_folders_come_together_in_one_place() {
    let home = Home::new();
    let (app, site, notes) = (home.repo("app"), home.repo("site"), home.folder("notes"));
    let new = Request::NewProject {
        name: "All".into(),
        folders: vec![
            picked(&app),
            PickedFolder {
                own_copy: Some(false),
                ..picked(&site)
            },
            picked(&notes),
            picked(&app),
        ],
        icon: None,
    };
    let project = project_in(home.core.handle(new).await.unwrap());
    assert_eq!(project.folders.len(), 3, "each once");

    let thread = home.thread(&project).await;
    assert!(matches!(
        thread.workspace,
        ThreadWorkspace::NewWorkbench { .. }
    ));
    let thread = home.say(&thread.id, "Tidy the shed").await;
    let ThreadWorkspace::Workbench { path, parts } = thread.workspace.clone() else {
        panic!("{:?}", thread.workspace)
    };
    assert_eq!(thread.cwd, path);
    let bench = PathBuf::from(&path);
    let names: Vec<_> = parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["app", "site", "notes"]);
    let has_copy: Vec<_> = parts.iter().map(|p| p.copy.is_some()).collect();
    assert_eq!(has_copy, [true, false, false]);
    let branch = parts[0].copy.as_ref().unwrap().branch.clone();
    assert_eq!(
        git(&bench.join("app"), &["branch", "--show-current"]),
        branch
    );
    assert_eq!(real(&bench.join("site")), site);
    assert_eq!(real(&bench.join("notes")), notes);

    // Work in the copy keeps it from going, in the linked folder it doesn't.
    std::fs::write(bench.join("notes/new.txt"), "x").unwrap();
    std::fs::write(bench.join("app/wip.txt"), "x").unwrap();
    let refused = home.archive(&thread.id, false).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    home.archive(&thread.id, true).await.unwrap();
    assert!(!bench.exists());
    assert!(Path::new(&notes).join("new.txt").exists());
    assert!(Path::new(&site).join("a.txt").exists());
    assert!(Path::new(&app).join("a.txt").exists());

    // Brought back, it is where it was, on the same branch.
    let thread_id = thread.id.clone();
    let back = home
        .core
        .handle(Request::UnarchiveThread { thread_id })
        .await;
    let back = thread_in(back.unwrap());
    assert_eq!(back.status, ThreadStatus::Idle);
    assert_eq!(back.cwd, path);
    assert_eq!(
        git(&bench.join("app"), &["branch", "--show-current"]),
        branch
    );
    assert_eq!(real(&bench.join("site")), site);

    // A file beside the entries is work too.
    std::fs::write(bench.join("plan.md"), "x").unwrap();
    let refused = home.archive(&thread.id, false).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    std::fs::remove_file(bench.join("plan.md")).unwrap();
    home.archive(&thread.id, false).await.unwrap();

    // Deleting it leaves the person's folders alone.
    let thread_id = thread.id.clone();
    (home.core.handle(Request::DeleteThread { thread_id }))
        .await
        .unwrap();
    for folder in [&app, &site, &notes] {
        assert!(Path::new(folder).join("a.txt").exists());
    }
}

#[tokio::test]
async fn a_fork_has_a_workbench_of_its_own_with_what_the_other_one_had() {
    let home = Home::new();
    let (app, notes) = (home.repo("app"), home.folder("notes"));
    let project = home.project("All", &[&app, &notes]).await;
    let thread = home.thread(&project).await;
    let thread = home.say(&thread.id, "Tidy the shed").await;
    std::fs::write(Path::new(&thread.cwd).join("app/wip.txt"), "half").unwrap();
    let fork = Request::ForkThread {
        thread_id: thread.id.clone(),
        harness: None,
        share_workspace: false,
        at_turn: None,
    };
    let fork = match home.core.handle(fork).await.unwrap() {
        Response::Forked { thread, .. } => thread,
        other => panic!("{other:?}"),
    };
    assert_ne!(fork.cwd, thread.cwd);
    let own = Path::new(&fork.cwd);
    assert_eq!(
        std::fs::read_to_string(own.join("app/wip.txt")).unwrap(),
        "half"
    );
    assert_eq!(real(&own.join("notes")), notes);
    let branch = |thread: &Thread| {
        git(
            &Path::new(&thread.cwd).join("app"),
            &["branch", "--show-current"],
        )
    };
    assert_ne!(branch(&fork), branch(&thread));
}

#[tokio::test]
async fn a_workbench_that_cant_be_made_leaves_nothing_behind() {
    let home = Home::new();
    let (app, gone) = (home.repo("app"), home.folder("gone"));
    let bench = home.dir.path().join("bench");
    // (The second has a file in its way.)
    let parts = [("app", &app, true), ("no/such", &gone, false)].map(|(name, folder, is_copy)| {
        loft_protocol::WorkbenchPart {
            name: name.into(),
            folder: folder.clone(),
            copy: is_copy.then(|| loft_protocol::PartCopy {
                repo: app.clone(),
                branch: "aere/not-there".into(),
                base: "main".into(),
            }),
        }
    });
    let remotes = crate::fetches::Remotes::new(Arc::new(loft_config::process_env()));
    let fill = crate::workbenches::Fill::Again(parts.into());
    let made = crate::workbenches::make(&bench, fill, "aere/", "x", &remotes, None);
    assert!(made.is_err());
    assert!(!bench.exists());
    let trees = git(Path::new(&app), &["worktree", "list"]);
    assert_eq!(trees.lines().count(), 1, "{trees}");
    assert_eq!(git(Path::new(&app), &["branch", "--list", "aere/*"]), "");
}

#[tokio::test]
async fn a_folder_that_isnt_there_any_more_stops_no_thread() {
    let home = Home::new();
    let (app, notes) = (home.repo("app"), home.folder("notes"));
    let project = home.project("All", &[&app, &notes]).await;
    std::fs::remove_dir_all(&notes).unwrap();
    // (Then there is one, and it is worked in as if it had always been.)
    let thread = home.thread(&project).await;
    assert_eq!(
        thread.workspace,
        ThreadWorkspace::NewWorktree { base: None }
    );
    assert_eq!(thread.cwd, app);
    std::fs::remove_dir_all(&app).unwrap();
    let thread = home.thread(&project).await;
    assert!(Path::new(&thread.cwd).is_dir());
    // The person is told with the first message.
    home.say(&thread.id, "hello").await;
    let items = thread_snapshot(&home.core, &thread.id).2;
    let is_told = items.iter().any(|item| {
        let said = serde_json::to_string(&item.body).unwrap();
        said.contains("aren't there any more")
    });
    assert!(is_told, "{items:?}");
    // The project keeps them: their disk may come back.
    let edited = home
        .edit(&project, vec![picked(&app), picked(&notes)])
        .await;
    assert_eq!(edited.folders, project.folders);
}

#[tokio::test]
async fn a_folder_that_was_taken_out_comes_back_though_its_disk_is_away() {
    let place = Home::new();
    let (site, notes) = (place.repo("site"), place.folder("notes"));
    let project = place.project("Garden", &[&site, &notes]).await;
    let right_in = PickedFolder {
        own_copy: Some(false),
        ..picked(&site)
    };
    let project = place
        .edit(&project, vec![right_in.clone(), picked(&notes)])
        .await;
    let had = project.folders.clone();
    let project = place.edit(&project, vec![picked(&notes)]).await;
    std::fs::rename(&site, format!("{site}-away")).unwrap();
    let look = Request::LookAtFolder { path: site.clone() };
    let Ok(Response::Folders { folders }) = place.core.handle(look).await else {
        panic!("it can be asked");
    };
    assert!(folders.is_empty());
    let project = place.edit(&project, vec![right_in, picked(&notes)]).await;
    assert_eq!(project.folders, had);
    // Somebody who adds it again gets it like any other.
    std::fs::rename(format!("{site}-away"), &site).unwrap();
    let project = place.edit(&project, vec![picked(&notes)]).await;
    let project = place
        .edit(&project, vec![picked(&notes), picked(&site)])
        .await;
    assert!(project.folders[1].own_copy);
    // It is asked for again once Undo is long gone.
    let project = place.edit(&project, vec![picked(&notes)]).await;
    std::fs::rename(&site, format!("{site}-away")).unwrap();
    for out in crate::lock(&place.core.folders_taken_out)
        .get_mut(&project.id)
        .unwrap()
    {
        out.until = std::time::Instant::now();
    }
    let back = Request::EditProject {
        project_id: project.id.clone(),
        name: None,
        folders: Some(vec![project_folder(&had[0]), picked(&notes)]),
        over: None,
        icon: None,
    };
    assert!(place.core.handle(back).await.is_err());
    // One it never had can't be added like that.
    let edit = Request::EditProject {
        project_id: project.id,
        name: None,
        folders: Some(vec![picked("/not/there")]),
        over: None,
        icon: None,
    };
    assert!(place.core.handle(edit).await.is_err());
}

fn project_folder(folder: &WorkFolder) -> PickedFolder {
    PickedFolder {
        path: folder.path.clone(),
        own_copy: Some(folder.own_copy),
    }
}

/// Two windows change the folders at once: the second hears what they are by now, and nothing of the first is lost.
#[tokio::test]
async fn folders_that_were_changed_meanwhile_are_not_written_over() {
    let place = Home::new();
    let [site, notes, more] = ["site", "notes", "more"].map(|name| place.folder(name));
    let project = place.project("Garden", &[&site]).await;
    let adds = |folder: &str, over: &Project| {
        let mut folders: Vec<_> = over.folders.iter().map(project_folder).collect();
        folders.push(picked(folder));
        place.core.handle(Request::EditProject {
            project_id: project.id.clone(),
            name: None,
            folders: Some(folders),
            over: Some(over.folders.clone()),
            icon: None,
        })
    };
    let first = project_in(adds(&notes, &project).await.unwrap());
    let Ok(Response::ProjectChanged { project: now }) = adds(&more, &project).await else {
        panic!("the other window was first");
    };
    assert_eq!(now.folders, first.folders);
    assert_eq!(place.core.project(&project.id).unwrap(), first);
    let both = project_in(adds(&more, &now).await.unwrap());
    let paths: Vec<_> = both.folders.iter().map(|f| &*f.path).collect();
    assert_eq!(paths, [&*site, &*notes, &*more]);
}

/// A folder that is found under another name is still the one the project had.
#[cfg(unix)]
#[tokio::test]
async fn one_folder_by_two_names_keeps_how_threads_work_in_it() {
    let place = Home::new();
    let (site, notes) = (place.repo("site"), place.repo("notes"));
    let link = format!("{notes}-link");
    std::os::unix::fs::symlink(&notes, &link).unwrap();
    let project = place.project("Garden", &[&site, &notes]).await;
    let by_link = PickedFolder {
        own_copy: Some(false),
        ..picked(&link)
    };
    for folders in [
        vec![by_link.clone(), project_folder(&project.folders[1])],
        vec![project_folder(&project.folders[1]), by_link.clone()],
    ] {
        let edited = place.edit(&project, folders).await;
        assert_eq!(edited.folders, project.folders[1..]);
        let all = project.folders.iter().map(project_folder).collect();
        assert_eq!(place.edit(&project, all).await.folders, project.folders);
    }
}

#[tokio::test]
async fn a_folder_says_when_something_in_it_changed() {
    let place = Home::new();
    let at = place.repo("site");
    let look = Request::LookAtFolder { path: at.clone() };
    let Ok(Response::Folders { folders }) = place.core.handle(look).await else {
        panic!("it can be asked");
    };
    assert_eq!((folders[0].path.as_str(), folders[0].is_git), (&*at, true));
    let changed = std::fs::metadata(Path::new(&at).join(".git/index")).unwrap();
    let changed = changed.modified().unwrap();
    let changed = changed.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert!(folders[0].changed_at_ms.unwrap() >= changed.as_millis() as i64);
}

#[tokio::test]
async fn an_archived_project_is_only_read() {
    let home = Home::new();
    let project = home.project("Old", &[]).await;
    let thread = home.thread(&project).await;
    let put = |archived| Request::ArchiveProject {
        project_id: project.id.clone(),
        archived,
    };
    let now = project_in(home.core.handle(put(true)).await.unwrap());
    assert!(now.is_archived);
    let refused = home.send(&thread.id, "hello").await.unwrap_err();
    assert_eq!(refused.message, crate::named_projects::ARCHIVED);
    let new = Request::CreateThread {
        project_id: project.id.clone(),
        harness: fake(),
        title: None,
    };
    assert!(home.core.handle(new).await.is_err());
    assert_eq!(thread_snapshot(&home.core, &thread.id).0.id, thread.id);

    let now = project_in(home.core.handle(put(false)).await.unwrap());
    assert!(!now.is_archived);
    home.say(&thread.id, "hello").await;
}

#[tokio::test]
async fn a_chat_works_in_the_folder_the_person_picks() {
    let home = Home::new();
    let (app, plain) = (home.repo("app"), home.folder("plain"));
    let own = home.chat(None, true).await;
    assert_eq!(own.folder, None);
    assert!(Path::new(&own.cwd).is_dir());

    let there = home.chat(Some(&plain), true).await;
    assert_eq!((&there.cwd, &there.folder), (&plain, &Some(plain.clone())));
    assert_eq!(there.workspace, ThreadWorkspace::Local);
    let files = home.chat(Some(&app), false).await;
    assert_eq!(
        (&files.cwd, &files.workspace),
        (&app, &ThreadWorkspace::Local)
    );

    // It can still be changed before the first message, and no more after.
    let pick = |thread: &Thread, folder: Option<&str>, own_copy| Request::SetChatFolder {
        thread_id: thread.id.clone(),
        folder: folder.map(str::to_owned),
        own_copy,
    };
    let asked = home.core.handle(pick(&there, Some(&app), true)).await;
    let there = thread_in(asked.unwrap());
    assert_eq!(there.workspace, ThreadWorkspace::NewWorktree { base: None });
    let there = home.say(&there.id, "Water the garden").await;
    let ThreadWorkspace::Worktree { path, branch, .. } = &there.workspace else {
        panic!("{:?}", there.workspace)
    };
    assert_eq!(git(Path::new(path), &["branch", "--show-current"]), *branch);
    assert_eq!(there.folder.as_deref(), Some(&*app));
    let late = home
        .core
        .handle(pick(&there, None, false))
        .await
        .unwrap_err();
    assert_eq!(late.code, ErrorCode::Conflict);

    // Its work goes into the folder it is a copy of.
    std::fs::write(Path::new(path).join("water.txt"), "done").unwrap();
    let merge = Request::MergeThread {
        thread_id: there.id.clone(),
        message: None,
    };
    home.core.handle(merge).await.unwrap();
    assert!(Path::new(&app).join("water.txt").exists());
    // The copy goes with the chat, and nothing else.
    home.archive(&there.id, true).await.unwrap();
    assert!(!Path::new(path).exists());
    assert!(Path::new(&app).join("a.txt").exists());

    // Only the chats' folder is the person's to pick.
    let project = home.project("P", &[]).await;
    let thread = home.thread(&project).await;
    let wrong = home.core.handle(pick(&thread, Some(&plain), false)).await;
    assert_eq!(wrong.unwrap_err().code, ErrorCode::BadRequest);
}

#[tokio::test]
async fn aeres_own_folder_is_given_to_nobody() {
    let home = Home::new();
    let private = home.dir.path().join("home/private");
    let inside = private.join("deeper");
    std::fs::create_dir_all(&inside).unwrap();
    let mut ways = vec![private.clone(), inside, home.dir.path().join("nowhere")];
    ways.push(home.dir.path().join("db.sqlite"));
    // Programs that Aere starts, what was sent to be kept secret, and the like.
    let own = home.dir.path().join("home");
    for name in [
        "",
        "agents",
        "agents/codex",
        "run/secrets",
        "bin",
        "chats/a",
    ] {
        std::fs::create_dir_all(own.join(name)).unwrap();
        ways.push(own.join(name));
    }
    #[cfg(unix)]
    {
        let link = home.dir.path().join("link");
        std::os::unix::fs::symlink(&private, &link).unwrap();
        ways.push(link);
    }
    for way in ways {
        let path = way.to_string_lossy().into_owned();
        let new = Request::NewProject {
            name: "x".into(),
            folders: vec![picked(&path)],
            icon: None,
        };
        assert!(home.core.handle(new).await.is_err(), "{path}");
        let chat = Request::CreateChat {
            harness: fake(),
            folder: Some(path.clone()),
            own_copy: false,
        };
        assert!(home.core.handle(chat).await.is_err(), "{path}");
        let look = home.core.handle(Request::LookAtFolder { path }).await;
        assert!(matches!(look, Ok(Response::Folders { folders }) if folders.is_empty()));
    }
    let shown = home.core.with_store(|s| s.projects()).unwrap();
    assert!(shown.iter().all(|p| p.name != "x"));
    // What was made or kept for the person is theirs.
    for name in ["projects/site", "kept/site", "received/pictures"] {
        std::fs::create_dir_all(own.join(name)).unwrap();
        let folder = real(&own.join(name));
        let project = home.project("y", &[&folder]).await;
        assert_eq!(project.folders[0].path, folder);
    }
}

#[tokio::test]
async fn an_icon_is_a_stamp_or_a_small_picture() {
    use base64::Engine as _;
    let home = Home::new();
    let project = home.project("P", &[]).await;
    let set = |icon| Request::EditProject {
        project_id: project.id.clone(),
        name: None,
        folders: None,
        over: None,
        icon: Some(icon),
    };
    let stamp = Stamp {
        shape: StampShape::ALL[5],
        ink: StampInk::ALL[2],
    };
    let now = project_in(
        home.core
            .handle(set(NewIcon::Stamp { stamp }))
            .await
            .unwrap(),
    );
    assert_eq!((now.stamp, now.icon), (stamp, None));

    let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let png = [&b"\x89PNG\r\n\x1a\n"[..], b"rest"].concat();
    let picture = NewIcon::Picture { data: encode(&png) };
    let now = project_in(home.core.handle(set(picture.clone())).await.unwrap());
    let first = now.icon.unwrap();
    assert_eq!(std::fs::read(&first).unwrap(), png);
    let now = project_in(home.core.handle(set(picture)).await.unwrap());
    let second = now.icon.unwrap();
    assert!(!Path::new(&first).exists(), "nobody shows it any more");
    assert_ne!(first, second);

    // Nothing that isn't a picture is kept, whatever it says it is.
    for data in [
        "%%%".into(),
        encode(b"<svg/>"),
        encode(b""),
        "A".repeat(3_000_000),
    ] {
        let refused = home.core.handle(set(NewIcon::Picture { data })).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::BadRequest);
    }
    assert!(Path::new(&second).exists());
    let project_id = project.id.clone();
    (home.core.handle(Request::RemoveProject { project_id }))
        .await
        .unwrap();
    assert!(!Path::new(&second).exists());
}

/// A project of an earlier version is one folder, and works on as it did.
#[tokio::test]
async fn projects_from_before_have_their_one_folder() {
    let mut home = Home::new();
    let repo = home.repo("app");
    let project = home.project("App", &[&repo]).await;
    let mut old = project.clone();
    old.folders = Vec::new();
    old.defaults.worktree = None;
    let put = loft_protocol::Event::ProjectUpdated { project: old };
    home.core.commit(vec![put]).unwrap();
    home.core = Home::start(home.dir.path());
    home.core.recover().unwrap();
    let now = home.core.project(&project.id).unwrap();
    let folder = WorkFolder {
        path: repo.clone(),
        own_copy: false,
        is_git: true,
    };
    assert_eq!(now.folders, [folder]);
    assert_eq!(now.root_path, repo);
    // What the folder says counts, whatever new projects start with.
    home.core.config.write().unwrap().worktrees.mode = "worktree".into();
    let thread = home.thread(&now).await;
    assert_eq!(thread.workspace, ThreadWorkspace::Local);
}

#[test]
fn entries_of_a_workbench_have_plain_names_each_once() {
    let mut used = Default::default();
    let mut name = |folder: &str| crate::workbenches::entry_name(folder, &mut used);
    assert_eq!(name("/a/app"), "app");
    assert_eq!(name("/b/App"), "App-2");
    assert_eq!(name("/c/.config"), "config");
    assert_eq!(name("/c/-rf"), "rf");
    assert_eq!(name("/c/my notes"), "my-notes");
    assert_eq!(name("/c/$(rm)"), "rm");
    assert_eq!(name("/c/..."), "folder");
    assert_eq!(name("/c/\u{65e5}"), "folder-2");
}
