// Added for Aere Agents.
//! What is deleted is out of sight at once, comes back as it was, and is gone
//! for good after that, whatever happens to the daemon meanwhile.

use super::*;
use crate::tests::{git, thread_snapshot, wait_for};
use crate::{BusMsg, CoreOptions};
use loft_harness::fake::FakeHarness;
use loft_harness::{Capabilities, Harness, SessionConfig, SessionHandle};
use loft_protocol::{Request, Snapshot, Topic};
use loft_store::Store;

/// Longer than any test waits.
const FOREVER: Duration = Duration::from_secs(3600);
const HUNG: Duration = Duration::from_secs(60);

// MARK: What becomes of a worktree

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // (As git says it: `/private/var` on a Mac.)
        make_repo(&dir.path().join("repo"));
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        loft_config::canonicalize(self.dir.path())
            .unwrap()
            .join("repo")
    }

    /// A thread's copy, with these files nobody committed.
    fn copy(&self, name: &str, files: &[&str]) -> PathBuf {
        let copy = self.root().with_file_name(name);
        let path = copy.to_string_lossy().into_owned();
        let branch = format!("aere/{name}-{}", DeletionId::new());
        git(
            &self.root(),
            &["worktree", "add", "-q", "-B", &branch, &path],
        );
        for file in files {
            std::fs::write(copy.join(file), "mine").unwrap();
        }
        copy
    }

    fn kept(&self) -> PathBuf {
        self.root().with_file_name("kept")
    }

    /// What the person is told of it.
    fn told(&self, copy: &Path) -> Option<String> {
        Some(mark(&Contents::of(&self.root(), copy)))
    }

    fn settle(&self, copy: &Path, keep: bool, told: Option<String>) -> Option<Kept> {
        let copy = OwnCopy {
            repo: self.root(),
            dir: copy.to_owned(),
            branch: String::new(),
            base: String::new(),
            part: None,
            called: None,
        };
        settle(&copy, &self.kept(), keep, told)
    }
}

fn make_repo(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "t"]);
    git(root, &["config", "user.email", "t@t"]);
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    std::fs::write(root.join(".gitignore"), ".env\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init"]);
}

#[test]
fn a_copy_with_nothing_of_its_own_goes() {
    let repo = Repo::new();
    let copy = repo.copy("copy", &[]);
    assert_eq!(repo.settle(&copy, true, None), None);
    assert!(!copy.exists() && !repo.kept().exists());
    let list = git(&repo.root(), &["worktree", "list"]);
    assert_eq!(list.lines().count(), 1, "{list}");
    // Once more, as after a daemon that ended in the middle of it.
    assert_eq!(repo.settle(&copy, true, None), None);
}

#[test]
fn a_copy_that_the_person_keeps_is_moved_and_works() {
    let repo = Repo::new();
    let copy = repo.copy("copy", &["new.txt"]);
    assert_eq!(repo.settle(&copy, true, repo.told(&copy)), None);
    let place = repo.kept().join("copy");
    assert!(!copy.exists());
    assert_eq!(git(&place, &["status", "--porcelain"]), "?? new.txt");
    // One of the same name stands beside it.
    let again = repo.copy("copy", &["other.txt"]);
    assert_eq!(repo.settle(&again, true, repo.told(&again)), None);
    assert!(place.join("new.txt").exists());
    assert!(repo.kept().join("copy-2/other.txt").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(repo.kept()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}

#[test]
fn only_what_the_person_was_shown_is_removed() {
    let repo = Repo::new();
    let copy = repo.copy("shown", &["new.txt"]);
    assert_eq!(repo.settle(&copy, false, repo.told(&copy)), None);
    assert!(!copy.exists() && !repo.kept().exists());

    // It changed since.
    let copy = repo.copy("changed", &["new.txt"]);
    let was = repo.told(&copy);
    std::fs::write(copy.join("later.txt"), "more").unwrap();
    let kept = repo.settle(&copy, false, was).unwrap();
    assert_eq!(kept.because, "changed after you were asked");
    assert!(!kept.is_problem);
    assert_eq!(kept.path, repo.kept().join("changed"));
    assert!(kept.path.join("later.txt").exists());

    // Nobody said a word of it.
    let copy = repo.copy("untold", &["new.txt"]);
    let kept = repo.settle(&copy, false, None).unwrap();
    assert_eq!(kept.because, UNCOMMITTED);
    assert!(kept.path.join("new.txt").exists());

    // More than files is in it.
    let copy = repo.copy("odd", &["new.txt"]);
    git(&copy, &["checkout", "-q", "--detach"]);
    let kept = repo.settle(&copy, false, repo.told(&copy)).unwrap();
    assert!(kept.path.join("new.txt").exists(), "{kept:?}");
}

#[test]
fn a_folder_that_isnt_the_projects_worktree_is_left_alone() {
    let repo = Repo::new();
    let folder = repo.root().with_file_name("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a"), "").unwrap();
    let kept = repo.settle(&folder, false, None).unwrap();
    assert_eq!(kept.path, folder);
    assert!(kept.is_problem && folder.join("a").exists());
    let other = Repo::new();
    let copy = other.copy("copy", &[]);
    assert!(repo.settle(&copy, false, None).unwrap().is_problem);
    assert!(copy.exists());
    // Nor what a link leads to.
    #[cfg(unix)]
    {
        let link = repo.root().with_file_name("link");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        assert!(repo.settle(&link, false, None).is_some());
        assert!(folder.join("a").exists() && link.symlink_metadata().is_ok());
        // Not even if that is a copy, but another thread's.
        let others = repo.copy("others", &["new.txt"]);
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&others, &link).unwrap();
        for keep in [true, false] {
            assert!(repo.settle(&link, keep, None).unwrap().is_problem);
        }
        let list = git(&repo.root(), &["worktree", "list"]);
        assert!(
            list.contains("/others ") && !list.contains("/link "),
            "{list}"
        );
        assert!(others.join("new.txt").exists());
    }
}

#[test]
fn a_kept_folder_has_a_name_every_system_takes() {
    let day = "2026-12-14";
    assert_eq!(kept_folder("Aere Site", day), "Aere Site-2026-12-14");
    assert_eq!(kept_folder("../a/b\\c:\n", day), "-a-b-c---2026-12-14");
    assert_eq!(kept_folder(" .. ", day), "Project-2026-12-14");
    assert!(kept_folder(&"ä".repeat(300), day).len() < 255);
}

#[test]
fn the_first_problem_is_said_and_the_rest_counted() {
    let kept = |path: &str, is_problem| Kept {
        path: path.into(),
        what: THREADS,
        because: "couldn't be moved".into(),
        is_problem,
    };
    let mut copies = Copies {
        root: PathBuf::new(),
        folder: String::new(),
        keep: true,
        told: HashMap::new(),
        files: FilesTold::default(),
        kept: Vec::new(),
    };
    assert_eq!(copies.notice(), None);
    copies.kept = vec![kept("a", false), kept("b", true)];
    let said = "A thread's copy couldn't be moved, so it's kept in b. 1 more is kept too.";
    assert_eq!(copies.notice(), Some((said.to_owned(), true)));
}

// MARK: The engine

/// How an agent takes it to be asked to delete its own copies of chats.
#[derive(Clone, Copy, Default, PartialEq)]
enum Takes {
    #[default]
    Deletes,
    Cant,
    DoesntStart,
    Refuses,
}

#[derive(Default)]
struct Told {
    takes: Takes,
    /// The chats it was asked to delete.
    asked: Vec<String>,
    /// So many it deletes before it stops answering.
    most: Option<usize>,
    /// It doesn't get past this one.
    stuck_at: Option<String>,
    deleted: Vec<String>,
    /// The chats it was started to go on from in a new one.
    forked: Vec<String>,
}

/// The fake agent, with own copies of its chats.
struct Agent(Arc<Mutex<Told>>);

impl Harness for Agent {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::FAKE.into())
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_fork: true,
            ..FakeHarness.capabilities()
        }
    }
    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        lock(&self.0).forked.extend(cfg.fork_from.clone());
        FakeHarness.open_session(cfg)
    }
    fn keeps_chats(&self) -> bool {
        lock(&self.0).takes == Takes::Cant
    }
    fn delete_chats(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        ids: &[String],
    ) -> anyhow::Result<Option<Vec<anyhow::Result<()>>>> {
        let mut told = lock(&self.0);
        told.asked.extend_from_slice(ids);
        match told.takes {
            Takes::Deletes => {
                let stops = |id: &&String| told.stuck_at.as_ref() != Some(id);
                let most = told.most.unwrap_or(usize::MAX);
                let done: Vec<_> = (ids.iter().take_while(stops).take(most).cloned()).collect();
                told.deleted.extend_from_slice(&done);
                Ok(Some(done.iter().map(|_| Ok(())).collect()))
            }
            Takes::Cant => Ok(None),
            Takes::DoesntStart => anyhow::bail!("no such program"),
            Takes::Refuses => Ok(Some(vec![Err(anyhow::anyhow!("no\nway"))])),
        }
    }
}

/// A computer. Its disk outlives a daemon.
struct Machine {
    dir: tempfile::TempDir,
    told: Arc<Mutex<Told>>,
    window: Mutex<Option<WindowListens>>,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        make_repo(&dir.path().join("work"));
        Self {
            dir,
            told: Arc::default(),
            window: Mutex::default(),
        }
    }

    fn takes(&self, takes: Takes) {
        lock(&self.told).takes = takes;
    }

    fn asked(&self) -> Vec<String> {
        lock(&self.told).asked.clone()
    }

    fn kept(&self) -> PathBuf {
        self.dir.path().join("home/kept")
    }

    /// The daemon, with a window of the person's.
    fn start(&self, undo_wait: Duration) -> Arc<Core> {
        let core = self.start_alone(undo_wait);
        *lock(&self.window) = Some(core.window_listens());
        core
    }

    fn close_window(&self) {
        lock(&self.window).take();
    }

    /// The daemon as `loftd` starts it.
    fn start_alone(&self, undo_wait: Duration) -> Arc<Core> {
        let home = self.dir.path().join("home");
        let paths = loft_config::Paths::new(&home);
        paths.ensure_dirs().unwrap();
        let core = Core::new(
            Store::open(&self.dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(Agent(self.told.clone()))],
            CoreOptions {
                paths: Some(paths),
                flush_interval: Duration::from_millis(5),
                stop_wait: Duration::from_millis(100),
                worktrees_dir: home.join("worktrees"),
                attachments_dir: home.join("attachments"),
                secrets_dir: home.join("secrets"),
                chats_dir: home.join("chats"),
                undo_wait,
                ..Default::default()
            },
        );
        core.recover().unwrap();
        core
    }

    /// A folder of the person's, with git or without.
    fn folder(&self, name: &str, has_git: bool) -> String {
        let at = self.dir.path().join(name);
        if has_git {
            make_repo(&at);
        } else {
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("a.txt"), "one\n").unwrap();
        }
        let at = loft_config::canonicalize(&at).unwrap();
        at.to_string_lossy().into_owned()
    }

    /// Everything that was kept, by its path in there.
    fn all_kept(&self) -> Vec<String> {
        let days = std::fs::read_dir(self.kept()).into_iter().flatten();
        let mut kept: Vec<_> = days
            .flat_map(|day| std::fs::read_dir(day.unwrap().path()).unwrap())
            .map(|one| one.unwrap().file_name().into_string().unwrap())
            .collect();
        kept.sort();
        kept
    }

    fn kept_at(&self, name: &str) -> PathBuf {
        let mut days = std::fs::read_dir(self.kept()).unwrap();
        days.next().unwrap().unwrap().path().join(name)
    }

    async fn project(&self, core: &Arc<Core>) -> ProjectId {
        let path = self.dir.path().join("work").to_string_lossy().into_owned();
        let add = Request::AddProject { path, name: None };
        match core.handle(add).await.unwrap() {
            Response::Project { project } => project.id,
            other => panic!("{other:?}"),
        }
    }

    /// A chat in which `text` was answered (or is being).
    async fn chat(&self, core: &Arc<Core>, project: &ProjectId, text: &str) -> ThreadId {
        let create = Request::CreateThread {
            project_id: project.clone(),
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        };
        let Response::Thread { thread } = core.handle(create).await.unwrap() else {
            panic!("no chat")
        };
        write(core, &thread.id, text).await;
        thread.id
    }

    /// One that works in a copy of its own, with `file` in it.
    async fn in_copy(&self, core: &Arc<Core>, project: &ProjectId, file: &str) -> ThreadId {
        let id = self.chat(core, project, "").await;
        let set = Request::SetThreadWorkspace {
            thread_id: id.clone(),
            worktree: true,
            base: None,
        };
        core.handle(set).await.unwrap();
        write(core, &id, "hello").await;
        if !file.is_empty() {
            std::fs::write(copy_of(core, &id).join(file), "mine").unwrap();
        }
        id
    }
}

/// A fork of `chat` that works in the same folder.
async fn fork(core: &Arc<Core>, chat: &ThreadId) -> Thread {
    let fork = Request::ForkThread {
        thread_id: chat.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    match core.handle(fork).await.unwrap() {
        Response::Forked { thread, .. } => thread,
        other => panic!("{other:?}"),
    }
}

/// A chat outside projects, with a folder of its own.
async fn own_chat(core: &Arc<Core>) -> Thread {
    let new = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: None,
        own_copy: false,
    };
    let Response::Thread { thread } = core.handle(new).await.unwrap() else {
        panic!("no chat")
    };
    write(core, &thread.id, "hello").await;
    core.load_thread(&thread.id).unwrap()
}

async fn write(core: &Arc<Core>, chat: &ThreadId, text: &str) {
    if text.is_empty() {
        return;
    }
    let send = Request::SendMessage {
        thread_id: chat.clone(),
        text: text.into(),
        attachments: vec![],
    };
    core.handle(send).await.unwrap();
    let is_slow = text.contains("approve");
    wait_for(core, chat, |thread, turns| {
        turns.last().is_some_and(|t| t.status.is_terminal())
            || is_slow && thread.status != ThreadStatus::Idle
    })
    .await;
}

fn copy_of(core: &Core, id: &ThreadId) -> PathBuf {
    match &core.load_thread(id).unwrap().workspace {
        ThreadWorkspace::Worktree { path, .. } => path.into(),
        other => panic!("{other:?}"),
    }
}

fn chat(id: &ThreadId) -> Doomed {
    Doomed::Thread {
        thread_id: id.clone(),
    }
}

async fn look_at(core: &Arc<Core>, what: &Doomed) -> loft_protocol::Takes {
    let look = Request::LookAtDelete { what: what.clone() };
    match core.handle(look).await.unwrap() {
        Response::Takes { takes } => takes,
        other => panic!("{other:?}"),
    }
}

async fn delete(core: &Arc<Core>, what: Doomed, keep_copies: bool) -> Deletion {
    let told = look_at(core, &what).await.loses;
    let delete = Request::Delete {
        what,
        told,
        keep_copies,
    };
    match core.handle(delete).await.unwrap() {
        Response::Deletion { deletion } => deletion,
        other => panic!("{other:?}"),
    }
}

async fn undo(core: &Arc<Core>, deletion: &Deletion) -> CoreResult<Response> {
    let id = deletion.id.clone();
    core.handle(Request::UndoDelete { id }).await
}

/// Nothing it still does is written down.
fn kill(core: Arc<Core>) {
    lock(&core.store).life.ends_after(0);
}

/// The time for Undo is over.
async fn ends(core: &Arc<Core>, project: &ProjectId) {
    let done = core.finish_deletions(project, None);
    tokio::time::timeout(HUNG, done).await.expect("it ends");
}

fn listed(core: &Core) -> Vec<ThreadId> {
    match core.snapshot(&Topic::Workspace).unwrap() {
        Snapshot::Workspace { threads, .. } => threads.into_iter().map(|t| t.id).collect(),
        _ => panic!("no list"),
    }
}

fn is_stored(core: &Core, id: &ThreadId) -> bool {
    let there = core.with_store(|s| s.thread_even_aside(id));
    there.unwrap().is_some()
}

/// What the person is told in the end.
async fn settled(
    news: &mut tokio::sync::broadcast::Receiver<BusMsg>,
) -> (Option<DeletionId>, String) {
    let said = async {
        loop {
            if let BusMsg::Event(event) = news.recv().await.unwrap()
                && let Event::DeleteSettled { id, text, .. } = &event.event
            {
                break (id.clone(), text.clone());
            }
        }
    };
    tokio::time::timeout(HUNG, said).await.expect("it is said")
}

/// `one` begins, and stands in line for something.
async fn waits<T>(one: &mut (impl Future<Output = T> + Unpin)) {
    tokio::select! {
        biased;
        _ = one => panic!("it doesn't wait"),
        () = std::future::ready(()) => {}
    }
}

async fn until(what: &str, is: impl Fn() -> bool) {
    crate::project_tests::until(what, is).await;
}

#[tokio::test]
async fn a_deleted_chat_is_out_of_sight_and_comes_back_as_it_was() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let other = machine.chat(&core, &project, "stays").await;
    let was = thread_snapshot(&core, &id);
    assert!(!look_at(&core, &chat(&id)).await.loses.asks());

    let deletion = delete(&core, chat(&id), true).await;
    assert_eq!(deletion.undo_ms, FOREVER.as_millis() as u64);
    assert_eq!(listed(&core), std::slice::from_ref(&other));
    assert!(core.snapshot(&Topic::Thread(id.clone())).is_err());
    let send = Request::SendMessage {
        thread_id: id.clone(),
        text: "anybody?".into(),
        attachments: vec![],
    };
    assert_eq!(
        core.handle(send).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    // Another window can't delete it once more.
    let again = Request::LookAtDelete { what: chat(&id) };
    assert_eq!(
        core.handle(again).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    undo(&core, &deletion).await.unwrap();
    assert_eq!(listed(&core).len(), 2);
    assert_eq!(thread_snapshot(&core, &id), was);
    // It goes on where it was.
    write(&core, &id, "and on").await;
    assert_eq!(thread_snapshot(&core, &id).1.len(), 2);
    // Only once.
    let late = undo(&core, &deletion).await.unwrap_err();
    assert_eq!(late.code, ErrorCode::NotFound);
    assert!(machine.asked().is_empty());
}

#[tokio::test]
async fn it_is_gone_by_itself_after_a_while() {
    let machine = Machine::new();
    let core = machine.start(Duration::from_millis(1));
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let own = core.load_thread(&id).unwrap().native_session_id.unwrap();
    let deletion = delete(&core, chat(&id), true).await;
    until("it is gone", || !is_stored(&core, &id)).await;
    let late = undo(&core, &deletion).await.unwrap_err();
    assert_eq!(late.code, ErrorCode::NotFound);
    // Its agent deletes its own copy too.
    until("the agent was asked", || machine.asked() == [own.clone()]).await;
    let file = machine.dir.path().join("home/private/deleting.json");
    until("nothing is left to do", || {
        let saved = std::fs::read(&file).unwrap();
        let saved: Saved = serde_json::from_slice(&saved).unwrap();
        saved.ending.is_empty() && saved.owed.is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_chat_at_work_is_asked_about_and_stops() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "please approve this").await;
    let unasked = Request::Delete {
        what: chat(&id),
        told: Loses::default(),
        keep_copies: true,
    };
    let Response::Takes { takes } = core.handle(unasked).await.unwrap() else {
        panic!("it was at work")
    };
    assert!(takes.loses.asks());
    assert_eq!(takes.loses.working, 1);
    assert_eq!(listed(&core), std::slice::from_ref(&id));

    let deletion = delete(&core, chat(&id), true).await;
    undo(&core, &deletion).await.unwrap();
    let (thread, turns, items, requests) = thread_snapshot(&core, &id);
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(
        turns.last().unwrap().status,
        loft_protocol::TurnStatus::Interrupted
    );
    assert!(!items.is_empty());
    assert!(
        requests
            .iter()
            .all(|r| r.status != loft_protocol::RequestStatus::Open),
        "{requests:?}"
    );
}

/// Its background work goes on: Undo loses nothing.
#[tokio::test]
async fn an_idle_chat_outside_projects_is_only_set_aside() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let create = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: None,
        own_copy: false,
    };
    let Response::Thread { thread } = core.handle(create).await.unwrap() else {
        panic!("no chat")
    };
    let id = thread.id;
    write(&core, &id, "hello").await;
    let is_live = || lock(&core.threads).get(&id).is_some_and(|h| !h.is_closed());
    assert!(is_live());
    let deletion = delete(&core, chat(&id), true).await;
    let stops = lock(&core.deleting.open)[&deletion.id].stops.clone();
    drop(stops.lock().await);
    assert!(is_live());
    undo(&core, &deletion).await.unwrap();
    assert!(is_live());
}

#[tokio::test]
async fn what_an_agent_keeps_is_said_once() {
    let machine = Machine::new();
    machine.takes(Takes::Refuses);
    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let deletion = delete(&core, chat(&id), true).await;
    assert!(deletion.keepers.is_empty());
    ends(&core, &project).await;
    let (of, said) = settled(&mut news).await;
    assert_eq!(of, Some(deletion.id));
    assert_eq!(
        said,
        "Deleted from Aere. Fake couldn't delete its own copy: no"
    );

    // From then on they know before.
    machine.takes(Takes::Cant);
    let id = machine.chat(&core, &project, "hello").await;
    let first = delete(&core, chat(&id), true).await;
    assert!(first.keepers.is_empty());
    ends(&core, &project).await;
    let (_, said) = settled(&mut news).await;
    assert_eq!(
        said,
        "Deleted from Aere. Fake can't delete chats, so it keeps its own copy."
    );
    let id = machine.chat(&core, &project, "hello").await;
    let second = delete(&core, chat(&id), true).await;
    assert_eq!(second.keepers, [HarnessId(HarnessId::FAKE.into())]);
    ends(&core, &project).await;
    drop(core.deleting.asks.lock().await);
    machine.takes(Takes::Refuses);
    let id = machine.chat(&core, &project, "hello").await;
    let third = delete(&core, chat(&id), true).await;
    ends(&core, &project).await;
    assert_eq!(
        settled(&mut news).await.0,
        Some(third.id),
        "not of the second"
    );
}

/// Only what is known, and true of every copy that there is.
#[tokio::test]
async fn it_is_said_before_that_the_agents_own_goes_too() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let fake = HarnessId(HarnessId::FAKE.into());
    let id = machine.chat(&core, &project, "hello").await;
    let first = delete(&core, chat(&id), true).await;
    assert!(first.deleters.is_empty(), "nobody knows yet");
    ends(&core, &project).await;
    drop(core.deleting.asks.lock().await);
    // From then on it is known.
    let id = machine.chat(&core, &project, "hello").await;
    let second = delete(&core, chat(&id), true).await;
    assert_eq!(second.deleters, std::slice::from_ref(&fake));
    undo(&core, &second).await.unwrap();
    // Another chat goes on with the same one: it stays.
    let other = machine.chat(&core, &project, "hello").await;
    let session = core.load_thread(&id).unwrap().native_session_id;
    let mut thread = core.load_thread(&other).unwrap();
    thread.native_session_id = session;
    thread.harness_sessions.clear();
    core.commit(vec![Event::ThreadUpdated { thread }]).unwrap();
    let third = delete(&core, chat(&id), true).await;
    assert!(third.deleters.is_empty());
    ends(&core, &project).await;
    drop(core.deleting.asks.lock().await);
    assert_eq!(machine.asked().len(), 1);
    // One that can't any more.
    core.deleting_saved(|saved| (saved.keeps.insert(fake.to_string(), true), true));
    let last = delete(&core, chat(&other), true).await;
    assert_eq!((last.deleters, last.keepers), (vec![], vec![fake]));
}

#[tokio::test]
async fn an_agent_that_doesnt_start_is_asked_three_times() {
    let machine = Machine::new();
    machine.takes(Takes::DoesntStart);
    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    delete(&core, chat(&id), true).await;
    ends(&core, &project).await;
    let (_, said) = settled(&mut news).await;
    assert!(said.ends_with("Aere asks it again the next time you open Aere."));
    core.shutdown().await;
    drop(core);

    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    core.spawn_deletions().await.unwrap();
    assert_eq!(machine.asked().len(), 2);
    assert!(news.try_recv().is_err(), "nothing new to say");
    drop(core);

    let core = machine.start_alone(FOREVER);
    let mut news = core.subscribe();
    core.spawn_deletions().await.unwrap();
    // It waits for a window that hears it, in another daemon if need be.
    assert!(news.try_recv().is_err());
    drop(core);
    let core = machine.start_alone(FOREVER);
    let mut news = core.subscribe();
    let _windows = [core.window_listens(), core.window_listens()];
    let (of, said) = settled(&mut news).await;
    assert_eq!(of, None);
    assert!(news.try_recv().is_err(), "once");
    assert_eq!(
        said,
        "Fake couldn't start to delete its own copy of a chat you deleted, so it keeps it."
    );
    core.spawn_deletions().await.unwrap();
    assert_eq!(machine.asked().len(), 3);
}

/// Aere was closed before the time for Undo was over.
#[tokio::test]
async fn the_first_failed_start_is_told_of_in_the_next_run_too() {
    let machine = Machine::new();
    machine.takes(Takes::DoesntStart);
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    delete(&core, chat(&id), true).await;
    core.shutdown().await;
    drop(core);
    assert!(machine.asked().is_empty());

    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    core.spawn_deletions().await.unwrap();
    let (_, said) = settled(&mut news).await;
    assert_eq!(
        said,
        "Fake couldn't start to delete its own copy of a chat you deleted. Aere asks it again \
         the next time you open Aere."
    );
    core.shutdown().await;
    drop(core);

    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    core.spawn_deletions().await.unwrap();
    assert_eq!(machine.asked().len(), 2);
    assert!(news.try_recv().is_err(), "nothing new to say");
}

/// What is owed to `core`'s agent: its chats, and in how many runs of the
/// daemon it didn't start.
fn owed(core: &Core) -> Vec<(String, u32)> {
    core.deleting_saved(|saved| {
        let owed = saved.owed.iter();
        (
            owed.map(|one| (one.chat.clone(), one.failed_starts))
                .collect(),
            false,
        )
    })
}

fn owe(core: &Core, chats: &[&str], keepers: &[HarnessId]) {
    let chat = |chat: &&str| (HarnessId::FAKE.to_owned(), (*chat).to_owned());
    core.owe(chats.iter().map(chat), keepers);
}

/// It is slow, or has a chat that it can't get past.
#[tokio::test]
async fn every_chat_is_struck_out_only_with_its_own_answer() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    lock(&machine.told).most = Some(2);
    owe(&core, &["a", "b", "c", "d", "e"], &[]);
    assert_eq!(core.ask_agents(Asks::Now).await, None);
    assert_eq!(lock(&machine.told).deleted, ["a", "b", "c", "d", "e"]);
    assert_eq!(owed(&core), []);

    let deletes = |stuck: &str| {
        let mut told = lock(&machine.told);
        told.deleted.clear();
        told.stuck_at = Some(stuck.to_owned());
    };
    deletes("a");
    owe(&core, &["a", "b", "c", "d"], &[]);
    let (said, _) = core.ask_agents(Asks::Now).await.unwrap();
    assert!(said.contains("couldn't start to delete its own copy."));
    assert_eq!(lock(&machine.told).deleted, ["b", "c", "d"]);
    assert_eq!(owed(&core), [("a".to_owned(), 1)]);
    deletes("");
    assert_eq!(core.ask_agents(Asks::Now).await, None);
    assert_eq!(owed(&core), []);

    // One that says nothing at all isn't asked for ever.
    lock(&machine.told).most = Some(0);
    owe(&core, &["x", "y", "z"], &[]);
    assert!(core.ask_agents(Asks::Now).await.is_some());
    let left = [
        ("z".to_owned(), 1),
        ("x".to_owned(), 1),
        ("y".to_owned(), 1),
    ];
    assert_eq!(owed(&core), left);
}

/// However many chats are deleted in between.
#[tokio::test]
async fn an_agent_that_doesnt_start_has_failed_once_for_each_run() {
    let machine = Machine::new();
    machine.takes(Takes::DoesntStart);
    for run in 1..=3 {
        let core = machine.start(FOREVER);
        let mut said = Vec::new();
        said.extend(core.ask_agents(Asks::Again).await);
        for n in 0..10 {
            if run == 1 {
                owe(&core, &[&format!("chat-{n}")], &[]);
            }
            said.extend(core.ask_agents(Asks::Now).await);
        }
        let owed = owed(&core);
        assert!(owed.iter().all(|(_, failed)| *failed == run), "{owed:?}");
        assert_eq!(owed.len(), if run < 3 { 10 } else { 0 });
        // (In between the person knows it already.)
        assert_eq!(said.len(), if run == 2 { 0 } else { 1 }, "{said:?}");
        if run == 2 {
            continue;
        }
        let is_over = said[0].0.ends_with("so it keeps it.");
        assert_eq!(is_over, run == 3, "{said:?}");
    }
}

#[tokio::test]
async fn what_the_person_was_told_isnt_said_with_another_chat() {
    let machine = Machine::new();
    machine.takes(Takes::DoesntStart);
    let core = machine.start(FOREVER);
    let fake = HarnessId(HarnessId::FAKE.into());
    owe(&core, &["told"], std::slice::from_ref(&fake));
    assert!(core.ask_agents(Asks::Now).await.is_some());
    machine.takes(Takes::Cant);
    // (With a chat of another agent.)
    assert_eq!(core.ask_agents(Asks::Now).await, None);
    assert_eq!(owed(&core), []);
    owe(&core, &["told"], std::slice::from_ref(&fake));
    owe(&core, &["not told"], &[]);
    let said = core.ask_agents(Asks::Again).await.unwrap().0;
    let keeps = "Fake can't delete chats, so it keeps its own copy of a chat you deleted.";
    assert_eq!(said, keeps);
}

/// A chat that was taken over from another has the same one.
#[tokio::test]
async fn an_agents_own_chat_stays_while_another_goes_on_with_it() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let other = machine.chat(&core, &project, "hello").await;
    let mut same = core.load_thread(&other).unwrap();
    same.native_session_id = core.load_thread(&id).unwrap().native_session_id;
    core.stop_thread_actor(&other).await.unwrap();
    core.save_thread(&same).unwrap();
    delete(&core, chat(&id), true).await;
    ends(&core, &project).await;
    core.ask_agents(Asks::Now).await;
    assert!(machine.asked().is_empty());
    delete(&core, chat(&other), true).await;
    ends(&core, &project).await;
    core.ask_agents(Asks::Now).await;
    let shared = same.native_session_id.unwrap();
    assert!(machine.asked().contains(&shared));
}

#[tokio::test]
async fn a_daemon_that_is_killed_has_deleted_nothing() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.in_copy(&core, &project, "new.txt").await;
    let copy = copy_of(&core, &id);
    delete(&core, chat(&id), true).await;
    assert!(listed(&core).is_empty());
    kill(core);

    let core = machine.start(FOREVER);
    core.spawn_deletions().await.unwrap();
    assert_eq!(listed(&core), [id]);
    assert!(copy.join("new.txt").exists());
}

/// Whatever it was at: the next one does the rest, once.
#[tokio::test]
async fn a_daemon_that_is_killed_while_it_deletes_loses_nothing() {
    for writes in 0.. {
        let machine = Machine::new();
        let core = machine.start(FOREVER);
        let project = machine.project(&core).await;
        let id = machine.in_copy(&core, &project, "new.txt").await;
        let copy = copy_of(&core, &id);
        let own = core.load_thread(&id).unwrap().native_session_id.unwrap();
        let deletion = delete(&core, chat(&id), true).await;
        let stops = lock(&core.deleting.open)[&deletion.id].stops.clone();
        drop(stops.lock().await);
        let life = lock(&core.store).life.clone();
        life.ends_after(writes);
        ends(&core, &project).await;
        let was_whole = !life.is_over();
        drop(core.deleting.asks.lock().await);
        kill(core);

        let core = machine.start(FOREVER);
        assert!(listed(&core).is_empty(), "after {writes}");
        core.spawn_deletions().await.unwrap();
        assert!(!is_stored(&core, &id) && !copy.exists(), "after {writes}");
        let folder = std::fs::read_dir(machine.kept()).unwrap().next().unwrap();
        let kept = std::fs::read_dir(folder.unwrap().path()).unwrap();
        let kept: Vec<_> = kept.map(|one| one.unwrap().path()).collect();
        assert!(
            kept.len() == 1 && kept[0].join("new.txt").exists(),
            "after {writes}: {kept:?}"
        );
        assert!(machine.asked().contains(&own), "after {writes}");
        let (ending, owed) = core.deleting_saved(|s| ((s.ending.len(), s.owed.len()), false));
        assert_eq!((ending, owed), (0, 0), "after {writes}");
        if was_whole {
            assert!(writes > 0);
            break;
        }
    }
}

/// A fork that works in the folder of its thread.
#[tokio::test]
async fn a_copy_that_two_work_in_goes_with_the_last() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.in_copy(&core, &project, "new.txt").await;
    let copy = copy_of(&core, &id);
    let fork = Request::ForkThread {
        thread_id: id.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    let Response::Forked { thread: fork, .. } = core.handle(fork).await.unwrap() else {
        panic!("no fork")
    };
    assert_eq!(copy_of(&core, &fork.id), copy);
    assert!(look_at(&core, &chat(&id)).await.loses.copies.is_empty());
    // The other one can still come back.
    let aside = delete(&core, chat(&fork.id), true).await;
    delete(&core, chat(&id), true).await;
    undo(&core, &aside).await.unwrap();
    ends(&core, &project).await;
    assert!(!is_stored(&core, &id) && copy.join("new.txt").exists());

    // The whole project, without its copies: this one is what was shown.
    let project_id = project.clone();
    let what = Doomed::Project { project_id };
    delete(&core, what, false).await;
    ends(&core, &project).await;
    assert!(!copy.exists() && !machine.kept().exists());
}

#[tokio::test]
async fn a_copy_isnt_a_leftover_while_its_chat_can_come_back() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.in_copy(&core, &project, "").await;
    let copy = copy_of(&core, &id);
    delete(&core, chat(&id), true).await;
    let left = core.handle(Request::WorktreeLeftovers).await.unwrap();
    let Response::WorktreeLeftovers { leftovers } = left else {
        panic!("{left:?}")
    };
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let remove = Request::RemoveWorktreeLeftovers { leftovers };
    core.handle(remove).await.unwrap();
    assert!(copy.exists());
}

#[tokio::test]
async fn two_windows_delete_the_same_once() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let press = || {
        core.handle(Request::Delete {
            what: chat(&id),
            told: Loses::default(),
            keep_copies: true,
        })
    };
    let (one, two) = tokio::join!(press(), press());
    let (went, late) = if one.is_ok() { (one, two) } else { (two, one) };
    assert!(matches!(went, Ok(Response::Deletion { .. })));
    assert_eq!(late.unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test]
async fn a_daemon_that_stops_hands_it_on() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.in_copy(&core, &project, "new.txt").await;
    let copy = copy_of(&core, &id);
    let deletion = delete(&core, chat(&id), true).await;
    core.shutdown().await;
    drop(core);

    let core = machine.start(FOREVER);
    // Before anything else is done.
    assert!(listed(&core).is_empty());
    assert!(is_stored(&core, &id));
    core.spawn_deletions().await.unwrap();
    assert!(!is_stored(&core, &id) && !copy.exists());
    let folder = std::fs::read_dir(machine.kept()).unwrap().next().unwrap();
    let kept = std::fs::read_dir(folder.unwrap().path()).unwrap();
    let kept: Vec<_> = kept.map(|one| one.unwrap().path()).collect();
    assert!(kept.len() == 1 && kept[0].join("new.txt").exists());
    assert!(undo(&core, &deletion).await.is_err());
    // It is done once.
    drop(core);
    let core = machine.start(FOREVER);
    core.spawn_deletions().await.unwrap();
    assert_eq!(machine.asked().len(), 1);
}

#[tokio::test]
async fn a_project_goes_with_all_that_is_its_own() {
    let machine = Machine::new();
    machine.takes(Takes::Cant);
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let what = Doomed::Project {
        project_id: project.clone(),
    };
    let plain = machine.chat(&core, &project, "hello").await;
    let clean = machine.in_copy(&core, &project, "").await;
    let dirty = machine.in_copy(&core, &project, "new.txt").await;
    let odd = machine.in_copy(&core, &project, "odd.txt").await;
    let copies = [&clean, &dirty, &odd].map(|id| copy_of(&core, id));
    git(&copies[2], &["checkout", "-q", "--detach"]);
    let repo = machine.dir.path().join("work").display().to_string();
    let done = lands(&repo, &copies[0]);
    assert!(refs(&repo) > 0);
    let takes = look_at(&core, &what).await;
    assert_eq!((takes.threads, takes.has_coordinator), (4, false));
    assert_eq!(takes.keepers, [HarnessId(HarnessId::FAKE.into())]);
    let of = |id: &ThreadId| takes.loses.copies.iter().find(|copy| copy.thread_id == *id);
    let copy = of(&dirty).unwrap();
    assert_eq!((copy.files, copy.always_kept), (1, false));
    assert_eq!(Path::new(&copy.path), copies[1]);
    assert!(of(&odd).unwrap().always_kept);
    assert_eq!(takes.loses.copies.len(), 2);

    let deletion = delete(&core, what.clone(), false).await;
    assert_eq!(deletion.copies_kept, 1);
    assert!(listed(&core).is_empty());
    assert!(core.project(&project).is_err());
    assert!(copies.iter().all(|copy| copy.exists()), "nothing yet");
    undo(&core, &deletion).await.unwrap();
    assert_eq!(listed(&core).len(), 4);
    for id in [&plain, &clean, &dirty, &odd] {
        assert_eq!(thread_snapshot(&core, id).1.len(), 1);
    }

    delete(&core, what, false).await;
    ends(&core, &project).await;
    assert!(!is_stored(&core, &plain));
    let there = core.with_store(|s| s.project_even_aside(&project));
    assert!(there.unwrap().is_none());
    assert!(copies.iter().all(|copy| !copy.exists()));
    assert!(refs(&repo) == 0 && !has_branch(&repo, &done));
    // The folder is the person's, and more than files stays.
    assert!(machine.dir.path().join("work/a.txt").exists());
    let folder = std::fs::read_dir(machine.kept()).unwrap().next().unwrap();
    let mut kept = std::fs::read_dir(folder.unwrap().path()).unwrap();
    assert!(
        kept.next()
            .unwrap()
            .unwrap()
            .path()
            .join("odd.txt")
            .exists()
    );
    assert!(kept.next().is_none());
}

/// The same folder again, before the time for Undo is over.
#[tokio::test]
async fn a_folder_can_be_a_new_project_at_once() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let what = Doomed::Project {
        project_id: project.clone(),
    };
    let deletion = delete(&core, what, true).await;
    let again = machine.project(&core).await;
    assert_ne!(again, project);
    assert!(!is_stored(&core, &id));
    assert!(undo(&core, &deletion).await.is_err());
    assert!(listed(&core).is_empty());
}

#[tokio::test]
async fn a_project_that_comes_back_leaves_what_was_deleted_before() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let gone = machine.chat(&core, &project, "hello").await;
    let stays = machine.chat(&core, &project, "hello").await;
    let first = delete(&core, chat(&gone), true).await;
    let what = Doomed::Project {
        project_id: project.clone(),
    };
    let second = delete(&core, what.clone(), true).await;
    undo(&core, &second).await.unwrap();
    assert_eq!(listed(&core), std::slice::from_ref(&stays));
    undo(&core, &first).await.unwrap();
    assert_eq!(listed(&core).len(), 2);

    // For good, the project takes it along.
    delete(&core, chat(&gone), true).await;
    delete(&core, what, true).await;
    ends(&core, &project).await;
    assert!(!is_stored(&core, &gone) && !is_stored(&core, &stays));
}

/// A phone has no Undo: it is gone at once, and its copy is kept.
#[tokio::test]
async fn deleted_without_undo_keeps_the_copy() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    let project = machine.project(&core).await;
    let before = machine.chat(&core, &project, "hello").await;
    let first = delete(&core, chat(&before), true).await;
    let id = machine.in_copy(&core, &project, "new.txt").await;
    let copy = copy_of(&core, &id);
    let delete = Request::DeleteThread {
        thread_id: id.clone(),
    };
    core.handle(delete).await.unwrap();
    assert!(!is_stored(&core, &id) && !copy.exists());
    let (of, said) = settled(&mut news).await;
    assert_eq!(of, None);
    assert!(said.contains(UNCOMMITTED), "{said}");
    // What was deleted elsewhere can still come back.
    undo(&core, &first).await.unwrap();
}

/// Nothing happens in what the person can't see.
#[tokio::test]
async fn automations_of_a_deleted_project_rest() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let save = Request::SaveAutomation {
        id: None,
        spec: loft_protocol::AutomationSpec {
            name: "Nightly".into(),
            prompt: "hello".into(),
            project_id: project.clone(),
            schedule: loft_protocol::Schedule::Interval { minutes: 60 },
            enabled: true,
            harness: Some(HarnessId(HarnessId::FAKE.into())),
            model: None,
            effort: None,
            permission_mode: None,
            worktree: false,
            reuse_thread: false,
        },
        from: None,
    };
    core.handle(save).await.unwrap();
    let what = Doomed::Project {
        project_id: project.clone(),
    };
    assert_eq!(look_at(&core, &what).await.automations, 1);
    let deletion = delete(&core, what, true).await;
    let automations = || core.with_store(|s| s.automations()).unwrap().len();
    assert_eq!(automations(), 0);
    undo(&core, &deletion).await.unwrap();
    assert_eq!(automations(), 1);
}

// MARK: Where several things meet

fn picked(folder: &str) -> loft_protocol::PickedFolder {
    loft_protocol::PickedFolder {
        path: folder.into(),
        own_copy: None,
    }
}

async fn thread_in(core: &Arc<Core>, new: Request) -> Thread {
    let Response::Thread { thread } = core.handle(new).await.unwrap() else {
        panic!("no thread")
    };
    write(core, &thread.id, "hello").await;
    core.load_thread(&thread.id).unwrap()
}

fn bench_of(thread: &Thread) -> PathBuf {
    match &thread.workspace {
        ThreadWorkspace::Workbench { path, .. } => path.into(),
        other => panic!("{other:?}"),
    }
}

fn worktrees(repo: &str) -> usize {
    let list = git(Path::new(repo), &["worktree", "list"]);
    list.lines().count()
}

/// Work is done in `copy`, and gets into the branch it is from. Its own.
fn lands(repo: &str, copy: &Path) -> String {
    std::fs::write(copy.join("done.txt"), "done").unwrap();
    git(copy, &["add", "."]);
    git(copy, &["commit", "-qm", "done"]);
    let branch = git(copy, &["branch", "--show-current"]);
    git(Path::new(repo), &["merge", "-q", "--ff-only", &branch]);
    branch
}

fn has_branch(repo: &str, branch: &str) -> bool {
    loft_git::worktree::has_branch(Path::new(repo), branch)
}

/// What is remembered of threads in there.
fn refs(repo: &str) -> usize {
    let all = git(Path::new(repo), &["for-each-ref", loft_git::REF_PREFIX]);
    all.lines().count()
}

/// A thread that works in several folders has a copy of each that has git.
#[tokio::test]
async fn a_thread_in_several_folders_goes_with_all_its_copies() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let (app, site) = (machine.folder("app", true), machine.folder("site", true));
    let notes = machine.folder("notes", false);
    let new = Request::NewProject {
        name: "All".into(),
        folders: [&app, &site, &notes].map(|f| picked(f)).into(),
        icon: None,
    };
    let Response::Project { project } = core.handle(new).await.unwrap() else {
        panic!("no project")
    };
    let project = project.id;
    let new = || Request::CreateThread {
        project_id: project.clone(),
        harness: HarnessId(HarnessId::FAKE.into()),
        title: None,
    };

    // With nothing of its own in it, all of it goes but the person's folders.
    let clean = thread_in(&core, new()).await;
    assert_eq!((worktrees(&app), worktrees(&site)), (2, 2));
    let done = lands(&app, &bench_of(&clean).join("app"));
    assert!(
        look_at(&core, &chat(&clean.id))
            .await
            .loses
            .copies
            .is_empty()
    );
    delete(&core, chat(&clean.id), true).await;
    assert!(bench_of(&clean).exists(), "nothing yet");
    ends(&core, &project).await;
    assert!(!bench_of(&clean).exists() && !machine.kept().exists());
    for repo in [&app, &site] {
        assert_eq!((worktrees(repo), refs(repo)), (1, 0));
    }
    assert!(!has_branch(&app, &done));

    // What is only in there is told, and kept.
    let busy = thread_in(&core, new()).await;
    let bench = bench_of(&busy);
    std::fs::write(bench.join("app/wip.txt"), "mine").unwrap();
    std::fs::write(bench.join("notes/new.txt"), "mine").unwrap();
    std::fs::create_dir(bench.join("plans")).unwrap();
    std::fs::write(bench.join("plans/a.md"), "mine").unwrap();
    std::fs::write(bench.join("plans/b.md"), "mine").unwrap();
    let copies = look_at(&core, &chat(&busy.id)).await.loses.copies;
    let told: Vec<_> = (copies.iter())
        .map(|copy| (copy.part.as_deref(), copy.files, copy.always_kept))
        .collect();
    assert_eq!(told, [(Some("app"), 1, false), (None, 2, true)]);
    let deletion = delete(&core, chat(&busy.id), true).await;
    assert_eq!(deletion.copies_kept, 2);
    ends(&core, &project).await;
    assert!(!bench.exists());
    let name = bench.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(machine.all_kept(), [name.clone(), format!("{name}-app")]);
    let kept = machine.kept_at(&format!("{name}-app"));
    assert_eq!(git(&kept, &["status", "--porcelain"]), "?? wip.txt");
    let beside = machine.kept_at(&name);
    assert!(beside.join("plans/b.md").exists());
    assert!(beside.join("notes").symlink_metadata().is_err());
    assert!(Path::new(&notes).join("new.txt").exists());
    assert_eq!(worktrees(&site), 1);

    // With the project, and without its copies.
    let last = thread_in(&core, new()).await;
    let fork = Request::ForkThread {
        thread_id: last.id.clone(),
        harness: None,
        share_workspace: false,
        at_turn: None,
    };
    let Response::Forked { thread: fork, .. } = core.handle(fork).await.unwrap() else {
        panic!("no fork")
    };
    assert!(refs(&app) > 0 && refs(&site) > 0);
    let done = lands(&site, &bench_of(&last).join("site"));
    std::fs::write(bench_of(&last).join("site/wip.txt"), "mine").unwrap();
    let project_id = project.clone();
    delete(&core, Doomed::Project { project_id }, false).await;
    ends(&core, &project).await;
    assert!(!bench_of(&last).exists() && !bench_of(&fork).exists());
    assert_eq!(machine.all_kept().len(), 2);
    // (The kept copy is one still.)
    assert_eq!((worktrees(&app), refs(&app)), (2, 0));
    assert_eq!((worktrees(&site), refs(&site)), (1, 0));
    assert!(!has_branch(&site, &done));
    for folder in [&app, &site, &notes] {
        assert!(Path::new(folder).join("a.txt").exists());
    }
}

/// One of its copies isn't what the repository says: all of it stays.
#[tokio::test]
async fn a_workbench_that_git_cant_read_stays_where_it_is() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    let (app, site) = (machine.folder("app", true), machine.folder("site", true));
    let new = Request::NewProject {
        name: "All".into(),
        folders: vec![picked(&app), picked(&site)],
        icon: None,
    };
    let Response::Project { project } = core.handle(new).await.unwrap() else {
        panic!("no project")
    };
    let new = Request::CreateThread {
        project_id: project.id.clone(),
        harness: HarnessId(HarnessId::FAKE.into()),
        title: None,
    };
    let thread = thread_in(&core, new).await;
    let bench = bench_of(&thread);
    std::fs::write(bench.join("app/.git"), "gitdir: /nowhere\n").unwrap();
    std::fs::write(bench.join("app/wip.txt"), "mine").unwrap();
    std::fs::write(bench.join("plan.md"), "mine").unwrap();
    delete(&core, chat(&thread.id), true).await;
    ends(&core, &project.id).await;
    let (_, said) = settled(&mut news).await;
    assert!(
        said.contains(&*bench.join("app").to_string_lossy()),
        "{said}"
    );
    assert!(bench.join("app/wip.txt").exists() && bench.join("plan.md").exists());
}

struct Bench {
    repo: Repo,
    parts: Vec<WorkbenchPart>,
}

/// A workbench with one copy and a link, made by hand.
impl Bench {
    fn new() -> Self {
        let repo = Repo::new();
        let copy = loft_protocol::PartCopy {
            repo: repo.root().display().to_string(),
            branch: String::new(),
            base: String::new(),
        };
        let part = |name: &str, copy| WorkbenchPart {
            name: name.into(),
            folder: String::new(),
            copy,
        };
        let parts = vec![part("app", Some(copy)), part("notes", None)];
        std::fs::create_dir(repo.root().with_file_name("notes")).unwrap();
        Self { repo, parts }
    }

    fn at(&self, name: &str, files: &[&str]) -> PathBuf {
        let bench = self.repo.root().with_file_name(name);
        std::fs::create_dir(&bench).unwrap();
        self.repo.copy(&format!("{name}/app"), files);
        #[cfg(unix)]
        std::os::unix::fs::symlink(bench.with_file_name("notes"), bench.join("notes")).unwrap();
        bench
    }

    /// All of it goes, with nothing said before.
    fn settle(&self, bench: &Path) -> Vec<Kept> {
        let copy = OwnCopy {
            repo: self.repo.root(),
            dir: bench.join("app"),
            branch: String::new(),
            base: String::new(),
            part: Some("app".into()),
            called: None,
        };
        let kept = self.repo.kept();
        let app = settle(&copy, &kept, false, None);
        // Nothing of it waits in there to be deleted.
        if app.is_none() && workbenches::is_real(bench) {
            for left in std::fs::read_dir(bench).unwrap().flatten() {
                let name = left.file_name().into_string().unwrap();
                assert!(!name.contains(".removing-"), "{name}");
            }
        }
        let rest = settle_bench(bench, &self.parts, &kept, false);
        app.into_iter().chain(rest).collect()
    }
}

#[test]
fn an_empty_folder_beside_the_copies_is_nobodys_work() {
    let made = Bench::new();
    let bench = made.at("bench", &[]);
    std::fs::create_dir_all(bench.join("tmp/deep")).unwrap();
    assert_eq!(made.settle(&bench), []);
    assert!(!bench.exists() && !made.repo.kept().exists());
}

/// A link stands where the thread worked, and leads to where another does.
#[cfg(unix)]
#[test]
fn another_threads_workbench_isnt_taken_for_this_ones() {
    let made = Bench::new();
    let (bench, others) = (made.at("bench", &[]), made.at("others", &["new.txt"]));
    std::fs::rename(&bench, bench.with_file_name("moved")).unwrap();
    std::os::unix::fs::symlink(&others, &bench).unwrap();
    let kept = made.settle(&bench);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].is_problem && kept[0].path == bench);
    assert!(others.join("app/new.txt").exists());
    assert!(others.join("notes").symlink_metadata().is_ok());
}

/// An agent made one more copy beside the thread's own.
#[test]
fn a_worktree_beside_the_copies_isnt_torn_from_its_repository() {
    let made = Bench::new();
    let bench = made.at("bench", &[]);
    let other = bench.join("other");
    let path = other.display().to_string();
    git(
        &bench.join("app"),
        &["worktree", "add", "-q", "--detach", &path],
    );
    std::fs::write(other.join("new.txt"), "mine").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-qm", "mine"]);
    let kept = made.settle(&bench);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!((&kept[0].path, kept[0].is_problem), (&bench, false));
    git(&made.repo.root(), &["worktree", "prune"]);
    assert_eq!(git(&other, &["log", "-1", "--format=%s"]), "mine");
    // One that knows nothing of where it is goes with the files.
    let bench = made.at("second", &[]);
    make_repo(&bench.join("cloned"));
    let kept = made.settle(&bench);
    assert_eq!(kept[0].path, made.repo.kept().join("second"));
    assert_eq!(git(&kept[0].path.join("cloned"), &["status", "-s"]), "");
}

/// Two that work in one folder are over at the same moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_that_go_at_once_one_is_the_last() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.in_copy(&core, &project, "new.txt").await;
    let copy = copy_of(&core, &id);
    let fork = Request::ForkThread {
        thread_id: id.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    let Response::Forked { thread: fork, .. } = core.handle(fork).await.unwrap() else {
        panic!("no fork")
    };
    for id in [&id, &fork.id] {
        delete(&core, chat(id), true).await;
    }
    ends(&core, &project).await;
    assert!(!copy.exists());
    assert_eq!(machine.all_kept().len(), 1);
}

/// Its copy is of the folder it was made from, wherever its project is now.
#[tokio::test]
async fn a_copy_is_looked_for_in_the_folder_it_is_from() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let (one, two) = (machine.folder("one", true), machine.folder("two", true));
    // A chat outside projects, in a folder the person picked.
    let new = || Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: Some(one.clone()),
        own_copy: true,
    };
    let clean = thread_in(&core, new()).await;
    let busy = thread_in(&core, new()).await;
    let project = busy.project_id.clone();
    std::fs::write(copy_of(&core, &busy.id).join("wip.txt"), "mine").unwrap();
    let copies = look_at(&core, &chat(&busy.id)).await.loses.copies;
    assert_eq!((copies.len(), copies[0].files), (1, 1));
    let done = lands(&one, &copy_of(&core, &clean.id));
    for id in [&clean.id, &busy.id] {
        delete(&core, chat(id), true).await;
    }
    ends(&core, &project).await;
    assert_eq!((machine.all_kept().len(), worktrees(&one)), (1, 2));
    assert!(!has_branch(&one, &done) && refs(&one) == 0);
    assert!(!Path::new(&clean.cwd).exists() && !Path::new(&busy.cwd).exists());

    // A project's thread from before it had another folder.
    let new = Request::NewProject {
        name: "Moves".into(),
        folders: vec![loft_protocol::PickedFolder {
            own_copy: Some(true),
            ..picked(&two)
        }],
        icon: None,
    };
    let Response::Project { project } = core.handle(new).await.unwrap() else {
        panic!("no project")
    };
    let new = Request::CreateThread {
        project_id: project.id.clone(),
        harness: HarnessId(HarnessId::FAKE.into()),
        title: None,
    };
    let thread = thread_in(&core, new).await;
    let edit = Request::EditProject {
        project_id: project.id.clone(),
        name: None,
        folders: Some(vec![picked(&one)]),
        over: None,
        icon: None,
    };
    core.handle(edit).await.unwrap();
    let done = lands(&two, &copy_of(&core, &thread.id));
    std::fs::write(copy_of(&core, &thread.id).join("wip.txt"), "mine").unwrap();
    let project_id = project.id.clone();
    let what = Doomed::Project { project_id };
    assert_eq!(look_at(&core, &what).await.loses.copies.len(), 1);
    delete(&core, what, false).await;
    ends(&core, &project.id).await;
    assert!(!Path::new(&thread.cwd).exists());
    assert_eq!((worktrees(&two), refs(&two)), (1, 0));
    assert!(!has_branch(&two, &done));
}

/// Two chats that work in the folder that was made for the first.
#[tokio::test]
async fn a_chats_own_folder_goes_with_the_last_who_works_in_it() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let new = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: None,
        own_copy: false,
    };
    let first = thread_in(&core, new).await;
    let fork = Request::ForkThread {
        thread_id: first.id.clone(),
        harness: None,
        share_workspace: false,
        at_turn: None,
    };
    let Response::Forked { thread: fork, .. } = core.handle(fork).await.unwrap() else {
        panic!("no fork")
    };
    assert_eq!(fork.cwd, first.cwd);
    let file = Path::new(&first.cwd).join("mine.txt");
    std::fs::write(&file, "mine").unwrap();
    let archive = Request::ArchiveThread {
        thread_id: fork.id.clone(),
        force: false,
    };
    core.handle(archive).await.unwrap();
    delete(&core, chat(&first.id), true).await;
    ends(&core, &first.project_id).await;
    assert!(!is_stored(&core, &first.id) && file.exists());
    delete(&core, chat(&fork.id), true).await;
    ends(&core, &first.project_id).await;
    assert!(!Path::new(&first.cwd).exists());
}

/// Whatever the person allowed in a project is counted, and gone with it.
#[tokio::test]
async fn what_was_allowed_in_a_project_goes_with_it() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let (project, other) = (machine.project(&core).await, machine.folder("other", true));
    let add = Request::AddProject {
        path: other,
        name: None,
    };
    let Response::Project { project: other } = core.handle(add).await.unwrap() else {
        panic!("no project")
    };
    let agent = HarnessId(HarnessId::FAKE.into());
    let brought = [loft_harness::Brought {
        file: ".mcp.json".into(),
        name: "db".into(),
        what: "db".into(),
        whole: Some("db".into()),
        is_cut: false,
    }];
    let mut on = Vec::new();
    for id in [&project, &other.id] {
        let thread = machine.chat(&core, id, "hello").await;
        let works_on = core.works_on(&core.load_thread(&thread).unwrap());
        let allow = Request::AllowCommands {
            project_id: id.clone(),
            thread_id: Some(thread),
            commands: vec!["make test".into(), "make".into()],
        };
        core.handle(allow).await.unwrap();
        core.approve_files(&works_on, &agent, &brought);
        core.approve_setup(&works_on, "make deps");
        on.push(works_on);
    }
    // (As the next daemon reads it.)
    let core = machine.start(FOREVER);
    let project_id = project.clone();
    let what = Doomed::Project { project_id };
    assert_eq!(look_at(&core, &what).await.allowed, 4);
    delete(&core, what, true).await;
    ends(&core, &project).await;
    let core = machine.start(FOREVER);
    for (on, is_there) in on.iter().zip([false, true]) {
        assert_eq!(core.is_allowed(on, "make"), is_there);
        assert_eq!(core.files_approved(on, &agent, &brought), is_there);
        assert_eq!(core.setup_approved(on, "make deps"), is_there);
    }
}

// MARK: What the second reader found

/// A fork reads the chat it is from only with its first message.
#[tokio::test]
async fn a_fork_goes_on_from_a_chat_that_is_gone() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let session = core.load_thread(&id).unwrap().native_session_id.unwrap();
    let first = fork(&core, &id).await;
    // One of a fork that hasn't begun, and one that never will.
    let second = fork(&core, &first.id).await;
    let third = fork(&core, &id).await;
    let kinds = [&first, &second, &third].map(|t| t.parent.as_ref().unwrap().kind);
    assert_eq!(kinds, [loft_protocol::ForkKind::Native; 3]);
    assert_eq!(look_at(&core, &chat(&first.id)).await.loses.unsaved, 0);

    delete(&core, chat(&id), true).await;
    // Out of sight or gone, it is the same.
    write(&core, &first.id, "And then?").await;
    ends(&core, &project).await;
    write(&core, &second.id, "And then?").await;
    assert_eq!(
        lock(&machine.told).forked,
        [session.clone(), session.clone()]
    );
    core.ask_agents(Asks::Now).await;
    assert!(machine.asked().is_empty(), "the third may still begin");

    // Also in the next daemon.
    core.shutdown().await;
    drop(core);
    let core = machine.start(FOREVER);
    core.spawn_deletions().await.unwrap();
    assert!(machine.asked().is_empty());
    write(&core, &third.id, "And then?").await;
    assert_eq!(lock(&machine.told).forked.last(), Some(&session));
    // Nothing needs it any more.
    until("the agent is asked", || machine.asked().contains(&session)).await;
    assert_eq!(machine.asked().len(), 1);
    let begun = core.load_thread(&third.id).unwrap();
    assert!(begun.parent.unwrap().source.is_none());
}

/// That is asked long after the chat was deleted, but it is still said.
#[tokio::test]
async fn what_an_agent_says_once_a_fork_has_begun_is_told() {
    let machine = Machine::new();
    let core = machine.start_alone(FOREVER);
    // No window is there, or none any more: it is said once one is.
    for (takes, is_said) in [
        (
            Takes::Refuses,
            "Fake couldn't delete its own copy of a chat you deleted: no",
        ),
        (
            Takes::Cant,
            "Fake can't delete chats, so it keeps its own copy of a chat you deleted.",
        ),
    ] {
        machine.takes(Takes::Deletes);
        let project = machine.project(&core).await;
        let id = machine.chat(&core, &project, "hello").await;
        let fork = fork(&core, &id).await;
        delete(&core, chat(&id), true).await;
        ends(&core, &project).await;
        core.ask_agents(Asks::Now).await;
        machine.takes(takes);
        write(&core, &fork.id, "And then?").await;
        until("it is kept for a window", || {
            core.deleting_saved(|saved| (!saved.unsaid.is_empty(), false))
        })
        .await;
        let mut news = core.subscribe();
        let _window = core.window_listens();
        let (_, said) = settled(&mut news).await;
        assert_eq!(said, is_said);
    }
}

/// Undo of a fork, when the original is gone meanwhile.
#[tokio::test]
async fn a_deleted_fork_keeps_what_was_said_too() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let original = own_chat(&core).await;
    let (resting, awake) = (
        fork(&core, &original.id).await,
        fork(&core, &original.id).await,
    );
    let handle = core.thread_handle(&awake.id).unwrap();
    let mut undos = Vec::new();
    for fork in [&resting, &awake] {
        undos.push(delete(&core, chat(&fork.id), true).await);
    }
    // Its agent came to say this only after the forks were made.
    let mut turns = core.with_store(|s| s.turns(&original.id)).unwrap();
    let mut turn = turns.pop().unwrap();
    turn.native_turn = Some("end".into());
    core.commit(vec![Event::TurnUpdated { turn }]).unwrap();
    core.delete_now(chat(&original.id)).await.unwrap();
    assert!(!handle.is_closed(), "a chat that rests isn't ended at once");
    for (deletion, fork) in undos.iter().zip([resting, awake]) {
        undo(&core, deletion).await.unwrap();
        // (What its actor has counts, not only what is stored.)
        let draft = Request::SetDraft {
            thread_id: fork.id.clone(),
            text: "And then?".into(),
        };
        core.handle(draft).await.unwrap();
        let source = core.load_thread(&fork.id).unwrap().parent.unwrap().source;
        assert_eq!(source.unwrap().native_turn.as_deref(), Some("end"));
        let items = core.with_store(|s| s.items(&fork.id)).unwrap();
        let [ItemBody::ContextSummary { text }] =
            &items.iter().map(|i| i.body.clone()).collect::<Vec<_>>()[..]
        else {
            panic!("{items:?}")
        };
        assert!(
            text.contains("hello") && !text.contains("read_chat"),
            "{text}"
        );
    }
}

/// One that never begins doesn't keep it for ever.
#[tokio::test]
async fn what_only_a_deleted_fork_would_have_read_goes_too() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let session = core.load_thread(&id).unwrap().native_session_id.unwrap();
    let fork = fork(&core, &id).await;
    // The first one is still there, and its agent's chat with it.
    let look = look_at(&core, &chat(&fork.id)).await;
    assert!(look.keepers.is_empty() && !look.loses.asks());
    delete(&core, chat(&id), true).await;
    ends(&core, &project).await;
    core.ask_agents(Asks::Now).await;
    assert!(machine.asked().is_empty());
    delete(&core, chat(&fork.id), true).await;
    ends(&core, &project).await;
    until("the agent is asked", || {
        machine.asked() == [session.clone()]
    })
    .await;
}

/// While one is being deleted, the agent is asked for another.
#[tokio::test]
async fn of_several_that_go_at_once_the_agents_delete_every_copy() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let mut chats = Vec::new();
    for _ in 0..2 {
        let id = machine.chat(&core, &project, "hello").await;
        let session = core.load_thread(&id).unwrap().native_session_id.unwrap();
        delete(&core, chat(&id), true).await;
        chats.push(session);
    }
    chats.sort();
    let last = core.deleting.last.lock().await;
    for open in lock(&core.deleting.open).values() {
        open.now.notify_one();
    }
    let fake = HarnessId(HarnessId::FAKE.into());
    until("both are on their way", || core.owed_by(&fake).len() == 2).await;
    core.ask_agents(Asks::Now).await;
    assert!(machine.asked().is_empty(), "they are still there");
    drop(last);
    until("the agent is asked", || machine.asked().len() == 2).await;
    let mut asked = machine.asked();
    asked.sort();
    assert_eq!(asked, chats);
    until("nothing is left to do", || core.owed_by(&fake).is_empty()).await;
}

/// A chat, its fork and the fork of that: the first two go, one before the
/// other.
#[tokio::test]
async fn a_fork_of_a_deleted_fork_knows_the_first_chat_too() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let first = machine.chat(&core, &project, "hello").await;
    let second = fork(&core, &first).await.id;
    write(&core, &second, "And the tulips?").await;
    let third = fork(&core, &second).await.id;
    let only_goes = fork(&core, &second).await.id;
    let deletion = delete(&core, chat(&second), true).await;
    let goes_too = delete(&core, chat(&only_goes), true).await;
    let open = [&deletion, &goes_too].map(|one| core.make_final(&one.id).unwrap());
    core.delete_now(chat(&first)).await.unwrap();
    let summary = |id: &ThreadId| core.with_store(|s| s.context_summary(id)).unwrap();
    assert!(summary(&second).unwrap().contains("hello"));
    assert_eq!(summary(&only_goes), None, "nobody will read it");
    let [open, goes_too_open] = open;
    core.finish(deletion.id.clone(), open).await;
    assert!(!is_stored(&core, &second));
    let said = summary(&third).unwrap();
    assert!(said.contains("hello") && said.contains("tulips"), "{said}");
    core.finish(goes_too.id.clone(), goes_too_open).await;
}

/// The person deletes a chat and closes the window.
#[tokio::test]
async fn what_happens_without_a_window_is_said_in_the_next() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let grows = own_chat(&core).await;
    delete(&core, chat(&grows.id), true).await;
    std::fs::write(Path::new(&grows.cwd).join("one.txt"), "mine").unwrap();
    machine.close_window();
    ends(&core, &grows.project_id).await;
    until("it is kept for a window", || {
        core.deleting_saved(|saved| (!saved.unsaid.is_empty(), false))
    })
    .await;
    let mut news = core.subscribe();
    let window = core.window_listens();
    let (_, said) = settled(&mut news).await;
    assert!(
        said.starts_with("A chat's folder has files in it"),
        "{said}"
    );

    // Of two windows nobody knows which one it was deleted in. A new one
    // doesn't know of it.
    let stays_open = core.window_listens();
    for (closes, is_known) in [(None, true), (Some(window), false)] {
        let grows = own_chat(&core).await;
        let deletion = delete(&core, chat(&grows.id), true).await;
        std::fs::write(Path::new(&grows.cwd).join("one.txt"), "mine").unwrap();
        let _new = core.window_listens();
        drop(closes);
        ends(&core, &grows.project_id).await;
        let (id, _) = settled(&mut news).await;
        assert_eq!(id, is_known.then_some(deletion.id));
    }
    drop(stays_open);
}

/// Of a folder with too much in it nobody can say that it is as it was.
#[tokio::test]
async fn a_chats_own_folder_with_too_many_files_is_kept() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    let big = own_chat(&core).await;
    let modules = Path::new(&big.cwd).join("node_modules");
    std::fs::create_dir(&modules).unwrap();
    for n in 0..400 {
        std::fs::write(modules.join(format!("{n}.js")), "").unwrap();
    }
    let zebra = |at: &Path| at.join("zebra.py");
    std::fs::write(zebra(Path::new(&big.cwd)), "mine").unwrap();
    let loses = look_at(&core, &chat(&big.id)).await.loses;
    assert!(loses.has_more_files && loses.files > 0);
    delete(&core, chat(&big.id), true).await;
    std::fs::write(zebra(Path::new(&big.cwd)), "and more").unwrap();
    ends(&core, &big.project_id).await;
    let kept = std::fs::read_to_string(zebra(&machine.kept_at("hello")));
    assert_eq!(kept.unwrap(), "and more");
    // git would look in vain for a worktree of its own, wherever in there.
    let has_copy = own_chat(&core).await;
    let at = PathBuf::from(&has_copy.cwd);
    std::fs::rename(
        machine.kept_at("hello/node_modules"),
        at.join("node_modules"),
    )
    .unwrap();
    std::fs::create_dir(at.join("wt")).unwrap();
    std::fs::write(at.join("wt/.git"), "gitdir: elsewhere").unwrap();
    // They were told so.
    while let Ok(new) = news.try_recv() {
        let is_said =
            matches!(new, BusMsg::Event(e) if matches!(e.event, Event::DeleteSettled { .. }));
        assert!(!is_said);
    }
    delete(&core, chat(&has_copy.id), true).await;
    ends(&core, &has_copy.project_id).await;
    let (_, said) = settled(&mut news).await;
    assert!(said.contains("has a copy that git knows in it"), "{said}");
    assert!(at.join("wt/.git").exists());
}

/// The folder made for a chat goes with it, if the person knows what is in
/// it.
#[tokio::test]
async fn files_in_a_chats_own_folder_are_named_before_they_go() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let empty = own_chat(&core).await;
    let project = empty.project_id.clone();
    let loses = look_at(&core, &chat(&empty.id)).await.loses;
    assert_eq!((loses.files, loses.has_more_files), (0, false));
    delete(&core, chat(&empty.id), true).await;
    ends(&core, &project).await;
    assert!(!Path::new(&empty.cwd).exists());

    let named = own_chat(&core).await;
    let folder = PathBuf::from(&named.cwd);
    std::fs::create_dir(folder.join("site")).unwrap();
    std::fs::write(folder.join("notes.md"), "mine").unwrap();
    std::fs::write(folder.join("site/index.html"), "mine").unwrap();
    assert_eq!(look_at(&core, &chat(&named.id)).await.loses.files, 2);
    let deletion = delete(&core, chat(&named.id), true).await;
    undo(&core, &deletion).await.unwrap();
    assert!(folder.join("site/index.html").exists());
    delete(&core, chat(&named.id), true).await;
    ends(&core, &project).await;
    assert!(!folder.exists() && !machine.kept().exists());

    // Its agent went on in the background, and made another one.
    let mut news = core.subscribe();
    let grows = own_chat(&core).await;
    std::fs::write(Path::new(&grows.cwd).join("one.txt"), "mine").unwrap();
    delete(&core, chat(&grows.id), true).await;
    std::fs::write(Path::new(&grows.cwd).join("two.txt"), "mine").unwrap();
    ends(&core, &project).await;
    let (_, said) = settled(&mut news).await;
    let is_said = "A chat's folder changed after you were asked, so it's kept in ";
    assert!(said.starts_with(is_said), "{said}");
    assert!(!Path::new(&grows.cwd).exists());
    assert!(machine.kept_at("hello").join("two.txt").exists());

    // As many as before, but not the same ones.
    let swaps = own_chat(&core).await;
    std::fs::write(Path::new(&swaps.cwd).join("one.txt"), "mine").unwrap();
    delete(&core, chat(&swaps.id), true).await;
    std::fs::remove_file(Path::new(&swaps.cwd).join("one.txt")).unwrap();
    std::fs::write(Path::new(&swaps.cwd).join("two.txt"), "mine").unwrap();
    ends(&core, &project).await;
    assert!(machine.kept_at("hello-2").join("two.txt").exists());

    // The same file, but now with a history of it.
    let folder = |chat: &Thread| PathBuf::from(&chat.cwd);
    let gets_git = own_chat(&core).await;
    std::fs::write(folder(&gets_git).join("one.txt"), "mine").unwrap();
    delete(&core, chat(&gets_git.id), true).await;
    git(&folder(&gets_git), &["init", "-q"]);
    ends(&core, &project).await;
    assert!(machine.kept_at("hello-3").join(".git").exists());
    let commits = own_chat(&core).await;
    std::fs::write(folder(&commits).join("one.txt"), "mine").unwrap();
    git(&folder(&commits), &["init", "-q"]);
    git(&folder(&commits), &["add", "."]);
    delete(&core, chat(&commits.id), true).await;
    git(&folder(&commits), &["commit", "-qm", "mine"]);
    ends(&core, &project).await;
    assert!(machine.kept_at("hello-4").join(".git").exists());

    // Nobody was asked about an empty one.
    let mut news = core.subscribe();
    let was_empty = own_chat(&core).await;
    delete(&core, chat(&was_empty.id), true).await;
    std::fs::write(folder(&was_empty).join("one.txt"), "mine").unwrap();
    ends(&core, &project).await;
    let (_, said) = settled(&mut news).await;
    assert!(
        said.starts_with("A chat's folder has files in it, "),
        "{said}"
    );
}

/// Old archived chats go by themselves, but not files that nobody was asked
/// about.
#[tokio::test]
async fn files_of_old_archived_chats_are_kept_and_the_person_is_told_where() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let mut news = core.subscribe();
    let mut old = Vec::new();
    for file in [None, Some("one.txt"), Some("two.txt")] {
        let mut chat = own_chat(&core).await;
        if let Some(file) = file {
            std::fs::write(Path::new(&chat.cwd).join(file), "mine").unwrap();
        }
        chat.status = ThreadStatus::Archived;
        chat.updated_at_ms = 1;
        let is_old = Event::ThreadUpdated {
            thread: chat.clone(),
        };
        core.commit(vec![is_old]).unwrap();
        old.push(chat);
    }
    core.config
        .write()
        .unwrap()
        .threads
        .delete_archived_after_days = 7;
    assert_eq!(core.delete_expired_archived().await, 3);
    assert!(old.iter().all(|chat| !Path::new(&chat.cwd).exists()));
    assert_eq!(machine.all_kept(), ["hello", "hello-2"]);
    let (_, said) = settled(&mut news).await;
    assert!(said.starts_with("A chat's folder has files in it, so it's kept in "));
    let (_, first) = said.split_once("kept in ").unwrap();
    let (first, more) = first.split_once(". ").unwrap();
    let folder = Path::new(first).parent().unwrap();
    let place = format!("1 more is kept in {}.", folder.display());
    assert_eq!(more, place);
}

/// The hourly look takes its time with those before it.
#[tokio::test]
async fn an_old_chat_that_leaves_the_archive_in_time_stays() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    core.config
        .write()
        .unwrap()
        .threads
        .delete_archived_after_days = 7;
    for _ in 0..2 {
        let mut chat = own_chat(&core).await;
        chat.status = ThreadStatus::Archived;
        chat.updated_at_ms = 1;
        core.commit(vec![Event::ThreadUpdated { thread: chat }])
            .unwrap();
    }
    let last = core.deleting.last.lock().await;
    let mut looks = Box::pin(core.delete_expired_archived());
    waits(&mut looks).await;
    let old = core.with_store(|s| s.threads()).unwrap();
    let stays = old[1].id.clone();
    let mut returns = Box::pin(core.unarchive_thread(&stays));
    waits(&mut returns).await;
    drop(last);
    let (gone, back) = tokio::join!(looks, returns);
    back.unwrap();
    assert_eq!(gone, 1);
    let there = core.load_thread(&stays).unwrap();
    assert_eq!(there.status, ThreadStatus::Idle);
    assert!(Path::new(&there.cwd).exists());
}

/// While the hourly look deletes an old chat, which takes its time.
#[tokio::test]
async fn an_old_chat_that_goes_by_itself_is_out_of_sight_first() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    core.config
        .write()
        .unwrap()
        .threads
        .delete_archived_after_days = 7;
    let project = machine.project(&core).await;
    let old = async |file: &str| {
        let id = machine.in_copy(&core, &project, file).await;
        let mut thread = core.load_thread(&id).unwrap();
        thread.status = ThreadStatus::Archived;
        thread.updated_at_ms = 1;
        core.commit(vec![Event::ThreadUpdated {
            thread: thread.clone(),
        }])
        .unwrap();
        thread
    };
    let look = || {
        let core = core.clone();
        tokio::spawn(async move { core.delete_expired_archived().await })
    };
    let gone = old("").await;
    let session = gone.native_session_id.clone().unwrap();
    let making = core.worktree_lock.lock().await;
    let looks = look();
    until("it is out of sight", || !listed(&core).contains(&gone.id)).await;
    // Nobody is told that this can be taken back, or that it was sent.
    let what = chat(&gone.id);
    let takes = Request::LookAtDelete { what };
    let err = core.handle(takes).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let message = Request::SendMessage {
        thread_id: gone.id.clone(),
        text: "Wait".into(),
        attachments: Vec::new(),
    };
    let err = core.handle(message).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    drop(making);
    assert_eq!(looks.await.unwrap(), 1);
    assert!(!is_stored(&core, &gone.id));
    // It isn't offered as one of its agent's own, which keeps its copy.
    assert!(core.is_deleted_chat(&gone.harness, &session).unwrap());
    assert!(machine.asked().is_empty() && owed(&core).is_empty());

    // A message got in at the last moment.
    let stays = old("one.txt").await;
    let making = core.worktree_lock.lock().await;
    let looks = look();
    until("it is out of sight", || !listed(&core).contains(&stays.id)).await;
    let mut wanted = stays.clone();
    wanted.status = ThreadStatus::Running;
    wanted.updated_at_ms = i64::MAX;
    core.commit(vec![Event::ThreadUpdated { thread: wanted }])
        .unwrap();
    drop(making);
    assert_eq!(looks.await.unwrap(), 0);
    assert!(listed(&core).contains(&stays.id));
    let there = core.load_thread(&stays.id).unwrap();
    assert_eq!(there.status, ThreadStatus::Idle, "nobody works in it");
    assert!(copy_of(&core, &stays.id).join("one.txt").exists());
    assert!(
        !core
            .is_deleted_chat(&stays.harness, &stays.native_session_id.unwrap())
            .unwrap()
    );

    // The person was faster, and takes it back.
    let back = old("two.txt").await;
    let deletion = delete(&core, chat(&back.id), true).await;
    assert_eq!(look().await.unwrap(), 0);
    undo(&core, &deletion).await.unwrap();
    assert!(copy_of(&core, &back.id).join("two.txt").exists());
    // Or is just about to be.
    let begins = core.deleting.begins.lock().await;
    assert_eq!(look().await.unwrap(), 0);
    drop(begins);
    assert_eq!(look().await.unwrap(), 1);
}

/// Two windows take it out of the archive, and its agent is at work already
/// when the second is let in.
#[tokio::test]
async fn a_thread_leaves_the_archive_once() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.in_copy(&core, &project, "").await;
    let mut thread = core.load_thread(&id).unwrap();
    let mut put = |status| {
        thread.status = status;
        let thread = thread.clone();
        core.commit(vec![Event::ThreadUpdated { thread }]).unwrap();
    };
    put(ThreadStatus::Archived);
    let making = core.worktree_lock.lock().await;
    let mut returns = Box::pin(core.unarchive_thread(&id));
    waits(&mut returns).await;
    put(ThreadStatus::Running);
    drop(making);
    returns.await.unwrap();
    assert_eq!(core.load_thread(&id).unwrap().status, ThreadStatus::Running);
}

/// A new daemon wouldn't know that this one hadn't said it yet.
#[tokio::test]
async fn what_is_kept_is_said_before_another_daemon_takes_over() {
    let machine = Machine::new();
    let core = machine.start(Duration::from_millis(100));
    let mut news = core.subscribe();
    let grows = own_chat(&core).await;
    delete(&core, chat(&grows.id), true).await;
    std::fs::write(Path::new(&grows.cwd).join("one.txt"), "mine").unwrap();
    core.wait_for_undo().await;
    let mut has_said = false;
    while let Ok(new) = news.try_recv() {
        has_said |=
            matches!(new, BusMsg::Event(e) if matches!(e.event, Event::DeleteSettled { .. }));
    }
    assert!(has_said && !Path::new(&grows.cwd).exists());
}

/// Whoever lets another daemon take over leaves the person their Undo.
#[tokio::test]
async fn an_open_undo_is_waited_for() {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let id = machine.chat(&core, &project, "hello").await;
    let short = Duration::from_millis(100);
    let is_free = async || {
        tokio::time::timeout(short, core.wait_for_undo())
            .await
            .is_ok()
    };
    assert!(is_free().await);
    let deletion = delete(&core, chat(&id), true).await;
    assert!(!is_free().await);
    let wait = tokio::spawn({
        let core = core.clone();
        async move { core.wait_for_undo().await }
    });
    undo(&core, &deletion).await.unwrap();
    tokio::time::timeout(HUNG, wait).await.unwrap().unwrap();
    assert_eq!(listed(&core), std::slice::from_ref(&id));
    delete(&core, chat(&id), true).await;
    assert!(!is_free().await);
    ends(&core, &project).await;
    assert!(is_free().await);
}

/// It is gone for good while git still makes its copy.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_that_is_being_made_goes_with_its_thread() {
    goes_while_its_copy_is_made(false).await;
}

/// So does the one of a folder that was added to a chat.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_added_folders_copy_that_is_being_made_goes_with_its_chat() {
    goes_while_its_copy_is_made(true).await;
}

#[cfg(unix)]
async fn goes_while_its_copy_is_made(is_added: bool) {
    let machine = Machine::new();
    let core = machine.start(FOREVER);
    let project = machine.project(&core).await;
    let repo = machine.dir.path().join("work");
    let (begun, goes_on) = (
        machine.dir.path().join("begun"),
        machine.dir.path().join("go"),
    );
    std::fs::write(repo.join(".gitattributes"), "*.slow filter=slow\n").unwrap();
    std::fs::write(repo.join("a.slow"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "slow"]);
    let waits = format!(
        "touch '{}'; while [ ! -e '{}' ]; do sleep 0.05; done; cat",
        begun.display(),
        goes_on.display()
    );
    git(&repo, &["config", "filter.slow.smudge", &waits]);
    let _lets = loft_git::programs(&repo).unwrap()[0].let_run();

    let (id, project) = if is_added {
        let make = Request::CreateChat {
            harness: HarnessId(HarnessId::FAKE.into()),
            folder: None,
            own_copy: false,
        };
        match core.handle(make).await.unwrap() {
            Response::Thread { thread } => (thread.id, thread.project_id),
            other => panic!("{other:?}"),
        }
    } else {
        (machine.chat(&core, &project, "").await, project)
    };
    let set = if is_added {
        Request::ChangeChatFolders {
            thread_id: id.clone(),
            change: loft_protocol::ChatFolderChange::Add {
                path: repo.to_string_lossy().into_owned(),
                own_copy: None,
            },
        }
    } else {
        Request::SetThreadWorkspace {
            thread_id: id.clone(),
            worktree: true,
            base: None,
        }
    };
    core.handle(set).await.unwrap();
    let send = Request::SendMessage {
        thread_id: id.clone(),
        text: "hello".into(),
        attachments: vec![],
    };
    let sends = tokio::spawn({
        let core = core.clone();
        async move { core.handle(send).await }
    });
    until("git makes it", || begun.exists()).await;
    delete(&core, chat(&id), true).await;
    let over = tokio::spawn({
        let (core, project) = (core.clone(), project.clone());
        async move { ends(&core, &project).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    std::fs::write(&goes_on, "").unwrap();
    over.await.unwrap();
    let _ = tokio::time::timeout(HUNG, sends)
        .await
        .expect("it is answered");
    assert!(!is_stored(&core, &id));
    assert_eq!(worktrees(&repo.to_string_lossy()), 1);
    let left = std::fs::read_dir(machine.dir.path().join("home/worktrees"));
    let left = left.into_iter().flatten().flatten();
    let left: Vec<_> = left
        .flat_map(|project| std::fs::read_dir(project.path()).into_iter().flatten())
        .map(|copy| copy.unwrap().file_name())
        .filter(|name| !name.to_string_lossy().contains(".removing-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
