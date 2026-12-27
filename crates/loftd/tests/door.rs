// Added for Aere Agents.
//! Another machine of the person's, from its first word to an agent's answer:
//! the real daemon and the real `agentloftd attach`, as `ssh` would run it.

use aere_secure::{
    DeviceHandshake, DeviceStep, DirectLine, Identity, Invite, KeyStore, Side, sign_of,
};
use aere_wire::{
    DeviceKind, Event as Told, Greeting, Id, Numbered, Refusal, Request as Asked, Route,
};
use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_protocol::*;
use loftd::door::DoorOptions;
use loftd::{Daemon, DaemonOptions};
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
    let identity = Arc::new(Identity::new());
    DeviceHandshake::new(identity, "Laptop", DeviceKind::Mac, None, None)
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
    here.daemon.shutdown().await;
    there.daemon.shutdown().await;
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
