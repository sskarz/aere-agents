// Added for Aere Agents.
//! Questions an agent put to the person in a message of its own and doesn't wait for (Codex's, outside its Plan mode). The card for them
//! holds no turn, as with our own `ask_person`; the answer is a message that goes into the running turn, for the agent may be looking out
//! for it a little, or begins the next.

use super::{Outgoing, StepDone, ThreadActor};
use crate::{CoreResult, now_ms, projects};
use loft_protocol::{
    ASKED_IN, DecisionKind, Event, MessageFrom, Question, RequestId, RequestKind, RequestReply,
    RequestStatus, Response, RuntimeRequest, SaidToAgent, answered_line,
};

impl ThreadActor {
    /// A card for the questions in message `native_id`. Where they can't be asked the message says them, as any other does.
    pub(super) fn asked_in_passing(
        &mut self,
        native_id: &str,
        questions: Vec<Question>,
    ) -> CoreResult<()> {
        let hides = |q: &Question| {
            let mut texts = q.options.iter().map(|option| &option.label);
            aere_tools::hides_text(&q.question) || texts.any(|text| aere_tools::hides_text(text))
        };
        let Some(first) = questions.first() else {
            return Ok(());
        };
        if questions.iter().any(hides) {
            return Ok(());
        }
        let requests = self.core.with_store(|s| s.requests(&self.thread.id))?;
        let open: Vec<_> = (requests.iter())
            .filter(|r| r.status == RequestStatus::Open && projects::is_ask_person(r))
            .collect();
        let is_there = open.iter().any(|r| r.asked_in() == Some(native_id));
        if is_there || open.len() >= aere_tools::limits::QUESTIONS {
            return Ok(());
        }
        let request = RuntimeRequest {
            id: RequestId::new(),
            thread_id: self.thread.id.clone(),
            turn_id: self.turn_id(),
            // (A helper's isn't in the chat.)
            item_id: self.items.get(native_id).cloned(),
            kind: RequestKind::Question,
            title: format!("Question: {}", first.question),
            detail: serde_json::json!({ "questions": questions, ASKED_IN: native_id }),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: now_ms(),
            reply: None,
        };
        let opened = self.core.commit(vec![Event::RequestOpened { request }]);
        opened.map(|_| ())
    }

    /// The person's answers to those of message `native_id`. With every one skipped there is nothing to say to the agent.
    pub(super) fn answer_in_passing(
        &mut self,
        mut request: RuntimeRequest,
        native_id: &str,
        decision: DecisionKind,
        reply: Option<RequestReply>,
        step: Option<StepDone>,
    ) -> CoreResult<Response> {
        let is_no = matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop);
        let answer = |question: &Question| {
            let mut answers = reply.iter().flat_map(|reply| &reply.answers);
            let given = answers.find(|one| one.id == question.id)?;
            let words = given.answers.iter().map(|one| one.trim());
            let words: Vec<&str> = words.filter(|one| !one.is_empty()).collect();
            (!is_no && !words.is_empty()).then(|| words.join(", "))
        };
        let questions = request.questions().into_iter().enumerate();
        let given: Vec<(usize, String, String)> = questions
            .filter_map(|(at, one)| answer(&one).map(|answer| (at, one.question, answer)))
            .collect();
        request.status = RequestStatus::Resolved;
        request.decision = Some(decision);
        request.reply = reply;
        if given.is_empty() {
            let answered = Event::RequestUpdated { request };
            self.core.commit_step(vec![answered], step)?;
            return Ok(Response::Ok);
        }
        let lines = given
            .iter()
            .map(|(_, asked, said)| answered_line(asked, said));
        let agent = self.core.harness(&self.thread.harness);
        let said = agent.and_then(|agent| agent.answers(native_id, &given));
        let from = MessageFrom::Answer {
            said: said.map(|text| SaidToAgent {
                agent: self.thread.harness.clone(),
                text,
            }),
            is_with_question: request.item_id.is_some(),
        };
        let message = Outgoing {
            text: lines.collect::<Vec<_>>().join("\n\n"),
            from: Some(from.clone()),
            ..Outgoing::default()
        };
        let sent = self.answer_goes_out(request, message, step)?;
        let line = self.queue.iter().rev();
        let waits = line.filter(|_| self.turn.is_some() && !self.stop.is_stopped());
        let waits = waits.map(|m| (m.id, &m.from)).next();
        if let Some((id, Some(by))) = waits
            && *by == from
            && let Err(err) = self.send_queued(id)
        {
            // Then it is the next message.
            tracing::debug!(err = %err.message, "an answer waits for the turn's end");
        }
        Ok(sent)
    }
}
