// Added for Aere Agents.
//! Another machine of the person's, from its first word to an agent's answer:
//! the real daemon and the real `agentloftd attach`, as `ssh` would run it.

use aere_secure::{
    DeviceHandshake, DeviceStep, DirectLine, Identity, Invite, KeyStore, Side, sign_of,
};
use aere_wire::{
    Card, CardKind, DeviceKind, Event as Told, Greeting, Id, Numbered, Refusal, Request as Asked,
    Route,
};
use loft_client::model::ThreadModel;
use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_protocol::*;
use loftd::door::DoorOptions;
use loftd::{Daemon, DaemonOptions};
use serde_json::json;
use std::net::IpAddr;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedReceiver;

/// Long enough for a busy machine; only a hung test waits for it.
const HUNG: Duration = Duration::from_secs(60);

struct Env {
    _dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
    app: Client,
    events: UnboundedReceiver<ClientEvent>,
    /// The page for it, open in the app.
    page: u64,
}

impl Env {
    async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    async fn start_with(prepare: impl FnOnce(&Paths)) -> Self {
        Self::start_as(prepare, Arc::new(aere_door::is_this_machine)).await
    }

    async fn start_as(
        prepare: impl FnOnce(&Paths),
        is_this_machine: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
    ) -> Self {
        Self::start_over(prepare, is_this_machine, None).await
    }

    async fn start_over(
        prepare: impl FnOnce(&Paths),
        is_this_machine: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
        ssh: Option<std::ffi::OsString>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        paths.ensure_dirs().unwrap();
        // The stand-in agent has no program of its own that says its version.
        let program = env!("CARGO_BIN_EXE_agentloftd");
        let agent = format!("[[harness.acp]]\nid = \"fake\"\ncommand = {program:?}\n");
        std::fs::write(paths.config_file(), agent).unwrap();
        prepare(&paths);
        let daemon = Daemon::start(DaemonOptions {
            paths: paths.clone(),
            harnesses: vec![Arc::new(loft_harness::fake::FakeHarness)],
            capture_login_env: false,
            check_agent_updates: false,
            mcp_bridge: None,
            web_bundle: None,
            door: Some(DoorOptions {
                ports: vec![0],
                is_announced: false,
                tailscale: Some(Arc::new(|| None)),
                ssh,
                home: Some(dir.path().to_owned()),
                is_this_machine,
            }),
            device_backends: Some(Vec::new()),
        })
        .await
        .unwrap();
        let (app, events) = Client::connect(&paths, ClientKind::Test, "test")
            .await
            .unwrap();
        let page = app.subscribe(Topic::DoorPage);
        Self {
            _dir: dir,
            paths,
            daemon,
            app,
            events,
            page,
        }
    }

    /// The machine that is open from here, once it is.
    async fn opens(&mut self, machines: u64) -> Machine {
        let opened = async {
            loop {
                if let ClientEvent::Snapshot {
                    sub_id,
                    snapshot: Snapshot::Machines { machines: all, .. },
                } = self.events.recv().await.expect("the daemon runs")
                    && sub_id == machines
                    && let Some(one) = all.into_iter().find(Machine::is_on)
                {
                    return one;
                }
            }
        };
        tokio::time::timeout(HUNG, opened).await.expect("in time")
    }

    /// What the page shows once it is as wanted.
    async fn shows(&mut self, is_it: impl Fn(&DoorStatus) -> bool) -> DoorStatus {
        let shown = async {
            loop {
                match self.events.recv().await.expect("the daemon runs") {
                    ClientEvent::Snapshot {
                        snapshot: Snapshot::Door { status },
                        ..
                    } if is_it(&status) => return status,
                    ClientEvent::Fatal(err) => panic!("{err}"),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(HUNG, shown).await.expect("in time")
    }
}

/// What `sshd` starts here for the other machine.
struct Line {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}

impl Line {
    fn attach(paths: &Paths, env: &[(&str, &str)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agentloftd"));
        command.arg("--home").arg(&paths.home).arg("attach");
        for name in [
            "SSH_CONNECTION",
            loft_core::SESSION_PASS_ENV,
            loft_core::THREAD_ENV,
        ] {
            command.env_remove(name);
        }
        let mut child = command
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let to = child.stdin.take().unwrap();
        let from = BufReader::new(child.stdout.take().unwrap());
        Self { child, to, from }
    }

    fn over_ssh(paths: &Paths) -> Self {
        let connection = "192.0.2.7 50000 192.0.2.1 22";
        Self::attach(paths, &[("SSH_CONNECTION", connection)])
    }

    async fn say(&mut self, value: &impl serde::Serialize) {
        let mut line = aere_wire::line(value);
        line.push(b'\n');
        self.to.write_all(&line).await.unwrap();
        self.to.flush().await.unwrap();
    }

    /// `None`: that was the end.
    async fn hear(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        let read = self.from.read_until(b'\n', &mut line);
        tokio::time::timeout(HUNG, read)
            .await
            .expect("in time")
            .unwrap();
        (line.pop() == Some(b'\n')).then_some(line)
    }

    /// The next step that says something about getting in.
    async fn step(&mut self, device: &mut DeviceHandshake) -> DeviceStep {
        loop {
            let line = self.hear().await.expect("a greeting");
            let greeting = aere_wire::read::<Greeting>(&line).expect("a greeting");
            match device.receive(&greeting) {
                DeviceStep::Send(greeting) => self.say(&greeting).await,
                step => return step,
            }
        }
    }

    async fn told<T>(&mut self, mut is_it: impl FnMut(Told) -> Option<T>) -> T {
        loop {
            let line = self.hear().await.expect("it isn't over yet");
            let event = aere_wire::read::<Numbered>(&line).and_then(|one| one.event);
            if let Some(found) = event.and_then(&mut is_it) {
                return found;
            }
        }
    }
}

fn device() -> DeviceHandshake {
    device_of(DeviceKind::Mac)
}

fn device_of(kind: DeviceKind) -> DeviceHandshake {
    DeviceHandshake::new(Arc::new(Identity::new()), "Laptop", kind, None, None)
}

/// What the chat's agent has said, over all that was told until now.
#[derive(Default)]
struct Reads(Option<aere_wire::Chat>);

impl Reads {
    fn take(&mut self, event: Told) {
        match event {
            Told::Chat { chat } => self.0 = Some(*chat),
            Told::Changed { change } => {
                if let Some(chat) = &mut self.0 {
                    assert!(chat.apply(&change), "it fits");
                }
            }
            _ => {}
        }
    }

    fn has(&self, kind: &str, text: &str) -> bool {
        let entries = self.0.iter().flat_map(|chat| &chat.entries);
        let mut of_kind = entries.filter(|entry| entry.kind == kind);
        of_kind.any(|entry| entry.text.contains(text) && entry.is_streaming != Some(true))
    }
}

#[tokio::test]
async fn a_machine_is_allowed_and_an_agent_here_answers_it() {
    let mut env = Env::start().await;
    let mut laptop = device();
    // Over SSH nobody is let in until the person shares this computer.
    let mut line = Line::over_ssh(&env.paths);
    let step = line.step(&mut laptop).await;
    assert_eq!(step, DeviceStep::Refused(Refusal::SharingOff));
    assert_eq!(line.hear().await, None);
    let share = Request::DoorShare { on: true };
    assert_eq!(env.app.request(share).await.unwrap(), Response::Ok);

    let mut laptop = device();
    let mut line = Line::over_ssh(&env.paths);
    // An empty line says nothing.
    line.to.write_all(b"\n").await.unwrap();
    line.say(&laptop.hello()).await;
    let step = line.step(&mut laptop).await;
    let DeviceStep::ShowCode(code) = step else {
        panic!("the person is asked: {step:?}");
    };

    let asking = env.shows(|status| status.asking.is_some()).await.asking;
    let asking = asking.unwrap();
    assert_eq!((&asking.name[..], &asking.code), ("Laptop", &code));
    let wrong = Request::DoorAnswer {
        allow: true,
        code: "not it".into(),
    };
    assert!(env.app.request(wrong).await.is_err());
    let yes = Request::DoorAnswer { allow: true, code };
    assert_eq!(env.app.request(yes).await.unwrap(), Response::Ok);
    let step = line.step(&mut laptop).await;
    assert!(matches!(step, DeviceStep::Welcome { .. }), "{step:?}");
    let status = env
        .shows(|status| status.devices.iter().any(|one| one.is_here))
        .await;
    assert_eq!(status.devices.len(), 1);

    let chat = Id::new();
    let new = Asked::NewChat {
        id: Id::new().to_string(),
        chat,
        folder: None,
        agent: Some(HarnessId::FAKE.into()),
        text: "hello there".into(),
        setup: None,
        files: None,
        project: None,
    };
    line.say(&new).await;
    let watch = Asked::Watch {
        chat,
        have: None,
        most: None,
    };
    line.say(&watch).await;
    let mut reads = Reads::default();
    line.told(|event| {
        reads.take(event);
        reads.has("agent", "echo: hello there").then_some(())
    })
    .await;
    assert!(reads.has("user", "hello there"));
    let Ok(Snapshot::Workspace { threads, .. }) = env.daemon.core.snapshot(&Topic::Workspace)
    else {
        panic!()
    };
    let ids: Vec<_> = threads.iter().map(|one| one.id.to_string()).collect();
    assert_eq!(ids, [chat.to_string().to_lowercase()]);

    // The person takes it out, and it is over at once.
    let remove = Request::DoorRemove {
        id: status.devices[0].id.clone(),
    };
    assert_eq!(env.app.request(remove).await.unwrap(), Response::Ok);
    while line.hear().await.is_some() {}
    let ended = tokio::time::timeout(HUNG, line.child.wait()).await;
    assert!(ended.expect("in time").unwrap().success());
    env.shows(|status| status.devices.is_empty()).await;
    env.daemon.shutdown().await;
}

/// Another machine that was allowed.
async fn let_in(env: &mut Env) -> Line {
    let_in_as(env, device()).await
}

async fn let_in_as(env: &mut Env, mut laptop: DeviceHandshake) -> Line {
    let share = Request::DoorShare { on: true };
    env.app.request(share).await.unwrap();
    let mut line = Line::over_ssh(&env.paths);
    line.say(&laptop.hello()).await;
    let step = line.step(&mut laptop).await;
    let DeviceStep::ShowCode(code) = step else {
        panic!("the person is asked: {step:?}");
    };
    env.shows(|status| status.asking.is_some()).await;
    let yes = Request::DoorAnswer { allow: true, code };
    env.app.request(yes).await.unwrap();
    let step = line.step(&mut laptop).await;
    assert!(matches!(step, DeviceStep::Welcome { .. }), "{step:?}");
    line
}

/// All that the other machine heard of one project and its own chat.
#[derive(Default)]
struct Heard {
    project: Option<aere_wire::Project>,
    chat: Reads,
    done: Vec<(String, Option<String>)>,
}

impl Heard {
    async fn until<T>(&mut self, line: &mut Line, is_it: impl Fn(&Self) -> Option<T>) -> T {
        loop {
            // It may have come before it was waited for.
            if let Some(found) = is_it(self) {
                return found;
            }
            match line.told(Some).await {
                Told::Projects { projects } => self.project = projects.projects.into_iter().next(),
                Told::Done { id, problem } => self.done.push((id, problem)),
                other => self.chat.take(other),
            }
        }
    }

    fn thread(&self) -> Option<&aere_wire::Thread> {
        self.project.as_ref()?.threads.first()
    }

    /// The card of what `asks` wants, and what was answered.
    fn card(&self, asks: Id) -> Option<(Id, Option<String>)> {
        let chat = self.chat.0.as_ref()?;
        let mut cards = chat.entries.iter().filter_map(Card::read);
        cards.find_map(|card| match card.kind {
            CardKind::Permission { thread, answer, .. } if thread == asks => {
                Some((card.id, answer))
            }
            _ => None,
        })
    }
}

/// The project's own chat, written to from another machine, and a card in it
/// that is pressed there.
#[tokio::test]
async fn a_project_goes_on_from_another_machine() {
    let mut env = Env::start().await;
    let folder = env._dir.path().join("app");
    std::fs::create_dir(&folder).unwrap();
    let add = Request::AddProject {
        path: folder.to_string_lossy().into_owned(),
        name: None,
    };
    let Response::Project { project } = env.app.request(add).await.unwrap() else {
        panic!()
    };
    let project: Id = project.id.as_str().parse().unwrap();
    let mut line = let_in(&mut env).await;
    let mut heard = Heard::default();

    let hello = json!({ "id": "a", "project": project, "text": "hello there" });
    line.say(&json!({ "send": hello })).await;
    let own = |heard: &Heard| Some(heard.project.as_ref()?.coordinator.as_ref()?.id);
    let own = heard.until(&mut line, own).await;
    line.say(&json!({ "watch": { "chat": own } })).await;
    let answered = |heard: &Heard| {
        let is = heard.chat.has("agent", "echo: hello there");
        is.then_some(())
    };
    heard.until(&mut line, answered).await;
    assert!(heard.chat.0.as_ref().unwrap().state.is_coordinator);

    // One of its threads asks. The card stands in the coordinator's chat.
    let chat = Id::new();
    let new =
        json!({ "id": "b", "chat": chat, "agent": "fake", "project": project, "text": "approve" });
    line.say(&json!({ "newChat": new })).await;
    let (id, answer) = heard.until(&mut line, |heard| heard.card(chat)).await;
    assert_eq!(answer, None);
    // Else what is told below may be from before it asked.
    let waits = |heard: &Heard| (heard.thread()?.group == "needsYou").then_some(());
    heard.until(&mut line, waits).await;
    let press = json!({ "id": "c", "chat": own, "card": id, "action": "allowOnce" });
    line.say(&json!({ "card": press })).await;
    let answer = heard.until(&mut line, |heard| heard.card(chat)?.1).await;
    assert_eq!(answer, "Allowed once");

    // It is done, and says so.
    let ended = |heard: &Heard| {
        let row = heard.thread()?;
        matches!(&row.group[..], "review" | "idle").then(|| (row.id, row.label.clone()))
    };
    let ended = heard.until(&mut line, ended).await;
    assert_eq!(ended, (chat, Some("t1".into())));
    let resolve = json!({ "id": "d", "chat": chat, "_2": { "resolve": {} } });
    line.say(&json!({ "edit": resolve })).await;
    let is_resolved = |heard: &Heard| (heard.thread()?.group == "resolved").then_some(());
    heard.until(&mut line, is_resolved).await;
    let all_done = |heard: &Heard| (heard.done.len() == 4).then(|| heard.done.clone());
    let done = heard.until(&mut line, all_done).await;
    assert!(
        done.iter().all(|(_, problem)| problem.is_none()),
        "{done:?}"
    );
    env.daemon.shutdown().await;
}

#[tokio::test]
async fn a_phone_keeps_notes_here() {
    let mut env = Env::start().await;
    let folder = env._dir.path().join("app");
    std::fs::create_dir(&folder).unwrap();
    let add = Request::AddProject {
        path: folder.to_string_lossy().into_owned(),
        name: None,
    };
    let Response::Project { project } = env.app.request(add).await.unwrap() else {
        panic!()
    };
    let own: Id = project.id.as_str().parse().unwrap();
    let mut line = let_in_as(&mut env, device_of(DeviceKind::Phone)).await;
    // What agents made in it: nothing yet, and that is said.
    let made = line.told(|event| match event {
        Told::Artifacts { project, items } if project == own => Some(items),
        _ => None,
    });
    assert!(made.await.is_empty());
    line.say(&json!({ "notes": { "_0": true } })).await;
    for (id, owner) in [("a", own), ("b", Id::NO_PROJECT)] {
        let save = json!({ "owner": owner, "name": "Units", "text": "Kelvin, never Celsius" });
        line.say(&json!({ "changeNote": { "id": id, "_1": { "save": save } } }))
            .await;
    }
    let forget = json!({ "remember": { "_0": false } });
    line.say(&json!({ "changeNote": { "id": "c", "_1": forget } }))
        .await;
    let notes = line
        .told(|event| match event {
            Told::Notes { notes } if !notes.is_on => Some(notes),
            Told::Done { id, problem } => {
                assert_eq!(problem, None, "{id}");
                None
            }
            _ => None,
        })
        .await;
    let groups = notes.groups.iter().chain(notes.projects.iter().flatten());
    let all = groups.flat_map(|group| group.notes.iter().map(|note| (group.id, note)));
    let all: Vec<_> = all.map(|(of, note)| (of, &*note.name, &*note.by)).collect();
    let by = "Saved by you";
    assert_eq!(all, [(Id::NO_PROJECT, "Units", by), (own, "Units", by)]);

    let file = &notes.groups[0].notes[0].file;
    line.say(&json!({ "note": { "id": "d", "owner": own, "file": file } }))
        .await;
    let text = line.told(|event| match event {
        Told::Note { text, .. } => Some(text),
        _ => None,
    });
    assert_eq!(text.await.as_deref(), Some("Kelvin, never Celsius"));
    let config = std::fs::read_to_string(env.paths.config_file()).unwrap();
    assert!(config.contains("remember_chats = false"), "{config}");

    // The person turns it on again here, when nothing else is told any more.
    let quiet = tokio::time::timeout(Duration::from_secs(2), line.told(|_| None::<()>)).await;
    assert!(quiet.is_err());
    let on = Request::ChangeSetting {
        key: "threads.remember_chats".into(),
        value: json!(true),
    };
    env.app.request(on).await.unwrap();
    line.told(|event| match event {
        Told::Notes { notes } => notes.is_on.then_some(()),
        _ => None,
    })
    .await;
    env.daemon.shutdown().await;
}

/// It asked before anybody was there to be told.
#[tokio::test]
async fn a_question_from_before_is_shown_to_whoever_comes() {
    let mut env = Env::start().await;
    let folder = env._dir.path().join("app");
    std::fs::create_dir(&folder).unwrap();
    let add = Request::AddProject {
        path: folder.to_string_lossy().into_owned(),
        name: None,
    };
    let Response::Project { project } = env.app.request(add).await.unwrap() else {
        panic!()
    };
    let create = Request::CreateThread {
        project_id: project.id,
        harness: HarnessId(HarnessId::FAKE.into()),
        title: None,
    };
    let Response::Thread { thread } = env.app.request(create).await.unwrap() else {
        panic!()
    };
    let send = Request::SendMessage {
        thread_id: thread.id,
        text: "approve".into(),
        attachments: Vec::new(),
    };
    env.app.request(send).await.unwrap();
    let asks = async {
        while env.daemon.core.open_requests().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(HUNG, asks).await.expect("it asks");

    let mut line = let_in(&mut env).await;
    // The question itself, not only that the thread waits.
    let mut heard = Heard::default();
    let row = heard
        .until(&mut line, |heard| heard.thread().cloned())
        .await;
    assert!(row.question.is_some(), "{row:?}");
    env.daemon.shutdown().await;
}

#[tokio::test]
async fn an_agents_program_is_told_that_this_isnt_for_it() {
    let env = Env::start().await;
    let connection = ("SSH_CONNECTION", "192.0.2.7 50000 192.0.2.1 22");
    for given in [
        &[][..],
        &[("SSH_CONNECTION", "127.0.0.1 50000 127.0.0.1 22")],
        &[connection, (loft_core::SESSION_PASS_ENV, "one")],
        &[connection, (loft_core::THREAD_ENV, "one")],
    ] {
        let mut line = Line::attach(&env.paths, given);
        let said = line.hear().await.expect("why");
        let no = Greeting::Refused {
            why: Refusal::NotForAgents,
        };
        assert_eq!(aere_wire::read::<Greeting>(&said), Some(no));
        assert_eq!(line.hear().await, None);
        assert!(!line.child.wait().await.unwrap().success());
    }
    env.daemon.shutdown().await;
}

/// The page is closed: every window hears that one asks, and nothing else of the door.
#[tokio::test]
async fn one_that_asks_is_heard_of_without_the_page() {
    let mut env = Env::start().await;
    let share = Request::DoorShare { on: true };
    assert_eq!(env.app.request(share).await.unwrap(), Response::Ok);
    env.app.unsubscribe(env.page);
    let asks = env.app.subscribe(Topic::DoorAsks);

    let mut laptop = device();
    let mut line = Line::over_ssh(&env.paths);
    line.say(&laptop.hello()).await;
    let step = line.step(&mut laptop).await;
    let DeviceStep::ShowCode(code) = step else {
        panic!("the person is asked: {step:?}");
    };
    let hears = async |env: &mut Env| loop {
        if let ClientEvent::Snapshot { sub_id, snapshot } = env.events.recv().await.unwrap()
            && sub_id == asks
            && let Snapshot::Door { status } = snapshot
        {
            return status;
        }
    };
    let mut status = (tokio::time::timeout(HUNG, hears(&mut env)).await).expect("in time");
    let asking = status.asking.take().unwrap();
    assert_eq!((&asking.name[..], &asking.code), ("Laptop", &code));
    // (Sharing is on: a yes lets in nobody else.)
    let only = DoorStatus {
        is_sharing: true,
        ..DoorStatus::default()
    };
    assert_eq!(status, only);

    // It gave up.
    drop(line);
    let status = (tokio::time::timeout(HUNG, hears(&mut env)).await).expect("in time");
    assert_eq!(status, DoorStatus::default());
    env.daemon.shutdown().await;
}

/// The port opens with the page and goes with it, and a program on this
/// computer hears nothing there.
#[tokio::test]
async fn it_listens_only_while_the_page_is_open() {
    let mut env = Env::start().await;
    let port = env
        .shows(|status| status.port.is_some())
        .await
        .port
        .unwrap();
    // It says the first words of a line to everybody else.
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut line = DirectLine::new(Side::Dials);
    socket.write_all(&line.outgoing()).await.unwrap();
    let mut said = Vec::new();
    let read = tokio::time::timeout(HUNG, socket.read_to_end(&mut said)).await;
    // On Windows a line that is closed at once is an error.
    read.expect("in time").ok();
    assert!(said.is_empty(), "{said:?}");

    env.app.subscribe(Topic::Door);
    // Every window follows this one, whatever it shows: that opens nothing.
    env.app.subscribe(Topic::DoorAsks);
    env.app.unsubscribe(env.page);
    let status = env
        .shows(|status| !status.is_looking && status.port.is_none())
        .await;
    assert!(!status.is_sharing && status.invite.is_none());
    env.daemon.shutdown().await;
}

/// Two engines on this computer, each of which takes the other for another computer.
#[tokio::test]
async fn the_person_connects_another_computer_from_here() {
    let elsewhere = || Env::start_as(|_| {}, Arc::new(|_| false));
    let (mut here, mut there) = (elsewhere().await, elsewhere().await);
    let port = there.shows(|status| status.port.is_some()).await.port;
    let keys = KeyStore::open(there.paths.door_dir()).unwrap();
    let route = Route {
        addresses: vec!["127.0.0.1".into()],
        port: port.unwrap(),
    };
    let sign = sign_of(keys.identity().unwrap().id());
    let invite = Invite::new("There".into(), "linux".into(), sign, route);

    let nobody = Request::DoorConnect {
        to: "0123456789abcdef".into(),
    };
    let nobody = here.app.request(nobody).await;
    assert_eq!(nobody.unwrap_err().code, ErrorCode::NotFound);
    let connect = Request::DoorConnect { to: invite.text() };
    assert_eq!(here.app.request(connect).await.unwrap(), Response::Ok);
    let code = |status: &DoorStatus| status.connecting.as_ref()?.code.clone();
    let shown = here.shows(|status| code(status).is_some()).await;
    let code = code(&shown).unwrap();
    let asked = there.shows(|status| status.asking.is_some()).await;
    assert_eq!(asked.asking.unwrap().code, code);

    // Both have to say yes, in either order.
    let yes = Request::DoorAnswer {
        allow: true,
        code: code.clone(),
    };
    assert_eq!(there.app.request(yes).await.unwrap(), Response::Ok);
    let yes = Request::DoorConfirm { allow: true, code };
    assert_eq!(here.app.request(yes).await.unwrap(), Response::Ok);
    let is_on = |status: &DoorStatus| {
        let machine = status.devices.first().and_then(|one| one.machine.as_ref());
        machine.is_some_and(|one| one.state == DoorMachineState::On)
    };
    let status = here.shows(is_on).await;
    assert_eq!((status.devices.len(), status.connecting), (1, None));
    let machine = status.devices[0].id.clone();
    uses_an_agent_there(&mut here, &there, machine).await;
    here.daemon.shutdown().await;
    there.daemon.shutdown().await;
}

/// By its address, through a stand-in for `ssh` that runs what a real one would run there.
#[cfg(unix)]
#[tokio::test]
async fn the_person_adds_another_computer_over_ssh() {
    let elsewhere: Arc<dyn Fn(IpAddr) -> bool + Send + Sync> = Arc::new(|_| false);
    let mut there = Env::start_as(|_| {}, elsewhere.clone()).await;
    let share = Request::DoorShare { on: true };
    assert_eq!(there.app.request(share).await.unwrap(), Response::Ok);
    let ssh = there._dir.path().join("ssh");
    let args = there._dir.path().join("args");
    let program = env!("CARGO_BIN_EXE_agentloftd");
    let script = format!(
        r#"#!/bin/sh
unset AGENTLOFT_SESSION_PASS AGENTLOFT_THREAD_ID
for command; do :; done
case "$*" in
    *stranger*) echo 'Host key verification failed.' >&2; exit 255;;
    *' windows '*) case "$command" in
        cmd*) echo agentloft-on-windows >&2;;
        *) echo 'sh is no command' >&2; exit 1;;
    esac;;
    *) printf '%s\n' "$@" > '{}';;
esac
echo 'Welcome to this machine'
SSH_CONNECTION='192.0.2.7 50000 192.0.2.1 22' exec '{program}' --home '{}' attach
"#,
        args.display(),
        there.paths.home.display()
    );
    loft_config::write_program(&ssh, script).unwrap();
    let mut here = Env::start_over(|_| {}, elsewhere, Some(ssh.into())).await;
    let mut other = here.app.subscribe(Topic::Machines);

    let add = |address: &str| Request::DoorConnectSsh {
        address: address.into(),
    };
    let no = here.app.request(add("-oProxyCommand=evil")).await;
    assert_eq!(no.unwrap_err().code, ErrorCode::BadRequest);
    let stranger = here.app.request(add("stranger")).await;
    assert_eq!(stranger.unwrap(), Response::Ok);
    let problem = |status: &DoorStatus| status.connecting.as_ref()?.problem.clone();
    let shown = here.shows(|status| problem(status).is_some()).await;
    assert!(
        problem(&shown)
            .unwrap()
            .contains("never connected to it before")
    );

    for (address, name) in [("me@workbox.local:2222", "workbox"), ("windows", "windows")] {
        assert_eq!(here.app.request(add(address)).await.unwrap(), Response::Ok);
        let code = |status: &DoorStatus| status.connecting.as_ref()?.code.clone();
        let shown = here.shows(|status| code(status).is_some()).await;
        assert_eq!(shown.connecting.as_ref().unwrap().name, name);
        let code = code(&shown).unwrap();
        let asked = there.shows(|status| status.asking.is_some()).await;
        let asking = asked.asking.unwrap();
        assert!(asking.is_over_ssh);
        assert_eq!(asking.code, code);
        // Nobody has to say yes here.
        let yes = Request::DoorAnswer { allow: true, code };
        assert_eq!(there.app.request(yes).await.unwrap(), Response::Ok);
        let shown = here.shows(|status| status.connecting.is_none()).await;
        assert!(shown.devices.is_empty(), "it can't come in here");

        let machine = here.opens(other).await;
        assert!(machine.is_one_way);
        uses_an_agent_there(&mut here, &there, machine.id.clone()).await;
        let id = machine.id;
        let remove = Request::DoorRemove { id };
        assert_eq!(here.app.request(remove).await.unwrap(), Response::Ok);
        // There it would be let in again without a question.
        let device = there.shows(|status| !status.devices.is_empty()).await;
        let id = device.devices[0].id.clone();
        let remove = Request::DoorRemove { id };
        assert_eq!(there.app.request(remove).await.unwrap(), Response::Ok);
        here.app.unsubscribe(other);
        other = here.app.subscribe(Topic::Machines);
    }
    let args = std::fs::read_to_string(args).unwrap();
    assert!(args.contains("BatchMode=yes\n") && args.contains("ForwardAgent=no\n"));
    assert!(
        args.contains("\n-p\n2222\n--\nme@workbox.local\nsh -c '"),
        "{args}"
    );
    assert!(args.contains("attach; fi"));
    here.daemon.shutdown().await;
    there.daemon.shutdown().await;
}

/// The person here starts a chat on that machine and reads its answer, as the
/// app does it.
async fn uses_an_agent_there(here: &mut Env, there: &Env, machine: String) {
    let folder = there._dir.path().join("site");
    std::fs::create_dir_all(&folder).unwrap();
    let act = |act| Request::Machine {
        machine: machine.clone(),
        act,
    };
    let folders = here.app.request(act(MachineAct::Folders { path: None }));
    let Response::MachineFolders { folders } = folders.await.unwrap() else {
        panic!("folders were asked for");
    };
    let site = folders.folders.iter().find(|one| one.name == "site");
    let add = MachineAct::AddProject {
        folder: site.expect("the folder there").path.clone(),
        name: "Site".into(),
        agent: None,
        icon: None,
        id: Id::new().to_string(),
    };
    assert_eq!(here.app.request(act(add)).await.unwrap(), Response::Ok);
    let machines = here.app.subscribe(Topic::Machines);
    let project = loop {
        let event = tokio::time::timeout(HUNG, here.events.recv()).await;
        let ClientEvent::Snapshot { snapshot, .. } = event.expect("in time").unwrap() else {
            continue;
        };
        if let Snapshot::Machines { machines, here, .. } = snapshot {
            assert!(!here.is_empty());
            assert!(machines.len() == 1 && machines[0].is_on());
            if let Some(project) = machines[0].projects.iter().find(|it| it.name == "Site") {
                break project.id.clone();
            }
        }
    };
    here.app.unsubscribe(machines);

    let chat = Id::new().to_string();
    let new = MachineAct::NewChat {
        chat: chat.clone(),
        folder: None,
        agent: None,
        text: "slow good morning".into(),
    };
    assert_eq!(here.app.request(act(new)).await.unwrap(), Response::Ok);
    let id = ThreadId::there(&machine, &chat);
    here.app.subscribe(Topic::Thread(id.clone()));
    let mut model = None::<ThreadModel>;
    let is_answered = |model: &ThreadModel| {
        let has_ended = model
            .turns
            .iter()
            .any(|it| it.status == TurnStatus::Completed);
        let says = |item: &Item| match &item.body {
            ItemBody::AssistantMessage { text } => text.contains("good morning"),
            _ => false,
        };
        has_ended && model.items.iter().any(says)
    };
    while !model.as_ref().is_some_and(is_answered) {
        let event = tokio::time::timeout(HUNG, here.events.recv()).await;
        match event.expect("in time").unwrap() {
            ClientEvent::Snapshot {
                snapshot: all @ Snapshot::Thread { .. },
                ..
            } => model = ThreadModel::from_snapshot(all),
            ClientEvent::Event { event, .. } => {
                model.as_mut().unwrap().apply_event(&event);
            }
            ClientEvent::Delta { delta, .. } => {
                assert!(model.as_mut().unwrap().apply_delta(&delta));
            }
            ClientEvent::Fatal(err) => panic!("{err}"),
            _ => {}
        }
    }
    // It is that machine's chat, and nothing of it is kept here.
    here.app.subscribe(Topic::Workspace);
    let kept = async {
        loop {
            if let Some(ClientEvent::Snapshot {
                snapshot: Snapshot::Workspace { threads, .. },
                ..
            }) = here.events.recv().await
            {
                return threads;
            }
        }
    };
    let kept = tokio::time::timeout(HUNG, kept).await.expect("in time");
    assert!(kept.is_empty(), "{kept:?}");
    let gone = act(MachineAct::RemoveProject { project });
    assert_eq!(here.app.request(gone).await.unwrap(), Response::Ok);
    let machine = "nobody".to_owned();
    let act = MachineAct::TryAgain;
    let nobody = here.app.request(Request::Machine { machine, act }).await;
    assert!(nobody.is_err());
}

/// Without a door the app hears why, and it can't be asked for anything.
#[tokio::test]
async fn an_engine_without_a_door_says_so() {
    // Not a folder, so there is no place for a key in it.
    let prepare = |paths: &Paths| std::fs::write(paths.door_dir(), "x").unwrap();
    let mut env = Env::start_with(prepare).await;
    let status = env.shows(|_| true).await;
    assert!(status.problem.is_some() && status.port.is_none());
    let share = env.app.request(Request::DoorShare { on: true }).await;
    assert_eq!(share.unwrap_err().code, ErrorCode::Unsupported);
    let mut line = Line::over_ssh(&env.paths);
    let said = line.hear().await.expect("why");
    let no = Greeting::Refused {
        why: Refusal::NotOpen,
    };
    assert_eq!(aere_wire::read::<Greeting>(&said), Some(no));
    assert_eq!(line.hear().await, None);
    env.daemon.shutdown().await;
}
