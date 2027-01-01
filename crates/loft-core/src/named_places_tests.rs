// Added for Aere Agents.
//! Where a project's threads and the chats work when something is in the way: folders that changed, went or belong to Aere, git that can't
//! tell, projects from before and those that are put away. And whose files the person's yes is for.

use crate::named_projects_tests::{Home, fake, picked, project_in, real, thread_in};
use crate::tests::{git, thread_snapshot, wait_for};
use loft_protocol::{
    Event, HarnessId, Project, Request, Response, Thread, ThreadStatus, ThreadWorkspace,
    WorkbenchPart,
};
use std::path::{Path, PathBuf};

/// `folder` has a setup command and a check.
fn configure(folder: &str, check: &str) {
    let at = Path::new(folder).join(".aere-agents");
    std::fs::create_dir_all(&at).unwrap();
    let text = format!("[[verify]]\nname = 'Test'\ncommand = '{check}'\n");
    std::fs::write(at.join("config.toml"), text).unwrap();
}

/// The commands of the checks that the person has to allow first, or `None` when they ran, each fine.
async fn asked_first(home: &Home, thread: &Thread) -> Option<Vec<String>> {
    let run = Request::RunVerify {
        thread_id: thread.id.clone(),
        check: None,
    };
    match home.core.handle(run).await.unwrap() {
        Response::VerifyAsk { checks } => Some(checks.into_iter().map(|c| c.command).collect()),
        Response::VerifyResults { results } => {
            assert!(results.iter().all(|r| r.passed), "{results:?}");
            None
        }
        other => panic!("{other:?}"),
    }
}

async fn allow(home: &Home, thread: &Thread, commands: Vec<String>) {
    let allow = Request::AllowCommands {
        project_id: thread.project_id.clone(),
        thread_id: Some(thread.id.clone()),
        commands,
    };
    home.core.handle(allow).await.unwrap();
}

async fn put_away(home: &Home, project: &Project, archived: bool) {
    let put = Request::ArchiveProject {
        project_id: project.id.clone(),
        archived,
    };
    home.core.handle(put).await.unwrap();
}

#[tokio::test]
async fn a_yes_to_one_folders_files_is_none_to_anothers() {
    let home = Home::new();
    let (one, two) = (home.repo("one"), home.repo("two"));
    configure(&one, "echo ok");
    configure(&two, "echo ok");
    let project = home.project("P", &[&one]).await;
    let first = home.thread(&project).await;
    let ask = asked_first(&home, &first).await.unwrap();
    assert_eq!(ask, ["echo ok"]);
    allow(&home, &first, ask).await;
    let brought = [loft_harness::Brought {
        file: ".mcp.json".into(),
        name: "db".into(),
        what: "db".into(),
        whole: Some("db".into()),
        is_cut: false,
    }];
    let core = &home.core;
    let on = core.works_on(&first);
    core.approve_setup(&on, "make");
    core.approve_files(&on, &fake(), &brought);

    // For a copy of that folder it counts, and for every thread in it.
    let first = home.say(&first.id, "hello").await;
    assert!(matches!(first.workspace, ThreadWorkspace::Worktree { .. }));
    let again = home.thread(&project).await;
    for thread in [&first, &again] {
        let on = core.works_on(thread);
        assert!(core.setup_approved(&on, "make"));
        assert!(core.files_approved(&on, &fake(), &brought));
        assert!(!core.files_approved(&on, &HarnessId::claude(), &brought));
    }
    assert_eq!(asked_first(&home, &again).await, None);

    // The same words in the folder that the project has now are another's.
    let project = home.edit(&project, vec![picked(&two)]).await;
    let other = home.thread(&project).await;
    let both = home.edit(&project, vec![picked(&one), picked(&two)]).await;
    let both = home.thread(&both).await;
    let both = home.say(&both.id, "hello").await;
    let chat = home.chat(Some(&two), false).await;
    for thread in [&other, &both, &chat] {
        let on = core.works_on(thread);
        assert!(!core.setup_approved(&on, "make"));
        assert!(!core.files_approved(&on, &fake(), &brought));
        assert!(asked_first(&home, thread).await.is_some());
    }

    // The one from before still has its yes.
    assert_eq!(asked_first(&home, &first).await, None);

    // Nobody answers for a thread of another project.
    let elsewhere = home.project("Q", &[&two]).await;
    let wrong = Request::AllowCommands {
        project_id: elsewhere.id,
        thread_id: Some(first.id),
        commands: vec!["echo ok".into()],
    };
    assert!(home.core.handle(wrong).await.is_err());
}

#[tokio::test]
async fn the_checks_of_several_folders_each_run_in_theirs() {
    let home = Home::new();
    let (app, site) = (home.repo("app"), home.repo("site"));
    for folder in [&app, &site] {
        configure(folder, "echo ok>ran.txt");
        git(Path::new(folder), &["add", "."]);
        git(Path::new(folder), &["commit", "-qm", "checks"]);
    }
    let project = home.project("All", &[&app, &site]).await;
    let thread = home.thread(&project).await;
    let thread = home.say(&thread.id, "Tidy the shed").await;
    let ask = asked_first(&home, &thread).await.unwrap();
    assert_eq!(ask.len(), 2);
    assert_ne!(ask[0], ask[1], "it says where");
    let ran = |name: &str| Path::new(&thread.cwd).join(name).join("ran.txt").exists();
    allow(&home, &thread, ask[..1].to_vec()).await;
    assert_eq!(asked_first(&home, &thread).await.unwrap(), ask[1..]);
    assert!(!ran("app") && !ran("site"), "none before all are allowed");
    allow(&home, &thread, ask).await;
    assert_eq!(asked_first(&home, &thread).await, None);
    assert!(ran("app") && ran("site"));
}

#[tokio::test]
async fn a_folder_that_git_cant_read_is_never_worked_in_instead_of_a_copy() {
    let home = Home::new();
    let repo = home.repo("app");
    let project = home.project("P", &[&repo]).await;
    let dot_git = Path::new(&repo).join(".git");
    let aside = Path::new(&repo).join("git-aside");
    std::fs::rename(&dot_git, &aside).unwrap();
    std::fs::write(&dot_git, "this is no git file").unwrap();
    let copy = ThreadWorkspace::NewWorktree { base: None };
    for thread in [
        home.thread(&project).await,
        home.chat(Some(&repo), true).await,
    ] {
        assert_eq!(thread.workspace, copy);
        assert!(home.send(&thread.id, "hello").await.is_err());
        let (now, turns, _, _) = thread_snapshot(&home.core, &thread.id);
        assert_eq!((now.workspace, turns.len()), (copy.clone(), 0));
    }
    let both = home
        .edit(&project, vec![picked(&repo), picked(&home.folder("notes"))])
        .await;
    let bench = home.thread(&both).await;
    assert!(home.send(&bench.id, "hello").await.is_err());
    let worktrees = home.dir.path().join("home/worktrees/p");
    // (What was taken away has a hidden name until all of it is deleted, which takes its time.)
    let is_left = |entry: &std::fs::DirEntry| !entry.file_name().to_string_lossy().starts_with('.');
    let left =
        std::fs::read_dir(worktrees).map_or(0, |entries| entries.flatten().filter(is_left).count());
    assert_eq!(left, 0, "nothing half made stays");

    // It can again: the same thread goes on.
    std::fs::remove_file(&dot_git).unwrap();
    std::fs::rename(&aside, &dot_git).unwrap();
    let now = home.say(&bench.id, "hello").await;
    assert!(matches!(now.workspace, ThreadWorkspace::Workbench { .. }));
}

#[tokio::test]
async fn a_folder_without_versions_is_worked_in_and_the_person_is_told() {
    let home = Home::new();
    let empty = home.folder("empty");
    git(Path::new(&empty), &["init", "-q", "-b", "main"]);
    let project = home.project("P", &[&empty]).await;
    let thread = home.thread(&project).await;
    assert_eq!(thread.workspace, ThreadWorkspace::Local);
    home.say(&thread.id, "hello").await;
    let items = thread_snapshot(&home.core, &thread.id).2;
    let said = serde_json::to_string(&items).unwrap();
    assert!(said.contains("has no saved versions yet"), "{said}");
}

#[tokio::test]
async fn aeres_own_things_and_a_whole_disk_are_no_folders_to_work_in() {
    let home = Home::new();
    let own = home.dir.path().join("home");
    let chat = home.chat(None, false).await;
    let mut ways = vec![
        own.clone(),
        own.join("chats"),
        chat.cwd.into(),
        own.join("scratch"),
        own.join("worktrees"),
    ];
    for way in &ways {
        std::fs::create_dir_all(way).unwrap();
    }
    ways.extend(own.ancestors().last().map(Path::to_owned));
    for way in &ways {
        let path = way.to_string_lossy().into_owned();
        let look = home
            .core
            .handle(Request::LookAtFolder { path: path.clone() });
        assert!(
            matches!(look.await, Ok(Response::Folders { folders }) if folders.is_empty()),
            "{path}"
        );
        let add = Request::AddProject {
            path: path.clone(),
            name: None,
        };
        // (The folder of all chats is what they are kept under.)
        if *way != own.join("chats") {
            assert!(home.core.handle(add).await.is_err(), "{path}");
        }
        let new = Request::CreateChat {
            harness: fake(),
            folder: Some(path.clone()),
            own_copy: false,
        };
        assert!(home.core.handle(new).await.is_err(), "{path}");
    }
    // What the person has Aere clone or make is theirs.
    let theirs = own.join("projects/site");
    std::fs::create_dir_all(&theirs).unwrap();
    home.project("Site", &[&real(&theirs)]).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_the_place_of_a_picked_folder_isnt_followed() {
    let home = Home::new();
    let (app, notes) = (home.repo("app"), home.folder("notes"));
    let project = home.project("All", &[&app, &notes]).await;
    let begun = home.thread(&project).await;
    let private = home.dir.path().join("home/private");
    std::fs::remove_dir_all(&notes).unwrap();
    std::os::unix::fs::symlink(&private, &notes).unwrap();
    let begun = home.say(&begun.id, "Tidy the shed").await;
    let ThreadWorkspace::Workbench { path, parts } = &begun.workspace else {
        panic!("{:?}", begun.workspace)
    };
    assert_eq!(parts.len(), 1);
    assert!(!Path::new(path).join("notes").exists());
    let items = thread_snapshot(&home.core, &begun.id).2;
    let said = serde_json::to_string(&items).unwrap();
    assert!(said.contains("notes isn't there any more"), "{said}");
    let next = home.thread(&project).await;
    assert_eq!(next.folder.as_deref(), Some(&*app));
}

/// Threads from before projects had folders keep the one they are of when the project gets others, or none.
#[tokio::test]
async fn threads_from_before_keep_their_folder() {
    let mut home = Home::new();
    let (repo, other) = (home.repo("app"), home.repo("other"));
    let project = home.project("App", &[&repo]).await;
    let copy = home.thread(&project).await;
    let copy = home.say(&copy.id, "Tidy the shed").await;
    let ThreadWorkspace::Worktree { path, branch, .. } = copy.workspace.clone() else {
        panic!("{:?}", copy.workspace)
    };
    let mut events = Vec::new();
    let mut old = project.clone();
    old.folders = Vec::new();
    old.defaults.worktree = None;
    events.push(Event::ProjectUpdated { project: old });
    let mut thread = copy.clone();
    thread.folder = None;
    events.push(Event::ThreadUpdated { thread });
    home.core.commit(events).unwrap();
    home.core = Home::start(home.dir.path());
    home.core.recover().unwrap();
    assert_eq!(home.now(&copy.id).folder.as_deref(), Some(&*repo));

    for folders in [vec![picked(&other)], vec![]] {
        let project = home.core.project(&project.id).unwrap();
        home.edit(&project, folders).await;
        home.archive(&copy.id, false).await.unwrap();
        assert!(!Path::new(&path).exists());
        let trees = git(Path::new(&repo), &["worktree", "list"]);
        assert_eq!(trees.lines().count(), 1, "{trees}");
        let back = Request::UnarchiveThread {
            thread_id: copy.id.clone(),
        };
        let back = thread_in(home.core.handle(back).await.unwrap());
        assert_eq!(back.cwd, path);
        assert_eq!(git(Path::new(&path), &["branch", "--show-current"]), branch);
    }
    // Whoever deletes it is told of what nobody committed there.
    let new = Path::new(&path).join("new.txt");
    std::fs::write(&new, "").unwrap();
    let project_id = project.id.clone();
    let what = loft_protocol::Doomed::Project { project_id };
    let look = home.core.handle(Request::LookAtDelete { what });
    let Ok(Response::Takes { takes }) = look.await else {
        panic!("it can be asked")
    };
    assert_eq!(takes.loses.copies.len(), 1);
    std::fs::remove_file(new).unwrap();
    let remove = Request::RemoveProject {
        project_id: project.id.clone(),
    };
    home.core.handle(remove).await.unwrap();
    assert!(!Path::new(&path).exists());
    let trees = git(Path::new(&repo), &["worktree", "list"]);
    assert_eq!(trees.lines().count(), 1, "{trees}");
}

#[tokio::test]
async fn nothing_begins_in_a_project_that_is_put_away() {
    let home = Home::new();
    let project = home.project("Old", &[]).await;
    let (thread, gone) = (home.thread(&project).await, home.thread(&project).await);
    home.say(&thread.id, "hello").await;
    home.archive(&gone.id, false).await.unwrap();
    // One message is worked on, for as long as its question is open, and the next one waits for it.
    home.send(&thread.id, "approve").await.unwrap();
    let is_asked =
        |t: &Thread, _: &[loft_protocol::Turn]| t.status == ThreadStatus::WaitingApproval;
    wait_for(&home.core, &thread.id, is_asked).await;
    let thread_id = thread.id.clone();
    let in_line = Request::Enqueue {
        thread_id: thread_id.clone(),
        text: "and then".into(),
        attachments: vec![],
        answers: None,
        reply: None,
    };
    home.core.handle(in_line).await.unwrap();
    put_away(&home, &project, true).await;
    let requests = home.core.with_store(|s| s.requests(&thread.id)).unwrap();
    let answer = Request::RespondRequest {
        thread_id: thread_id.clone(),
        request_id: requests[0].id.clone(),
        decision: loft_protocol::DecisionKind::AllowOnce,
        reply: None,
    };
    home.core.handle(answer).await.unwrap();
    let at_rest = |t: &Thread, turns: &[loft_protocol::Turn]| {
        t.status == ThreadStatus::Idle && turns.iter().all(|t| t.status.is_terminal())
    };
    wait_for(&home.core, &thread.id, at_rest).await;
    let queue = || home.core.with_store(|s| s.queue(&thread.id)).unwrap();
    assert_eq!(queue().len(), 1, "it stays in line");

    let one = queue().remove(0).id;
    let turn_id = thread_snapshot(&home.core, &thread.id).1[0].id.clone();
    let refused = [
        Request::SendMessage {
            thread_id: thread_id.clone(),
            text: "hello".into(),
            attachments: vec![],
        },
        Request::Enqueue {
            thread_id: thread_id.clone(),
            text: "hello".into(),
            attachments: vec![],
            answers: None,
            reply: None,
        },
        Request::SendQueued {
            thread_id: thread_id.clone(),
            id: one,
        },
        Request::SendQueueNow {
            thread_id: thread_id.clone(),
            first: None,
        },
        Request::RetryTurn {
            thread_id: thread_id.clone(),
            turn_id,
        },
        Request::ForkThread {
            thread_id: thread_id.clone(),
            harness: None,
            share_workspace: false,
            at_turn: None,
        },
        Request::UnarchiveThread {
            thread_id: gone.id.clone(),
        },
        Request::CreateThread {
            project_id: project.id.clone(),
            harness: fake(),
            title: None,
        },
    ];
    for request in refused {
        let what = format!("{request:?}");
        let answer = home.core.handle(request).await.unwrap_err();
        assert_eq!(answer.message, crate::named_projects::ARCHIVED, "{what}");
    }
    // Whoever sends it.
    let message = crate::Outgoing::typed("hello".into(), Vec::new());
    let sent = home
        .core
        .send_in(&thread.id, message, crate::Way::Scheduled);
    assert!(sent.await.is_err());
    assert_eq!(home.now(&gone.id).status, ThreadStatus::Archived);
    assert_eq!(thread_snapshot(&home.core, &thread.id).1.len(), 2);

    put_away(&home, &project, false).await;
    home.say(&thread.id, "hello").await;
}

#[tokio::test]
async fn the_folder_of_a_project_that_is_put_away_gets_a_new_one() {
    let home = Home::new();
    let repo = home.repo("app");
    let add = || Request::AddProject {
        path: repo.clone(),
        name: None,
    };
    let old = project_in(home.core.handle(add()).await.unwrap());
    let same = project_in(home.core.handle(add()).await.unwrap());
    assert_eq!(same.id, old.id);
    put_away(&home, &old, true).await;
    let new = project_in(home.core.handle(add()).await.unwrap());
    assert_ne!(new.id, old.id);
    assert!(!new.is_archived);
}

#[tokio::test]
async fn a_project_has_so_many_folders_and_a_name_that_can_be_read() {
    let home = Home::new();
    let folders: Vec<String> = (0..=loft_protocol::MAX_PROJECT_FOLDERS)
        .map(|n| home.folder(&format!("f{n}")))
        .collect();
    let new = |name: &str, count: usize| Request::NewProject {
        name: name.into(),
        folders: folders[..count].iter().map(|f| picked(f)).collect(),
        icon: None,
    };
    let most = loft_protocol::MAX_PROJECT_FOLDERS;
    assert!(home.core.handle(new("x", most + 1)).await.is_err());
    let full = project_in(home.core.handle(new("x", most)).await.unwrap());
    assert_eq!(full.folders.len(), most);
    for (said, name) in [
        ("a\u{202e}b\u{200b}", "ab"),
        (" \u{202e}\n", "Untitled project"),
        ("", "Untitled project"),
    ] {
        let project = project_in(home.core.handle(new(said, 0)).await.unwrap());
        assert_eq!(project.name, name);
    }
}

#[tokio::test]
async fn what_lay_beside_a_projects_folders_is_told_about_in_a_fork() {
    let home = Home::new();
    let project = home
        .project("All", &[&home.repo("app"), &home.folder("notes")])
        .await;
    let thread = home.thread(&project).await;
    let thread = home.say(&thread.id, "Tidy the shed").await;
    std::fs::write(Path::new(&thread.cwd).join("plan.md"), "x").unwrap();
    let fork = Request::ForkThread {
        thread_id: thread.id.clone(),
        harness: None,
        share_workspace: false,
        at_turn: None,
    };
    let Response::Forked { thread: fork, .. } = home.core.handle(fork).await.unwrap() else {
        panic!("no fork")
    };
    assert!(!Path::new(&fork.cwd).join("plan.md").exists());
    home.say(&fork.id, "hello").await;
    let items = thread_snapshot(&home.core, &fork.id).2;
    let said = serde_json::to_string(&items).unwrap();
    assert!(said.contains("stayed in the first chat's folder"), "{said}");
}

/// An agent that has something done every night gets a copy where the person wants copies, whatever it asked for.
#[tokio::test]
async fn an_agents_automation_isnt_put_into_the_persons_folder() {
    let home = Home::new();
    let project = home.project("P", &[&home.repo("app")]).await;
    let asks = home.thread(&project).await;
    let mode = Request::SetPermissionMode {
        thread_id: asks.id.clone(),
        mode: Some(loft_protocol::PermissionMode::FullAccess),
        id: None,
        agent: None,
    };
    home.core.handle(mode).await.unwrap();
    for (from, is_apart) in [(Some(asks.id.clone()), true), (None, false)] {
        let spec = loft_protocol::AutomationSpec {
            name: "Nightly".into(),
            prompt: "hello".into(),
            project_id: project.id.clone(),
            schedule: loft_protocol::Schedule::Once {
                at_ms: loft_store::now_ms() + 3_600_000,
            },
            enabled: true,
            harness: Some(fake()),
            model: None,
            effort: None,
            permission_mode: Some(loft_protocol::PermissionMode::ReadOnly),
            worktree: false,
            reuse_thread: false,
        };
        let saved = home.core.save_automation(None, spec, from).unwrap();
        let Response::Automation { automation } = saved else {
            panic!("{saved:?}")
        };
        let run = Request::RunAutomation { id: automation.id };
        let ran = thread_in(home.core.handle(run).await.unwrap());
        assert_eq!(ran.workspace.is_apart(), is_apart, "{:?}", ran.workspace);
    }
}

fn parts_of(thread: &Thread) -> (PathBuf, Vec<WorkbenchPart>) {
    match &thread.workspace {
        ThreadWorkspace::Workbench { path, parts } => (PathBuf::from(path), parts.clone()),
        other => panic!("{other:?}"),
    }
}

/// What threads are at work on is never offered as something that was left behind.
#[tokio::test]
async fn the_copies_of_a_thread_are_no_leftovers() {
    let home = Home::new();
    let app = home.repo("app");
    let folders = [app.as_str(), &home.repo("site")];
    let project = home.project("All", &folders).await;
    let thread = home.thread(&project).await;
    let thread = home.say(&thread.id, "Tidy the shed").await;
    let mine: Vec<String> = (parts_of(&thread).1.into_iter())
        .filter_map(|part| Some(part.copy?.branch))
        .collect();
    assert_eq!(mine.len(), 2);
    let prefix = mine[0].split('/').next().unwrap().to_owned();
    let old = format!("{prefix}/old");
    git(Path::new(&app), &["branch", &old, "main"]);
    let answer = home.core.handle(Request::WorktreeLeftovers).await;
    let Response::WorktreeLeftovers { leftovers } = answer.unwrap() else {
        panic!("no list")
    };
    let named: Vec<_> = leftovers.iter().filter_map(|l| l.branch.clone()).collect();
    assert_eq!(named, [old]);
}

/// A thread's files are those of its project's folders, also where its place only links to them. Any other link leads nowhere.
#[cfg(unix)]
#[tokio::test]
async fn files_are_read_through_the_links_of_a_workbench_only() {
    let home = Home::new();
    let folders = [home.repo("app"), home.folder("notes")];
    let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
    let project = home.project("All", &folders).await;
    let thread = home.thread(&project).await;
    let thread = home.say(&thread.id, "Tidy the shed").await;
    let (bench, _) = parts_of(&thread);
    let other = home.folder("other");
    for at in [bench.join("way-out"), bench.join("notes/way-out")] {
        std::os::unix::fs::symlink(&other, at).unwrap();
    }
    let reads = async |path: &str| {
        let read = Request::ReadFile {
            root: loft_protocol::FsRoot::Thread(thread.id.clone()),
            rel_path: path.into(),
            offset: 0,
        };
        home.core.handle(read).await.is_ok()
    };
    for path in ["app/a.txt", "notes/a.txt"] {
        assert!(reads(path).await, "{path}");
    }
    for path in ["way-out/a.txt", "notes/way-out/a.txt", "../a.txt"] {
        assert!(!reads(path).await, "{path}");
    }
}

/// A thread that is brought back after its branch went, as it does once its work is merged, begins anew from where it started.
#[tokio::test]
async fn a_workbench_whose_branch_is_gone_gets_a_new_one() {
    let home = Home::new();
    let app = home.repo("app");
    let project = home.project("All", &[&app, &home.folder("notes")]).await;
    let thread = home.thread(&project).await;
    let thread = home.say(&thread.id, "Tidy the shed").await;
    let before = parts_of(&thread).1[0].copy.clone().unwrap();
    home.archive(&thread.id, true).await.unwrap();
    let there = git(Path::new(&app), &["branch", "--list", &before.branch]);
    if !there.is_empty() {
        git(Path::new(&app), &["branch", "-D", &before.branch]);
    }
    let thread_id = thread.id.clone();
    let back = home.core.handle(Request::UnarchiveThread { thread_id });
    let back = thread_in(back.await.unwrap());
    let (bench, parts) = parts_of(&back);
    let copy = parts[0].copy.clone().unwrap();
    let now = git(&bench.join("app"), &["branch", "--show-current"]);
    assert_eq!((now, copy.base), (copy.branch, before.base));
    assert!(bench.join("app/a.txt").exists());
    assert_eq!(
        real(&bench.join("notes")),
        real(Path::new(&parts[1].folder))
    );
}

#[test]
fn work_that_is_nowhere_else_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let bench = dir.path();
    let link = WorkbenchPart {
        name: "notes".into(),
        folder: "/somewhere/notes".into(),
        copy: None,
    };
    let holds = || crate::workbenches::holds_work(bench, std::slice::from_ref(&link));
    assert!(!holds());
    // An agent's settings are nobody's work, what else it wrote beside them is.
    std::fs::create_dir(bench.join(".claude")).unwrap();
    std::fs::write(bench.join(".claude/settings.json"), "{}").unwrap();
    assert!(!holds());
    std::fs::write(bench.join(".claude/plan.md"), "x").unwrap();
    assert!(holds());
    std::fs::remove_file(bench.join(".claude/plan.md")).unwrap();
    // A folder stands where the link was: an agent replaced it.
    std::fs::create_dir(bench.join("notes")).unwrap();
    assert!(holds());
}

/// What the app and other agents have to say doesn't wake one either.
#[tokio::test]
async fn an_archived_project_is_told_nothing_until_it_is_back() {
    let home = Home::new();
    let project = home.project("Old", &[]).await;
    let thread = home.thread(&project).await;
    home.say(&thread.id, "hello").await;
    let news = async || {
        let message = crate::Outgoing {
            text: "a thread is done".into(),
            from: Some(loft_protocol::MessageFrom::Updates {
                folds_answer: false,
            }),
            ..Default::default()
        };
        let told = home
            .core
            .thread_call(&thread.id, |reply| crate::thread::ThreadCmd::Deliver {
                message,
                room: crate::thread::Room::Now,
                step: None,
                reply,
            });
        told.await
    };
    put_away(&home, &project, true).await;
    let refused = news().await.unwrap_err();
    assert_eq!(refused.message, crate::named_projects::ARCHIVED);
    assert_eq!(thread_snapshot(&home.core, &thread.id).1.len(), 1);
    put_away(&home, &project, false).await;
    news().await.unwrap();
}

/// An agent that may write beside the folder can't lead the next one elsewhere.
#[cfg(unix)]
#[tokio::test]
async fn a_chat_isnt_led_out_of_the_folder_that_was_picked() {
    let home = Home::new();
    for own_copy in [false, true] {
        let name = format!("app-{own_copy}");
        let folder = home.repo(&name);
        let chat = home.chat(Some(&folder), own_copy).await;
        let secret = home.repo(&format!("secret-{own_copy}"));
        let aside = format!("{folder}-aside");
        std::fs::rename(&folder, &aside).unwrap();
        std::os::unix::fs::symlink(&secret, &folder).unwrap();
        let refused = home.send(&chat.id, "hello").await.unwrap_err();
        let why = format!("{name} isn't where it was. Put it back at {folder} to carry on here.");
        assert_eq!(refused.message, why);
        // It is put back.
        std::fs::remove_file(&folder).unwrap();
        std::fs::rename(&aside, &folder).unwrap();
        home.say(&chat.id, "hello").await;
    }
}

#[tokio::test]
async fn an_action_runs_in_the_folder_it_is_from() {
    let home = Home::new();
    let (one, two) = (home.folder("one"), home.folder("two"));
    for (folder, command) in [(&one, "echo 1"), (&two, "echo 2")] {
        let at = Path::new(folder).join(".aere-agents");
        std::fs::create_dir_all(&at).unwrap();
        let text = format!("[[actions]]\nname = 'Dev'\ncommand = '{command}'\n");
        std::fs::write(at.join("config.toml"), text).unwrap();
    }
    let project = home.project("P", &[&one, &two]).await;
    let thread = home.thread(&project).await;
    let actions = async || {
        let ask = Request::ProjectActions {
            project_id: project.id.clone(),
            thread_id: Some(thread.id.clone()),
        };
        match home.core.handle(ask).await.unwrap() {
            Response::Actions { actions } => actions,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(actions().await, []);
    home.say(&thread.id, "hello").await;
    let all = actions().await;
    let names: Vec<_> = all.iter().map(|a| (&*a.name, a.allowed)).collect();
    assert_eq!(names, [("one: Dev", false), ("two: Dev", false)]);
    let (command, folder) = (&*all[1].command, all[1].folder.as_deref());
    assert_eq!((command, folder), ("echo 2", Some("two")));
    let yes = loft_protocol::ProjectAction::allowed_as(command, folder);
    allow(&home, &thread, vec![yes]).await;
    let allowed: Vec<_> = actions().await.iter().map(|a| a.allowed).collect();
    assert_eq!(allowed, [false, true]);
    // Its terminal stands in that folder, and in no other than those.
    let root = loft_protocol::FsRoot::Thread(thread.id.clone());
    let bench = home.core.root_dir(&root).unwrap();
    let entry = |name| home.core.entry_dir(&root, name);
    assert_eq!(entry("two").unwrap(), bench.join("two"));
    assert!(entry("..").is_err() && entry("three").is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn a_coordinator_isnt_led_elsewhere_nor_is_a_fork() {
    let home = Home::new();
    let app = home.repo("app");
    let project = home.project("P", &[&app]).await;
    let lead = crate::project_tests::coordinator(&home.core, &project.id).await;
    let chat = home.chat(Some(&app), false).await;
    for thread in [&lead, &chat] {
        assert!(home.core.check_place(thread).is_ok());
    }
    home.say(&chat.id, "hello").await;
    let secret = home.repo("secret");
    std::fs::rename(&app, format!("{app}-aside")).unwrap();
    std::os::unix::fs::symlink(&secret, &app).unwrap();
    assert!(home.core.check_place(&lead).is_err());
    let fork = Request::ForkThread {
        thread_id: chat.id.clone(),
        harness: None,
        share_workspace: false,
        at_turn: None,
    };
    assert!(home.core.handle(fork).await.is_err());
    // Without a folder it is Aere's own place, however that is written.
    let bare = home.project("Bare", &[]).await;
    let lead = crate::project_tests::coordinator(&home.core, &bare.id).await;
    assert!(home.core.check_place(&lead).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_asked_for_at_once_gets_one_project() {
    let home = Home::new();
    let folder = home.folder("shed");
    let ask = |_| {
        let (core, path) = (home.core.clone(), folder.clone());
        tokio::spawn(async move {
            let add = Request::AddProject { path, name: None };
            let chat = Request::CreateChat {
                harness: fake(),
                folder: None,
                own_copy: false,
            };
            core.handle(chat).await.unwrap();
            project_in(core.handle(add).await.unwrap()).id
        })
    };
    let mut ids = Vec::new();
    for asked in (0..12).map(ask).collect::<Vec<_>>() {
        ids.push(asked.await.unwrap());
    }
    ids.dedup();
    assert_eq!(ids.len(), 1);
    // That one, and the one all chats are in.
    let all = home.core.with_store(|s| s.projects()).unwrap();
    assert_eq!(all.len(), 2, "{all:?}");
}

/// The words that wait for the folder are kept as the chat's draft at the same time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_typed_while_a_chat_moves_is_kept() {
    let home = Home::new();
    let folders = [home.folder("one"), home.folder("two")];
    let chat = home.chat(None, false).await;
    for n in 0..40 {
        let (folder, text) = (&folders[n % 2], format!("words {n}"));
        let moves = Request::SetChatFolder {
            thread_id: chat.id.clone(),
            folder: Some(folder.clone()),
            own_copy: false,
        };
        let types = Request::SetDraft {
            thread_id: chat.id.clone(),
            text: text.clone(),
        };
        let (moving, typing) = (home.core.clone(), home.core.clone());
        let moving = tokio::spawn(async move { moving.handle(moves).await });
        let typing = tokio::spawn(async move { typing.handle(types).await });
        moving.await.unwrap().unwrap();
        typing.await.unwrap().unwrap();
        let now = home.now(&chat.id);
        assert_eq!(now.folder.as_ref(), Some(folder));
        assert_eq!(&now.cwd, folder);
        assert_eq!(now.draft, Some(text));
    }
}

/// Another window sends while this one asks for a copy: the message was let through for the folder before.
#[tokio::test]
async fn a_message_on_its_way_never_begins_beside_the_copy_that_was_asked_for() {
    let home = Home::new();
    let folder = home.repo("one");
    let chat = home.chat(Some(&folder), false).await;
    let copy = Request::SetChatFolder {
        thread_id: chat.id.clone(),
        folder: Some(folder),
        own_copy: true,
    };
    home.core.handle(copy).await.unwrap();
    let sent = (home.core).thread_call(&chat.id, |reply| crate::ThreadCmd::SendMessage {
        message: crate::thread::Outgoing {
            text: "hello".into(),
            ..Default::default()
        },
        by_person: true,
        reply,
    });
    let err = sent.await.unwrap_err();
    assert!(err.message.contains("Send it once more"), "{err:?}");
    assert!(thread_snapshot(&home.core, &chat.id).1.is_empty());
    let there = home.say(&chat.id, "hello").await;
    assert!(matches!(there.workspace, ThreadWorkspace::Worktree { .. }));
}
