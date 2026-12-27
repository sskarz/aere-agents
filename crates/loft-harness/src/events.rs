// Changed for Aere Agents.
//! What a session tells the core, in order, and how much of it may wait.

use crate::HarnessEvent;
use crate::process::Lines;
use std::sync::Arc;
use tokio::io::AsyncRead;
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
    ) -> std::io::Result<Option<String>> {
        // Never closed.
        drop(self.room.acquire().await);
        lines.next_line().await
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(events.recv().await.is_some());
        // Its end is seen on the way to the next event.
        tokio::select! {
            biased;
            _ = events.recv() => panic!("there is no other"),
            () = std::future::ready(()) => {}
        }
        assert_eq!(read_all(&sender, &mut lines).await, 1);
        drop(sender);
        assert!(events.recv().await.is_some());
        assert!(events.recv().await.is_none());
    }
}
