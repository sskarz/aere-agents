use std::collections::VecDeque;

use aere_wire::DirectWord;

use crate::line::{Channel, Frame, FrameKind, Problem, SecureLine, Side};

/// How often the other side may ask who is here, answer that, or begin a use, before it is known who it is. After that the line is over,
/// also for what this machine does on it. How many lines it says in a use isn't counted here: the [`crate::Gate`] refuses it, and then
/// the line has to be closed.
pub const MAX_STRANGER_ASKS: usize = 8;

/// One direct connection between two machines as the rest of Aere uses it: sealed ([`SecureLine`]), with room for both directions of
/// use at once. With [`Self::begin_use`] this machine is the client of the other; what the other one asks comes as [`Heard::Theirs`].
/// Each is what an SSH connection was: its own greeting, then its own lines. One can end and begin again while the other goes on.
///
/// Give it what the socket reads with [`Self::take`], then act on [`Self::next_heard`] until there is nothing, then send
/// [`Self::outgoing`]. While the socket doesn't take what is to be sent, don't read from it either: the other side could otherwise make
/// this one keep more and more.
pub struct DirectLine {
    side: Side,
    secure: SecureLine,
    out: Vec<u8>,
    heard: VecDeque<Heard>,
    peer: Option<String>,
    /// This machine uses the other. `number`: of this use.
    is_using: bool,
    number: u64,
    /// The other side has begun it too.
    is_begun: bool,
    /// The other machine has begun on its channel and hasn't ended it.
    is_answering: bool,
    asks: usize,
    is_over: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    /// The line can be used from now on.
    Opened,
    Word(DirectWord),
    /// An answer to what this machine asked.
    Ours(Said),
    /// What the other machine asks of this one.
    Theirs(Said),
    /// Once, after each use was told: close the socket. Not after [`DirectLine::close`].
    Over(Over),
}

#[derive(Clone, PartialEq, Eq)]
pub enum Said {
    Line(Vec<u8>),
    /// The other side ended this use, or the whole line is over.
    End,
}

/// What it says may be a chat.
impl std::fmt::Debug for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Line(line) => write!(f, "a line, {} bytes", line.len()),
            Self::End => f.write_str("the end"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    Closed,
    Broken(Problem),
    /// A stranger asked more than [`MAX_STRANGER_ASKS`] times.
    AsksTooMuch,
}

impl DirectLine {
    pub fn new(side: Side) -> Self {
        let secure = SecureLine::new(side);
        let out = match side {
            Side::Dials => secure.opening().to_vec(),
            Side::Listens => Vec::new(),
        };
        Self {
            side,
            secure,
            out,
            heard: VecDeque::new(),
            peer: None,
            is_using: false,
            number: 0,
            is_begun: false,
            is_answering: false,
            asks: 0,
            is_over: false,
        }
    }

    pub fn side(&self) -> Side {
        self.side
    }

    pub fn is_open(&self) -> bool {
        !self.is_over && self.secure.is_open()
    }

    pub fn binding(&self) -> Option<&str> {
        self.secure.binding()
    }

    /// By either machine.
    pub fn is_in_use(&self) -> bool {
        self.is_using || self.is_answering
    }

    /// The other machine's key, once a greeting on this line proved it.
    pub fn peer(&self) -> Option<&str> {
        self.peer.as_deref()
    }

    /// A greeting on this line proved that the other machine is `peer`, and it may come in, or this one was let in there. From now on it
    /// may send whole chats. `false`: this line is somebody else's already, so whoever says that must not get in.
    #[must_use]
    pub fn is_now(&mut self, peer: &str) -> bool {
        self.secure.trust();
        self.peer.get_or_insert_with(|| peer.to_owned()) == peer
    }

    /// What is to be sent now.
    pub fn outgoing(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    /// What came in. Then read all of [`Self::next_heard`].
    pub fn take(&mut self, bytes: &[u8]) {
        if self.is_over {
            return;
        }
        let was_open = self.secure.is_open();
        match self.secure.take(bytes) {
            Ok(answer) => {
                if let Some(answer) = answer {
                    self.out.extend_from_slice(answer);
                }
                if !was_open && self.secure.is_open() {
                    self.heard.push_back(Heard::Opened);
                }
            }
            Err(problem) => self.end(Over::Broken(problem)),
        }
    }

    /// One at a time: act on it before the next is read, since what it says may make the other side known.
    pub fn next_heard(&mut self) -> Option<Heard> {
        loop {
            if let Some(heard) = self.heard.pop_front() {
                return Some(heard);
            }
            if self.is_over {
                return None;
            }
            match self.secure.next_frame() {
                Ok(Some(frame)) => self.hear(frame),
                Ok(None) => return None,
                Err(problem) => self.end(Over::Broken(problem)),
            }
        }
    }

    /// The other side closed the socket, or it broke.
    pub fn socket_ended(&mut self) {
        self.end(Over::Closed);
    }

    /// Nobody here is told: whoever closes it knows. Send what is [`Self::outgoing`] still, then close the socket.
    pub fn close(&mut self) {
        self.is_over = true;
        self.is_using = false;
        self.is_answering = false;
        self.heard.clear();
    }

    pub fn say(&mut self, word: &DirectWord) {
        self.send(Channel::Word, FrameKind::Line, &aere_wire::line(word));
    }

    /// From now on this machine is the other's client on this line. `false`: it already is, or the line isn't open.
    #[must_use]
    pub fn begin_use(&mut self) -> bool {
        if !self.is_open() || self.is_using {
            return false;
        }
        self.is_using = true;
        self.number += 1;
        self.is_begun = false;
        let number = self.number.to_string();
        self.send(self.our_channel(), FrameKind::Begin, number.as_bytes());
        true
    }

    /// `false`: it wasn't sent. This machine isn't the other's client now, or the line is too long.
    pub fn ask(&mut self, line: &[u8]) -> bool {
        self.is_using && self.send(self.our_channel(), FrameKind::Line, line)
    }

    pub fn end_use(&mut self) {
        if std::mem::take(&mut self.is_using) {
            self.send(self.our_channel(), FrameKind::End, &[]);
        }
    }

    /// `false`: it wasn't sent. The other machine isn't asking anything now, or the line is too long.
    pub fn answer(&mut self, line: &[u8]) -> bool {
        self.is_answering && self.send(self.their_channel(), FrameKind::Line, line)
    }

    pub fn end_answering(&mut self) {
        if std::mem::take(&mut self.is_answering) {
            self.send(self.their_channel(), FrameKind::End, &[]);
        }
    }

    fn our_channel(&self) -> Channel {
        match self.side {
            Side::Dials => Channel::Asks,
            Side::Listens => Channel::Back,
        }
    }

    fn their_channel(&self) -> Channel {
        match self.side {
            Side::Dials => Channel::Back,
            Side::Listens => Channel::Asks,
        }
    }

    fn send(&mut self, channel: Channel, kind: FrameKind, payload: &[u8]) -> bool {
        if self.is_over {
            return false;
        }
        match self.secure.seal(channel, kind, payload) {
            Some(bytes) => {
                // A whole chat isn't copied where nothing else waits.
                if self.out.is_empty() {
                    self.out = bytes;
                } else {
                    self.out.extend_from_slice(&bytes);
                }
                true
            }
            None => false,
        }
    }

    fn hear(&mut self, frame: Frame) {
        let is_theirs = frame.channel == self.their_channel();
        if frame.channel == Channel::Word || is_theirs && frame.kind == FrameKind::Begin {
            self.asks += 1;
            if self.peer.is_none() && self.asks > MAX_STRANGER_ASKS {
                return self.end(Over::AsksTooMuch);
            }
        }
        let said = match frame.kind {
            FrameKind::Begin => return self.begin(&frame),
            FrameKind::Line => Said::Line(frame.payload),
            FrameKind::End => Said::End,
        };
        if frame.channel == Channel::Word {
            if let Said::Line(line) = said
                && let Some(word) = aere_wire::read_from_stranger(&line)
            {
                self.heard.push_back(Heard::Word(word));
            }
        } else if is_theirs {
            if self.is_answering {
                self.is_answering = said != Said::End;
                self.heard.push_back(Heard::Theirs(said));
            }
        } else if self.is_using && self.is_begun {
            self.is_using = said != Said::End;
            self.heard.push_back(Heard::Ours(said));
        }
    }

    fn begin(&mut self, frame: &Frame) {
        if frame.channel == self.our_channel() {
            if self.is_using && frame.payload == self.number.to_string().as_bytes() {
                self.is_begun = true;
            }
        } else if frame.channel == self.their_channel() && frame.payload.len() <= 20 {
            if self.is_answering {
                self.heard.push_back(Heard::Theirs(Said::End));
            }
            self.is_answering = true;
            self.send(frame.channel, FrameKind::Begin, &frame.payload);
        }
    }

    fn end(&mut self, why: Over) {
        if std::mem::replace(&mut self.is_over, true) {
            return;
        }
        if std::mem::take(&mut self.is_using) {
            self.heard.push_back(Heard::Ours(Said::End));
        }
        if std::mem::take(&mut self.is_answering) {
            self.heard.push_back(Heard::Theirs(Said::End));
        }
        self.heard.push_back(Heard::Over(why));
    }
}
