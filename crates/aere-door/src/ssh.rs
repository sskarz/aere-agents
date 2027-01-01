//! A machine that is opened over SSH, by the address that the person uses for it: their own `ssh` runs Aere's program there, which passes
//! lines to the Aere that is open. This machine keeps no password and answers no question of `ssh`'s: what works in a terminal works here.

use std::ffi::OsString;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aere_wire::{Greeting, MAX_LINE_BYTES, Refusal};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::door::Seat;
use crate::reach::Trouble;
use crate::text::one_line;

const OPTIONS: &[&str] = &[
    // Never a question that nobody can see.
    "BatchMode=yes",
    "ConnectTimeout=10",
    // One that went to sleep is noticed after 45 seconds.
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
    // The person's settings may open tunnels for this machine, or run something: not from here.
    "ClearAllForwardings=yes",
    "Tunnel=no",
    "ForwardAgent=no",
    "ForwardX11=no",
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    // A connection that they share already is used. None is left behind to be shared: it would keep the line open.
    "ControlMaster=no",
];
/// What it says on the way, for when it doesn't work. Only the end matters.
const MAX_SAID: usize = 4096;
/// Once the line is over, for the program to end by itself.
const END_TIME: Duration = Duration::from_secs(2);

/// Whoever is there takes nothing for that long: it hangs, though the connection is up.
const STUCK_TIME: Duration = Duration::from_secs(60);

/// How machines are reached over SSH.
#[derive(Clone)]
pub struct Ssh {
    pub program: OsString,
    /// What the person's own terminal has and an app may not: where their keys are kept, and the programs that their settings name.
    pub env: Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
    /// Runs Aere's program there, whatever the person's shell is. It ends with 127 where there is none.
    pub command: String,
    /// The same for Windows, which has no `sh`. It writes [`Self::on_windows`] first, to stderr.
    pub windows_command: String,
    pub on_windows: &'static str,
}

/// An address as the person types it after `ssh`: "mini", "me@mini.local", "me@192.0.2.4:2222".
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    /// Never one that `ssh` would read as an option.
    destination: String,
    port: Option<u16>,
}

impl Address {
    pub fn read(typed: &str) -> Option<Self> {
        let mut text = typed.trim();
        for before in ["ssh://", "ssh "] {
            let has_it = text.get(..before.len());
            if has_it.is_some_and(|it| it.eq_ignore_ascii_case(before)) {
                text = text[before.len()..].trim_start();
            }
        }
        let text = text.trim_end_matches('/');
        if text.len() > 255 {
            return None;
        }
        let (user, host) = match text.split_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, text),
        };
        let (host, port) = if let Some(rest) = host.strip_prefix('[') {
            // [fe80::1]:22
            let (host, port) = rest.split_once(']')?;
            let port = match port {
                "" => None,
                port => Some(port.strip_prefix(':')?),
            };
            (host.contains(':').then_some(host)?, port)
        } else if host.matches(':').count() == 1 {
            let (host, port) = host.split_once(':')?;
            (host, Some(port))
        } else {
            (host, None)
        };
        let port = match port {
            Some(port) => Some(port.parse().ok().filter(|port| *port > 0)?),
            None => None,
        };
        let is_name = |text: &str, also: &[u8]| {
            let is_one = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
            !text.is_empty()
                && !text.starts_with('-')
                && text.bytes().all(|b| is_one(b) || also.contains(&b))
        };
        if !is_name(host, b":%") || user.is_some_and(|user| !is_name(user, b"+")) {
            return None;
        }
        let destination = match user {
            Some(user) => format!("{user}@{host}"),
            None => host.to_owned(),
        };
        Some(Self { destination, port })
    }

    /// Without who signs in there.
    pub fn host(&self) -> &str {
        let at = self.destination.split_once('@');
        at.map_or(&self.destination, |(_, host)| host)
    }

    /// What to call that machine until it says so itself: "mini" for "mini.local".
    pub fn name(&self) -> String {
        let host = self.host();
        let is_number = host.parse::<std::net::IpAddr>().is_ok() || host.contains(':');
        match host.split_once('.') {
            Some((name, _)) if !is_number => name.to_owned(),
            _ => host.to_owned(),
        }
    }
}

/// As it is typed.
impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(port) = self.port else {
            return f.write_str(&self.destination);
        };
        let host = self.host();
        let user = &self.destination[..self.destination.len() - host.len()];
        match host.contains(':') {
            true => write!(f, "{user}[{host}]:{port}"),
            false => write!(f, "{user}{host}:{port}"),
        }
    }
}

/// Why `ssh` didn't get there, where the person can do something about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum No {
    UnknownName,
    LoginOff,
    KeyRefused,
    FirstTime,
    KeyChanged,
    /// Aere isn't on it.
    Missing,
    /// Tailscale SSH wants the person to sign in on a page first. `None`: it asked, but printed no link.
    TailscaleAuth(Option<String>),
    /// `ssh`'s own last line, or that of what it ran.
    Other(Option<String>),
}

/// Tailscale SSH's "To authenticate, visit: https://login.tailscale.com/a/…", which it writes while it waits.
fn tailscale_auth(said: &str, lower: &str) -> Option<Option<String>> {
    let is_tailscale = lower.contains("tailscale");
    let asks = lower.contains("https://login.tailscale.com/")
        || lower.contains("permission denied (tailscale)");
    if !is_tailscale || !asks {
        return None;
    }
    let link = said.split_whitespace().find_map(|word| {
        let word = word.trim_matches(|c: char| !c.is_ascii_graphic());
        let rest = word.strip_prefix("https://login.tailscale.com/")?;
        let is_plain = rest.len() <= 300
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b));
        is_plain.then(|| word.to_owned())
    });
    Some(link)
}

/// This machine opens that one: `seat` hears what it says. Dropped, there is no line to it.
pub(crate) async fn reach(
    address: Address,
    mut seat: Seat,
    ssh: Ssh,
    mut is_over: watch::Receiver<bool>,
) {
    let line = async {
        seat.opened_over_ssh().await;
        // What was said before anything came back: the other command has to be told it again.
        let mut said = Vec::new();
        let end = attempt(&ssh, &address, &ssh.command, &mut seat, &mut said).await?;
        if !end.may_lack_sh() {
            return Some(end);
        }
        let windows = attempt(&ssh, &address, &ssh.windows_command, &mut seat, &mut said).await?;
        // If it isn't Windows, what went wrong first is what to say.
        Some(match windows.said.contains(ssh.on_windows) {
            true => windows,
            false => end,
        })
    };
    let end = tokio::select! {
        end = line => end,
        _ = is_over.wait_for(|is| *is) => None,
    };
    if let Some(end) = end.filter(|end| !end.was_there) {
        seat.failed(end.why(ssh.on_windows)).await;
    }
}

/// How one run of `ssh` ended.
#[derive(Debug, Default)]
struct End {
    /// `None`: it was ended.
    code: Option<i32>,
    said: String,
    /// Something of Aere's came from there.
    was_there: bool,
}

impl End {
    /// `ssh` got in, and the shell there couldn't run the command. Told by the code, since Windows says it in the person's language.
    fn may_lack_sh(&self) -> bool {
        // 255: `ssh` itself. The others are Aere's program's, or [`Ssh::command`]'s.
        !self.was_there
            && matches!(self.code, Some(code) if ![0, 3, 64, 127, 255].contains(&code))
            && !self.is_too_old()
    }

    /// It is from before machines were opened over SSH.
    fn is_too_old(&self) -> bool {
        self.code == Some(64) || self.said.contains("unrecognized subcommand")
    }

    fn why(&self, on_windows: &str) -> Trouble {
        let lower = self.said.to_lowercase();
        let says = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
        if let Some(link) = tailscale_auth(&self.said, &lower) {
            return Trouble::Ssh(No::TailscaleAuth(link));
        }
        if says(&["aere-agents-not-installed", "aere-not-installed"]) {
            return Trouble::Ssh(No::Missing);
        }
        let other = || {
            let mut lines = self.said.lines().map(str::trim);
            let is_worth = |line: &&str| {
                !line.is_empty()
                    && !line.starts_with("Warning: Permanently added")
                    && *line != on_windows
            };
            let last = lines.rfind(is_worth).map(|line| one_line(line, 200));
            Trouble::Ssh(No::Other(last))
        };
        if self.code != Some(255) {
            return match self.code {
                _ if self.is_too_old() => Trouble::Refused(Refusal::HostIsOlder),
                Some(127) => Trouble::Ssh(No::Missing),
                Some(3) => Trouble::Closed,
                _ => other(),
            };
        }
        // The first before "Host key verification failed", which is written after it too.
        if says(&["remote host identification has changed"])
            || says(&["host key for"]) && says(&["has changed"])
        {
            Trouble::Ssh(No::KeyChanged)
        } else if says(&["host key verification failed", "host key is known for"]) {
            Trouble::Ssh(No::FirstTime)
        } else if says(&[
            "permission denied",
            "too many authentication failures",
            "no supported authentication methods",
        ]) {
            Trouble::Ssh(No::KeyRefused)
        } else if says(&["could not resolve hostname"]) {
            Trouble::Ssh(No::UnknownName)
        } else if says(&["connection refused"]) {
            Trouble::Ssh(No::LoginOff)
        } else if says(&[
            "timed out",
            "no route to host",
            "host is down",
            "network is unreachable",
            "network is down",
            "connection closed by",
            "connection reset",
            "not responding",
        ]) {
            Trouble::Unreachable
        } else {
            other()
        }
    }
}

/// `None`: nobody here wants it any more. `said`: what was said to it until something came back.
async fn attempt(
    ssh: &Ssh,
    address: &Address,
    command: &str,
    seat: &mut Seat,
    said: &mut Vec<Vec<u8>>,
) -> Option<End> {
    let mut started = match start(ssh, address, command) {
        Ok(started) => started,
        Err(error) => {
            return Some(End {
                said: format!("ssh couldn\u{2019}t be started: {error}"),
                ..End::default()
            });
        }
    };
    let mut to = started.to.take()?;
    let mut from = BufReader::new(started.child.stdout.take()?);
    let mut was_there = false;
    // What goes there, and how much of it went: meanwhile what comes is read, or both ends could wait for each other.
    let (mut out, mut sent, mut moved) = (said.concat(), 0, Instant::now());
    let mut line = Vec::new();
    loop {
        // What was read of a line stays in `line` while something else goes first.
        let mut within = (&mut from).take((MAX_LINE_BYTES + 1 - line.len()) as u64);
        tokio::select! {
            read = within.read_until(b'\n', &mut line) => {
                if !matches!(read, Ok(1..)) || line.last() != Some(&b'\n') {
                    break;
                }
                line.pop();
                if !was_there && aere_wire::read_from_stranger::<Greeting>(&line).is_some() {
                    was_there = true;
                    said.clear();
                }
                seat.hear_line(std::mem::take(&mut line)).await;
            }
            wrote = to.write(&out[sent..]), if sent < out.len() => match wrote {
                Ok(wrote @ 1..) => {
                    sent += wrote;
                    moved = Instant::now();
                }
                // It has ended there, and says why on its way out.
                _ => sent = out.len(),
            },
            // Its end wouldn't be heard while something is on its way.
            () = tokio::time::sleep_until(moved + STUCK_TIME), if sent < out.len() => break,
            told = seat.next_line(), if sent == out.len() => {
                let Some(mut told) = told else {
                    // Its end is the end of this one there.
                    drop(to);
                    tokio::time::timeout(END_TIME, started.child.wait()).await.ok();
                    return None;
                };
                told.push(b'\n');
                (out, sent, moved) = (told, 0, Instant::now());
                if !was_there {
                    said.push(out.clone());
                }
            }
        }
    }
    drop(to);
    Some(started.end(was_there).await)
}

struct Started {
    child: Child,
    to: Option<ChildStdin>,
    said: Arc<Mutex<Vec<u8>>>,
    listens: tokio::task::JoinHandle<()>,
}

fn program(ssh: &Ssh, address: &Address, command: &str) -> Command {
    let mut program = Command::new(&ssh.program);
    // A console program: without this Windows would show a window for it.
    #[cfg(windows)]
    program.creation_flags(0x0800_0000);
    program.envs((ssh.env)());
    program.arg("-T");
    for option in OPTIONS {
        program.args(["-o", option]);
    }
    if let Some(port) = address.port {
        program.args(["-p", &port.to_string()]);
    }
    program
        .args(["--", &address.destination, command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    program
}

fn start(ssh: &Ssh, address: &Address, command: &str) -> std::io::Result<Started> {
    let mut child = program(ssh, address, command).spawn()?;
    let said = Arc::new(Mutex::new(Vec::new()));
    let (stderr, hears) = (child.stderr.take(), said.clone());
    let listens = tokio::spawn(async move {
        let mut buffer = [0; 1024];
        let Some(mut stderr) = stderr else { return };
        while let Ok(read @ 1..) = stderr.read(&mut buffer).await {
            let mut said = hears.lock().unwrap_or_else(PoisonError::into_inner);
            said.extend_from_slice(&buffer[..read]);
            let more = said.len().saturating_sub(MAX_SAID);
            said.drain(..more);
        }
    });
    Ok(Started {
        to: child.stdin.take(),
        child,
        said,
        listens,
    })
}

impl Started {
    async fn end(mut self, was_there: bool) -> End {
        let ended = tokio::time::timeout(END_TIME, self.child.wait()).await;
        self.child.start_kill().ok();
        // A connection that others share may hold on to stderr.
        tokio::time::timeout(END_TIME, &mut self.listens).await.ok();
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        End {
            code: ended
                .ok()
                .and_then(Result::ok)
                .and_then(|it: ExitStatus| it.code()),
            said: String::from_utf8_lossy(&said).into_owned(),
            was_there,
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        self.listens.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read_as_it_is_typed_after_ssh() {
        for (typed, shown, name) in [
            ("mini", "mini", "mini"),
            (" ssh me@mini.local ", "me@mini.local", "mini"),
            ("SSH://me@192.0.2.4:2222/", "me@192.0.2.4:2222", "192.0.2.4"),
            ("[fe80::1%en0]:22", "[fe80::1%en0]:22", "fe80::1%en0"),
            ("fe80::1", "fe80::1", "fe80::1"),
        ] {
            let address = Address::read(typed).expect(typed);
            assert_eq!(address.to_string(), shown);
            assert_eq!(address.name(), name);
            assert_eq!(Address::read(shown), Some(address), "{shown}");
        }
        for typed in [
            "",
            "-oProxyCommand=evil",
            "ssh -oProxyCommand=evil",
            "me@-oProxyCommand=evil",
            "-me@mini",
            "me@",
            "@mini",
            "a@b@c",
            "mini;true",
            "mini two",
            "$(mini)",
            "mini:0",
            "mini:70000",
            "mini:ssh",
            "[mini]:22",
        ] {
            assert_eq!(Address::read(typed), None, "{typed}");
        }
        assert_eq!(Address::read(&"a".repeat(256)), None);
    }

    #[test]
    fn ssh_has_what_the_persons_terminal_has() {
        let has = [("PATH", "/theirs/bin"), ("SSH_AUTH_SOCK", "/theirs/agent")];
        let ssh = Ssh {
            program: "ssh".into(),
            env: Arc::new(move || has.map(|(name, is)| (name.into(), is.into())).to_vec()),
            command: String::new(),
            windows_command: String::new(),
            on_windows: "",
        };
        let address = Address::read("me@mini").expect("an address");
        let program = program(&ssh, &address, "");
        for (name, is) in has {
            let mut set = program.as_std().get_envs();
            assert!(
                set.any(|it| it == (name.as_ref(), Some(is.as_ref()))),
                "{name}"
            );
        }
    }

    fn end(code: i32, said: &str) -> End {
        End {
            code: Some(code),
            said: said.into(),
            was_there: false,
        }
    }

    #[test]
    fn what_ssh_says_is_told_apart() {
        let changed =
            "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.";
        for (code, said, why) in [
            (255, changed, Trouble::Ssh(No::KeyChanged)),
            (
                255,
                "Host key verification failed.\r\n",
                Trouble::Ssh(No::FirstTime),
            ),
            (
                255,
                "me@mini: Permission denied (publickey).",
                Trouble::Ssh(No::KeyRefused),
            ),
            (
                255,
                "ssh: Could not resolve hostname mini: \u{2026}",
                Trouble::Ssh(No::UnknownName),
            ),
            (
                255,
                "connect to host mini port 22: Connection refused",
                Trouble::Ssh(No::LoginOff),
            ),
            (
                255,
                "connect to host mini port 22: Operation timed out",
                Trouble::Unreachable,
            ),
            (255, "", Trouble::Ssh(No::Other(None))),
            (127, "nothing", Trouble::Ssh(No::Missing)),
            (1, "aere-not-installed\n", Trouble::Ssh(No::Missing)),
            (
                255,
                "Tailscale SSH\nTo authenticate, visit: https://login.tailscale.com/a/abc123\n",
                Trouble::Ssh(No::TailscaleAuth(Some(
                    "https://login.tailscale.com/a/abc123".into(),
                ))),
            ),
            (
                255,
                "Permission denied (tailscale).\n",
                Trouble::Ssh(No::TailscaleAuth(None)),
            ),
            (3, "", Trouble::Closed),
            (
                2,
                "error: unrecognized subcommand 'attach'",
                Trouble::Refused(Refusal::HostIsOlder),
            ),
            (64, "", Trouble::Refused(Refusal::HostIsOlder)),
        ] {
            assert_eq!(end(code, said).why("on-windows"), why, "{said}");
        }
        let said = "Warning: Permanently added 'mini'.\nno\u{202E} disk\non-windows\n";
        let last = Some("no disk".to_owned());
        assert_eq!(
            end(1, said).why("on-windows"),
            Trouble::Ssh(No::Other(last))
        );
    }

    #[test]
    fn only_a_shell_that_failed_is_tried_as_windows() {
        assert!(end(1, "'sh' is not recognized").may_lack_sh());
        for (code, said) in [
            (255, "Permission denied"),
            (127, "nothing"),
            (3, ""),
            (2, "error: unrecognized subcommand 'attach'"),
        ] {
            assert!(!end(code, said).may_lack_sh(), "{code}");
        }
        let there = End {
            was_there: true,
            ..end(1, "")
        };
        assert!(!there.may_lack_sh() && !End::default().may_lack_sh());
    }
}
