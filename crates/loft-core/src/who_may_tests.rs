// Added for Aere Agents.
//! Every request there is, from each kind of caller, against the list people
//! read (`docs/who-may.md`). The person's own program, which may make them
//! all, is in `crates/loftd/tests/who_may.rs`.

use crate::tests::{agent_of, new_thread, thread_snapshot};
use crate::{Core, CoreOptions, CoreResult, RemotePolicy};
use loft_harness::fake::FakeHarness;
use loft_protocol::{
    DecisionKind, ErrorCode, HarnessId, PermissionMode, Request, RequestKind, RequestStatus,
    Response, Thread, ThreadId,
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
        config.browser.executable = Some(
            path("home")
                .join("no-such-browser")
                .to_string_lossy()
                .into_owned(),
        );
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(FakeHarness)],
            CoreOptions {
                config,
                config_file: Some(path("home").join("config.toml")),
                projects_dir: path("projects"),
                chats_dir: path("chats"),
                attachments_dir: path("attachments"),
                secrets_dir: path("secrets"),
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
                project: None,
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
                "started" => [Refused, Through, Refused, Refused],
                "project" => [Through, Through, Through, Refused],
                "project, asks" => [ask, ask, ask, Refused],
                "asks unless started" => [ask, Through, ask, Refused],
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
    // Its limit is in its note: it is a device's app like the others.
    limited.push("device_app");
    limited.sort_unstable();
    let mut tried: Vec<&str> = too_far.iter().map(op).collect();
    tried.sort_unstable();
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
        Request::ListThreads {
            query: None,
            project_id: None,
            from: from.clone(),
        },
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
    // Left out, it isn't the person: the list has what the agent may read.
    let listed = f
        .core
        .handle_agent(
            Request::ListThreads {
                query: None,
                project_id: None,
                from: None,
            },
            &agent,
        )
        .await
        .unwrap();
    let Response::Json { value } = listed else {
        panic!("{listed:?}")
    };
    let has = |t: &ThreadId| value.to_string().contains(t.as_str());
    assert!(has(&f.sibling.id) && has(&f.child.id), "{value}");
    assert!(!has(&f.other.id), "{value}");
    // Nor by writing to a thread it started: the reference the person would
    // use to let that one read another is only words.
    use loft_protocol::thread_ref::{CLOSE, ID, OPEN};
    let named = format!("Look at\n{OPEN}T{ID}{}{CLOSE}", f.other.id.as_str());
    f.core
        .handle_agent(
            Request::Steer {
                thread_id: f.child.id.clone(),
                text: named,
                attachments: vec![],
            },
            &agent,
        )
        .await
        .unwrap();
    let (_child_key, child) = agent_of(&f.core, &f.child.id);
    let read = Request::ReadThread {
        thread_id: f.other.id.clone(),
        detail: Default::default(),
        from: None,
    };
    assert_eq!(f.agent(read, &child).await, Got::Refused);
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
