// Added for Aere Agents.
//! What a session tells the core, in order, and how much of it may wait.

use crate::HarnessEvent;
use crate::process::Lines;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

/// The most an agent may have printed that the core hasn't taken yet: the
/// rest waits in the agent.
const MAX_WAITING: usize = 64 * 1024 * 1024;
/// What a line takes besides its text.
const LINE: usize = 1024;

enum Said {
    // Boxed, or the marks would be as large as the largest event.
    Event(Box<HarnessEvent>),
    /// Every event of a line came before this.
    EndOfLine(#[expect(dead_code, reason = "held for its room")] OwnedSemaphorePermit),
}

pub(crate) fn pair() -> (EventSender, Events) {
    with_room(MAX_WAITING)
}

fn with_room(room: usize) -> (EventSender, Events) {
    let (tx, rx) = mpsc::unbounded_channel();
    let room = Arc::new(Semaphore::new(room));
    (EventSender { tx, room }, Events { rx })
}

/// The core's end.
pub struct Events {
    rx: mpsc::UnboundedReceiver<Said>,
}

impl Events {
    /// The next one, `None` once the adapter is gone. Nothing is lost when
    /// this is dropped before it is done (`select!`).
    pub async fn recv(&mut self) -> Option<HarnessEvent> {
        loop {
            if let Said::Event(event) = self.rx.recv().await? {
                return Some(*event);
            }
        }
    }

    /// Whether nothing waits here. The mark after a line's last event counts:
    /// it is gone with the next look for an event.
    pub fn is_empty(&self) -> bool {
        self.rx.is_empty()
    }
}

/// The adapter's end.
#[derive(Clone)]
pub struct EventSender {
    tx: mpsc::UnboundedSender<Said>,
    room: Arc<Semaphore>,
}

impl EventSender {
    pub fn send(&self, event: HarnessEvent) {
        let _ = self.tx.send(Said::Event(Box::new(event)));
    }

    /// The agent's next line, as [`Lines::next_line`], once the core has
    /// taken enough of what came before. Say [`end_of_line`] when its events
    /// are sent.
    ///
    /// [`end_of_line`]: Self::end_of_line
    pub async fn next_line<R: AsyncRead + Unpin>(
        &self,
        lines: &mut Lines<R>,
    ) -> io::Result<Option<String>> {
        self.room().await;
        lines.next_line().await
    }

    /// Whether the agent is listened to. If not, it only seems quiet.
    pub fn has_room(&self) -> bool {
        self.room.available_permits() > 0
    }

    /// Done once [`has_room`](Self::has_room).
    pub async fn room(&self) {
        // Never closed.
        drop(self.room.acquire().await);
    }

    /// The events of a line of `length` bytes are all sent.
    pub fn end_of_line(&self, length: usize) {
        // One line may be longer than the room there is.
        let takes = length
            .saturating_add(LINE)
            .min(self.room.available_permits());
        let takes = u32::try_from(takes).unwrap_or(u32::MAX);
        if let Ok(taken) = self.room.clone().try_acquire_many_owned(takes) {
            let _ = self.tx.send(Said::EndOfLine(taken));
        }
    }
}

/// An agent's stdin. It is written to by a task of its own: an agent that
/// first wants its output read would else wait for us, and we for it.
/// Dropped, it is closed once all is written.
pub struct Input {
    lines: mpsc::UnboundedSender<(Vec<u8>, OwnedSemaphorePermit)>,
    room: Arc<Semaphore>,
}

impl Input {
    pub fn new(mut to: impl AsyncWrite + Send + Unpin + 'static) -> Self {
        let (lines, mut waiting) = mpsc::unbounded_channel::<(Vec<u8>, _)>();
        tokio::spawn(async move {
            while let Some((line, _room)) = waiting.recv().await {
                if to.write_all(&line).await.is_err() || to.flush().await.is_err() {
                    break;
                }
            }
        });
        Self {
            lines,
            room: Arc::new(Semaphore::new(MAX_WAITING)),
        }
    }

    /// An error when it is closed, or when more than [`MAX_WAITING`] bytes
    /// wait already: the agent has stopped reading.
    pub fn send(&self, line: Vec<u8>) -> io::Result<()> {
        let takes = (line.len() + LINE).min(self.room.available_permits());
        if takes == 0 {
            return Err(io::Error::other("the agent doesn't read what it is told"));
        }
        let room = self.room.clone().try_acquire_many_owned(takes as u32);
        let room = room.map_err(io::Error::other)?;
        self.lines
            .send((line, room))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    fn event(text: &str) -> HarnessEvent {
        HarnessEvent::PromptSuggestion(text.into())
    }

    /// Reads lines until one has to wait.
    async fn read_all(events: &EventSender, lines: &mut Lines<&[u8]>) -> usize {
        let mut read = 0;
        loop {
            let line = tokio::select! {
                biased;
                line = events.next_line(lines) => line.unwrap(),
                () = std::future::ready(()) => return read,
            };
            let Some(line) = line else { return read };
            events.send(event(&line));
            events.end_of_line(line.len());
            read += 1;
        }
    }

    #[tokio::test]
    async fn an_agent_waits_for_the_core() {
        let text = format!("{}\n", "x".repeat(1000)).repeat(100);
        let mut lines = Lines::new(text.as_bytes(), 1000);
        let (sender, mut events) = with_room(10 * (1000 + LINE));
        assert_eq!(read_all(&sender, &mut lines).await, 10);
        assert_eq!(read_all(&sender, &mut lines).await, 0);
        // Three are taken, the first two to the end of their lines.
        for _ in 0..3 {
            assert!(events.recv().await.is_some());
        }
        assert_eq!(read_all(&sender, &mut lines).await, 2);
        // With the core gone nothing waits for it.
        drop(events);
        assert_eq!(read_all(&sender, &mut lines).await, 88);
    }

    #[tokio::test]
    async fn a_line_longer_than_the_room_is_taken_alone() {
        let text = format!("{}\nnext\n", "x".repeat(5000));
        let mut lines = Lines::new(text.as_bytes(), 5000);
        let (sender, mut events) = with_room(100);
        assert_eq!(read_all(&sender, &mut lines).await, 1);
        drop(sender.clone());
        assert!(!events.is_empty());
        assert!(events.recv().await.is_some());
        // Its end is seen on the way to the next event.
        tokio::select! {
            biased;
            _ = events.recv() => panic!("there is no other"),
            () = std::future::ready(()) => {}
        }
        assert!(events.is_empty());
        assert_eq!(read_all(&sender, &mut lines).await, 1);
        drop(sender);
        assert!(events.recv().await.is_some());
        assert!(events.recv().await.is_none());
    }

    #[tokio::test]
    async fn nobody_waits_for_an_agent_to_read() {
        let (ours, mut agent) = tokio::io::duplex(1 << 20);
        let input = Input::new(ours);
        let half = MAX_WAITING / 2;
        for _ in 0..2 {
            input.send(vec![b'x'; half]).unwrap();
        }
        assert!(input.send(b"more".to_vec()).is_err());
        // It is closed at the end, with all of it written.
        let read = tokio::spawn(async move {
            let mut all = Vec::new();
            agent.read_to_end(&mut all).await.unwrap();
            all.len()
        });
        drop(input);
        assert_eq!(read.await.unwrap(), 2 * half);

        let (ours, agent) = tokio::io::duplex(10);
        let input = Input::new(ours);
        drop(agent);
        while input.send(b"x".to_vec()).is_ok() {
            tokio::task::yield_now().await;
        }
    }
}
