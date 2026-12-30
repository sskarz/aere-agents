// Added for Aere Agents.
//! A git that the engine starts by itself ends, whatever happens to it.
//!
//! One can wait for ever: for a pipe that somebody put in the place of a file,
//! for a disk that is gone, for a server that says nothing more. Whoever
//! started it would wait as long, and so would everybody after them. How long
//! it may take goes by what it does ([`of`]). What runs the person's own hooks,
//! a commit or a push they asked for ([`none`]), takes as long as it takes.

use anyhow::{Context as _, Result, bail};
use std::io::{Read, Write as _};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Marks a git that may take as long as it takes.
const NONE: &str = "AERE_GIT_NO_LIMIT";

/// `cmd` is what the person asked for.
pub(crate) fn none(cmd: &mut Command) {
    cmd.env(NONE, "1");
}

const MINUTE: Duration = Duration::from_secs(60);

/// How long `cmd` may take.
fn of(cmd: &Command) -> Option<Duration> {
    if cmd.get_envs().any(|(key, _)| key == NONE) {
        return None;
    }
    let mut args = cmd.get_args();
    let mut does = args.next();
    // (Settings come first.)
    while does.is_some_and(|arg| arg == "-c") {
        args.next();
        does = args.next();
    }
    let minutes = match does.and_then(|does| does.to_str()).unwrap_or_default() {
        // Writes a whole checkout, and a filter may fetch what belongs in it.
        "checkout" | "checkout-index" | "reset" => 60,
        // Looks a name up.
        "branch" | "cat-file" | "config" | "for-each-ref" | "merge-base" | "remote"
        | "rev-parse" | "show-ref" | "symbolic-ref" | "update-ref" => 2,
        // Goes through the files or the commits, or asks a server.
        _ => 10,
    };
    Some(minutes * MINUTE)
}

/// What git says, with `input` on its stdin (without: nothing changes there).
pub(crate) fn output(cmd: &mut Command, input: Option<&[u8]>) -> Result<Output> {
    let limit = of(cmd);
    within(cmd, input, limit)
}

fn within(cmd: &mut Command, input: Option<&[u8]>, limit: Option<Duration>) -> Result<Output> {
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // What it starts ends with it.
    #[cfg(unix)]
    if limit.is_some() {
        std::os::unix::process::CommandExt::process_group(cmd, 0);
    }
    let mut child = cmd.spawn().context("run git")?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        // Refused early, git stops reading; why is on stderr.
        match limit {
            None => _ = stdin.write_all(input),
            Some(_) => {
                let input = input.to_vec();
                std::thread::spawn(move || stdin.write_all(&input));
            }
        }
    }
    let Some(limit) = limit else {
        return child.wait_with_output().context("run git");
    };
    let until = Instant::now() + limit;
    let stdout = reading(child.stdout.take());
    let stderr = reading(child.stderr.take());
    let all = || -> Result<Output, Late> {
        Ok(Output {
            stdout: read(&stdout, until)?,
            stderr: read(&stderr, until)?,
            status: ended(&mut child, until)?,
        })
    };
    match { all }() {
        Ok(out) => Ok(out),
        Err(Late::Unread(err)) => {
            end(child);
            Err(err).context("run git")
        }
        // (Nobody knows any more whose number the child's is.)
        Err(Late::Lost(err)) => Err(err).context("run git"),
        Err(Late::Over) => {
            let does = cmd.get_args().map(|arg| arg.to_string_lossy());
            let does = does.collect::<Vec<_>>().join(" ");
            tracing::warn!("a git took longer than {limit:?} and was ended: {does}");
            end(child);
            bail!(TookTooLong);
        }
    }
}

/// The git was ended: it had its time.
#[derive(Debug)]
pub struct TookTooLong;

impl std::fmt::Display for TookTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("git took too long")
    }
}

enum Late {
    Over,
    Unread(std::io::Error),
    Lost(std::io::Error),
}

/// All that comes out of `pipe`. (Whoever holds it open can outlive git, so
/// nobody waits for the thread.)
fn reading(pipe: Option<impl Read + Send + 'static>) -> Receiver<std::io::Result<Vec<u8>>> {
    let (tell, heard) = channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let read = pipe.map_or(Ok(0), |mut pipe| pipe.read_to_end(&mut all));
        let _ = tell.send(read.map(|_| all));
    });
    heard
}

fn read(from: &Receiver<std::io::Result<Vec<u8>>>, until: Instant) -> Result<Vec<u8>, Late> {
    let left = until.saturating_duration_since(Instant::now());
    match from.recv_timeout(left) {
        Ok(read) => read.map_err(Late::Unread),
        Err(RecvTimeoutError::Timeout) => Err(Late::Over),
        Err(RecvTimeoutError::Disconnected) => Err(Late::Unread(std::io::ErrorKind::Other.into())),
    }
}

/// How `child` ended, which said all it had to say: that is about now.
fn ended(child: &mut Child, until: Instant) -> Result<std::process::ExitStatus, Late> {
    let mut pause = Duration::from_micros(100);
    loop {
        if let Some(status) = child.try_wait().map_err(Late::Lost)? {
            return Ok(status);
        }
        if Instant::now() >= until {
            return Err(Late::Over);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(100));
    }
}

/// Ends `child`, which nobody has waited for yet, and what it started. Asked
/// first: git then takes its lock files away, which would stop every git
/// after it. (Windows has no such question: there one can stay.)
fn end(mut child: Child) {
    #[cfg(unix)]
    {
        signal(&child, libc::SIGTERM);
        let until = Instant::now() + Duration::from_secs(2);
        while !has_ended(&child) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        // What it started has a moment as well, but may not listen.
        std::thread::sleep(Duration::from_millis(200));
        signal(&child, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        // Git's own program there starts the real one.
        let mut kill = Command::new("taskkill");
        kill.args(["/T", "/F", "/PID", &child.id().to_string()]);
        kill.stdin(Stdio::null()).stdout(Stdio::null());
        let _ = kill.stderr(Stdio::null()).status();
        let _ = child.kill();
    }
    // (One that hangs in a disk doesn't end when it is told to.)
    std::thread::spawn(move || child.wait());
}

/// Whether `child` is over, without waiting for it: its number stays its own.
#[cfg(unix)]
#[allow(unsafe_code)]
fn has_ended(child: &Child) -> bool {
    let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: all zeroes is a valid siginfo_t, and waitid(2) writes to nothing
    // but it, which lives until the call is over.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let done = libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, how);
        // (Not over: it says yes, and that it was nobody.)
        done != 0 || info.si_signo != 0
    }
}

/// To `child`, which nobody has waited for yet, and to its group.
#[cfg(unix)]
#[allow(unsafe_code)]
fn signal(child: &Child, signal: libc::c_int) {
    if let Ok(pid @ 2..) = libc::pid_t::try_from(child.id()) {
        // SAFETY: kill(2) shares no memory with us. The number is still the
        // child's: it was started as the first of its group, and not waited for.
        unsafe { libc::kill(-pid, signal) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ours::{git, git_asked};

    #[test]
    fn a_git_has_the_time_it_needs() {
        let dir = tempfile::tempdir().unwrap();
        let mut asks = git(dir.path());
        assert_eq!(asks.get_args().next().unwrap(), "-c");
        assert_eq!(of(asks.args(["rev-parse", "HEAD"])), Some(2 * MINUTE));
        assert_eq!(of(git(dir.path()).arg("status")), Some(10 * MINUTE));
        assert_eq!(of(git(dir.path()).arg("reset")), Some(60 * MINUTE));
        let mut asked = git_asked(dir.path(), &Default::default());
        assert_eq!(of(asked.arg("commit")), None);
    }

    #[test]
    fn all_goes_in_and_all_comes_out() {
        // More than fits in a pipe, both ways at once.
        let dir = tempfile::tempdir().unwrap();
        let names = "a/name/of/a/file\n".repeat(20_000);
        for limit in [None, Some(10 * MINUTE)] {
            let mut cmd = git(dir.path());
            cmd.args(["stripspace"]);
            let out = within(&mut cmd, Some(names.as_bytes()), limit).unwrap();
            assert!(out.status.success());
            assert_eq!(out.stdout, names.as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn one_that_waits_for_ever_ends_and_leaves_no_lock() {
        let dir = tempfile::tempdir().unwrap();
        crate::init_repo(dir.path()).unwrap();
        let pipe = Command::new("mkfifo")
            .arg(dir.path().join(".gitignore"))
            .status();
        assert!(pipe.unwrap().success());
        let mut add = git(dir.path());
        let add = within(add.args(["add", "-A"]), None, Some(Duration::from_secs(1)));
        assert!(add.unwrap_err().is::<TookTooLong>());
        assert!(!dir.path().join(".git/index.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn what_it_started_ends_too() {
        use std::io::{BufRead as _, BufReader};
        let mut cmd = Command::new("sh");
        // (The one it started doesn't listen when it is asked.)
        cmd.args([
            "-c",
            "(trap '' TERM; echo runs; for i in 1 2 3 4 5 6; do sleep 10; done) & wait",
        ]);
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.stdout(Stdio::piped()).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut String::new()).unwrap();
        let began = Instant::now();
        end(child);
        // Comes to an end once nobody has it open any more.
        out.read_to_end(&mut Vec::new()).unwrap();
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "it ended by itself"
        );
    }
}
