//! What an agent's own reviewer held back (Codex's, in Auto). The agent goes
//! on without it, so the card for it holds no turn: a yes goes to the agent
//! ahead of a message of its own, and the person's next message ends it.

use super::{Outgoing, StepDone, ThreadActor};
use crate::{CoreResult, now_ms};
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event, HELD, MessageFrom, QueuedMessage, RequestId,
    RequestKind, RequestStatus, Response, RuntimeRequest, ThreadId, TurnId,
};
use serde_json::Value;

/// The most that wait for the person; the oldest makes room.
pub(super) const MAX_HELD: usize = 5;
/// In a request's `detail`: the turns that were to tell the agent of the yes,
/// and didn't.
const UNTOLD: &str = "untold_in";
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
            what.remove(UNTOLD);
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
            if let Some(untold) = request.detail.get(UNTOLD) {
                detail[UNTOLD] = untold.clone();
            }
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

    /// The person's yes is taken back, with its message: they stopped, or
    /// went to another agent.
    pub(super) fn take_back_yes(&mut self) -> CoreResult<()> {
        self.take_yes_out_of_line()?;
        let events = self.drop_sent_yes(self.turn_id().as_ref());
        if !events.is_empty() {
            self.core.commit(events)?;
        }
        Ok(())
    }

    /// The same for what still waits in line. One that went out before is
    /// told, or asked for again.
    pub(super) fn take_yes_out_of_line(&mut self) -> CoreResult<()> {
        let before = self.queue.clone();
        let turn = self.turn_id().filter(|_| self.handoff.goes_ahead);
        let events = self.drop_yes(turn.as_ref())?;
        if !events.is_empty()
            && let Err(err) = self.core.commit(events)
        {
            self.queue = before;
            return Err(err);
        }
        self.handoff.goes_ahead = false;
        Ok(())
    }

    /// Whether the agent heard those isn't known, so its message isn't sent
    /// a second time either.
    pub(super) fn drop_sent_yes(&mut self, turn: Option<&TurnId>) -> Vec<Event> {
        let mut sent = std::mem::take(&mut self.yes_on_its_way);
        sent.append(&mut self.yes_not_told);
        for request in &mut sent {
            mark(request, turn);
        }
        said(sent).collect()
    }

    /// The session told the agent of these.
    pub(super) fn yes_was_told(&mut self, told: &[Value]) {
        self.yes_on_its_way
            .retain(|r| !told.contains(&r.detail[HELD]));
    }

    /// The session won't tell the agent of these; the turn's end follows.
    pub(super) fn yes_goes_nowhere(&mut self, untold: &[Value]) {
        let is_it = |r: &mut RuntimeRequest| untold.contains(&r.detail[HELD]);
        self.yes_not_told
            .extend(self.yes_on_its_way.extract_if(.., is_it));
    }

    /// What the agent was not told, when turn `turn` was to: asked for again,
    /// unless a message in line tells of it.
    pub(super) fn not_told(&mut self, turn: Option<&TurnId>) -> Vec<Event> {
        let untold = std::mem::take(&mut self.yes_not_told).into_iter();
        if !self.yes_waits() {
            return asked_again(untold, turn);
        }
        untold
            .map(|mut request| {
                mark(&mut request, turn);
                Event::RequestUpdated { request }
            })
            .collect()
    }

    /// Aere ends in the turn that was to tell the agent. Whoever puts its
    /// message back in line when it starts again finds the yes with it.
    pub(super) fn unsay_not_told(&mut self) -> CoreResult<()> {
        let untold = std::mem::take(&mut self.yes_not_told);
        self.unsay(untold)
    }

    /// [`Self::not_told`], with no turn running.
    pub(super) fn say_not_told(&mut self) {
        let events = self.not_told(None);
        if !events.is_empty()
            && let Err(err) = self.core.commit(events)
        {
            tracing::error!(thread = %self.thread.id, err = %err.message, "ask again for what was allowed");
        }
    }

    /// What waits in line, to be written down with what else happens. `turn`
    /// has the message that was to tell the agent, if one has.
    pub(super) fn drop_yes(&mut self, turn: Option<&TurnId>) -> CoreResult<Vec<Event>> {
        let mut events = self.forget_yes(turn)?;
        let before = self.queue.len();
        self.queue.retain(|m| m.from != Some(MessageFrom::Allowed));
        if self.queue.len() < before {
            events.push(self.queue_now());
        }
        Ok(events)
    }

    /// What the agent can't be told any more, with nothing left to tell it.
    pub(super) fn forget_yes(&self, turn: Option<&TurnId>) -> CoreResult<Vec<Event>> {
        let mut unsaid = self.unsaid()?;
        for request in &mut unsaid {
            mark(request, turn);
        }
        Ok(said(unsaid).collect())
    }

    /// The turn that was to tell the agent failed before it could: the cards
    /// are back.
    pub(super) fn ask_again(&self, turn: Option<&TurnId>) -> CoreResult<Vec<Event>> {
        Ok(asked_again(self.unsaid()?.into_iter(), turn))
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
        if self.turn.is_some() && self.handoff.goes_ahead || self.yes_waits() {
            let mut events = vec![Event::RequestUpdated { request }];
            let line = self.queue.clone();
            if self.yes_waits() {
                // It is as new as this one, should they have stopped the
                // thread after the first.
                let yes = self.queue.iter_mut();
                yes.filter(|m| m.from == Some(MessageFrom::Allowed))
                    .for_each(|m| m.queued_at_ms = super::now_ms());
                events.push(self.queue_now());
            }
            if let Err(err) = self.core.commit_step(events, step) {
                self.queue = line;
                return Err(err);
            }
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
            lifted: None,
            answers: None,
            is_typed: false,
            with_others: Vec::new(),
        };
        self.answer_goes_out(request, message, step)
    }

    /// What the person allowed, for the one message that tells the agent.
    /// Each is said once: written down before it goes.
    pub(super) fn say_allowed(&mut self) -> CoreResult<Vec<RuntimeRequest>> {
        self.handoff.goes_ahead = false;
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

fn mark(request: &mut RuntimeRequest, turn: Option<&TurnId>) {
    if let Some(turn) = turn {
        let detail = &mut request.detail[UNTOLD];
        // Each of them, should several fail one after the other.
        let mut all = detail.as_array().cloned().unwrap_or_default();
        let turn = Value::String(turn.to_string());
        if !all.contains(&turn) {
            all.push(turn);
        }
        *detail = Value::Array(all);
    }
}

/// Opened anew, so that whoever was told of the yes shows the card again.
/// `turn` was to tell the agent of it.
fn asked_again(
    requests: impl Iterator<Item = RuntimeRequest>,
    turn: Option<&TurnId>,
) -> Vec<Event> {
    requests
        .map(|mut request| {
            mark(&mut request, turn);
            request.status = RequestStatus::Open;
            request.decision = None;
            request.opened_at_ms = now_ms();
            Event::RequestOpened { request }
        })
        .collect()
}

/// Aere ended in `turn` of a thread with these requests; `line` is what waits
/// in it now. A yes with no message left to tell of it is asked for again.
pub(crate) fn cut_off(
    turn: &TurnId,
    requests: Vec<RuntimeRequest>,
    line: &[QueuedMessage],
) -> Vec<Event> {
    if line.iter().any(|m| m.from == Some(MessageFrom::Allowed)) {
        return Vec::new();
    }
    asked_again(unsaid(requests), Some(turn))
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

/// Whether turn `turn` was to tell the agent of a yes, and didn't: whatever
/// became of the card since, sent again it would tell of nothing.
pub(crate) fn is_untold(requests: &[RuntimeRequest], turn: &TurnId) -> bool {
    let is_it = |untold: &Value| {
        let mut turns = untold.as_array().into_iter().flatten();
        turns.any(|one| one.as_str() == Some(turn.as_str()))
    };
    requests
        .iter()
        .any(|r| r.detail.get(UNTOLD).is_some_and(is_it))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Two turns that failed before they told it, one after the other.
    #[test]
    fn each_turn_that_did_not_tell_it_is_known() {
        let mut request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: ThreadId::new(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::ToolApproval,
            title: "ls".into(),
            detail: serde_json::json!({ "command": "ls" }),
            options: vec![],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: 0,
            reply: None,
        };
        let (first, second) = (TurnId::new(), TurnId::new());
        for turn in [&first, &second, &second] {
            mark(&mut request, Some(turn));
        }
        assert_eq!(request.detail[UNTOLD].as_array().unwrap().len(), 2);
        let requests = [request];
        assert!(is_untold(&requests, &first) && is_untold(&requests, &second));
        assert!(!is_untold(&requests, &TurnId::new()));
    }
}
