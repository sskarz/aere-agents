//! The way of an agent's command to another machine, with the real `ssh` and the real `sshd`. Only what lies between the two, the engines and
//! the line between them, is a socket here and a few lines of Python.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aere_secure::SshKey;
use aere_ssh::files::{self, Machine};
use aere_ssh::{Opening, Session};
use tempfile::TempDir;
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::sync::watch;

/// Only so that a hung test ends.
const LONG: Duration = Duration::from_secs(60);

const HELPER: &str = r#"#!/usr/bin/env python3
import os, socket, sys, threading
assert sys.argv[1] == "--home" and sys.argv[3:] == ["machine", "a+b/c="], sys.argv
line = socket.socket(socket.AF_UNIX); line.connect(sys.argv[2] + "/socket")
def up():
    try:
        while True:
            data = os.read(0, 65536)
            if not data: break
            line.sendall(data)
        line.shutdown(socket.SHUT_WR)
    except OSError: pass # The other side was done first.
threading.Thread(target=up, daemon=True).start()
while True:
    data = line.recv(65536)
    if not data: break
    while data: data = data[os.write(1, data):]
os._exit(0)
"#;

struct Way {
    _folder: TempDir,
    home: PathBuf,
    /// The key that the other side is told of.
    told: Arc<Mutex<String>>,
    may: Arc<AtomicBool>,
    cut: watch::Sender<usize>,
    /// So long, in ms, what runs has to end by itself.
    patience: Arc<AtomicU64>,
    /// Connections that are there, and all of what they started is gone after them.
    open: Arc<AtomicUsize>,
}

fn user() -> String {
    let said = std::process::Command::new("/usr/bin/id")
        .arg("-un")
        .output();
    String::from_utf8(said.unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned()
}

fn write(path: &Path, text: &str, mode: u32) {
    let mut how = std::fs::OpenOptions::new();
    let mut file = how
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn way() -> Way {
    assert!(
        Session::is_possible(),
        "this machine has no OpenSSH server to test with"
    );
    // (Short: a socket's path has little room.)
    let folder = tempfile::Builder::new()
        .prefix("aere-way-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = folder.path().canonicalize().unwrap();
    let at = |name: &str| home.join(name).to_str().unwrap().to_owned();
    let key = SshKey::new();
    let machine = Machine {
        id: "a+b/c=".to_owned(),
        alias: "mac-mini".to_owned(),
        user: user(),
    };
    loft_write(&home.join("helper"), HELPER);
    std::fs::create_dir(home.join("with a space")).unwrap();
    write(&home.join("ssh.key"), &key.private_file(), 0o600);
    let config = files::client(
        &[machine],
        &at("helper"),
        home.to_str().unwrap(),
        &at("ssh.key"),
    );
    write(&home.join("ssh.conf"), &config.unwrap(), 0o600);
    loft_write(
        &home.join("ssh"),
        &files::program("/usr/bin/ssh", &at("ssh.conf")).unwrap(),
    );
    let way = Way {
        _folder: folder,
        told: Arc::new(Mutex::new(key.public().line().to_owned())),
        may: Arc::new(AtomicBool::new(true)),
        cut: watch::channel(0).0,
        patience: Arc::new(AtomicU64::new(300)),
        open: Arc::default(),
        home,
    };
    let listener = UnixListener::bind(way.home.join("socket")).unwrap();
    let (told, may, open) = (way.told.clone(), way.may.clone(), way.open.clone());
    let (cut, patience) = (way.cut.subscribe(), way.patience.clone());
    let sessions = way.sessions();
    tokio::spawn(async move {
        loop {
            let (mut here, _) = listener.accept().await.unwrap();
            if !may.load(SeqCst) {
                continue;
            }
            let key = told.lock().unwrap().clone();
            let mut session = Session::start(&Opening { key }, &sessions).unwrap();
            open.fetch_add(1, SeqCst);
            let (open, mut cut, patience) = (open.clone(), cut.clone(), patience.clone());
            cut.mark_unchanged();
            tokio::spawn(async move {
                tokio::select! {
                    () = carry(&mut here, &mut session) => {}
                    _ = cut.changed() => {}
                }
                drop(here);
                session
                    .end(Duration::from_millis(patience.load(SeqCst)))
                    .await;
                open.fetch_sub(1, SeqCst);
            });
        }
    });
    way
}

/// Until one of the two has no more to say.
async fn carry(here: &mut UnixStream, session: &mut Session) {
    let (mut from_here, mut to_here) = here.split();
    let (mut from_there, mut to_there) = session.line();
    tokio::select! {
        _ = tokio::io::copy(&mut from_here, &mut to_there) => {}
        _ = tokio::io::copy(&mut from_there, &mut to_here) => {}
    }
}

/// One that is started right after it is written: written by another program, so that no test beside this one can hold it open for writing
/// while it starts.
fn loft_write(path: &Path, text: &str) {
    let mut shell = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    shell
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(shell.wait().unwrap().success());
}

struct Said {
    code: Option<i32>,
    out: Vec<u8>,
    err: String,
}

impl Said {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.out).unwrap()
    }
}

impl Way {
    /// Where each `sshd` has its files: a path as the app's own folder can have on a Mac.
    fn sessions(&self) -> PathBuf {
        self.home.join("with a space")
    }

    fn ssh(&self) -> String {
        self.home.join("ssh").to_str().unwrap().to_owned()
    }

    async fn run(&self, arguments: &[&str]) -> Said {
        self.start(&self.ssh(), arguments, b"").await
    }

    async fn start(&self, program: &str, arguments: &[&str], input: &[u8]) -> Said {
        let mut child = Command::new(program)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let writes = async {
            // (One that ended without reading it all.)
            tokio::io::AsyncWriteExt::write_all(&mut stdin, input)
                .await
                .ok();
            drop(stdin);
        };
        let both = async { tokio::join!(writes, child.wait_with_output()).1 };
        let said = tokio::time::timeout(LONG, both).await;
        let said = said.expect("it never ended").unwrap();
        Said {
            code: said.status.code(),
            out: said.stdout,
            err: String::from_utf8_lossy(&said.stderr).into_owned(),
        }
    }

    async fn is_over(&self) {
        until("a connection stays", || self.open.load(SeqCst) == 0).await;
    }
}

async fn until(what: &str, is_so: impl Fn() -> bool) {
    let looks = async {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, looks).await.expect(what);
}

/// One that ended and that nobody asked after counts as gone.
fn runs(pid: &str) -> bool {
    let said = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output();
    let stat = String::from_utf8(said.unwrap().stdout).unwrap();
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_runs_there_as_in_any_ssh() {
    let way = way();
    let done = way
        .run(&["mac-mini", "echo out; echo no >&2; id -un; exit 7"])
        .await;
    assert_eq!(done.text(), format!("out\n{}\n", user()), "{}", done.err);
    assert_eq!(done.code, Some(7));
    // (Before it stands what the account's own shell may have to say.)
    assert!(done.err.ends_with("no\n"), "{}", done.err);
    // What it is given, and a lot of it, both ways.
    let much: Vec<u8> = (0..3_000_000_u32).map(|n| ((n * 31) >> 3) as u8).collect();
    let copied = way.start(&way.ssh(), &["mac-mini", "cat"], &much).await;
    assert!(copied.out == much, "{} bytes came back", copied.out.len());
    way.is_over().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_repositories_go_through_it() {
    let way = way();
    let (ssh, home) = (way.ssh(), way.home.to_str().unwrap());
    std::fs::write(way.home.join("a"), "hello").unwrap();
    for (program, how) in [("scp", "-S"), ("rsync", "-e")] {
        let (from, to) = (format!("{home}/a"), format!("mac-mini:{home}/{program}"));
        if program == "rsync" && !Path::new("/usr/bin/rsync").exists() {
            continue;
        }
        let done = way
            .start(program, &["-q", how, &ssh, &from, &to], b"")
            .await;
        assert_eq!(done.code, Some(0), "{program}: {}", done.err);
        assert_eq!(
            std::fs::read_to_string(way.home.join(program)).unwrap(),
            "hello"
        );
    }
    let make = format!(
        "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1; git init -q '{home}/repo' && cd '{home}/repo' && \
         git -c user.name=a -c user.email=a@example.com commit -q --allow-empty -m first"
    );
    let made = way.run(&["mac-mini", &make]).await;
    assert_eq!(made.code, Some(0), "{}", made.err);
    let clone = format!(
        "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1; GIT_SSH='{ssh}' git clone -q 'mac-mini:{home}/repo' '{home}/clone' && git -C '{home}/clone' log --format=%s"
    );
    let cloned = way.start("/bin/sh", &["-c", &clone], b"").await;
    assert_eq!(cloned.text(), "first\n", "{}", cloned.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_but_commands_and_files() {
    let way = way();
    // A door from there to here, and the keys of here.
    let forward = [
        "-o",
        "ClearAllForwardings=no",
        "-o",
        "ExitOnForwardFailure=yes",
        "-R",
        "0:127.0.0.1:9",
        "mac-mini",
        "echo open",
    ];
    let forward = way.run(&forward).await;
    assert_ne!(forward.code, Some(0));
    assert_eq!(forward.text(), "");
    let socket = way.home.join("agent");
    let mut keys = std::process::Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&socket)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    until("there are keys to lend", || socket.exists()).await;
    let with = format!("IdentityAgent={}", socket.display());
    let lent = ["-A", "-o", &with, "mac-mini", "echo \"[$SSH_AUTH_SOCK]\""];
    let lent = way.run(&lent).await;
    keys.kill().unwrap();
    keys.wait().unwrap();
    assert_eq!(lent.text(), "[]\n", "{}", lent.err);

    // Another key than the one that was named, and none.
    *way.told.lock().unwrap() = SshKey::new().public().line().to_owned();
    let refused = way.run(&["mac-mini", "echo in"]).await;
    assert_eq!((refused.code, refused.text()), (Some(255), ""));
    let own = way.told.lock().unwrap().clone();
    for key in ["", "ssh-rsa AAAA", &format!("command=\"x\" {own}")] {
        let opening = Opening {
            key: key.to_owned(),
        };
        assert!(Session::start(&opening, &way.sessions()).is_err(), "{key}");
    }

    // A machine it doesn't know isn't looked for by another way: this one might answer.
    let unknown = way.run(&["localhost", "echo in"]).await;
    assert_eq!((unknown.code, unknown.text()), (Some(255), ""));
    let said = "None of the machines Aere knows has that name. It knows: mac-mini.";
    assert!(unknown.err.starts_with(said), "{}", unknown.err);

    way.may.store(false, SeqCst);
    let no = way.run(&["mac-mini", "echo in"]).await;
    assert_eq!((no.code, no.text()), (Some(255), ""));
}

/// `sshd` alone would leave them running.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_cut_off_ends_there() {
    let way = way();
    let mark = way.home.join("pids");
    // One that listens to nobody, and what it started.
    let command = format!(
        "trap '' TERM HUP; sleep 600 & echo $$ $! > '{0}.new'; mv '{0}.new' '{0}'; while :; do sleep 0.1; done",
        mark.to_str().unwrap()
    );
    let arguments = ["mac-mini", command.as_str()];
    let cuts = async {
        until("it began", || mark.exists()).await;
        let pids = std::fs::read_to_string(&mark).unwrap();
        let pids: Vec<&str> = pids.split_whitespace().collect();
        assert_eq!(pids.len(), 2);
        assert!(pids.iter().all(|pid| runs(pid)));
        way.cut.send_modify(|cuts| *cuts += 1);
        until("some of it still runs", || {
            !pids.iter().any(|pid| runs(pid))
        })
        .await;
    };
    let (ended, ()) = tokio::join!(way.run(&arguments), cuts);
    assert_eq!(ended.code, Some(255));
    way.is_over().await;
}

/// The engine ends, or its task does: nobody is there to be patient.
#[tokio::test(flavor = "multi_thread")]
async fn dropped_it_ends_at_once() {
    let way = way();
    let mark = way.home.join("pid");
    let key = way.told.lock().unwrap().clone();
    let listener = UnixListener::bind(way.home.join("other")).unwrap();
    // The same way with a socket of its own.
    std::fs::rename(way.home.join("other"), way.home.join("socket")).unwrap();
    let command = format!(
        "trap '' TERM HUP; echo $$ > '{0}.new'; mv '{0}.new' '{0}'; while :; do sleep 0.1; done",
        mark.to_str().unwrap()
    );
    let arguments = ["mac-mini", command.as_str()];
    let drops = async {
        let (mut here, _) = listener.accept().await.unwrap();
        let mut session = Session::start(&Opening { key }, &way.sessions()).unwrap();
        tokio::select! {
            () = carry(&mut here, &mut session) => panic!("it ended by itself"),
            () = until("it began", || mark.exists()) => {}
        }
        let pid = std::fs::read_to_string(&mark).unwrap();
        assert!(runs(pid.trim()));
        drop(session);
        until("it still runs", || !runs(pid.trim())).await;
    };
    let (ended, ()) = tokio::join!(way.run(&arguments), drops);
    assert_eq!(ended.code, Some(255));
}

/// As with any `ssh`: what a command that ended has left running on purpose goes on.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_left_running_goes_on() {
    let way = way();
    let done = way
        .run(&["mac-mini", "nohup sleep 600 > /dev/null 2>&1 & echo $!"])
        .await;
    way.is_over().await;
    let pid = done.text().trim();
    assert!(runs(pid), "{}", done.err);
    let killed = std::process::Command::new("kill")
        .args(["-9", pid])
        .status();
    assert!(killed.unwrap().success());
}

/// Asked to end, it starts something that is nobody's child, and is gone.
#[tokio::test(flavor = "multi_thread")]
async fn what_it_starts_while_it_ends_ends_too() {
    let way = way();
    let at = way.home.to_str().unwrap();
    // Enough for a busy computer too. (It takes no longer than it needs.)
    way.patience.store(3000, SeqCst);
    // (A shell says of what was ended under it that it was, to a line that may be closed already, which ends the shell.)
    let command = format!(
        "exec >/dev/null 2>&1; trap '' HUP; trap 'trap \"\" TERM; sleep 600 & echo $! > {at}/late.new; mv {at}/late.new {at}/late; exit' TERM; \
         echo > {at}/began; while :; do sleep 0.05; done"
    );
    let cuts = async {
        until("it began", || way.home.join("began").exists()).await;
        way.cut.send_modify(|cuts| *cuts += 1);
        way.is_over().await;
        let late = std::fs::read_to_string(way.home.join("late")).unwrap();
        until("it goes on", || !runs(late.trim())).await;
    };
    let arguments = ["mac-mini", command.as_str()];
    let (ended, ()) = tokio::join!(way.run(&arguments), cuts);
    assert_eq!(ended.code, Some(255));
}

/// Its keys are readable by nobody else while it runs, and gone after it.
#[tokio::test(flavor = "multi_thread")]
async fn its_folder_is_its_own() {
    let parent = tempfile::tempdir().unwrap();
    let opening = Opening {
        key: SshKey::new().public().line().to_owned(),
    };
    let session = Session::start(&opening, parent.path()).unwrap();
    let mut there = std::fs::read_dir(parent.path()).unwrap();
    let ours = there.next().unwrap().unwrap().path();
    assert!(there.next().is_none());
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&ours), 0o700);
    for file in ["host", "key", "config"] {
        assert_eq!(mode(&ours.join(file)), 0o600);
    }
    session.end(Duration::from_millis(300)).await;
    assert!(!ours.exists());
}

/// Its parent is gone, but it belongs to what is ended, and may have something to put in order.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_let_go_of_is_asked_to_end_too() {
    let way = way();
    way.patience.store(3000, SeqCst);
    let at = way.home.to_str().unwrap();
    let command = format!(
        "exec >/dev/null 2>&1; (sh -c 'trap \"echo > {at}/ended; exit\" TERM; echo > {at}/began; while :; do sleep 0.05; done' &); sleep 600"
    );
    let cuts = async {
        until("it began", || way.home.join("began").exists()).await;
        way.cut.send_modify(|cuts| *cuts += 1);
        way.is_over().await;
        assert!(way.home.join("ended").exists());
    };
    let arguments = ["mac-mini", command.as_str()];
    let (ended, ()) = tokio::join!(way.run(&arguments), cuts);
    assert_eq!(ended.code, Some(255));
}
