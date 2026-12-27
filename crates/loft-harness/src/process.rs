// Changed for Aere Agents.
//! Child process supervision (PLAN §5.4): every child runs in its own process
//! group so the whole tree can be signalled; stderr is kept as a bounded tail.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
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
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: kill(2) with a negative pid targets the process group; no memory
    // is shared with the callee.
    unsafe { libc::kill(-pid, signal) == 0 }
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
/// from its number before anyone waits for it.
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
    pub fn leave(self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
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
/// SIGTERM the group, wait `term_grace`, then SIGKILL.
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

/// Bounded tail of a child's stderr.
#[derive(Clone, Default)]
pub struct StderrTail {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl StderrTail {
    const MAX_LINES: usize = 60;

    /// Drain `stream` into the tail (and tracing) until EOF.
    pub fn collect<R: AsyncRead + Unpin + Send + 'static>(&self, stream: R, label: String) {
        let lines = self.lines.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stream).lines();
            while let Ok(Some(line)) = reader.next_line().await {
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

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::process::Stdio;

    /// A program that starts another, which holds its output open, and ends
    /// at once itself: when the output ends, neither runs any more.
    fn starts_another_and_ends() -> std::process::Command {
        let mut cmd;
        if cfg!(windows) {
            cmd = std::process::Command::new("cmd");
            cmd.args(["/C", "start", "/B", "ping", "-n", "600", "127.0.0.1"]);
        } else {
            cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", "sleep 600 & echo started"]);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd
    }

    /// Waits until something was written, and gives back the rest.
    fn started(child: &mut Asked) -> std::process::ChildStdout {
        let mut out = child.stdout.take().unwrap();
        out.read_exact(&mut [0]).unwrap();
        // The first program is gone: only its number is left to go by.
        child.wait().unwrap();
        out
    }

    /// Whether everything that had the output open ends.
    fn ends(mut out: std::process::ChildStdout) -> bool {
        let (done, is_done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = out.read_to_end(&mut Vec::new());
            let _ = done.send(());
        });
        is_done.recv_timeout(Duration::from_secs(60)).is_ok()
    }

    #[test]
    fn what_a_program_started_ends_after_the_program_itself() {
        let mut child = Asked::spawn(&mut starts_another_and_ends()).unwrap();
        let out = started(&mut child);
        drop(child);
        assert!(ends(out));
    }

    #[test]
    fn a_program_that_did_its_work_leaves_what_it_started() {
        let mut child = Asked::spawn(&mut starts_another_and_ends()).unwrap();
        #[cfg_attr(unix, allow(unused_mut, unused_variables))]
        let mut out = started(&mut child);
        let group = child.id();
        child.leave();
        drop(child);
        assert!(!GROUPS.lock().unwrap().contains(&group));
        // Still there.
        #[cfg(unix)]
        {
            assert!(signal_group(group, 0), "it was ended");
            signal_group(group, SIGKILL);
        }
        // More than it says at its start: it goes on line by line.
        #[cfg(windows)]
        out.read_exact(&mut [0; 200]).unwrap();
    }
}
