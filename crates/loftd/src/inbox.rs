//! What a program on the socket sends: a length of four bytes, then so much
//! JSON. An agent's programs together have [`MAX_AGENT_FRAME_LEN`] bytes on
//! the way or being read, and nothing as large as its message may turn into
//! once it is read.

use bytes::Bytes;
use loft_protocol::MAX_AGENT_FRAME_LEN;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How long an agent's message may take from its first byte to its last.
const MESSAGE_TIME: Duration = Duration::from_secs(30);
/// The most values an agent's message may hold. Each takes many times the
/// room of the byte or two it may be written with.
const MAX_VALUES: usize = 100_000;

/// Read one message, `longest` bytes at most.
pub(crate) async fn message<R: AsyncRead + Unpin>(
    from: &mut R,
    longest: usize,
) -> io::Result<Vec<u8>> {
    let length = length(from, longest).await?;
    rest(from, length).await
}

async fn length<R: AsyncRead + Unpin>(from: &mut R, longest: usize) -> io::Result<usize> {
    let length = from.read_u32().await? as usize;
    if length > longest {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(length)
}

async fn rest<R: AsyncRead + Unpin>(from: &mut R, length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes).await?;
    Ok(bytes)
}

/// The messages of one connection.
pub(crate) struct Inbox<R> {
    from: R,
    longest: usize,
    /// An agent's: shared by its connections.
    room: Option<Arc<Semaphore>>,
}

/// A message, and its place until it is dropped.
struct Held {
    bytes: Vec<u8>,
    _room: OwnedSemaphorePermit,
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl<R: AsyncRead + Unpin> Inbox<R> {
    pub(crate) fn of_the_app(from: R) -> Self {
        Self {
            from,
            longest: loft_protocol::MAX_FRAME_LEN,
            room: None,
        }
    }

    /// `room` has [`MAX_AGENT_FRAME_LEN`] places.
    pub(crate) fn of_an_agent(from: R, room: Arc<Semaphore>) -> Self {
        Self {
            from,
            longest: MAX_AGENT_FRAME_LEN,
            room: Some(room),
        }
    }

    /// An error ends the connection. Not to be dropped before it is done.
    pub(crate) async fn next(&mut self) -> io::Result<Bytes> {
        let length = length(&mut self.from, self.longest).await?;
        let Some(room) = &self.room else {
            return Ok(rest(&mut self.from, length).await?.into());
        };
        let room = room.clone().acquire_many_owned(length as u32).await;
        let room = room.map_err(io::Error::other)?;
        let bytes = tokio::time::timeout(MESSAGE_TIME, rest(&mut self.from, length)).await??;
        if holds_too_much(&bytes) {
            return Err(io::Error::other("more values than a message holds"));
        }
        Ok(Bytes::from_owner(Held { bytes, _room: room }))
    }
}

/// Whether `json` has more than [`MAX_VALUES`]. All but the first come after
/// a comma, or first in a list or an object: none of these in a text.
fn holds_too_much(json: &[u8]) -> bool {
    let (mut in_text, mut escaped, mut values) = (false, false, 1);
    for byte in json {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = in_text,
            b'"' => in_text = !in_text,
            b',' | b'[' | b'{' if !in_text => values += 1,
            _ => {}
        }
    }
    values > MAX_VALUES
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt as _;

    fn framed(text: &str) -> Vec<u8> {
        let mut all = (text.len() as u32).to_be_bytes().to_vec();
        all.extend(text.as_bytes());
        all
    }

    fn agents() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(MAX_AGENT_FRAME_LEN))
    }

    #[tokio::test]
    async fn messages_come_whole_and_none_too_long() {
        let sent = [framed("one"), framed(""), framed("two")].concat();
        let mut app = Inbox::of_the_app(sent.as_slice());
        let mut agent = Inbox::of_an_agent(sent.as_slice(), agents());
        for expected in ["one", "", "two"] {
            assert_eq!(app.next().await.unwrap(), expected);
            assert_eq!(agent.next().await.unwrap(), expected);
        }
        assert!(app.next().await.is_err() && agent.next().await.is_err());

        let long = (MAX_AGENT_FRAME_LEN as u32 + 1).to_be_bytes();
        let refused = Inbox::of_an_agent(&long[..], agents()).next().await;
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(message(&mut framed("four").as_slice(), 3).await.is_err());
    }

    /// Two connections of one agent: the second message is read once the
    /// first is done with.
    #[tokio::test]
    async fn an_agents_messages_share_their_room() {
        let room = agents();
        let large = framed(&"x".repeat(MAX_AGENT_FRAME_LEN / 2 + 1));
        let mut one = Inbox::of_an_agent(large.as_slice(), room.clone());
        let mut other = Inbox::of_an_agent(large.as_slice(), room.clone());
        let first = one.next().await.unwrap();
        let mut second = Box::pin(other.next());
        assert!(futures::poll!(&mut second).is_pending());
        drop(first);
        drop(second.await.unwrap());
        assert_eq!(room.available_permits(), MAX_AGENT_FRAME_LEN);
    }

    #[tokio::test]
    async fn half_a_message_is_waited_for() {
        let (mut program, ours) = tokio::io::duplex(64);
        let mut inbox = Inbox::of_an_agent(ours, agents());
        let all = framed("whole");
        let mut next = Box::pin(inbox.next());
        program.write_all(&all[..6]).await.unwrap();
        assert!(futures::poll!(&mut next).is_pending());
        program.write_all(&all[6..]).await.unwrap();
        assert_eq!(next.await.unwrap(), "whole");
    }

    #[test]
    fn values_are_counted_outside_of_texts() {
        let many = format!("[0{}]", ",0".repeat(MAX_VALUES - 1));
        assert!(holds_too_much(many.as_bytes()));
        let deep = [r#"[[["#, r#"]]],"#].concat().repeat(MAX_VALUES / 4);
        assert!(holds_too_much(format!("[{deep}0]").as_bytes()));
        assert!(holds_too_much(r#"{"":"#.repeat(MAX_VALUES).as_bytes()));
        assert!(!holds_too_much(many.replacen(",0", "", 1).as_bytes()));
        let text = serde_json::to_string(&many).unwrap();
        assert!(!holds_too_much(text.as_bytes()));
        // A quote in a text doesn't end it, a backslash before its end does
        // no harm.
        let text = serde_json::to_string(&format!("\"{many}")).unwrap();
        assert!(!holds_too_much(text.as_bytes()));
        assert!(holds_too_much(format!(r#"["\\",{many}]"#).as_bytes()));
    }
}
