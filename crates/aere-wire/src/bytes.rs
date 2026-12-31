//! Plain bytes between two of the person's machines, beside the chats and on the same encrypted line: a terminal, the other one's screen.
//! Nothing is opened to the network for them. Several streams run at once, whoever sends waits while the other side is slow, and each
//! direction ends by itself.
//!
//! What a stream is for is its [`BytesKind`], and each kind is allowed or not at the machine where it is opened, whatever else a connected
//! machine may do: a terminal and the screen by a yes given there ([`crate::GrantState`]), agents' `ssh` by that machine's rule
//! ([`crate::WorkRule`], which starts at asking in the chat, on the other machine). Whoever has the [`Desk`] there looks at every message, not only at the first.
//!
//! (The sites of other machines, [`crate::PortMessage`], are older and stay as they are.)

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::Bytes;

/// What a stream is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BytesKind {
    Terminal,
    Screen,
    /// An agent's `ssh` ([`crate::WorkOpening`]).
    Ssh,
}

impl BytesKind {
    pub const ALL: [Self; 3] = [Self::Terminal, Self::Screen, Self::Ssh];

    /// As it is on the line. (A word there and no enum: a newer Aere may say another.)
    pub fn name(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Screen => "screen",
            Self::Ssh => "ssh",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// How much of one stream may be under way. A terminal's little: what the person types is answered behind it.
    pub fn window(self) -> usize {
        match self {
            Self::Terminal => 128 * 1024,
            Self::Screen => 1024 * 1024,
            Self::Ssh => 512 * 1024,
        }
    }
}

/// What either side says about one stream.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BytesMessage {
    /// Only from the one that opens it, first. `kind`: [`BytesKind::name`]. `what`: what to open, as the kind's own JSON.
    Open { kind: String, what: String },
    Bytes {
        #[serde(rename = "_0")]
        bytes: Bytes,
    },
    /// Something of the kind's own that isn't part of the bytes (the size of a window), as JSON. In order with them.
    Word {
        #[serde(rename = "_0")]
        word: String,
    },
    /// This much of what it was sent is through, so as much more may come.
    Took {
        #[serde(rename = "_0")]
        count: i64,
    },
    /// Nothing more comes from this side. `problem`: the stream is over, in both directions.
    Shut {
        #[serde(skip_serializing_if = "Option::is_none")]
        problem: Option<BytesProblem>,
    },
}

impl BytesMessage {
    /// What it takes of the room.
    fn size(&self) -> usize {
        match self {
            Self::Bytes { bytes } => bytes.0.len(),
            Self::Word { word } => word.len(),
            Self::Open { .. } | Self::Took { .. } | Self::Shut { .. } => 0,
        }
    }
}

/// What is typed in a terminal may be a password.
impl fmt::Debug for BytesMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { kind, .. } => write!(f, "open {}", crate::prefix(kind, 40).escape_debug()),
            Self::Bytes { bytes } => bytes.fmt(f),
            Self::Word { word } => write!(f, "a word of {}", word.len()),
            Self::Took { count } => write!(f, "took {count}"),
            Self::Shut { problem } => write!(f, "shut {problem:?}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BytesProblem {
    /// The person at that machine hasn't allowed this one this, or not any more.
    NotAllowed,
    /// Not something that can be opened, or it didn't work.
    Refused,
    /// As many as there may be are open there.
    TooMany,
    /// Somebody at that machine pressed Stop, a moment ago.
    Stopped,
    /// What it was opened for isn't there (any more).
    NothingThere,
    /// Also one that a newer Aere may say.
    Lost,
}

impl<'de> Deserialize<'de> for BytesProblem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "notAllowed" => Self::NotAllowed,
            "refused" => Self::Refused,
            "tooMany" => Self::TooMany,
            "stopped" => Self::Stopped,
            "nothingThere" => Self::NothingThere,
            _ => Self::Lost,
        })
    }
}

/// What the [`Desk`] tells whoever has it about one stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// (Where streams are opened) A new one. Whoever doesn't want it says so with [`Desk::fail`].
    Opened {
        kind: BytesKind,
        what: String,
    },
    /// They count against the sender's room until [`Desk::took`].
    Bytes(Bytes),
    Word(String),
    /// There is room again after there was none.
    Room,
    /// The other side has said all it had to say. This one may go on.
    Finished,
    /// Both sides are done, or it broke. Nothing more comes. Not after [`Desk::end`].
    Ended(Option<BytesProblem>),
}

/// One end of a stream.
#[derive(Debug)]
struct End {
    kind: BytesKind,
    /// Sent, and not through there.
    under_way: usize,
    /// Came in, and not through here.
    untaken: usize,
    /// What waits for room.
    queue: VecDeque<BytesMessage>,
    words: usize,
    said_shut: bool,
    heard_shut: bool,
    wants_room: bool,
}

impl End {
    fn new(kind: BytesKind) -> Self {
        Self {
            kind,
            under_way: 0,
            untaken: 0,
            queue: VecDeque::new(),
            words: 0,
            said_shut: false,
            heard_shut: false,
            wants_room: false,
        }
    }
}

/// All streams of one connection, on either side of it. It has no line itself: what it wants said is in [`Desk::said`], and what is new in
/// [`Desk::heard`]. Look at both after each call.
#[derive(Debug, Default)]
pub struct Desk {
    ends: BTreeMap<i64, End>,
    last: i64,
    said: Vec<(i64, BytesMessage)>,
    heard: Vec<(i64, Heard)>,
}

impl Desk {
    /// Streams one device may have open together.
    pub const MAX_STREAMS: usize = 32;
    /// What travels in one line, so that a chat's next words fit between two.
    pub const MAX_PIECE: usize = 32 * 1024;
    pub const MAX_WORD: usize = 16 * 1024;
    /// Words that wait for room on one stream. More, and nobody is listening there.
    pub const MAX_WAITING_WORDS: usize = 512;
    /// For all streams of a connection together. One that has nothing under way may always send a piece.
    pub const LINE_WINDOW: usize = 1536 * 1024;

    pub fn said(&mut self) -> Vec<(i64, BytesMessage)> {
        std::mem::take(&mut self.said)
    }

    pub fn heard(&mut self) -> Vec<(i64, Heard)> {
        std::mem::take(&mut self.heard)
    }

    pub fn count(&self) -> usize {
        self.ends.len()
    }

    pub fn has(&self, kind: BytesKind) -> bool {
        self.ends.values().any(|end| end.kind == kind)
    }

    pub fn is_open(&self, stream: i64) -> bool {
        self.ends.contains_key(&stream)
    }

    // Opening

    /// Opens one on the other side, and answers its number. It can be written to at once.
    pub fn open(&mut self, kind: BytesKind, what: &impl Serialize) -> i64 {
        self.last += 1;
        self.ends.insert(self.last, End::new(kind));
        let (kind, what) = (kind.name().to_owned(), as_text(what));
        self.said
            .push((self.last, BytesMessage::Open { kind, what }));
        self.last
    }

    /// The other side opened one, or says something about one that is open. `may`: whether the person here allows that device this kind now.
    pub fn hear_opener(
        &mut self,
        stream: i64,
        message: BytesMessage,
        may: impl Fn(BytesKind) -> bool,
    ) {
        let BytesMessage::Open { kind, what } = message else {
            match self.ends.get(&stream) {
                Some(end) if !may(end.kind) => self.fail(stream, BytesProblem::NotAllowed),
                Some(_) => self.hear(stream, message),
                None => {}
            }
            return;
        };
        if self.ends.contains_key(&stream) {
            return;
        }
        let kind = BytesKind::named(&kind)
            .filter(|_| what.len() <= Self::MAX_WORD && self.ends.len() < Self::MAX_STREAMS);
        let problem = match kind {
            None => BytesProblem::Refused,
            Some(kind) if !may(kind) => BytesProblem::NotAllowed,
            Some(kind) => {
                self.ends.insert(stream, End::new(kind));
                return self.heard.push((stream, Heard::Opened { kind, what }));
            }
        };
        let problem = Some(problem);
        self.said.push((stream, BytesMessage::Shut { problem }));
    }

    // Saying something

    /// Bytes currently in flight on `stream`.
    /// On the shared wire (`RemoteBytes.swift`), `Took` carries an untagged byte count, so `Word` auto-acks share
    /// `under_way` with `Bytes` to stay compatible with existing iPhone/Mac Swift peers.
    pub fn stream_under_way(&self, stream: i64) -> usize {
        self.ends.get(&stream).map_or(0, |end| end.under_way)
    }

    /// Bytes queued on `stream` waiting for window room.
    pub fn stream_waiting(&self, stream: i64) -> usize {
        self.ends
            .get(&stream)
            .map_or(0, |end| end.queue.iter().map(BytesMessage::size).sum())
    }

    /// Number of `Word` messages currently queued on `stream` waiting for window room.
    pub fn stream_words_waiting(&self, stream: i64) -> usize {
        self.ends.get(&stream).map_or(0, |end| end.words)
    }

    /// Raw `Bytes` payload bytes queued on `stream` waiting for window room (excludes queued `Word` messages).
    pub fn stream_bytes_waiting(&self, stream: i64) -> usize {
        self.ends.get(&stream).map_or(0, |end| {
            end.queue
                .iter()
                .filter_map(|msg| match msg {
                    BytesMessage::Bytes { bytes } => Some(bytes.0.len()),
                    _ => None,
                })
                .sum()
        })
    }

    /// Drop queued unsent byte chunks on `stream` (used immediately before `ScreenWord::Stopped`).
    pub fn drop_waiting(&mut self, stream: i64) {
        if let Some(end) = self.ends.get_mut(&stream) {
            end.queue
                .retain(|message| !matches!(message, BytesMessage::Bytes { .. }));
        }
    }

    /// What is sent while there is no room waits here, so nothing gets lost; but it takes memory. [`Heard::Room`] says when there is.
    pub fn has_room(&mut self, stream: i64) -> bool {
        let line = self.under_way();
        let Some(end) = self.ends.get_mut(&stream).filter(|end| !end.said_shut) else {
            return false;
        };
        let has = end.queue.is_empty() && may_go(end, line);
        end.wants_room |= !has;
        has
    }

    pub fn send(&mut self, stream: i64, bytes: &[u8]) {
        let Some(end) = self.ends.get_mut(&stream).filter(|end| !end.said_shut) else {
            return;
        };
        let pieces = bytes.chunks(Self::MAX_PIECE);
        end.queue.extend(pieces.map(|piece| BytesMessage::Bytes {
            bytes: piece.to_vec().into(),
        }));
        self.flow(stream);
    }

    /// Nothing for one that is too long: a word is a few numbers or a name.
    pub fn say(&mut self, stream: i64, word: &impl Serialize) {
        let word = as_text(word);
        let Some(end) = self.ends.get_mut(&stream).filter(|end| !end.said_shut) else {
            return;
        };
        if word.len() > Self::MAX_WORD {
            return;
        }
        if end.words >= Self::MAX_WAITING_WORDS {
            return self.fail(stream, BytesProblem::Refused);
        }
        end.words += 1;
        end.queue.push_back(BytesMessage::Word { word });
        self.flow(stream);
    }

    /// Nothing more comes from here. After what was sent before.
    pub fn finish(&mut self, stream: i64) {
        let Some(end) = self.ends.get_mut(&stream).filter(|end| !end.said_shut) else {
            return;
        };
        end.said_shut = true;
        end.queue.push_back(BytesMessage::Shut { problem: None });
        self.flow(stream);
    }

    /// Over at once, in both directions. Whoever calls it isn't told.
    pub fn end(&mut self, stream: i64, problem: BytesProblem) {
        if self.ends.remove(&stream).is_some() {
            let problem = Some(problem);
            self.said.push((stream, BytesMessage::Shut { problem }));
        }
    }

    /// Something is wrong with it: both sides hear.
    pub fn fail(&mut self, stream: i64, problem: BytesProblem) {
        if self.is_open(stream) {
            self.end(stream, problem);
            self.heard.push((stream, Heard::Ended(Some(problem))));
        }
    }

    /// These bytes of [`Heard::Bytes`] are where they belong.
    pub fn took(&mut self, stream: i64, count: usize) {
        let Some(end) = self.ends.get_mut(&stream) else {
            return;
        };
        let count = count.min(end.untaken);
        if count > 0 {
            end.untaken -= count;
            let count = i64::try_from(count).unwrap_or(i64::MAX);
            self.said.push((stream, BytesMessage::Took { count }));
        }
    }

    /// The person took back their yes: those of that kind are over at once.
    pub fn end_all(&mut self, kind: BytesKind, problem: BytesProblem) {
        let of_it = self.ends.iter().filter(|(_, end)| end.kind == kind);
        for stream in of_it.map(|(stream, _)| *stream).collect::<Vec<_>>() {
            self.fail(stream, problem);
        }
    }

    /// The connection is gone: nothing can be said any more.
    pub fn line_ended(&mut self) {
        self.said.clear();
        for stream in std::mem::take(&mut self.ends).into_keys() {
            let lost = Heard::Ended(Some(BytesProblem::Lost));
            self.heard.push((stream, lost));
        }
    }

    fn under_way(&self) -> usize {
        self.ends.values().map(|end| end.under_way).sum()
    }

    fn flow(&mut self, stream: i64) {
        loop {
            let line = self.under_way();
            let Some(end) = self.ends.get_mut(&stream) else {
                return;
            };
            let next = end.queue.front();
            let goes = next
                .is_some_and(|next| matches!(next, BytesMessage::Shut { .. }) || may_go(end, line));
            if let Some(next) = end.queue.pop_front_if(|_| goes) {
                end.under_way += next.size();
                end.words -= usize::from(matches!(next, BytesMessage::Word { .. }));
                self.said.push((stream, next));
                continue;
            }
            if end.said_shut && end.heard_shut && end.queue.is_empty() {
                self.ends.remove(&stream);
                self.heard.push((stream, Heard::Ended(None)));
            } else if end.wants_room && !end.said_shut && end.queue.is_empty() && may_go(end, line)
            {
                end.wants_room = false;
                self.heard.push((stream, Heard::Room));
            }
            return;
        }
    }

    // Hearing something

    /// About one that was opened from here.
    pub fn hear(&mut self, stream: i64, message: BytesMessage) {
        let Some(end) = self.ends.get_mut(&stream) else {
            return;
        };
        let size = message.size();
        match message {
            BytesMessage::Open { .. } => {}
            BytesMessage::Took { count } => {
                // A count it can't have taken changes nothing for the worse.
                let count = usize::try_from(count).unwrap_or(0);
                end.under_way = end.under_way.saturating_sub(count);
                // Others may have waited for room on the line.
                for stream in self.ends.keys().copied().collect::<Vec<_>>() {
                    self.flow(stream);
                }
            }
            BytesMessage::Shut {
                problem: Some(problem),
            } => {
                self.ends.remove(&stream);
                self.heard.push((stream, Heard::Ended(Some(problem))));
            }
            BytesMessage::Shut { problem: None } => {
                if !std::mem::replace(&mut end.heard_shut, true) {
                    self.heard.push((stream, Heard::Finished));
                    self.flow(stream);
                }
            }
            BytesMessage::Bytes { .. } | BytesMessage::Word { .. } if end.heard_shut => {}
            BytesMessage::Bytes { .. } | BytesMessage::Word { .. } => {
                end.untaken += size;
                // It doesn't wait for its room: it would fill this machine's memory.
                if size > Self::MAX_PIECE || end.untaken > end.kind.window() + 2 * Self::MAX_PIECE {
                    return self.fail(stream, BytesProblem::Refused);
                }
                match message {
                    BytesMessage::Bytes { bytes } => {
                        self.heard.push((stream, Heard::Bytes(bytes)));
                    }
                    BytesMessage::Word { word } => {
                        self.heard.push((stream, Heard::Word(word)));
                        self.took(stream, size);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// `line`: what all streams of the connection have under way.
fn may_go(end: &End, line: usize) -> bool {
    end.under_way == 0 || end.under_way < end.kind.window() && line < Desk::LINE_WINDOW
}

fn as_text(value: &impl Serialize) -> String {
    String::from_utf8(crate::line(value)).unwrap_or_default()
}
