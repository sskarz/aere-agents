// Added for Aere Agents.
//! OpenCode outside of what it was asked: it goes on by itself once a helper
//! ends, and is stopped there.
//!
//! Checked with 2.7.0:
//! - A helper that ends wakes the agent, which then writes with no prompt open
//!   and without a word when it is done. So that is a turn of its own, over
//!   once it has been quiet.
//! - `session/cancel` stops nothing but a prompt. `session/close` stops
//!   whatever a session does, a helper's own too, and wakes whoever waited for
//!   it. So a stop begins with the helpers no other one works for, goes on
//!   with those that waited for them, and comes to the agent last. A session
//!   that was closed goes on after `session/resume`.
//! - Of the helpers of a session that was closed nothing more is told.

use super::{Out, Pending, Translator, helpers, one_line};
use loft_harness::HarnessEvent;
use loft_protocol::{HarnessId, ItemStatus, NoticeLevel, TurnStatus};
use serde_json::{Value, json};
use std::time::Duration;

/// Its words are the last of an answer, unless it calls a tool, which it says
/// at once.
const AFTER_WORDS: Duration = Duration::from_secs(5);
/// After a step or a thought it mostly has more to say, and may be slow.
const AFTER_A_STEP: Duration = Duration::from_secs(60);
/// The same for Antigravity, which says when it has answered.
const AFTER_AN_ANSWER: Duration = Duration::from_secs(2);

/// How long a helper has to end, and all of them together.
const STOP_WAIT: Duration = Duration::from_secs(3);
const STOP_ALL: Duration = Duration::from_secs(12);
/// The same for the conversation to be closed and open again: it starts its
/// tools anew.
const OPEN_WAIT: Duration = Duration::from_secs(30);

/// How far a helper's stop is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// Those that work for it end first.
    Waits,
    Asked,
}

impl Translator {
    pub(super) fn hear_of_closing(&mut self, capabilities: &Value) {
        let closes = capabilities.pointer("/sessionCapabilities/close");
        self.can_close = self.id == HarnessId::OPENCODE
            && closes.is_some_and(|v| !v.is_null())
            && (self.load_session || self.resume_session);
    }

    // -- it goes on ---------------------------------------------------------

    /// Whether `u` begins something outside of any turn.
    pub(super) fn wakes(&self, u: &Value, kind: Option<&str>) -> bool {
        if self.active_prompt.is_some() || self.autonomous_turn {
            return false;
        }
        let says_something = || !super::content_text(&u["content"]).is_empty();
        match self.id.as_str() {
            _ if self.is_antigravity => match kind {
                Some("agent_message_chunk" | "agent_thought_chunk") => says_something(),
                Some("tool_call" | "tool_call_update" | "plan") => true,
                _ => false,
            },
            HarnessId::OPENCODE if helpers::of(u).is_none() => match kind {
                Some("agent_message_chunk" | "agent_thought_chunk") => says_something(),
                // (An update may be of a step from before.)
                Some("tool_call" | "plan") => true,
                _ => false,
            },
            _ => false,
        }
    }

    /// The end of `helper` has whoever waited for it go on, and nothing is
    /// said of that before its first words. In between the agent isn't done.
    pub(super) fn goes_on_after(&mut self, helper: &str) {
        let Some(ended) = self.helpers.get(helper) else {
            return;
        };
        if self.stopping || self.session_id.is_none() || self.active_prompt.is_some() {
            return;
        }
        if self.autonomous_turn {
            // It has said its last only once it has said something of this.
            let is_its_own = ended.parent.as_ref();
            if is_its_own.is_none_or(|parent| !self.helpers.contains_key(parent)) {
                self.said_by_itself += 1;
                self.autonomous_spoke = false;
            }
            return;
        }
        if self.helpers_at_work().next().is_none() {
            self.said_by_itself += 1;
            self.woken_by = Some(helpers::label(&ended.name));
        }
    }

    /// How long the agent has to be quiet for the turn it began by itself to
    /// be over, and how much it had said by then: the time begins again with
    /// anything more. `None`: it isn't over. The same for one that a helper's
    /// end was to begin, and that doesn't come.
    pub(crate) fn settles(&self) -> Option<(u64, Duration)> {
        if self.woken_by.is_some() {
            return Some((self.said_by_itself, AFTER_A_STEP));
        }
        if !self.autonomous_turn || self.active_prompt.is_some() || self.stopping {
            return None;
        }
        if self.is_antigravity {
            let is_over = self.autonomous_settle && self.approvals.is_empty();
            return is_over.then_some((0, AFTER_AN_ANSWER));
        }
        let works = self
            .tools
            .values()
            .any(|tool| tool.helper.is_none() && !tool.done && !tool.refused);
        if works || self.approvals.any(|open| open.helper.is_none()) {
            return None;
        }
        let lasts = match self.autonomous_spoke {
            true => AFTER_WORDS,
            false => AFTER_A_STEP,
        };
        Some((self.said_by_itself, lasts))
    }

    pub(crate) fn finish_autonomous_turn(&mut self) -> Vec<Out> {
        if self.woken_by.take().is_some() {
            return self.sync_background_tasks();
        }
        match self.settles() {
            Some(_) => self.end_turn(TurnStatus::Completed, None),
            None => vec![],
        }
    }

    // -- it is stopped ------------------------------------------------------

    /// Stop all there is. Pressed again meanwhile, that takes back only what
    /// was sent since.
    pub fn interrupt(&mut self) -> Vec<Out> {
        if self.stopping || self.closing {
            let turn = self.active_prompt.is_some() || self.autonomous_turn;
            return match turn || self.queued.is_empty() {
                true => vec![],
                false => self.stop_answer(),
            };
        }
        let helpers = self.can_close && self.is_at_work("");
        let by_itself = self.can_close && self.autonomous_turn && self.active_prompt.is_none();
        let is_woken = self.woken_by.take().is_some();
        let mut out = self.sync_background_tasks();
        if !helpers && !by_itself && !(is_woken && self.can_close) {
            out.extend(self.stop_answer());
            return out;
        }
        if !by_itself && self.active_prompt.is_none() && !self.queued.is_empty() {
            // The message that hasn't gone out: its turn is over at once.
            out.extend(self.stop_answer());
        }
        out.extend(self.cancel_approvals());
        self.interrupted = by_itself || self.active_prompt.is_some();
        self.stopping = true;
        self.stop_steps += 1;
        self.stop_helpers(None);
        out.extend(self.go_on_stopping());
        out
    }

    /// Stop the helper that the call `step` began, and those that work for
    /// it. The agent goes on without it.
    pub(crate) fn stop_helper(&mut self, step: &str) -> Vec<Out> {
        let helper = self.helpers.iter().find(|(_, helper)| helper.is(step));
        let Some(session) = helper.map(|(session, _)| session.clone()) else {
            return vec![];
        };
        if !self.can_close {
            return self.still_works(&[session]);
        }
        self.stop_steps += 1;
        self.stop_helpers(Some(&session));
        self.go_on_stopping()
    }

    /// `session` works. If whoever it works for is being stopped, so is it.
    pub(super) fn stop_newcomer(&mut self, session: &str) {
        if self.stopping {
            return self.stop_helpers(None);
        }
        let stopped = self
            .helpers
            .iter()
            .filter(|(_, helper)| helper.stop.is_some());
        let stopped: Vec<_> = stopped.map(|(of, _)| of.clone()).collect();
        for of in stopped.iter().filter(|of| *of != session) {
            self.stop_helpers(Some(of));
        }
    }

    /// Whether an answer to what `helper` asks (`None`: the agent itself)
    /// would only have it go on with what the person stopped.
    pub(super) fn is_stopped(&self, helper: Option<&str>) -> bool {
        let helper = helper.and_then(|helper| self.helpers.get(helper));
        self.stopping || self.closing || helper.is_some_and(|helper| helper.stop.is_some())
    }

    /// Mark who has to end: whoever is at work, for `of` if that is given,
    /// and those that wait for one of them, which would be woken.
    fn stop_helpers(&mut self, of: Option<&str>) {
        let running = self.helpers.iter().filter(|(_, helper)| helper.works());
        let running: Vec<String> = running.map(|(session, _)| session.clone()).collect();
        for session in running {
            let mut line = Vec::new();
            let mut next = Some(session);
            while let Some(session) = next.take().filter(|s| !line.contains(s)) {
                let Some(helper) = self.helpers.get(&session) else {
                    break;
                };
                if of != Some(&session) {
                    next.clone_from(&helper.parent);
                }
                line.push(session);
            }
            if of.is_some_and(|of| line.last().is_none_or(|last| last != of)) {
                continue;
            }
            for session in line {
                if let Some(helper) = self.helpers.get_mut(&session) {
                    helper.stop.get_or_insert(Stop::Waits);
                }
            }
        }
    }

    /// Close whoever nobody works for any more, and then the agent.
    pub(super) fn go_on_stopping(&mut self) -> Vec<Out> {
        let busy = |session: &str| {
            let mut all = self.helpers.values();
            all.any(|h| h.stop.is_some() && h.parent.as_deref() == Some(session))
        };
        let waiting = self.helpers.iter();
        let waiting = waiting.filter(|(session, h)| h.stop == Some(Stop::Waits) && !busy(session));
        let ready: Vec<String> = waiting.map(|(session, _)| session.clone()).collect();
        let mut out = Vec::new();
        for session in ready {
            if let Some(helper) = self.helpers.get_mut(&session) {
                helper.stop = Some(Stop::Asked);
            }
            out.push(self.close_helper(session));
        }
        if self.stopping && !self.waits_for_helpers() {
            self.stopping = false;
            out.extend(self.stop_agent());
        }
        out
    }

    fn close_helper(&mut self, session: String) -> Out {
        self.stop_steps += 1;
        let params = json!({ "sessionId": session });
        Out::Send(self.request(Pending::CloseHelper(session), "session/close", params))
    }

    /// Whether a helper that was told to end hasn't yet.
    fn waits_for_helpers(&self) -> bool {
        self.helpers.values().any(|helper| helper.stop.is_some())
    }

    /// While something is being stopped: how far that is, how long it may stay
    /// there, and, if there are more steps, how long all of them may take.
    /// Past either, [`Translator::give_up_stopping`].
    pub(crate) fn stops(&self) -> Option<(u64, Duration, Option<Duration>)> {
        match self.closing {
            true => Some((self.stop_steps, OPEN_WAIT, None)),
            false => {
                let waits = self.waits_for_helpers();
                waits.then_some((self.stop_steps, STOP_WAIT, Some(STOP_ALL)))
            }
        }
    }

    /// One at work says itself that it ended. One that hadn't begun, or that
    /// waited for its own helper, says nothing more.
    pub(super) fn helper_closed(&mut self, session: &str) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(helper) = self.helpers.get_mut(session)
            && helper.stop == Some(Stop::Asked)
            && !helper.is_running
        {
            helper.stop = None;
            if helper.is_open {
                out.extend(self.helper_ends(session, ItemStatus::Declined, None));
            }
        }
        out.extend(self.go_on_stopping());
        out
    }

    /// A helper that began while the conversation was closed, which says
    /// nothing more of it.
    pub(super) fn close_latecomer(&mut self, session: String, says: &Value) -> Vec<Out> {
        let begins = matches!(says["status"].as_str(), Some("created" | "running"));
        match self.closing && begins && !session.is_empty() {
            true => vec![self.close_helper(session)],
            false => vec![],
        }
    }

    /// Those that haven't ended in time work on, unless nothing else goes on:
    /// then the process ends, and they with it.
    pub(crate) fn give_up_stopping(&mut self) -> Vec<Out> {
        let late = self.helpers.iter_mut();
        let late = late.filter_map(|(session, helper)| {
            (helper.stop.take().is_some() && helper.works()).then(|| session.clone())
        });
        let late: Vec<String> = late.collect();
        let is_all = std::mem::take(&mut self.stopping);
        if self.closing || is_all && self.active_prompt.is_none() && !late.is_empty() {
            return self.end_process();
        }
        let mut out = self.still_works(&late);
        if is_all {
            out.extend(self.stop_agent());
        }
        out
    }

    /// It doesn't do as it is told: another process goes on with the
    /// conversation. ([`Translator::is_lost`])
    pub(super) fn end_process(&mut self) -> Vec<Out> {
        self.is_lost = true;
        self.closing = false;
        self.session_id = None;
        self.woken_by = None;
        let mut out = self.cancel_approvals();
        if self.autonomous_turn {
            out.extend(self.end_turn(TurnStatus::Interrupted, None));
        } else if !self.queued.is_empty() {
            let why = format!(
                "{} didn’t stop, so its process was ended. Send the message again.",
                self.agent
            );
            out.push(Out::Event(HarnessEvent::Unsent));
            out.push(Out::Event(HarnessEvent::TurnCompleted {
                status: TurnStatus::Failed,
                usage: None,
                error: Some(why),
            }));
            out.extend(self.drop_queued());
        }
        out
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.is_lost
    }

    /// The steps of these helpers may be shown as stopped already.
    fn still_works(&mut self, sessions: &[String]) -> Vec<Out> {
        let mut out = Vec::new();
        for helper in sessions.iter().filter_map(|s| self.helpers.get(s)) {
            if let Some(native_id) = helper.step.clone().filter(|_| helper.is_open) {
                out.push(Out::Event(HarnessEvent::ItemReopened { native_id }));
            }
            let name = match helper.name.as_str() {
                "" => "A subagent".to_owned(),
                name => format!("The subagent “{}”", one_line(name, 120)),
            };
            out.push(Self::notice(
                NoticeLevel::Warning,
                format!("{name} couldn’t be stopped and still works."),
            ));
        }
        out
    }

    /// The agent itself, once no helper is left that would wake it.
    fn stop_agent(&mut self) -> Vec<Out> {
        if self.active_prompt.is_some() {
            return self.stop_answer();
        }
        let mut out = Vec::new();
        if let Some(session) = self.session_id.take() {
            // Until it is open again messages wait, and what is still said of
            // the work that was stopped isn't heard.
            self.replaying = true;
            self.closing = true;
            self.stop_steps += 1;
            self.resume = Some(session.clone());
            let params = json!({ "sessionId": session });
            out.push(Out::Send(self.request(
                Pending::CloseSession,
                "session/close",
                params,
            )));
        }
        if self.autonomous_turn {
            out.extend(self.end_turn(TurnStatus::Interrupted, None));
        }
        out
    }

    /// The same conversation again, with nothing going on in it.
    pub(super) fn open_again(&mut self) -> Vec<Out> {
        self.stop_steps += 1;
        let mut out = Vec::new();
        let left = self.helpers.iter().filter(|(_, helper)| helper.works());
        let left: Vec<String> = left.map(|(session, _)| session.clone()).collect();
        for session in left {
            out.extend(self.helper_ends(&session, ItemStatus::Declined, None));
        }
        for helper in self.helpers.values_mut() {
            (helper.is_told, helper.is_running) = (false, false);
        }
        // It has the conversation: nothing has to be told again.
        self.load_session &= !self.resume_session;
        out.extend(self.open_session());
        out
    }
}

#[cfg(test)]
mod tests;
