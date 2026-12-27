//! The person's own message, sent on to a thread by the coordinator, word for word. The coordinator only says that it should go, so
//! it can't change a word, and what may go is kept narrow, so an old yes can't be played again.

use std::collections::BTreeMap;
use std::fmt;

use aere_wire::Id;

/// Why the person's message can't go to a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotForwarded {
    /// They haven't written since the coordinator's last turn, or something else came after it.
    NothingToForward,
    HasIt,
    /// The person wrote in the thread after it.
    WroteThereLater,
}

/// In words the coordinator can act on.
impl fmt::Display for NotForwarded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NothingToForward => {
                "The person hasn't written since your last turn (or wrote before Aere restarted), so there's no message of theirs to \
                 forward. Use pass_on \"none\" and put what the thread needs in your text."
            }
            Self::HasIt => {
                "That thread already has the person's latest message. Use pass_on \"none\" to send it a note."
            }
            Self::WroteThereLater => {
                "The person wrote in that thread after that message, so it isn't forwarded. Use pass_on \"none\" to send a note."
            }
        })
    }
}

/// Of one project, since the engine started.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Forwards {
    /// Counts what the person writes, so that "later" needs no clock.
    count: u64,
    /// Their newest message to the coordinator, while nothing came after it, and the threads that have it.
    latest: Option<(u64, Vec<Id>)>,
    wrote_there: BTreeMap<Id, u64>,
}

impl Forwards {
    pub fn wrote_to_coordinator(&mut self) {
        self.count += 1;
        self.latest = Some((self.count, Vec::new()));
    }

    pub fn wrote_to(&mut self, thread: Id) {
        self.count += 1;
        self.wrote_there.insert(thread, self.count);
    }

    /// The coordinator got a message that isn't the person's.
    pub fn something_came_after(&mut self) {
        self.latest = None;
    }

    /// `thread` `None`: one that is about to start.
    pub fn check(&self, thread: Option<Id>) -> Result<(), NotForwarded> {
        let Some((wrote, has_it)) = &self.latest else {
            return Err(NotForwarded::NothingToForward);
        };
        match thread {
            Some(thread) if has_it.contains(&thread) => Err(NotForwarded::HasIt),
            Some(thread) if self.wrote_there.get(&thread) > Some(wrote) => {
                Err(NotForwarded::WroteThereLater)
            }
            _ => Ok(()),
        }
    }

    pub fn went_to(&mut self, thread: Id) {
        if let Some((_, has_it)) = &mut self.latest
            && !has_it.contains(&thread)
        {
            has_it.push(thread);
        }
    }

    pub fn did_not_go_to(&mut self, thread: Id) {
        if let Some((_, has_it)) = &mut self.latest {
            has_it.retain(|one| *one != thread);
        }
    }

    pub fn has_it(&self) -> &[Id] {
        self.latest.as_ref().map_or(&[], |(_, has_it)| has_it)
    }

    pub fn forget(&mut self, thread: Id) {
        self.did_not_go_to(thread);
        self.wrote_there.remove(&thread);
    }
}
