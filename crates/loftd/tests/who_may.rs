// Changed for Aere Agents.
// Added for Aere Agents.
//! Who may ask the daemon for what (`docs/who-may.md`), over its real
//! socket: the person's own program, an agent, and whoever shows no good key.

mod agents;

use agents::Agents;
use bytes::Bytes;
use futures::{SinkExt, StreamExt as _};
use loft_client::{Client, ClientEvent, key};
use loft_config::Paths;
use loft_core::SESSION_PASS_ENV;
use loft_protocol::*;
use loftd::{Daemon, DaemonOptions};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::codec::{Framed, LengthDelimitedCodec};

/// Long enough for a busy machine; only a hung test waits for it.
const HUNG: Duration = Duration::from_secs(30);

struct Env {
    dir: tempfile::TempDir,
    paths: Paths,
    agents: Agents,
    daemon: Daemon,
}

impl Env {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        // No browser is started.
        let missing = dir.path().join("no-such-browser");
        let config = format!("[browser]\nexecutable = {:?}\n", missing.to_string_lossy());
        std::fs::write(paths.config_file(), config).unwrap();
        Self::start_in(dir, paths).await
    }

    async fn start_in(dir: tempfile::TempDir, paths: Paths) -> Self {
        let agents = Agents::default();
        let daemon = daemon(&paths, &agents).await;
        Self {
            dir,
            paths,
            agents,
            daemon,
        }
    }

    async fn app(&self) -> (Client, UnboundedReceiver<ClientEvent>) {
        Client::connect(&self.paths, ClientKind::Test, "app")
            .await
            .unwrap()
    }

    async fn agent(&self, key: &SecretString) -> (Client, UnboundedReceiver<ClientEvent>) {
        Client::connect_as_agent(&self.paths, key, ClientKind::Test, "agent")
            .await
            .unwrap()
    }

    /// A thread in the project in folder `name`.
    async fn thread(&self, app: &Client, name: &str) -> Thread {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let add = Request::AddProject {
            path: folder.to_string_lossy().into_owned(),
            name: None,
        };
        let Response::Project { project } = ask(app, add).await.unwrap() else {
            panic!()
        };
        let create = Request::CreateThread {
            project_id: project.id,
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        };
        let Response::Thread { thread } = ask(app, create).await.unwrap() else {
            panic!()
        };
        thread
    }
}

async fn daemon(paths: &Paths, agents: &Agents) -> Daemon {
    Daemon::start(DaemonOptions {
        paths: paths.clone(),
        harnesses: vec![Arc::new(agents.clone())],
        capture_login_env: false,
        check_agent_updates: false,
        mcp_bridge: Agents::bridge(paths),
        web_bundle: None,
        door: None,
        device_backends: Some(Vec::new()),
    })
    .await
    .unwrap()
}

/// Every request is answered, one way or another.
async fn ask(client: &Client, req: Request) -> Result<Response, ErrorBody> {
    let answer = client.request(req);
    tokio::time::timeout(HUNG, answer).await.expect("no answer")
}

fn forbidden<T>(r: &Result<T, ErrorBody>) -> bool {
    matches!(r, Err(e) if e.code == ErrorCode::Forbidden)
}

/// One of every request, about `thread` and folders under `dir`.
fn requests(thread: &Thread, dir: &Path) -> Vec<Request> {
    let all: Value =
        serde_json::from_str(include_str!("../../loft-protocol/testdata/requests.json")).unwrap();
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let with = [
        ("$THREAD", thread.id.to_string()),
        ("$PROJECTS", path("projects")),
        ("$PROJECT", thread.project_id.to_string()),
        ("$AUTOMATION", "none".into()),
        ("$SECRET", path("none")),
        ("$FOLDER", path("none")),
        ("$OUTSIDE", path("none")),
    ];
    let mut requests = Vec::new();
    for sample in all["requests"].as_array().unwrap() {
        let mut text = sample.to_string();
        for (name, value) in &with {
            let quoted = Value::String(value.clone()).to_string();
            text = text.replace(name, quoted.trim_matches('"'));
        }
        requests.push(serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}")));
    }
    requests
}

fn op(req: &Request) -> String {
    let req = serde_json::to_value(req).unwrap();
    req["op"].as_str().unwrap().to_owned()
}

/// The person's own program may make every request there is
/// (`every_request_is_on_the_page_once` in `loft-core` sees to it that these
/// are all). They are about a thread nobody has, so little comes of them.
#[tokio::test]
async fn the_app_may_make_every_request() {
    let env = Env::start().await;
    // Not the person's own programs and accounts.
    let empty = env.dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let empty = empty.to_string_lossy().into_owned();
    let nobody = ["PATH", "HOME", "USERPROFILE"].map(|name| (name.to_owned(), empty.clone()));
    env.daemon.core.update_env(Arc::new(nobody.into()));
    let (app, _rx) = env.app().await;
    let mut nobodys = env.thread(&app, "here").await;
    nobodys.id = ThreadId::new();
    nobodys.project_id = ProjectId::new();
    let (last, others): (Vec<_>, Vec<_>) = requests(&nobodys, env.dir.path())
        .into_iter()
        .partition(|r| matches!(r, Request::Shutdown { .. }));
    assert_eq!(last.len(), 1);
    for req in others.into_iter().chain(last) {
        let what = format!("{req:?}");
        let answer = ask(&app, req).await;
        assert!(!forbidden(&answer), "{what}: {answer:?}");
    }
    tokio::time::timeout(HUNG, env.daemon.wait_for_shutdown_request())
        .await
        .expect("told to stop, last");
    env.daemon.shutdown().await;
}

/// What the page says an agent may not do is refused on the socket too, and
/// it is told of nothing.
#[tokio::test]
async fn an_agent_is_held_to_the_page() {
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    let page = include_str!("../../../docs/who-may.md");
    let refused: BTreeSet<&str> = page
        .lines()
        .filter_map(|l| l.strip_prefix("| `")?.split_once("` | no |"))
        .map(|(op, _)| op)
        .collect();
    assert!(refused.contains("respond_request") && refused.len() > 50);
    let (agent, _rx) = env.agent(&key).await;
    for req in requests(&thread, env.dir.path()) {
        if refused.contains(op(&req).as_str()) {
            let what = format!("{req:?}");
            assert!(forbidden(&ask(&agent, req).await), "{what}");
        }
    }
    // Still there, and still itself.
    assert_eq!(ask(&agent, Request::Ping).await.unwrap(), Response::Pong);

    // What happens in the app is not told to it: not even its own thread's.
    for topic in [
        Topic::Workspace,
        Topic::Thread(thread.id.clone()),
        Topic::Devices,
        Topic::Door,
        Topic::DoorPage,
    ] {
        let (agent, mut rx) = env.agent(&key).await;
        agent.subscribe(topic.clone());
        assert_hung_up(&mut rx).await;
    }
    env.daemon.shutdown().await;
}

/// The connection ends, with nothing told on it but why.
async fn assert_hung_up(rx: &mut UnboundedReceiver<ClientEvent>) {
    let end = async {
        while let Some(event) = rx.recv().await {
            assert!(
                matches!(event, ClientEvent::Fatal(_) | ClientEvent::Disconnected),
                "{event:?}"
            );
        }
    };
    tokio::time::timeout(HUNG, end).await.expect("hung up");
}

/// An agent waiting for the person's answer can't give it itself, nor make
/// its own rules, nor look into another project.
#[tokio::test]
async fn an_agent_cannot_answer_for_the_person() {
    let env = Env::start().await;
    let (app, mut rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let other = env.thread(&app, "there").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    app.subscribe(Topic::Thread(thread.id.clone()));
    let send = Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "approve".into(),
        attachments: vec![],
    };
    ask(&app, send).await.unwrap();
    let asked = tokio::time::timeout(HUNG, async {
        loop {
            match rx.recv().await.expect("connection closed") {
                ClientEvent::Event { event, .. } => {
                    if let Event::RequestOpened { request } = event.event {
                        return request;
                    }
                }
                ClientEvent::Snapshot {
                    snapshot: Snapshot::Thread { requests, .. },
                    ..
                } => {
                    if let Some(open) = requests
                        .into_iter()
                        .find(|r| r.status == RequestStatus::Open)
                    {
                        return open;
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the agent asks");

    let (agent, _rx) = env.agent(&key).await;
    let settings = std::fs::read_to_string(env.paths.config_file()).unwrap();
    for decision in [DecisionKind::AllowOnce, DecisionKind::AllowSession] {
        let answer = Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: asked.id.clone(),
            decision,
            reply: None,
        };
        assert!(forbidden(&ask(&agent, answer).await));
    }
    let more = Request::SetPermissionMode {
        thread_id: thread.id.clone(),
        mode: Some(PermissionMode::FullAccess),
        id: None,
        agent: None,
    };
    assert!(forbidden(&ask(&agent, more).await));
    let setting = Request::ChangeSetting {
        key: "harness.fake.default_permission_mode".into(),
        value: json!("full-access"),
    };
    assert!(forbidden(&ask(&agent, setting).await));
    let read = Request::ReadThread {
        thread_id: other.id.clone(),
        detail: ReadDetail::Full,
        from: None,
    };
    let read = ask(&agent, read).await.unwrap_err();
    assert_eq!(read.code, ErrorCode::NotFound, "{read:?}");

    // The question is still the person's, and nothing else changed.
    let (looks, mut rx) = env.app().await;
    looks.subscribe(Topic::Thread(thread.id.clone()));
    let Some(ClientEvent::Snapshot {
        snapshot:
            Snapshot::Thread {
                thread: now,
                requests,
                ..
            },
        ..
    }) = tokio::time::timeout(HUNG, rx.recv()).await.unwrap()
    else {
        panic!()
    };
    let still = requests.iter().find(|r| r.id == asked.id).unwrap();
    assert_eq!(still.status, RequestStatus::Open);
    assert_ne!(now.permission_mode, Some(PermissionMode::FullAccess));
    let after = std::fs::read_to_string(env.paths.config_file()).unwrap();
    assert_eq!(after, settings);
    env.daemon.shutdown().await;
}

/// The end of a session ends its key and what is connected with it.
#[tokio::test]
async fn a_key_ends_with_its_session() {
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let sibling = env.thread(&app, "here").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    let others = env.agents.key(&env.paths, &sibling.id).await;
    assert_ne!(key, others);
    let (agent, mut agents_rx) = env.agent(&key).await;
    assert_eq!(ask(&agent, Request::Ping).await.unwrap(), Response::Pong);
    let (sibling_agent, _sibling_rx) = env.agent(&others).await;

    let archive = Request::ArchiveThread {
        thread_id: thread.id.clone(),
        force: true,
    };
    ask(&app, archive).await.unwrap();
    assert_hung_up(&mut agents_rx).await;
    assert!(ask(&agent, Request::Ping).await.is_err());
    let again = Client::connect_as_agent(&env.paths, &key, ClientKind::Test, "agent").await;
    assert!(again.is_err(), "its key is good for nothing");
    // Another thread's agent goes on.
    let pong = ask(&sibling_agent, Request::Ping).await.unwrap();
    assert_eq!(pong, Response::Pong);

    // Nor does any key outlive the daemon: each start makes new ones.
    let before = key::read(&env.paths).unwrap();
    let Env {
        dir: _dir,
        paths,
        agents,
        daemon: old,
    } = env;
    old.shutdown().await;
    drop((app, agent, sibling_agent));
    let new = daemon(&paths, &agents).await;
    assert_ne!(key::read(&paths).unwrap(), before);
    for old in [&before, &others] {
        let r = Client::connect_as_agent(&paths, old, ClientKind::Test, "old").await;
        assert!(r.is_err());
    }
    new.shutdown().await;
}

/// Whoever doesn't show a good key first is told so and nothing else.
#[tokio::test]
async fn nothing_is_answered_without_a_good_key() {
    let env = Env::start().await;
    let app_key = key::read(&env.paths).unwrap();
    let hello = json!({
        "type": "hello", "protocol_version": PROTOCOL_VERSION,
        "client_kind": "test", "client_build": "stranger"
    });
    let ping = json!({ "type": "request", "id": 1, "body": { "op": "ping" } });
    let of = |key: &str| json!({ "type": "key", "key": key });
    let short = &app_key.expose()[1..];
    let firsts = [
        // As every client did before there were keys.
        hello.to_string(),
        ping.to_string(),
        of("").to_string(),
        of(short).to_string(),
        of(&app_key.expose().to_uppercase()).to_string(),
        of(&format!("{} ", app_key.expose())).to_string(),
        json!({ "type": "key" }).to_string(),
        "not json".into(),
        String::new(),
        // Good, but longer than a key ever is.
        json!({ "type": "key", "key": app_key.expose(), "more": "x".repeat(2000) }).to_string(),
    ];
    // All at once: on Windows only the daemon can end it, after a while.
    let strangers = firsts.map(|first| {
        let (socket, hello, ping) = (env.paths.socket_file(), hello.to_string(), ping.to_string());
        async move {
            let stream = loft_client::local::connect(&socket).await.unwrap();
            let mut framed = Framed::new(stream, LengthDelimitedCodec::new());
            // It may hang up before it has heard it all.
            for message in [&first, &hello, &ping] {
                if framed.send(Bytes::from(message.clone())).await.is_err() {
                    break;
                }
            }
            let _ = SinkExt::<Bytes>::close(&mut framed).await;
            let mut answers = Vec::new();
            let told = async {
                while let Some(Ok(frame)) = framed.next().await {
                    answers.push(serde_json::from_slice::<Value>(&frame).unwrap());
                }
            };
            tokio::time::timeout(HUNG, told).await.expect("hung up");
            (first, answers)
        }
    });
    for (first, answers) in futures::future::join_all(strangers).await {
        assert!(answers.len() <= 1, "{first}: {answers:?}");
        // Told why. On Windows, and after more than it reads, it may have
        // hung up before that was heard.
        if cfg!(unix) && first.len() < 1000 {
            assert_eq!(answers.len(), 1, "{first}");
        }
        for answer in answers {
            assert_eq!(answer["type"], "fatal", "{first}: {answer}");
            assert_eq!(answer["code"], "forbidden", "{first}: {answer}");
        }
    }
    // The right one still works, and nobody else was hurt.
    let (app, _rx) = env.app().await;
    assert_eq!(ask(&app, Request::Ping).await.unwrap(), Response::Pong);
    env.daemon.shutdown().await;
}

/// All of an agent's programs together have so many requests running, and
/// one that is too long fails alone.
#[tokio::test]
async fn an_agent_asks_for_so_much_at_once() {
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    let (agent, _rx) = env.agent(&key).await;
    let (second, _rx) = env.agent(&key).await;
    let long = Request::AgentToolCall {
        name: "report".into(),
        arguments: serde_json::json!({ "text": "x".repeat(MAX_AGENT_FRAME_LEN) }),
    };
    let long = ask(&agent, long).await.unwrap_err();
    assert_eq!(long.code, ErrorCode::BadRequest);
    assert_eq!(ask(&agent, Request::Ping).await.unwrap(), Response::Pong);

    // Each waits for the person's answer.
    let waiting: Vec<_> = (0..64)
        .map(|_| {
            agent.request(Request::RequestSecret {
                thread_id: thread.id.clone(),
                label: "A password".into(),
                reason: String::new(),
                target: Default::default(),
            })
        })
        .collect();
    for client in [&agent, &second] {
        let full = ask(client, Request::Ping).await.unwrap_err();
        assert_eq!(full.code, ErrorCode::Conflict);
    }
    // The person isn't held up by it.
    assert_eq!(ask(&app, Request::Ping).await.unwrap(), Response::Pong);
    drop(waiting);
    env.daemon.shutdown().await;
}

/// What an agent has remembered is a file in the private folder, and the
/// app's windows are told.
#[tokio::test]
async fn an_agents_note_is_kept_and_the_app_hears_of_it() {
    let env = Env::start().await;
    let (app, mut heard) = env.app().await;
    app.subscribe(Topic::Workspace);
    let harness = HarnessId(HarnessId::FAKE.into());
    let chat = ask(
        &app,
        Request::CreateChat {
            harness,
            folder: None,
            own_copy: false,
        },
    )
    .await
    .unwrap();
    let Response::Thread { thread } = chat else {
        panic!("{chat:?}");
    };
    let key = env.agents.key(&env.paths, &thread.id).await;
    let (agent, _rx) = env.agent(&key).await;
    let text = "---\nname: Units\ndescription: In Kelvin\n---\nAlways.\n";
    let create = Request::AgentToolCall {
        name: "memory".into(),
        arguments: json!({ "command": "create", "path": "/memories/units.md", "file_text": text }),
    };
    let saved = ask(&agent, create).await.unwrap();
    assert!(
        matches!(&saved, Response::Json { value } if value.to_string().contains("Saved")),
        "{saved:?}"
    );
    let told = async {
        while !matches!(heard.recv().await.expect("connection closed"),
            ClientEvent::Event { event, .. }
                if matches!(&event.event, Event::NotesChanged { project_id } if *project_id == thread.project_id))
        {
        }
    };
    tokio::time::timeout(HUNG, told).await.expect("not told");
    let kept = files(&env.paths.private_dir().join("notes"));
    let is_note = |file: &PathBuf| file.file_name().is_some_and(|name| name == "units.md");
    assert!(kept.iter().any(is_note), "{kept:?}");
    env.daemon.shutdown().await;
}

/// A program of an agent's that asks and never reads is soon not heard any
/// more, and holds up nobody else.
#[tokio::test]
async fn an_agent_that_reads_nothing_holds_up_nobody() {
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    let (sibling, _rx) = env.agent(&key).await;
    let other = env.thread(&app, "there").await;
    let others = env.agents.key(&env.paths, &other.id).await;
    let (other, _rx) = env.agent(&others).await;

    let stream = loft_client::local::connect(&env.paths.socket_file())
        .await
        .unwrap();
    let mut deaf = Framed::new(stream, LengthDelimitedCodec::new());
    let say = |message: Value| Bytes::from(message.to_string());
    let hello = json!({
        "type": "hello", "protocol_version": PROTOCOL_VERSION,
        "client_kind": "test", "client_build": "deaf"
    });
    let key = json!({ "type": "key", "key": key.expose() });
    deaf.send(say(key)).await.unwrap();
    deaf.send(say(hello)).await.unwrap();
    let mut asked = 0;
    loop {
        let ping = say(json!({ "type": "request", "id": asked, "body": { "op": "ping" } }));
        // Only one that isn't heard any more takes this long.
        match tokio::time::timeout(Duration::from_secs(2), deaf.send(ping)).await {
            Ok(Ok(())) => {}
            // On a busy computer it may be hung up on before that.
            Ok(Err(_)) | Err(_) => break,
        }
        asked += 1;
        assert!(asked < 1_000_000, "it is still heard");
    }
    for client in [&app, &other] {
        assert_eq!(ask(client, Request::Ping).await.unwrap(), Response::Pong);
    }
    // Its agent's other programs are told, and not only once it is cut off.
    let told = tokio::time::timeout(Duration::from_secs(20), sibling.request(Request::Ping));
    match told.await.expect("not told") {
        Ok(answer) => assert_eq!(answer, Response::Pong),
        Err(full) => assert_eq!(full.code, ErrorCode::Conflict),
    }
    drop(deaf);
    env.daemon.shutdown().await;
}

/// All of an agent's programs together hold so many connections open.
#[tokio::test]
async fn an_agent_holds_so_many_connections() {
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    let connect = || Client::connect_as_agent(&env.paths, &key, ClientKind::Test, "agent");
    // The session's own tools may hold some already.
    let mut held = Vec::new();
    let refused = loop {
        match connect().await {
            Ok(one) => held.push(one),
            Err(refused) => break refused,
        }
        assert!(held.len() <= 64, "no end to it");
    };
    assert!(held.len() > 32, "{}", held.len());
    assert!(refused.to_string().contains("too many"), "{refused:#}");
    // The person's own aren't counted with them.
    let (_second, _rx) = env.app().await;
    // One that ends makes a place.
    held.pop();
    let again = async {
        while connect().await.is_err() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(HUNG, again).await.expect("a place");
    env.daemon.shutdown().await;
}

/// A shell of an agent's that isn't given its key is told so, and isn't
/// taken for the person's.
#[tokio::test]
async fn an_agents_shell_without_its_key_is_not_the_persons() {
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let asked = tokio::process::Command::new(env!("CARGO_BIN_EXE_aere-agentsd"))
        .arg("--home")
        .arg(&env.paths.home)
        .args(["device", "list"])
        .env(loft_core::THREAD_ENV, thread.id.as_str())
        .env_remove(SESSION_PASS_ENV)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(HUNG, asked).await.unwrap().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains(SESSION_PASS_ENV), "{said}");
    env.daemon.shutdown().await;
}

/// The engine's own web page is out of reach for the browser agents drive:
/// it is started that way.
#[cfg(unix)]
#[tokio::test]
async fn pages_are_kept_from_the_engines_own() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    // Says how it was started, and is no browser.
    let (browser, told) = (dir.path().join("browser"), dir.path().join("told"));
    let script = format!("#!/bin/sh\necho \"$*\" >> '{}'\n", told.display());
    loft_config::write_program(&browser, &script).unwrap();
    let config = format!(
        "[browser]\nexecutable = {:?}\n\n[web]\nenabled = true\nport = 0\n\
         allowed_hosts = [\"desk.example\"]\n",
        browser.to_string_lossy()
    );
    std::fs::write(paths.config_file(), config).unwrap();
    let env = Env::start_in(dir, paths).await;
    let port = tokio::time::timeout(HUNG, async {
        loop {
            match env.daemon.web.local_addr() {
                Some(addr) => return addr.port(),
                None => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("it listens");
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let open = Request::PageOpen {
        thread_id: thread.id,
        url: None,
        width: 0,
        height: 0,
        scale: 1.0,
        tab: None,
        new_tab: false,
    };
    assert!(ask(&app, open).await.is_err());
    let told = std::fs::read_to_string(told).unwrap();
    let rule = format!(
        "--host-resolver-rules=MAP *:{port} ~NOTFOUND,MAP desk.example ~NOTFOUND,MAP desk.example. ~NOTFOUND"
    );
    // However often it was tried.
    assert!(told.lines().count() > 0);
    assert!(told.lines().all(|args| args.contains(&rule)), "{told}");
    env.daemon.shutdown().await;
}

/// Everything the daemon logs in this test program, whatever its level.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Every file under `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    // One that is gone meanwhile holds nothing.
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The keys stand in no arguments, no log and no file but the app's own.
#[tokio::test]
async fn the_keys_show_nowhere() {
    let log = Log::default();
    let writer = log.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .init();
    let env = Env::start().await;
    let (app, _rx) = env.app().await;
    let thread = env.thread(&app, "here").await;
    let key = env.agents.key(&env.paths, &thread.id).await;
    let app_key = key::read(&env.paths).unwrap();
    let (agent, _rx) = env.agent(&key).await;
    assert!(forbidden(&ask(&agent, Request::GetSettings).await));
    // Refused ones aren't written down either.
    let wrong = SecretString::new(format!("{}x", key.expose()));
    let r = Client::connect_as_agent(&env.paths, &wrong, ClientKind::Test, "wrong").await;
    assert!(r.is_err());

    // How the agent's program is started: the key is in its environment,
    // and the server it starts is told which variable to take.
    let session = env.agents.session(&thread.id).unwrap();
    assert_eq!(session.env[SESSION_PASS_ENV], key.expose());
    let server = &session.mcp_servers[0];
    assert_eq!(server.env, [SESSION_PASS_ENV]);
    assert!(!format!("{:?}{:?}", server, session.extra_args).contains(key.expose()));
    let elsewhere = session.env.iter().filter(|(k, _)| *k != SESSION_PASS_ENV);
    for (name, value) in elsewhere {
        assert!(
            !value.contains(key.expose()) && !value.contains(app_key.expose()),
            "{name}"
        );
    }

    let has = |bytes: &[u8], key: &SecretString| {
        let key = key.expose().as_bytes();
        bytes.windows(key.len()).any(|w| w == key)
    };
    let all = files(&env.paths.home);
    assert!(all.contains(&env.paths.app_key_file()), "{all:?}");
    for file in all {
        // A socket, or gone since.
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        assert!(!has(&bytes, &key), "{}", file.display());
        assert!(
            !has(&bytes, &app_key) || file == env.paths.app_key_file(),
            "{}",
            file.display()
        );
    }
    env.daemon.shutdown().await;
    assert!(!env.paths.app_key_file().exists());
    let log = log.0.lock().unwrap().clone();
    let text = String::from_utf8_lossy(&log);
    assert!(text.contains("refused a program"), "it was listening");
    assert!(!has(&log, &key) && !has(&log, &app_key));
}
