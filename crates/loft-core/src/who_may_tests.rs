// Changed for Aere Agents.
// Added for Aere Agents.
//! Every request there is, from each kind of caller, against the list people
//! read (`docs/who-may.md`). The person's own program, which may make them
//! all, is in `crates/loftd/tests/who_may.rs`.

use crate::agent_role::SessionKey;
use crate::devices::fake::{FakeBackend, FakeEvent};
use crate::project_tests::{call, coordinator, newest_thread};
use crate::sites::Wanted;
use crate::tests::{agent_of, answer_agent, git, new_thread, thread_snapshot, wait_for};
use crate::{AgentPass, Core, CoreOptions, CoreResult, RemotePolicy};
use loft_harness::fake::FakeHarness;
use loft_protocol::{
    Automation, AutomationId, AutomationSpec, DecisionKind, DeviceApp, DeviceSetting, ErrorCode,
    Event, HarnessId, ItemBody, ModelInfo, PermissionMode, Request, RequestKind, RequestStatus,
    Response, RuntimeRequest, Schedule, StartedBy, Thread, ThreadRole, ThreadStatus,
};
use loft_store::Store;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// What `docs/who-may.md` says about a request.
struct Row {
    agent: &'static str,
    elsewhere: &'static str,
}

/// The rows of the page's tables of requests.
fn page() -> BTreeMap<&'static str, Row> {
    let (_, tables) = include_str!("../../../docs/who-may.md")
        .split_once("\n## Every request\n")
        .unwrap();
    let mut rows = BTreeMap::new();
    for line in tables.lines().filter(|l| l.starts_with("| `")) {
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        let [op, agent, elsewhere, _note] = cells[..] else {
            panic!("not a row of four: {line}");
        };
        let row = Row { agent, elsewhere };
        assert!(rows.insert(op.trim_matches('`'), row).is_none(), "{line}");
    }
    rows
}

/// One of every request, and some that ask for too much, as JSON with
/// `$NAMES` where a test puts its own things.
fn samples(which: &str) -> Vec<Value> {
    let all: Value =
        serde_json::from_str(include_str!("../../loft-protocol/testdata/requests.json")).unwrap();
    all[which].as_array().unwrap().clone()
}

fn op(sample: &Value) -> &str {
    sample["op"].as_str().unwrap()
}

/// `sample` with each `$NAME` in `with` replaced.
fn request(sample: &Value, with: &[(&str, String)]) -> Request {
    let mut text = sample.to_string();
    for (name, value) in with {
        let quoted = Value::String(value.clone()).to_string();
        text = text.replace(name, quoted.trim_matches('"'));
    }
    assert!(!text.contains('$'), "a name nobody filled in: {text}");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// The page, the samples and the code know the same requests. The code's
/// own list is the one serde gives for a request it doesn't know.
#[test]
fn every_request_is_on_the_page_once() {
    let unknown = serde_json::from_value::<Request>(json!({ "op": "no_such_request" }))
        .unwrap_err()
        .to_string();
    let (_, known) = unknown.split_once("expected one of ").unwrap();
    let mut known: Vec<&str> = known.split(", ").map(|n| n.trim_matches('`')).collect();
    known.sort_unstable();
    assert!(known.len() > 100, "{unknown}");
    assert_eq!(page().into_keys().collect::<Vec<_>>(), known);
    let samples = samples("requests");
    let mut sampled: Vec<&str> = samples.iter().map(op).collect();
    sampled.sort_unstable();
    assert_eq!(sampled, known);
}

struct Fixture {
    core: Arc<Core>,
    dir: tempfile::TempDir,
    /// The agent's thread, one it started, another of its project, and one
    /// of another project.
    me: Thread,
    child: Thread,
    sibling: Thread,
    other: Thread,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let (here, there) = (path("here"), path("there"));
        // No browser is started for what the requests ask of one.
        let mut config = loft_config::Config::default();
        // What an agent suggests is looked at too.
        config.threads.suggest_next = true;
        config.browser.executable = Some(
            path("home")
                .join("no-such-browser")
                .to_string_lossy()
                .into_owned(),
        );
        // It counts as set up.
        let program = path("home").join("codex");
        std::fs::write(&program, "").unwrap();
        config.harness.codex.path = program.to_string_lossy().into_owned();
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![
                Arc::new(FakeHarness),
                Arc::new(Another("another")),
                Arc::new(Another(HarnessId::CODEX)),
            ],
            CoreOptions {
                config,
                paths: Some(loft_config::Paths::new(path("home"))),
                projects_dir: path("projects"),
                chats_dir: path("chats"),
                scratch_dir: path("scratch"),
                attachments_dir: path("attachments"),
                secrets_dir: path("secrets"),
                worktrees_dir: path("worktrees"),
                flush_interval: Duration::from_millis(20),
                ..Default::default()
            },
        );
        let me = new_thread(&core, &here).await;
        let sibling = new_thread(&core, &here).await;
        let other = new_thread(&core, &there).await;
        let Response::Thread { thread: child } = core
            .handle(Request::SpawnThread {
                from: me.id.clone(),
                prompt: "look".into(),
                title: None,
                harness: None,
                model: None,
                effort: None,
                permission_mode: Some(PermissionMode::ReadOnly),
                worktree: false,
                top_level: false,
                chat: false,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        Self {
            core,
            dir,
            me,
            child,
            sibling,
            other,
        }
    }

    /// `sample` about `thread`, its project and things of that project.
    async fn about(&self, sample: &Value, thread: &Thread) -> Request {
        let path = |p: &str| {
            let path = loft_config::canonicalize(self.dir.path()).unwrap().join(p);
            path.to_string_lossy().into_owned()
        };
        let mut with = vec![
            ("$THREAD", thread.id.to_string()),
            ("$PROJECTS", path("projects")),
            ("$PROJECT", thread.project_id.to_string()),
            ("$FOLDER", path("here")),
            ("$OUTSIDE", path("home")),
        ];
        let text = sample.to_string();
        if text.contains("$AUTOMATION") {
            with.push(("$AUTOMATION", self.automation(thread).await));
        }
        if text.contains("$SECRET") {
            with.push(("$SECRET", self.secret(&path("secrets"))));
        }
        request(sample, &with)
    }

    /// A new automation of the person's, in `thread`'s project.
    async fn automation(&self, thread: &Thread) -> String {
        let spec = samples("requests")
            .into_iter()
            .find(|s| op(s) == "save_automation")
            .unwrap();
        let save = request(&spec, &[("$PROJECT", thread.project_id.to_string())]);
        self.core.handle(save).await.unwrap();
        let Response::Json { value } = self.core.handle(Request::ListAutomations).await.unwrap()
        else {
            panic!()
        };
        let all = value.as_array().unwrap();
        let newest = all
            .iter()
            .filter(|a| a["project_id"] == json!(thread.project_id))
            .max_by_key(|a| a["created_at_ms"].as_i64())
            .unwrap();
        newest["id"].as_str().unwrap().to_owned()
    }

    /// A file as `request_secret` leaves one.
    fn secret(&self, dir: &str) -> String {
        let path = Path::new(dir).join(format!("{}test", crate::secrets::EPHEMERAL_PREFIX));
        std::fs::write(&path, "x").unwrap();
        path.to_string_lossy().into_owned()
    }

    async fn mode(&self, mode: PermissionMode) {
        self.core
            .handle(Request::SetPermissionMode {
                thread_id: self.me.id.clone(),
                mode: Some(mode),
                id: None,
                agent: None,
            })
            .await
            .unwrap();
    }

    /// Say no to the first thing the agent's thread asks the person.
    async fn say_no(&self, asked_about: &std::cell::Cell<bool>) {
        let me = &self.me.id;
        let asked = loop {
            let (_, _, _, requests) = thread_snapshot(&self.core, me);
            let open = requests
                .into_iter()
                .find(|r| r.status == RequestStatus::Open);
            match open {
                Some(asked) => break asked,
                None => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        };
        // Before the answer is sent: what waits for it may go on first.
        asked_about.set(true);
        let answer = match asked.kind {
            RequestKind::Secret => Request::SubmitSecret {
                thread_id: me.clone(),
                request_id: asked.id,
                value: None,
            },
            _ => Request::RespondRequest {
                thread_id: me.clone(),
                request_id: asked.id,
                decision: DecisionKind::Deny,
                reply: None,
            },
        };
        self.core.handle(answer).await.unwrap();
    }

    /// What comes of an agent's request.
    async fn agent(&self, req: Request, agent: &crate::AgentPass) -> Got {
        let what = format!("{req:?}");
        let asked = std::cell::Cell::new(false);
        let answer = self.core.handle_agent(req, agent);
        tokio::pin!(answer);
        let answer = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::select! {
                answer = &mut answer => answer,
                () = self.say_no(&asked) => answer.await,
            }
        });
        match answer.await.unwrap_or_else(|_| panic!("no answer: {what}")) {
            _ if asked.get() => Got::Asked,
            Err(e) if e.code == ErrorCode::Forbidden => Got::Refused,
            // How it is told of what it may not even know is there.
            Err(e)
                if e.message.starts_with("no such automation in this")
                    || e.message.starts_with("thread not found among those") =>
            {
                Got::Refused
            }
            _ => Got::Through,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Got {
    Refused,
    /// The person was asked (and said no).
    Asked,
    /// It was looked at as asked (what it names may still not be there).
    Through,
}

/// Every request from an agent, about its own thread, one it started,
/// another of its project and one of another project: it gets what the page
/// says, whether its thread asks for everything or has full access.
#[tokio::test]
async fn every_request_is_answered_as_the_page_says() {
    let f = Fixture::new().await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let page = page();
    for mode in [PermissionMode::AskAll, PermissionMode::FullAccess] {
        f.mode(mode).await;
        let ask = match mode {
            PermissionMode::FullAccess => Got::Through,
            _ => Got::Asked,
        };
        for sample in samples("requests") {
            use Got::{Refused, Through};
            let op = op(&sample);
            // Its own, one it started, its project's, another project's.
            let expected = match page[op].agent {
                "no" => [Refused; 4],
                "yes" => [Through; 4],
                "own" => [Through, Refused, Refused, Refused],
                "own, asks" => [Got::Asked, Refused, Refused, Refused],
                "project" => [Through, Through, Through, Refused],
                "project, asks" => [ask, ask, ask, Refused],
                word => panic!("{op}: the page doesn't explain `{word}`"),
            };
            for (thread, expected) in [&f.me, &f.child, &f.sibling, &f.other]
                .into_iter()
                .zip(expected)
            {
                let req = f.about(&sample, thread).await;
                let what = format!("{req:?} ({mode:?})");
                assert_eq!(f.agent(req, &agent).await, expected, "{what}");
            }
        }
    }
}

/// Only this computer's desktop app checks for a newer Aere Agents, not an
/// agent or a browser elsewhere.
#[tokio::test]
async fn only_the_desktop_app_checks_for_updates() {
    let f = Fixture::new().await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let policy = RemotePolicy {
        allow_terminal: true,
        allow_browser: true,
    };
    for req in [
        Request::UpdateStatus,
        Request::CheckForUpdates { automatic: false },
    ] {
        assert_eq!(f.agent(req.clone(), &agent).await, Got::Refused);
        let remote = f.core.check_remote(&req, &policy);
        assert!(matches!(
            remote,
            Err(err) if err.code == ErrorCode::Forbidden
        ));
        let local = f.core.handle_local(req).await.unwrap();
        assert!(matches!(local, Response::UpdateCheck { .. }));
    }
}

/// The same requests once its session is over: none is answered.
#[tokio::test]
async fn a_key_is_good_for_nothing_after_its_session() {
    let f = Fixture::new().await;
    let (key, agent) = agent_of(&f.core, &f.me.id);
    let (next, _) = agent_of(&f.core, &f.me.id);
    let (old, new) = (key.expose().to_owned(), next.expose().to_owned());
    assert_ne!(old, new);
    assert!(f.core.agent_with_key(&old).is_some());
    let over = agent.over();
    drop(key);
    tokio::time::timeout(Duration::from_secs(5), over)
        .await
        .expect("its connections are told");
    assert!(f.core.agent_with_key(&old).is_none());
    for sample in samples("requests") {
        let req = f.about(&sample, &f.me).await;
        let what = format!("{req:?}");
        assert_eq!(f.agent(req, &agent).await, Got::Refused, "{what}");
    }
    // The thread's next session has nothing to do with it.
    let now = f.core.agent_with_key(&new).unwrap();
    assert_eq!(now.thread(), &f.me.id);
    // Nor is a part of a key, or nothing, a key.
    for not in ["", " ", &new[1..], &new[..new.len() - 1]] {
        assert!(f.core.agent_with_key(not).is_none(), "{not:?}");
    }
}

/// A session that ends while the person is asked: their yes comes too late.
#[tokio::test]
async fn a_yes_after_the_session_allows_nothing() {
    let f = Fixture::new().await;
    let (key, agent) = agent_of(&f.core, &f.me.id);
    f.mode(PermissionMode::AskAll).await;
    let id = f.automation(&f.me).await;
    let delete = f.core.handle_agent(
        Request::DeleteAutomation {
            id: loft_protocol::AutomationId(id.clone()),
        },
        &agent,
    );
    let (deleted, ()) = tokio::join!(delete, async {
        crate::tests::wait_for(&f.core, &f.me.id, |t, _| {
            t.status == loft_protocol::ThreadStatus::WaitingApproval
        })
        .await;
        drop(key);
        crate::tests::answer_agent(&f.core, &f.me.id, DecisionKind::AllowOnce).await;
    });
    assert_eq!(deleted.unwrap_err().code, ErrorCode::Forbidden);
    let Response::Json { value } = f.core.handle(Request::ListAutomations).await.unwrap() else {
        panic!()
    };
    assert!(value.to_string().contains(&id), "{value}");
}

/// Every request from a browser on another computer.
#[tokio::test]
async fn a_browser_elsewhere_may_do_what_the_page_says() {
    let f = Fixture::new().await;
    let page = page();
    let policy = |allow_terminal, allow_browser| RemotePolicy {
        allow_terminal,
        allow_browser,
    };
    let everything = policy(true, true);
    let refused = |r: CoreResult<()>| matches!(r, Err(e) if e.code == ErrorCode::Forbidden);
    for sample in samples("requests") {
        let op = op(&sample);
        let req = f.about(&sample, &f.me).await;
        let may = |policy: &RemotePolicy| !refused(f.core.check_remote(&req, policy));
        // With neither switch, only the browser's, only the terminal's.
        let got = [
            may(&policy(false, false)),
            may(&policy(false, true)),
            may(&policy(true, false)),
            may(&everything),
        ];
        let expected = match page[op].elsewhere {
            "no" => [false; 4],
            "yes" | "limits" => [true; 4],
            "browser" => [false, true, false, true],
            "terminal" => [false, false, true, true],
            word => panic!("{op}: the page doesn't explain `{word}`"),
        };
        assert_eq!(got, expected, "{req:?}");
    }
    // Past the limits, whatever is switched on.
    let too_far = samples("too_far");
    for sample in &too_far {
        let req = f.about(sample, &f.me).await;
        assert!(refused(f.core.check_remote(&req, &everything)), "{req:?}");
    }
    let mut limited: Vec<&str> = page
        .iter()
        .filter(|(_, row)| row.elsewhere == "limits")
        .map(|(op, _)| *op)
        .collect();
    // Their limits are in their notes.
    limited.extend(["device_app", "change_agent"]);
    limited.sort_unstable();
    let mut tried: Vec<&str> = too_far.iter().map(op).collect();
    tried.sort_unstable();
    tried.dedup();
    assert_eq!(tried, limited);
}

/// Who is asking comes from the key, not from what the request says.
#[tokio::test]
async fn an_agent_cannot_ask_as_another_thread() {
    let f = Fixture::new().await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let from = Some(f.other.id.clone());
    let thread_id = f.other.id.clone();
    for req in [
        Request::ReadThread {
            thread_id: thread_id.clone(),
            detail: Default::default(),
            from: from.clone(),
        },
        Request::ThreadOutcome {
            thread_id: thread_id.clone(),
            from: from.clone(),
        },
        Request::GetDiff {
            thread_id,
            scope: loft_protocol::DiffScope::WorkingTree,
            from,
        },
    ] {
        let what = format!("{req:?}");
        assert_eq!(f.agent(req, &agent).await, Got::Refused, "{what}");
    }
    // Left out, it isn't the person.
    let read = |thread: &Thread| Request::ReadThread {
        thread_id: thread.id.clone(),
        detail: Default::default(),
        from: None,
    };
    assert_eq!(f.agent(read(&f.sibling), &agent).await, Got::Through);
    assert_eq!(f.agent(read(&f.other), &agent).await, Got::Refused);
}

/// Chats are all kept in one built-in project, but have nothing to do with
/// each other.
#[tokio::test]
async fn a_chats_agent_cannot_read_other_chats() {
    let f = Fixture::new().await;
    let chat = || async {
        let Response::Thread { thread } = f
            .core
            .handle(Request::CreateChat {
                harness: HarnessId(HarnessId::FAKE.into()),
                folder: None,
                own_copy: false,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        thread
    };
    let (mine, theirs) = (chat().await, chat().await);
    assert_eq!(mine.project_id, theirs.project_id);
    let (_key, agent) = agent_of(&f.core, &mine.id);
    let read = |thread: &Thread| Request::ReadThread {
        thread_id: thread.id.clone(),
        detail: Default::default(),
        from: None,
    };
    assert_eq!(f.agent(read(&mine), &agent).await, Got::Through);
    assert_eq!(f.agent(read(&theirs), &agent).await, Got::Refused);
}

/// A thread of the same project's, made of `from`.
fn spawn(from: &Thread) -> Request {
    Request::SpawnThread {
        from: from.id.clone(),
        prompt: "look".into(),
        title: None,
        harness: None,
        model: None,
        effort: None,
        permission_mode: None,
        worktree: false,
        top_level: false,
        chat: false,
    }
}

fn thread_in(answer: CoreResult<Response>) -> Thread {
    match answer {
        Ok(Response::Thread { thread } | Response::Forked { thread, .. }) => thread,
        other => panic!("{other:?}"),
    }
}

fn automation_in(answer: CoreResult<Response>) -> Automation {
    match answer {
        Ok(Response::Automation { automation }) => automation,
        other => panic!("{other:?}"),
    }
}

/// An automation of `thread`'s project. It is off: only what a test asks
/// for runs.
fn automation(thread: &Thread, mode: Option<PermissionMode>) -> AutomationSpec {
    AutomationSpec {
        name: "Nightly".into(),
        prompt: "check the build".into(),
        project_id: thread.project_id.clone(),
        schedule: Schedule::Interval { minutes: 60 },
        enabled: false,
        harness: Some(HarnessId(HarnessId::FAKE.into())),
        model: None,
        effort: None,
        permission_mode: mode,
        worktree: false,
        reuse_thread: false,
    }
}

fn save(id: Option<&AutomationId>, spec: AutomationSpec) -> Request {
    Request::SaveAutomation {
        id: id.cloned(),
        spec,
        from: None,
    }
}

/// Words with a reference to `thread` as the person's `@` makes one.
fn naming(thread: &Thread) -> String {
    use loft_protocol::thread_ref::{CLOSE, ID, OPEN};
    format!("Look at\n{OPEN}T{ID}{}{CLOSE}", thread.id.as_str())
}

/// The first message of `thread`.
fn first_message(core: &Core, thread: &Thread) -> String {
    let (_, _, items, _) = thread_snapshot(core, &thread.id);
    items
        .iter()
        .find_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

impl Fixture {
    /// Nothing runs in `thread` any more.
    async fn at_rest(&self, thread: &Thread) {
        wait_for(&self.core, &thread.id, |t, _| {
            !matches!(
                t.status,
                ThreadStatus::Running | ThreadStatus::WaitingApproval
            )
        })
        .await;
    }

    /// Ask as the agent, with the person saying yes. Also what they read.
    async fn with_a_yes(
        &self,
        req: Request,
        agent: &crate::AgentPass,
    ) -> (CoreResult<Response>, RuntimeRequest) {
        let me = &agent.thread().clone();
        tokio::join!(self.core.handle_agent(req, agent), async {
            answer_agent(&self.core, me, DecisionKind::AllowOnce).await;
            let (_, _, _, requests) = thread_snapshot(&self.core, me);
            requests.into_iter().next_back().unwrap()
        })
    }
}

/// For a thread an agent starts, the person is asked about the project's
/// setup however often they said yes.
#[tokio::test]
async fn a_thread_an_agent_starts_asks_about_its_setup_each_time() {
    let f = Fixture::new().await;
    let repo = f.dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".aere-agents")).unwrap();
    std::fs::write(
        repo.join(".aere-agents/config.toml"),
        "[worktree]\nsetup = \"echo > ran.txt\"\n",
    )
    .unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "."],
        // Whatever this computer signs its own commits with.
        &["-c", "commit.gpgsign=false", "commit", "-qm", "setup"],
    ] {
        git(&repo, args);
    }
    let project = new_thread(&f.core, &repo).await.project_id;
    let me = coordinator(&f.core, &project).await;
    let (_key, agent) = agent_of(&f.core, &me.id);
    let ran = |t: &Thread| {
        let (now, _, _, _) = thread_snapshot(&f.core, &t.id);
        Path::new(&now.cwd).join("ran.txt").exists()
    };
    let works_on = f.core.works_on(&me);
    let allowed = || f.core.setup_approved(&works_on, "echo > ran.txt");
    for decision in [DecisionKind::AllowOnce, DecisionKind::Deny] {
        // Also with the agent left to its own habits.
        let unset = Request::SetPermissionMode {
            thread_id: me.id.clone(),
            mode: (decision == DecisionKind::Deny).then_some(PermissionMode::Auto),
            id: None,
            agent: None,
        };
        f.core.handle(unset).await.unwrap();
        let apart = json!({ "agent": "codex", "task": "look", "workplace": "own_copy" });
        let started = call(&f.core, &agent, "start_thread", apart).await;
        assert!(!started.is_error, "{}", started.text);
        let child = newest_thread(&f.core, &project);
        wait_for(&f.core, &child.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        assert!(!ran(&child));
        let (_, _, _, requests) = thread_snapshot(&f.core, &child.id);
        let answer = Request::RespondRequest {
            thread_id: child.id.clone(),
            request_id: requests[0].id.clone(),
            decision,
            reply: None,
        };
        // One that couldn't be written down is given again.
        f.core
            .with_store(|s| {
                s.life.fails_once(0);
                Ok(())
            })
            .unwrap();
        assert!(f.core.handle(answer.clone()).await.is_err());
        f.core.handle(answer).await.unwrap();
        f.at_rest(&child).await;
        assert_eq!(ran(&child), decision == DecisionKind::AllowOnce);
        if decision == DecisionKind::AllowOnce {
            assert!(!allowed(), "a yes for this thread is for no other");
            // One the person gave for the project isn't for an agent's.
            f.core.approve_setup(&works_on, "echo > ran.txt");
            assert!(allowed());
        }
    }
}

/// An automation an agent changed goes on in the thread of its last run only
/// if that one gives it no more than the agent has.
#[tokio::test]
async fn an_agents_automation_gets_no_more_from_the_thread_it_goes_on_in() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AskAll).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    for (had, goes_on) in [
        (PermissionMode::FullAccess, false),
        (PermissionMode::AskAll, true),
    ] {
        let mut spec = automation(&f.me, Some(had));
        spec.reuse_thread = true;
        let made = automation_in(f.core.handle(save(None, spec.clone())).await);
        let run = || Request::RunAutomation {
            id: made.id.clone(),
        };
        let first = thread_in(f.core.handle(run()).await);
        f.at_rest(&first).await;
        spec.prompt = "the agent's own words".into();
        // None picked is the automatic one: more than the agent has.
        spec.permission_mode = None;
        let more = f
            .core
            .handle_agent(save(Some(&made.id), spec.clone()), &agent);
        assert_eq!(more.await.unwrap_err().code, ErrorCode::Forbidden);
        spec.permission_mode = Some(PermissionMode::AskAll);
        let (saved, _) = f.with_a_yes(save(Some(&made.id), spec), &agent).await;
        let saved = automation_in(saved);
        assert_eq!(saved.spec.permission_mode, Some(PermissionMode::AskAll));
        let mut after = thread_in(f.core.handle(run()).await);
        assert_eq!(after.permission_mode, Some(PermissionMode::AskAll));
        assert_eq!(after.id == first.id, goes_on, "{had:?}");
        f.at_rest(&after).await;
        // The person gives that thread more, or perhaps more: it is for what
        // they do there.
        let mine = loft_protocol::ModeInfo {
            id: Some("mine".into()),
            ..Default::default()
        };
        f.core.set_modes(&after.harness, vec![mine]);
        for (mode, id) in [
            (Some(PermissionMode::FullAccess), None),
            (None, Some("mine")),
        ] {
            f.core
                .handle(Request::SetPermissionMode {
                    thread_id: after.id.clone(),
                    mode,
                    id: id.map(str::to_owned),
                    agent: None,
                })
                .await
                .unwrap();
            let next = thread_in(f.core.handle(run()).await);
            assert_ne!(after.id, next.id, "{mode:?}");
            assert_eq!(next.permission_mode, Some(PermissionMode::AskAll));
            f.at_rest(&next).await;
            after = next;
        }
        // One with the person's own words goes on wherever they let it.
        let mut spec = saved.spec.clone();
        spec.prompt = "the person's own words".into();
        automation_in(f.core.handle(save(Some(&made.id), spec)).await);
        for (mode, id, words) in [
            (Some(PermissionMode::AcceptEdits), None, "accept-edits"),
            (None, Some("mine"), "permissions of its own"),
        ] {
            f.core
                .handle(Request::SetPermissionMode {
                    thread_id: after.id.clone(),
                    mode,
                    id: id.map(str::to_owned),
                    agent: None,
                })
                .await
                .unwrap();
            let theirs = thread_in(f.core.handle(run()).await);
            assert_eq!(theirs.id, after.id);
            f.at_rest(&theirs).await;
            // What the person reads is what that thread runs with.
            let (ran, asked) = f.with_a_yes(run(), &agent).await;
            f.at_rest(&thread_in(ran)).await;
            let said = asked.detail["decision_reason"].as_str().unwrap();
            for part in ["thread of its last run", "fake-model", words] {
                assert!(said.contains(part), "{part}: {said}");
            }
            assert!(!said.contains("read-only"), "{said}");
        }
    }
}

/// [`FakeHarness`] as another agent.
struct Another(&'static str);

impl loft_harness::Harness for Another {
    fn id(&self) -> HarnessId {
        HarnessId(self.0.into())
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        FakeHarness.capabilities()
    }

    fn open_session(
        &self,
        cfg: loft_harness::SessionConfig,
    ) -> anyhow::Result<loft_harness::SessionHandle> {
        FakeHarness.open_session(cfg)
    }

    fn list_models(
        &self,
        _env: &std::collections::HashMap<String, String>,
        _binary: Option<std::path::PathBuf>,
    ) -> anyhow::Result<loft_harness::Offered> {
        Ok(loft_harness::Offered {
            models: vec![model("asked anew")],
            ..Default::default()
        })
    }
}

fn model(id: &str) -> ModelInfo {
    serde_json::from_value(json!({ "id": id, "display_name": id })).unwrap()
}

/// What an agent hears of the agents set up here: neither the person's
/// account nor where the program is, and it has none asked anew.
#[tokio::test]
async fn an_agent_hears_little_of_the_agents_set_up() {
    let f = Fixture::new().await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let another = HarnessId("another".into());
    let status = json!({
        "installed": true,
        "path": "/somewhere/another",
        "version": "1.0",
        "auth": { "signed_in": true, "account": "somebody" },
    });
    crate::lock(&f.core.harness_status_cache).insert(
        another.0.clone(),
        (
            std::time::Instant::now(),
            serde_json::from_value(status).unwrap(),
        ),
    );
    let probe = Request::ProbeHarness {
        harness: another.clone(),
    };
    match f.core.handle_agent(probe, &agent).await.unwrap() {
        Response::HarnessStatus { status } => {
            assert_eq!(status.version.as_deref(), Some("1.0"));
            assert_eq!((status.path, status.auth), (None, None));
        }
        other => panic!("{other:?}"),
    }
    let first_model = async |by_the_person: bool| {
        let list = Request::ListModels {
            harness: another.clone(),
            refresh: true,
        };
        let answer = match by_the_person {
            true => f.core.handle(list).await,
            false => f.core.handle_agent(list, &agent).await,
        };
        match answer.unwrap() {
            Response::Models { models, .. } => models[0].id.clone(),
            other => panic!("{other:?}"),
        }
    };
    crate::lock(&f.core.models).insert(another.0.clone(), vec![model("known")]);
    crate::lock(&f.core.models_listed).insert(another.0.clone());
    assert_eq!(first_model(false).await, "known");
    assert_eq!(first_model(true).await, "asked anew");
}

/// A thread whose mode is unset is taken to ask. Another agent is told so,
/// rather than left to what it does by itself.
#[tokio::test]
async fn another_agent_is_told_its_mode() {
    let f = Fixture::new().await;
    f.at_rest(&f.me).await;
    let to_another = || {
        let mut req = spawn(&f.me);
        if let Request::SpawnThread { harness, .. } = &mut req {
            *harness = Some(HarnessId("another".into()));
        }
        req
    };
    // Nobody picked one yet: the agent's own automatic mode. For an agent it
    // starts that is the most, not left to that one.
    let auto = Some(PermissionMode::Auto);
    let same = thread_in(f.core.handle(spawn(&f.me)).await);
    assert_eq!((same.permission_mode, same.mode_open), (auto, false));
    let other = thread_in(f.core.handle(to_another()).await);
    assert_eq!((other.permission_mode, other.mode_open), (auto, false));
    let unset = Request::SetPermissionMode {
        thread_id: f.me.id.clone(),
        mode: None,
        id: None,
        agent: None,
    };
    f.core.handle(unset).await.unwrap();
    let same = thread_in(f.core.handle(spawn(&f.me)).await);
    assert_eq!((same.permission_mode, same.mode_open), (None, false));
    let other = thread_in(f.core.handle(to_another()).await);
    assert_eq!(other.permission_mode, Some(PermissionMode::AskAll));
}

/// What an agent writes that arrives as a message names no thread for the
/// person, by whatever way it goes. What they wrote themselves stays.
#[tokio::test]
async fn an_agents_words_name_no_thread() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AskAll).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let named = naming(&f.other);
    let names = |text: &str| loft_protocol::thread_ref::ids(text).count() > 0;
    assert!(names(&named));
    let lead = coordinator(&f.core, &f.me.project_id).await;
    let (_lead_key, lead) = agent_of(&f.core, &lead.id);
    let started = json!({ "agent": "codex", "task": named, "title": "Look" });
    let started = call(&f.core, &lead, "start_thread", started).await;
    assert!(!started.is_error, "{}", started.text);
    let child = newest_thread(&f.core, &f.me.project_id);
    wait_for(&f.core, &child.id, |_, turns| !turns.is_empty()).await;
    assert!(first_message(&f.core, &child).contains("Look at"));
    assert!(!names(&first_message(&f.core, &child)));

    let mut spec = automation(&f.me, Some(PermissionMode::AskAll));
    spec.prompt = named.clone();
    let (made, _) = f.with_a_yes(save(None, spec.clone()), &agent).await;
    assert!(!names(&automation_in(made).spec.prompt));
    // One of the person's, of which the agent changes something else.
    let theirs = automation_in(f.core.handle(save(None, spec.clone())).await);
    spec.schedule = Schedule::Interval { minutes: 30 };
    let (changed, _) = f
        .with_a_yes(save(Some(&theirs.id), spec.clone()), &agent)
        .await;
    assert_eq!(automation_in(changed).spec.prompt, spec.prompt);
    spec.prompt.push('!');
    let (changed, _) = f.with_a_yes(save(Some(&theirs.id), spec), &agent).await;
    assert!(!names(&automation_in(changed).spec.prompt));
    // What it suggests the person say next is theirs once they send it.
    f.at_rest(&f.sibling).await;
    let line = named.lines().last().unwrap();
    f.core
        .handle(Request::Steer {
            thread_id: f.sibling.id.clone(),
            text: format!("suggest:{line}"),
            attachments: Vec::new(),
            reply: None,
        })
        .await
        .unwrap();
    wait_for(&f.core, &f.sibling.id, |t, _| t.suggestion.is_some()).await;
    let suggested = f.core.load_thread(&f.sibling.id).unwrap().suggestion;
    let suggested = suggested.unwrap();
    assert!(
        suggested.contains(line) && !names(&suggested),
        "{suggested}"
    );
}

/// An automation whose agent isn't set up any more can still go, and an
/// agent in full access leaves the person's mode as it is.
#[tokio::test]
async fn an_automation_of_an_agent_that_is_gone_can_be_deleted() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AskAll).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let made = automation_in(f.core.handle(save(None, automation(&f.me, None))).await);
    let mut gone = made.clone();
    gone.spec.harness = Some(HarnessId("gone".into()));
    f.core
        .commit(vec![Event::AutomationUpdated { automation: gone }])
        .unwrap();
    let delete = Request::DeleteAutomation { id: made.id };
    let (deleted, asked) = f.with_a_yes(delete, &agent).await;
    deleted.unwrap();
    assert!(asked.detail.to_string().contains("with gone"), "{asked:?}");

    f.mode(PermissionMode::FullAccess).await;
    let mut spec = automation(&f.me, None);
    let made = automation_in(f.core.handle(save(None, spec.clone())).await);
    spec.prompt.push('!');
    let saved = f.core.handle_agent(save(Some(&made.id), spec), &agent);
    let saved = automation_in(saved.await);
    assert_eq!(saved.spec.permission_mode, None);
}

/// The person reads what they say yes to: all of what decides how much it
/// may do, on lines of its own, and how much of the prompt isn't shown.
#[tokio::test]
async fn the_person_is_told_what_an_automation_does() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AcceptEdits).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let mut spec = automation(&f.me, Some(PermissionMode::AcceptEdits));
    spec.name = format!("Harmless”\n\n{}", "x".repeat(500));
    spec.prompt = format!("\u{202e}\u{e0041}\u{200b}{}", "p".repeat(4997));
    spec.model = Some("some-model".into());
    spec.effort = Some("some-effort".into());
    spec.worktree = true;
    spec.enabled = true;
    let (_, asked) = f.with_a_yes(save(None, spec), &agent).await;
    assert!(!asked.title.contains('\n'));
    assert!(asked.title.chars().count() < 150, "{}", asked.title);
    let said = asked.detail["decision_reason"].as_str().unwrap();
    for part in [
        "Every",
        "in a new thread",
        "fake",
        "some-model",
        "some-effort",
        "accept-edits",
        "worktree",
        "5000",
        "ppp",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains(loft_protocol::unseen), "{said:?}");
}

/// An automation that changed while the person looked at it isn't the one
/// they said yes to.
#[tokio::test]
async fn a_yes_is_for_the_automation_that_was_shown() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AskAll).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let mut spec = automation(&f.me, Some(PermissionMode::AskAll));
    let made = automation_in(f.core.handle(save(None, spec.clone())).await);
    let id = made.id.clone();
    for req in [
        Request::RunAutomation { id: id.clone() },
        Request::DeleteAutomation { id: id.clone() },
        save(Some(&id), automation(&f.me, Some(PermissionMode::AskAll))),
    ] {
        spec.prompt.push('!');
        let what = format!("{req:?}");
        let (got, ()) = tokio::join!(f.core.handle_agent(req, &agent), async {
            wait_for(&f.core, &f.me.id, |t, _| {
                t.status == ThreadStatus::WaitingApproval
            })
            .await;
            f.core.handle(save(Some(&id), spec.clone())).await.unwrap();
            answer_agent(&f.core, &f.me.id, DecisionKind::AllowOnce).await;
        });
        assert_eq!(got.unwrap_err().code, ErrorCode::Conflict, "{what}");
        let kept = f.core.with_store(|s| s.automation(&id)).unwrap().unwrap();
        assert_eq!(kept.spec.prompt, spec.prompt, "{what}");
    }
}

/// It knows its project's automations and those it made, and changes no
/// other, whatever project it says that one is in.
#[tokio::test]
async fn an_agent_knows_only_its_own_projects_automations() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::FullAccess).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let ours = automation_in(
        f.core
            .handle(save(None, automation(&f.sibling, None)))
            .await,
    );
    let theirs = automation_in(f.core.handle(save(None, automation(&f.other, None))).await);
    // One it made, that the person has since moved to another project.
    let own = save(None, automation(&f.me, None));
    let own = automation_in(f.core.handle_agent(own, &agent).await);
    f.core
        .handle(save(Some(&own.id), automation(&f.other, None)))
        .await
        .unwrap();
    let listed = f.core.handle_agent(Request::ListAutomations, &agent).await;
    let Ok(Response::Json { value }) = listed else {
        panic!("{listed:?}")
    };
    let has = |a: &Automation| value.to_string().contains(&a.id.0);
    assert!(has(&ours) && has(&own) && !has(&theirs), "{value}");
    let taken = save(Some(&theirs.id), automation(&f.me, None));
    assert_eq!(f.agent(taken, &agent).await, Got::Refused);
    let there = save(None, automation(&f.other, None));
    assert_eq!(f.agent(there, &agent).await, Got::Refused);
}

/// A thread the person made from the agent's is theirs, not one it started.
#[tokio::test]
async fn a_persons_fork_is_not_the_agents() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AskAll).await;
    f.at_rest(&f.me).await;
    let fork = thread_in(
        f.core
            .handle(Request::ForkThread {
                thread_id: f.me.id.clone(),
                harness: None,
                share_workspace: true,
                at_turn: None,
            })
            .await,
    );
    let Some(ThreadRole::Thread {
        number, started_by, ..
    }) = fork.role
    else {
        panic!("{fork:?}")
    };
    assert_eq!(started_by, StartedBy::Person);
    assert_ne!(Some(number), f.me.number());
}

/// Chats are in one folder, but the pages an agent opens there are its own
/// chat's.
#[tokio::test]
async fn a_chats_pages_open_only_its_own_files() {
    let f = Fixture::new().await;
    let chat = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: None,
        own_copy: false,
    };
    let chat = thread_in(f.core.handle(chat).await);
    let roots = async |t: &Thread| f.core.drive_options(Some(t)).await.file_roots;
    let its = loft_config::canonicalize(&chat.cwd).unwrap();
    assert_eq!(roots(&chat).await, [its]);
    // In a project: the project's.
    let project = f.core.with_store(|s| s.project(&f.me.project_id));
    let folder = project.unwrap().unwrap().root_path;
    assert!(roots(&f.me).await.contains(&folder.into()));
}

/// A core with a phone of the person's plugged in and a simulator, and a
/// thread's agent there.
async fn with_devices() -> (
    Arc<Core>,
    Thread,
    (SessionKey, AgentPass),
    [Arc<FakeBackend>; 2],
    tempfile::TempDir,
) {
    use loft_protocol::DevicePlatform;
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(FakeBackend::phone("FAKE-USB", false));
    let simulator = Arc::new(FakeBackend::new(DevicePlatform::Ios, Duration::ZERO));
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(loft_config::Paths::new(dir.path())),
            flush_interval: Duration::from_millis(20),
            device_backends: vec![phone.clone(), simulator.clone()],
            ..Default::default()
        },
    );
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let me = new_thread(&core, &work).await;
    let agent = agent_of(&core, &me.id);
    (core, me, agent, [phone, simulator], dir)
}

/// The person's phone is asked about, a simulator isn't.
#[tokio::test]
async fn a_phone_is_asked_about_and_the_answer_holds_as_long_as_it_says() {
    let (core, me, (_key, agent), [phone, simulator], _dir) = with_devices().await;
    let quick = |id| {
        let answer = core.handle_agent(Request::DeviceSettings { id }, &agent);
        async { tokio::time::timeout(Duration::from_secs(30), answer).await }
    };
    let cards = || thread_snapshot(&core, &me.id).3.len();
    quick(simulator.id()).await.expect("asked").unwrap();
    let say = |decision| answer_agent(&core, &me.id, decision);
    // Two at once: one question, a no as much as a yes.
    let (one, two, ()) = tokio::join!(
        quick(phone.id()),
        quick(phone.id()),
        say(DecisionKind::Deny)
    );
    // And no other in the same turn.
    let three = quick(phone.id()).await;
    for no in [one, two, three] {
        let no = no.expect("asked twice").unwrap_err();
        assert_eq!(no.code, ErrorCode::Forbidden);
    }
    assert_eq!(cards(), 1);
    for (decision, holds) in [
        (DecisionKind::AllowOnce, false),
        (DecisionKind::AllowSession, true),
    ] {
        core.sites_turn_ended(&me.id);
        let before = cards();
        let (one, two, ()) = tokio::join!(quick(phone.id()), quick(phone.id()), say(decision));
        one.unwrap().unwrap();
        two.expect("asked twice").unwrap();
        quick(phone.id()).await.expect("asked again").unwrap();
        assert_eq!(cards(), before + 1);
        core.sites_turn_ended(&me.id);
        let phone = Wanted::Phone(phone.id());
        assert_eq!(core.sites.allows(&me.id, &phone), holds);
    }
}

/// Whatever an agent wants of a phone, it is asked about first.
#[tokio::test]
async fn every_use_of_a_phone_is_asked_about() {
    let (core, me, (_key, agent), [phone, _], _dir) = with_devices().await;
    let mut wanted = 0;
    for mut sample in samples("requests") {
        if sample.get("id") != Some(&json!("ios:none")) {
            continue;
        }
        wanted += 1;
        sample["id"] = json!(phone.id());
        let req = request(&sample, &[("$THREAD", me.id.to_string())]);
        let no = answer_agent(&core, &me.id, DecisionKind::Deny);
        let (answer, ()) = tokio::join!(core.handle_agent(req, &agent), no);
        assert_eq!(answer.unwrap_err().code, ErrorCode::Forbidden, "{sample}");
        core.sites_turn_ended(&me.id);
    }
    assert_eq!(wanted, 7);
    assert!(phone.log().is_empty());
    let (_, _, _, cards) = thread_snapshot(&core, &me.id);
    for card in cards {
        // An emulator may have the same name.
        assert!(card.title.contains("use your phone “"), "{}", card.title);
        let covers = card.detail["covers"].as_str().unwrap();
        assert!(covers.starts_with("your phone “"), "{covers}");
    }
}

/// Apps come and go, and are allowed things, only once the person said so,
/// on a simulator too; what else an agent does there isn't asked about.
#[tokio::test]
async fn an_agent_asks_before_it_changes_a_devices_apps() {
    let (core, me, (key, agent), [_, simulator], dir) = with_devices().await;
    core.handle(Request::DeviceBoot {
        id: simulator.id(),
        thread_id: None,
        wait: true,
    })
    .await
    .unwrap();
    let built = dir.path().join("Built.app");
    std::fs::create_dir(&built).unwrap();
    let app = |app| Request::DeviceApp {
        id: simulator.id(),
        app,
        thread_id: Some(me.id.clone()),
    };
    let name = || "com.example.app".to_owned();
    let changes = [
        app(DeviceApp::Install {
            path: built.to_string_lossy().into_owned(),
        }),
        app(DeviceApp::Uninstall { app: name() }),
        Request::DeviceSet {
            id: simulator.id(),
            setting: DeviceSetting::Permission {
                app: name(),
                permission: "photos".into(),
                grant: true,
            },
        },
    ];
    let changed = || {
        let done = simulator.log();
        let of_apps = done.iter().filter(|event| {
            matches!(
                event,
                FakeEvent::App(DeviceApp::Install { .. } | DeviceApp::Uninstall { .. })
                    | FakeEvent::Set(DeviceSetting::Permission { .. })
            )
        });
        of_apps.count()
    };
    let say = |decision| answer_agent(&core, &me.id, decision);
    for change in &changes {
        let ask = core.handle_agent(change.clone(), &agent);
        let (no, ()) = tokio::join!(ask, say(DecisionKind::Deny));
        assert_eq!(no.unwrap_err().code, ErrorCode::Forbidden, "{change:?}");
        core.sites_turn_ended(&me.id);
    }
    assert_eq!(changed(), 0);
    let (_, _, _, cards) = thread_snapshot(&core, &me.id);
    assert_eq!(cards.len(), 3);
    for card in cards {
        let title = "Aere Agents: install and remove apps on the simulator “Fake Phone” (iOS 0.0), \
                     and set what they may do there";
        assert_eq!(card.title, title);
        assert_eq!(
            card.detail["covers"],
            "apps on the simulator “Fake Phone” (iOS 0.0) in this chat, until Aere stops"
        );
    }
    // Starting one that is there isn't asked about.
    let launch = core.handle_agent(app(DeviceApp::Launch { app: name() }), &agent);
    let launched = tokio::time::timeout(Duration::from_secs(30), launch).await;
    launched.expect("asked").unwrap();
    // One yes for all three, until the turn ends.
    let [first, others @ ..] = &changes;
    let ask = core.handle_agent(first.clone(), &agent);
    let (yes, ()) = tokio::join!(ask, say(DecisionKind::AllowOnce));
    yes.unwrap();
    for change in others {
        let ask = core.handle_agent(change.clone(), &agent);
        let done = tokio::time::timeout(Duration::from_secs(30), ask).await;
        done.expect("asked again").unwrap();
    }
    assert_eq!(changed(), 3);
    // A session that ended has nothing of an answer that comes later.
    core.sites_turn_ended(&me.id);
    let late = async {
        wait_for(&core, &me.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        drop(key);
        say(DecisionKind::AllowOnce).await;
    };
    let ask = core.handle_agent(first.clone(), &agent);
    let (no, ()) = tokio::join!(ask, late);
    no.unwrap_err();
    assert_eq!(changed(), 3);
}

impl Fixture {
    async fn give(&self, thread: &Thread, mode: PermissionMode) {
        let set = Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(mode),
            id: None,
            agent: None,
        };
        self.core.handle(set).await.unwrap();
    }

    fn turns_of(&self, thread: &Thread) -> Vec<loft_protocol::Turn> {
        self.core.with_store(|s| s.turns(&thread.id)).unwrap()
    }

    fn held(&self, thread: &Thread) -> Vec<bool> {
        let queue = self.core.with_store(|s| s.queue(&thread.id)).unwrap();
        queue.iter().map(|m| m.is_held).collect()
    }
}

/// While a card holds the first message of an agent's thread up, the person
/// lets the thread do more: then it waits for them, whether it was the
/// agent's own or one it passed on.
#[tokio::test]
async fn a_message_behind_a_card_gets_no_more_rights() {
    for (pass_on, answer) in [
        ("none", DecisionKind::AllowOnce),
        ("latest", DecisionKind::Deny),
    ] {
        let f = Fixture::new().await;
        let repo = f.dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".aere-agents")).unwrap();
        let setup = "[worktree]\nsetup = \"echo > ran.txt\"\n";
        std::fs::write(repo.join(".aere-agents/config.toml"), setup).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "."],
            &["-c", "commit.gpgsign=false", "commit", "-qm", "setup"],
        ] {
            git(&repo, args);
        }
        let project = new_thread(&f.core, &repo).await.project_id;
        let lead = coordinator(&f.core, &project).await;
        f.give(&lead, PermissionMode::AskAll).await;
        let words = Request::SendMessage {
            thread_id: lead.id.clone(),
            text: "please look".into(),
            attachments: vec![],
        };
        f.core.handle(words).await.unwrap();
        f.at_rest(&lead).await;
        let (_key, agent) = agent_of(&f.core, &lead.id);
        let start = json!({ "agent": "codex", "title": "Look", "pass_on": pass_on,
                            "workplace": "own_copy", "task": "look" });
        let started = call(&f.core, &agent, "start_thread", start).await;
        assert!(!started.is_error, "{}", started.text);
        let child = newest_thread(&f.core, &project);
        wait_for(&f.core, &child.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        f.give(&child, PermissionMode::FullAccess).await;
        let (_, _, _, requests) = thread_snapshot(&f.core, &child.id);
        let decided = Request::RespondRequest {
            thread_id: child.id.clone(),
            request_id: requests[0].id.clone(),
            decision: answer,
            reply: None,
        };
        f.core.handle(decided).await.unwrap();
        f.at_rest(&child).await;
        assert_eq!(f.held(&child), [true], "{pass_on}");
        assert_eq!(f.turns_of(&child).len(), 1);
        // The person sends it, and it is what it was.
        let queue = f.core.with_store(|s| s.queue(&child.id)).unwrap();
        let send = Request::SendQueued {
            thread_id: child.id.clone(),
            id: queue[0].id,
        };
        f.core.handle(send).await.unwrap();
        wait_for(&f.core, &child.id, |_, turns| {
            turns.len() == 2 && turns[1].status == loft_protocol::TurnStatus::Completed
        })
        .await;
        assert!(f.held(&child).is_empty());
    }
}

/// Going on after a limit is going on with what the agent wrote.
#[tokio::test]
async fn going_on_at_the_reset_gets_no_more_rights() {
    let f = Fixture::new().await;
    let lead = coordinator(&f.core, &f.me.project_id).await;
    f.give(&lead, PermissionMode::AskAll).await;
    let (_key, agent) = agent_of(&f.core, &lead.id);
    for (mode, goes_on) in [
        (PermissionMode::FullAccess, false),
        (PermissionMode::AskAll, true),
    ] {
        let start = json!({ "agent": "codex", "title": "Look", "pass_on": "none",
                            "task": "limit:3600" });
        let started = call(&f.core, &agent, "start_thread", start).await;
        assert!(!started.is_error, "{}", started.text);
        let child = newest_thread(&f.core, &f.me.project_id);
        wait_for(&f.core, &child.id, |t, turns| {
            t.limit.is_some() && turns.last().is_some_and(|t| t.status.is_terminal())
        })
        .await;
        let resume = Request::ResumeAtReset {
            thread_id: child.id.clone(),
            on: true,
        };
        f.core.handle(resume).await.unwrap();
        f.give(&child, mode).await;
        f.core.resume_due(loft_store::now_ms() + 3_700_000);
        wait_for(&f.core, &child.id, |t, _| t.limit.is_none()).await;
        f.at_rest(&child).await;
        let turns = f.turns_of(&child).len();
        assert_eq!(
            (turns, f.held(&child).len()),
            (1 + usize::from(goes_on), usize::from(!goes_on))
        );
        assert!(f.held(&child).iter().all(|held| *held));
    }
}

/// Nor does an automation an agent wrote, whatever mode it says or doesn't.
#[tokio::test]
async fn an_automation_without_a_mode_goes_on_with_no_more_rights() {
    let f = Fixture::new().await;
    f.mode(PermissionMode::AskAll).await;
    let (_key, agent) = agent_of(&f.core, &f.me.id);
    let mut spec = automation(&f.me, Some(PermissionMode::AskAll));
    spec.reuse_thread = true;
    let (made, _) = f.with_a_yes(save(None, spec), &agent).await;
    let made = automation_in(made);
    for has_mode in [true, false] {
        if !has_mode {
            let mut spec = made.spec.clone();
            spec.permission_mode = None;
            automation_in(f.core.handle(save(Some(&made.id), spec)).await);
        }
        let run = || Request::RunAutomation {
            id: made.id.clone(),
        };
        let first = thread_in(f.core.handle(run()).await);
        f.at_rest(&first).await;
        let next = thread_in(f.core.handle(run()).await);
        assert_eq!(next.id, first.id, "with a mode: {has_mode}");
        f.at_rest(&next).await;
        assert!(f.turns_of(&next).iter().all(|turn| turn.most.is_some()));
        f.give(&first, PermissionMode::FullAccess).await;
        let next = thread_in(f.core.handle(run()).await);
        assert_ne!(next.id, first.id, "with a mode: {has_mode}");
        f.at_rest(&next).await;
        assert!(f.held(&next).is_empty());
    }
}

/// An agent whose program ends once a file is there.
#[cfg(unix)]
struct Ends(std::path::PathBuf);

#[cfg(unix)]
impl loft_harness::Harness for Ends {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::FAKE.into())
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        FakeHarness.capabilities()
    }

    fn open_session(
        &self,
        cfg: loft_harness::SessionConfig,
    ) -> anyhow::Result<loft_harness::SessionHandle> {
        if self.0.exists() {
            return FakeHarness.open_session(cfg);
        }
        let (handle, ends) = loft_harness::SessionHandle::pair();
        let go = self.0.clone();
        tokio::spawn(async move {
            ends.emit(loft_harness::HarnessEvent::SessionReady {
                models: vec![],
                native_session_id: "one".into(),
                model: None,
                slash_commands: vec![],
            });
            while !go.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            ends.emit(loft_harness::HarnessEvent::Exited {
                code: Some(1),
                stderr_tail: String::new(),
            });
        });
        Ok(handle)
    }
}

/// A setup ends with the turn that it was for, also if that ends because the
/// agent's program did.
#[cfg(unix)]
#[tokio::test]
async fn a_setup_ends_with_its_turn() {
    for runs in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home/private")).unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".aere-agents")).unwrap();
        // The first one never ends by itself.
        let setup = if runs {
            "echo $$ >> began; [ $(wc -l < began) -gt 1 ] || exec sleep 3600"
        } else {
            "echo $$ >> began"
        };
        let config = format!("[worktree]\nsetup = {setup:?}\n");
        std::fs::write(repo.join(".aere-agents/config.toml"), config).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "."],
            &["-c", "commit.gpgsign=false", "commit", "-qm", "setup"],
        ] {
            git(&repo, args);
        }
        let gone = dir.path().join("gone");
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(Ends(gone.clone()))],
            CoreOptions {
                paths: Some(loft_config::Paths::new(dir.path().join("home"))),
                flush_interval: Duration::from_millis(20),
                worktrees_dir: dir.path().join("worktrees"),
                ..Default::default()
            },
        );
        let id = new_thread(&core, &repo).await.id;
        let worktree = Request::SetThreadWorkspace {
            thread_id: id.clone(),
            worktree: true,
            base: None,
        };
        core.handle(worktree).await.unwrap();
        let send = || Request::SendMessage {
            thread_id: id.clone(),
            text: "go".into(),
            attachments: vec![],
        };
        core.handle(send()).await.unwrap();
        let asks = |t: &Thread| t.status == ThreadStatus::WaitingApproval;
        wait_for(&core, &id, |t, _| asks(t)).await;
        let (_, _, _, requests) = thread_snapshot(&core, &id);
        let yes = |request: &RuntimeRequest| Request::RespondRequest {
            thread_id: id.clone(),
            request_id: request.id.clone(),
            decision: DecisionKind::AllowOnce,
            reply: None,
        };
        let began = || {
            let cwd = thread_snapshot(&core, &id).0.cwd;
            let text = std::fs::read_to_string(Path::new(&cwd).join("began")).unwrap_or_default();
            text.lines().map(str::to_owned).collect::<Vec<_>>()
        };
        let recorded = || {
            let all = core.with_store(|s| s.processes()).unwrap();
            all.iter()
                .filter(|(_, kind, _)| kind == crate::SETUP)
                .count()
        };
        if runs {
            core.handle(yes(&requests[0])).await.unwrap();
            wait_for(&core, &id, |_, _| began().len() == 1).await;
            // An engine that is killed now leaves it to the next one.
            assert_eq!(recorded(), 1);
        }
        std::fs::write(&gone, "").unwrap();
        let is_over = |turns: &[loft_protocol::Turn], n: usize| {
            turns.len() == n && turns[n - 1].status.is_terminal()
        };
        wait_for(&core, &id, |_, turns| is_over(turns, 1)).await;
        if runs {
            let pid = began()[0].clone();
            let lives = || {
                let mut asked = std::process::Command::new("kill");
                asked.args(["-0", &pid]);
                let asked = asked.stderr(std::process::Stdio::null()).status();
                asked.unwrap().success()
            };
            wait_for(&core, &id, |_, _| !lives() && recorded() == 0).await;
        }
        // The next message finds nothing of it, and asks for itself.
        core.handle(send()).await.unwrap();
        if !runs {
            wait_for(&core, &id, |t, _| asks(t)).await;
            assert!(core.handle(yes(&requests[0])).await.is_err());
            let (t, _, _, all) = thread_snapshot(&core, &id);
            assert!(asks(&t) && began().is_empty());
            let open = all.iter().filter(|r| r.status == RequestStatus::Open);
            let open: Vec<_> = open.collect();
            assert_eq!(open.len(), 1, "{all:?}");
            core.handle(yes(open[0])).await.unwrap();
        }
        wait_for(&core, &id, |_, turns| is_over(turns, 2)).await;
        assert_eq!(began().len(), 1 + usize::from(runs));
    }
}
