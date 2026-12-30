// Added for Aere Agents.
//! The question whether this chat may work on another machine (`machine_work.rs`). The `ssh` that wants to know may be gone long before the
//! person comes back, so the card holds no turn and outlives it; an answer that no `ssh` waits for is the agent's next message.

use super::{Outgoing, StepDone, ThreadActor};
use crate::{CoreResult, now_ms};
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event, MessageFrom, OnMachine, RequestId, RequestKind,
    RequestStatus, Response, RuntimeRequest,
};
use serde_json::Value;

/// The most that wait at once.
const MOST: usize = 3;

impl ThreadActor {
    fn asked_machines(&self) -> CoreResult<Vec<RuntimeRequest>> {
        let mut requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        requests.retain(|r| r.status == RequestStatus::Open && r.on_machine().is_some());
        Ok(requests)
    }

    /// One card for each machine, however many `ssh` want to go there.
    pub(super) fn ask_machine(
        &mut self,
        on: &OnMachine,
        title: String,
        detail: Value,
    ) -> CoreResult<Response> {
        let open = self.asked_machines()?;
        let is_there = |r: &RuntimeRequest| r.on_machine().is_some_and(|it| it.id == on.id);
        if open.iter().any(is_there) || self.core.is_machine_answered(&self.thread.id, on) {
            return Ok(Response::Ok);
        }
        if open.len() >= MOST {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "The person has other questions of this chat to answer first.",
            ));
        }
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            item_id: None,
            kind: RequestKind::ToolApproval,
            title,
            detail,
            options: vec![
                DecisionKind::AllowOnce,
                DecisionKind::AllowSession,
                DecisionKind::Deny,
            ],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        self.core.commit(vec![Event::RequestOpened { request }])?;
        Ok(Response::Ok)
    }

    pub(super) fn answer_machine(
        &mut self,
        request: RuntimeRequest,
        on: &OnMachine,
        decision: DecisionKind,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        if !request.options.contains(&decision) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "this answer was not among the choices",
            ));
        }
        // First: the agent may be off again before the next line here.
        let owed = self.core.machine_answered(&self.thread.id, on, decision);
        self.machine_is_answered(request, decision, owed, step)
    }

    /// `owed`: what the agent has still to be told.
    fn machine_is_answered(
        &mut self,
        mut request: RuntimeRequest,
        decision: DecisionKind,
        owed: Option<String>,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        request.status = RequestStatus::Resolved;
        request.decision = Some(decision);
        match owed {
            None => {
                self.person_goes_on();
                let answered = vec![Event::RequestUpdated { request }];
                self.core.commit_step(answered, step)?;
                Ok(Response::Ok)
            }
            Some(text) => {
                let message = Outgoing {
                    from: Some(MessageFrom::answer()),
                    ..Outgoing::typed(text, Vec::new())
                };
                self.answer_goes_out(request, message, step)
            }
        }
    }

    /// Every chat may work there now: the person said so in another one, or in Settings.
    pub(super) fn machine_is_allowed(&mut self, on: &OnMachine) -> CoreResult<()> {
        let mut asked = self.asked_machines()?.into_iter();
        let asked = asked.find(|r| r.on_machine().is_some_and(|it| it.id == on.id));
        if let Some(request) = asked
            && let Some(owed) = self.core.machine_is_allowed(&self.thread.id, on)
        {
            self.machine_is_answered(request, DecisionKind::AllowOnce, owed, None)?;
        }
        Ok(())
    }

    /// Nobody may work there any more, or who asked is gone (`None`: for every machine): nothing is left to answer.
    pub(super) fn withdraw_machine(&mut self, id: Option<&str>) -> CoreResult<()> {
        let events: Vec<_> = (self.asked_machines()?.into_iter())
            .filter(|r| id.is_none_or(|id| r.on_machine().is_some_and(|it| it.id == id)))
            .map(|mut request| {
                request.status = RequestStatus::Expired;
                Event::RequestUpdated { request }
            })
            .collect();
        if events.is_empty() {
            return Ok(());
        }
        self.core.commit(events).map(|_| ())
    }

    /// What the chat's header shows.
    pub(super) fn is_on_machines(&mut self) -> CoreResult<()> {
        let machines = self.core.machines_of(&self.thread.id);
        if self.thread.on_machines == machines {
            return Ok(());
        }
        let mut thread = self.thread.clone();
        thread.on_machines = machines;
        // Not activity: keep `updated_at_ms` (sidebar order).
        self.core.commit(vec![Event::ThreadUpdated {
            thread: thread.clone(),
        }])?;
        self.thread = thread;
        Ok(())
    }
}
