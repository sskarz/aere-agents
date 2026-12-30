// Changed for Aere Agents.
//! Child process supervision (PLAN §5.4): every child runs in its own process
//! group so the whole tree can be signalled; stderr is kept as a bounded tail.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt as _, BufReader};
use tokio::process::{Child, Command};

/// Configure `cmd` to start a new process group and die with its handle.
pub fn configure_group(cmd: &mut Command) {
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.kill_on_drop(true);
}

/// Send `signal` to the process group led by `pid`.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn signal_group(pid: u32, signal: i32) -> bool {
    // 0 would be the engine's own group, 1 every process of this user.
    let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 1) else {
        return false;
    };
    // SAFETY: kill(2) with a negative pid targets the process group; no memory
    // is shared with the callee.
    unsafe { libc::kill(-pid, signal) == 0 }
}

/// Ask the process `pid` alone to end, not what it started.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn ask_to_end(pid: u32) {
    if let Some(pid) = i32::try_from(pid).ok().filter(|pid| *pid > 1) {
        // SAFETY: kill(2) shares no memory with us.
        unsafe { libc::kill(pid, SIGTERM) };
    }
}

/// Windows has no process groups to signal: end the process and every
/// process it started (`taskkill /T`); [`SIGKILL`] forces it (`/F`).
#[cfg(windows)]
pub fn signal_group(pid: u32, signal: i32) -> bool {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("taskkill");
    cmd.args(["/T", "/PID", &pid.to_string()]);
    if signal == SIGKILL {
        cmd.arg("/F");
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(not(any(unix, windows)))]
pub fn signal_group(_pid: u32, _signal: i32) -> bool {
    false
}

#[cfg(unix)]
pub const SIGTERM: i32 = libc::SIGTERM;
#[cfg(unix)]
pub const SIGKILL: i32 = libc::SIGKILL;
#[cfg(not(unix))]
pub const SIGTERM: i32 = 15;
#[cfg(not(unix))]
pub const SIGKILL: i32 = 9;

/// A program started for one answer, and everything it starts. Dropped, or
/// when the engine ends ([`end_groups`]), all of that ends too, also after
/// the program itself is gone and only what it started still runs.
///
/// For a program started in a group of its own (`process_group(0)`), made
/// from its number before anyone waits for it. What leaves the group
/// (`setsid`) isn't found, nor on Windows what the program started in the
/// instant before this was made.
pub struct Group {
    pid: u32,
    /// `None` when Windows refused it: then as [`signal_group`] does it.
    #[cfg(windows)]
    job: Option<job::Job>,
}

/// The groups that would be left behind if the engine ended now. (On
/// Windows the system ends them with us, so they aren't listed.)
static GROUPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

impl Group {
    pub fn of(pid: u32) -> Self {
        if cfg!(unix) {
            GROUPS.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
        }
        Self {
            pid,
            #[cfg(windows)]
            job: job::Job::around(pid)
                .inspect_err(|err| tracing::warn!(%err, "no job for a program"))
                .ok(),
        }
    }

    /// The program did its work: what it left running may go on.
    #[cfg_attr(not(windows), allow(unused_mut))]
    pub fn leave(mut self) {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.let_go();
        }
        self.forget();
        std::mem::forget(self);
    }

    fn forget(&self) {
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = groups.iter().position(|pid| *pid == self.pid) {
            groups.swap_remove(at);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.forget();
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.end();
            return;
        }
        signal_group(self.pid, SIGKILL);
    }
}

/// End every [`Group`] there is: the engine is about to exit, and what its
/// threads still hold is never dropped then.
pub fn end_groups() {
    for pid in std::mem::take(&mut *GROUPS.lock().unwrap_or_else(|e| e.into_inner())) {
        signal_group(pid, SIGKILL);
    }
}

/// What a command prints last ([`MAX_KEPT`]), or `None` when it takes longer than `limit`: then
/// it ends with all it started.
pub async fn output_within(
    cmd: &mut Command,
    limit: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    output_of(cmd, limit, |_| ()).await
}

/// The same. `started` is told its number, and what it gives back is dropped
/// once the command is over, however that came.
pub async fn output_of<T>(
    cmd: &mut Command,
    limit: Duration,
    started: impl FnOnce(u32) -> T,
) -> std::io::Result<Option<std::process::Output>> {
    configure_group(cmd);
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let _started = pid.map(started);
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let mut output = std::pin::pin!(async move {
        let (stdout, stderr, status) =
            tokio::try_join!(end_of(stdout), end_of(stderr), child.wait())?;
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    });
    // After `output`, so dropped before it: while the program still has its
    // number.
    let group = pid.map(Group::of);
    let Ok(output) = tokio::time::timeout(limit, &mut output).await else {
        return Ok(None);
    };
    if let Some(group) = group {
        group.leave();
    }
    output.map(Some)
}

/// How much of the end of a command's output is kept.
const MAX_KEPT: usize = 1024 * 1024;

async fn end_of(from: Option<impl AsyncRead + Unpin>) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    if let Some(mut from) = from {
        while from.read_buf(&mut kept).await? > 0 {
            if kept.len() > 2 * MAX_KEPT {
                kept.drain(..kept.len() - MAX_KEPT);
            }
        }
    }
    kept.drain(..kept.len().saturating_sub(MAX_KEPT));
    Ok(kept)
}

/// A program started to be asked something, off the async runtime: dropped,
/// it ends with all it started.
pub struct Asked {
    child: std::process::Child,
    group: Option<Group>,
}

impl Asked {
    pub fn spawn(cmd: &mut std::process::Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(cmd, 0);
        let child = cmd.spawn()?;
        let group = Some(Group::of(child.id()));
        Ok(Self { child, group })
    }

    /// See [`Group::leave`].
    pub fn leave(&mut self) {
        if let Some(group) = self.group.take() {
            group.leave();
        }
    }
}

impl std::ops::Deref for Asked {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.child
    }
}

impl std::ops::DerefMut for Asked {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        drop(self.group.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Windows' job objects: a process in a job stays in it, and so does all it
/// starts, whichever of them ends first.
#[cfg(windows)]
#[allow(unsafe_code)]
mod job {
    use std::io::{Error, Result};
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    pub(super) struct Job(OwnedHandle);

    fn checked(ok: i32) -> Result<()> {
        if ok == 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    impl Job {
        pub(super) fn around(pid: u32) -> Result<Self> {
            // SAFETY: both pointers may be null: default security, no name.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(Error::last_os_error());
            }
            // SAFETY: a handle just made, that nothing else owns.
            let job = Self(unsafe { OwnedHandle::from_raw_handle(job) });
            job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            // SAFETY: no pointers; the result is checked before it is used.
            let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if process.is_null() {
                return Err(Error::last_os_error());
            }
            // SAFETY: a handle just opened, that nothing else owns.
            let process = unsafe { OwnedHandle::from_raw_handle(process) };
            // SAFETY: both handles are open for the whole call.
            checked(unsafe {
                AssignProcessToJobObject(job.0.as_raw_handle(), process.as_raw_handle())
            })?;
            Ok(job)
        }

        fn limit(&self, flags: u32) -> Result<()> {
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = flags;
            // SAFETY: the pointer and the size are those of one value of the
            // type this class of information takes, alive for the call.
            checked(unsafe {
                SetInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            })
        }

        /// Its processes go on when this is closed.
        pub(super) fn let_go(&self) {
            let _ = self.limit(0);
        }

        pub(super) fn end(&self) {
            // SAFETY: the job's handle is open as long as `self` is.
            unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
        }
    }
}

/// Graceful stop: the caller has already closed stdin. Wait `grace`, then
/// SIGTERM the group, wait `term_grace`, then SIGKILL. An agent that stops by
/// itself decides what it leaves running (a dev server, say).
pub async fn stop_child(child: &mut Child, grace: Duration, term_grace: Duration) {
    if tokio::time::timeout(grace, child.wait()).await.is_ok() {
        return;
    }
    if let Some(pid) = child.id() {
        signal_group(pid, SIGTERM);
    }
    if tokio::time::timeout(term_grace, child.wait()).await.is_ok() {
        return;
    }
    if let Some(pid) = child.id() {
        signal_group(pid, SIGKILL);
    }
    let _ = child.kill().await;
}

/// The longest line an agent may print. Pictures come in its lines, and a
/// whole conversation when one is opened again.
pub const MAX_LINE: usize = 256 * 1024 * 1024;

/// The lines a program that is asked something prints, until one is too
/// long ([`MAX_LINE`]) or no text.
pub fn text_lines(from: impl std::io::Read) -> impl Iterator<Item = String> {
    use std::io::{BufRead as _, Read as _};
    let mut from = std::io::BufReader::new(from);
    std::iter::from_fn(move || {
        let mut line = String::new();
        let read = from
            .by_ref()
            .take(MAX_LINE as u64)
            .read_line(&mut line)
            .ok()?;
        let whole = line.ends_with('\n') || read < MAX_LINE;
        line.truncate(line.trim_end_matches(['\r', '\n']).len());
        (read > 0 && whole).then_some(line)
    })
}

/// What such a program answers, in JSON, a line each. Read on a thread, so
/// one that is stuck can't hang whoever waits for it past their time, and
/// only a few at a time.
pub fn answers(
    from: impl std::io::Read + Send + 'static,
) -> std::sync::mpsc::Receiver<serde_json::Value> {
    let (tx, rx) = std::sync::mpsc::sync_channel(4);
    std::thread::spawn(move || {
        for line in text_lines(from) {
            if let Ok(answer) = serde_json::from_str(&line)
                && tx.send(answer).is_err()
            {
                break;
            }
        }
    });
    rx
}

/// A program's output, line by line, none longer than told: whoever prints
/// without end doesn't fill the engine's memory.
pub struct Lines<R> {
    from: BufReader<R>,
    line: Vec<u8>,
    longest: usize,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub fn new(from: R, longest: usize) -> Self {
        Self {
            from: BufReader::new(from),
            line: Vec::new(),
            longest,
        }
    }

    /// The next line without its end, `None` after the last. An error of
    /// kind `InvalidData` when it isn't text or is too long: what came of it
    /// is gone, and the next call goes on after that.
    ///
    /// Nothing is lost when this is dropped before it is done (`select!`).
    pub async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let more = self.from.fill_buf().await?;
            let end = more.iter().position(|b| *b == b'\n');
            let part = &more[..end.unwrap_or(more.len())];
            let (used, last) = (part.len() + usize::from(end.is_some()), more.is_empty());
            let fits = self.line.len() + part.len() <= self.longest;
            if fits {
                self.line.extend_from_slice(part);
            }
            self.from.consume(used);
            if !fits {
                self.line = Vec::new();
                let long = format!("a line longer than {} bytes", self.longest);
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, long));
            }
            if last && self.line.is_empty() {
                return Ok(None);
            }
            if last || end.is_some() {
                let mut line = std::mem::take(&mut self.line);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return String::from_utf8(line)
                    .map(Some)
                    .map_err(|_| std::io::ErrorKind::InvalidData.into());
            }
        }
    }
}

/// Bounded tail of a child's stderr.
#[derive(Clone, Default)]
pub struct StderrTail {
    lines: Arc<Mutex<VecDeque<String>>>,
    hides: Option<loft_protocol::SecretString>,
}

impl StderrTail {
    const MAX_LINES: usize = 60;
    const MAX_LINE: usize = 64 * 1024;

    /// One that has `key` nowhere, whatever the program prints.
    pub fn hiding(key: Option<loft_protocol::SecretString>) -> Self {
        Self {
            hides: key.filter(|key| !key.is_empty()),
            ..Self::default()
        }
    }

    /// Drain `stream` into the tail (and tracing) until EOF.
    pub fn collect<R: AsyncRead + Unpin + Send + 'static>(&self, stream: R, label: String) {
        let (lines, hides) = (self.lines.clone(), self.hides.clone());
        tokio::spawn(async move {
            let mut reader = Lines::new(stream, Self::MAX_LINE);
            loop {
                let mut line = match reader.next_line().await {
                    Ok(Some(line)) => line,
                    // Its end may still say something.
                    Err(err) if err.kind() == std::io::ErrorKind::InvalidData => continue,
                    Ok(None) | Err(_) => break,
                };
                if let Some(key) = &hides {
                    line = crate::hidden::without_key(line, key);
                }
                tracing::debug!(target: "harness.stderr", %label, "{line}");
                let mut buf = lines.lock().unwrap_or_else(|e| e.into_inner());
                if buf.len() == Self::MAX_LINES {
                    buf.pop_front();
                }
                buf.push_back(line);
            }
        });
    }

    pub fn snapshot(&self) -> String {
        let buf = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        buf.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod line_tests {
    use super::*;
    use tokio::io::AsyncWriteExt as _;

    async fn all(text: &[u8], longest: usize) -> Vec<Result<String, std::io::ErrorKind>> {
        let mut lines = Lines::new(text, longest);
        let mut all = Vec::new();
        while let Some(line) = lines.next_line().await.map_err(|e| e.kind()).transpose() {
            all.push(line);
        }
        all
    }

    #[tokio::test]
    async fn lines_come_as_they_are_and_none_too_long() {
        let line = |s: &str| Ok(s.to_owned());
        let wrong = || Err(std::io::ErrorKind::InvalidData);
        assert_eq!(all(b"", 4).await, []);
        assert_eq!(
            all(b"one\r\n\n\xc3\xa9\nlast", 4).await,
            [line("one"), line(""), line("\u{e9}"), line("last")]
        );
        assert_eq!(all(b"four\n", 4).await, [line("four")]);
        assert_eq!(all(b"fives\nok\n", 4).await, [wrong(), line("ok")]);
        assert_eq!(all(b"\xff\nok\n", 4).await, [wrong(), line("ok")]);
        // Longer than one read: it is given up on, not read to its end.
        let mut endless = Lines::new(tokio::io::repeat(b'x'), 100_000);
        assert!(endless.next_line().await.is_err());
        assert!(endless.line.is_empty());
    }

    #[test]
    fn a_program_that_is_asked_answers_in_json() {
        let said = b"hello\n{\"id\":1}\r\n\n[2]\n3".as_slice();
        let all: Vec<_> = answers(said).iter().map(|v| v.to_string()).collect();
        assert_eq!(all, [r#"{"id":1}"#, "[2]", "3"]);
    }

    #[tokio::test]
    async fn only_the_end_of_a_long_output_is_kept() {
        let long = [vec![b'x'; 5 * MAX_KEPT], b"the end".to_vec()].concat();
        let kept = end_of(Some(long.as_slice())).await.unwrap();
        assert_eq!(kept.len(), MAX_KEPT);
        assert!(kept.ends_with(b"xthe end"));
        assert_eq!(end_of(Some(b"short".as_slice())).await.unwrap(), b"short");
    }

    #[tokio::test]
    async fn what_a_program_complains_last_is_kept() {
        let tail = StderrTail::default();
        let long = [
            vec![b'x'; 2 * StderrTail::MAX_LINE],
            b"\n\xff\nlast\n".to_vec(),
        ]
        .concat();
        tail.collect(std::io::Cursor::new(long), "test".into());
        while tail.snapshot().is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(tail.snapshot().ends_with("last"));
    }

    #[tokio::test]
    async fn half_a_line_is_kept_while_something_else_happens() {
        let (mut program, ours) = tokio::io::duplex(64);
        let mut lines = Lines::new(ours, 100);
        program.write_all(b"half").await.unwrap();
        tokio::select! {
            biased;
            line = lines.next_line() => panic!("{line:?}"),
            () = std::future::ready(()) => {}
        }
        program.write_all(b" and half\n").await.unwrap();
        let line = lines.next_line().await.unwrap().unwrap();
        assert_eq!(line, "half and half");
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::process::Stdio;

    /// Runs a shell line, which gets its input and output from us.
    fn shell(unix: &str, windows: &str) -> std::process::Command {
        let mut cmd;
        if cfg!(windows) {
            cmd = std::process::Command::new("cmd");
            cmd.args(["/C", windows]);
        } else {
            cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", unix]);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd
    }

    /// Whether everything that had the output open ends.
    fn ends(mut out: impl std::io::Read + Send + 'static) -> bool {
        let (done, is_done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = out.read_to_end(&mut Vec::new());
            let _ = done.send(());
        });
        is_done.recv_timeout(Duration::from_secs(60)).is_ok()
    }

    #[test]
    fn what_a_program_started_ends_after_the_program_itself() {
        // Not before it is told to: on Windows its job is made by then.
        let mut child = Asked::spawn(&mut shell(
            "read go; sleep 600 & echo started",
            "set /p go=& start /B ping -n 600 127.0.0.1",
        ))
        .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"go\r\n").unwrap();
        let mut out = child.stdout.take().unwrap();
        out.read_exact(&mut [0]).unwrap();
        // The first program is gone: only its number is left to go by.
        child.wait().unwrap();
        let group = child.id();
        drop(child);
        assert!(ends(out));
        // Its number can be another program's from now on.
        assert!(!GROUPS.lock().unwrap().contains(&group));
    }

    #[test]
    fn a_program_that_did_its_work_leaves_what_it_started() {
        // On unix what is left answers; on Windows it goes on line by line.
        let mut child = Asked::spawn(&mut shell(
            "read go; exec 3<&0; cat <&3 & echo started",
            "set /p go=& start /B ping -n 20 127.0.0.1",
        ))
        .unwrap();
        // Held here: waiting for the program would close it.
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"go\r\n").unwrap();
        let mut out = child.stdout.take().unwrap();
        let mut said = [0; 8];
        out.read_exact(&mut said).unwrap();
        child.wait().unwrap();
        let group = child.id();
        child.leave();
        drop(child);
        assert!(!GROUPS.lock().unwrap().contains(&group));
        if cfg!(windows) {
            out.read_exact(&mut [0; 200]).unwrap();
        } else {
            assert_eq!(&said, b"started\n");
            stdin.write_all(b"still there\n").unwrap();
            let mut answer = [0; 12];
            out.read_exact(&mut answer).unwrap();
            assert_eq!(&answer, b"still there\n");
        }
        drop(stdin);
        assert!(ends(out));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_takes_too_long_ends_with_all_it_started() {
        let (mut theirs, ours) = std::os::unix::net::UnixStream::pair().unwrap();
        // Now: macOS refuses once the other end is gone.
        theirs
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        // Open in the one it starts, too (as 3: a shell takes 0 from what it
        // starts beside itself): read to its end when both are gone.
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "exec 3<&0; sleep 600 & wait"])
            .stdin(std::os::fd::OwnedFd::from(ours));
        let run = tokio::spawn(async move {
            let limit = Duration::from_millis(300);
            output_within(&mut cmd, limit).await.unwrap().is_none()
        });
        assert!(run.await.unwrap(), "it ended by itself");
        let mut rest = Vec::new();
        theirs.read_to_end(&mut rest).expect("something still runs");
    }

    #[tokio::test]
    async fn a_command_in_time_gives_what_it_printed() {
        let mut cmd = Command::from(shell("echo out; exit 3", "echo out& exit 3"));
        cmd.stdin(Stdio::null());
        let limit = Duration::from_secs(60);
        let out = output_within(&mut cmd, limit).await.unwrap().unwrap();
        assert_eq!(out.stdout.trim_ascii(), b"out");
        assert_eq!(out.status.code(), Some(3));
    }
}
