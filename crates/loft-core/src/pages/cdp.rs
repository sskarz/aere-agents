// Changed for Aere Agents.
//! A DevTools-protocol connection to a browser we started, over a pair of
//! pipes (`--remote-debugging-pipe`): JSON messages, each ended by a NUL.
//! Nothing listens on a port, so only this process can drive the browser.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};

/// How long a command may take before the browser counts as stuck.
pub(super) const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// What a page can make a message of has no end: one that is longer isn't
/// kept, and whoever asked for it hears so.
/// The longest message that is taken.
pub(super) const MAX_MESSAGE: usize = 64 * 1024 * 1024;

#[cfg(unix)]
type OwnedPipe = std::os::fd::OwnedFd;
#[cfg(windows)]
type OwnedPipe = std::os::windows::io::OwnedHandle;

/// Start the browser with its DevTools pipes: it reads commands on its fd 3
/// and writes on its fd 4. Our copies of the browser's ends are closed once
/// it has started, so its exit reads as end-of-file here.
#[cfg(unix)]
fn spawn_with_pipes(
    mut command: tokio::process::Command,
    browser_reads: std::io::PipeReader,
    browser_writes: std::io::PipeWriter,
) -> std::io::Result<tokio::process::Child> {
    use command_fds::{CommandFdExt as _, FdMapping};
    command
        .fd_mappings(vec![
            FdMapping {
                parent_fd: OwnedPipe::from(browser_reads),
                child_fd: 3,
            },
            FdMapping {
                parent_fd: OwnedPipe::from(browser_writes),
                child_fd: 4,
            },
        ])
        .map_err(|_| std::io::Error::other("pipe setup"))?;
    #[cfg(target_os = "linux")]
    leaves_no_core_dump(&mut command);
    command.spawn()
}

/// Where the system hands core dumps to a program (`systemd-coredump`), the
/// kernel reads all of a crashed page's address space for it, over a
/// terabyte: that took over a minute on GitHub's machines, during which
/// Chrome believed the page alive. What a page had in memory isn't for the
/// system's journal either. A limit of 1 byte is what turns such a dump off;
/// at 0 it is made all the same. Where 1 is more than the system allows, the
/// dump is told to hold none of the memory.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn leaves_no_core_dump(command: &mut tokio::process::Command) {
    let limit = || {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: the calls only read or write `limit` and constants, which
        // outlive them, and the file is closed by who opened it. Where they
        // are refused the browser starts all the same.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_CORE, &mut limit) == 0 {
                limit.rlim_cur = 1;
                if libc::setrlimit(libc::RLIMIT_CORE, &limit) != 0 {
                    let filter = c"/proc/self/coredump_filter".as_ptr();
                    let file = libc::open(filter, libc::O_WRONLY | libc::O_CLOEXEC);
                    if file >= 0 {
                        libc::write(file, c"0".as_ptr().cast(), 1);
                        libc::close(file);
                    }
                }
            }
        }
        Ok(())
    };
    // SAFETY: between fork and exec the closure makes a few system calls and
    // touches nothing but its own stack: no allocation, no lock.
    unsafe { command.pre_exec(limit) };
}

/// Windows has no fd 3 and 4 to hand over: Chromium takes the pipes' handle
/// values instead (`--remote-debugging-io-pipes=<read>,<write>`), which the
/// browser inherits. Only those two are made inheritable, and only for the
/// moment it takes to start it.
#[cfg(windows)]
#[allow(unsafe_code)]
fn spawn_with_pipes(
    mut command: tokio::process::Command,
    browser_reads: std::io::PipeReader,
    browser_writes: std::io::PipeWriter,
) -> std::io::Result<tokio::process::Child> {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let reads = browser_reads.as_raw_handle();
    let writes = browser_writes.as_raw_handle();
    for handle in [reads, writes] {
        // SAFETY: the handles are open and owned by the pipe ends above,
        // which outlive this call.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    command.arg(format!(
        "--remote-debugging-io-pipes={},{}",
        reads as usize, writes as usize
    ));
    let child = command.spawn();
    drop((browser_reads, browser_writes));
    child
}

/// Something the browser told us without being asked.
#[derive(Debug)]
pub struct Event {
    pub method: String,
    pub params: Value,
    /// The page session it belongs to; `None` for the browser itself.
    pub session: Option<String>,
    /// How long its message was. One longer than [`MAX_MESSAGE`] was dropped: it
    /// comes without its `params`.
    pub bytes: usize,
}

impl Event {
    /// It was too long, and only counts.
    pub(super) fn is_cut(&self) -> bool {
        self.bytes > MAX_MESSAGE
    }
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, String>>>;

pub struct Cdp {
    writer: tokio::sync::Mutex<tokio::fs::File>,
    pending: Arc<Mutex<Pending>>,
    next: AtomicU64,
    /// `None` once it has gone.
    child: Arc<tokio::sync::Mutex<Option<tokio::process::Child>>>,
    questions: Mutex<Questions>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Cdp {
    /// Start `exe` with `args` and connect to it. Events arrive on the
    /// receiver, which closes when the browser exits.
    pub fn launch(
        exe: &Path,
        args: &[String],
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Event>), String> {
        Self::launch_to(exe, args, Stdio::null())
    }

    /// [`Cdp::launch`] with somewhere for what it complains about.
    pub fn launch_to(
        exe: &Path,
        args: &[String],
        complains_to: Stdio,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Event>), String> {
        let io = |e: std::io::Error| format!("couldn't start the browser: {e}");
        let (browser_reads, we_write) = std::io::pipe().map_err(io)?;
        let (we_read, browser_writes) = std::io::pipe().map_err(io)?;
        let mut command = tokio::process::Command::new(exe);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(complains_to)
            // Of an agent this process may have been started by.
            .env_remove(loft_config::THREAD_ENV)
            .env_remove(loft_config::SESSION_PASS_ENV)
            .env_remove("AGENTLOFT_THREAD_ID")
            .env_remove("AGENTLOFT_SESSION_PASS")
            .kill_on_drop(true);
        let child = spawn_with_pipes(command, browser_reads, browser_writes).map_err(io)?;

        let writer = tokio::fs::File::from_std(std::fs::File::from(OwnedPipe::from(we_write)));
        let mut reader = tokio::fs::File::from_std(std::fs::File::from(OwnedPipe::from(we_read)));
        let pending: Arc<Mutex<Pending>> = Arc::default();
        let (events, events_rx) = mpsc::unbounded_channel();
        let waiting = pending.clone();
        tokio::spawn(async move {
            let mut messages = Messages::new(MAX_MESSAGE);
            let mut chunk = vec![0u8; 256 * 1024];
            'read: loop {
                let n = match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                for message in messages.take(&chunk[..n]) {
                    match message {
                        Incoming::Reply { id, result } => {
                            if let Some(tx) = lock(&waiting).remove(&id) {
                                let _ = tx.send(result);
                            }
                        }
                        Incoming::Event(event) => {
                            if events.send(event).is_err() {
                                break 'read;
                            }
                        }
                    }
                }
            }
            // Whoever is still waiting learns the browser is gone.
            for (_, tx) in lock(&waiting).drain() {
                let _ = tx.send(Err("the browser stopped".into()));
            }
        });
        Ok((
            Arc::new(Self {
                writer: tokio::sync::Mutex::new(writer),
                pending,
                next: AtomicU64::new(1),
                child: Arc::new(tokio::sync::Mutex::new(Some(child))),
                questions: Mutex::default(),
            }),
            events_rx,
        ))
    }

    /// While the guard lives the browser holds something back for a person's
    /// answer. It keeps commands to that page back too, and says so of none,
    /// so no command runs out of time meanwhile ([`Cdp::send_promptly`]
    /// does).
    pub fn questioning(self: &Arc<Self>) -> Questioning {
        lock(&self.questions).open += 1;
        Questioning(self.clone())
    }

    /// Whether a question is up, or was within `ago`.
    fn questioned(&self, ago: Duration) -> bool {
        let questions = lock(&self.questions);
        questions.open > 0 || questions.answered.is_some_and(|at| at.elapsed() < ago)
    }

    /// Send a command and wait for its result.
    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        self.send_within(method, params, session, COMMAND_TIMEOUT)
            .await
    }

    /// [`Cdp::send`] for a command that may take longer than most (a script
    /// that awaits something), or should take less.
    pub async fn send_within(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.send_until(method, params, session, timeout, true)
            .await
    }

    /// [`Cdp::send`] with something others wait for in hand: a question to
    /// the person, about whichever page, gives it no more time.
    pub async fn send_promptly(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        self.send_until(method, params, session, COMMAND_TIMEOUT, false)
            .await
    }

    /// `patient`: the time a question to the person is up doesn't count.
    async fn send_until(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
        patient: bool,
    ) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let mut bytes = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
        bytes.push(0);
        let (tx, mut rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        let written = {
            let mut writer = self.writer.lock().await;
            match writer.write_all(&bytes).await {
                Ok(()) => writer.flush().await,
                Err(e) => Err(e),
            }
        };
        if written.is_err() {
            lock(&self.pending).remove(&id);
            return Err("the browser stopped".into());
        }
        loop {
            match tokio::time::timeout(timeout, &mut rx).await {
                Ok(Ok(result)) => return result,
                Ok(Err(_)) => return Err("the browser stopped".into()),
                Err(_) if patient && !timeout.is_zero() && self.questioned(timeout) => {}
                Err(_) => {
                    lock(&self.pending).remove(&id);
                    return Err(format!("the browser didn't answer `{method}`"));
                }
            }
        }
    }

    /// Send `commands` together on the pipe and wait for every reply (no
    /// short-circuiting). The pipe write runs in its own task so dropping this
    /// future can never leave a half-written NUL-framed command on the pipe.
    ///
    /// Outer `Err` means the pipe write failed (the browser stopped).
    /// Otherwise returns each command's individual result in order once every
    /// command has replied or `timeout` has elapsed.
    pub async fn send_batch(
        self: &Arc<Self>,
        commands: Vec<(&str, Value, Option<&str>)>,
        timeout: Duration,
    ) -> Result<Vec<Result<Value, String>>, String> {
        if commands.is_empty() {
            return Ok(Vec::new());
        }
        let EncodedBatch { meta, bytes } = encode_batch(&self.next, commands)?;
        let mut waiters = Vec::with_capacity(meta.len());
        let mut ids = Vec::with_capacity(meta.len());
        {
            let mut pending = lock(&self.pending);
            for (id, method) in meta {
                let (tx, rx) = oneshot::channel();
                pending.insert(id, tx);
                ids.push(id);
                waiters.push((method, rx));
            }
        }
        let _cleanup = PendingIds {
            pending: &self.pending,
            ids,
        };
        // Own task so dropping this future never stops half-way through
        // writing a NUL-framed message to the shared pipe.
        let cdp = self.clone();
        let written = tokio::spawn(async move {
            let mut writer = cdp.writer.lock().await;
            match writer.write_all(&bytes).await {
                Ok(()) => writer.flush().await,
                Err(e) => Err(e),
            }
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            return Err("the browser stopped".into());
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let mut results = Vec::with_capacity(waiters.len());
        for (method, rx) in waiters {
            let outcome = match tokio::time::timeout_at(deadline, rx).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err("the browser stopped".into()),
                Err(_) => Err(format!("the browser didn't answer `{method}`")),
            };
            results.push(outcome);
        }
        Ok(results)
    }

    /// [`Cdp::send_batch`] requiring every command to succeed, still waiting
    /// for every reply before returning the first error.
    pub async fn send_batch_ok(
        self: &Arc<Self>,
        commands: Vec<(&str, Value, Option<&str>)>,
        timeout: Duration,
    ) -> Result<Vec<Value>, String> {
        let outcomes = self.send_batch(commands, timeout).await?;
        let mut values = Vec::with_capacity(outcomes.len());
        let mut first_err = None;
        for outcome in outcomes {
            match outcome {
                Ok(value) => values.push(value),
                Err(err) if first_err.is_none() => first_err = Some(err),
                Err(_) => {}
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(values),
        }
    }

    /// Stop the browser and wait until it has gone (and let go of its
    /// profile), also when somebody else has stopped it.
    pub async fn kill_and_wait(&self) {
        end(&self.child).await;
    }

    /// Stop the browser.
    pub fn kill(&self) {
        let child = self.child.clone();
        tokio::spawn(async move { end(&child).await });
    }
}

/// Removes any batch ids still registered in `pending` on drop (write error,
/// timeout, or caller cancellation).
struct PendingIds<'a> {
    pending: &'a Mutex<Pending>,
    ids: Vec<u64>,
}

impl Drop for PendingIds<'_> {
    fn drop(&mut self) {
        let mut pending = lock(self.pending);
        for id in &self.ids {
            pending.remove(id);
        }
    }
}

struct EncodedBatch {
    meta: Vec<(u64, String)>,
    bytes: Vec<u8>,
}

/// Encode a batch of CDP commands as contiguous NUL-terminated JSON frames.
fn encode_batch(
    next: &AtomicU64,
    commands: Vec<(&str, Value, Option<&str>)>,
) -> Result<EncodedBatch, String> {
    let mut meta = Vec::with_capacity(commands.len());
    let mut bytes = Vec::new();
    for (method, params, session) in commands {
        let id = next.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        serde_json::to_writer(&mut bytes, &message).map_err(|e| e.to_string())?;
        bytes.push(0);
        meta.push((id, method.to_owned()));
    }
    Ok(EncodedBatch { meta, bytes })
}

async fn end(child: &tokio::sync::Mutex<Option<tokio::process::Child>>) {
    // Held until it has gone: whoever comes meanwhile waits as well.
    let mut child = child.lock().await;
    if let Some(running) = child.as_mut() {
        let _ = running.start_kill();
        let _ = running.wait().await;
        *child = None;
    }
}

/// The questions [`Cdp::questioning`] counts.
#[derive(Default)]
struct Questions {
    open: usize,
    /// When the last one was answered.
    answered: Option<Instant>,
}

/// See [`Cdp::questioning`].
pub struct Questioning(Arc<Cdp>);

impl Drop for Questioning {
    fn drop(&mut self) {
        let mut questions = lock(&self.0.questions);
        questions.open -= 1;
        questions.answered = Some(Instant::now());
    }
}

enum Incoming {
    Reply {
        id: u64,
        result: Result<Value, String>,
    },
    Event(Event),
}

/// Cuts what the browser writes into messages.
struct Messages {
    most: usize,
    /// The start of the next one.
    begun: Vec<u8>,
    /// That one is too long, and only its end is waited for.
    drops: Option<Dropped>,
}

/// What is kept of a message that is too long.
struct Dropped {
    /// What it tells of, if it answers nobody.
    method: Option<String>,
    bytes: usize,
    end: Vec<u8>,
}

impl Dropped {
    /// Enough to say whose it is.
    const END: usize = 200;

    fn goes_on(&mut self, more: &[u8]) {
        self.bytes += more.len();
        let more = &more[more.len().saturating_sub(Self::END)..];
        self.end.extend_from_slice(more);
        let too_many = self.end.len().saturating_sub(Self::END);
        self.end.drain(..too_many);
    }

    /// That there was one, for who counts what a page says.
    fn event(self) -> Option<Incoming> {
        Some(Incoming::Event(Event {
            method: self.method?,
            params: Value::Null,
            session: session_of(&self.end),
            bytes: self.bytes,
        }))
    }
}

impl Messages {
    fn new(most: usize) -> Self {
        Self {
            most,
            begun: Vec::new(),
            drops: None,
        }
    }

    fn take(&mut self, mut written: &[u8]) -> Vec<Incoming> {
        let mut whole = Vec::new();
        while let Some(end) = written.iter().position(|b| *b == 0) {
            whole.extend(self.keep(&written[..end]));
            whole.extend(match self.drops.take() {
                Some(dropped) => dropped.event(),
                None => parse(&self.begun),
            });
            // Keep a modest buffer to avoid reallocating on every short CDP message,
            // while releasing multi-MB screenshot buffers right away.
            if self.begun.capacity() > 64 * 1024 {
                self.begun = Vec::new();
            } else {
                self.begun.clear();
            }
            written = &written[end + 1..];
        }
        whole.extend(self.keep(written));
        whole
    }

    /// `None`, or what to tell of a message that just got too long.
    fn keep(&mut self, more: &[u8]) -> Option<Incoming> {
        if let Some(dropped) = &mut self.drops {
            dropped.goes_on(more);
            return None;
        }
        self.begun.extend_from_slice(more);
        if self.begun.len() <= self.most {
            return None;
        }
        tracing::error!("the browser sent an oversized message; dropping it");
        let begun = std::mem::take(&mut self.begun);
        let mut dropped = Dropped {
            method: method_of(&begun),
            bytes: 0,
            end: Vec::new(),
        };
        dropped.goes_on(&begun);
        self.drops = Some(dropped);
        Some(Incoming::Reply {
            id: id_of(&begun)?,
            result: Err("the browser's answer is too long".to_owned()),
        })
    }
}

/// What a message tells of, by its start.
fn method_of(begun: &[u8]) -> Option<String> {
    let rest = begun.strip_prefix(br#"{"method":"#)?.strip_prefix(b"\"")?;
    let end = rest.iter().take(100).position(|b| *b == b'"')?;
    Some(std::str::from_utf8(&rest[..end]).ok()?.to_owned())
}

/// Which page a message is of, by its end: Chrome writes that last. (What a
/// page says can't look like it: a quote in it is written as `\"`.)
fn session_of(end: &[u8]) -> Option<String> {
    // (The first letter may be cut in two.)
    let rest = String::from_utf8_lossy(end.strip_suffix(b"\"}")?);
    let (_, session) = rest.rsplit_once(r#","sessionId":""#)?;
    let is_one = !session.is_empty() && session.bytes().all(|b| b.is_ascii_alphanumeric());
    is_one.then(|| session.to_owned())
}

/// Which command a message answers, by its start: Chrome writes that first.
fn id_of(begun: &[u8]) -> Option<u64> {
    let rest = begun.strip_prefix(br#"{"id":"#)?;
    let end = rest.iter().position(|b| !b.is_ascii_digit())?;
    std::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

fn parse(bytes: &[u8]) -> Option<Incoming> {
    let mut value: Value = serde_json::from_slice(bytes).ok()?;
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        let result = match value.get("error") {
            Some(error) => Err(error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the browser refused")
                .to_owned()),
            None => Ok(value.get_mut("result").map(Value::take).unwrap_or_default()),
        };
        return Some(Incoming::Reply { id, result });
    }
    let method = value.get("method")?.as_str()?.to_owned();
    Some(Incoming::Event(Event {
        method,
        session: value
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        params: value.get_mut("params").map(Value::take).unwrap_or_default(),
        bytes: bytes.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_commands_encode_as_ordered_nul_frames() {
        let next = AtomicU64::new(10);
        let EncodedBatch { meta, bytes } = encode_batch(
            &next,
            vec![
                ("Page.enable", json!({}), Some("s1")),
                ("Browser.getVersion", json!({}), None),
            ],
        )
        .unwrap();
        assert_eq!(
            meta,
            vec![
                (10, "Page.enable".to_owned()),
                (11, "Browser.getVersion".to_owned()),
            ]
        );
        assert_eq!(bytes.last(), Some(&0));
        let frames: Vec<&[u8]> = bytes.split(|b| *b == 0).filter(|f| !f.is_empty()).collect();
        assert_eq!(frames.len(), 2);
        let first: Value = serde_json::from_slice(frames[0]).unwrap();
        let second: Value = serde_json::from_slice(frames[1]).unwrap();
        assert_eq!(first["id"], 10);
        assert_eq!(first["method"], "Page.enable");
        assert_eq!(first["sessionId"], "s1");
        assert_eq!(second["id"], 11);
        assert_eq!(second["method"], "Browser.getVersion");
        assert!(second.get("sessionId").is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn send_batch_cleans_pending_on_timeout_and_cancel() {
        let (cdp, _events) = Cdp::launch(Path::new("sleep"), &["120".into()]).unwrap();
        assert!(
            cdp.send_batch(Vec::new(), Duration::from_millis(50))
                .await
                .unwrap()
                .is_empty()
        );
        let outcomes = cdp
            .send_batch(
                vec![
                    ("Page.enable", json!({}), Some("s1")),
                    ("Runtime.enable", json!({}), Some("s1")),
                ],
                Duration::from_millis(40),
            )
            .await
            .unwrap();
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes[0].is_err() && outcomes[1].is_err());
        assert!(lock(&cdp.pending).is_empty());

        // Cancelling a batch mid-wait cleans up pending entries without
        // aborting the spawned pipe write.
        let cancelled = tokio::time::timeout(
            Duration::from_millis(20),
            cdp.send_batch_ok(
                vec![("Page.enable", json!({}), Some("s1"))],
                Duration::from_secs(5),
            ),
        )
        .await;
        assert!(cancelled.is_err());
        assert!(lock(&cdp.pending).is_empty());
        cdp.kill_and_wait().await;
    }

    #[test]
    fn replies_and_events_parse() {
        let Some(Incoming::Reply { id, result }) = parse(br#"{"id":7,"result":{"targetId":"t"}}"#)
        else {
            panic!()
        };
        assert_eq!((id, result.unwrap()["targetId"].as_str()), (7, Some("t")));
        let Some(Incoming::Reply { result, .. }) =
            parse(br#"{"id":8,"error":{"code":-32000,"message":"No target"}}"#)
        else {
            panic!()
        };
        assert_eq!(result.unwrap_err(), "No target");
        let Some(Incoming::Event(event)) =
            parse(br#"{"method":"Page.frameNavigated","params":{"frame":{}},"sessionId":"s1"}"#)
        else {
            panic!()
        };
        assert_eq!(event.method, "Page.frameNavigated");
        assert_eq!(event.session.as_deref(), Some("s1"));
        assert!(parse(b"not json").is_none());
    }

    /// One that is too long fails who asked for it, and nobody else.
    #[test]
    fn a_message_has_a_length() {
        let long = "x".repeat(200);
        let written = [
            r#"{"id":1,"result":{}}"#.to_owned(),
            format!(r#"{{"id":2,"result":"{long}"}}"#),
            format!(r#"{{"method":"Long","params":"{long}é","sessionId":"A1"}}"#),
            r#"{"id":3,"result":7}"#.to_owned(),
            String::new(),
            r#"{"method":"Short"}"#.to_owned(),
            format!(r#"{{"id":4,"result":"{}"}}"#, "y".repeat(60)),
        ];
        let written = written.join("\0") + "\0";
        // However it comes.
        for size in [1, 7, 90, 100, 101, 10_000] {
            let mut messages = Messages::new(100);
            let mut told = Vec::new();
            for piece in written.as_bytes().chunks(size) {
                for message in messages.take(piece) {
                    told.push(match message {
                        Incoming::Reply { id, result } => format!("{id} {}", result.is_ok()),
                        Incoming::Event(event) if event.bytes > 100 => {
                            assert_eq!(event.params, Value::Null);
                            assert_eq!(event.bytes, written.split('\0').nth(2).unwrap().len());
                            format!("{} of {:?}", event.method, event.session)
                        }
                        Incoming::Event(event) => event.method,
                    });
                }
                assert!(messages.begun.len() <= 100);
            }
            let long = r#"Long of Some("A1")"#;
            let expected = ["1 true", "2 false", long, "3 true", "Short", "4 true"];
            assert_eq!(told, expected, "{size}");
        }
    }

    /// A browser that never answers, as while the person is asked.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_does_not_run_out_of_time_while_a_question_is_up() {
        let (cdp, _events) = Cdp::launch(Path::new("sleep"), &["120".into()]).unwrap();
        let limit = Duration::from_millis(50);
        let question = cdp.questioning();
        let mut sent = Box::pin(cdp.send_within("Page.navigate", json!({}), None, limit));
        assert!(tokio::time::timeout(4 * limit, &mut sent).await.is_err());
        // One that others wait for does, whatever the question is about.
        let promptly = cdp.send_until("Page.navigate", json!({}), None, limit, false);
        promptly.await.unwrap_err();
        drop(question);
        assert_eq!(
            sent.await.unwrap_err(),
            "the browser didn't answer `Page.navigate`"
        );
        cdp.kill_and_wait().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_crash_of_the_browsers_is_not_written_out() {
        let (cdp, _events) = Cdp::launch(Path::new("sleep"), &["120".into()]).unwrap();
        let pid = cdp.child.lock().await.as_ref().unwrap().id().unwrap();
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
        let mut core = limits
            .lines()
            .find(|l| l.starts_with("Max core file size"))
            .unwrap()
            .split_whitespace()
            .skip(4);
        let (now, most) = (core.next().unwrap(), core.next().unwrap());
        if most == "0" {
            let filter = std::fs::read_to_string(format!("/proc/{pid}/coredump_filter")).unwrap();
            assert_eq!(filter.trim(), "00000000");
        } else {
            assert_eq!(now, "1", "{limits}");
        }
        cdp.kill_and_wait().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn whoever_waits_for_the_end_waits_until_it_has_gone() {
        let (cdp, mut events) = Cdp::launch(Path::new("sleep"), &["120".into()]).unwrap();
        let pid = cdp.child.lock().await.as_ref().unwrap().id().unwrap();
        // One that stops waiting ends nothing half.
        let _ = tokio::time::timeout(Duration::ZERO, cdp.kill_and_wait()).await;
        cdp.kill();
        cdp.kill_and_wait().await;
        let still = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status();
        assert!(!still.unwrap().success());
        assert!(events.recv().await.is_none());
    }
}
