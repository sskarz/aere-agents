// Added for Aere Agents.
//! When a turn may begin. Nobody counts how many agents work at once: the
//! person decides that, or a project's coordinator. What holds one back is
//! the computer:
//!
//! - While it is short on memory, turns go one at a time, in the order they
//!   came, but those of threads that nobody waits for and that still have to
//!   load their agent's program come last. Whoever works is never stopped.
//!   One that waits for the person's answer is not at work, but keeps its
//!   memory: when a few do, no more programs are loaded for such threads.
//! - Of those threads, a few at most load their program in the same moment.
//!   One that takes long (it may hang) holds the others up only for so long.
//!
//! No program is started for a turn before it goes, also when the person
//! asked for it.
//!
//! Nothing here ticks unless a turn waits ([`Core::watch_line`]).

mod memory;

use crate::thread::ThreadCmd;
use crate::{Core, lock};
use loft_protocol::ThreadId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

/// Programs that load in the same moment.
const LOADS_AT_ONCE: usize = 4;
/// Turns that wait for the person while memory is short. With more, only what
/// the person or a loaded chat wants goes on.
const ASK_AT_ONCE: usize = 4;

/// What turns wait for, and how long.
#[derive(Clone)]
pub struct TurnRules {
    /// Whether the computer is short on memory now.
    pub is_short_of_memory: Arc<dyn Fn() -> bool + Send + Sync>,
    /// A program that loads longer doesn't hold the next one up.
    pub pace: Duration,
    /// How long until the memory is looked at again while a turn waits. (A
    /// system says that it ran short more reliably than that this is over.)
    pub look_again: Duration,
    /// An agent that has had nothing to do for less doesn't end for memory:
    /// it may be written to at once.
    pub just_free: Duration,
}

impl TurnRules {
    /// As the system says.
    pub fn of_this_computer() -> Self {
        Self {
            is_short_of_memory: Arc::new(memory::is_short_of_memory),
            ..Self::default()
        }
    }
}

impl Default for TurnRules {
    /// Memory is never short.
    fn default() -> Self {
        Self {
            is_short_of_memory: Arc::new(|| false),
            pace: Duration::from_secs(10),
            look_again: Duration::from_secs(5),
            just_free: Duration::from_secs(2),
        }
    }
}

/// Tells who asked that its turn may begin.
type Go = Box<dyn FnOnce() + Send>;

struct Waits {
    place: u64,
    thread: ThreadId,
    /// Its agent's program has to load first, and the person didn't write.
    is_paced: bool,
    go: Go,
}

struct Work {
    /// Its program loads: until then at most the next one waits for it.
    loads_until: Option<Instant>,
    waits_for_person: bool,
}

#[derive(Default)]
struct State {
    next_place: u64,
    /// In the order they came.
    line: Vec<Waits>,
    /// By their places.
    at_work: HashMap<u64, Work>,
    is_short: bool,
    /// Somebody looks again while there is a line.
    is_watched: bool,
}

impl State {
    /// Which of the line may go.
    fn first_to_go(&self, now: Instant) -> Option<usize> {
        if self.is_short {
            let asking = self.at_work.values().filter(|work| work.waits_for_person);
            let asking = asking.count();
            if self.at_work.len() > asking {
                return None;
            }
            let first = self.line.iter().position(|one| !one.is_paced);
            let has_room = asking < ASK_AT_ONCE && !self.line.is_empty();
            return first.or(has_room.then_some(0));
        }
        let loading = self.at_work.values().filter_map(|work| work.loads_until);
        let has_room = loading.filter(|until| *until > now).count() < LOADS_AT_ONCE;
        self.line.iter().position(|one| !one.is_paced || has_room)
    }
}

pub(crate) struct Turns {
    rules: TurnRules,
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    state: Mutex<State>,
}

/// A turn's place in the line or among those at work, for as long as it is
/// kept.
pub(crate) struct Place {
    turns: Arc<Turns>,
    id: u64,
    waits_for_person: bool,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.turns.change(|state| {
            state.at_work.remove(&self.id);
            state.line.retain(|one| one.place != self.id);
        });
    }
}

impl Place {
    /// Whether its turn may begin.
    pub(crate) fn may_go(&self) -> bool {
        lock(&self.turns.state).at_work.contains_key(&self.id)
    }

    /// Whether it is memory that it waits for.
    pub(crate) fn waits_for_memory(&self) -> bool {
        let state = lock(&self.turns.state);
        state.is_short && !state.at_work.contains_key(&self.id)
    }

    /// The person wrote to it: it waits for no other thread's program.
    pub(crate) fn is_wanted(&self) {
        self.turns.change(|state| {
            let its = state.line.iter_mut().find(|one| one.place == self.id);
            if let Some(one) = its {
                one.is_paced = false;
            }
        });
    }

    /// Its program is there.
    pub(crate) fn is_loaded(&self) {
        let is_news = lock(&self.turns.state)
            .at_work
            .get(&self.id)
            .is_some_and(|work| work.loads_until.is_some());
        if is_news {
            self.turns.change(|state| {
                if let Some(work) = state.at_work.get_mut(&self.id) {
                    work.loads_until = None;
                }
            });
        }
    }

    /// It does nothing until the person answers, or goes on.
    pub(crate) fn waits_for_person(&mut self, waits: bool) {
        // (Asked after whatever happens in the chat.)
        if self.waits_for_person != waits && self.may_go() {
            self.waits_for_person = waits;
            self.turns.change(|state| {
                if let Some(work) = state.at_work.get_mut(&self.id) {
                    work.waits_for_person = waits;
                }
            });
        }
    }
}

impl Turns {
    pub(crate) fn new(rules: TurnRules) -> Self {
        Self::by(rules, Box::new(Instant::now))
    }

    fn by(rules: TurnRules, clock: Box<dyn Fn() -> Instant + Send + Sync>) -> Self {
        Self {
            rules,
            clock,
            state: Mutex::default(),
        }
    }

    /// Changes something, and lets go who may now.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut told = Vec::new();
        let mut state = lock(&self.state);
        let done = change(&mut state);
        if !state.line.is_empty() {
            // (What the last ones took shows now.)
            state.is_short = (self.rules.is_short_of_memory)();
            let now = (self.clock)();
            while let Some(at) = state.first_to_go(now) {
                let next = state.line.remove(at);
                let work = Work {
                    loads_until: next.is_paced.then(|| now + self.rules.pace),
                    waits_for_person: false,
                };
                state.at_work.insert(next.place, work);
                told.push(next.go);
            }
        }
        drop(state);
        for go in told {
            go();
        }
        done
    }

    /// A place for a turn that is to begin in `thread`. If it may not yet
    /// ([`Place::may_go`]), `go` is called once it may.
    fn ask(self: &Arc<Self>, thread: &ThreadId, is_paced: bool, go: Go) -> Place {
        let id = self.change(|state| {
            state.next_place += 1;
            state.line.push(Waits {
                place: state.next_place,
                thread: thread.clone(),
                is_paced,
                go,
            });
            state.next_place
        });
        Place {
            turns: self.clone(),
            id,
            waits_for_person: false,
        }
    }

    /// A turn that began by itself is at work like any other.
    pub(crate) fn began(self: &Arc<Self>) -> Place {
        let id = self.change(|state| {
            state.next_place += 1;
            let work = Work {
                loads_until: None,
                waits_for_person: false,
            };
            state.at_work.insert(state.next_place, work);
            state.next_place
        });
        Place {
            turns: self.clone(),
            id,
            waits_for_person: false,
        }
    }

    pub(crate) fn just_free(&self) -> Duration {
        self.rules.just_free
    }

    /// Whether a turn of `thread` waits for memory.
    pub(crate) fn is_held(&self, thread: &ThreadId) -> bool {
        let state = lock(&self.state);
        state.is_short && state.line.iter().any(|one| one.thread == *thread)
    }

    /// Whether it falls to the caller to look again.
    fn takes_watch(&self) -> bool {
        let mut state = lock(&self.state);
        !state.line.is_empty() && !std::mem::replace(&mut state.is_watched, true)
    }

    /// When to look again, and whether memory is short. `None`: nobody waits
    /// any more, and the watch is over.
    fn next_look(&self) -> Option<(Instant, bool)> {
        let mut state = lock(&self.state);
        if state.line.is_empty() {
            state.is_watched = false;
            return None;
        }
        let now = (self.clock)();
        let loading = state.at_work.values().filter_map(|work| work.loads_until);
        let loaded = loading.filter(|until| *until > now).min();
        let again = now + self.rules.look_again;
        Some((
            loaded.map_or(again, |loaded| loaded.min(again)),
            state.is_short,
        ))
    }
}

impl Core {
    /// A place for `thread`'s next turn. It hears [`ThreadCmd::Go`] if that
    /// may begin only later.
    pub(crate) fn place_for_turn(
        self: &Arc<Self>,
        thread: &ThreadId,
        is_paced: bool,
        tell: &tokio::sync::mpsc::WeakUnboundedSender<ThreadCmd>,
    ) -> Place {
        let tell = tell.clone();
        let go = move || {
            if let Some(tell) = tell.upgrade() {
                let _ = tell.send(ThreadCmd::Go);
            }
        };
        let place = self.turns.ask(thread, is_paced, Box::new(go));
        self.watch_line();
        place
    }

    /// Looks again from time to time, as long as a turn waits. While memory
    /// is short, agents with nothing to do end: they come back with their
    /// chat's next message.
    fn watch_line(self: &Arc<Self>) {
        if !self.turns.takes_watch() {
            return;
        }
        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let next = {
                    let Some(core) = core.upgrade() else {
                        return;
                    };
                    let Some((next, is_short)) = core.turns.next_look() else {
                        return;
                    };
                    if is_short {
                        for thread in lock(&core.threads).values() {
                            let _ = thread.send(ThreadCmd::MakeRoom);
                        }
                    }
                    next
                };
                tokio::time::sleep_until(next).await;
                if let Some(core) = core.upgrade() {
                    core.turns.change(|_| ());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests;
