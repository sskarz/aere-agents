//! Limits on agents writing to each other, so that no two of them go on for ever.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use aere_wire::Id;

const MINUTE: Duration = Duration::from_secs(60);
/// Times that threads add which the coordinator started by itself.
pub(crate) const MOST_ALONE: usize = 40;

/// How many times agents may go on without a word from the person: `least`, or twice for each of the `threads` that take part. Those
/// that the coordinator started by itself meanwhile (after another one's report, say) add [`MOST_ALONE`] at most: one that answers
/// every note with a new thread would never stop.
pub(crate) fn allowance(least: usize, threads: &BTreeSet<Id>, alone: &BTreeSet<Id>) -> usize {
    let started_alone = threads.intersection(alone).count();
    least.max(2 * (threads.len() - started_alone) + (2 * started_alone).min(MOST_ALONE))
}

fn hash_of(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The chat that writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sender {
    pub chat: Id,
    /// Its project. The chat itself, when it is in none.
    pub side: Id,
    pub is_coordinator: bool,
}

/// Why a message doesn't go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// The same as its last one to this chat.
    Repeat,
    /// The sender wrote [`Talk::PER_MINUTE`] messages to this chat in the last minute.
    TooFast,
    /// The threads of the project have written enough since the person last did.
    WaitsForPerson,
    /// The two sides have: [`Talk::MAX_ACROSS`].
    AcrossFull,
    /// The sender's side has, with all the others: [`Talk::MAX_ACROSS_IN_ALL`].
    AcrossInAllFull,
}

/// What the threads of a project wrote since the person did.
#[derive(Default)]
struct Exchanges {
    count: usize,
    writers: BTreeSet<Id>,
}

/// All messages between agents of one machine. In memory only.
#[derive(Default)]
pub struct Talk {
    /// From one chat to another, in the last minute.
    sent: BTreeMap<(Id, Id), Vec<Duration>>,
    /// The last message from one chat to another, as a hash: they can be long.
    last: BTreeMap<(Id, Id), u64>,
    exchanges: BTreeMap<Id, Exchanges>,
    /// The threads of a project that its coordinator started by itself, since anybody told it what to do.
    alone: BTreeMap<Id, BTreeSet<Id>>,
    /// Between two sides, both ways, since the person wrote on either.
    across: BTreeMap<(Id, Id), usize>,
}

impl Talk {
    /// From one chat to the same other one. A coordinator may write to any number of its threads at once.
    pub const PER_MINUTE: usize = 3;
    /// From the threads of a project, or more when many take part.
    pub const MAX_EXCHANGES: usize = 6;
    pub const MAX_ACROSS: usize = 20;
    pub const MAX_ACROSS_IN_ALL: usize = 60;

    /// `text` is about to go from `sender` to the chat `to`; `other_side`: the project that is in, or that chat itself when it is in
    /// none, when it isn't the sender's own project. Counts it when it may go.
    pub fn send(
        &mut self,
        now: Duration,
        sender: Sender,
        to: Id,
        other_side: Option<Id>,
        text: &str,
    ) -> Result<(), Unsent> {
        let hash = hash_of(text);
        self.sent.retain(|_, times| {
            times.retain(|time| now.saturating_sub(*time) < MINUTE);
            !times.is_empty()
        });
        let way = (sender.chat, to);
        if self.last.get(&way).is_some_and(|last| *last == hash) {
            return Err(Unsent::Repeat);
        }
        let across = other_side.map(|other| (sender.side.min(other), sender.side.max(other)));
        if let Some(pair) = across {
            if self.across.get(&pair).copied().unwrap_or(0) >= Self::MAX_ACROSS {
                return Err(Unsent::AcrossFull);
            }
            if self.across_in_all(sender.side) >= Self::MAX_ACROSS_IN_ALL {
                return Err(Unsent::AcrossInAllFull);
            }
        } else if !sender.is_coordinator && !self.may_go_on(sender) {
            return Err(Unsent::WaitsForPerson);
        }
        if (self.sent.get(&way)).is_some_and(|times| times.len() >= Self::PER_MINUTE) {
            return Err(Unsent::TooFast);
        }
        if let Some(pair) = across {
            *self.across.entry(pair).or_default() += 1;
        } else if !sender.is_coordinator {
            let exchanges = self.exchanges.entry(sender.side).or_default();
            exchanges.count += 1;
            exchanges.writers.insert(sender.chat);
        }
        self.sent.entry(way).or_default().push(now);
        self.last.insert(way, hash);
        Ok(())
    }

    /// Whether this thread may write once more before the person does.
    fn may_go_on(&self, sender: Sender) -> bool {
        let Some(exchanges) = self.exchanges.get(&sender.side) else {
            return true;
        };
        let mut writers = exchanges.writers.clone();
        writers.insert(sender.chat);
        let nobody = BTreeSet::new();
        let alone = self.alone.get(&sender.side).unwrap_or(&nobody);
        exchanges.count < allowance(Self::MAX_EXCHANGES, &writers, alone)
    }

    /// Messages from the threads of a project since the person wrote in it.
    pub fn exchanges(&self, project: Id) -> usize {
        (self.exchanges.get(&project)).map_or(0, |exchanges| exchanges.count)
    }

    /// Messages between one side and all the others.
    fn across_in_all(&self, side: Id) -> usize {
        let its = (self.across.iter()).filter(|((one, other), _)| *one == side || *other == side);
        its.map(|(_, count)| count).sum()
    }

    /// The last message didn't get through: the same one may go again. It still counts.
    pub fn did_not_arrive(&mut self, sender: Id, to: Id) {
        self.last.remove(&(sender, to));
    }

    /// One that didn't get through goes after all, by the person's word: it isn't counted twice, and isn't to go again. Answers what
    /// [`Talk::put_back`] takes.
    pub fn goes_after_all(&mut self, sender: Id, to: Id, text: &str) -> Option<u64> {
        self.last.insert((sender, to), hash_of(text))
    }

    /// It didn't go: all is as it was before.
    pub fn put_back(&mut self, sender: Id, to: Id, before: Option<u64>) {
        match before {
            Some(hash) => self.last.insert((sender, to), hash),
            None => self.last.remove(&(sender, to)),
        };
    }

    /// The coordinator of a project started the thread by itself: [`crate::Inbox::was_started_alone`].
    pub fn started_alone(&mut self, project: Id, thread: Id) {
        self.alone.entry(project).or_default().insert(thread);
    }

    /// Another side wrote to the coordinator of this project: the threads there are now are part of what it is to do.
    pub fn other_side_wrote(&mut self, project: Id) {
        self.alone.remove(&project);
    }

    pub fn person_wrote(&mut self, side: Id) {
        self.exchanges.remove(&side);
        self.alone.remove(&side);
        self.across
            .retain(|(one, other), _| *one != side && *other != side);
    }

    /// A chat was deleted.
    pub fn forget(&mut self, chat: Id) {
        self.sent
            .retain(|(from, to), _| *from != chat && *to != chat);
        self.last
            .retain(|(from, to), _| *from != chat && *to != chat);
    }
}
