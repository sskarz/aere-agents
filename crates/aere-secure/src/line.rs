use std::fmt;

use aere_wire::{MAX_LINE_BYTES, MAX_STRANGER_BYTES};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::{Buf as _, BytesMut};
use chacha20poly1305::aead::AeadInOut as _;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit as _, Nonce, Tag};
use hkdf::Hkdf;
use sha2::{Digest as _, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize as _, Zeroizing};

/// The line's own version, apart from [`aere_wire::VERSION`]: how the keys are made and what a frame looks like.
const SPOKEN: u8 = 1;
const MAGIC: &[u8] = b"AEREDIRECT";
const OPENING_BYTES: usize = MAGIC.len() + 1 + 32;
const LENGTH_BYTES: usize = 4;
/// The channel and the kind, before what a frame carries.
const HEAD_BYTES: usize = 2;
const TAG_BYTES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Dials,
    Listens,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// The machine that dialled is the client.
    Asks = 0,
    /// The machine that listened is the client.
    Back = 1,
    /// Who is there, before anything else ([`aere_wire::DirectWord`]).
    Word = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// One line of that channel, as on an SSH connection, without its newline.
    Line = 0,
    /// That channel is over; the other one goes on. A new handshake may follow.
    End = 1,
    /// The client begins on that channel: what was under way there before is over. It carries a number of its own, which the other
    /// side sends back, so that a late answer to the use before isn't taken for this one's.
    Begin = 2,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub channel: Channel,
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

/// What it carries may be a chat.
impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (channel, kind) = (self.channel, self.kind);
        write!(f, "{channel:?} {kind:?}, {} bytes", self.payload.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("something else than Aere answers there")]
    NotAere,
    #[error("an Aere that speaks version {0} of the line")]
    OtherVersion(u8),
    /// Changed on the way, or not from the same sender.
    #[error("a frame that doesn't open")]
    Broken,
    #[error("a frame that is too long")]
    TooLong,
}

/// The encrypted line between two machines that talk to each other directly, without SSH. Only the bytes: it has no socket.
///
/// 1. The one that dials sends "AEREDIRECT", a version and a key made for this line only. The other answers with the same, and says
///    nothing at all to anyone who doesn't begin like that.
/// 2. Both make two keys of it, one for each direction. Everything after that is sealed with a counter: a frame that was changed,
///    repeated, left out or moved doesn't open, and the line is over.
/// 3. Nobody has proved who they are yet. The greeting does that inside the line, and signs [`SecureLine::binding`].
pub struct SecureLine {
    side: Side,
    /// Gone once the keys are made: a line that was recorded can't be opened later with what is still in memory.
    own: Option<StaticSecret>,
    opening: [u8; OPENING_BYTES],
    keys: Option<Keys>,
    binding: Option<String>,
    sent: u64,
    received: u64,
    buffer: BytesMut,
    /// A long frame went through it.
    has_grown: bool,
    problem: Option<Problem>,
    is_trusted: bool,
}

struct Keys {
    send: ChaCha20Poly1305,
    receive: ChaCha20Poly1305,
}

impl SecureLine {
    pub fn new(side: Side) -> Self {
        Self::with_secret(side, StaticSecret::from(*crate::random()))
    }

    pub(crate) fn with_secret(side: Side, own: StaticSecret) -> Self {
        let mut opening = [0; OPENING_BYTES];
        opening[..MAGIC.len()].copy_from_slice(MAGIC);
        opening[MAGIC.len()] = SPOKEN;
        opening[MAGIC.len() + 1..].copy_from_slice(PublicKey::from(&own).as_bytes());
        Self {
            side,
            own: Some(own),
            opening,
            keys: None,
            binding: None,
            sent: 0,
            received: 0,
            buffer: BytesMut::new(),
            has_grown: false,
            problem: None,
            is_trusted: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_room(&mut self, bytes: usize) -> bool {
        self.buffer.try_reclaim(bytes)
    }

    /// The one that dials sends this first.
    pub fn opening(&self) -> &[u8] {
        &self.opening
    }

    pub fn is_open(&self) -> bool {
        self.keys.is_some() && self.problem.is_none()
    }

    /// What both greetings on this line sign: a hash of both keys, in the same order on both sides. `None`: the keys aren't there yet.
    pub fn binding(&self) -> Option<&str> {
        self.binding.as_deref()
    }

    /// The other side is known by now: whole chats may come. Until then it can't make this one keep much.
    pub fn trust(&mut self) {
        self.is_trusted = true;
    }

    /// Takes what came in. The answer, if there is one, is to be sent at once. Then read the frames with [`Self::next_frame`] before more
    /// is taken: that way there is never more kept here than one frame and one piece from the socket.
    pub fn take(&mut self, bytes: &[u8]) -> Result<Option<&[u8]>, Problem> {
        if let Some(problem) = self.problem {
            return Err(problem);
        }
        self.buffer.extend_from_slice(bytes);
        if self.keys.is_some() {
            return Ok(None);
        }
        let is_agreed = self.agree().map_err(|problem| self.ends(problem))?;
        Ok((is_agreed && self.side == Side::Listens).then_some(&self.opening))
    }

    /// The next frame, one at a time: what one of them says may make the line trusted for the one after it. `None`: not all of it is
    /// here. After a problem nothing more is read or sealed.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, Problem> {
        if let Some(problem) = self.problem {
            return Err(problem);
        }
        loop {
            match self.read().map_err(|problem| self.ends(problem))? {
                Read::Frame(frame) => return Ok(Some(frame)),
                // From a newer Aere: skipped, as everywhere on this wire.
                Read::Unknown => {}
                Read::NotAllHere => {
                    // A long chat went through: its room isn't kept for the short lines that follow.
                    if self.buffer.is_empty() && std::mem::take(&mut self.has_grown) {
                        self.buffer = BytesMut::new();
                    }
                    return Ok(None);
                }
            }
        }
    }

    /// The bytes to send. `None`: the line isn't open, or `payload` is longer than a line may be.
    pub fn seal(&mut self, channel: Channel, kind: FrameKind, payload: &[u8]) -> Option<Vec<u8>> {
        let keys = self.keys.as_ref()?;
        if self.problem.is_some() || payload.len() > MAX_LINE_BYTES || self.sent == u64::MAX {
            return None;
        }
        let count = HEAD_BYTES + payload.len() + TAG_BYTES;
        let length = u32::try_from(count).ok()?.to_be_bytes();
        let mut bytes = Vec::with_capacity(LENGTH_BYTES + count);
        bytes.extend_from_slice(&length);
        bytes.extend_from_slice(&[channel as u8, kind as u8]);
        bytes.extend_from_slice(payload);
        let plain = &mut bytes[LENGTH_BYTES..];
        let tag = keys
            .send
            .encrypt_inout_detached(&nonce(self.sent), &length, plain.into())
            .ok()?;
        bytes.extend_from_slice(&tag);
        self.sent += 1;
        Some(bytes)
    }

    fn ends(&mut self, problem: Problem) -> Problem {
        self.problem = Some(problem);
        self.buffer = BytesMut::new();
        self.keys = None;
        self.own = None;
        problem
    }

    /// `false`: not all of the other side's opening is here yet.
    fn agree(&mut self) -> Result<bool, Problem> {
        // The first wrong byte is enough: a web server's answer isn't waited for.
        let start = self.buffer.len().min(MAGIC.len());
        if self.buffer[..start] != MAGIC[..start] {
            return Err(Problem::NotAere);
        }
        if let Some(&version) = self.buffer.get(MAGIC.len())
            && version != SPOKEN
        {
            return Err(Problem::OtherVersion(version));
        }
        if self.buffer.len() < OPENING_BYTES {
            return Ok(false);
        }
        let theirs = self.buffer.split_to(OPENING_BYTES);
        let mut key = [0; 32];
        key.copy_from_slice(&theirs[MAGIC.len() + 1..]);
        let own = self.own.take().ok_or(Problem::Broken)?;
        let secret = own.diffie_hellman(&PublicKey::from(key));
        // A key with which the secret is the same whoever computes it.
        if !secret.was_contributory() {
            return Err(Problem::Broken);
        }
        // First what the one that dialled said, on both sides.
        let (first, second): (&[u8], &[u8]) = match self.side {
            Side::Dials => (&self.opening, &theirs),
            Side::Listens => (&theirs, &self.opening),
        };
        let both = Sha256::new()
            .chain_update(first)
            .chain_update(second)
            .finalize();
        // As `new` does, which would leave what both keys are made of in memory.
        let (mut source, made) = Hkdf::<Sha256>::extract(Some(&both), secret.as_bytes());
        source.as_mut_slice().zeroize();
        let key = |from: &str| {
            let mut key = Zeroizing::new([0; 32]);
            let words = format!("aere-direct from the one that {from}");
            made.expand(words.as_bytes(), &mut *key)
                .map_err(|_| Problem::Broken)?;
            Ok(ChaCha20Poly1305::new((&*key).into()))
        };
        let (dialled, listened) = (key("dialled")?, key("listened")?);
        let (send, receive) = match self.side {
            Side::Dials => (dialled, listened),
            Side::Listens => (listened, dialled),
        };
        self.keys = Some(Keys { send, receive });
        self.binding = Some(STANDARD.encode(both));
        Ok(true)
    }

    fn read(&mut self) -> Result<Read, Problem> {
        let Some(keys) = &self.keys else {
            return Ok(Read::NotAllHere);
        };
        let Some(length) = self.buffer.first_chunk::<LENGTH_BYTES>().copied() else {
            return Ok(Read::NotAllHere);
        };
        let count = u32::from_be_bytes(length) as usize;
        if count < HEAD_BYTES + TAG_BYTES {
            return Err(Problem::Broken);
        }
        let most = if self.is_trusted {
            MAX_LINE_BYTES + HEAD_BYTES
        } else {
            MAX_STRANGER_BYTES
        };
        if count > most + TAG_BYTES {
            return Err(Problem::TooLong);
        }
        self.has_grown |= count > MAX_STRANGER_BYTES;
        if self.buffer.len() < LENGTH_BYTES + count {
            return Ok(Read::NotAllHere);
        }
        let sealed = &mut self.buffer[LENGTH_BYTES..LENGTH_BYTES + count];
        let (plain, tag) = sealed.split_at_mut(count - TAG_BYTES);
        let tag = Tag::try_from(&*tag).map_err(|_| Problem::Broken)?;
        keys.receive
            .decrypt_inout_detached(&nonce(self.received), &length, (&mut *plain).into(), &tag)
            .map_err(|_| Problem::Broken)?;
        self.received = self.received.checked_add(1).ok_or(Problem::Broken)?;
        let channel = match plain[0] {
            0 => Some(Channel::Asks),
            1 => Some(Channel::Back),
            2 => Some(Channel::Word),
            _ => None,
        };
        let kind = match plain[1] {
            0 => Some(FrameKind::Line),
            1 => Some(FrameKind::End),
            2 => Some(FrameKind::Begin),
            _ => None,
        };
        let read = match (channel, kind) {
            (Some(channel), Some(kind)) => Read::Frame(Frame {
                channel,
                kind,
                payload: plain[HEAD_BYTES..].to_vec(),
            }),
            _ => Read::Unknown,
        };
        self.buffer.advance(LENGTH_BYTES + count);
        Ok(read)
    }
}

enum Read {
    NotAllHere,
    /// A channel or a kind that this version doesn't know.
    Unknown,
    Frame(Frame),
}

/// The counter. Each direction has a key of its own, so none is ever used twice with the same one.
fn nonce(count: u64) -> Nonce {
    let mut bytes = [0; 12];
    bytes[4..].copy_from_slice(&count.to_le_bytes());
    bytes.into()
}
