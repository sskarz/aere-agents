//! A stream that is a program's plain bytes: an agent's `ssh` on one machine, the `sshd` it talks to on the other. Either end of it is the
//! same here. It has no task of its own: whoever has the [`Desk`] starts what [`Pipe::go_on`] says, and hands over what came of it.
//!
//! What the other side sent counts as taken once the program has it, so nothing piles up here. Dropped, the program's end is closed.

use std::collections::VecDeque;

use aere_wire::{Desk, Heard};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use tokio::io::{
    AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadHalf, WriteHalf,
};
use tokio::sync::watch;

/// The program's end.
pub trait Line: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Line for T {}

type Reads = ReadHalf<Box<dyn Line>>;
type Writes = WriteHalf<Box<dyn Line>>;

/// What came of something that [`Pipe::go_on`] said.
pub(crate) enum Moved {
    /// None: the program says no more.
    Read(Reads, Vec<u8>),
    /// So many were for it. `None`: it takes no more.
    Wrote(Option<Writes>, usize),
}

/// (At first it has no line: what comes until then waits.)
#[derive(Default)]
pub(crate) struct Pipe {
    reads: Option<Reads>,
    writes: Option<Writes>,
    waiting: VecDeque<Vec<u8>>,
    /// The other side says no more.
    is_finished: bool,
    /// The program takes no more. What it said last may still be on its way.
    is_deaf: bool,
    /// Gone with this: whoever still waits for the program lets go of it.
    is_open: Option<watch::Sender<()>>,
}

impl Pipe {
    pub fn begin(&mut self, line: Box<dyn Line>) {
        let (reads, writes) = tokio::io::split(line);
        (self.reads, self.writes) = (Some(reads), Some(writes));
        self.is_open = Some(watch::Sender::new(()));
    }

    /// Not [`Heard::Ended`]: then there is no pipe any more.
    pub fn hear(&mut self, heard: Heard) {
        match heard {
            Heard::Bytes(bytes) => self.waiting.push_back(bytes.0),
            Heard::Finished => self.is_finished = true,
            Heard::Opened { .. } | Heard::Word(_) | Heard::Room | Heard::Ended(_) => {}
        }
    }

    pub fn moved(&mut self, moved: Moved, desk: &mut Desk, stream: i64) {
        match moved {
            // (What reads is let go: it says nothing any more.)
            Moved::Read(_, bytes) if bytes.is_empty() => desk.finish(stream),
            Moved::Read(reads, bytes) => {
                desk.send(stream, &bytes);
                self.reads = Some(reads);
            }
            Moved::Wrote(writes, count) => {
                desk.took(stream, count);
                self.is_deaf = writes.is_none();
                self.writes = writes;
            }
        }
    }

    /// What is to be done now. Asked after each of the others, and once there is room.
    pub fn go_on(&mut self, desk: &mut Desk, stream: i64) -> Vec<BoxFuture<'static, Moved>> {
        let Some(is_open) = &self.is_open else {
            return Vec::new();
        };
        if self.is_deaf {
            let count = self.waiting.drain(..).map(|bytes| bytes.len()).sum();
            desk.took(stream, count);
        }
        let mut jobs = Vec::new();
        if let Some(mut reads) = self.reads.take_if(|_| desk.has_room(stream)) {
            let mut is_over = is_open.subscribe();
            let read = async move {
                let mut bytes = vec![0; Desk::MAX_PIECE];
                let count = tokio::select! {
                    count = reads.read(&mut bytes) => count.unwrap_or(0),
                    _ = is_over.changed() => 0,
                };
                bytes.truncate(count);
                Moved::Read(reads, bytes)
            };
            jobs.push(read.boxed());
        }
        let has_more = !self.waiting.is_empty();
        if let Some(mut writes) = (self.writes).take_if(|_| has_more || self.is_finished) {
            let mut is_over = is_open.subscribe();
            let bytes = self.waiting.drain(..).flatten().collect::<Vec<_>>();
            if bytes.is_empty() {
                // (Dropped with that. What the program still says comes.)
                self.is_finished = false;
            }
            let write = async move {
                let goes = async {
                    if bytes.is_empty() {
                        return writes.shutdown().await.is_ok();
                    }
                    writes.write_all(&bytes).await.is_ok() && writes.flush().await.is_ok()
                };
                let is_in = tokio::select! {
                    is_in = goes => is_in,
                    _ = is_over.changed() => false,
                };
                Moved::Wrote(is_in.then_some(writes), bytes.len())
            };
            jobs.push(write.boxed());
        }
        jobs
    }
}
