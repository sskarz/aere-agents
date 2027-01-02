// Changed for Aere Agents.
//! One client connection: handshake, requests, subscriptions.
//!
//! The same loop serves both transports: the Unix socket (length-prefixed
//! frames) and the web listener's WebSocket (one frame per message, a remote
//! session held to `loft_core::RemotePolicy`). On the socket the first
//! message is a key that says who is calling (`docs/who-may.md`): the
//! person's own program, which may do everything, or a thread's agent, held
//! to `Core::handle_agent`. Without a good one nothing else is read.

use crate::apps::{App, Apps};
use crate::inbox::{self, Inbox};
use crate::outbox::{Outbox, PIECE, Queue, Stalled, WRITE_TIMEOUT};
use bytes::Bytes;
use futures::{FutureExt as _, Stream, StreamExt as _};
use loft_client::key::MAX_KEY_FRAME_LEN;
use loft_client::local::ServerStream;
use loft_core::{AgentPass, BusMsg, Core, RemotePolicy};
use loft_protocol::{
    ClientKind, ClientMsg, ErrorBody, ErrorCode, MAX_AGENT_FRAME_LEN, MAX_FRAME_LEN, PRESENCE,
    PROTOCOL_VERSION, PageButton, PageInput, PageMouse, RemoteAccess, Request, Response,
    SecretString, ServerMsg, Snapshot, Topic, Welcome,
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, watch};

/// What every connection needs from the daemon.
#[derive(Clone)]
pub(crate) struct Hub {
    pub core: Arc<Core>,
    pub shutdown: watch::Sender<bool>,
    /// Web access, for the local clients that manage it.
    pub web: Option<Arc<crate::web::Web>>,
    /// Where other machines come in, likewise.
    pub door: crate::door::Doorway,
    pub apps: Apps,
}

/// Who is on the other end.
#[derive(Debug, Clone)]
pub(crate) enum Peer {
    /// The socket, with the app's key: the person who owns the data home.
    App,
    /// The socket, with an agent's key: that agent, while its session lasts.
    Agent(AgentPass),
    /// A browser signed in to web access.
    Remote {
        session: String,
        policy: RemotePolicy,
    },
}

/// How long somebody has to say who they are.
pub(crate) const KEY_TIME: Duration = Duration::from_secs(10);

/// Requests one remote session may have running at once.
const MAX_REMOTE_IN_FLIGHT: usize = 64;
/// Subscriptions one remote session may hold.
const MAX_REMOTE_SUBSCRIPTIONS: usize = 256;

/// Serve a local client on the daemon's socket (`loft_client::local`).
/// `app_key` is what the person's own programs show.
pub(crate) async fn serve_local(stream: ServerStream, hub: Hub, app_key: Arc<SecretString>) {
    let mut stream = Stalled::new(stream, WRITE_TIMEOUT).hanging_up(loft_client::local::hang_up);
    let first = inbox::message(&mut stream, MAX_KEY_FRAME_LEN);
    let peer = match tokio::time::timeout(KEY_TIME, first).await {
        Ok(Ok(first)) => who(&first, &app_key, &hub.core),
        _ => None,
    };
    let Some(peer) = peer else {
        tracing::warn!("refused a program that didn't say who it is, or not truly");
        refuse(stream, "this program didn't show a key that is good now").await;
        return;
    };
    let agent = match &peer {
        Peer::Agent(agent) => Some(agent.clone()),
        _ => None,
    };
    let _connection = match agent.as_ref().map(AgentPass::connection) {
        Some(None) => {
            tracing::warn!("refused an agent's connection: it has too many");
            refuse(stream, "too many connections with this key").await;
            return;
        }
        connection => connection,
    };
    // What the app says next tells whether it is the app that talks here.
    let mut next = None;
    if agent.is_none() {
        let Ok(said) = inbox::message(&mut stream, MAX_FRAME_LEN).await else {
            return;
        };
        if let Ok(ClientMsg::Attach) = serde_json::from_slice(&said) {
            let door = crate::door::of(&hub).await.ok();
            crate::attach::serve(stream, door.as_deref()).await;
            return;
        }
        next = Some(Bytes::from(said));
    }
    let (hears, mut says) = tokio::io::split(stream);
    let core_on_exit = hub.core.clone();
    let mut inbox = match &agent {
        Some(agent) => Inbox::of_an_agent(hears, agent.unheard()),
        None => Inbox::of_the_app(hears),
    };
    let serve = async {
        // The same of an agent: whether it is one of its project's tools, or
        // an `ssh`.
        if let Some(agent) = &agent {
            let Ok(said) = inbox.next().await else {
                return;
            };
            match serde_json::from_slice(&said) {
                Ok(ClientMsg::Tool { id }) => {
                    return crate::tool::serve(inbox, &mut says, hub.core, agent, id).await;
                }
                Ok(ClientMsg::Machine { id, command }) => {
                    let core = hub.core;
                    return crate::machine::serve(inbox, &mut says, core, agent, id, command).await;
                }
                _ => {}
            }
            next = Some(said);
        }
        // A read error (a message too long, a reset) ends the connection.
        let frames = futures::stream::unfold(inbox, |mut inbox| async {
            let frame = inbox.next().await.ok()?;
            Some((frame, inbox))
        });
        let frames = futures::stream::iter(next).chain(frames);
        let frames = pin!(frames);
        if let Some(agent) = agent.as_ref() {
            let (out_tx, waiting) = outbox_of(Some(agent));
            let mut write = pin!(write_all(waiting, says));
            tokio::select! {
                () = run(frames, out_tx, hub, peer) => write.await,
                () = &mut write => {}
            }
        } else {
            let (local_out, local_waiting) = LocalOutbox::new(MAX_FRAME_LEN);
            let (door_out, door_waiting) = outbox_of(None);
            let mut write = pin!(write_all_local(local_waiting, door_waiting, says));
            tokio::select! {
                () = run_conn(frames, ConnOut::Local(local_out), door_out, hub, peer) => write.await,
                // Nothing more reaches the client: end the connection rather
                // than keep it half alive (requests heard, never answered).
                // Dropping the handler drops its subscriptions and the socket,
                // and the client reconnects and catches up from fresh snapshots.
                () = &mut write => {}
            }
        }
    };
    tokio::select! {
        () = serve => {}
        // Its session is over: nothing that is left of it is heard or told.
        () = async {
            match &agent {
                Some(agent) => agent.over().await,
                None => std::future::pending().await,
            }
        } => {}
    }
    if agent.is_none() && !core_on_exit.is_busy() {
        core_on_exit.shrink_store_memory();
    }
    tracing::debug!("client disconnected");
}

/// Where a program's messages wait. An agent's connections share their room.
fn outbox_of(agent: Option<&AgentPass>) -> (Outbox, Queue) {
    match agent {
        Some(agent) => Outbox::sharing(agent.unread(), MAX_AGENT_FRAME_LEN),
        None => Outbox::new(MAX_FRAME_LEN),
    }
}

/// Backpressure constants matching `crate::outbox`.
const LOCAL_ROOM: usize = loft_core::MAX_UNREAD;
const LOCAL_OVERHEAD: usize = 256;
/// Maximum pre-framed local messages drained per batch before flushing and
/// yielding back to `select!` so the `door` queue can never be starved.
const MAX_LOCAL_DRAIN_BATCH: usize = 32;

/// One already-framed (`[u32 be len][JSON]`) message waiting to be written on
/// a local socket, holding its backpressure permit until written.
struct LocalWaiting {
    framed: Vec<u8>,
    _room: OwnedSemaphorePermit,
}

/// Pre-framed local-socket outbox: avoids `.concat()` copies and lets
/// `Topic::Thread` snapshots pass raw SQLite JSON frames straight to the socket.
#[derive(Clone)]
struct LocalOutbox {
    queue: mpsc::UnboundedSender<Option<LocalWaiting>>,
    room: Arc<Semaphore>,
    longest: usize,
}

struct LocalQueue(mpsc::UnboundedReceiver<Option<LocalWaiting>>);

/// The local client connection has closed or cannot accept more frames.
#[derive(Debug)]
struct LocalGone;

impl LocalOutbox {
    fn new(longest: usize) -> (Self, LocalQueue) {
        let (queue, waiting) = mpsc::unbounded_channel();
        let outbox = Self {
            queue,
            room: Arc::new(Semaphore::new(LOCAL_ROOM)),
            longest,
        };
        (outbox, LocalQueue(waiting))
    }

    async fn send(&self, msg: ServerMsg) -> Result<(), LocalGone> {
        let framed = match encode_framed(&msg, self.longest) {
            EncodedFrame::Ready(bytes) => bytes,
            EncodedFrame::Skip => return Ok(()),
            EncodedFrame::TooBig => {
                let _ = self.queue.send(None);
                return Err(LocalGone);
            }
        };
        drop(msg);
        self.send_framed(framed).await
    }

    fn close_too_big(&self) {
        tracing::error!("thread snapshot exceeds MAX_FRAME_LEN; closing the connection");
        let _ = self.queue.send(None);
    }

    async fn send_framed(&self, framed: Vec<u8>) -> Result<(), LocalGone> {
        if framed.len().saturating_sub(4) > self.longest {
            tracing::error!(
                len = framed.len().saturating_sub(4),
                "a framed message is too large to send; closing the connection"
            );
            let _ = self.queue.send(None);
            return Err(LocalGone);
        }
        let places = (framed.len() + LOCAL_OVERHEAD).min(LOCAL_ROOM) as u32;
        let room = tokio::select! {
            biased;
            room = self.room.clone().acquire_many_owned(places) => room.map_err(|_| LocalGone)?,
            () = self.queue.closed() => return Err(LocalGone),
        };
        self.queue
            .send(Some(LocalWaiting {
                framed,
                _room: room,
            }))
            .map_err(|_| LocalGone)
    }
}

enum EncodedFrame {
    Ready(Vec<u8>),
    Skip,
    TooBig,
}

/// Serialize `msg` directly into a length-prefixed (`[u32 be len][JSON]`) buffer
/// in a single allocation.
fn encode_framed(msg: &ServerMsg, limit: usize) -> EncodedFrame {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(&[0u8; 4]);
    if let Err(err) = serde_json::to_writer(&mut buf, msg) {
        tracing::error!(%err, "a message for a client doesn't serialize");
        return EncodedFrame::Skip;
    }
    let len = buf.len() - 4;
    if len <= limit {
        let Ok(wire_len) = u32::try_from(len) else {
            return EncodedFrame::TooBig;
        };
        buf[..4].copy_from_slice(&wire_len.to_be_bytes());
        return EncodedFrame::Ready(buf);
    }
    match msg {
        ServerMsg::Response { id, .. } => {
            tracing::error!(len, "an answer is too large to send; it fails instead");
            let failed = ServerMsg::Response {
                id: *id,
                result: Err(ErrorBody::new(
                    ErrorCode::Internal,
                    format!(
                        "The answer is too large to send ({} MB).",
                        len.div_ceil(1024 * 1024)
                    ),
                )),
            };
            let mut err_buf = Vec::with_capacity(128);
            err_buf.extend_from_slice(&[0u8; 4]);
            if serde_json::to_writer(&mut err_buf, &failed).is_err() {
                return EncodedFrame::Skip;
            }
            let Ok(err_len) = u32::try_from(err_buf.len() - 4) else {
                return EncodedFrame::Skip;
            };
            err_buf[..4].copy_from_slice(&err_len.to_be_bytes());
            EncodedFrame::Ready(err_buf)
        }
        _ => {
            tracing::error!(
                len,
                "a message is too large to send; closing the connection"
            );
            EncodedFrame::TooBig
        }
    }
}

/// Outgoing message sink for `run_conn`: pre-framed for local app sockets,
/// shared [`Outbox`] for web and agent connections.
#[derive(Clone)]
enum ConnOut {
    Local(LocalOutbox),
    Shared(Outbox),
}

impl ConnOut {
    async fn send(&self, msg: ServerMsg) -> Result<(), LocalGone> {
        match self {
            Self::Local(local) => local.send(msg).await,
            Self::Shared(shared) => shared.send(msg).await.map_err(|_| LocalGone),
        }
    }

    async fn answer(&self, id: u64, result: Result<Response, ErrorBody>) -> Result<(), LocalGone> {
        match self {
            Self::Local(local) => local.send(ServerMsg::Response { id, result }).await,
            Self::Shared(shared) => shared.answer(id, result).await.map_err(|_| LocalGone),
        }
    }
}

/// Write pre-framed local messages (and any door subscription frames) until
/// both queues close or writing fails.
async fn write_all_local(mut local: LocalQueue, mut door: Queue, mut to: impl AsyncWrite + Unpin) {
    let (mut local_open, mut door_open) = (true, true);
    while local_open || door_open {
        tokio::select! {
            msg = local.0.recv(), if local_open => match msg {
                Some(Some(msg)) => {
                    if let Err(err) = to.write_all(&msg.framed).await {
                        tracing::warn!(%err, "couldn't write to a client; closing its connection");
                        return;
                    }
                    for _ in 1..MAX_LOCAL_DRAIN_BATCH {
                        match local.0.try_recv() {
                            Ok(Some(next)) => {
                                if let Err(err) = to.write_all(&next.framed).await {
                                    tracing::warn!(%err, "couldn't write to a client; closing its connection");
                                    return;
                                }
                            }
                            Ok(None) => {
                                let _ = to.flush().await;
                                return;
                            }
                            Err(mpsc::error::TryRecvError::Empty) => break,
                            Err(mpsc::error::TryRecvError::Disconnected) => {
                                local_open = false;
                                break;
                            }
                        }
                    }
                    if let Err(err) = to.flush().await {
                        tracing::warn!(%err, "couldn't flush to a client; closing its connection");
                        return;
                    }
                    // Guarantee `door` gets a turn after each local batch so
                    // continuous local traffic can never starve door frames.
                    if door_open {
                        match door.next().now_or_never() {
                            Some(Some(door_msg)) => {
                                if let Err(err) = write_message(&door_msg.bytes, &mut to).await {
                                    tracing::warn!(%err, "couldn't write to a client; closing its connection");
                                    return;
                                }
                            }
                            Some(None) => door_open = false,
                            None => {}
                        }
                    }
                }
                Some(None) => return,
                None => local_open = false,
            },
            msg = door.next(), if door_open => match msg {
                Some(msg) => {
                    if let Err(err) = write_message(&msg.bytes, &mut to).await {
                        tracing::warn!(%err, "couldn't write to a client; closing its connection");
                        return;
                    }
                }
                None => door_open = false,
            },
        }
    }
}

/// Write what waits until there is no more, or it can't be written.
async fn write_all(mut waiting: Queue, mut to: impl AsyncWrite + Unpin) {
    while let Some(msg) = waiting.next().await {
        // `msg` keeps its place in the queue until this is written.
        if let Err(err) = write_message(&msg.bytes, &mut to).await {
            tracing::warn!(%err, "couldn't write to a client; closing its connection");
            return;
        }
    }
}

/// A length of four bytes, then `message`.
pub(crate) async fn write_message(
    message: &[u8],
    to: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let length = u32::try_from(message.len()).map_err(io::Error::other)?;
    let length = length.to_be_bytes();
    if message.len() < PIECE {
        // Most are short: one write, not two.
        let mut framed = Vec::with_capacity(4 + message.len());
        framed.extend_from_slice(&length);
        framed.extend_from_slice(message);
        to.write_all(&framed).await?;
    } else {
        to.write_all(&length).await?;
        to.write_all(message).await?;
    }
    to.flush().await
}

/// Whose key this first message shows. Nothing of it is logged.
fn who(frame: &[u8], app_key: &SecretString, core: &Core) -> Option<Peer> {
    let Ok(ClientMsg::Key { key }) = serde_json::from_slice(frame) else {
        return None;
    };
    if crate::web::auth::secrets_match(key.expose(), app_key.expose()) {
        return Some(Peer::App);
    }
    core.agent_with_key(key.expose()).map(Peer::Agent)
}

/// Say `why` not and hang up.
async fn refuse(mut stream: Stalled<ServerStream>, why: &str) {
    let no = ServerMsg::Fatal(ErrorBody::new(ErrorCode::Forbidden, why));
    let Ok(no) = serde_json::to_vec(&no) else {
        return;
    };
    let _ = tokio::time::timeout(KEY_TIME, async {
        write_message(&no, &mut stream).await?;
        // Until it hangs up: on Windows what it hasn't read yet goes with
        // our end of the pipe.
        tokio::io::copy(&mut stream, &mut tokio::io::sink()).await
    })
    .await;
}

/// What a request frame asks for, without decoding the rest: for the audit
/// log, and to answer one that can't be decoded.
#[derive(serde::Deserialize)]
struct Asked<'a> {
    id: Option<u64>,
    #[serde(borrow)]
    body: Option<AskedBody<'a>>,
}

#[derive(serde::Deserialize)]
struct AskedBody<'a> {
    #[serde(borrow)]
    op: Option<Cow<'a, str>>,
}

impl Asked<'_> {
    fn op(self) -> Option<String> {
        Some(self.body?.op?.chars().take(100).collect())
    }
}

fn peek_op(frame: &[u8]) -> Option<String> {
    serde_json::from_slice::<Asked<'_>>(frame).ok()?.op()
}

/// Requests too frequent or too plain to be worth a log line each.
fn quiet_op(op: &str) -> bool {
    matches!(
        op,
        "ping"
            | "set_draft"
            | "mark_seen"
            | "find_files"
            | "list_dir"
            | "read_file"
            | "read_path"
            | "get_diff"
            | "get_settings"
            | "list_models"
            | "list_commands"
            | "list_branches"
            | "probe_harness"
            | "search_threads"
            | "git_hub_login"
            | "agent_info"
            // Every few seconds from each open tab, and once per key press,
            // pointer move or window resize: opening the terminal or the
            // page they go to is what gets the line.
            | "ui_files"
            | "terminal_input"
            | "terminal_resize"
            | "page_input"
            | "page_resize"
    )
}

/// Undoes a connection's registrations however its task ends.
struct Registered {
    id: u64,
    apps: Apps,
    subs: HashMap<u64, tokio::task::AbortHandle>,
    /// For subscriptions to a page: the last picture its viewer has shown.
    page_acks: HashMap<u64, watch::Sender<u64>>,
}

impl Drop for Registered {
    fn drop(&mut self) {
        for (_, task) in self.subs.drain() {
            task.abort();
        }
        self.apps.goes(self.id);
    }
}

/// Run one connection: `frames` are the client's messages (ending when it
/// goes away), `out_tx` takes ours. Returns when the client is gone.
pub(crate) async fn run<S>(frames: S, out_tx: Outbox, hub: Hub, peer: Peer)
where
    S: Stream<Item = Bytes> + Unpin,
{
    run_conn(frames, ConnOut::Shared(out_tx.clone()), out_tx, hub, peer).await;
}

async fn run_conn<S>(mut frames: S, out_tx: ConnOut, door_out: Outbox, hub: Hub, peer: Peer)
where
    S: Stream<Item = Bytes> + Unpin,
{
    let core = hub.core.clone();
    let is_app = matches!(peer, Peer::App);
    let (remote, agent) = match peer {
        Peer::App => (None, None),
        Peer::Agent(agent) => (None, Some(agent)),
        Peer::Remote { session, policy } => (Some((session, policy)), None),
    };

    // Handshake.
    let hello = match frames.next().await {
        Some(frame) => serde_json::from_slice::<ClientMsg>(&frame).ok(),
        None => None,
    };
    // An app on this computer whose pages may play sound here; never a
    // browser session, whatever it says.
    let plays_sound: bool;
    let tells_presence: bool;
    let has_window: bool;
    let app: Option<App>;
    match hello {
        Some(ClientMsg::Hello(h))
            if h.protocol_version == PROTOCOL_VERSION
                || h.protocol_version + 1 == PROTOCOL_VERSION =>
        {
            plays_sound = remote.is_none()
                && agent.is_none()
                && h.capabilities.iter().any(|c| c == loft_protocol::SOUND);
            tells_presence = h.capabilities.iter().any(|c| c == PRESENCE);
            has_window = !(h.capabilities.iter()).any(|c| c == loft_protocol::NO_WINDOW);
            let is_app =
                is_app && matches!(h.client_kind, ClientKind::LocalUi | ClientKind::RemoteUi);
            app = is_app.then_some((h.client_kind, h.process));
            tracing::debug!(kind = ?h.client_kind, build = %h.client_build, remote = remote.is_some(), "client connected");
            let _ = out_tx
                .send(ServerMsg::Welcome(Welcome {
                    protocol_version: PROTOCOL_VERSION,
                    daemon_build: crate::BUILD.into(),
                    daemon_pid: std::process::id(),
                    daemon_exe_mtime_ms: *crate::EXE_MTIME,
                    remote: remote.as_ref().map(|(_, policy)| RemoteAccess {
                        terminal: policy.allow_terminal,
                        browser: policy.allow_browser,
                    }),
                }))
                .await;
        }
        Some(ClientMsg::Hello(h)) => {
            let _ = out_tx
                .send(ServerMsg::Fatal(ErrorBody::new(
                    ErrorCode::IncompatibleVersion,
                    format!(
                        "client protocol {} is not supported (daemon speaks {PROTOCOL_VERSION})",
                        h.protocol_version
                    ),
                )))
                .await;
            return;
        }
        _ => {
            let _ = out_tx
                .send(ServerMsg::Fatal(ErrorBody::new(
                    ErrorCode::BadRequest,
                    "expected hello",
                )))
                .await;
            return;
        }
    }

    // While they have one of theirs in front of them the person isn't away.
    let mut here = (agent.is_none() && !tells_presence).then(|| core.app_here());

    static NEXT_CONN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let conn_id = NEXT_CONN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(app) = app {
        hub.apps.comes(conn_id, app);
    }
    let mut registered = Registered {
        id: conn_id,
        apps: hub.apps.clone(),
        subs: HashMap::new(),
        page_acks: HashMap::new(),
    };
    let in_flight = Arc::new(Semaphore::new(MAX_REMOTE_IN_FLIGHT));

    while let Some(frame) = frames.next().await {
        let msg = match serde_json::from_slice::<ClientMsg>(&frame) {
            Ok(m) => m,
            Err(err) => {
                // Without its words: they may be anything the client sent.
                let (what, column) = (err.classify(), err.column());
                tracing::warn!(?what, column, "bad client frame");
                // An app of another version, asking for what isn't known here yet or any more:
                // answer instead of leaving the request hanging.
                if let Ok(asked) = serde_json::from_slice::<Asked<'_>>(&frame)
                    && let Some(id) = asked.id
                {
                    let op = asked.op().unwrap_or_else(|| "?".into());
                    let _ = out_tx.send(ServerMsg::Response {
                        id,
                        result: Err(ErrorBody::new(
                            ErrorCode::Unsupported,
                            format!(
                                "aere-agentsd {} doesn't know `{op}`: it and the app are of different versions. Quit Aere Agents with no agents running, and open it again.",
                                crate::BUILD
                            ),
                        )),
                    }).await;
                }
                continue;
            }
        };
        match msg {
            ClientMsg::Key { .. }
            | ClientMsg::Attach
            | ClientMsg::Tool { .. }
            | ClientMsg::Machine { .. }
            | ClientMsg::Hello(_) => {}
            ClientMsg::Request { id, body } => {
                if let Some(agent) = &agent {
                    let Some(permit) = agent.slot() else {
                        too_many(id, &out_tx).await;
                        continue;
                    };
                    let (core, out, agent) = (core.clone(), out_tx.clone(), agent.clone());
                    let op = peek_op(&frame);
                    tokio::spawn(async move {
                        // Its place is taken until what it asks for is done.
                        let _frame = frame;
                        let result = core.handle_agent(body, &agent).await;
                        if let Err(err) = &result
                            && err.code == ErrorCode::Forbidden
                        {
                            tracing::info!(thread = %agent.thread(), op, "refused an agent's request");
                        }
                        let _ = out.answer(id, result).await;
                        drop(permit);
                    });
                    continue;
                }
                // Whoever clicks in a page is who that page answers. A
                // pointer only passing over it counts from the app here (the
                // person is at this computer: let it be heard) but not from
                // elsewhere: the same mouse crossing a web client's window
                // on its way back to the app would mute the app's tab
                // (`pages/sound.rs`).
                if let Request::PageInput { id, input } = &body {
                    let hover = matches!(
                        input,
                        PageInput::Mouse {
                            action: PageMouse::Move,
                            button: PageButton::None,
                            ..
                        }
                    );
                    if plays_sound || !hover {
                        core.page_touched(id, conn_id, plays_sound);
                    }
                }
                if let Some((session, policy)) = &remote {
                    // What remote sessions asked for, by name only.
                    if let Some(op) = peek_op(&frame)
                        && !quiet_op(&op)
                    {
                        tracing::info!(target: "aere_agents::web::audit", session = %session, op = %op, "remote request");
                    }
                    if let Some(result) = core.handle_inline_remote(&body, policy) {
                        let _ = out_tx.send(ServerMsg::Response { id, result }).await;
                        continue;
                    }
                    let Ok(permit) = in_flight.clone().try_acquire_owned() else {
                        too_many(id, &out_tx).await;
                        continue;
                    };
                    let (core, out, policy) = (core.clone(), out_tx.clone(), *policy);
                    tokio::spawn(async move {
                        let result = core.handle_remote(body, &policy).await;
                        let _ = out.send(ServerMsg::Response { id, result }).await;
                        drop(permit);
                    });
                    continue;
                }
                if let Some(result) = core.handle_inline(&body) {
                    let _ = out_tx.send(ServerMsg::Response { id, result }).await;
                    continue;
                }
                // Typed in a terminal of another machine's: in this order.
                if let Request::TerminalThere { view, act } = body {
                    let result = match crate::door::of(&hub).await {
                        Ok(door) => Ok(door.use_terminal(view, act).await),
                        Err(error) => Err(error),
                    };
                    let result = result.and_then(|is_there| {
                        let gone =
                            || ErrorBody::new(ErrorCode::NotFound, "It isn\u{2019}t there now.");
                        is_there.then_some(Response::Ok).ok_or_else(gone)
                    });
                    let _ = out_tx.send(ServerMsg::Response { id, result }).await;
                    continue;
                }
                let hub = hub.clone();
                let out = out_tx.clone();
                tokio::spawn(async move {
                    let result = handle_app(&hub, body, app).await;
                    let _ = out.send(ServerMsg::Response { id, result }).await;
                });
            }
            // An agent asks and is answered; it doesn't look on.
            ClientMsg::Subscribe { .. } if agent.is_some() => {
                let _ = out_tx
                    .send(ServerMsg::Fatal(ErrorBody::new(
                        ErrorCode::Forbidden,
                        "an agent can't follow what happens in the app",
                    )))
                    .await;
                return;
            }
            ClientMsg::Subscribe { sub_id, topic } => {
                if let Some((_, policy)) = &remote {
                    let allowed = core.check_remote_topic(&topic, policy).and_then(|()| {
                        if registered.subs.len() >= MAX_REMOTE_SUBSCRIPTIONS
                            && !registered.subs.contains_key(&sub_id)
                        {
                            Err(ErrorBody::new(
                                ErrorCode::Conflict,
                                "too many subscriptions",
                            ))
                        } else {
                            Ok(())
                        }
                    });
                    if let Err(err) = allowed {
                        let _ = out_tx.send(ServerMsg::Fatal(err)).await;
                        continue;
                    }
                }
                if let Some(old) = registered.subs.remove(&sub_id) {
                    old.abort();
                }
                registered.page_acks.remove(&sub_id);
                let task = match topic {
                    Topic::Page(page) => {
                        let (acked, acks) = watch::channel(0);
                        registered.page_acks.insert(sub_id, acked);
                        tokio::spawn(forward_page(
                            core.clone(),
                            (conn_id, plays_sound),
                            sub_id,
                            page,
                            out_tx.clone(),
                            acks,
                        ))
                    }
                    Topic::Device(device) => {
                        let (acked, acks) = watch::channel(0);
                        registered.page_acks.insert(sub_id, acked);
                        tokio::spawn(forward_device(
                            core.clone(),
                            sub_id,
                            device,
                            out_tx.clone(),
                            acks,
                        ))
                    }
                    Topic::Devices => {
                        tokio::spawn(forward_devices(core.clone(), sub_id, out_tx.clone()))
                    }
                    topic @ (Topic::Door | Topic::DoorPage) => {
                        let is_page = topic == Topic::DoorPage;
                        let door = hub.door.clone();
                        tokio::spawn(crate::door::forward(
                            core.clone(),
                            door,
                            is_page,
                            sub_id,
                            door_out.clone(),
                        ))
                    }
                    Topic::DoorAsks => {
                        let door = hub.door.clone();
                        tokio::spawn(crate::door::forward_asks(door, sub_id, door_out.clone()))
                    }
                    // (Only the app on this computer: anybody else is
                    // told by the core that there is no such thing.)
                    Topic::Machines if remote.is_none() => {
                        let door = hub.door.clone();
                        tokio::spawn(crate::door::forward_machines(
                            door,
                            sub_id,
                            door_out.clone(),
                        ))
                    }
                    // It is there before anything is typed in it.
                    Topic::TerminalThere(look) if remote.is_none() => {
                        let there = crate::door::terminal_there(&hub.door, look).await;
                        let out = door_out.clone();
                        tokio::spawn(crate::door::forward_terminal(there, sub_id, out))
                    }
                    Topic::Thread(id) if remote.is_none() && id.is_there().is_some() => {
                        let door = hub.door.clone();
                        tokio::spawn(crate::door::forward_chat(
                            door,
                            id,
                            sub_id,
                            door_out.clone(),
                        ))
                    }
                    Topic::AgentSetup => {
                        tokio::spawn(forward_agents(core.clone(), sub_id, out_tx.clone()))
                    }
                    topic => {
                        // A browser session that may not use the browser isn't
                        // told about pages.
                        let pages = remote.as_ref().is_none_or(|(_, p)| p.allow_browser);
                        let out = out_tx.clone();
                        tokio::spawn(forward(core.clone(), sub_id, topic, out, pages, has_window))
                    }
                };
                registered.subs.insert(sub_id, task.abort_handle());
            }
            ClientMsg::Unsubscribe { sub_id } => {
                registered.page_acks.remove(&sub_id);
                if let Some(task) = registered.subs.remove(&sub_id) {
                    task.abort();
                }
            }
            ClientMsg::InFront { is } => {
                if agent.is_none() && is != here.is_some() {
                    here = is.then(|| core.app_here());
                }
            }
            ClientMsg::PageFrameAck { sub_id, seq } => {
                if let Some(acked) = registered.page_acks.get(&sub_id) {
                    acked.send_if_modified(|last| {
                        let newer = seq > *last;
                        *last = (*last).max(seq);
                        newer
                    });
                }
            }
        }
    }
}

/// Answer that there is no place for one more request.
async fn too_many(id: u64, out: &ConnOut) {
    let _ = out
        .send(ServerMsg::Response {
            id,
            result: Err(ErrorBody::new(
                ErrorCode::Conflict,
                "too many requests at once",
            )),
        })
        .await;
}

/// The app's own request: the daemon's own (shutdown, web access), else
/// the core's.
async fn handle_app(hub: &Hub, body: Request, app: Option<App>) -> Result<Response, ErrorBody> {
    let web = || {
        hub.web
            .clone()
            .ok_or_else(|| ErrorBody::new(ErrorCode::Unsupported, "web access isn't available"))
    };
    match body {
        Request::Shutdown { reason } => {
            // An upgrade waits for running turns, and until nothing can be
            // taken back any more; a user quit doesn't.
            if reason == loft_protocol::ShutdownReason::Upgrade {
                let is_free = || match hub.core.is_busy() {
                    true => Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "agents are running; the update applies once they're done",
                    )),
                    false => Ok(()),
                };
                is_free()?;
                hub.core.wait_for_undo().await;
                is_free()?;
            }
            if reason == loft_protocol::ShutdownReason::AppEnds && !hub.apps.ends(app) {
                let hub = hub.clone();
                tokio::spawn(async move {
                    if hub.apps.all_gone(&hub.core).await {
                        tracing::info!("the last app is gone, after this computer's ended");
                        let _ = hub.shutdown.send(true);
                    }
                });
                return Err(ErrorBody::new(
                    ErrorCode::Conflict,
                    "another app is open on this daemon",
                ));
            }
            tracing::info!(?reason, "shutdown requested by client");
            let _ = hub.shutdown.send(true);
            Ok(Response::Ok)
        }
        Request::WebStatus => Ok(Response::WebStatus {
            status: web()?.status(),
        }),
        Request::WebRotateToken => {
            let web = web()?;
            web.rotate_token()
                .map_err(|e| ErrorBody::new(ErrorCode::Internal, format!("{e:#}")))?;
            Ok(Response::WebStatus {
                status: web.status(),
            })
        }
        Request::WebRevokeSession { id } => {
            let web = web()?;
            web.revoke_session(&id);
            Ok(Response::WebStatus {
                status: web.status(),
            })
        }
        Request::WebRevokeAllSessions => {
            let web = web()?;
            web.revoke_all_sessions();
            Ok(Response::WebStatus {
                status: web.status(),
            })
        }
        Request::DoorShare { on } => {
            let shared = crate::door::of(hub).await?.share(on).await;
            shared.map(|()| Response::Ok).map_err(crate::door::unsaved)
        }
        Request::DoorAnswer { allow, code } => card_result(
            crate::door::of(hub)
                .await?
                .answer(allow, code)
                .await
                .map_err(crate::door::unsaved)?,
            "It isn\u{2019}t asking any more.",
        ),
        Request::DoorRemove { id } => {
            let removed = crate::door::of(hub).await?.remove(id).await;
            removed.map(|()| Response::Ok).map_err(crate::door::unsaved)
        }
        Request::DoorGrant { id, terminal } => card_result(
            crate::door::of(hub)
                .await?
                .grant(id, terminal)
                .await
                .map_err(crate::door::unsaved)?,
            "It isn\u{2019}t connected any more.",
        ),
        Request::DoorWish { id, terminal } => card_result(
            crate::door::of(hub)
                .await?
                .answer_wish(id, terminal)
                .await
                .map_err(crate::door::unsaved)?,
            "It isn\u{2019}t asking any more.",
        ),
        Request::DoorScreenGrant { id, screen } => {
            let screen = match screen {
                loft_protocol::DoorScreenGrant::Off => aere_wire::ScreenGrant::Off,
                loft_protocol::DoorScreenGrant::Look => aere_wire::ScreenGrant::Look,
                loft_protocol::DoorScreenGrant::Control => aere_wire::ScreenGrant::Control,
            };
            card_result(
                crate::door::of(hub)
                    .await?
                    .grant_screen(id, screen)
                    .await
                    .map_err(crate::door::unsaved)?,
                "It isn\u{2019}t connected any more.",
            )
        }
        Request::DoorScreenWish { id, screen } => {
            let screen = screen.map(|screen| match screen {
                loft_protocol::DoorScreenGrant::Off => aere_wire::ScreenGrant::Off,
                loft_protocol::DoorScreenGrant::Look => aere_wire::ScreenGrant::Look,
                loft_protocol::DoorScreenGrant::Control => aere_wire::ScreenGrant::Control,
            });
            card_result(
                crate::door::of(hub)
                    .await?
                    .answer_screen_wish(id, screen)
                    .await
                    .map_err(crate::door::unsaved)?,
                "It isn\u{2019}t asking any more.",
            )
        }
        Request::DoorStopScreen { id } => {
            crate::door::of(hub).await?.stop_screen(id).await;
            Ok(Response::Ok)
        }
        Request::DoorConnect { to } => {
            if crate::door::of(hub).await?.connect(to).await {
                Ok(Response::Ok)
            } else {
                Err(ErrorBody::new(
                    ErrorCode::NotFound,
                    "That computer can\u{2019}t be found any more.",
                ))
            }
        }
        Request::DoorConnectSsh { address } => {
            if crate::door::of(hub).await?.connect_ssh(&address).await {
                Ok(Response::Ok)
            } else {
                Err(ErrorBody::new(
                    ErrorCode::BadRequest,
                    "That isn\u{2019}t an address. Type what comes after \u{201C}ssh\u{201D} in a terminal.",
                ))
            }
        }
        Request::DoorConfirm { allow, code } => {
            match crate::door::of(hub).await?.confirm(allow, code).await {
                aere_door::CardResult::Gone => Ok(Response::Ok),
                other => card_result(other, ""),
            }
        }
        Request::Machine { machine, act } => {
            match crate::door::of(hub).await?.act(machine, act).await {
                Ok(aere_door::Came::Done) => Ok(Response::Ok),
                Ok(aere_door::Came::Folders(folders)) => Ok(Response::MachineFolders { folders }),
                Ok(aere_door::Came::Page { url, label }) => Ok(Response::Json {
                    value: serde_json::json!({ "url": url, "label": label }),
                }),
                // For the person, in plain words.
                Err(why) => Err(ErrorBody::new(ErrorCode::Unsupported, why)),
            }
        }
        // The listener follows the config; answer once it has caught up, so
        // a status asked right after is true.
        Request::ReloadConfig => {
            let result = hub.core.handle(Request::ReloadConfig).await;
            if let Some(web) = &hub.web {
                web.follow().await;
            }
            result
        }
        // This computer's user: may also show local files in the browser.
        other => hub.core.handle_local(other).await,
    }
}

/// Send a snapshot, then every later event/delta for the topic (and, for a
/// thread, word that an agent is using its page, when `pages`).
/// `has_window`: the person reads there what they have to be told.
async fn forward(
    core: Arc<Core>,
    sub_id: u64,
    topic: Topic,
    out: ConnOut,
    pages: bool,
    has_window: bool,
) {
    let mut listens = None;
    loop {
        // Subscribe before snapshotting so nothing falls in between.
        let mut bus = core.subscribe();
        let mut raw_seq = None;
        if let (Topic::Thread(id), ConnOut::Local(local)) = (&topic, &out) {
            match core.thread_snapshot_raw_frame(sub_id, id) {
                Ok(loft_store::RawThreadSnapshot::Ready { seq, frame }) => {
                    if local.send_framed(frame).await.is_err() {
                        return;
                    }
                    raw_seq = Some(seq);
                }
                Ok(loft_store::RawThreadSnapshot::Missing) => {
                    let err = ErrorBody::new(ErrorCode::NotFound, "thread not found");
                    let _ = out.send(ServerMsg::Fatal(err)).await;
                    return;
                }
                Ok(loft_store::RawThreadSnapshot::TooBig) => {
                    local.close_too_big();
                    return;
                }
                Ok(loft_store::RawThreadSnapshot::Fallback) => {}
                Err(err) => {
                    let _ = out.send(ServerMsg::Fatal(err)).await;
                    return;
                }
            }
        }
        let mut seq = if let Some(seq) = raw_seq {
            seq
        } else {
            let snapshot = match core.snapshot(&topic) {
                Ok(s) => s,
                // It was closed in this moment, maybe from another device: that
                // is no reason to end the connection.
                Err(_) if matches!(&topic, Topic::Terminal(_)) => {
                    if let Topic::Terminal(id) = topic {
                        let (code, exited) = (None, out);
                        let _ = exited
                            .send(ServerMsg::TerminalExited { sub_id, id, code })
                            .await;
                    }
                    return;
                }
                Err(err) => {
                    let _ = out.send(ServerMsg::Fatal(err)).await;
                    return;
                }
            };
            let seq = match &snapshot {
                Snapshot::Workspace { seq, .. }
                | Snapshot::Thread { seq, .. }
                | Snapshot::Terminal { seq, .. }
                | Snapshot::Page { seq, .. }
                | Snapshot::Device { seq, .. } => *seq,
                Snapshot::Devices { .. }
                | Snapshot::Door { .. }
                | Snapshot::Machines { .. }
                | Snapshot::MachineChat { .. }
                | Snapshot::AgentSetup { .. } => 0,
            };
            if out
                .send(ServerMsg::Snapshot { sub_id, snapshot })
                .await
                .is_err()
            {
                return;
            }
            seq
        };
        if topic == Topic::Workspace && has_window && listens.is_none() {
            listens = Some(core.window_listens());
        }
        loop {
            match bus.recv().await {
                Ok(BusMsg::Event(env)) => {
                    if env.seq <= seq || !matches_topic(&topic, &env.event) {
                        continue;
                    }
                    let event = Arc::unwrap_or_clone(env);
                    if out.send(ServerMsg::Event { sub_id, event }).await.is_err() {
                        return;
                    }
                }
                Ok(BusMsg::Delta(delta)) => {
                    if topic == Topic::Thread(delta.thread_id.clone())
                        && out.send(ServerMsg::Delta { sub_id, delta }).await.is_err()
                    {
                        return;
                    }
                }
                Ok(BusMsg::TerminalOutput { id, end }) => {
                    // `seq` is the stream offset already delivered.
                    if topic != Topic::Terminal(id.clone()) || end <= seq {
                        continue;
                    }
                    match core.terminal_read_since(&id, seq) {
                        Ok(Some((data, new_end))) => {
                            seq = new_end;
                            if !data.is_empty()
                                && out
                                    .send(ServerMsg::TerminalOutput {
                                        sub_id,
                                        id,
                                        data: data.into(),
                                    })
                                    .await
                                    .is_err()
                            {
                                return;
                            }
                        }
                        // Fell behind the ring: resend the replay snapshot.
                        Ok(None) => break,
                        // It was closed, maybe from another device. (That it
                        // ended comes next.)
                        Err(_) => {}
                    }
                }
                Ok(BusMsg::TerminalSized {
                    id,
                    cols,
                    rows,
                    is_elsewhere,
                }) => {
                    if topic == Topic::Terminal(id.clone())
                        && out
                            .send(ServerMsg::TerminalSized {
                                sub_id,
                                id,
                                cols,
                                rows,
                                is_elsewhere,
                            })
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
                Ok(BusMsg::TerminalExited { id, code }) => {
                    if topic == Topic::Terminal(id.clone())
                        && out
                            .send(ServerMsg::TerminalExited { sub_id, id, code })
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
                Ok(BusMsg::PageDriven { thread_id, page }) => {
                    if pages
                        && topic == Topic::Thread(thread_id.clone())
                        && out
                            .send(ServerMsg::PageDriven { thread_id, page })
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
                Ok(BusMsg::DeviceDriven { thread_id, device }) => {
                    if pages
                        && topic == Topic::Thread(thread_id.clone())
                        && out
                            .send(ServerMsg::DeviceDriven { thread_id, device })
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
                Ok(BusMsg::PageTabs {
                    thread_id,
                    pages: tabs,
                }) => {
                    if pages
                        && topic == Topic::Thread(thread_id.clone())
                        && out
                            .send(ServerMsg::PageTabs {
                                thread_id,
                                pages: tabs,
                            })
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
                // Pages and devices have forwarders of their own
                // (`forward_page`, `forward_device`, `forward_devices`).
                // (`TerminalsChanged` is for the door.)
                Ok(
                    BusMsg::TerminalsChanged
                    | BusMsg::PageFrame { .. }
                    | BusMsg::PageState { .. }
                    | BusMsg::PageClosed { .. }
                    | BusMsg::PageAction { .. }
                    | BusMsg::DeviceFrame { .. }
                    | BusMsg::DeviceState { .. }
                    | BusMsg::DevicesChanged
                    | BusMsg::AgentChanged { .. },
                ) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(n, sub_id, "subscriber lagged; resending snapshot");
                    break;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}

/// How long a viewer may sit on a picture before the next is sent anyway.
const PAGE_ACK_TIMEOUT: Duration = Duration::from_secs(2);

/// Counts one viewer of a page for as long as it lives, and one listener if
/// it plays sound here (`hearer`: its connection).
struct Watching {
    core: Arc<Core>,
    page: loft_protocol::PageId,
    hearer: Option<u64>,
}

impl Drop for Watching {
    fn drop(&mut self) {
        let (core, page, hearer) = (self.core.clone(), self.page.clone(), self.hearer);
        tokio::spawn(async move {
            if let Some(conn) = hearer {
                core.page_hearing(&page, conn, false).await;
            }
            core.page_watching(&page, false).await;
        });
    }
}

/// How many pictures one viewer may have on the way at once. One at a
/// time, a link with a long round trip (a phone, far away) gets
/// one picture per round trip: about two a second at 500 ms. So more may be
/// on the way, as many as keep about one waiting in the link's queue
/// (judged by how much slower acknowledgements come back than the quickest
/// seen): more would only make the pictures shown older.
struct PictureWindow {
    /// Sent and not yet acknowledged, oldest first: (seq, when sent).
    in_flight: std::collections::VecDeque<(u64, tokio::time::Instant)>,
    size: usize,
    /// The quickest acknowledgement seen: the link's round trip, nothing
    /// queued.
    quickest: Option<Duration>,
}

impl PictureWindow {
    const MAX: usize = 12;

    fn new() -> Self {
        Self {
            in_flight: std::collections::VecDeque::new(),
            size: 2,
            quickest: None,
        }
    }

    fn ready(&self) -> bool {
        self.in_flight.len() < self.size
    }

    fn sent(&mut self, seq: u64, at: tokio::time::Instant) {
        self.in_flight.push_back((seq, at));
    }

    /// The viewer has shown everything up to `seq`.
    fn acked(&mut self, seq: u64, now: tokio::time::Instant) {
        let mut sent_at = None;
        while let Some(&(s, at)) = self.in_flight.front() {
            if s > seq {
                break;
            }
            sent_at = Some(at);
            self.in_flight.pop_front();
        }
        let Some(sent_at) = sent_at else {
            return;
        };
        let took = now.saturating_duration_since(sent_at);
        let quickest = *self
            .quickest
            .insert(self.quickest.map_or(took, |q| q.min(took)));
        // Of the pictures on the way, how many waited in a queue rather
        // than travelling: with `size` sent per `took` where `quickest`
        // would do, `size × (1 − quickest/took)` (TCP Vegas's estimate).
        // Under one keeps the link busy without making pictures stale.
        let queued =
            self.size as f64 * (1.0 - quickest.as_secs_f64() / took.as_secs_f64().max(1e-6));
        if queued < 0.4 {
            self.size = (self.size + 1).min(Self::MAX);
        } else if queued > 1.0 {
            self.size = (self.size - 1).max(1);
        }
    }

    /// Forget pictures the viewer never acknowledged in time (it may have
    /// dropped them); the link is struggling, so fewer go out.
    fn expire(&mut self, now: tokio::time::Instant) {
        let before = self.in_flight.len();
        self.in_flight
            .retain(|(_, at)| now.saturating_duration_since(*at) < PAGE_ACK_TIMEOUT);
        if self.in_flight.len() < before {
            self.size = (self.size / 2).max(1);
        }
    }

    /// When the oldest picture on the way counts as lost.
    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.in_flight.front().map(|(_, at)| *at + PAGE_ACK_TIMEOUT)
    }
}

/// One viewer of a page of the daemon's browser: its state as it changes,
/// and its pictures, as many on the way at once as its link carries
/// ([`PictureWindow`]), always the newest.
/// `(conn_id, plays_sound)`: the viewer's connection, and whether it plays
/// sound on this computer ([`loft_protocol::SOUND`]).
async fn forward_page(
    core: Arc<Core>,
    (conn_id, plays_sound): (u64, bool),
    sub_id: u64,
    page: loft_protocol::PageId,
    out: ConnOut,
    mut acks: watch::Receiver<u64>,
) {
    // Subscribe before snapshotting so nothing falls in between.
    let mut bus = core.subscribe();
    let snapshot = match core.snapshot(&Topic::Page(page.clone())) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            let _ = out
                .send(ServerMsg::PageClosed {
                    sub_id,
                    id: page,
                    reason: err.message,
                })
                .await;
            return;
        }
    };
    let mut sent = match &snapshot {
        Snapshot::Page {
            seq,
            frame: Some(_),
            ..
        } => *seq,
        _ => 0,
    };
    let mut window = PictureWindow::new();
    if sent > 0 {
        window.sent(sent, tokio::time::Instant::now());
    }
    if out
        .send(ServerMsg::Snapshot { sub_id, snapshot })
        .await
        .is_err()
    {
        return;
    }
    core.page_watching(&page, true).await;
    let hearer = plays_sound.then_some(conn_id);
    let _watching = Watching {
        core: core.clone(),
        page: page.clone(),
        hearer,
    };
    if let Some(conn) = hearer {
        core.page_hearing(&page, conn, true).await;
    }
    let mut newer = false;
    loop {
        let now = tokio::time::Instant::now();
        window.acked(*acks.borrow(), now);
        window.expire(now);
        if newer && window.ready() {
            newer = false;
            if let Some(frame) = core.page_frame_after(&page, sent) {
                sent = frame.seq;
                window.sent(sent, now);
                let frame = ServerMsg::PageFrame {
                    sub_id,
                    id: page.clone(),
                    frame,
                };
                if out.send(frame).await.is_err() {
                    return;
                }
            }
        }
        let waiting = newer.then(|| window.deadline()).flatten();
        tokio::select! {
            msg = bus.recv() => match msg {
                Ok(BusMsg::PageFrame { id, seq }) if id == page && seq > sent => newer = true,
                Ok(BusMsg::PageState { id }) if id == page => {
                    if let Some(info) = core.page_info(&page)
                        && out.send(ServerMsg::PageState { sub_id, page: info }).await.is_err()
                    {
                        return;
                    }
                }
                Ok(BusMsg::PageClosed { id, reason }) if id == page => {
                    let _ = out.send(ServerMsg::PageClosed { sub_id, id, reason }).await;
                    return;
                }
                // What a view asked for goes to whoever clicked in it (to
                // every viewer if nobody is known to have).
                Ok(BusMsg::PageAction { id, action, to })
                    if id == page && to.is_none_or(|conn| conn == conn_id) =>
                {
                    if out.send(ServerMsg::PageAction { sub_id, id, action }).await.is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                // Missed some: the newest picture and the current state
                // are all that matter.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    newer = true;
                    match core.page_info(&page) {
                        Some(info) => {
                            if out.send(ServerMsg::PageState { sub_id, page: info }).await.is_err() {
                                return;
                            }
                        }
                        None => {
                            let _ = out.send(ServerMsg::PageClosed {
                                sub_id,
                                id: page,
                                reason: "The tab was closed.".into(),
                            }).await;
                            return;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
            changed = acks.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = async { tokio::time::sleep_until(waiting.unwrap_or_else(tokio::time::Instant::now)).await }, if waiting.is_some() => {}
        }
    }
}

fn matches_topic(topic: &Topic, event: &loft_protocol::Event) -> bool {
    match topic {
        Topic::Workspace => event.is_workspace_event(),
        Topic::Thread(id) => event.thread_id() == Some(id),
        Topic::Terminal(_)
        | Topic::Page(_)
        | Topic::Devices
        | Topic::Device(_)
        | Topic::Door
        | Topic::DoorPage
        | Topic::DoorAsks
        | Topic::Machines
        | Topic::TerminalThere(_)
        | Topic::AgentSetup => false,
    }
}

/// A subscriber of the agents that are being set up: those now, then again
/// whenever that changes.
async fn forward_agents(core: Arc<Core>, sub_id: u64, out: ConnOut) {
    let mut setups = core.agent_setups();
    loop {
        let agents = setups.borrow_and_update().clone();
        let snapshot = Snapshot::AgentSetup { agents };
        let sent = out.send(ServerMsg::Snapshot { sub_id, snapshot }).await;
        if sent.is_err() || setups.changed().await.is_err() {
            return;
        }
    }
}

/// A subscriber of the list of simulators and emulators (ADR-0020): the
/// list now, then again whenever it changes. The list is read again every
/// few seconds while anyone subscribes.
async fn forward_devices(core: Arc<Core>, sub_id: u64, out: ConnOut) {
    let mut bus = core.subscribe();
    let devices = core.devices().clone();
    devices.watching_list(true);
    struct Leave(Arc<loft_core::devices::Devices>);
    impl Drop for Leave {
        fn drop(&mut self) {
            self.0.watching_list(false);
        }
    }
    let _leave = Leave(devices.clone());
    let Ok(snapshot) = core.device_snapshot(&Topic::Devices).await else {
        return;
    };
    if out
        .send(ServerMsg::Snapshot { sub_id, snapshot })
        .await
        .is_err()
    {
        return;
    }
    loop {
        match bus.recv().await {
            Ok(BusMsg::DevicesChanged) | Err(broadcast::error::RecvError::Lagged(_)) => {
                let (list, support) = devices.list().await;
                if out
                    .send(ServerMsg::DeviceList {
                        sub_id,
                        devices: list,
                        support,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// One viewer of a simulator or emulator: its state as it changes, and its
/// pictures, as many on the way at once as the link carries
/// ([`PictureWindow`]), always the newest. Watching is what makes a running
/// device stream.
async fn forward_device(
    core: Arc<Core>,
    sub_id: u64,
    device: loft_protocol::DeviceId,
    out: ConnOut,
    mut acks: watch::Receiver<u64>,
) {
    let mut bus = core.subscribe();
    let devices = core.devices().clone();
    let snapshot = match core.device_snapshot(&Topic::Device(device.clone())).await {
        Ok(snapshot) => snapshot,
        Err(err) => {
            let _ = out.send(ServerMsg::Fatal(err)).await;
            return;
        }
    };
    let mut sent = match &snapshot {
        Snapshot::Device {
            seq,
            frame: Some(_),
            ..
        } => *seq,
        _ => 0,
    };
    let mut window = PictureWindow::new();
    if sent > 0 {
        window.sent(sent, tokio::time::Instant::now());
    }
    if out
        .send(ServerMsg::Snapshot { sub_id, snapshot })
        .await
        .is_err()
    {
        return;
    }
    devices.watching(&device, true).await;
    struct Leave(Arc<loft_core::devices::Devices>, loft_protocol::DeviceId);
    impl Drop for Leave {
        fn drop(&mut self) {
            let (devices, id) = (self.0.clone(), self.1.clone());
            tokio::spawn(async move { devices.watching(&id, false).await });
        }
    }
    let _leave = Leave(devices.clone(), device.clone());
    // A picture may have come between the snapshot and watching.
    let mut newer = true;
    loop {
        let now = tokio::time::Instant::now();
        window.acked(*acks.borrow(), now);
        window.expire(now);
        if newer && window.ready() {
            newer = false;
            if let Some(frame) = devices.frame_after(&device, sent) {
                sent = frame.seq;
                window.sent(sent, now);
                let frame = ServerMsg::DeviceFrame {
                    sub_id,
                    id: device.clone(),
                    frame,
                };
                if out.send(frame).await.is_err() {
                    return;
                }
            }
        }
        let waiting = newer.then(|| window.deadline()).flatten();
        tokio::select! {
            msg = bus.recv() => match msg {
                // A screen attached again numbers from 1: any picture
                // other than the one sent is new.
                Ok(BusMsg::DeviceFrame { id, seq }) if id == device && seq != sent => {
                    if seq < sent {
                        sent = 0;
                    }
                    newer = true;
                }
                Ok(BusMsg::DeviceState { id }) if id == device => {
                    if let Some(info) = devices.info(&device)
                        && out.send(ServerMsg::DeviceState { sub_id, device: info }).await.is_err()
                    {
                        return;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    newer = true;
                    if let Some(info) = devices.info(&device)
                        && out.send(ServerMsg::DeviceState { sub_id, device: info }).await.is_err()
                    {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
            changed = acks.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = async { tokio::time::sleep_until(waiting.unwrap_or_else(tokio::time::Instant::now)).await }, if waiting.is_some() => {}
        }
    }
}

fn card_result(
    result: aere_door::CardResult,
    gone_message: &'static str,
) -> Result<Response, ErrorBody> {
    match result {
        aere_door::CardResult::Ok => Ok(Response::Ok),
        aere_door::CardResult::Gone => Err(ErrorBody::new(ErrorCode::NotFound, gone_message)),
        aere_door::CardResult::Wait => Err(ErrorBody::new(
            ErrorCode::Conflict,
            "Another device just used this computer. Try again in a moment.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A far link that keeps up: more pictures go out at once, up to the
    /// most. One that queues them: fewer. One that loses them: fewer still.
    #[test]
    fn pictures_on_the_way_follow_the_link() {
        let ms = Duration::from_millis;
        let start = tokio::time::Instant::now();
        let mut window = PictureWindow::new();
        let mut seq = 0;
        // 500 ms there and back, whatever is on the way: nothing queues.
        for round in 0..20u32 {
            let at = start + ms(500) * round;
            while window.ready() {
                seq += 1;
                window.sent(seq, at);
            }
            window.acked(seq, at + ms(500));
        }
        assert_eq!(window.size, PictureWindow::MAX);

        // Now each picture takes as long again as the last to come back:
        // they are waiting in a queue.
        let mut at = start + ms(20_000);
        let mut took = ms(600);
        while window.size > 1 {
            while window.ready() {
                seq += 1;
                window.sent(seq, at);
            }
            window.acked(seq, at + took);
            at += took;
            took += ms(300);
        }
        assert_eq!(window.size, 1);

        // Never acknowledged: forgotten after a while, and the window
        // stays shut no longer.
        window.size = 4;
        seq += 1;
        window.sent(seq, at);
        window.expire(at + PAGE_ACK_TIMEOUT);
        assert!(window.in_flight.is_empty());
        assert_eq!(window.size, 2);
        assert!(window.ready());
    }

    fn pong(id: u64) -> ServerMsg {
        let result = Ok(Response::Pong);
        ServerMsg::Response { id, result }
    }

    /// What waits for one program of an agent's counts for all of them, and
    /// for no other agent and not for the app.
    #[tokio::test]
    async fn an_agents_programs_share_what_waits_for_them() {
        let (_session, over) = watch::channel(());
        let pass = || AgentPass::new(loft_protocol::ThreadId::new(), over.clone());
        let (one, other) = (pass(), pass());
        let (first, mut read) = outbox_of(Some(&one));
        let (second, _unread) = outbox_of(Some(&one.clone()));
        first.send(pong(1)).await.unwrap();
        let left = one.unread().available_permits();
        assert!(left < loft_core::MAX_UNREAD);
        second.send(pong(2)).await.unwrap();
        assert!(one.unread().available_permits() < left);
        assert_eq!(other.unread().available_permits(), loft_core::MAX_UNREAD);
        drop(read.next().await);
        assert_eq!(one.unread().available_permits(), left);
    }

    #[test]
    fn card_result_maps_wait_to_conflict() {
        assert!(matches!(
            card_result(aere_door::CardResult::Ok, "gone"),
            Ok(Response::Ok)
        ));
        let gone = card_result(aere_door::CardResult::Gone, "gone").unwrap_err();
        assert_eq!(gone.code, ErrorCode::NotFound);
        assert_eq!(gone.message, "gone");
        let wait = card_result(aere_door::CardResult::Wait, "gone").unwrap_err();
        assert_eq!(wait.code, ErrorCode::Conflict);
        assert_eq!(
            wait.message,
            "Another device just used this computer. Try again in a moment."
        );
    }

    #[test]
    fn what_was_asked_is_told_from_a_frame_that_cant_be_read() {
        let asked = |json: &str| {
            let asked = serde_json::from_slice::<Asked<'_>>(json.as_bytes()).unwrap();
            (asked.id, asked.op())
        };
        let long = "x".repeat(500);
        for (frame, id, op) in [
            (
                r#"{"type":"request","id":7,"body":{"op":"new","a":[1]}}"#,
                Some(7),
                Some("new"),
            ),
            (r#"{"id":7,"body":{"op":"a\nb"}}"#, Some(7), Some("a\nb")),
            (r#"{"type":"page_frame_ack"}"#, None, None),
            (
                &format!(r#"{{"body":{{"op":"{long}"}}}}"#),
                None,
                Some(&long[..100]),
            ),
        ] {
            assert_eq!(asked(frame), (id, op.map(str::to_owned)));
        }
    }

    #[test]
    fn local_encode_framed_prefixes_exact_length_and_handles_oversized() {
        let ok = pong(9);
        let EncodedFrame::Ready(framed) = encode_framed(&ok, 1024) else {
            panic!("expected Ready");
        };
        let len = u32::from_be_bytes(framed[..4].try_into().unwrap()) as usize;
        assert_eq!(len, framed.len() - 4);
        assert_eq!(
            serde_json::from_slice::<ServerMsg>(&framed[4..]).unwrap(),
            ok
        );

        let big_resp = ServerMsg::Response {
            id: 11,
            result: Ok(Response::Text {
                text: "x".repeat(4096),
            }),
        };
        let EncodedFrame::Ready(err_framed) = encode_framed(&big_resp, 1024) else {
            panic!("expected error Response");
        };
        let err_len = u32::from_be_bytes(err_framed[..4].try_into().unwrap()) as usize;
        assert_eq!(err_len, err_framed.len() - 4);
        assert!(matches!(
            serde_json::from_slice::<ServerMsg>(&err_framed[4..]).unwrap(),
            ServerMsg::Response {
                id: 11,
                result: Err(_)
            }
        ));
    }

    #[tokio::test]
    async fn write_all_local_gives_door_a_guaranteed_turn_between_local_batches() {
        use tokio::io::AsyncReadExt as _;

        let (local_out, local_queue) = LocalOutbox::new(MAX_FRAME_LEN);
        let (door_out, door_queue) = Outbox::new(MAX_FRAME_LEN);
        for id in 1..=(MAX_LOCAL_DRAIN_BATCH as u64 + 8) {
            local_out.send(pong(id)).await.unwrap();
        }
        let door_id = 9999u64;
        door_out.send(pong(door_id)).await.unwrap();
        drop(local_out);
        drop(door_out);

        let (mut reader, writer) = tokio::io::duplex(64 * 1024);
        let write_task = tokio::spawn(write_all_local(local_queue, door_queue, writer));
        let mut ids = Vec::new();
        while let Ok(len) = reader.read_u32().await {
            let mut body = vec![0u8; len as usize];
            reader.read_exact(&mut body).await.unwrap();
            let ServerMsg::Response { id, .. } = serde_json::from_slice(&body).unwrap() else {
                panic!("expected Response");
            };
            ids.push(id);
        }
        write_task.await.unwrap();
        assert_eq!(ids.len(), MAX_LOCAL_DRAIN_BATCH + 9);
        let door_pos = ids.iter().position(|&id| id == door_id).unwrap();
        assert!(
            door_pos <= MAX_LOCAL_DRAIN_BATCH,
            "door frame was starved past first local batch: pos={door_pos}"
        );
    }
}
