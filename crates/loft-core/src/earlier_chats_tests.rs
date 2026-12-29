// Added for Aere Agents.
use super::*;
use crate::CoreOptions;
use crate::tests::{git, thread_snapshot, wait_for};
use loft_harness::brought::Finder;
use loft_harness::fake::FakeHarness;
use loft_harness::{Brought, Capabilities, ProjectFiles, SessionConfig, SessionHandle, ToolImage};
use loft_protocol::{DecisionKind, FsRoot, Request};
use loft_store::Store;
use serde_json::json;
use std::sync::Mutex;

/// An agent that keeps chats, each with what was said in it.
#[derive(Default, Clone)]
struct Keeper {
    chats: Arc<Mutex<Vec<EarlierChat>>>,
    said: Arc<Mutex<Vec<Said>>>,
    /// Reading one starts its program in the chat's folder.
    runs_there: bool,
    /// How each of its sessions began: what it goes on with, and where.
    sessions: Arc<Mutex<Vec<(Option<String>, PathBuf)>>>,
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
        let chats = self.chats.lock().unwrap().clone();
        let from: usize = after.map_or(0, |after| after.parse().unwrap());
        let next = (from + 3 < chats.len()).then(|| (from + 3).to_string());
        let chats = chats.into_iter().skip(from).take(3).collect();
        Ok(EarlierPage { chats, next })
    }

    fn earlier_chat(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        id: &str,
        _: &Path,
        _: ProjectFiles,
    ) -> anyhow::Result<Past> {
        anyhow::ensure!(id != "broken", "its file can't be read.");
        if id == "gone" {
            return Err(Gone.into());
        }
        let mut past = Past::default();
        let said = self.said.lock().unwrap().clone();
        said.into_iter().for_each(|said| past.push(said));
        Ok(past)
    }

    fn reads_earlier_chats_in_their_folder(&self) -> bool {
        self.runs_there
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let began = (cfg.resume.clone(), cfg.cwd.clone());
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
        Core::new(
            Store::open(&dir.join("db.sqlite")).unwrap(),
            vec![Arc::new(agent.clone())],
            CoreOptions {
                env: Arc::new(HashMap::from([("HOME".into(), home)])),
                paths: Some(paths),
                chats_dir: dir.join("chats"),
                attachments_dir: dir.join("attachments"),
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
        let hide = Request::HideEarlierChat {
            harness: self.agent.id(),
            id: id.into(),
            hidden,
        };
        self.core.handle(hide).await.unwrap();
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
    assert_eq!(sessions, [(Some("a".into()), folder)]);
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
    let bench = Bench::new(Keeper::default());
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
    bench.again();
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
    assert_eq!(bench.titles().await, ["Two"]);
    assert!(folder.is_dir(), "the person's folder is never deleted");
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
    ] {
        assert_eq!(
            is_own_folder(Path::new(&folder), Path::new("/chats")),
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
    assert!(shown(&bench.dir.join("notes.txt")));
    assert!(!shown(&key));
}
