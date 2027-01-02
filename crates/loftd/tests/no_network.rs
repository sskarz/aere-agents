// Changed for Aere Agents.
//! The engine as it ships, a chat with the stand-in agent, and nothing that
//! tries to reach another computer until the person asks for something that is
//! there.
//!
//! What this covers is the start and one chat in a folder without git, for as
//! long as the chat takes. What the engine does later or for a project with a
//! remote is in `docs/network.md`.

use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_protocol::*;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Engine {
    child: Child,
    client: Client,
    events: tokio::sync::mpsc::UnboundedReceiver<ClientEvent>,
    dir: tempfile::TempDir,
}

/// What the engine gets from the system it runs on.
const KEPT: &[&str] = &[
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "TMPDIR",
];

/// Programs the engine knows how to start and that may reach the network,
/// real agents among them. It finds these stand-ins first: they note how they
/// were called, and fail.
#[cfg(unix)]
const PROGRAMS: &[&str] = &[
    "git",
    "gh",
    "ssh",
    "systemd-inhibit",
    "tailscale",
    "cloudflared",
    "curl",
    "npm",
    "pnpm",
    "bun",
    "brew",
    "node",
    "claude",
    "codex",
    "opencode",
    "agy",
    "gemini",
    "kiro-cli",
    "copilot",
    "cursor-agent",
    "adb",
    "xcrun",
];

impl Engine {
    async fn start(config: &str, prepare: impl FnOnce(&mut Command)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        std::fs::write(paths.config_file(), config).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_aere-agentsd"));
        command.env_clear();
        for (name, value) in std::env::vars_os() {
            if name
                .to_str()
                .is_some_and(|n| KEPT.contains(&n.to_ascii_uppercase().as_str()))
            {
                command.env(name, value);
            }
        }
        let person = dir.path().join("person");
        std::fs::create_dir(&person).unwrap();
        // Its own folder of programs, and a login shell that names no other.
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        #[cfg(unix)]
        {
            use loft_config::write_program;
            let calls = dir.path().join("calls");
            let stand_in = format!(
                "#!/bin/sh\necho \"${{0##*/}} $*\" >> '{}'\nexit 1\n",
                calls.display()
            );
            for program in PROGRAMS {
                write_program(&bin.join(program), &stand_in).unwrap();
            }
            let shell = dir.path().join("shell");
            let is_told = format!(
                "#!/bin/sh\n[ -z \"$AERE_AGENTS_SESSION_PASS$AERE_AGENTS_THREAD_ID\" ] || \
                 echo 'a session of an agent' >> '{}'\nexec /usr/bin/env -0\n",
                calls.display()
            );
            write_program(&shell, &is_told).unwrap();
            command.env("SHELL", shell);
        }
        command.env("PATH", &bin);
        for home in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
            command.env(home, &person);
        }
        command
            // As if a program of an agent's started it: that is not handed on.
            .env("AERE_AGENTS_SESSION_PASS", "an agent's")
            .env("AERE_AGENTS_THREAD_ID", "an agent's")
            .env("AERE_AGENTS_FAKE_DEVICES", "1")
            .arg("--home")
            .arg(&paths.home)
            .arg("run")
            .current_dir(&person)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        prepare(&mut command);
        let mut child = command.spawn().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let (client, events) = loop {
            match Client::connect(&paths, ClientKind::Test, "test").await {
                Ok(connected) => break connected,
                Err(err) => {
                    let ended = child.try_wait().unwrap();
                    assert!(ended.is_none(), "the engine ended: {ended:?}");
                    assert!(std::time::Instant::now() < deadline, "{err:#}");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        Self {
            child,
            client,
            events,
            dir,
        }
    }

    /// One message to the stand-in agent, and its whole answer.
    async fn chat(&mut self) {
        let project = self.dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let added = Request::AddProject {
            path: project.to_string_lossy().into_owned(),
            name: None,
        };
        let Ok(Response::Project { project }) = self.client.request(added).await else {
            panic!("no project");
        };
        let created = Request::CreateThread {
            project_id: project.id,
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        };
        let Ok(Response::Thread { thread }) = self.client.request(created).await else {
            panic!("no thread");
        };
        let done = |turn: &Turn| turn.status == TurnStatus::Completed;
        self.client.subscribe(Topic::Thread(thread.id.clone()));
        self.client
            .request(Request::SendMessage {
                thread_id: thread.id,
                text: "hello".into(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let answered = async {
            loop {
                match self.events.recv().await.expect("the engine is gone") {
                    // It may be over before the subscription is.
                    ClientEvent::Snapshot {
                        snapshot: Snapshot::Thread { turns, .. },
                        ..
                    } if turns.iter().any(done) => break,
                    ClientEvent::Event { event, .. } => {
                        if let Event::TurnUpdated { turn } = event.event
                            && done(&turn)
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), answered)
            .await
            .expect("the agent never answered");
    }

    /// What it started of [`PROGRAMS`]. Asking git about a folder on this
    /// computer is none of the network's.
    fn programs_started(&self) -> Vec<String> {
        const ELSEWHERE: &[&str] = &["fetch", "pull", "push", "clone", "ls-remote", "submodule"];
        std::fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|call| {
                !call.starts_with("git ") || call.split(' ').any(|word| ELSEWHERE.contains(&word))
            })
            .map(str::to_owned)
            .collect()
    }

    /// What opening Settings ▸ Usage asks for.
    async fn usage(&self) {
        let report = Request::UsageReport {
            utc_offset_min: 0,
            from_day: None,
            to_day: None,
        };
        self.client.request(report).await.unwrap();
    }

    /// The person has it get an agent that isn't there, which comes from
    /// npm.
    async fn sets_up_an_agent(&self) {
        let _ = std::fs::remove_file(self.dir.path().join("bin/codex"));
        let codex = Request::SetUpAgent {
            harness: HarnessId(HarnessId::CODEX.into()),
            action: AgentAction::SetUp,
        };
        // It may be gone before it answers.
        let _ = self.client.request(codex).await;
    }

    /// Asks it to stop, and says how it ended.
    async fn stop(&mut self) -> std::process::ExitStatus {
        // The answer may be lost: the engine is going.
        let _ = self
            .client
            .request(Request::Shutdown {
                reason: ShutdownReason::User,
            })
            .await;
        self.ended().await
    }

    async fn ended(&mut self) -> std::process::ExitStatus {
        for _ in 0..3000 {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the engine never ended");
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A proxy that lets nothing through and notes what it was asked for: every
/// request that goes by the system's proxy settings, as the engine's own do.
fn proxy() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let notes = asked.clone();
    std::thread::spawn(move || {
        for (n, stream) in listener.incoming().flatten().enumerate() {
            // Noted now: it may never say what it wants.
            notes.lock().unwrap().push("connected".to_owned());
            let notes = notes.clone();
            std::thread::spawn(move || answer(stream, &notes, n));
        }
    });
    (address, asked)
}

fn answer(mut stream: TcpStream, notes: &Mutex<Vec<String>>, n: usize) {
    let mut line = String::new();
    let mut lines = BufReader::new(stream.try_clone().unwrap());
    let _ = lines.read_line(&mut line);
    notes.lock().unwrap()[n] = line.trim().to_owned();
    while lines.read_line(&mut line).is_ok_and(|read| read > 2) {}
    let _ = stream.write_all(b"HTTP/1.1 502 No\r\nContent-Length: 0\r\n\r\n");
}

fn through(proxy: &str) -> impl FnOnce(&mut Command) {
    move |command| {
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command.env(name, proxy);
            if cfg!(unix) {
                command.env(name.to_ascii_lowercase(), proxy);
            }
        }
    }
}

/// The settings are those that once meant a list of prices, a website and a
/// tunnel while the engine serves its page to this computer.
#[tokio::test]
async fn it_asks_the_internet_for_nothing_by_itself() {
    const CONFIG: &str = r#"
[usage]
price_catalog = "https://example.com"
[web]
enabled = true
port = 0
tunnel = "quick"
website = "https://example.com"
cloudflared_cli = "cloudflared"
cloudflare_cert = "cert.pem"
"#;
    let (address, asked) = proxy();
    let mut engine = Engine::start(CONFIG, through(&address)).await;
    // The engine answers before its page is up; this waits for it.
    let reloaded = engine.client.request(Request::ReloadConfig).await;
    assert!(reloaded.is_ok(), "{reloaded:?}");
    let web = engine.client.request(Request::WebStatus).await;
    let Ok(Response::WebStatus { status }) = web else {
        panic!("{web:?}");
    };
    assert!(status.running && !status.remote, "{status:?}");
    engine.chat().await;
    engine.usage().await;
    assert_eq!(*asked.lock().unwrap(), [""; 0]);
    assert_eq!(engine.programs_started(), [""; 0]);

    // The trap works: what the person asks for goes into it.
    engine.sets_up_an_agent().await;
    let npm = async {
        let is_npm = |line: &String| line.starts_with("CONNECT registry.npmjs.org:443");
        while !asked.lock().unwrap().iter().any(is_npm) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), npm)
        .await
        .expect("npm was never asked");
    assert!(engine.stop().await.success());
}

/// The same without trusting anybody to use a proxy: Linux ends the engine
/// the moment it opens a socket to the internet, whatever it is for.
#[cfg(target_os = "linux")]
mod sockets {
    use super::*;
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

    /// The engine may not call `socket(AF_INET…)` or `socket(AF_INET6…)`:
    /// Linux ends it. A program it starts would end alone, so those are
    /// watched by [`Engine::programs_started`].
    #[allow(unsafe_code)]
    fn no_internet(command: &mut Command) {
        // The first 32 bits of an argument's 64.
        const LOW: u32 = if cfg!(target_endian = "little") { 0 } else { 4 };
        const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
        const EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
        const ANSWER: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
        const fn step(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
            libc::sock_filter { code, jt, jf, k }
        }
        static RULES: [libc::sock_filter; 7] = [
            step(LOAD, 0, 0, 0),
            step(EQUAL, 0, 3, libc::SYS_socket as u32),
            step(LOAD, 0, 0, 16 + LOW),
            step(EQUAL, 2, 0, libc::AF_INET as u32),
            step(EQUAL, 1, 0, libc::AF_INET6 as u32),
            step(ANSWER, 0, 0, libc::SECCOMP_RET_ALLOW),
            step(ANSWER, 0, 0, libc::SECCOMP_RET_KILL_PROCESS),
        ];
        let install = || {
            let program = libc::sock_fprog {
                len: RULES.len() as u16,
                filter: RULES.as_ptr().cast_mut(),
            };
            // SAFETY: the kernel only reads `program` and the rules it points
            // to, and both outlive the calls.
            let failed = unsafe {
                libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || libc::prctl(
                        libc::PR_SET_SECCOMP,
                        libc::SECCOMP_MODE_FILTER,
                        &raw const program,
                    ) != 0
            };
            if failed {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        };
        // SAFETY: between fork and exec it makes two system calls and
        // allocates nothing.
        unsafe { command.pre_exec(install) };
    }

    #[tokio::test]
    async fn a_chat_opens_no_socket_to_the_internet() {
        let mut engine = Engine::start("", no_internet).await;
        engine.chat().await;
        engine.usage().await;
        let status = engine.stop().await;
        assert!(status.success(), "{status:?}");
        assert_eq!(engine.programs_started(), [""; 0]);

        // The rule holds: getting an agent ends it, before a word is said.
        // (Through a proxy, whose address is one of numbers: nobody else is
        // asked for a name.)
        let mut engine = Engine::start("", |command| {
            through("http://127.0.0.1:1")(command);
            no_internet(command);
        })
        .await;
        engine.sets_up_an_agent().await;
        assert_eq!(engine.ended().await.signal(), Some(libc::SIGSYS));
    }
}
