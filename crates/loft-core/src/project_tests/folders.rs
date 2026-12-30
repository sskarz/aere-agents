// Changed for Aere Agents: new here.
//! Folders that the person gives one chat, from their hand to its agent.

use super::given::{ALL, Place, put_folders};
use super::*;
use crate::tests::git;
use loft_harness::{SessionCommand, SessionConfig, SessionEnds, Takes};
use loft_protocol::{
    AddedFolder, ChatFolderChange, DecisionKind, Doomed, ErrorCode, Event, RequestStatus,
    ThreadStatus,
};

mod filters;

/// A folder with one saved version.
pub(super) fn repo(place: &Place, name: &str) -> String {
    let at = place.dir.path().join(name);
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("a.txt"), "one\n").unwrap();
    let run = |args: &[&str]| git(&at, args);
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.name", "t"]);
    run(&["config", "user.email", "t@t"]);
    run(&["add", "."]);
    run(&["commit", "-qm", "init"]);
    // Nobody asked git for the copy, so nothing of the repository's runs.
    let hook = at.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n").unwrap();
    is_a_program(&hook);
    place.path(name)
}

fn is_a_program(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// The same, with a command that sets a copy up.
fn repo_with_setup(place: &Place, name: &str, setup: &str) -> String {
    let site = repo(place, name);
    let config = Path::new(&site).join(".agentloft/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, format!("[worktree]\nsetup = {setup:?}\n")).unwrap();
    site
}

fn add(path: &str) -> ChatFolderChange {
    let path = path.to_owned();
    ChatFolderChange::Add {
        path,
        own_copy: None,
    }
}

fn remove(path: &str) -> ChatFolderChange {
    let path = path.to_owned();
    ChatFolderChange::Remove { path }
}

fn copies(path: &str, own_copy: bool) -> ChatFolderChange {
    let path = path.to_owned();
    ChatFolderChange::Copies { path, own_copy }
}

impl Place {
    async fn change(&self, chat: &ThreadId, change: ChatFolderChange) -> crate::CoreResult<Thread> {
        let change = Request::ChangeChatFolders {
            thread_id: chat.clone(),
            change,
        };
        match self.core.handle(change).await? {
            Response::Thread { thread } => Ok(thread),
            other => panic!("{other:?}"),
        }
    }

    /// The card that is open in the chat.
    async fn card(&self, chat: &ThreadId) -> loft_protocol::RuntimeRequest {
        let waits = |t: &Thread, _: &[_]| t.status == ThreadStatus::WaitingApproval;
        wait_for(&self.core, chat, waits).await;
        let (_, _, _, requests) = thread_snapshot(&self.core, chat);
        let open = |r: &loft_protocol::RuntimeRequest| r.status == RequestStatus::Open;
        requests.into_iter().find(open).unwrap()
    }

    async fn says(&self, card: &loft_protocol::RuntimeRequest, decision: DecisionKind) {
        let respond = Request::RespondRequest {
            thread_id: card.thread_id.clone(),
            request_id: card.id.clone(),
            decision,
            reply: None,
        };
        self.core.handle(respond).await.unwrap();
    }

    async fn plain_chat(&self) -> ThreadId {
        let make = Request::CreateChat {
            harness: HarnessId(HarnessId::FAKE.into()),
            folder: None,
            own_copy: false,
        };
        match self.core.handle(make).await.unwrap() {
            Response::Thread { thread } => thread.id,
            other => panic!("{other:?}"),
        }
    }

    fn now(&self, chat: &ThreadId) -> Thread {
        self.core.load_thread(chat).unwrap()
    }

    async fn until(&self, chat: &ThreadId, is: impl Fn(&Thread) -> bool) -> Thread {
        wait_for(&self.core, chat, |thread, _| is(thread)).await;
        self.now(chat)
    }

    /// The agent started and has the message. (One that is gone before that
    /// has begun no conversation.)
    async fn begins(&mut self, chat: &ThreadId) -> (SessionConfig, SessionEnds) {
        let (cfg, mut ends) = self.starts(chat).await;
        let has_it = async {
            while !matches!(
                ends.commands.recv().await.expect("the agent is there"),
                SessionCommand::StartTurn(_)
            ) {}
        };
        tokio::time::timeout(HUNG, has_it).await.unwrap();
        (cfg, ends)
    }

    /// The agent is done with its turn, and gone. (Its line is closed too:
    /// somebody may still wait for what it says of its plan.)
    async fn leaves(&self, chat: &ThreadId, ends: SessionEnds) {
        ends.emit(HarnessEvent::TurnCompleted {
            status: TurnStatus::Completed,
            error: None,
            usage: None,
        });
        ends.emit(HarnessEvent::Exited {
            code: Some(0),
            stderr_tail: String::new(),
        });
        drop(ends);
        let gone = || !crate::lock(&self.core.agents_folders).contains_key(chat);
        until("the agent is gone", gone).await;
        self.until(chat, |t| t.status == ThreadStatus::Idle).await;
    }

    /// The agent is done with its turn, and still there.
    async fn rests(&self, chat: &ThreadId, ends: &SessionEnds) {
        ends.emit(HarnessEvent::TurnCompleted {
            status: TurnStatus::Completed,
            error: None,
            usage: None,
        });
        self.until(chat, |t| t.status == ThreadStatus::Idle).await;
    }
}

fn names(thread: &Thread) -> Vec<&str> {
    let all = thread.added_folders().map(|f| f.path.as_str());
    all.map(loft_protocol::folder_name).collect()
}

fn folders(cfg: &SessionConfig) -> Vec<String> {
    let all = cfg.given.folders.iter();
    all.map(|f| f.to_string_lossy().into_owned()).collect()
}

/// Whether its agent was told to end. (It ends as the real ones do.)
async fn is_ended(ends: &mut SessionEnds) -> bool {
    let end = async {
        while let Some(command) = ends.commands.recv().await {
            if matches!(command, SessionCommand::Shutdown) {
                break;
            }
        }
    };
    tokio::time::timeout(HUNG, end).await.is_ok()
}

fn is_told_to_end(ends: &mut SessionEnds) -> bool {
    let mut commands = std::iter::from_fn(|| ends.commands.try_recv().ok());
    commands.any(|command| matches!(command, SessionCommand::Shutdown))
}

#[tokio::test]
async fn a_folder_joins_a_chat_once_its_agent_is_free() {
    let mut place = Place::new(ALL).await;
    let more = place.path("more");
    for chat in [place.plain_chat().await, place.thread().await] {
        let (cfg, mut ends) = place.begins(&chat).await;
        assert_eq!(folders(&cfg), [""; 0]);
        ends.emit(HarnessEvent::SessionReady {
            native_session_id: "the same".into(),
            model: None,
            models: Vec::new(),
            slash_commands: Vec::new(),
        });
        place.until(&chat, |t| t.native_session_id.is_some()).await;

        // Its turn runs: nothing ends it, and the person sees that it waits.
        let thread = place.change(&chat, add(&more)).await.unwrap();
        assert!(thread.added[0].waits && !thread.added[0].is_used);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!is_told_to_end(&mut ends), "in the middle of its turn");
        assert_eq!(place.now(&chat).status, ThreadStatus::Running);

        // Then it is in, with the same conversation.
        place.rests(&chat, &ends).await;
        assert!(is_ended(&mut ends).await);
        drop(ends);
        place.until(&chat, |t| !t.added[0].waits).await;
        let (cfg, mut ends) = place.begins(&chat).await;
        assert_eq!(folders(&cfg), [more.as_str()]);
        assert_eq!(cfg.resume.as_deref(), Some("the same"));
        assert!(place.now(&chat).added[0].is_used);
        assert_eq!(place.told(&chat), [""; 0], "nothing is said of it");

        // The same on its way out, and one that comes back stays.
        let thread = place.change(&chat, remove(&more)).await.unwrap();
        assert_eq!(names(&thread), [""; 0]);
        assert!(thread.added[0].waits);
        let thread = place.change(&chat, add(&more)).await.unwrap();
        assert_eq!(names(&thread), ["more"]);
        assert!(!thread.added[0].waits, "the agent has it still");
        place.change(&chat, remove(&more)).await.unwrap();
        assert!(!is_told_to_end(&mut ends));
        place.rests(&chat, &ends).await;
        assert!(is_ended(&mut ends).await);
        // (An agent can go on reading in it for as long as its process lives,
        // whatever it is told: Antigravity 1.6.5 does.)
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(place.now(&chat).added[0].waits, "its process is there");
        drop(ends);
        place.until(&chat, |t| t.added.is_empty()).await;
        let (cfg, ends) = place.begins(&chat).await;
        assert_eq!(folders(&cfg), [""; 0]);
        place.leaves(&chat, ends).await;
    }
}

/// An agent that rests is ended at once: nobody sees anything wait.
#[tokio::test]
async fn a_folder_is_in_at_once_when_the_agent_rests() {
    let mut place = Place::new(ALL).await;
    let chat = place.plain_chat().await;
    let (_, mut ends) = place.begins(&chat).await;
    place.rests(&chat, &ends).await;
    let thread = place.change(&chat, add(&place.path("more"))).await;
    assert!(!thread.unwrap().added[0].waits);
    assert!(is_ended(&mut ends).await);
}

/// What it left running isn't ended for a folder.
#[tokio::test]
async fn work_in_the_background_isnt_cut_off() {
    let mut place = Place::new(ALL).await;
    let chat = place.plain_chat().await;
    let (_, mut ends) = place.begins(&chat).await;
    ends.emit(HarnessEvent::BackgroundTasks(vec!["a server".into()]));
    place.until(&chat, |t| !t.waiting_on.is_empty()).await;
    place.rests(&chat, &ends).await;
    let thread = place.change(&chat, add(&place.path("more"))).await;
    assert!(thread.unwrap().added[0].waits);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!is_told_to_end(&mut ends));
    ends.emit(HarnessEvent::BackgroundTasks(Vec::new()));
    assert!(is_ended(&mut ends).await);
    drop(ends);
    place.until(&chat, |t| !t.added[0].waits).await;

    // Nor for one that is taken out, which is told to be open still.
    let (_, mut ends) = place.begins(&chat).await;
    ends.emit(HarnessEvent::BackgroundTasks(vec!["a server".into()]));
    place.until(&chat, |t| !t.waiting_on.is_empty()).await;
    place.rests(&chat, &ends).await;
    let thread = place.change(&chat, remove(&place.path("more"))).await;
    assert!(thread.unwrap().added[0].waits);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!is_told_to_end(&mut ends));
    ends.emit(HarnessEvent::BackgroundTasks(Vec::new()));
    assert!(is_ended(&mut ends).await);
    drop(ends);
    place.until(&chat, |t| t.added.is_empty()).await;
}

#[tokio::test]
async fn what_an_added_folder_brings_is_asked_about_first() {
    let mut place = Place::new(ALL).await;
    let more = place.path("more");
    std::fs::write(place.dir.path().join("more/a.hook"), "one").unwrap();
    let asked = PathBuf::from(&more).join("a.hook");
    let asked = [asked.to_string_lossy().into_owned()];
    for project in [false, true] {
        for (says, has) in [(DecisionKind::Deny, false), (DecisionKind::AllowOnce, true)] {
            let chat = match project {
                true => place.thread().await,
                false => place.plain_chat().await,
            };
            place.change(&chat, add(&more)).await.unwrap();
            place.send(&chat).await;
            assert_eq!(place.answers(&chat, says).await, asked);
            let (cfg, _ends) = place.started().await;
            assert_eq!(cfg.given.folders.is_empty(), !has);
            let core = place.core.clone();
            let thread = place.now(&chat);
            let pages = tokio::task::spawn_blocking(move || core.page_folders(&thread));
            let pages = pages.await.unwrap();
            assert_eq!(pages.contains(&PathBuf::from(&more)), has);
        }
    }
}

/// Of a folder that is a part of a repository, pages see that part of the
/// copy, and none of it after a no.
#[tokio::test]
async fn pages_see_no_more_of_a_copy_than_the_folder() {
    let mut place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let theme = Path::new(&site).join("theme");
    std::fs::create_dir_all(&theme).unwrap();
    std::fs::write(theme.join("a.hook"), "one").unwrap();
    git(Path::new(&site), &["add", "."]);
    git(Path::new(&site), &["commit", "-qm", "theme"]);
    for (says, has) in [(DecisionKind::Deny, false), (DecisionKind::AllowOnce, true)] {
        let chat = place.plain_chat().await;
        let added = add(&theme.to_string_lossy());
        place.change(&chat, added).await.unwrap();
        place.send(&chat).await;
        place.answers(&chat, says).await;
        let (_, _ends) = place.started().await;
        let thread = place.now(&chat);
        let copy = &thread.added[0].copy.as_ref().unwrap().path;
        // On a Mac the temporary folder is behind a link.
        let copy = loft_config::canonicalize(copy).unwrap();
        let core = place.core.clone();
        let pages = tokio::task::spawn_blocking(move || core.page_folders(&thread));
        let pages = pages.await.unwrap();
        assert!(!pages.contains(&copy), "{pages:?}");
        assert_eq!(pages.contains(&copy.join("theme")), has, "{pages:?}");
    }
}

#[tokio::test]
async fn a_chats_copy_is_its_own_from_the_first_message_to_the_end() {
    let mut place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let chat = place.plain_chat().await;
    let thread = place.change(&chat, add(&site)).await.unwrap();
    // A copy at first, which can still be changed.
    assert!(thread.added[0].is_git && thread.added[0].own_copy);
    assert_eq!(thread.added[0].copy, None);
    let thread = place.change(&chat, copies(&site, false)).await.unwrap();
    assert!(!thread.added[0].own_copy);
    place.change(&chat, copies(&site, true)).await.unwrap();

    let (cfg, ends) = place.begins(&chat).await;
    let copy = place.now(&chat).added[0].copy.clone().unwrap();
    assert_eq!(folders(&cfg), [copy.path.as_str()]);
    assert_ne!(copy.path, site);
    assert_eq!(copy.branch, "agentloft/go");
    let at = PathBuf::from(&copy.path);
    assert!(!at.join("hook-ran").exists());
    assert!(at.file_name().unwrap().to_str().unwrap().contains("site"));
    assert_eq!(std::fs::read_to_string(at.join("a.txt")).unwrap(), "one\n");
    let err = place.change(&chat, copies(&site, false)).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    place.leaves(&chat, ends).await;

    // It goes with the chat into the archive, unless something would be lost.
    std::fs::write(at.join("b.txt"), "new\n").unwrap();
    let archive = |force| Request::ArchiveThread {
        thread_id: chat.clone(),
        force,
    };
    let err = place.core.handle(archive(false)).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    git(&at, &["add", "."]);
    git(&at, &["commit", "-qm", "work"]);
    place.core.handle(archive(false)).await.unwrap();
    assert!(!at.exists());
    let err = place.change(&chat, add(&place.path("more"))).await;
    assert_eq!(err.unwrap_err().code, ErrorCode::Conflict, "it is archived");
    let back = Request::UnarchiveThread {
        thread_id: chat.clone(),
    };
    place.core.handle(back).await.unwrap();
    let (cfg, ends) = place.begins(&chat).await;
    assert_eq!(folders(&cfg), [copy.path.as_str()]);
    assert_eq!(place.now(&chat).added[0].copy.as_ref(), Some(&copy));
    assert_eq!(std::fs::read_to_string(at.join("b.txt")).unwrap(), "new\n");

    // Nobody takes it for a leftover.
    let list = Request::WorktreeLeftovers;
    match place.core.handle(list).await.unwrap() {
        Response::WorktreeLeftovers { leftovers } => {
            assert!(leftovers.is_empty(), "{leftovers:?}");
        }
        other => panic!("{other:?}"),
    }

    // Taken out, it goes, but for what nobody committed.
    std::fs::write(at.join("c.txt"), "loose\n").unwrap();
    place.leaves(&chat, ends).await;
    place.change(&chat, remove(&site)).await.unwrap();
    until("the copy is gone", || !at.exists()).await;
    let kept = loft_config::Paths::new(place.dir.path().join("aere")).kept_dir();
    until("it is kept", || {
        let found = ignore::Walk::new(&kept).flatten();
        found.into_iter().any(|e| e.file_name() == "c.txt")
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(Path::new(&site).join("a.txt")).unwrap(),
        "one\n"
    );
}

#[tokio::test]
async fn a_deleted_chat_takes_its_copies_along() {
    let mut place = Place::with(ALL, |_, options| {
        options.undo_wait = Duration::from_millis(1);
    })
    .await;
    let site = repo(&place, "site");
    let chat = place.thread().await;
    place.change(&chat, add(&site)).await.unwrap();
    let (_, ends) = place.begins(&chat).await;
    place.leaves(&chat, ends).await;
    let copy = place.now(&chat).added[0].copy.clone().unwrap();
    std::fs::write(Path::new(&copy.path).join("b.txt"), "new\n").unwrap();
    let what = Doomed::Thread {
        thread_id: chat.clone(),
    };
    let look = Request::LookAtDelete { what: what.clone() };
    let Response::Takes { takes } = place.core.handle(look).await.unwrap() else {
        panic!("nothing to say");
    };
    let copies = &takes.loses.copies;
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].part.as_deref(), Some("site"));
    assert_eq!((copies[0].files, &copies[0].path), (1, &copy.path));
    let delete = Request::Delete {
        what,
        told: takes.loses,
        keep_copies: false,
    };
    place.core.handle(delete).await.unwrap();
    until("the copy is gone", || !Path::new(&copy.path).exists()).await;
    assert!(Path::new(&site).join("a.txt").exists());
}

/// A fork has the folders too, and what the first chat's copy held.
#[tokio::test]
async fn a_fork_gets_a_copy_of_its_own() {
    let mut place = Place::new(ALL).await;
    let (site, more) = (repo(&place, "site"), place.path("more"));
    let chat = place.plain_chat().await;
    place.change(&chat, add(&site)).await.unwrap();
    place.change(&chat, add(&more)).await.unwrap();
    let (_, ends) = place.begins(&chat).await;
    place.leaves(&chat, ends).await;
    let copy = place.now(&chat).added[0].copy.clone().unwrap();
    std::fs::write(Path::new(&copy.path).join("b.txt"), "loose\n").unwrap();
    let fork = Request::ForkThread {
        thread_id: chat.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    let Response::Forked { thread, .. } = place.core.handle(fork).await.unwrap() else {
        panic!("no fork");
    };
    assert_eq!(names(&thread), ["site", "more"]);
    let (cfg, _ends) = place.begins(&thread.id).await;
    let its = place.now(&thread.id).added[0].copy.clone().unwrap();
    assert_ne!((&its.path, &its.branch), (&copy.path, &copy.branch));
    assert_eq!(its.base, copy.base);
    assert_eq!(folders(&cfg), [its.path.as_str(), more.as_str()]);
    let loose = Path::new(&its.path).join("b.txt");
    assert_eq!(std::fs::read_to_string(loose).unwrap(), "loose\n");
}

#[tokio::test]
async fn a_project_can_get_a_chats_folder() {
    let mut place = Place::new(ALL).await;
    let more = place.path("more");
    let chat = place.thread().await;
    place.change(&chat, add(&more)).await.unwrap();
    let give = ChatFolderChange::ToProject { path: more.clone() };
    let thread = place.change(&chat, give.clone()).await.unwrap();
    assert!(thread.added[0].is_projects);
    let project = place.core.project(&place.project).unwrap();
    let paths: Vec<_> = project.folders.iter().map(|f| &f.path).collect();
    assert_eq!(paths, [&place.path("work"), &more]);
    // Each once.
    let (cfg, _ends) = place.begins(&chat).await;
    assert_eq!(folders(&cfg), [place.path("work"), more.clone()]);
    // A chat outside projects has none to give it to, and nobody gives what
    // the chat doesn't have.
    let plain = place.plain_chat().await;
    place.change(&plain, add(&more)).await.unwrap();
    assert!(place.change(&plain, give).await.is_err());
    let other = place.path("skills");
    let give = ChatFolderChange::ToProject { path: other };
    assert!(place.change(&chat, give).await.is_err());
    assert_eq!(place.core.project(&place.project).unwrap(), project);
}

#[tokio::test]
async fn only_a_folder_the_person_may_pick_joins() {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut place = Place::new(ALL).await;
    let chat = place.plain_chat().await;
    let (more, home) = (place.path("more"), place.path("aere"));
    std::fs::create_dir_all(Path::new(&home).join("private")).unwrap();
    for no in ["/", &home, &format!("{home}/private"), "/not/there"] {
        assert!(place.change(&chat, add(no)).await.is_err(), "{no}");
    }
    assert!(place.now(&chat).added.is_empty());
    // Twice is once, and what the thread works in anyway isn't added.
    place.change(&chat, add(&more)).await.unwrap();
    let thread = place.change(&chat, add(&format!("{more}/."))).await;
    assert_eq!(names(&thread.unwrap()), ["more"]);
    let thread = place.thread().await;
    let same = place.change(&thread, add(&place.path("work"))).await;
    assert!(same.unwrap().added.is_empty());
    // An archived project takes none.
    let put = Request::ArchiveProject {
        project_id: place.project.clone(),
        archived: true,
    };
    place.core.handle(put).await.unwrap();
    assert!(place.change(&thread, add(&more)).await.is_err());

    // One that leads elsewhere by now isn't given.
    std::fs::remove_dir_all(&more).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&home, &more).unwrap();
        let (cfg, _ends) = place.begins(&chat).await;
        assert_eq!(folders(&cfg), [""; 0]);
        let told = place.told(&chat);
        assert!(told[0].contains("leads somewhere else"), "{told:?}");
    }
}

/// An agent that was started for a question alone hasn't got the copy yet.
#[tokio::test]
async fn a_copy_is_made_for_a_message_not_for_a_question() {
    let mut place = Place::new(ALL).await;
    let (site, more) = (repo(&place, "site"), place.path("more"));
    let chat = place.plain_chat().await;
    place.change(&chat, add(&site)).await.unwrap();
    place.change(&chat, add(&more)).await.unwrap();
    let ask = Request::AgentInfo {
        thread_id: chat.clone(),
        kind: loft_protocol::AgentInfoKind::Context,
    };
    let core = place.core.clone();
    let asks = tokio::spawn(async move { core.handle(ask).await });
    let (cfg, ends) = place.started().await;
    assert_eq!(folders(&cfg), [""; 0]);
    // Nor any other new one: it was never open to an agent if it goes again.
    let thread = place.now(&chat);
    assert!(thread.added.iter().all(|f| f.copy.is_none() && !f.is_used));
    let mut ends = ends;
    let leaves = async {
        assert!(is_ended(&mut ends).await);
        drop(ends);
    };
    tokio::join!(place.send(&chat), leaves);
    let (cfg, _new) = place.started().await;
    assert_eq!(cfg.given.folders.len(), 2);
    assert!(place.now(&chat).added.iter().all(|f| f.is_used));
    asks.abort();
}

#[tokio::test]
async fn an_agent_that_cant_have_more_folders_says_so_when_one_comes() {
    let takes = Takes {
        folders: false,
        ..ALL
    };
    let mut place = Place::new(takes).await;
    let chat = place.plain_chat().await;
    let (_, ends) = place.begins(&chat).await;
    ends.emit(HarnessEvent::SessionReady {
        native_session_id: "the same".into(),
        model: None,
        models: Vec::new(),
        slash_commands: Vec::new(),
    });
    place.until(&chat, |t| t.native_session_id.is_some()).await;
    place.leaves(&chat, ends).await;
    place.change(&chat, add(&place.path("more"))).await.unwrap();
    for _ in 0..2 {
        let (_, ends) = place.begins(&chat).await;
        let told = place.told(&chat);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("more folders than the one"), "{told:?}");
        place.leaves(&chat, ends).await;
    }
}

/// Each folder's setup is its own: asked about once, run in the copy, and
/// nothing to the yes that the chat's own folder has.
#[tokio::test]
async fn a_folders_setup_runs_in_its_copy_after_a_yes() {
    let mut place = Place::new(ALL).await;
    // (The last line is a comment.)
    let site = repo_with_setup(&place, "site", "echo a > made # so");
    let mails = repo_with_setup(&place, "mails", "echo b > made");
    let first = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: Some(mails.clone()),
        own_copy: true,
    };
    let Response::Thread { thread } = place.core.handle(first.clone()).await.unwrap() else {
        panic!("no chat");
    };
    let chat = thread.id;
    place.change(&chat, add(&site)).await.unwrap();
    place.send(&chat).await;
    for (command, folder) in [("echo b > made", None), ("echo a > made # so", Some(&site))] {
        let card = place.card(&chat).await;
        assert_eq!(card.detail["input"]["command"], command);
        let why = card.detail["decision_reason"].as_str().unwrap();
        assert_eq!(folder.is_none(), why.starts_with("This project's"));
        assert!(folder.is_none_or(|folder| why.contains(folder.as_str())));
        place.says(&card, DecisionKind::AllowOnce).await;
    }
    let (_, _ends) = place.started().await;
    let thread = place.until(&chat, |t| t.added[0].setup.is_none()).await;
    let copy = thread.added[0].copy.clone().unwrap();
    // (Its agent starts beside it, and gets its message after it.)
    let is_made = |at: &str, says: &str| {
        let made = std::fs::read_to_string(Path::new(at).join("made"));
        made.is_ok_and(|made| made == says)
    };
    assert!(is_made(&thread.cwd, "b\n") && is_made(&copy.path, "a\n"));

    // Neither is asked about again, in another chat.
    let Response::Thread { thread } = place.core.handle(first).await.unwrap() else {
        panic!("no chat");
    };
    place.change(&thread.id, add(&site)).await.unwrap();
    let (cfg, _more) = place.begins(&thread.id).await;
    until("it is set up", || is_made(&folders(&cfg)[0], "a\n")).await;
}

/// Stopped at its setup and taken out, it is asked about no more.
#[tokio::test]
async fn a_folder_that_went_wants_nothing_run() {
    let mut place = Place::new(ALL).await;
    let site = repo_with_setup(&place, "site", "echo a > made");
    let chat = place.plain_chat().await;
    place.change(&chat, add(&site)).await.unwrap();
    place.send(&chat).await;
    let card = place.card(&chat).await;
    let (_, mut ends) = place.started().await;
    place.says(&card, DecisionKind::DenyAndStop).await;
    place.until(&chat, |t| t.status == ThreadStatus::Idle).await;
    assert!(place.now(&chat).added[0].setup.is_some());
    place.change(&chat, remove(&site)).await.unwrap();
    assert!(is_ended(&mut ends).await);
    drop(ends);
    let (cfg, _ends) = place.begins(&chat).await;
    assert_eq!(folders(&cfg), [""; 0]);
    let (_, _, _, requests) = thread_snapshot(&place.core, &chat);
    assert!(requests.iter().all(|r| r.status != RequestStatus::Open));
}

/// A message makes the chat's own copy while the person adds a folder.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_added_while_the_chats_place_is_made_stays() {
    let place = Place::new(ALL).await;
    let (site, more) = (repo(&place, "site"), place.path("more"));
    let (began, goes) = (
        place.dir.path().join("began"),
        place.dir.path().join("goes"),
    );
    // (A filter that may run holds git up.)
    let waits = format!(
        "touch '{}'; while [ ! -e '{}' ]; do sleep 0.02; done; cat",
        began.display(),
        goes.display()
    );
    let at = Path::new(&site);
    std::fs::write(at.join(".gitattributes"), "a.txt filter=waits\n").unwrap();
    git(at, &["add", "."]);
    git(at, &["commit", "-qm", "attributes"]);
    git(at, &["config", "filter.waits.smudge", &waits]);
    let _lets = loft_git::programs(at).unwrap()[0].let_run();
    let make = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: Some(site.clone()),
        own_copy: true,
    };
    let Response::Thread { thread } = place.core.handle(make).await.unwrap() else {
        panic!("no chat");
    };
    let chat = thread.id;
    let adds = async {
        until("git makes the copy", || began.exists()).await;
        let mut change = Box::pin(place.change(&chat, add(&more)));
        // (It may wait for that, but not be lost.)
        let early = tokio::time::timeout(Duration::from_millis(200), &mut change).await;
        std::fs::write(&goes, "").unwrap();
        match early {
            Ok(done) => done,
            Err(_) => change.await,
        }
    };
    let ((), added) = tokio::join!(place.send(&chat), adds);
    added.unwrap();
    let thread = place.now(&chat);
    assert_eq!(names(&thread), ["more"]);
    assert!(thread.workspace.branch().is_some() && thread.cwd != site);
}

/// Without its copy the chat goes on without the folder, which is said once.
/// Worked in directly instead, it joins as any other.
#[tokio::test]
async fn a_folder_that_cant_be_copied_can_be_used_as_it_is() {
    let mut place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let chat = place.plain_chat().await;
    place.change(&chat, add(&site)).await.unwrap();
    // (No branch can be made there.)
    let refs = Path::new(&site).join(".git/refs/heads/agentloft");
    std::fs::write(&refs, "not a folder").unwrap();
    for _ in 0..2 {
        let (cfg, ends) = place.begins(&chat).await;
        assert_eq!(folders(&cfg), [""; 0]);
        let told = place.told(&chat);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("site couldn't be copied") && !told[0].contains('\n'));
        place.leaves(&chat, ends).await;
    }
    let (_, mut ends) = place.begins(&chat).await;
    let thread = place.change(&chat, copies(&site, false)).await.unwrap();
    assert!(thread.added[0].waits, "the agent that runs hasn't got it");
    place.rests(&chat, &ends).await;
    assert!(is_ended(&mut ends).await);
    drop(ends);
    let (cfg, _ends) = place.begins(&chat).await;
    assert_eq!(folders(&cfg), [site.as_str()]);
}

/// A project gets the folder that the person picked, not what an agent put in
/// its place since.
#[cfg(unix)]
#[tokio::test]
async fn a_project_isnt_given_what_stands_in_the_folders_place() {
    let place = Place::new(ALL).await;
    let (more, other) = (place.path("more"), place.path("skills"));
    let chat = place.thread().await;
    place.change(&chat, add(&more)).await.unwrap();
    let before = place.core.project(&place.project).unwrap();
    std::fs::rename(&more, format!("{more} before")).unwrap();
    std::os::unix::fs::symlink(&other, &more).unwrap();
    let give = ChatFolderChange::ToProject { path: more };
    assert!(place.change(&chat, give).await.is_err());
    assert_eq!(place.core.project(&place.project).unwrap(), before);
    assert!(!place.now(&chat).added[0].is_projects);
}

/// An engine that was ended while one waited: no agent runs any more that
/// doesn't know of it, or has one still that was taken out.
#[tokio::test]
async fn nothing_waits_for_an_agent_that_ended_with_the_engine() {
    let place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let chat = place.plain_chat().await;
    let copy = place.path("copy of site");
    let folder = |path: &str, leaves| AddedFolder {
        path: path.into(),
        waits: true,
        leaves,
        ..AddedFolder::default()
    };
    let mut thread = place.now(&chat);
    let mut gone = folder(&site, true);
    let run = |args: &[&str]| git(Path::new(&site), args);
    run(&["worktree", "add", "-q", "-b", "agentloft/go", &copy]);
    (gone.own_copy, gone.is_git) = (true, true);
    gone.copy = Some(loft_protocol::AddedCopy {
        path: copy.clone(),
        repo: site.clone(),
        branch: "agentloft/go".into(),
        base: "main".into(),
    });
    thread.added = vec![folder(&place.path("more"), false), gone];
    (place.core.commit(vec![Event::ThreadUpdated { thread }])).unwrap();
    place.core.recover().unwrap();
    assert!(place.now(&chat).added.iter().all(|f| !f.waits));
    place.core.let_go_of_folders();
    let thread = place.until(&chat, |t| t.added.len() == 1).await;
    assert_eq!(names(&thread), ["more"]);
    until("its copy is gone", || !Path::new(&copy).exists()).await;
}

/// From what was saved, not from what is in the folder that holds them all:
/// its agent can write there.
#[tokio::test]
async fn an_agent_is_told_all_its_folders_again_after_a_restart() {
    let mut place = Place::new(ALL).await;
    repo(&place, "app");
    std::fs::create_dir(place.dir.path().join("own")).unwrap();
    put_folders(&place, &[("work", false), ("app", true), ("more", false)]).await;
    let chat = place.thread().await;
    let own = place.path("own");
    place.change(&chat, add(&own)).await.unwrap();
    let (before, ends) = place.begins(&chat).await;
    let all = [place.path("work"), place.path("more"), own];
    assert_eq!(folders(&before), all);
    place.leaves(&chat, ends).await;
    place.core.stop_thread_actor(&chat).await.unwrap();
    let link = before.cwd.join("more");
    assert!(link.symlink_metadata().unwrap().is_symlink());
    // (Windows has two kinds of them.)
    let gone = std::fs::remove_file(&link).or_else(|_| std::fs::remove_dir(&link));
    gone.unwrap();
    std::fs::create_dir(before.cwd.join("other")).unwrap();

    place.again(ALL);
    let (after, _ends) = place.begins(&chat).await;
    assert_eq!(after.cwd, before.cwd);
    assert_eq!(folders(&after), all);
}

/// The words that are kept on the disk and go to the apps.
#[test]
fn an_added_folder_is_kept_as_it_is_written() {
    let folder = AddedFolder {
        path: "/more".into(),
        ..AddedFolder::default()
    };
    let text = serde_json::to_value(&folder).unwrap();
    assert_eq!(text, json!({ "path": "/more", "is_git": false }));
    let back: AddedFolder = serde_json::from_value(json!({ "path": "/more" })).unwrap();
    assert_eq!(back, folder);
}

/// Which of `of`'s are kept in the repository `site`.
fn refs(site: &str, of: &ThreadId) -> String {
    let its = format!("{}/{of}", loft_git::REF_PREFIX);
    let said = std::process::Command::new("git")
        .current_dir(site)
        .args(["for-each-ref", "--format=%(refname)", &its])
        .output();
    String::from_utf8(said.unwrap().stdout).unwrap()
}

impl Place {
    async fn forks(&self, chat: &ThreadId) -> ThreadId {
        let fork = Request::ForkThread {
            thread_id: chat.clone(),
            harness: None,
            share_workspace: true,
            at_turn: None,
        };
        match self.core.handle(fork).await.unwrap() {
            Response::Forked { thread, .. } => thread.id,
            other => panic!("{other:?}"),
        }
    }

    /// A chat with a copy of `site` in which `b.txt` isn't committed.
    async fn with_loose_work(&mut self, site: &str) -> (ThreadId, PathBuf) {
        let chat = self.plain_chat().await;
        self.change(&chat, add(site)).await.unwrap();
        let (_, ends) = self.begins(&chat).await;
        self.leaves(&chat, ends).await;
        let copy = self.now(&chat).added[0].copy.clone().unwrap();
        let copy = PathBuf::from(copy.path);
        std::fs::write(copy.join("b.txt"), "loose\n").unwrap();
        (chat, copy)
    }

    /// Its agent starts with that file in its copy.
    async fn has_loose_work(&mut self, chat: &ThreadId) {
        let (cfg, ends) = self.begins(chat).await;
        let loose = Path::new(&folders(&cfg)[0]).join("b.txt");
        assert_eq!(std::fs::read_to_string(loose).unwrap(), "loose\n");
        self.leaves(chat, ends).await;
    }
}

/// From a phone: what nobody committed in the first chat's copy is in the
/// next one's, and doesn't keep the first one open.
#[tokio::test]
async fn a_chat_is_handed_on_with_loose_work_in_a_folders_copy() {
    let mut place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let (chat, copy) = place.with_loose_work(&site).await;
    let next = place.forks(&chat).await;
    place.core.device_went_on(&chat, &next).await.unwrap();
    assert_eq!(place.now(&chat).status, ThreadStatus::Archived);
    assert_eq!(place.core.now_in(&chat).unwrap().unwrap().id, next);
    assert!(!copy.exists());
    let kept = loft_config::Paths::new(place.dir.path().join("aere")).kept_dir();
    let mut found = ignore::Walk::new(&kept).flatten();
    assert!(found.any(|e| e.file_name() == "b.txt"));
    place.has_loose_work(&next).await;

    // Taken up again, it has a copy, though its branch is with what was kept.
    let back = Request::UnarchiveThread {
        thread_id: chat.clone(),
    };
    place.core.handle(back).await.unwrap();
    let (cfg, ends) = place.begins(&chat).await;
    let copy = copy.to_string_lossy().into_owned();
    assert_eq!(folders(&cfg), [copy.as_str()]);
    assert!(Path::new(&copy).join("a.txt").exists());
    place.leaves(&chat, ends).await;
}

/// The first chat's agent took the folder away in its copy. Its fork works
/// without it, never in the person's own.
#[tokio::test]
async fn a_fork_never_gets_the_folder_in_place_of_a_copy() {
    let mut place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let theme = Path::new(&site).join("theme");
    std::fs::create_dir_all(&theme).unwrap();
    std::fs::write(theme.join("a.txt"), "one").unwrap();
    git(Path::new(&site), &["add", "."]);
    git(Path::new(&site), &["commit", "-qm", "theme"]);
    let (chat, copy) = place.with_loose_work(&theme.to_string_lossy()).await;
    std::fs::remove_dir_all(copy.join("theme")).unwrap();
    let fork = place.forks(&chat).await;
    let (cfg, ends) = place.begins(&fork).await;
    assert_eq!(folders(&cfg), [""; 0]);
    assert!(place.now(&fork).added[0].own_copy);
    let told = place.told(&fork);
    assert!(told[0].starts_with("theme couldn't be copied"), "{told:?}");
    place.leaves(&fork, ends).await;
}

/// A copy would be without the folder: it is worked in as it is, and that is
/// said.
#[tokio::test]
async fn a_folder_that_a_copy_wouldnt_have_is_used_as_it_is() {
    let mut place = Place::new(ALL).await;
    let site = repo(&place, "site");
    let at = Path::new(&site);
    std::fs::write(at.join(".gitignore"), "out\n").unwrap();
    git(at, &["add", "."]);
    git(at, &["commit", "-qm", "ignore"]);
    git(at, &["checkout", "-qb", "other"]);
    for name in ["out", "new", "theme"] {
        std::fs::create_dir_all(at.join(name)).unwrap();
        std::fs::write(at.join(name).join("a.txt"), "one\n").unwrap();
    }
    git(at, &["add", "theme"]);
    git(at, &["commit", "-qm", "theme"]);
    for name in ["out", "new", "theme"] {
        let folder = at.join(name).to_string_lossy().into_owned();
        let chat = place.plain_chat().await;
        place.change(&chat, add(&folder)).await.unwrap();
        let (cfg, ends) = place.begins(&chat).await;
        assert_eq!(folders(&cfg), [folder.as_str()]);
        let its = &place.now(&chat).added[0];
        assert!(its.is_used && !its.own_copy && its.copy.is_none());
        let told = place.told(&chat);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with(&format!("{name} isn't in the version")));
        place.leaves(&chat, ends).await;
    }
}

/// What a fork's copy is to start from stays in the person's repository only
/// as long as somebody may still make that copy.
#[tokio::test]
async fn nothing_of_a_fork_that_never_began_stays_in_the_repository() {
    let mut place = Place::with(ALL, |_, options| {
        options.undo_wait = Duration::from_millis(1);
    })
    .await;
    let site = repo(&place, "site");
    let (chat, _) = place.with_loose_work(&site).await;

    // The folder is taken out of it.
    let fork = place.forks(&chat).await;
    assert!(!refs(&site, &fork).is_empty());
    place.change(&fork, remove(&site)).await.unwrap();
    until("nothing is kept", || refs(&site, &fork).is_empty()).await;

    // It is deleted. What was forked from it has its own.
    let fork = place.forks(&chat).await;
    let next = place.forks(&fork).await;
    let delete = Request::DeleteThread {
        thread_id: fork.clone(),
    };
    place.core.handle(delete).await.unwrap();
    until("nothing is kept", || refs(&site, &fork).is_empty()).await;
    assert!(!refs(&site, &next).is_empty());

    // It begins: its branch has it now.
    place.has_loose_work(&next).await;
    assert_eq!(refs(&site, &next), "");
}
