// Changed for Aere Agents.
//! What waits to be written to a client, held to so many bytes: a client
//! that reads slowly makes those who write to it wait, each with the one
//! message it has, and one that doesn't read at all is hung up on
//! ([`Stalled`]).

use loft_protocol::{ErrorBody, ErrorCode, Response, ServerMsg};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::Sleep;

/// How many bytes may wait for one client. A larger message goes alone.
const ROOM: usize = loft_core::MAX_UNREAD;
/// What a message counts besides its own bytes.
const OVERHEAD: usize = 256;
/// What a connection that shares its room has for itself, for short messages:
/// one that doesn't read leaves the others able to say that there is no room.
const OWN_ROOM: usize = 16 * 1024;
/// The most a message may count to be a short one.
const SHORT: usize = 1024;
/// A write that gets no byte further for this long: the client isn't
/// reading.
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// The most that is written at once. A Windows pipe takes any write whole and
/// then says nothing until all of it was read: in pieces, a slow reader is
/// seen to read, and a message counts as waiting for as long as it does.
pub(crate) const PIECE: usize = 64 * 1024;

/// The client is gone.
#[derive(Debug)]
pub(crate) struct Gone;

/// One message as it goes on the wire, and its place in the queue until it
/// is dropped: keep it until it is written.
pub(crate) struct Waiting {
    pub bytes: Vec<u8>,
    _room: OwnedSemaphorePermit,
}

/// Where a connection's messages go. `None` ends the connection.
#[derive(Clone)]
pub(crate) struct Outbox {
    queue: mpsc::UnboundedSender<Option<Waiting>>,
    room: Arc<Semaphore>,
    /// [`OWN_ROOM`], if `room` is shared.
    own_room: Option<Arc<Semaphore>>,
    /// The longest message this client takes.
    longest: usize,
}

/// The other end, for whoever writes to the client. Ends as well when a
/// message was too large to send.
pub(crate) struct Queue(mpsc::UnboundedReceiver<Option<Waiting>>);

impl Queue {
    pub(crate) async fn next(&mut self) -> Option<Waiting> {
        self.0.recv().await.flatten()
    }
}

impl Outbox {
    pub(crate) fn new(longest: usize) -> (Self, Queue) {
        Self::with(Arc::new(Semaphore::new(ROOM)), None, longest)
    }

    /// One of several that share `room` ([`ROOM`] bytes).
    pub(crate) fn sharing(room: Arc<Semaphore>, longest: usize) -> (Self, Queue) {
        Self::with(room, Some(Arc::new(Semaphore::new(OWN_ROOM))), longest)
    }

    fn with(
        room: Arc<Semaphore>,
        own_room: Option<Arc<Semaphore>>,
        longest: usize,
    ) -> (Self, Queue) {
        let (queue, waiting) = mpsc::unbounded_channel();
        let outbox = Self {
            queue,
            room,
            own_room,
            longest,
        };
        (outbox, Queue(waiting))
    }

    /// Queue `msg`, once there is room.
    pub(crate) async fn send(&self, msg: ServerMsg) -> Result<(), Gone> {
        let Some(bytes) = self.encode(&msg)? else {
            return Ok(());
        };
        drop(msg);
        let places = places(&bytes);
        let own_room = async {
            match &self.own_room {
                Some(own) if places as usize <= SHORT => {
                    own.clone().acquire_many_owned(places).await
                }
                _ => std::future::pending().await,
            }
        };
        let room = tokio::select! {
            biased;
            room = self.room.clone().acquire_many_owned(places) => room.map_err(|_| Gone)?,
            room = own_room => room.map_err(|_| Gone)?,
            () = self.queue.closed() => return Err(Gone),
        };
        self.put(bytes, room)
    }

    /// Queue an answer to somebody who may be asking without reading: where
    /// there is no room for it now, it says that instead.
    pub(crate) async fn answer(
        &self,
        id: u64,
        result: Result<Response, ErrorBody>,
    ) -> Result<(), Gone> {
        let Some(bytes) = self.encode(&ServerMsg::Response { id, result })? else {
            return Ok(());
        };
        match self.room.clone().try_acquire_many_owned(places(&bytes)) {
            Ok(room) => self.put(bytes, room),
            Err(_) => {
                drop(bytes);
                let full = "too many answers are waiting to be read";
                let result = Err(ErrorBody::new(ErrorCode::Conflict, full));
                self.send(ServerMsg::Response { id, result }).await
            }
        }
    }

    fn put(&self, bytes: Vec<u8>, room: OwnedSemaphorePermit) -> Result<(), Gone> {
        let waiting = Waiting { bytes, _room: room };
        self.queue.send(Some(waiting)).map_err(|_| Gone)
    }

    /// `None`: there is nothing to send.
    fn encode(&self, msg: &ServerMsg) -> Result<Option<Vec<u8>>, Gone> {
        match encode_within(msg, self.longest) {
            Encoded::Ready(bytes) => Ok(Some(bytes)),
            Encoded::Skip => Ok(None),
            Encoded::TooBig => {
                let _ = self.queue.send(None);
                Err(Gone)
            }
        }
    }
}

fn places(bytes: &[u8]) -> u32 {
    (bytes.len() + OVERHEAD).min(ROOM) as u32
}

/// A message for a client, as it goes on the wire.
enum Encoded {
    Ready(Vec<u8>),
    /// It doesn't serialize (a bug, logged): there is nothing to send.
    Skip,
    /// Too large to send, and not an answer that could say so instead. The
    /// connection has to end: the client would carry on without it, never
    /// knowing (a thread that stops updating, answers that never come).
    TooBig,
}

/// Serialize `msg` for a client. An answer too large to send becomes an
/// error answer, so the request that asked for it fails and nothing else.
fn encode_within(msg: &ServerMsg, limit: usize) -> Encoded {
    let bytes = match serde_json::to_vec(msg) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::error!(%err, kind = msg_kind(msg), "a message for a client doesn't serialize");
            return Encoded::Skip;
        }
    };
    if bytes.len() <= limit {
        return Encoded::Ready(bytes);
    }
    let len = bytes.len();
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
            serde_json::to_vec(&failed).map_or(Encoded::Skip, Encoded::Ready)
        }
        other => {
            tracing::error!(
                len,
                kind = msg_kind(other),
                "a message is too large to send; closing the connection"
            );
            Encoded::TooBig
        }
    }
}

/// What kind of message this is, for logs.
fn msg_kind(msg: &ServerMsg) -> &'static str {
    match msg {
        ServerMsg::Welcome(_) => "welcome",
        ServerMsg::Response { .. } => "response",
        ServerMsg::Snapshot { .. } => "snapshot",
        ServerMsg::Event { .. } => "event",
        ServerMsg::Delta { .. } => "delta",
        ServerMsg::TerminalOutput { .. } => "terminal_output",
        ServerMsg::TerminalExited { .. } => "terminal_exited",
        ServerMsg::TerminalSized { .. } => "terminal_sized",
        ServerMsg::TerminalThere { .. } => "terminal_there",
        ServerMsg::PageFrame { .. } => "page_frame",
        ServerMsg::PageState { .. } => "page_state",
        ServerMsg::PageClosed { .. } => "page_closed",
        ServerMsg::PageAction { .. } => "page_action",
        ServerMsg::PageDriven { .. } => "page_driven",
        ServerMsg::PageTabs { .. } => "page_tabs",
        ServerMsg::DeviceFrame { .. } => "device_frame",
        ServerMsg::DeviceState { .. } => "device_state",
        ServerMsg::DeviceList { .. } => "device_list",
        ServerMsg::DeviceDriven { .. } => "device_driven",
        ServerMsg::Tool => "tool",
        ServerMsg::Machine => "machine",
        ServerMsg::Fatal(_) => "fatal",
    }
}

/// A connection whose writes fail once the other end hasn't taken a byte for
/// `patience`.
pub(crate) struct Stalled<S> {
    inner: S,
    patience: Duration,
    /// Called once `patience` is over.
    hang_up: fn(&S),
    /// Running while a write waits.
    since: Option<Pin<Box<Sleep>>>,
}

impl<S> Stalled<S> {
    pub(crate) fn new(inner: S, patience: Duration) -> Self {
        Self {
            inner,
            patience,
            hang_up: |_| {},
            since: None,
        }
    }

    /// For a stream that doesn't close by being dropped.
    pub(crate) fn hanging_up(self, hang_up: fn(&S)) -> Self {
        Self { hang_up, ..self }
    }

    fn watch<T>(
        &mut self,
        cx: &mut Context<'_>,
        write: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if write.is_ready() {
            self.since = None;
            return write;
        }
        let patience = self.patience;
        let since = self
            .since
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(patience)));
        ready!(since.as_mut().poll(cx));
        (self.hang_up)(&self.inner);
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Stalled<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Stalled<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let piece = &buf[..buf.len().min(PIECE)];
        let write = Pin::new(&mut self.inner).poll_write(cx, piece);
        self.watch(cx, write)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flush = Pin::new(&mut self.inner).poll_flush(cx);
        self.watch(cx, flush)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let shutdown = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.watch(cx, shutdown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::{Delta, DeltaChannel, ItemId, MAX_FRAME_LEN, ThreadId};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn text(id: u64, len: usize) -> ServerMsg {
        let text = "x".repeat(len);
        ServerMsg::Response {
            id,
            result: Ok(Response::Text { text }),
        }
    }

    fn small() -> (Arc<Semaphore>, Outbox, Queue) {
        let room = Arc::new(Semaphore::new(2 * OVERHEAD + 2000));
        let (outbox, queue) = Outbox::sharing(room.clone(), MAX_FRAME_LEN);
        (room, outbox, queue)
    }

    async fn read(queue: &mut Queue) -> ServerMsg {
        serde_json::from_slice(&queue.next().await.unwrap().bytes).unwrap()
    }

    /// Messages wait for room, which is back once they are written, and go
    /// in the order they came.
    #[tokio::test]
    async fn what_a_client_does_not_read_is_held_to_its_room() {
        let (room, outbox, mut queue) = small();
        outbox.send(text(1, 1500)).await.unwrap();
        let mut second = Box::pin(outbox.send(text(2, 1500)));
        assert!(futures::poll!(&mut second).is_pending());
        let first = queue.next().await.unwrap();
        // Taken from the queue, and not yet written.
        assert!(futures::poll!(&mut second).is_pending());
        drop(first);
        second.await.unwrap();
        assert!(matches!(
            read(&mut queue).await,
            ServerMsg::Response {
                id: 2,
                result: Ok(_)
            }
        ));
        assert_eq!(room.available_permits(), 2 * OVERHEAD + 2000);
    }

    /// Two connections of one agent have one room.
    #[tokio::test]
    async fn an_answer_without_room_says_so_instead_of_waiting_whole() {
        let (room, outbox, mut queue) = small();
        let (other, mut others) = Outbox::sharing(room, MAX_FRAME_LEN);
        let answer = |len| {
            Ok(Response::Text {
                text: "x".repeat(len),
            })
        };
        outbox.answer(1, answer(1500)).await.unwrap();
        other.answer(2, answer(1500)).await.unwrap();
        // Also when the first left no room even for that, but not without
        // end: then it waits.
        let mut told = 3;
        let mut last = loop {
            let mut next = Box::pin(other.answer(told, answer(1500)));
            match futures::poll!(&mut next) {
                std::task::Poll::Ready(said) => said.unwrap(),
                std::task::Poll::Pending => break next,
            }
            told += 1;
            assert!((told as usize) < OWN_ROOM / OVERHEAD, "no end to it");
        };
        assert!(told > 10, "{told}");
        assert!(futures::poll!(&mut last).is_pending());
        assert!(matches!(
            read(&mut queue).await,
            ServerMsg::Response {
                id: 1,
                result: Ok(_)
            }
        ));
        last.await.unwrap();
        for id in 2..=told {
            match read(&mut others).await {
                ServerMsg::Response { id: got, result } if got == id => {
                    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn whoever_waits_for_room_hears_that_the_client_is_gone() {
        let (_room, outbox, queue) = small();
        outbox.send(text(1, 1500)).await.unwrap();
        let mut second = Box::pin(outbox.send(text(2, 1500)));
        assert!(futures::poll!(&mut second).is_pending());
        drop(queue);
        assert!(second.await.is_err());
    }

    /// A message larger than all the room goes alone.
    #[test]
    fn the_largest_message_still_goes() {
        assert_eq!(places(&vec![0; ROOM + 1]) as usize, ROOM);
        assert_eq!(places(&[]) as usize, OVERHEAD);
    }

    #[tokio::test]
    async fn a_client_that_takes_nothing_is_hung_up_on() {
        let (mut client, ours) = tokio::io::duplex(8);
        static HUNG_UP: AtomicUsize = AtomicUsize::new(0);
        let mut ours = Stalled::new(ours, Duration::from_millis(50)).hanging_up(|_| {
            HUNG_UP.fetch_add(1, Ordering::Relaxed);
        });
        let stuck = ours.write_all(&[0; 32]).await.unwrap_err();
        assert_eq!(stuck.kind(), io::ErrorKind::TimedOut);
        assert_eq!(HUNG_UP.load(Ordering::Relaxed), 1);

        // As long as some of it is taken, it may take long: each wait
        // starts anew.
        let mut ours = Stalled::new(ours.inner, HUNG);
        let mut sent = Box::pin(ours.write_all(&[1; 32]));
        assert!(futures::poll!(&mut sent).is_pending());
        let read = async {
            let mut all = [0; 40];
            client.read_exact(&mut all).await.unwrap();
        };
        let (sent, ()) = tokio::join!(sent, read);
        sent.unwrap();
        assert!(ours.since.is_none());
    }

    /// Whatever would take a write whole, like a Windows pipe, gets it in
    /// pieces.
    #[tokio::test]
    async fn a_large_message_is_written_in_pieces() {
        let (mut client, ours) = tokio::io::duplex(3 * PIECE);
        let mut ours = Stalled::new(ours, HUNG);
        let sent = ours.write(&[0; 2 * PIECE]).await.unwrap();
        assert_eq!(sent, PIECE);
        client.read_exact(&mut vec![0; PIECE]).await.unwrap();
    }

    /// Only a hung test waits for it.
    const HUNG: Duration = Duration::from_secs(60);

    fn decoded(encoded: Encoded) -> ServerMsg {
        match encoded {
            Encoded::Ready(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Encoded::Skip => panic!("skipped"),
            Encoded::TooBig => panic!("too big"),
        }
    }

    /// An answer too large to send fails that request, and the connection
    /// carries on; anything else too large ends the connection, so the
    /// client reconnects instead of silently missing it.
    #[tokio::test]
    async fn a_message_too_large_fails_its_request_or_ends_the_connection() {
        let big = "x".repeat(4096);
        let answer = ServerMsg::Response {
            id: 7,
            result: Ok(Response::Text { text: big.clone() }),
        };
        match decoded(encode_within(&answer, 1024)) {
            ServerMsg::Response {
                id: 7,
                result: Err(err),
            } => {
                assert!(err.message.contains("too large"), "{}", err.message);
            }
            other => panic!("expected an error answer, got {other:?}"),
        }
        // Within the limit it goes as it is.
        assert!(matches!(
            decoded(encode_within(&answer, 1 << 20)),
            ServerMsg::Response {
                id: 7,
                result: Ok(_)
            }
        ));

        let delta = ServerMsg::Delta {
            sub_id: 1,
            delta: Delta {
                thread_id: ThreadId::new(),
                item_id: ItemId::new(),
                channel: DeltaChannel::Text,
                offset: 0,
                text: big,
            },
        };
        assert!(matches!(encode_within(&delta, 1024), Encoded::TooBig));
        let (outbox, mut queue) = Outbox::new(1024);
        assert!(outbox.send(delta).await.is_err());
        assert!(queue.next().await.is_none());
    }
}
