// Changed for Aere Agents.
//! The native transport: length-prefixed JSON frames on the daemon's local
//! socket ([`crate::local`]), and starting the daemon when nothing is listening.

use crate::{Client, ClientEvent, Pending, disconnect, dispatch};
use anyhow::{Context as _, Result, bail};
use bytes::{BufMut, Bytes, BytesMut};
use futures::stream::SplitSink;
use futures::{SinkExt as _, StreamExt as _};
use loft_config::Paths;
use loft_protocol::{
    ClientKind, ClientMsg, ErrorBody, ErrorCode, Hello, MAX_AGENT_FRAME_LEN, MAX_FRAME_LEN,
    PROTOCOL_VERSION, Request, SecretString, ServerMsg, ShutdownReason,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::codec::{Framed, LengthDelimitedCodec};

/// Maximum queued client messages fed before flushing and re-checking
/// `reader_done` so continuous bursts never defer flush or disconnect handling.
const MAX_CLIENT_WRITE_BATCH: usize = 32;

impl Client {
    /// Connect to the daemon of `paths` as the person's own program, and
    /// perform the hello handshake. Must run inside a tokio runtime (the
    /// I/O tasks are spawned on it).
    pub async fn connect(
        paths: &Paths,
        kind: ClientKind,
        build: &str,
    ) -> Result<(Client, mpsc::UnboundedReceiver<ClientEvent>)> {
        Self::connect_with(paths, kind, build, &[]).await
    }

    /// Ends the daemon of `paths` and its agents, if it runs. (It isn't
    /// started for this.)
    pub async fn stop_daemon(
        paths: &Paths,
        kind: ClientKind,
        build: &str,
        reason: ShutdownReason,
    ) -> Result<()> {
        let Ok((client, _events)) = Self::connect(paths, kind, build).await else {
            return Ok(());
        };
        let mut stops = client.request(Request::Shutdown { reason }).await;
        // (One from before an update knows only this.)
        if reason == ShutdownReason::AppEnds
            && matches!(&stops, Err(err) if err.code == ErrorCode::Unsupported)
        {
            let reason = ShutdownReason::User;
            stops = client.request(Request::Shutdown { reason }).await;
        }
        stops.map(drop).map_err(|err| anyhow::anyhow!(err.message))
    }

    /// Connect as a program of the agent's session that `key` belongs to
    /// ([`crate::key::from_env`]).
    pub async fn connect_as_agent(
        paths: &Paths,
        key: &SecretString,
        kind: ClientKind,
        build: &str,
    ) -> Result<(Client, mpsc::UnboundedReceiver<ClientEvent>)> {
        let mut stream = reach(paths).await?;
        crate::key::send(&mut stream, key).await?;
        // The daemon takes no more than this from an agent.
        Self::handshake(stream, kind, build, &[], MAX_AGENT_FRAME_LEN).await
    }

    /// Connect advertising `capabilities` (e.g. `"browser"`).
    pub async fn connect_with(
        paths: &Paths,
        kind: ClientKind,
        build: &str,
        capabilities: &[&str],
    ) -> Result<(Client, mpsc::UnboundedReceiver<ClientEvent>)> {
        let mut stream = reach(paths).await?;
        crate::key::show_app(&mut stream, paths)
            .await
            .context("show the running aere-agentsd its key")?;
        Self::connect_over(stream, kind, build, capabilities).await
    }

    /// Connect over any byte stream that reaches the daemon and has said who
    /// is calling (a bridge to it on another computer does that itself).
    pub async fn connect_over<S>(
        stream: S,
        kind: ClientKind,
        build: &str,
        capabilities: &[&str],
    ) -> Result<(Client, mpsc::UnboundedReceiver<ClientEvent>)>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
    {
        Self::handshake(stream, kind, build, capabilities, MAX_FRAME_LEN).await
    }

    /// [`Client::connect_over`], sending no message longer than `longest`.
    async fn handshake<S>(
        stream: S,
        kind: ClientKind,
        build: &str,
        capabilities: &[&str],
        longest: usize,
    ) -> Result<(Client, mpsc::UnboundedReceiver<ClientEvent>)>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
    {
        let codec = LengthDelimitedCodec::builder()
            .max_frame_length(MAX_FRAME_LEN)
            .new_codec();
        let (mut sink, mut source): (SplitSink<_, Bytes>, _) = Framed::new(stream, codec).split();

        let hello = ClientMsg::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            client_kind: kind,
            client_build: build.to_owned(),
            capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
            process: Some(std::process::id()),
        });
        // A daemon that refuses us may be gone already: what it said first
        // tells more than that this couldn't be sent.
        let sent = sink.send(Bytes::from(serde_json::to_vec(&hello)?)).await;
        let welcome = match source.next().await {
            Some(Ok(frame)) => match serde_json::from_slice::<ServerMsg>(&frame)? {
                ServerMsg::Welcome(w) => w,
                ServerMsg::Fatal(e) => bail!("daemon refused connection: {e}"),
                other => bail!("unexpected first message: {other:?}"),
            },
            Some(Err(e)) => return Err(e.into()),
            None => bail!("daemon closed the connection during handshake"),
        };
        sent?;

        let pending: Pending = Arc::default();
        let (tx, mut out_rx) = mpsc::unbounded_channel::<ClientMsg>();
        // Dropped when the writer stops (it failed, or every handle to the
        // connection is gone): the reader then ends the connection too.
        let (writing, mut writer_done) = oneshot::channel::<()>();
        // The same the other way: nobody would hear an answer.
        let (reading, mut reader_done) = oneshot::channel::<()>();
        let writer_pending = pending.clone();
        tokio::spawn(async move {
            let _writing = writing;
            let mut buf = BytesMut::with_capacity(512);
            loop {
                let first = tokio::select! {
                    msg = out_rx.recv() => msg,
                    _ = &mut reader_done => break,
                };
                let Some(first) = first else {
                    break;
                };
                let mut pending_flush = false;
                let mut current = Some(first);
                let mut write_failed = false;
                let mut batched = 0usize;
                while let Some(msg) = current {
                    buf.clear();
                    if serde_json::to_writer(BufMut::writer(&mut buf), &msg).is_ok() {
                        if buf.len() > longest {
                            // Too large to send: that request fails, nothing else.
                            tracing::warn!(len = buf.len(), "a request is too large to send");
                            if let ClientMsg::Request { id, .. } = msg {
                                crate::fail(
                                    &writer_pending,
                                    id,
                                    ErrorBody::new(
                                        ErrorCode::BadRequest,
                                        format!(
                                            "This is too large to send ({} MB).",
                                            buf.len().div_ceil(1024 * 1024)
                                        ),
                                    ),
                                );
                            }
                        } else {
                            let frame = buf.split().freeze();
                            if let Err(err) = sink.feed(frame).await {
                                tracing::warn!(%err, "couldn't write to aere-agentsd; reconnecting");
                                write_failed = true;
                                break;
                            }
                            pending_flush = true;
                        }
                    }
                    if buf.capacity() > 64 * 1024 {
                        buf = BytesMut::with_capacity(512);
                    }
                    batched += 1;
                    if batched >= MAX_CLIENT_WRITE_BATCH {
                        break;
                    }
                    current = out_rx.try_recv().ok();
                }
                if write_failed {
                    break;
                }
                if pending_flush && let Err(err) = sink.flush().await {
                    tracing::warn!(%err, "couldn't write to aere-agentsd; reconnecting");
                    break;
                }
            }
            // From here on a request fails at once, and none that got in
            // before waits for an answer nobody will read.
            drop(out_rx);
            crate::fail_all(&writer_pending);
        });

        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let reader_pending = pending.clone();
        tokio::spawn(async move {
            let _reading = reading;
            loop {
                let frame = tokio::select! {
                    frame = source.next() => frame,
                    // Requests no longer go out: a connection that only
                    // listens would look fine while nothing worked.
                    _ = &mut writer_done => break,
                };
                let frame = match frame {
                    Some(Ok(frame)) => frame,
                    Some(Err(err)) => {
                        tracing::warn!(%err, "couldn't read from aere-agentsd; reconnecting");
                        break;
                    }
                    None => break,
                };
                match serde_json::from_slice::<ServerMsg>(&frame) {
                    Ok(msg) => {
                        if !dispatch(msg, &reader_pending, &events_tx) {
                            break;
                        }
                    }
                    Err(err) => tracing::warn!(%err, "bad daemon frame"),
                }
            }
            disconnect(&reader_pending, &events_tx);
        });

        Ok((Client::new(tx, pending, welcome), events_rx))
    }
}

/// The daemon's socket, before anything is said on it.
async fn reach(paths: &Paths) -> Result<crate::local::ClientStream> {
    let socket = paths.socket_file();
    crate::local::connect(&socket)
        .await
        .with_context(|| format!("connect {}", socket.display()))
}

/// Where the daemon binary lives: `$AERE_AGENTS_DAEMON_BIN` (or the old
/// `$AGENTLOFT_DAEMON_BIN`), else next to the
/// current executable (both ship in the same bundle / target dir).
pub fn daemon_binary() -> PathBuf {
    if let Some(p) = loft_config::env_var("DAEMON_BIN") {
        return PathBuf::from(p);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(DAEMON_FILE)))
        .unwrap_or_else(|| PathBuf::from(DAEMON_FILE))
}

/// The daemon's file name on this platform (`aere-agentsd.exe` on Windows).
const DAEMON_FILE: &str = if cfg!(windows) {
    "aere-agentsd.exe"
} else {
    "aere-agentsd"
};

/// Serialize stale-daemon restarts and cold daemon spawns per socket path so
/// restoring multiple windows at launch never spawns duplicate `aere-agentsd`
/// processes.
fn spawn_lock(socket: &Path) -> Arc<tokio::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.entry(socket.to_path_buf())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Connect, starting the daemon (detached) if nothing is listening.
pub async fn connect_or_spawn(
    paths: &Paths,
    daemon_bin: &Path,
    kind: ClientKind,
    build: &str,
    capabilities: &[&str],
) -> Result<(Client, mpsc::UnboundedReceiver<ClientEvent>)> {
    // Fast lock-free path when a current daemon is already listening.
    if let Ok(conn) = Client::connect_with(paths, kind, build, capabilities).await
        && !is_stale(conn.0.welcome(), daemon_bin)
    {
        return Ok(conn);
    }

    // Only one caller per socket restarts an outdated daemon or spawns a fresh one.
    let lock = spawn_lock(&paths.socket_file());
    let _guard = lock.lock().await;

    if let Ok(conn) = Client::connect_with(paths, kind, build, capabilities).await {
        if !is_stale(conn.0.welcome(), daemon_bin) {
            return Ok(conn);
        }
        // The daemon binary changed since it started (rebuild or app update).
        // Swap it if it's idle; with agents running, keep it for now.
        let pid = conn.0.welcome().daemon_pid;
        let asked = conn
            .0
            .request(Request::Shutdown {
                reason: ShutdownReason::Upgrade,
            })
            .await;
        if asked.is_err() {
            tracing::info!(pid, "daemon is outdated but busy; using it until idle");
            return Ok(conn);
        }
        tracing::info!(pid, "restarting outdated aere-agentsd");
        drop(conn);
        // Wait for the old process itself to exit: it holds the home's lock
        // until it has stopped its agents, and the new daemon needs it.
        // That normally takes no more than 20 s: 10 s for its agents and 10 s
        // for what else runs (`shutdown_timeout` in loftd's main).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut wait_ms = 10u64;
        while process_alive(pid) {
            if tokio::time::Instant::now() >= deadline {
                anyhow::bail!("the outdated aere-agentsd (pid {pid}) didn't exit");
            }
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            wait_ms = (wait_ms * 2).min(50);
        }
    }
    spawn_daemon(paths, daemon_bin)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut wait_ms = 5u64;
    loop {
        match Client::connect_with(paths, kind, build, capabilities).await {
            Ok(conn) => return Ok(conn),
            Err(err) if tokio::time::Instant::now() >= deadline => {
                return Err(err).context("aere-agentsd did not come up within 10s");
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                wait_ms = (wait_ms * 2).min(40);
            }
        }
    }
}

/// Whether `pid` is still running (signal 0 probes without signalling).
#[cfg(unix)]
#[allow(unsafe_code)]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: kill(2) with signal 0 only checks existence and permission.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: a handle opened here is only queried and then closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

/// The running daemon's executable differs from the one we'd start.
fn is_stale(welcome: &loft_protocol::Welcome, daemon_bin: &Path) -> bool {
    match (
        welcome.daemon_exe_mtime_ms,
        loft_protocol::file_mtime_ms(daemon_bin),
    ) {
        (Some(running), Some(on_disk)) => running != on_disk,
        // A daemon from before this check existed is outdated by definition.
        (None, Some(_)) => true,
        // No binary to compare against (e.g. tests): keep it.
        (_, None) => false,
    }
}

fn spawn_daemon(paths: &Paths, daemon_bin: &Path) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(daemon_bin);
    cmd.arg("--home")
        .arg(&paths.home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::local::detach(&mut cmd);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("start {}", daemon_bin.display()))?;
    tracing::info!(pid = child.id(), "started aere-agentsd");
    // Reap it if it exits while we're alive (no zombie).
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
