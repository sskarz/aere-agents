//! Limits on agents writing to each other, so that no two of them go on for ever.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use aere_wire::Id;

const MINUTE: Duration = Duration::from_secs(60);

/// The chat that writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sender {
    pub chat: Id,
    pub project: Id,
    pub is_coordinator: bool,
}

/// Why a message doesn't go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// The same as its last one to this chat.
    Repeat,
    /// The sender wrote [`Talk::PER_MINUTE`] messages in the last minute.
    TooFast,
    /// The other chat got that many.
    TooFastForIt,
    /// Agents have written enough since the person last did.
    WaitsForPerson,
}

/// All messages between agents of one machine. In memory only.
#[derive(Default)]
pub struct Talk {
    sent: BTreeMap<Id, Vec<Duration>>,
    received: BTreeMap<Id, Vec<Duration>>,
    /// The last message from one chat to another, as a hash: they can be long.
    last: BTreeMap<(Id, Id), u64>,
    /// From the threads of a project, since the person wrote in it.
    exchanges: BTreeMap<Id, usize>,
    /// Between the coordinators of two projects, both ways, since the person wrote in either.
    across: BTreeMap<(Id, Id), usize>,
}

impl Talk {
    pub const PER_MINUTE: usize = 3;
    pub const MAX_EXCHANGES: usize = 6;

    /// `text` is about to go from `sender` to the chat `to`; `other_project`: whose coordinator that is, when it is another
    /// project's. Counts it when it may go.
    pub fn send(
        &mut self,
        now: Duration,
        sender: Sender,
        to: Id,
        other_project: Option<Id>,
        text: &str,
    ) -> Result<(), Unsent> {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let hash = hasher.finish();
        for times in [&mut self.sent, &mut self.received] {
            times.retain(|_, times| {
                times.retain(|time| now.saturating_sub(*time) < MINUTE);
                !times.is_empty()
            });
        }
        let count =
            |times: &BTreeMap<Id, Vec<Duration>>, chat| times.get(&chat).map_or(0, Vec::len);
        let pair =
            other_project.map(|other| (sender.project.min(other), sender.project.max(other)));
        let is_full =
            |count: Option<&usize>| count.is_some_and(|count| *count >= Self::MAX_EXCHANGES);
        if self
            .last
            .get(&(sender.chat, to))
            .is_some_and(|last| *last == hash)
        {
            return Err(Unsent::Repeat);
        }
        if pair.is_some_and(|pair| is_full(self.across.get(&pair)))
            || !sender.is_coordinator && is_full(self.exchanges.get(&sender.project))
        {
            return Err(Unsent::WaitsForPerson);
        }
        if count(&self.sent, sender.chat) >= Self::PER_MINUTE {
            return Err(Unsent::TooFast);
        }
        if count(&self.received, to) >= Self::PER_MINUTE {
            return Err(Unsent::TooFastForIt);
        }
        if let Some(pair) = pair {
            *self.across.entry(pair).or_default() += 1;
        }
        if !sender.is_coordinator {
            *self.exchanges.entry(sender.project).or_default() += 1;
        }
        self.sent.entry(sender.chat).or_default().push(now);
        self.received.entry(to).or_default().push(now);
        self.last.insert((sender.chat, to), hash);
        Ok(())
    }

    /// The last message didn't get through: the same one may go again. It still counts.
    pub fn did_not_arrive(&mut self, sender: Id, to: Id) {
        self.last.remove(&(sender, to));
    }

    pub fn person_wrote(&mut self, project: Id) {
        self.exchanges.remove(&project);
        self.across
            .retain(|(a, b), _| *a != project && *b != project);
    }

    /// A chat was deleted.
    pub fn forget(&mut self, chat: Id) {
        self.sent.remove(&chat);
        self.received.remove(&chat);
        self.last
            .retain(|(from, to), _| *from != chat && *to != chat);
    }
}
