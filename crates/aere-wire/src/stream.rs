//! What the host said about one chat, for every device that looks at it. Each change is worked out once and numbered, whoever gets
//! it, so two devices always show the same; and the last ones are kept, so a device whose connection dropped asks for what it missed
//! instead of the whole chat.

use std::collections::{HashMap, VecDeque};

use crate::{Chat, ChatChange, Id, Mark};

#[derive(Debug)]
pub struct Stream {
    chat: Chat,
    changes: VecDeque<(ChatChange, usize)>,
    bytes: usize,
    max_bytes: usize,
}

impl Stream {
    /// More than this many changes would run by like a film: the whole chat is less work then.
    pub const MAX_MISSED: i64 = 50;
    /// About how much of what was said is kept. Past that a device is better off with the whole chat.
    pub const MAX_BYTES: usize = 512 * 1024;

    pub fn new(chat: Chat) -> Self {
        Self::keeping(chat, Self::MAX_BYTES)
    }

    pub fn keeping(chat: Chat, max_bytes: usize) -> Self {
        let mut chat = chat.fitted();
        chat.stream = Id::new().to_string();
        chat.revision = 1;
        Self {
            chat,
            changes: VecDeque::new(),
            bytes: 0,
            max_bytes,
        }
    }

    /// The chat as every device that follows it has it.
    pub fn chat(&self) -> &Chat {
        &self.chat
    }

    /// The chat is `next` now, however long: it is [`Chat::fitted`] here. Returns what to tell those who follow it; `None`: nothing they would see.
    pub fn update(&mut self, next: Chat) -> Option<ChatChange> {
        self.update_fitted(next.fitted())
    }

    /// The same for one whose entries fit already ([`crate::Entry::fitted`], [`crate::MAX_ENTRIES`], [`crate::MAX_CHAT_BYTES`]): a host
    /// that kept them needn't look at a long chat again for each new word.
    pub fn update_fitted(&mut self, mut next: Chat) -> Option<ChatChange> {
        next.state = next.state.fitted();
        let seconds = next.state.turn_seconds;
        // The turn's clock runs on the device by itself: only a new turn, or its end, is news. Kept all the same, for a device that
        // opens the chat in the middle of the turn.
        if next.state.turn == self.chat.state.turn {
            next.state.turn_seconds = self.chat.state.turn_seconds;
        }
        let change = self
            .chat
            .change(&next)
            .filter(|change| self.chat.apply(change));
        self.chat.state.turn_seconds = seconds;
        let mut change = change?;
        if let Some(state) = &mut change.state {
            state.turn_seconds = seconds;
        }
        let size = change.rough_bytes();
        self.changes.push_back((change.clone(), size));
        self.bytes += size;
        while self.bytes > self.max_bytes || self.changes.len() as i64 > Self::MAX_MISSED {
            let Some((_, size)) = self.changes.pop_front() else {
                break;
            };
            self.bytes -= size;
        }
        Some(change)
    }

    /// What a device at `mark` missed, oldest first. `None`: it needs the whole chat.
    pub fn missed(&self, mark: &Mark) -> Option<Vec<ChatChange>> {
        let now = self.chat.revision;
        if mark.stream != self.chat.stream
            || !(1..=now).contains(&mark.revision)
            || now - mark.revision > Self::MAX_MISSED
        {
            return None;
        }
        let missed: Vec<_> = self
            .changes
            .iter()
            .filter(|(change, _)| change.revision > mark.revision)
            .map(|(change, _)| {
                let mut change = change.clone();
                // How long the turn has run by now, not then.
                if let Some(state) = &mut change.state
                    && state.turn.is_some()
                    && state.turn == self.chat.state.turn
                {
                    state.turn_seconds = self.chat.state.turn_seconds;
                }
                change
            })
            .collect();
        (missed.len() as i64 == now - mark.revision).then_some(missed)
    }
}

/// Which presses were already done, so one sent twice (the connection dropped before the answer) is done once.
#[derive(Debug)]
pub struct Presses {
    answers: HashMap<String, Option<String>>,
    order: VecDeque<String>,
    limit: usize,
}

impl Default for Presses {
    fn default() -> Self {
        Self::keeping(500)
    }
}

impl Presses {
    pub fn keeping(limit: usize) -> Self {
        Self {
            answers: HashMap::new(),
            order: VecDeque::new(),
            limit: limit.max(1),
        }
    }

    /// `None`: not done yet. `Some(None)`: it went well. `Some(Some(problem))`: it was answered with that.
    pub fn answer(&self, id: &str) -> Option<Option<&str>> {
        self.answers.get(id).map(Option::as_deref)
    }

    pub fn note(&mut self, id: &str, problem: Option<String>) {
        if self.answers.insert(id.to_owned(), problem).is_none() {
            self.order.push_back(id.to_owned());
        }
        while self.order.len() > self.limit {
            if let Some(oldest) = self.order.pop_front() {
                self.answers.remove(&oldest);
            }
        }
    }
}
