// Changed for Aere Agents: new here.
//! An agent that has to be started again, but not while something of it still
//! runs: it left full access, and nobody was asked about what its session
//! started with (`files_by_mode`).
//!
//! It gets no message meanwhile (`Thread::starts_again`). It is ended once
//!
//! 1. the turn that ran then is over, which can still leave something running;
//! 2. what was running in the background at that time is done, not what the
//!    agent starts since, or it could go on so for ever;
//! 3. it has said in one more turn what came of that, which an agent begins by
//!    itself, or has let `CoreOptions::word_wait` go by.
//!
//! The person's Stop ends it at once. What nobody will hear of then is said in
//! the thread, and to the agent with the next message.

use super::ThreadActor;
use crate::agent_limits::quoted;
use loft_protocol::{Event, ItemBody, ItemStatus, NoticeLevel, TurnStatus};
use tokio::time::Instant;

/// How many commands and subagents are named, and how much of each name.
const MAX_NAMED: usize = 5;
const MAX_NAME: usize = 120;

/// What an agent that starts again is waited for. Its work is known by name
/// only: while it has another of the same name, one isn't over.
#[derive(Debug)]
pub(super) enum WaitsFor {
    /// The turn that runs.
    Turn,
    /// The rest of `all`, which it had left running.
    Work { all: Vec<String>, rest: Vec<String> },
    /// Its word on how `all` ended.
    Word {
        all: Vec<String>,
        /// When it is given up on.
        by: Instant,
        /// A turn runs that began before `all` was done: it may say it in
        /// that one, or in another.
        in_turn: bool,
        /// The turn is over in which it says it, or it was cut short.
        said: Option<bool>,
    },
}

/// Those of `rest` that are still in `now`, each as often as it is there.
fn still_there(rest: &mut Vec<String>, now: &[String]) {
    let mut now: Vec<&String> = now.iter().collect();
    rest.retain(|work| {
        let at = now.iter().position(|n| *n == work);
        at.map(|at| now.swap_remove(at)).is_some()
    });
}

fn names(work: &[String]) -> String {
    let named = work.iter().take(MAX_NAMED);
    let mut named: Vec<String> = named.map(|w| quoted(w, MAX_NAME)).collect();
    if work.len() > MAX_NAMED {
        named.push(format!("{} more", work.len() - MAX_NAMED));
    }
    named.join(", ")
}

impl ThreadActor {
    /// The agent has to be started again, as soon as that is in nobody's way.
    pub(super) fn start_again_when_free(&mut self) {
        self.waits_for.get_or_insert(WaitsFor::Turn);
    }

    /// Whether the thread takes no message until its agent has started again.
    pub(super) fn starts_again(&self) -> bool {
        self.waits_for.is_some() && self.turn.is_none() && self.pending_start.is_none()
    }

    /// When to look again though nothing has happened.
    pub(super) fn word_by(&self) -> Option<Instant> {
        match &self.waits_for {
            Some(WaitsFor::Word { by, .. }) if self.starts_again() => Some(*by),
            _ => None,
        }
    }

    /// Whether it is waited for past its turn: it gets nothing new to do.
    pub(super) fn only_ends(&self) -> bool {
        !matches!(self.waits_for, None | Some(WaitsFor::Turn))
    }

    /// A turn is over. One that failed or was stopped has said nothing, and
    /// no other comes after it.
    pub(super) fn word_is_over(&mut self, status: TurnStatus) {
        let word_wait = self.core.opts().word_wait;
        if let Some(WaitsFor::Word {
            by, in_turn, said, ..
        }) = &mut self.waits_for
        {
            let is_done = status == TurnStatus::Completed;
            if std::mem::take(in_turn) && is_done {
                *by = Instant::now() + word_wait;
            } else {
                *said = Some(is_done);
            }
        }
    }

    /// Whether nothing is waited for any more. After every command and event.
    pub(super) fn is_free_to_start_again(&mut self) -> bool {
        let is_idle = self.turn.is_none() && self.pending_start.is_none();
        let now = &self.thread.waiting_on;
        match &self.waits_for {
            Some(WaitsFor::Turn) if is_idle => {
                if now.is_empty() {
                    return true;
                }
                self.waits_for = Some(WaitsFor::Work {
                    all: now.clone(),
                    rest: now.clone(),
                });
            }
            None | Some(WaitsFor::Turn) => return false,
            Some(_) => {}
        }
        if let Some(WaitsFor::Work { all, rest }) = &mut self.waits_for {
            still_there(rest, now);
            if rest.is_empty() {
                self.waits_for = Some(WaitsFor::Word {
                    all: std::mem::take(all),
                    by: Instant::now() + self.core.opts().word_wait,
                    in_turn: !is_idle,
                    said: None,
                });
            }
        }
        let Some(WaitsFor::Word { by, said, .. }) = &self.waits_for else {
            return false;
        };
        // What came at the same moment goes first.
        let is_quiet = || self.session.as_ref().is_none_or(|s| s.events.is_empty());
        is_idle && (said.is_some() || Instant::now() >= *by && is_quiet())
    }

    /// Tell the windows, so that they offer to stop what it waits for.
    pub(super) fn say_if_starts_again(&mut self) {
        let starts_again = self.starts_again();
        if self.thread.starts_again != starts_again {
            self.thread.starts_again = starts_again;
            if let Err(err) = self.save_quietly() {
                // As in the store, until it can be written.
                self.thread.starts_again = !starts_again;
                self.write_end_later();
                tracing::warn!(thread = %self.thread.id, err = %err.message, "save that an agent starts again");
            }
        }
    }

    /// The agent is ended, or has by itself (`why`): say what ends with it,
    /// and what it may not have told the end of.
    pub(super) fn say_what_ends(&mut self, why: &str) {
        let mut unsaid = match self.waits_for.take() {
            None => return,
            Some(
                WaitsFor::Turn
                | WaitsFor::Word {
                    said: Some(true), ..
                },
            ) => Vec::new(),
            Some(WaitsFor::Work { all, .. } | WaitsFor::Word { all, .. }) => all,
        };
        let ends = &self.thread.waiting_on;
        unsaid.retain(|work| !ends.contains(work));
        let mut text = String::new();
        if !ends.is_empty() {
            text += &format!(
                " This was still running and ended with it: {}.",
                names(ends)
            );
        }
        if !unsaid.is_empty() {
            text += &format!(" It may not have said how this ended: {}.", names(&unsaid));
        }
        if text.is_empty() {
            return;
        }
        self.add_note(format!(
            "[Aere Agents: {why}{text} Look before you rely on any of it.]"
        ));
        let notice = ItemBody::Notice {
            level: NoticeLevel::Warning,
            text: format!("{why}{text}"),
        };
        let told = self
            .new_item(None, notice, ItemStatus::Completed)
            .and_then(|item| self.core.commit(vec![Event::ItemUpserted { item }]));
        if let Err(err) = told {
            tracing::error!(thread = %self.thread.id, err = %err.message, "say what ended with an agent");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_ran_then_is_waited_for() {
        let work = |names: &[&str]| -> Vec<String> { names.iter().map(|&n| n.into()).collect() };
        let mut rest = work(&["a", "b", "a"]);
        still_there(&mut rest, &work(&["c", "a", "b"]));
        assert_eq!(rest, ["a", "b"]);
        still_there(&mut rest, &work(&["c", "b"]));
        assert_eq!(rest, ["b"]);
        // Another of that name is another one.
        still_there(&mut rest, &work(&["a", "b"]));
        assert_eq!(rest, ["b"]);
        still_there(&mut rest, &[]);
        still_there(&mut rest, &work(&["b"]));
        assert!(rest.is_empty());
    }

    #[test]
    fn a_long_list_is_named_in_part() {
        let work: Vec<String> = (0..9).map(|n| format!("{n}{}", "x".repeat(500))).collect();
        let named = names(&work);
        assert!(named.len() < 700 && named.ends_with(", 4 more"), "{named}");
    }
}
