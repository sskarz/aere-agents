//! What an agent's own reviewer held back (Codex's, in Auto). The agent goes
//! on without it, so the card for it holds no turn: a yes goes to the agent
//! ahead of a message of its own, and the person's next message ends it.

use super::{Outgoing, StepDone, ThreadActor};
use crate::{CoreResult, now_ms};
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event, HELD, MessageFrom, QueuedMessage, RequestId,
    RequestKind, RequestStatus, Response, RuntimeRequest, ThreadId, Turn,
};
use serde_json::Value;

/// The most that wait for the person; the oldest makes room.
pub(super) const MAX_HELD: usize = 5;
/// The message that follows a yes. In Aere's words only: Codex's reviewer goes
/// by what the person says, so nothing of the agent's stands in it, and it is
/// no leave for anything that the approval before it doesn't name.
pub(super) const GO_AHEAD: &str = "Go ahead with what you were just told I allow, this once. \
     Nothing else that was refused is allowed.";

impl ThreadActor {
    /// A card for a step the reviewer refused. Tried again and refused again,
    /// it stays the one card, which allows the last try.
    pub(super) fn hold_back(
        &mut self,
        kind: RequestKind,
        title: String,
        mut detail: Value,
        approval: Value,
    ) -> CoreResult<()> {
        let Some(all) = detail.as_object_mut() else {
            return Ok(());
        };
        // Anything else about it makes it another step, with a card of its
        // own: what the person is reading never changes.
        let what = |detail: &serde_json::Map<String, Value>| {
            let mut what = detail.clone();
            what.remove(HELD);
            what.remove("decision_reason");
            what
        };
        let this = what(all);
        all.insert(HELD.to_owned(), approval);
        let mut open = self.open_held()?;
        let is_same = |r: &&mut RuntimeRequest| {
            r.title == title && r.detail.as_object().map(what).as_ref() == Some(&this)
        };
        if let Some(same) = open.iter_mut().find(is_same) {
            let mut request = same.clone();
            request.detail = detail;
            return (self.core.commit(vec![Event::RequestUpdated { request }])).map(|_| ());
        }
        open.sort_by_key(|r| r.opened_at_ms);
        let too_many = (open.len() + 1).saturating_sub(MAX_HELD);
        let mut events = expired(open.into_iter().take(too_many));
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            // Over the message box, not in the step: that is soon far up.
            item_id: None,
            kind,
            title,
            detail,
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        events.push(Event::RequestOpened { request });
        self.core.commit(events).map(|_| ())
    }

    fn open_held(&self) -> CoreResult<Vec<RuntimeRequest>> {
        let mut requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        requests.retain(|r| r.status == RequestStatus::Open && r.is_held());
        Ok(requests)
    }

    /// The person went on without those that had come by `written_at_ms`, when
    /// they wrote; without any, with another agent or a thread put away.
    pub(super) fn drop_held(&self, written_at_ms: Option<i64>) -> CoreResult<Vec<Event>> {
        let mut open = self.open_held()?;
        open.retain(|r| written_at_ms.is_none_or(|at| r.opened_at_ms <= at));
        Ok(expired(open.into_iter()))
    }

    fn unsaid(&self) -> CoreResult<Vec<RuntimeRequest>> {
        let requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        Ok(unsaid(requests).collect())
    }

    /// The person's yes is taken back, with its message: they stopped, took
    /// that message out of the line, or went to another agent.
    pub(super) fn take_back_yes(&mut self) -> CoreResult<()> {
        let before = self.queue.clone();
        let events = self.drop_yes()?;
        if !events.is_empty()
            && let Err(err) = self.core.commit(events)
        {
            self.queue = before;
            return Err(err);
        }
        self.goes_ahead = false;
        Ok(())
    }

    /// The same, to be written down with what else happens.
    pub(super) fn drop_yes(&mut self) -> CoreResult<Vec<Event>> {
        let mut events = self.forget_yes()?;
        let before = self.queue.len();
        self.queue.retain(|m| m.from != Some(MessageFrom::Allowed));
        if self.queue.len() < before {
            events.push(self.queue_now());
        }
        Ok(events)
    }

    /// What the agent can't be told any more, with nothing left to tell it.
    pub(super) fn forget_yes(&self) -> CoreResult<Vec<Event>> {
        Ok(said(self.unsaid()?).collect())
    }

    /// The turn that was to tell the agent failed before it could: the cards
    /// are back.
    pub(super) fn ask_again(&self) -> CoreResult<Vec<Event>> {
        Ok(asked_again(self.unsaid()?.into_iter()))
    }

    /// The message that tells of a yes waits in line.
    pub(super) fn yes_waits(&self) -> bool {
        let mut line = self.queue.iter();
        line.any(|m| m.from == Some(MessageFrom::Allowed))
    }

    /// A no is only kept: the agent already went on without it.
    pub(super) fn answer_held(
        &mut self,
        mut request: RuntimeRequest,
        decision: DecisionKind,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        if !request.options.contains(&decision) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "this answer was not among the choices",
            ));
        }
        request.status = RequestStatus::Resolved;
        request.decision = Some(decision);
        if decision == DecisionKind::Deny {
            request.detail[HELD] = Value::Bool(true);
            let answered = Event::RequestUpdated { request };
            self.core.commit_step(vec![answered], step)?;
            return Ok(Response::Ok);
        }
        // A message that is on its way speaks for this yes too.
        if self.turn.is_some() && self.goes_ahead || self.yes_waits() {
            let answered = Event::RequestUpdated { request };
            self.core.commit_step(vec![answered], step)?;
            // After a turn that failed that message rests in line, until the
            // person goes on.
            if self.turn.is_none() && self.queue.iter().all(|m| m.from.is_some()) {
                self.person_goes_on();
                self.send_next_queued();
            }
            return Ok(Response::Ok);
        }
        let message = Outgoing {
            text: GO_AHEAD.into(),
            attachments: Vec::new(),
            from: Some(MessageFrom::Allowed),
            most: None,
            may_answer: false,
        };
        self.answer_goes_out(request, message, step)
    }

    /// What the person allowed, for the one message that tells the agent.
    /// Each is said once: written down before it goes.
    pub(super) fn say_allowed(&mut self) -> CoreResult<Vec<RuntimeRequest>> {
        self.goes_ahead = false;
        let unsaid = self.unsaid()?;
        if !unsaid.is_empty() {
            self.core.commit(said(unsaid.clone()).collect())?;
        }
        Ok(unsaid)
    }

    /// The message with these never left.
    pub(super) fn unsay(&self, yes: Vec<RuntimeRequest>) -> CoreResult<()> {
        if yes.is_empty() {
            return Ok(());
        }
        let as_before = |request| Event::RequestUpdated { request };
        (self.core.commit(yes.into_iter().map(as_before).collect())).map(|_| ())
    }
}

/// Those the person said yes to and the agent hasn't heard of.
fn unsaid(requests: Vec<RuntimeRequest>) -> impl Iterator<Item = RuntimeRequest> {
    requests.into_iter().filter(|r| {
        r.status == RequestStatus::Resolved
            && r.decision == Some(DecisionKind::AllowOnce)
            && r.detail.get(HELD).is_some_and(Value::is_object)
    })
}

/// Opened anew, so that whoever was told of the yes shows the card again.
pub(super) fn asked_again(requests: impl Iterator<Item = RuntimeRequest>) -> Vec<Event> {
    requests
        .map(|mut request| {
            request.status = RequestStatus::Open;
            request.decision = None;
            request.opened_at_ms = now_ms();
            Event::RequestOpened { request }
        })
        .collect()
}

/// Aere ended in a turn of a thread with these requests; `line` is what waits
/// in it now. A yes with no message left to tell of it is asked for again.
pub(crate) fn cut_off(requests: Vec<RuntimeRequest>, line: &[QueuedMessage]) -> Vec<Event> {
    if line.iter().any(|m| m.from == Some(MessageFrom::Allowed)) {
        return Vec::new();
    }
    asked_again(unsaid(requests))
}

/// The chat with these requests is put away: no yes of before is given in it
/// when it comes back.
pub(crate) fn put_away(
    id: &ThreadId,
    requests: Vec<RuntimeRequest>,
    line: &[QueuedMessage],
) -> Vec<Event> {
    let mut events: Vec<Event> = said(unsaid(requests).collect()).collect();
    let mut queue = line.to_vec();
    queue.retain(|m| m.from != Some(MessageFrom::Allowed));
    if queue.len() < line.len() {
        let thread_id = id.clone();
        events.push(Event::QueueUpdated { thread_id, queue });
    }
    events
}

/// Whether turn `last` never told the agent of the yes it was for: that is
/// asked for again.
pub(crate) fn is_asked_again(requests: &[RuntimeRequest], last: &Turn) -> bool {
    requests.iter().any(|r| {
        r.status == RequestStatus::Open
            && r.is_held()
            && last
                .ended_at_ms
                .is_some_and(|ended| r.opened_at_ms >= ended)
    })
}

pub(super) fn approvals(yes: &[RuntimeRequest]) -> Vec<Value> {
    yes.iter().map(|r| r.detail[HELD].clone()).collect()
}

/// What the agent needs of them isn't kept, so it can't be said again.
fn said(requests: Vec<RuntimeRequest>) -> impl Iterator<Item = Event> {
    requests.into_iter().map(|mut request| {
        request.detail[HELD] = Value::Bool(true);
        Event::RequestUpdated { request }
    })
}

fn expired(requests: impl Iterator<Item = RuntimeRequest>) -> Vec<Event> {
    requests
        .map(|mut request| {
            request.status = RequestStatus::Expired;
            request.detail[HELD] = Value::Bool(true);
            Event::RequestUpdated { request }
        })
        .collect()
}
