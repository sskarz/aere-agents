// Added for Aere Agents.
use super::*;
use crate::CoreOptions;
use crate::tests::{git, thread_snapshot, verify_asks, wait_for};
use loft_harness::brought::Finder;
use loft_harness::fake::FakeHarness;
use loft_harness::{Brought, Capabilities, ProjectFiles, SessionConfig, SessionHandle, ToolImage};
use loft_protocol::{DecisionKind, Doomed, Event, FsRoot, Request};
use loft_store::Store;
use serde_json::json;
use std::sync::Mutex;
use std::time::Duration;

/// No test waits until this Undo is over.
const FOR_EVER: Duration = Duration::from_secs(3_600);

/// What a session goes on with, and where.
/// And whether it is told that its mode is nobody's pick.
type Began = (Option<String>, PathBuf, bool);

/// An agent that keeps chats, each with what was said in it.
#[derive(Default, Clone)]
struct Keeper {
    chats: Arc<Mutex<Vec<EarlierChat>>>,
    said: Arc<Mutex<Vec<Said>>>,
    /// Reading one starts its program in the chat's folder.
    runs_there: bool,
    /// Its chats don't go on in another folder.
    stays: bool,
    /// How each of its sessions began.
    sessions: Arc<Mutex<Vec<Began>>>,
    /// Those that read a chat wait here for each other.
    meet: Option<Arc<std::sync::Barrier>>,
    /// Listing fails, and why.
    fails: Arc<Mutex<Option<Fails>>>,
    /// It can delete its own copy of a chat, and those that it was asked to.
    deletes: bool,
    deleted: Arc<Mutex<Vec<String>>>,
    /// How long there is Undo, if not as long as usual.
    undo_wait: Option<Duration>,
}

#[derive(Clone, Copy)]
enum Fails {
    ListsNone,
    Slow,
    Ended,
}

impl Harness for Keeper {
    fn id(&self) -> HarnessId {
        FakeHarness.id()
    }

    fn capabilities(&self) -> Capabilities {
        FakeHarness.capabilities()
    }

    fn project_files(&self, cwd: &Path, _: &HashMap<String, String>) -> Vec<Brought> {
        let mut finder = Finder::new(cwd);
        finder.settings(&cwd.join("agent.json"), &["model"], &["servers"]);
        finder.found()
    }

    fn leaves_out(&self, _: &[Brought]) -> bool {
        !self.runs_there
    }

    fn earlier_chats(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        after: Option<&str>,
    ) -> anyhow::Result<EarlierPage> {
        if let Some(fails) = *self.fails.lock().unwrap() {
            use std::sync::mpsc::RecvTimeoutError::{Disconnected, Timeout};
            return Err(match fails {
                Fails::ListsNone => ListsNone.into(),
                Fails::Slow => anyhow::Error::from(Timeout).context("asking"),
                Fails::Ended => anyhow::Error::from(Disconnected).context("the agent ended"),
            });
        }
        let chats = self.chats.lock().unwrap().clone();
        let from: usize = after.map_or(0, |after| after.parse().unwrap());
        let next = (from + 3 < chats.len()).then(|| (from + 3).to_string());
        let chats = chats.into_iter().skip(from).take(3).collect();
        Ok(EarlierPage {
            chats,
            next,
            ..Default::default()
        })
    }

    fn earlier_chat(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        id: &str,
        _: &Path,
        _: ProjectFiles,
    ) -> anyhow::Result<Past> {
        if let Some(meet) = &self.meet {
            meet.wait();
        }
        anyhow::ensure!(id != "broken", "its file can't be read.");
        if id == "gone" {
            return Err(Gone.into());
        }
        let mut past = Past::default();
        let said = self.said.lock().unwrap().clone();
        said.into_iter().for_each(|said| past.push(said));
        Ok(past)
    }

    fn goes_on_elsewhere(&self) -> bool {
        !self.stays
    }

    fn keeps_chats(&self) -> bool {
        !self.deletes
    }

    fn deletes_chats(&self) -> bool {
        self.deletes
    }

    fn delete_chats(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        ids: &[String],
    ) -> anyhow::Result<Option<Vec<anyhow::Result<()>>>> {
        self.deleted.lock().unwrap().extend_from_slice(ids);
        Ok(self.deletes.then(|| ids.iter().map(|_| Ok(())).collect()))
    }

    fn reads_earlier_chats_in_their_folder(&self) -> bool {
        self.runs_there
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let began = (cfg.resume.clone(), cfg.cwd.clone(), cfg.left_mode);
        self.sessions.lock().unwrap().push(began);
        FakeHarness.open_session(cfg)
    }
}

struct Bench {
    _temp: tempfile::TempDir,
    dir: PathBuf,
    agent: Keeper,
    core: Arc<Core>,
}

impl Bench {
    fn new(agent: Keeper) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let core = Self::core(&dir, &agent);
        Self {
            _temp: temp,
            dir,
            agent,
            core,
        }
    }

    fn core(dir: &Path, agent: &Keeper) -> Arc<Core> {
        let paths = loft_config::Paths::new(dir.join("home"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        let home = dir.to_string_lossy().into_owned();
        let usual = CoreOptions::default().undo_wait;
        Core::new(
            Store::open(&dir.join("db.sqlite")).unwrap(),
            vec![Arc::new(agent.clone())],
            CoreOptions {
                env: Arc::new(HashMap::from([("HOME".into(), home)])),
                paths: Some(paths),
                chats_dir: dir.join("chats"),
                attachments_dir: dir.join("attachments"),
                undo_wait: agent.undo_wait.unwrap_or(usual),
                ..Default::default()
            },
        )
    }

    /// The engine started again.
    fn again(&mut self) {
        self.core = Self::core(&self.dir, &self.agent);
    }

    /// The agent has a chat in `folder`, a folder of the test's.
    fn keeps(&self, id: &str, title: &str, folder: &str) -> PathBuf {
        let folder = self.dir.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        self.agent.chats.lock().unwrap().push(EarlierChat {
            id: id.into(),
            title: title.into(),
            folder: Some(folder.to_string_lossy().into_owned()),
            updated_at_ms: Some(5_000),
            ..Default::default()
        });
        folder
    }

    fn says(&self, said: impl IntoIterator<Item = Said>) {
        self.agent.said.lock().unwrap().extend(said);
    }

    async fn page(&self, after: Option<&str>) -> EarlierPage {
        let list = Request::EarlierChats {
            harness: self.agent.id(),
            after: after.map(str::to_owned),
        };
        match self.core.handle(list).await.unwrap() {
            Response::EarlierChats { page } => page,
            other => panic!("{other:?}"),
        }
    }

    async fn titles(&self) -> Vec<String> {
        let page = self.page(None).await;
        page.chats.into_iter().map(|chat| chat.title).collect()
    }

    async fn open(&self, id: &str) -> CoreResult<Thread> {
        let open = Request::OpenEarlierChat {
            harness: self.agent.id(),
            id: id.into(),
        };
        match self.core.handle(open).await? {
            Response::Thread { thread } => Ok(thread),
            other => panic!("{other:?}"),
        }
    }

    async fn rename(&self, id: &str, title: &str) {
        let rename = Request::RenameEarlierChat {
            harness: self.agent.id(),
            id: id.into(),
            title: title.into(),
        };
        self.core.handle(rename).await.unwrap();
    }

    async fn hide(&self, id: &str, hidden: bool) {
        self.hides(id, hidden).await.unwrap();
    }

    async fn hides(&self, id: &str, hidden: bool) -> CoreResult<Response> {
        let hide = Request::HideEarlierChat {
            harness: self.agent.id(),
            id: id.into(),
            hidden,
            at_agent: true,
        };
        self.core.handle(hide).await
    }

    /// What the agent was asked to delete, once that is so many.
    async fn deleted(&self, many: usize) -> Vec<String> {
        for _ in 0..1_000 {
            let deleted = self.agent.deleted.lock().unwrap().clone();
            if deleted.len() >= many {
                return deleted;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it wasn't asked to");
    }

    /// The folders that were made for chats.
    fn made(&self) -> Vec<String> {
        let made = std::fs::read_dir(self.dir.join("chats")).into_iter();
        let made = made.flatten().map(|made| made.unwrap().file_name());
        made.map(|name| name.into_string().unwrap()).collect()
    }

    async fn send(&self, thread: &Thread) {
        let send = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "Go on".into(),
            attachments: Vec::new(),
        };
        self.core.handle(send).await.unwrap();
    }

    fn items(&self, thread: &Thread) -> Vec<Item> {
        thread_snapshot(&self.core, &thread.id).2
    }

    fn threads(&self) -> usize {
        self.core.with_store(|s| s.threads()).unwrap().len()
    }
}

fn person(text: &str) -> Said {
    let body = ItemBody::UserMessage {
        text: text.into(),
        attachments: Vec::new(),
        from: None,
    };
    Said::new(body, None)
}

fn reply(text: &str, at_ms: i64) -> Said {
    Said::new(
        ItemBody::AssistantMessage { text: text.into() },
        Some(at_ms),
    )
}

fn text(item: &Item) -> &str {
    match &item.body {
        ItemBody::UserMessage { text, .. }
        | ItemBody::AssistantMessage { text }
        | ItemBody::Notice { text, .. } => text,
        ItemBody::ToolCall { title, .. } => title,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_chat_opens_with_what_was_said_and_goes_on_in_its_session() {
    let bench = Bench::new(Keeper::default());
    let folder = bench.keeps("a", "Login page", "site");
    let mut step = Said::new(
        ItemBody::ToolCall {
            tool: "Read".into(),
            tool_kind: loft_protocol::ToolKind::FileRead,
            title: "logo.png".into(),
            input: json!({}),
            output: None,
            is_error: false,
            images: Vec::new(),
        },
        None,
    );
    step.result = Some(ToolResult {
        output: "read".into(),
        images: vec![ToolImage {
            mime: "image/png".into(),
            data: "AAAA".into(),
        }],
        ..Default::default()
    });
    bench.says([
        person("Fix it"),
        reply("Looking", 1_000),
        step,
        person("And now?"),
        reply("Done", 2_000),
    ]);
    bench.page(None).await;
    let thread = bench.open("a").await.unwrap();
    assert_eq!(thread.title, "Login page");
    assert_eq!(Path::new(&thread.cwd), folder);
    let project = bench.core.project(&thread.project_id).unwrap();
    assert!(bench.core.is_chats(&project));
    // Whatever mode it ran in before, that isn't this chat's.
    assert!(thread.harness_sessions[HarnessId::FAKE].left_mode);

    let (_, turns, items, _) = thread_snapshot(&bench.core, &thread.id);
    let words: Vec<_> = items.iter().map(text).collect();
    assert_eq!(words, ["Fix it", "Looking", "logo.png", "And now?", "Done"]);
    let of_turn = |n: usize| {
        items
            .iter()
            .filter(|i| i.turn_id.as_ref() == Some(&turns[n].id))
            .count()
    };
    assert_eq!((turns.len(), of_turn(0), of_turn(1)), (2, 3, 2));
    assert_eq!(turns[1].ended_at_ms, Some(5_000));
    let ItemBody::ToolCall { output, images, .. } = &items[2].body else {
        panic!()
    };
    assert_eq!(output.as_deref(), Some("read"));
    assert_eq!(std::fs::read(&images[0].path).unwrap(), [0, 0, 0]);

    bench.send(&thread).await;
    wait_for(&bench.core, &thread.id, |_, turns| {
        turns.len() == 3 && turns[2].status.is_terminal()
    })
    .await;
    let sessions = bench.agent.sessions.lock().unwrap().clone();
    assert_eq!(sessions, [(Some("a".into()), folder, true)]);
    // What was there before isn't said to the agent again.
    let items = bench.items(&thread);
    assert_eq!(text(&items[5]), "Go on");
    assert!(
        !items
            .iter()
            .any(|item| matches!(item.body, ItemBody::Handoff { .. }))
    );
}

#[tokio::test]
async fn a_chat_that_is_here_already_is_opened_and_not_made_twice() {
    // Both read it before either has it here.
    let bench = Bench::new(Keeper {
        meet: Some(Arc::new(std::sync::Barrier::new(2))),
        ..Default::default()
    });
    bench.keeps("a", "Login page", "site");
    bench.says([person("Fix it")]);
    bench.page(None).await;
    let (one, other) = tokio::join!(bench.open("a"), bench.open("a"));
    let one = one.unwrap();
    assert_eq!((&one.id, bench.threads()), (&other.unwrap().id, 1));
    let chats = bench.page(None).await.chats;
    assert_eq!(chats[0].thread.as_ref(), Some(&one.id));
    // Out of the archive too.
    let archive = Request::ArchiveThread {
        thread_id: one.id.clone(),
        force: true,
    };
    bench.core.handle(archive).await.unwrap();
    let again = bench.open("a").await.unwrap();
    assert_eq!(
        (again.id, again.status),
        (one.id, loft_protocol::ThreadStatus::Idle)
    );
}

#[tokio::test]
async fn only_a_chat_on_the_agents_list_is_opened_named_or_hidden() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("a", "Login page", "site");
    let harness = bench.agent.id();
    // Not listed yet, and never listed.
    assert_eq!(bench.open("a").await.unwrap_err().code, ErrorCode::NotFound);
    bench.page(None).await;
    for request in [
        Request::OpenEarlierChat {
            harness: harness.clone(),
            id: "--x".into(),
        },
        Request::RenameEarlierChat {
            harness: harness.clone(),
            id: "--x".into(),
            title: "x".into(),
        },
        Request::HideEarlierChat {
            harness,
            id: "--x".into(),
            hidden: true,
            at_agent: true,
        },
    ] {
        let refused = bench.core.handle(request).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound);
    }
    assert_eq!(bench.threads(), 0);
    assert!(bench.agent.sessions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_chat_has_the_best_name_there_is() {
    let mut bench = Bench::new(Keeper::default());
    for (id, title) in [
        ("a", "Login page"),
        ("b", "New session - 2026-12-25T08:50:01.910Z"),
        ("c", "Can you please write a haiku about rain into rain.txt"),
        ("d", "claude-code-7763"),
    ] {
        bench.keeps(id, title, "site");
    }
    bench.agent.chats.lock().unwrap()[2].is_message = true;
    let haiku = "Write a haiku about rain into rain.txt";
    assert_eq!(bench.titles().await, ["Login page", "", haiku]);
    let rest = bench.page(Some("3")).await;
    assert_eq!((rest.chats[0].title.as_str(), rest.next), ("", None));
    // The person's own, kept over a restart; taken back by an empty one.
    bench.rename("a", " My\nlogin ").await;
    bench.rename("b", "b").await;
    bench.rename("b", "").await;
    bench.again();
    assert_eq!(bench.titles().await, ["My login", "", haiku]);
    // As a thread, the thread's.
    let thread = bench.open("a").await.unwrap();
    assert_eq!(thread.title, "My login");
    bench.rename("a", "Sign in").await;
    assert_eq!(bench.core.load_thread(&thread.id).unwrap().title, "Sign in");
    assert_eq!(bench.titles().await[0], "Sign in");
}

#[tokio::test]
async fn a_hidden_chat_comes_back_with_undo_only() {
    let mut bench = Bench::new(Keeper::default());
    bench.keeps("a", "One", "site");
    bench.keeps("b", "Two", "site");
    bench.page(None).await;
    bench.hide("a", true).await;
    assert_eq!(bench.titles().await, ["Two"]);
    bench.hide("a", false).await;
    assert_eq!(bench.titles().await, ["One", "Two"]);
    // Deleted here as a thread, it isn't on the agent's list either.
    let thread = bench.open("a").await.unwrap();
    let folder = PathBuf::from(&thread.cwd);
    let delete = Request::DeleteThread {
        thread_id: thread.id,
    };
    bench.core.handle(delete).await.unwrap();
    bench.again();
    assert_eq!(bench.titles().await, ["Two"]);
    assert!(folder.is_dir(), "the person's folder is never deleted");
}

/// As in today's app: what the person deletes goes for good, at the agent too.
#[tokio::test]
async fn a_deleted_chat_goes_at_its_agent_too_once_undo_is_over() {
    let bench = Bench::new(Keeper {
        deletes: true,
        undo_wait: Some(Duration::ZERO),
        ..Default::default()
    });
    for id in ["a", "b", "c"] {
        bench.keeps(id, id, "site");
    }
    assert!(bench.page(None).await.deletes_copies);
    // Straight from the list.
    bench.hide("a", true).await;
    assert_eq!(bench.open("a").await.unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(bench.deleted(1).await, ["a"]);
    let late = bench.hides("a", false).await.unwrap_err();
    assert_eq!(late.code, ErrorCode::NotFound, "it is too late for Undo");
    assert_eq!(bench.titles().await, ["b", "c"]);
    // And one that was opened here.
    let thread_id = bench.open("b").await.unwrap().id;
    let delete = Request::Delete {
        what: Doomed::Thread { thread_id },
        told: Default::default(),
        keep_copies: true,
    };
    bench.core.handle(delete).await.unwrap();
    assert_eq!(bench.deleted(2).await, ["a", "b"]);
    assert_eq!(bench.titles().await, ["c"]);
    assert!(bench.dir.join("site").is_dir());
}

#[tokio::test]
async fn an_agent_is_asked_nothing_while_there_is_undo() {
    let bench = Bench::new(Keeper {
        deletes: true,
        undo_wait: Some(FOR_EVER),
        ..Default::default()
    });
    bench.keeps("a", "One", "site");
    bench.keeps("b", "Two", "site");
    bench.page(None).await;
    let over = |id: &str, deletion| {
        let key = (bench.agent.id(), id.to_owned());
        let core = bench.core.clone();
        async move { core.undo_is_over(key, deletion).await }
    };
    let asked = || bench.agent.deleted.lock().unwrap().clone();
    bench.hide("a", true).await;
    bench.hide("a", false).await;
    over("a", 1).await;
    assert_eq!((asked(), bench.titles().await.len()), (vec![], 2));
    // Deleted once more, the first time doesn't end the second one's Undo.
    bench.hide("a", true).await;
    over("a", 1).await;
    assert_eq!((asked(), bench.titles().await.len()), (vec![], 1));
    bench.hide("a", false).await;
    bench.hide("b", true).await;
    over("b", 3).await;
    assert_eq!(asked(), ["b"]);
    assert_eq!(bench.titles().await, ["One"]);
}

/// It tells the person that the agent keeps its own copy.
#[tokio::test]
async fn an_older_window_only_takes_one_off_the_list() {
    let mut bench = Bench::new(Keeper {
        deletes: true,
        ..Default::default()
    });
    bench.keeps("a", "One", "site");
    bench.page(None).await;
    let says = json!({
        "op": "hide_earlier_chat", "harness": HarnessId::FAKE, "id": "a", "hidden": true,
    });
    let hide: Request = serde_json::from_value(says).unwrap();
    bench.core.handle(hide).await.unwrap();
    assert!(bench.core.chats_that_go().is_empty());
    bench.again();
    assert_eq!(bench.titles().await, [""; 0]);
    bench.hide("a", false).await;
    assert_eq!(bench.titles().await, ["One"]);
}

#[tokio::test]
async fn one_that_was_opened_meanwhile_isnt_deleted_from_the_list() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("a", "One", "site");
    bench.page(None).await;
    bench.open("a").await.unwrap();
    let refused = bench.hides("a", true).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(bench.titles().await, ["One"]);
}

#[tokio::test]
async fn a_chat_that_is_a_thread_set_aside_is_neither_listed_nor_opened() {
    let bench = Bench::new(Keeper {
        undo_wait: Some(FOR_EVER),
        ..Default::default()
    });
    bench.keeps("a", "One", "site");
    assert!(!bench.page(None).await.deletes_copies);
    let thread = bench.open("a").await.unwrap();
    let delete = Request::Delete {
        what: Doomed::Thread {
            thread_id: thread.id.clone(),
        },
        told: Default::default(),
        keep_copies: true,
    };
    let Response::Deletion { deletion } = bench.core.handle(delete).await.unwrap() else {
        panic!("it asks nothing");
    };
    assert_eq!(bench.titles().await, [""; 0]);
    assert_eq!(bench.open("a").await.unwrap_err().code, ErrorCode::NotFound);
    let undo = Request::UndoDelete { id: deletion.id };
    bench.core.handle(undo).await.unwrap();
    assert_eq!(bench.titles().await, ["One"]);
    assert_eq!(bench.open("a").await.unwrap().id, thread.id);
}

#[tokio::test]
async fn an_engine_that_stops_leaves_the_deletion_to_the_next_one() {
    let mut bench = Bench::new(Keeper {
        deletes: true,
        undo_wait: Some(FOR_EVER),
        ..Default::default()
    });
    bench.keeps("a", "One", "site");
    bench.keeps("b", "Two", "site");
    bench.page(None).await;
    bench.hide("a", true).await;
    // Killed, it has deleted nothing.
    bench.again();
    bench.core.spawn_deletions().await.unwrap();
    assert!(bench.agent.deleted.lock().unwrap().is_empty());
    assert_eq!(bench.titles().await, ["One", "Two"]);
    bench.hide("b", true).await;
    bench.core.shutdown().await;
    bench.again();
    let late = bench.hides("b", false).await.unwrap_err();
    assert_eq!(late.code, ErrorCode::NotFound);
    bench.core.spawn_deletions().await.unwrap();
    assert_eq!(*bench.agent.deleted.lock().unwrap(), ["b"]);
    assert_eq!(bench.titles().await, ["One"]);
}

#[tokio::test]
async fn an_archived_projects_thread_stays_in_the_archive() {
    let bench = Bench::new(Keeper::default());
    let site = bench.keeps("a", "Login page", "site");
    let mut thread = crate::tests::new_thread(&bench.core, &site).await;
    thread.native_session_id = Some("a".into());
    let event = Event::ThreadUpdated {
        thread: thread.clone(),
    };
    bench.core.commit(vec![event]).unwrap();
    let archive = Request::ArchiveThread {
        thread_id: thread.id.clone(),
        force: true,
    };
    bench.core.handle(archive).await.unwrap();
    let put = |archived| Request::ArchiveProject {
        project_id: thread.project_id.clone(),
        archived,
    };
    bench.core.handle(put(true)).await.unwrap();
    bench.page(None).await;
    let refused = bench.open("a").await.unwrap_err();
    assert_eq!(refused.message, crate::named_projects::ARCHIVED);
    let status = || bench.core.load_thread(&thread.id).unwrap().status;
    assert_eq!(status(), ThreadStatus::Archived);
    bench.core.handle(put(false)).await.unwrap();
    assert_eq!(bench.open("a").await.unwrap().id, thread.id);
    assert_eq!(status(), ThreadStatus::Idle);
}

#[tokio::test]
async fn a_folder_is_made_only_for_a_chat_that_has_none() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("a", "One", "site");
    bench.keeps("gone", "Two", "site");
    bench.page(None).await;
    bench.open("a").await.unwrap();
    assert_eq!(bench.made(), [""; 0]);
    let new = bench.open("gone").await.unwrap();
    assert_eq!(bench.made(), [new.id.as_str()]);
}

/// What a project of the person's may start in a folder, a chat there may not.
#[tokio::test]
async fn a_projects_yes_is_none_for_a_chat_in_the_same_folder() {
    let bench = Bench::new(Keeper {
        runs_there: true,
        ..Default::default()
    });
    let site = bench.keeps("a", "One", "site");
    let settings = json!({ "servers": { "x": "run me" } }).to_string();
    std::fs::write(site.join("agent.json"), &settings).unwrap();
    bench.says([person("Hello")]);
    let thread = crate::tests::new_thread(&bench.core, &site).await;
    let full = Request::SetPermissionMode {
        thread_id: thread.id.clone(),
        mode: Some(loft_protocol::PermissionMode::FullAccess),
        id: None,
        agent: None,
    };
    bench.core.handle(full).await.unwrap();
    bench.page(None).await;
    let chat = bench.open("a").await.unwrap();
    let words = text(&bench.items(&chat)[0]).to_owned();
    assert!(
        words.starts_with("What was said before isn't shown"),
        "{words}"
    );
}

#[tokio::test]
async fn what_we_asked_is_no_chat_and_a_chats_own_folder_says_nothing() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("asked", "Title this", "home/private/ask");
    let id = uuid::Uuid::new_v4();
    bench.keeps("ours", "Ours", &format!("chats/{id}"));
    bench.keeps(
        "todays",
        "Today's",
        &format!(".aere/chats/aere-agent-chat-{id}"),
    );
    let chats = bench.page(None).await.chats;
    let shown: Vec<_> = chats
        .iter()
        .map(|chat| (chat.id.as_str(), chat.own_folder))
        .collect();
    assert_eq!(shown, [("ours", true), ("todays", true)]);
    for (folder, own) in [
        (format!("/a/{id}"), false),
        ("/a/aere-agent-chat-notes".into(), false),
        (format!("/a/aere-agent-chat-{id}/site"), false),
        ("/chats/site".into(), false),
        (format!("/chats/{id}"), true),
        (format!("/a/aere-agent-chat-{id}"), false),
        (format!("/tmp/aere-agent-chat-{id}"), true),
    ] {
        assert_eq!(
            is_own_folder(Path::new(&folder), &["/chats".into(), "/tmp".into()]),
            own,
            "{folder}"
        );
    }
}

#[tokio::test]
async fn a_folder_that_is_gone() {
    let bench = Bench::new(Keeper::default());
    let id = uuid::Uuid::new_v4();
    let own = bench.keeps("own", "Own", &format!(".aere/chats/aere-agent-chat-{id}"));
    let elsewhere = bench.keeps("else", "Else", &format!("x/aere-agent-chat-{id}"));
    let site = bench.keeps("site", "Site", "site");
    for folder in [&own, &elsewhere, &site] {
        std::fs::remove_dir(folder).unwrap();
    }
    bench.page(None).await;
    // The one that was made for the chat alone is made again.
    assert_eq!(Path::new(&bench.open("own").await.unwrap().cwd), own);
    assert!(own.is_dir());
    for (id, folder) in [("else", elsewhere), ("site", site)] {
        let thread = bench.open(id).await.unwrap();
        let expected = bench.dir.join("chats").join(thread.id.as_str());
        assert_eq!(Path::new(&thread.cwd), expected);
        assert!(expected.is_dir() && !folder.exists());
        assert_eq!(thread.native_session_id.as_deref(), Some(id));
    }
}

/// It is in the folder it ran in as if the person had picked that one.
#[cfg(unix)]
#[tokio::test]
async fn a_chat_keeps_the_folder_it_ran_in() {
    let bench = Bench::new(Keeper::default());
    let site = bench.keeps("site", "Site", "site");
    let link = bench.dir.join("link");
    std::os::unix::fs::symlink(&site, &link).unwrap();
    bench.keeps("link", "Link", "link");
    let id = uuid::Uuid::new_v4();
    bench.keeps("own", "Own", &format!("chats/{id}"));
    bench.keeps("private", "Private", "home/private/kept");
    let next = bench.page(None).await.next;
    bench.page(next.as_deref()).await;
    let its = Some(site.to_string_lossy().into_owned());
    let mut threads = Vec::new();
    for id in ["site", "link"] {
        let thread = bench.open(id).await.unwrap();
        assert_eq!((&thread.folder, &Some(thread.cwd.clone())), (&its, &its));
        threads.push(thread);
    }
    assert_eq!(bench.open("own").await.unwrap().folder, None);
    // Where the keys are, no agent works.
    let private = bench.open("private").await.unwrap();
    assert_eq!(private.folder, None);
    assert!(Path::new(&private.cwd).starts_with(bench.dir.join("chats")));
    // Another folder in its place isn't the one that was opened.
    std::fs::rename(&site, bench.dir.join("moved")).unwrap();
    std::os::unix::fs::symlink(bench.dir.join("home"), &site).unwrap();
    for thread in &threads {
        assert!(bench.core.check_place(thread).is_err());
    }
}

#[tokio::test]
async fn a_chat_that_cant_go_on_elsewhere_is_a_new_one() {
    let bench = Bench::new(Keeper {
        stays: true,
        ..Default::default()
    });
    bench.says([person("Hello")]);
    let site = bench.keeps("a", "Site", "site");
    bench.keeps("b", "Shop", "shop");
    std::fs::remove_dir(site).unwrap();
    bench.page(None).await;
    let thread = bench.open("a").await.unwrap();
    assert_eq!(
        text(&bench.items(&thread)[0]),
        "Couldn't reopen that chat: the folder it ran in can't be found. This is a new one."
    );
    assert_eq!(thread.native_session_id, None);
    let thread = bench.open("b").await.unwrap();
    assert_eq!(text(&bench.items(&thread)[0]), "Hello");
}

#[tokio::test]
async fn a_chat_that_cant_be_had_is_a_new_one_that_says_why() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("gone", "Gone", "site");
    bench.keeps("broken", "Broken", "site");
    bench.page(None).await;
    for (id, why) in [
        ("gone", "Fake doesn't have this chat any more"),
        ("broken", "its file can't be read"),
    ] {
        let thread = bench.open(id).await.unwrap();
        let items = bench.items(&thread);
        let expected = format!("Couldn't reopen that chat: {why}. This is a new one.");
        assert_eq!((items.len(), text(&items[0])), (1, expected.as_str()));
        assert_eq!(
            (thread.title.as_str(), thread.native_session_id),
            ("New thread", None)
        );
        assert_eq!(
            Path::new(&thread.cwd),
            bench.dir.join("chats").join(thread.id.as_str())
        );
    }
}

#[tokio::test]
async fn an_agent_isnt_started_among_files_nobody_allowed() {
    let agent = Keeper {
        runs_there: true,
        ..Default::default()
    };
    let bench = Bench::new(agent);
    let settings = json!({ "servers": { "x": "run me" } }).to_string();
    for (id, folder) in [("a", "one"), ("b", "one"), ("c", "two")] {
        let folder = bench.keeps(id, id, folder);
        std::fs::write(folder.join("agent.json"), &settings).unwrap();
    }
    bench.says([person("Hello")]);
    bench.page(None).await;
    let first = bench.open("a").await.unwrap();
    let words = text(&bench.items(&first)[0]).to_owned();
    assert!(
        words.starts_with("What was said before isn't shown here"),
        "{words}"
    );
    assert_eq!(first.native_session_id.as_deref(), Some("a"));
    // The person is asked with the first message. A yes counts in this
    // folder, for its other chats too, and in no other.
    bench.send(&first).await;
    wait_for(&bench.core, &first.id, |thread, _| {
        thread.status == loft_protocol::ThreadStatus::WaitingApproval
    })
    .await;
    let card = thread_snapshot(&bench.core, &first.id).3.remove(0);
    let yes = Request::RespondRequest {
        thread_id: first.id.clone(),
        request_id: card.id,
        decision: DecisionKind::AllowOnce,
        reply: None,
    };
    bench.core.handle(yes).await.unwrap();
    wait_for(&bench.core, &first.id, |_, turns| {
        turns[0].status.is_terminal()
    })
    .await;
    let other = bench.open("b").await.unwrap();
    assert_eq!(text(&bench.items(&other)[0]), "Hello");
    let elsewhere = bench.open("c").await.unwrap();
    assert_ne!(text(&bench.items(&elsewhere)[0]), "Hello");
    bench.send(&elsewhere).await;
    wait_for(&bench.core, &elsewhere.id, |thread, _| {
        thread.status == loft_protocol::ThreadStatus::WaitingApproval
    })
    .await;
}

/// Chats outside projects have a folder each, and a yes to one's checks is
/// for that one.
#[tokio::test]
async fn a_yes_to_a_folders_checks_holds_only_there() {
    let bench = Bench::new(Keeper::default());
    for (id, folder) in [("a", "one"), ("b", "one"), ("c", "two")] {
        let config = bench.keeps(id, id, folder).join(".aere-agents");
        std::fs::create_dir_all(&config).unwrap();
        let check = "[[verify]]\nname = 'Test'\ncommand = 'echo ok'\n";
        std::fs::write(config.join("config.toml"), check).unwrap();
    }
    bench.page(None).await;
    let first = bench.open("a").await.unwrap();
    let other = bench.open("b").await.unwrap();
    let elsewhere = bench.open("c").await.unwrap();
    for thread in [&first, &other, &elsewhere] {
        assert_eq!(verify_asks(&bench.core, thread, None).await, ["echo ok"]);
    }
    let yes = Request::AllowCommands {
        project_id: first.project_id.clone(),
        commands: vec!["echo ok".into()],
        thread_id: Some(first.id.clone()),
    };
    bench.core.handle(yes).await.unwrap();
    assert!(verify_asks(&bench.core, &first, None).await.is_empty());
    assert!(verify_asks(&bench.core, &other, None).await.is_empty());
    assert_eq!(
        verify_asks(&bench.core, &elsewhere, None).await,
        ["echo ok"]
    );
}

#[tokio::test]
async fn a_chat_nobody_named_is_called_by_its_first_message() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("a", "", "site");
    bench.says([
        reply("Hi", 1_000),
        person("Please fix the login page"),
        person("And now?"),
    ]);
    bench.page(None).await;
    let thread = bench.open("a").await.unwrap();
    assert_eq!(
        thread.title,
        first_words::title("Please fix the login page")
    );
    assert_ne!(thread.title, "New thread");
}

#[tokio::test]
async fn a_chat_with_more_than_is_kept_says_so() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("a", "Long", "site");
    let most = loft_harness::earlier::MOST_ITEMS;
    bench.says((0..=most).map(|n| person(&n.to_string())));
    bench.page(None).await;
    let thread = bench.open("a").await.unwrap();
    let items = bench.core.with_store(|s| s.items(&thread.id)).unwrap();
    assert_eq!(items.len(), most + 1);
    let first: Vec<_> = items.iter().take(2).map(text).collect();
    assert_eq!(first, ["The beginning of this chat isn't shown here.", "1"]);
}

#[tokio::test]
async fn an_agent_that_doesnt_list_them_says_why() {
    let bench = Bench::new(Keeper::default());
    for (fails, code, why) in [
        (
            Fails::ListsNone,
            ErrorCode::Unsupported,
            "Fake doesn't list its earlier chats.",
        ),
        (
            Fails::Slow,
            ErrorCode::Harness,
            "Fake didn't answer in time. Try again, or check it's signed in.",
        ),
        (
            Fails::Ended,
            ErrorCode::Harness,
            "Couldn't get the chats: the agent ended",
        ),
    ] {
        *bench.agent.fails.lock().unwrap() = Some(fails);
        let list = Request::EarlierChats {
            harness: bench.agent.id(),
            after: None,
        };
        let refused = bench.core.handle(list).await.unwrap_err();
        assert_eq!(refused.code, code);
        // (The last one goes on as the standard library says it.)
        assert!(refused.message.starts_with(why), "{}", refused.message);
    }
}

/// Another window may be further down the list.
#[tokio::test]
async fn what_was_listed_stays_when_the_list_begins_again() {
    let bench = Bench::new(Keeper::default());
    for n in 0..5 {
        bench.keeps(&n.to_string(), "Chat", "site");
    }
    let first = bench.page(None).await;
    bench.page(first.next.as_deref()).await;
    bench.page(None).await;
    assert!(bench.open("4").await.is_ok());
}

#[tokio::test]
async fn chats_removed_with_their_project_dont_come_back() {
    let bench = Bench::new(Keeper::default());
    let site = bench.keeps("a", "Login page", "site");
    let mut thread = crate::tests::new_thread(&bench.core, &site).await;
    thread.native_session_id = Some("a".into());
    let event = Event::ThreadUpdated {
        thread: thread.clone(),
    };
    bench.core.commit(vec![event]).unwrap();
    assert_eq!(bench.titles().await.len(), 1);
    let remove = Request::RemoveProject {
        project_id: thread.project_id,
    };
    bench.core.handle(remove).await.unwrap();
    assert_eq!(bench.titles().await, [""; 0]);
}

#[tokio::test]
async fn a_deleted_chat_leaves_nothing_in_the_repository_it_worked_in() {
    let bench = Bench::new(Keeper::default());
    let repo = bench.keeps("a", "Login page", "site");
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    bench.page(None).await;
    let thread = bench.open("a").await.unwrap();
    bench.send(&thread).await;
    wait_for(&bench.core, &thread.id, |_, turns| {
        turns
            .last()
            .is_some_and(|turn| turn.checkpoint_after.is_some())
    })
    .await;
    let refs = || {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .arg("for-each-ref")
            .output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    assert!(refs().contains(thread.id.as_str()));
    let delete = Request::DeleteThread {
        thread_id: thread.id.clone(),
    };
    bench.core.handle(delete).await.unwrap();
    assert_eq!(refs(), "");
}

#[tokio::test]
async fn a_chat_in_the_home_folder_doesnt_show_the_apps_own_files() {
    let bench = Bench::new(Keeper::default());
    bench.keeps("a", "Home", "");
    std::fs::write(bench.dir.join("notes.txt"), "mine").unwrap();
    let key = bench.dir.join("home/private/app.key");
    std::fs::write(&key, "secret").unwrap();
    bench.page(None).await;
    let thread = bench.open("a").await.unwrap();
    let root = FsRoot::Thread(thread.id.clone());
    assert!(bench.core.resolve(&root, "notes.txt").is_ok());
    for inside in ["home/private", "home/private/app.key", "home/private/none"] {
        assert!(bench.core.resolve(&root, inside).is_err(), "{inside}");
    }
    let shown = |path: &Path| {
        bench
            .core
            .file_for_remote(&path.to_string_lossy())
            .is_some()
    };
    // Nor does that one chat open all of the person's home to a browser
    // elsewhere: what is under it isn't the chat's alone.
    assert!(!shown(&bench.dir.join("notes.txt")));
    assert!(!shown(&key));
    let policy = crate::RemotePolicy {
        allow_terminal: false,
        allow_browser: true,
    };
    let is_open = |root: &FsRoot| {
        let list = Request::ListDir {
            root: root.clone(),
            rel_path: String::new(),
        };
        let write = Request::WriteFile {
            root: root.clone(),
            rel_path: ".profile".into(),
            content: "run me".into(),
        };
        let checks = [list, write].map(|req| bench.core.check_remote(&req, &policy).is_ok());
        assert_eq!(checks[0], checks[1]);
        checks[0]
    };
    assert!(!is_open(&root));
    // Nor by another way to it.
    bench.keeps("up", "Up", "x/..");
    let site = bench.keeps("b", "Site", "site");
    std::fs::write(site.join("page.html"), "mine").unwrap();
    bench.page(None).await;
    let up = bench.open("up").await.unwrap();
    assert!(!is_open(&FsRoot::Thread(up.id)) && !shown(&bench.dir.join("notes.txt")));
    let thread = bench.open("b").await.unwrap();
    assert!(shown(&site.join("page.html")));
    assert!(is_open(&FsRoot::Thread(thread.id)));
    // Unless it is a project of theirs.
    let home = bench.dir.to_string_lossy().into_owned();
    bench.core.add_project(home, None).unwrap();
    assert!(is_open(&root) && shown(&bench.dir.join("notes.txt")));
    assert!(!shown(&key));
}
