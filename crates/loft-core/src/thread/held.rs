//! What an agent's own reviewer held back (Codex's, in Auto). The agent goes
//! on without it, so the card for it holds no turn: a yes goes to the agent
//! ahead of a message of its own, and the person's next message ends it.

use super::{Outgoing, StepDone, ThreadActor};
use crate::{CoreResult, now_ms};
use loft_harness::SessionCommand;
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event, HELD, MessageFrom, RequestId, RequestKind,
    RequestStatus, Response, RuntimeRequest,
};
use serde_json::Value;

/// The most that wait for the person; the oldest makes room.
pub(super) const MAX_HELD: usize = 5;
/// The message that follows a yes. In Aere's words only: Codex's reviewer goes
/// by what the person says, so nothing of the agent's stands in it. What is
/// allowed says the review itself.
pub(super) const GO_AHEAD: &str = "I allow what was held back, this once. Go ahead.";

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
        let input = all.get("input").cloned();
        all.insert(HELD.to_owned(), approval);
        let mut open = self.open_held()?;
        let is_same =
            |r: &&mut RuntimeRequest| r.title == title && r.detail.get("input") == input.as_ref();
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

    /// The person went on without them, or with another agent.
    pub(super) fn drop_held(&self) -> CoreResult<Vec<Event>> {
        Ok(expired(self.open_held()?.into_iter()))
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
        let message = Outgoing {
            text: GO_AHEAD.into(),
            attachments: Vec::new(),
            from: Some(MessageFrom::Allowed),
            most: None,
        };
        self.answer_goes_out(request, message, step)
    }

    /// Say to the agent what the person allowed since its last message. Each
    /// is said once: written down before it goes.
    pub(super) fn say_allowed(&mut self) -> CoreResult<()> {
        let requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        let mut approvals = Vec::new();
        let mut events = Vec::new();
        for mut request in requests {
            let is_yes = request.status == RequestStatus::Resolved
                && request.decision == Some(DecisionKind::AllowOnce);
            if let Some(held) = request.detail.get_mut(HELD).filter(|held| held.is_object())
                && is_yes
            {
                approvals.push(std::mem::replace(held, Value::Bool(true)));
                events.push(Event::RequestUpdated { request });
            }
        }
        if events.is_empty() {
            return Ok(());
        }
        self.core.commit(events)?;
        if let Some(session) = &self.session {
            for approval in approvals {
                let _ = session.commands.send(SessionCommand::AllowHeld(approval));
            }
        }
        Ok(())
    }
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
