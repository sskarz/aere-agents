// Changed for Aere Agents: new here.
//! What the person writes while an agent works goes the way that agent's own terminal does it (`aere_box::queue`): when a
//! message for the turn goes in, whether what waits goes at once after a stop, and whether it goes as one message. An agent
//! whose ways aren't known keeps to the queue's own rules.

use super::ThreadActor;
use crate::CoreResult;
use aere_box::Agent;
use aere_box::queue::Style;
use loft_protocol::{ErrorBody, ErrorCode, ItemBody, ItemStatus, QueuedMessage, Response};

/// What one message carries (`Core::store_attachments`).
const MOST_FILES: usize = 10;

fn no_longer_queued() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "that message is no longer queued")
}

impl ThreadActor {
    fn ways(&self) -> Option<Style> {
        let agent = Agent::of(self.thread.harness.as_str())?;
        // Only what a key does goes by the agent's own setting, and the window knows that.
        Some(Style::of(agent, false))
    }

    /// The person's message for the running turn waits in line until the agent runs a tool, as in Claude Code: it reads
    /// nothing before, and the person can take it back until then.
    pub(super) fn waits_for_a_step(&self) -> bool {
        self.turn.is_some()
            && self.pending_start.is_none()
            && self.after_compact.is_none()
            && !self.only_ends()
            && self.ways().is_some_and(|ways| ways.waits_for_a_step)
            && !self.runs_a_step()
    }

    fn runs_a_step(&self) -> bool {
        let turn = self.turn_id();
        let live = self.core.live();
        self.items.values().any(|id| {
            live.get(id).is_some_and(|item| {
                item.turn_id == turn
                    && item.parent_id.is_none()
                    && item.status == ItemStatus::InProgress
                    && matches!(item.body, ItemBody::ToolCall { .. })
            })
        })
    }

    pub(super) fn wait_for_a_step(&mut self, message: super::Outgoing) -> CoreResult<Response> {
        let message = self.queued(message);
        let id = message.id;
        self.queue.push(message);
        if let Err(err) = self.save_queue() {
            self.queue.pop();
            return Err(err);
        }
        self.for_the_turn.push(id);
        Ok(Response::Ok)
    }

    /// Out of line, unless it went already: then it is no draft any more, and whoever takes it back mustn't get it twice.
    pub(super) fn take_out(&mut self, id: u64) -> CoreResult<Response> {
        let Some(index) = self.queue.iter().position(|m| m.id == id) else {
            return Err(no_longer_queued());
        };
        let message = self.queue.remove(index);
        if let Err(err) = self.save_queue() {
            self.queue.insert(index, message);
            return Err(err);
        }
        Ok(Response::Ok)
    }

    /// The agent runs a tool: what waited for that goes in.
    pub(super) fn a_step_began(&mut self) {
        if self.for_the_turn.is_empty() || !self.runs_a_step() {
            return;
        }
        for id in std::mem::take(&mut self.for_the_turn) {
            let Some(index) = self.queue.iter().position(|m| m.id == id) else {
                continue;
            };
            if let Err(err) = self.send_from_queue(index) {
                // It is the next message then.
                tracing::debug!(thread = %self.thread.id, err = %err.message, "a message didn't go into the turn");
            }
        }
    }

    /// The person stops the turn: what they have in line goes next, where the agent's terminal does that.
    pub(super) fn stopped_by_person(&mut self) -> CoreResult<Response> {
        let goes = self.turn.is_some()
            && self.ways().is_some_and(|ways| ways.goes_after_stop)
            && self.queue.iter().any(QueuedMessage::is_persons);
        self.stop_then_send(goes)
    }

    /// Everything in line goes now, message `first` before the others: a turn that runs is stopped for it.
    pub(super) fn send_all_queued(&mut self, first: Option<u64>) -> CoreResult<Response> {
        if let Some(id) = first {
            let Some(index) = self.queue.iter().position(|m| m.id == id) else {
                return Err(no_longer_queued());
            };
            let before = self.queue.clone();
            let mut message = self.queue.remove(index);
            // The person sends it, whatever this thread may do.
            message.most = None;
            self.queue.insert(0, message);
            if let Err(err) = self.save_queue() {
                self.queue = before;
                return Err(err);
            }
        }
        self.person_goes_on();
        if self.turn.is_none() {
            self.send_first_queued()
        } else {
            self.stop_then_send(!self.queue.is_empty())
        }
    }

    fn stop_then_send(&mut self, goes: bool) -> CoreResult<Response> {
        // Before the stop, which can end the turn at once.
        self.goes_after_stop = goes;
        let stopped = self.interrupt();
        if stopped.is_err() {
            self.goes_after_stop = false;
        }
        stopped
    }

    /// The message at `index`, and with it those the person wrote after it, where the agent takes them as one.
    pub(super) fn send_with_the_next(&mut self, index: usize) -> CoreResult<Response> {
        let together = self.ways().is_some_and(|ways| ways.goes_together);
        // A command is one only by itself.
        let joins = |m: &QueuedMessage| m.is_persons() && !m.text.starts_with('/');
        if !together || !joins(&self.queue[index]) {
            return self.send_from_queue(index);
        }
        let mut files = self.queue[index].attachments.len();
        let more = (self.queue[index + 1..].iter())
            .take_while(|m| {
                files += m.attachments.len();
                joins(m) && files <= MOST_FILES
            })
            .count();
        if more == 0 {
            return self.send_from_queue(index);
        }
        let before = self.queue.clone();
        let rest: Vec<_> = self.queue.drain(index + 1..=index + more).collect();
        let first = &mut self.queue[index];
        for message in rest {
            if !first.text.is_empty() && !message.text.is_empty() {
                first.text.push_str("\n\n");
            }
            first.text.push_str(&message.text);
            first.attachments.extend(message.attachments);
        }
        let sent = self.send_from_queue(index);
        if sent.is_err() {
            self.queue = before;
        }
        sent
    }
}
