// Added for Aere Agents.
//! An agent on one computer works on another one of the person's, all of it real but the agent: two engines with their doors, the encrypted
//! line between them, `aere-ssh`, the system's `ssh` and its `sshd`.
#![cfg(unix)]

mod agents;

use aere_secure::{Invite, KeyStore, sign_of};
use aere_wire::Route;
use agents::Agents;
use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_core::SESSION_PASS_ENV;
use loft_protocol::*;
use loftd::door::DoorOptions;
use loftd::{Daemon, DaemonOptions};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedReceiver;

/// Long enough for a busy machine; only a hung test waits for it.
const HUNG: Duration = Duration::from_secs(60);

struct Computer {
    dir: tempfile::TempDir,
    paths: Paths,
    agents: Agents,
    daemon: Daemon,
    app: Client,
    events: UnboundedReceiver<ClientEvent>,
}

impl Computer {
    async fn start() -> Self {
        // (A socket's path has little room.)
        let dir = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        let paths = Paths::new(dir.path().canonicalize().unwrap().join("home"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        // No browser is started.
        let missing = dir.path().join("no-such-browser");
        let config = format!("[browser]\nexecutable = {:?}\n", missing.to_string_lossy());
        std::fs::write(paths.config_file(), config).unwrap();
        let agents = Agents::default();
        let daemon = Daemon::start(DaemonOptions {
            paths: paths.clone(),
            harnesses: vec![Arc::new(agents.clone())],
            capture_login_env: false,
            check_agent_updates: false,
            mcp_bridge: Agents::bridge(&paths),
            web_bundle: None,
            door: Some(DoorOptions {
                ports: vec![0],
                is_announced: false,
                tailscale: Some(Arc::new(|| None)),
                home: Some(dir.path().to_owned()),
                ssh: None,
                // Each takes the other for another computer.
                is_this_machine: Arc::new(|_| false),
            }),
            device_backends: Some(Vec::new()),
        });
        let daemon = daemon.await.unwrap();
        let (app, events) = Client::connect(&paths, ClientKind::Test, "app")
            .await
            .unwrap();
        app.subscribe(Topic::DoorPage);
        Self {
            dir,
            paths,
            agents,
            daemon,
            app,
            events,
        }
    }

    async fn hears<T>(&mut self, mut is_it: impl FnMut(ClientEvent) -> Option<T>) -> T {
        let heard = async {
            loop {
                if let Some(it) = is_it(self.events.recv().await.expect("the daemon runs")) {
                    return it;
                }
            }
        };
        tokio::time::timeout(HUNG, heard).await.expect("in time")
    }

    async fn shows<T>(&mut self, mut is_it: impl FnMut(DoorStatus) -> Option<T>) -> T {
        self.hears(|event| match event {
            ClientEvent::Snapshot {
                snapshot: Snapshot::Door { status },
                ..
            } => is_it(status),
            _ => None,
        })
        .await
    }

    async fn does(&self, request: Request) -> Response {
        self.app.request(request).await.unwrap()
    }

    /// In a project of its own, followed by the app.
    async fn chat(&self) -> ThreadId {
        let folder = self.dir.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.to_string_lossy().into_owned();
        let added = self.does(Request::AddProject { path, name: None }).await;
        let Response::Project { project } = added else {
            panic!()
        };
        let create = Request::CreateThread {
            project_id: project.id,
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        };
        let Response::Thread { thread } = self.does(create).await else {
            panic!()
        };
        self.app.subscribe(Topic::Thread(thread.id.clone()));
        thread.id
    }

    async fn asked(&mut self) -> RuntimeRequest {
        self.hears(|event| match event {
            ClientEvent::Event { event, .. } => match event.event {
                Event::RequestOpened { request } => Some(request),
                _ => None,
            },
            _ => None,
        })
        .await
    }

    async fn says(&self, request: RuntimeRequest, decision: DecisionKind) {
        let answer = Request::RespondRequest {
            thread_id: request.thread_id,
            request_id: request.id,
            decision,
            reply: None,
        };
        assert_eq!(self.does(answer).await, Response::Ok);
    }

    async fn set_work(&self, machine: Option<String>, may: MayWork) -> MachineWork {
        let set = Request::SetMachineWork { machine, may };
        let Response::MachineWork { work } = self.does(set).await else {
            panic!()
        };
        work
    }
}

/// Both people say yes. Answers the key of `there`.
async fn connect(here: &mut Computer, there: &mut Computer) -> String {
    let port = there.shows(|status| status.port).await;
    let keys = KeyStore::open(there.paths.door_dir()).unwrap();
    let route = Route {
        addresses: vec!["127.0.0.1".into()],
        port,
    };
    let id = keys.identity().unwrap().id().to_owned();
    let invite = Invite::new("Mac Mini".into(), "linux".into(), sign_of(&id), route);
    here.does(Request::DoorConnect { to: invite.text() }).await;
    let code = here.shows(|status| status.connecting?.code).await;
    there.shows(|status| status.asking).await;
    let allow = true;
    let yes = Request::DoorAnswer {
        allow,
        code: code.clone(),
    };
    there.does(yes).await;
    here.does(Request::DoorConfirm { allow, code }).await;
    let is_on = |one: &DoorMachine| one.state == DoorMachineState::On;
    here.shows(|status| status.devices.first()?.machine.clone().filter(is_on))
        .await;
    id
}

struct Said {
    code: Option<i32>,
    out: String,
    err: String,
}

struct Agent {
    ssh: PathBuf,
    key: String,
}

impl Agent {
    fn command(&self, words: &[&str]) -> Command {
        let mut command = Command::new(&self.ssh);
        command
            .args(words)
            .env(SESSION_PASS_ENV, &self.key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    async fn runs(&self, words: &[&str], input: &[u8]) -> Said {
        let mut child = self.command(words).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let writes = async {
            // (One that ends before it read all.)
            stdin.write_all(input).await.ok();
            drop(stdin);
        };
        let both = async { tokio::join!(writes, child.wait_with_output()).1 };
        let said = tokio::time::timeout(HUNG, both).await.expect("in time");
        let said = said.unwrap();
        Said {
            code: said.status.code(),
            out: String::from_utf8(said.stdout).unwrap(),
            err: String::from_utf8(said.stderr).unwrap(),
        }
    }
}

async fn is_there(path: &Path) {
    let there = async {
        while !path.is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let there = tokio::time::timeout(HUNG, there).await;
    there.unwrap_or_else(|_| panic!("{} isn't there", path.display()));
}

async fn is_gone(pid: &str) {
    let gone = async {
        loop {
            // (One that ended and that nobody asked after is gone, too.)
            let asks = Command::new("ps").args(["-o", "stat=", "-p", pid]).output();
            let stat = String::from_utf8(asks.await.unwrap().stdout).unwrap();
            if stat.trim().is_empty() || stat.trim().starts_with('Z') {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(HUNG, gone).await.expect("it runs on");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_here_works_on_the_other_computer() {
    let (mut here, mut there) = (Computer::start().await, Computer::start().await);
    let bin = here.paths.home.join("bin");
    let ssh = bin.join("aere-ssh");
    assert!(!ssh.exists(), "there is no machine for it");
    let machine = connect(&mut here, &mut there).await;
    is_there(&ssh).await;
    let Response::MachineWork { work } = here.does(Request::MachineWork).await else {
        panic!()
    };
    let [other] = &work.machines[..] else {
        panic!("{work:?}")
    };
    assert_eq!((&other.id, other.may), (&machine, MayWork::Ask));
    assert!(!other.is_shut && work.here == Some(MayWork::Ask));
    // Both are this computer, so it is called as that is.
    let config = std::fs::read_to_string(here.paths.home.join("run/aere-ssh/config")).unwrap();
    let mut hosts = config
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Host "));
    let mini = hosts.next().unwrap().to_owned();
    let (mini, name) = (mini.as_str(), other.name.clone());
    let chat = here.chat().await;
    let key = here.agents.key(&here.paths, &chat).await;
    let agent = Agent {
        ssh,
        key: key.expose().to_owned(),
    };

    // The person is asked here, with the command. Nobody asks there.
    let echo = [mini, "echo no"];
    let (said, ()) = tokio::join!(agent.runs(&echo, b""), async {
        let request = here.asked().await;
        let on = request.on_machine().expect("it is about a machine");
        assert_eq!((&on.id, &*on.name), (&machine, &*name));
        let card = request.detail.to_string();
        assert!(card.contains("The first one: echo no"), "{card}");
        here.says(request, DecisionKind::Deny).await;
    });
    assert_eq!((said.code, &*said.out), (Some(255), ""));
    assert!(said.err.contains("said no"), "{}", said.err);

    // (The no holds until the person writes something.)
    let send = Request::SendMessage {
        thread_id: chat.clone(),
        text: "go on".into(),
        attachments: vec![],
    };
    here.does(send).await;
    let big = "0123456789abcdef".repeat(256 * 1024);
    let count = [mini, "wc -c; echo \"$HOME\" >&2; exit 7"];
    let (said, ()) = tokio::join!(agent.runs(&count, big.as_bytes()), async {
        let request = here.asked().await;
        here.says(request, DecisionKind::AllowSession).await;
    });
    assert_eq!(said.code, Some(7), "{}", said.err);
    assert_eq!(said.out.trim(), big.len().to_string());

    // It isn't asked again in this chat, and as much comes back.
    let said = agent
        .runs(&[mini, "head -c 4194304 /dev/zero | tr '\\0' x"], b"")
        .await;
    assert_eq!(said.code, Some(0), "{}", said.err);
    assert!(said.out.len() == 4_194_304 && said.out.bytes().all(|byte| byte == b'x'));

    // The person stops what goes on.
    let pid = there.dir.path().join("pid");
    let sleeps = format!(
        "echo $$ > '{0}.new' && mv '{0}.new' '{0}'; exec sleep 1000",
        pid.display()
    );
    let stop = Request::StopMachineWork {
        thread_id: chat.clone(),
        machine: machine.clone(),
    };
    let words = [mini, &sleeps];
    let (said, ()) = tokio::join!(agent.runs(&words, b""), async {
        is_there(&pid).await;
        here.does(stop).await;
    });
    assert_eq!(said.code, Some(255), "{}", said.err);
    is_gone(std::fs::read_to_string(&pid).unwrap().trim()).await;

    // Always, here: but this chat was stopped, so it asks. Then never, there, which ends what runs.
    std::fs::remove_file(&pid).unwrap();
    let work = here.set_work(Some(machine.clone()), MayWork::Always).await;
    assert_eq!(work.machines[0].may, MayWork::Always);
    let (said, ()) = tokio::join!(agent.runs(&words, b""), async {
        let request = here.asked().await;
        here.says(request, DecisionKind::AllowOnce).await;
        is_there(&pid).await;
        there.set_work(None, MayWork::Never).await;
    });
    assert_eq!(said.code, Some(255), "{}", said.err);
    is_gone(std::fs::read_to_string(&pid).unwrap().trim()).await;
    // There is no machine left for it.
    let gone = async {
        while agent.ssh.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(HUNG, gone).await.expect("it is gone");

    here.daemon.shutdown().await;
    there.daemon.shutdown().await;
}
