// Added for Aere Agents.
//! The person picks another agent while the thread's own works: its turn is
//! stopped, what it said so far stays, and the picked one has the thread as
//! soon as it has stopped (`low_usage` goes on from there).

use super::{Reply, ThreadActor, ThreadCmd};
use loft_protocol::{HarnessId, Response, TurnStatus};
use std::time::Duration;
use tokio::time::Instant;

/// How long an agent has for its last words.
const LAST_WORDS: Duration = Duration::from_secs(3);

/// The agent that was picked, until the one before has stopped.
pub(super) struct Next {
    to: HarnessId,
    model: Option<String>,
    effort: Option<String>,
    /// It is ended then, if it hasn't stopped.
    by: Instant,
    reply: Reply,
}

impl ThreadActor {
    /// `Request::SetThreadHarness`.
    pub(super) fn agent_picked(
        &mut self,
        to: HarnessId,
        model: Option<String>,
        effort: Option<String>,
        reply: Reply,
    ) {
        let is_another = to != self.thread.harness;
        let works = self.is_at_work();
        let is_stopping = self.next_agent.is_some();
        if !works || !(is_another || is_stopping) || self.core.harness(&to).is_none() {
            let _ = reply.send(self.pick_agent(to, model, effort));
            return;
        }
        let by = (self.next_agent.as_ref()).map_or_else(|| Instant::now() + LAST_WORDS, |n| n.by);
        let next = Next {
            to,
            model,
            effort,
            by,
            reply,
        };
        // The latest pick counts.
        if let Some(before) = self.next_agent.replace(next) {
            let thread = self.thread.clone();
            let _ = before.reply.send(Ok(Response::Thread { thread }));
            return;
        }
        if self.turn.is_none() && self.pending_start.is_none() {
            return;
        }
        if let Err(err) = self.interrupt() {
            self.next_agent_cannot(err);
        } else if self.turn.is_some() {
            // Whatever comes, it is looked at again.
            self.tell_later(LAST_WORDS, ThreadCmd::WriteEnd);
        }
    }

    fn next_agent_cannot(&mut self, err: loft_protocol::ErrorBody) {
        if let Some(next) = self.next_agent.take() {
            let _ = next.reply.send(Err(err));
        }
    }

    /// Whether the thread's agent does something, in a turn or by itself.
    fn is_at_work(&self) -> bool {
        self.turn.is_some()
            || self.pending_start.is_some()
            || !self.thread.waiting_on.is_empty()
            || self.starts_again()
    }

    /// The picked agent has the thread, once the one before has stopped.
    pub(super) async fn next_agent_takes_over(&mut self) {
        let Some(by) = self.next_agent.as_ref().map(|next| next.by) else {
            return;
        };
        if self.turn.is_some() || self.pending_start.is_some() {
            if Instant::now() < by {
                return;
            }
            self.stop_session().await;
            if self.turn.is_some()
                && let Err(err) = self.finish_turn(TurnStatus::Interrupted, None, None)
            {
                return self.next_agent_cannot(err);
            }
        }
        // Two never work in one folder: what it left running ends with it.
        if self.is_at_work() {
            self.stop_session().await;
        }
        if let Some(next) = self.next_agent.take() {
            let picked = self.pick_agent(next.to, next.model, next.effort);
            let _ = next.reply.send(picked);
        }
    }
}
