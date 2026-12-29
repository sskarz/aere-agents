// Changed for Aere Agents: new here.
//! What the person writes while an agent works goes the way that agent's own terminal does it (`aere_box::queue`): when a
//! message for the turn goes in, whether what waits goes at once after a stop, and whether it goes as one message. An agent
//! whose ways aren't known keeps to the queue's own rules.

use super::ThreadActor;
use crate::CoreResult;
use aere_box::Agent;
use aere_box::queue::Style;
use loft_protocol::{
    ErrorBody, ErrorCode, Event, Item, ItemBody, ItemId, ItemStatus, MessageFrom, QueuedMessage,
    Response, TurnStatus,
};
use tokio::sync::oneshot;

/// What one message carries (`Core::store_attachments`).
const MOST_FILES: usize = 10;

/// The person's message that went into the running turn, until the agent has read it.
pub(super) struct Unread {
    item: ItemId,
    message: QueuedMessage,
    /// What the agent was sent.
    text: String,
    /// A step has ended since: with what that gave, the agent gets the message.
    has_stepped: bool,
}

fn no_longer_queued() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "that message is no longer queued")
}

impl ThreadActor {
    pub(super) fn ways(&self) -> Option<Style> {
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
        if self.queue[index].from == Some(MessageFrom::Allowed) {
            self.take_yes_out_of_line()?;
            return Ok(Response::Ok);
        }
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

    // -- what the agent hasn't read yet ------------------------------------------

    /// A message went into the running turn.
    pub(super) fn went_in(&mut self, item: ItemId, message: QueuedMessage, text: String) {
        if self.ways().is_some() {
            self.unread.push(Unread {
                item,
                message,
                text,
                has_stepped: false,
            });
        }
    }

    /// The agent says it has read this one, and with it those before.
    pub(super) fn has_read(&mut self, text: &str) {
        if let Some(at) = self.unread.iter().position(|u| u.text == text) {
            self.unread.drain(..=at);
        }
    }

    /// Something of the turn's own began: an agent that goes on after a step has read what came before that step's end.
    pub(super) fn went_on(&mut self) {
        self.unread.retain(|unread| !unread.has_stepped);
    }

    pub(super) fn step_ended(&mut self, item: &Item) {
        if item.parent_id.is_none() && matches!(item.body, ItemBody::ToolCall { .. }) {
            for unread in &mut self.unread {
                unread.has_stepped = true;
            }
        }
    }

    /// The turn is over. What the agent never read is in line again, before what waits there, and no longer in the
    /// conversation: a turn that completed has read everything.
    pub(super) fn unread_back_in_line(&mut self, status: TurnStatus, events: &mut Vec<Event>) {
        self.back_in_line.clear();
        let unread = std::mem::take(&mut self.unread);
        // Claude Code goes on by itself with what it hadn't read when it was stopped, if it still runs. The others forget it.
        let goes_on = self.session.is_some()
            && Agent::of(self.thread.harness.as_str()) == Some(Agent::Claude);
        if status == TurnStatus::Completed || goes_on || unread.is_empty() {
            return;
        }
        let mut messages = Vec::new();
        for Unread {
            item,
            message,
            text,
            ..
        } in unread
        {
            match self.load_item(&item) {
                Ok(Some(mut item)) => {
                    // Nothing to see, for whoever reads the conversation: a thought that said nothing.
                    item.body = ItemBody::Reasoning {
                        text: String::new(),
                    };
                    item.updated_at_ms = super::now_ms();
                    events.push(Event::ItemUpserted { item });
                    self.back_in_line.push(text);
                    messages.push(message);
                }
                // It stays where it is seen.
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(err = %err.message, "put a message back in line");
                }
            }
        }
        if messages.is_empty() {
            return;
        }
        let theirs = messages.iter().any(QueuedMessage::is_the_persons);
        self.goes_after_stop |= theirs
            && self.is_stopped_by_person
            && self.ways().is_some_and(|ways| ways.goes_after_stop);
        self.queue.splice(0..0, messages);
        events.push(self.queue_now());
    }

    /// Whether `notice` says of a message that it was lost, which is in line again.
    pub(super) fn is_back_in_line(&self, notice: &str) -> bool {
        let lost = ["Not sent: ", "The agent may not have read: "];
        let text = lost.iter().find_map(|lost| notice.strip_prefix(lost));
        text.is_some_and(|text| {
            let mut unread = self.unread.iter().map(|u| &u.text);
            unread.any(|t| t == text) || self.back_in_line.iter().any(|t| t == text)
        })
    }

    // -- stopping --------------------------------------------------------------

    /// The person stops the turn: what they have in line goes next, where the agent's terminal does that.
    pub(super) fn stopped_by_person(&mut self) -> CoreResult<Response> {
        let goes = self.turn.is_some()
            && self.ways().is_some_and(|ways| ways.goes_after_stop)
            && self.queue.iter().any(QueuedMessage::is_the_persons);
        self.is_stopped_by_person = self.turn.is_some();
        self.stop_then_send(goes)
    }

    /// The person writes into a turn they have stopped, which isn't over yet: it is for the next one.
    pub(super) fn is_ending(&self) -> bool {
        self.turn.is_some() && self.is_stopped_by_person && self.ways().is_some()
    }

    pub(super) fn wait_for_the_end(&mut self, message: super::Outgoing) -> CoreResult<Response> {
        let answer = self.enqueue(message)?;
        if !self.ways().is_some_and(|ways| ways.goes_after_stop) {
            // Only this one: what waited before it stays.
            let last = self.queue.last().map(|m| m.id);
            self.goes_first = self.goes_first.or(last);
        }
        self.goes_after_stop = true;
        Ok(answer)
    }

    /// Everything in line goes now, message `first` before the others: a turn that runs is stopped for it.
    pub(super) fn send_all_queued(
        &mut self,
        first: Option<u64>,
        stops: oneshot::Sender<()>,
    ) -> CoreResult<Response> {
        let first = match first {
            Some(id) => {
                let Some(index) = self.queue.iter().position(|m| m.id == id) else {
                    return Err(no_longer_queued());
                };
                let before = self.queue.clone();
                let message = self.queue.remove(index);
                self.queue.insert(0, message);
                if index > 0
                    && let Err(err) = self.save_queue()
                {
                    self.queue = before;
                    return Err(err);
                }
                Some(id)
            }
            None => (self.queue.iter())
                .find(|m| m.is_the_persons())
                .map(|m| m.id),
        };
        // It went in the meantime: nothing is stopped for nothing.
        if self.queue.is_empty() {
            return Ok(Response::Ok);
        }
        self.person_goes_on();
        self.goes_first = first;
        if self.turn.is_none() {
            return self.send_first_queued();
        }
        if self.pending_start.is_some() || self.after_compact.is_some() {
            // A stop would drop the message before them, which hasn't gone out: they go right after its turn.
            self.is_wanted(true);
            self.for_the_turn.clear();
            return Ok(Response::Ok);
        }
        let _ = stops.send(());
        self.stop_then_send(true)
    }

    /// The one in line that goes before the others, because the person said so or wrote it as they stopped the turn. The
    /// person sends it, whatever this thread may do.
    pub(super) fn send_the_persons_first(&mut self) -> Option<CoreResult<Response>> {
        let id = self.goes_first.take()?;
        let index = self.queue.iter().position(|m| m.id == id)?;
        let most = self.queue[index].most.take();
        let sent = self.send_with_the_next(index);
        if sent.is_err()
            && let Some(message) = self.queue.iter_mut().find(|m| m.id == id)
        {
            message.most = most;
        }
        Some(sent)
    }

    fn stop_then_send(&mut self, goes: bool) -> CoreResult<Response> {
        // Before the stop, which can end the turn at once.
        self.goes_after_stop = goes;
        let stopped = self.interrupt();
        if stopped.is_err() {
            self.goes_after_stop = false;
            self.is_stopped_by_person = false;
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
