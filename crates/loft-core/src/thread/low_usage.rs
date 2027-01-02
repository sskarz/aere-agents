// Changed for Aere Agents.
//! What happens when a thread's agent is nearly out of its plan, or a limit
//! stopped it: another agent goes on, if the person says so (`Thread::low`,
//! `Request::HandOff`) or has said so for good (`[threads] when_low`).
//!
//! The look is after a turn, never during one and never on a clock. When the
//! agent changes:
//!
//! - It gets a mode that allows as much as the one the old one ran in, never
//!   its own default; or it asks about everything, where that mode is each
//!   agent's own idea ([`mode_there`]). It is one of those the new agent offers,
//!   or it gets no message until the person has picked. By itself the engine
//!   only picks an agent that is known to keep to it.
//! - What was allowed the old one for the session or a site is over.
//! - No turn is sent a second time: one that was cut off goes on with a short
//!   message, as at the reset.
//! - Work the old agent left in the background is waited for. What it still has
//!   open, such as a job for later, ends only by the person's word.
//! - One that couldn't begin, or was stopped before, gives the chat back to the
//!   one a limit stopped, with its mode and its wait for the reset, and the
//!   person is asked. That is kept with the thread (`Thread::left`), so that a
//!   restart in the middle changes nothing. One that only has no mode for it
//!   keeps the chat, and goes on once the person has picked one.
//! - It ends: only an agent that isn't nearly out itself is picked, and only so
//!   many times without a word from the person.

use super::{ThreadActor, ThreadCmd};
use crate::agent_limits::{label, rank, thread_level};
use crate::forks::harness_display;
use crate::handoff::is_lost;
use crate::plan_use::Other;
use crate::{Core, CoreResult};
use loft_harness::SaysPlan;
use loft_harness::modes::{Picked, fitting};
use loft_protocol::{
    AttachmentRef, ErrorBody, ErrorCode, HarnessId, Item, ItemBody, ItemStatus, LeftAgent,
    LeftStage, LimitStop, LowUsage, MessageFrom, NoticeLevel, OtherAgent, PermissionMode, Response,
    Thread, ThreadStatus, Told, Turn, TurnStatus,
};
use loft_store::now_ms;

/// From here on (percent used) the next message waits for the answer, where
/// another agent may take over by itself.
const NEAR: f64 = 80.0;
/// How often agents take over from each other with no word from the person.
pub(super) const MAX_IN_A_ROW: u8 = 3;
/// So many times [`Core::soon`], five minutes, what comes by itself waits for
/// the person to be done choosing an agent.
const CHOOSING: u32 = 150;
/// The longest line of [`told`].
const MAX_LINE: usize = 240;

/// `[threads] when_low`.
#[derive(Debug, Clone, PartialEq)]
enum WhenLow {
    Ask,
    MostLeft,
    To(HarnessId),
}

impl WhenLow {
    fn parse(setting: &str) -> Self {
        match setting {
            "" | "ask" => Self::Ask,
            "most_left" => Self::MostLeft,
            harness => Self::To(HarnessId(harness.to_owned())),
        }
    }
}

/// What a look at the plan found.
#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    /// Percent used, if the agent said.
    used: Option<f64>,
    resets_at_ms: Option<i64>,
    /// Asked about only if the thread's agent is nearly out.
    others: Vec<Other>,
}

/// The actor's side of it.
#[derive(Default)]
pub(super) struct Look {
    /// The look whose answer counts; a turn since makes it moot.
    number: u64,
    /// The queue waits for that answer.
    holds_queue: bool,
    /// So does the turn a limit ended: another agent may go on with it.
    decides: bool,
    /// Look again once nothing of the old agent's is in the way.
    again: bool,
    /// The person picked an agent for a turn that was cut off, and hasn't said
    /// yet that it goes on: they are still choosing, until then at the latest.
    /// Whoever closes the window doesn't say it.
    pub(super) choosing: Option<tokio::time::Instant>,
    in_a_row: u8,
}

fn percent(p: f64) -> u8 {
    // Both ends are in range, and a nearly used-up plan never reads as a
    // used-up one.
    p.clamp(0.0, 100.0).floor() as u8
}

impl Core {
    /// How much `to` may do where it goes on for `thread`'s agent, in the same
    /// thread or a fork.
    pub(crate) fn level_there(&self, thread: &Thread, to: &HarnessId) -> PermissionMode {
        let own = thread_level(self.defaults_for(thread, to).1);
        mode_there(thread_level(thread.permission_mode), own)
    }

    /// Whether `harness` surely keeps to `mode`: it offers one that allows no
    /// more, and is one of the two that were seen to ask then. Of the others'
    /// modes only the names are known.
    fn keeps_to(&self, harness: &HarnessId, mode: PermissionMode) -> bool {
        mode == PermissionMode::FullAccess
            || harness.is_seen_to_ask() && fitting(&self.modes(harness), mode).is_some()
    }

    /// Whether another agent than `thread`'s was cut off in its last turn. A
    /// command (`/compact`) was for that agent alone.
    pub(crate) fn was_cut_off(&self, thread: &Thread) -> CoreResult<bool> {
        if thread.limit.is_some() {
            // It waits for its own reset.
            return Ok(false);
        }
        let mut turns = self.with_store(|s| s.turns(&thread.id))?;
        let Some(mut turn) = turns.pop() else {
            return Ok(false);
        };
        let messages = self.with_store(|s| s.messages_of_last_turn(&thread.id, &turn.id))?;
        if is_all_lost(messages.iter()) {
            // The one before counts.
            let items = self.with_store(|s| s.items(&thread.id))?;
            let is_lost = |turn: &Turn| {
                is_all_lost(items.iter().filter(|item| {
                    matches!(item.body, ItemBody::UserMessage { .. })
                        && item.turn_id.as_ref() == Some(&turn.id)
                }))
            };
            while is_lost(&turn) {
                let Some(before) = turns.pop() else {
                    return Ok(false);
                };
                turn = before;
            }
        }
        if crate::projects::is_back_in_line(&turn) {
            // Nothing was begun, and its message is still in line.
            return Ok(false);
        }
        // One that tried and couldn't begin left it to the one before.
        let by_another = turn.harness.as_ref().is_some_and(|h| *h != thread.harness)
            || self.could_not_begin(thread, &turn)?;
        let cut_off = matches!(turn.status, TurnStatus::Failed | TurnStatus::Interrupted);
        let command = || {
            let said = self.turn_prompt(&thread.id, &turn.id);
            said.is_ok_and(|said| super::is_slash_command(&said.text))
        };
        Ok(by_another && cut_off && !command())
    }

    /// Whether in `turn`, the last one, an agent was to go on for one that a
    /// limit had stopped, and it ended before it did anything.
    fn could_not_begin(&self, thread: &Thread, turn: &Turn) -> CoreResult<bool> {
        // One that was stopped once it had begun keeps the chat.
        let at_limit = thread.left.as_ref().is_some_and(|l| l.limit.is_some());
        match turn.status {
            TurnStatus::Failed => {}
            TurnStatus::Interrupted if at_limit => {}
            _ => return Ok(false),
        }
        let items = self.with_store(|s| s.items(&turn.thread_id))?;
        Ok(took_over(turn, &items) == Some(false))
    }
}

/// Whether nothing of what began a turn got to its agent.
fn is_all_lost<'a>(mut messages: impl Iterator<Item = &'a Item>) -> bool {
    let first = messages.next();
    first.is_some_and(is_lost) && messages.all(is_lost)
}

/// If in `turn` an agent was to go on for one that a limit had stopped:
/// whether it did anything.
pub(crate) fn took_over(turn: &Turn, items: &[Item]) -> Option<bool> {
    let (mut was_to_go_on, mut has_begun) = (false, turn.acted);
    let of_turn = items
        .iter()
        .filter(|i| i.turn_id.as_ref() == Some(&turn.id));
    for item in of_turn {
        match item.body {
            ItemBody::Handoff {
                carries_on: true,
                after_limit: true,
                ..
            } => was_to_go_on = true,
            ItemBody::Handoff { .. }
            | ItemBody::UserMessage { .. }
            | ItemBody::Notice { .. }
            | ItemBody::Error { .. } => {}
            _ => has_begun = true,
        }
    }
    was_to_go_on.then_some(has_begun)
}

impl ThreadActor {
    /// A turn begins: whatever is being looked up is about the time before.
    pub(super) fn look_is_moot(&mut self) {
        self.look.number += 1;
        self.look.decides = false;
        self.look.again = false;
        self.free_the_queue();
    }

    /// What is in line goes on once the agent is known.
    fn free_the_queue(&mut self) {
        let held = std::mem::take(&mut self.look.holds_queue);
        if held && !self.queue.is_empty() {
            self.turn_flow.send_next = true;
            // To the agent it is now, if the person changed it meanwhile.
            self.session_flow.restart_session |=
                self.session.is_some() && !self.session_matches_harness();
        }
    }

    fn when_low(&self) -> WhenLow {
        WhenLow::parse(&self.core.config().threads.when_low)
    }

    /// The person wrote. Asked who goes on, that is an answer: this agent does.
    pub(super) fn person_goes_on(&mut self) {
        self.look.in_a_row = 0;
        if self.when_low() == WhenLow::Ask
            && let Some(low) = &mut self.thread.low
            && !low.others.is_empty()
        {
            low.staying = true;
            if let Err(err) = self.save_quietly() {
                tracing::warn!(thread = %self.thread.id, err = %err.message, "save who stays");
            }
        }
    }

    /// They picked a mode: it counts for the agent before too.
    pub(super) fn person_picked_mode(&mut self) {
        if let Some(left) = &mut self.thread.left {
            left.mode_is_old = true;
        }
    }

    /// They did because the new agent had none for what it was to go on with:
    /// now it can.
    pub(super) fn goes_on_in_mode(&mut self) {
        let waits = |left: &LeftAgent| left.stage == LeftStage::NeedsMode;
        if self.thread.left.as_deref().is_some_and(waits) && self.in_the_way().is_none() {
            self.carry_on();
        }
    }

    /// The new agent has taken up what it is to go on with, or (`began` is
    /// false) has not after all.
    pub(super) fn new_agent_begins(&mut self, began: bool) {
        let (is, to) = match began {
            true => (LeftStage::Starts, LeftStage::Began),
            false => (LeftStage::Began, LeftStage::Starts),
        };
        if self.turn.is_some() && self.thread.left.as_ref().is_some_and(|l| l.stage == is) {
            self.set_stage(to);
        }
    }

    fn set_stage(&mut self, stage: LeftStage) {
        if let Some(left) = &mut self.thread.left {
            left.stage = stage;
            if let Err(err) = self.save_quietly() {
                tracing::warn!(thread = %self.thread.id, err = %err.message, "save how far the new agent is");
            }
        }
    }

    /// The person picked `to`, by hand. In a chat that has begun it is one
    /// agent taking over from another, with the same rules as by itself: no
    /// more freedom than the one before. Going back before anyone has worked
    /// leaves everything as it was.
    pub(super) fn pick_agent(
        &mut self,
        to: HarnessId,
        model: Option<String>,
        effort: Option<String>,
    ) -> CoreResult<Response> {
        if to == self.thread.harness {
            let mode = self.picked();
            return self.set_harness(to, model, effort, mode, |_| ());
        }
        // A fork has a conversation before its first turn.
        let begun = self.thread.parent.is_some()
            || !self
                .core
                .with_store(|s| s.turns(&self.thread.id))?
                .is_empty();
        if !begun {
            let mode = self.mode_to_begin(&to);
            return self.set_harness(to, model, effort, mode, |_| ());
        }
        let back = self.thread.left.as_ref().filter(|left| left.agent == to);
        let goes_back = back.is_some();
        let (mode, limit) = match back {
            Some(left) if !left.mode_is_old => (mode_of(left), left.limit),
            // It may go on by itself at the reset: never with more than it had.
            Some(left) if left.limit.is_some() => {
                let picked = thread_level(self.mode_there(&to).level);
                (lower(mode_of(left), picked), left.limit)
            }
            Some(_) => (self.mode_there(&to), None),
            None => (self.mode_there(&to), None),
        };
        let (before, was) = (self.thread.clone(), self.picked());
        self.set_harness(to, model, effort, mode, |this| {
            if goes_back {
                // What is changed from here on counts the next time.
                this.thread.left = None;
            } else {
                this.has_left(&before, was);
            }
            this.thread.limit = limit;
            this.stay_at_limit(this.thread.is_resolved());
        })?;
        self.turn_mode.carries_on = false;
        self.look.in_a_row = 0;
        self.begin_choosing(std::time::Duration::ZERO)?;
        // To one that is nearly out: they stay with it.
        let model = self.thread.model.as_deref();
        let limit = self.core.plan_use.fullest(&self.thread.harness, model);
        if let Some(limit) = limit.filter(aere_limits::Limit::is_low) {
            self.thread.low = Some(LowUsage {
                used: Some(percent(limit.used)),
                resets_at_ms: limit.resets_at_ms,
                others: Vec::new(),
                staying: true,
            });
            self.save_quietly()?;
        }
        Ok(Response::Thread {
            thread: self.thread.clone(),
        })
    }

    /// Nobody has worked since `before`, when another agent had the thread:
    /// that one has it again, exactly as it was. What was picked for the one
    /// it went to, how much it may do above all, was for that one alone.
    pub(super) fn go_back(&mut self, before: Thread) -> CoreResult<Response> {
        // (What agents wrote may have waited before too, and whoever has the thread gets it.)
        if before.id != self.thread.id || self.queue.iter().any(|m| m.is_persons()) {
            let why = "something else was begun there meanwhile";
            return Err(ErrorBody::new(ErrorCode::Conflict, why));
        }
        let mode = mode_of_thread(&before);
        let harness = before.harness.clone();
        let picked_at = self.thread.left.as_ref().map(|left| left.picked_at_ms);
        let back = self.set_harness(harness, None, None, mode, |this| {
            let now = &mut this.thread;
            now.model = before.model;
            now.own_model = before.own_model;
            now.effort_inherited = before.effort_inherited;
            now.effort = before.effort;
            now.native_session_id = before.native_session_id;
            now.harness_sessions = before.harness_sessions;
            now.left = before.left;
            now.limit = before.limit;
            now.low = before.low;
            now.ran_low = before.ran_low;
        })?;
        // Nobody chooses any more, unless they did before too. What came only since they did waits for nothing else.
        self.look.choosing = None;
        self.line_flags.line_waits = picked_at.is_some_and(|at| {
            let mut line = self.queue.iter();
            line.any(|m| m.queued_at_ms >= at)
        });
        self.begin_choosing_again();
        Ok(back)
    }

    /// The person has picked the thread's agent by hand and is done choosing:
    /// it goes on at once if the one before was cut off, by a limit, a
    /// mistake or a stop. Else it waits for the next message.
    fn go_on_if_cut_off(&mut self) -> CoreResult<Response> {
        self.look.choosing = None;
        if let Some(left) = &mut self.thread.left
            && left.picked_at_ms != 0
        {
            let picked = std::mem::take(&mut left.picked_at_ms);
            if let Err(e) = self.save_quietly() {
                self.thread.left.as_mut().unwrap().picked_at_ms = picked;
                return Err(e);
            }
        }
        if !self.turn_mode.carries_on
            && self.in_the_way().is_none()
            && self.core.was_cut_off(&self.thread)?
        {
            self.carry_on();
        }
        Ok(Response::Ok)
    }

    /// The thread was with another agent, as `before`, in the mode `was`.
    fn has_left(&mut self, before: &Thread, was: Picked) {
        let left = self.thread.left.get_or_insert_with(|| {
            Box::new(LeftAgent {
                agent: before.harness.clone(),
                permission_mode: was.level,
                mode_id: was.id,
                mode_open: was.open,
                mode_unsure: was.unsure,
                mode_is_old: false,
                limit: before.limit,
                stage: LeftStage::Picked,
                picked_at_ms: 0,
            })
        });
        left.stage = LeftStage::Picked;
        left.picked_at_ms = now_ms();
    }

    /// The new agent goes on without a word from the person.
    fn carry_on(&mut self) {
        if let Some(tx) = self.self_tx.upgrade() {
            self.turn_mode.carries_on = true;
            self.set_stage(LeftStage::Starts);
            // The old one may take a while to end.
            self.say_if_changing();
            let _ = tx.send(ThreadCmd::CarryOn);
        }
    }

    /// Whether the thread is between two agents, or between two messages
    /// until it's known who gets the next, for who waits for it.
    pub(super) fn say_if_changing(&self) {
        let changing = self.is_changing();
        self.core.plan_use.set_changing(&self.thread.id, changing);
    }

    pub(super) fn is_changing(&self) -> bool {
        self.look.decides
            || self.look.holds_queue
            || self.turn_mode.carries_on
            || self.next_agent.is_some()
    }

    /// What is in line goes to the agent that goes on, as soon as that is
    /// known, or once the turn is over that this one goes on with.
    pub(super) fn hold_queue(&mut self) {
        if self.is_changing() {
            self.look.holds_queue = true;
            self.turn_flow.send_next = false;
        }
    }

    /// A turn is over as `status`, which nobody was told yet: nobody takes the
    /// thread for idle before [`Self::say_if_changing`] knows.
    /// Whether another agent may go on with it.
    pub(super) fn may_change(&self, status: TurnStatus) -> bool {
        let next = status == TurnStatus::Completed && !self.queue.is_empty();
        let another = self.stopped_by().is_some() && self.when_low() != WhenLow::Ask;
        if next || another || self.next_agent.is_some() {
            self.core.plan_use.set_changing(&self.thread.id, true);
        }
        another
    }

    /// The person stopped it before another agent went on: a limit's agent has
    /// the chat again. What is in line stays there, as when they stop a turn.
    pub(super) fn stop_changing(&mut self) -> bool {
        let changing = self.is_changing();
        if changing {
            self.look.holds_queue = false;
            let starts = std::mem::take(&mut self.turn_mode.carries_on);
            self.look_is_moot();
            if starts && !self.give_back() {
                self.set_stage(LeftStage::Picked);
            }
        }
        changing
    }

    /// The limit that stops the agent. One that has reset stops nobody, though
    /// the thread keeps it until it has gone on.
    fn stopped_by(&self) -> Option<LimitStop> {
        self.thread.limit.filter(|_| !self.reset.waiting)
    }

    /// What was cut off goes on before anything that comes by itself: once the
    /// limit has reset, also if the agent has to start again first, or with the
    /// agent that the person is choosing.
    pub(super) fn goes_on_first(&self) -> bool {
        let at_reset = self.thread.limit.is_some_and(|limit| limit.resume);
        self.turn.is_none() && (at_reset || self.is_choosing())
    }

    pub(super) fn is_choosing(&self) -> bool {
        (self.look.choosing).is_some_and(|until| tokio::time::Instant::now() < until)
    }

    /// They picked an agent `ago`.
    fn begin_choosing(&mut self, ago: std::time::Duration) -> CoreResult<()> {
        self.look.choosing = None;
        let most = (self.core.soon() * CHOOSING).saturating_sub(ago);
        // A message opens a thread that was put away: it goes at once.
        if !most.is_zero() && !self.thread.is_resolved() && self.core.was_cut_off(&self.thread)? {
            self.look.choosing = Some(tokio::time::Instant::now() + most);
            // Whatever comes, it is looked at again.
            self.tell_later(most, ThreadCmd::WriteEnd);
        }
        Ok(())
    }

    /// The engine was ended while they chose, or only what runs for the thread.
    pub(super) fn begin_choosing_again(&mut self) {
        let was_picked = |left: &&LeftAgent| left.stage == LeftStage::Picked;
        let picked = (self.thread.left.as_deref().filter(was_picked)).map(|left| left.picked_at_ms);
        let Some(at) = picked.filter(|at| *at != 0) else {
            return;
        };
        let ago = now_ms().saturating_sub(at).try_into().unwrap_or_default();
        if let Err(err) = self.begin_choosing(std::time::Duration::from_millis(ago)) {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "look what was cut off");
        }
        // What came meanwhile waits no longer than they had.
        self.line_flags.line_waits = self.queue.iter().any(|m| !m.is_persons());
    }

    /// Whether the agent is at work here on what paid for it before.
    pub(super) fn is_on_former(&self) -> bool {
        let pays = &self.core.plan_use;
        self.session.is_some() && pays.is_on_former(&self.thread.harness, self.session_began)
    }

    /// A turn ended as `status`: see whether the agent is nearly out.
    pub(super) fn turn_ended(&mut self, status: TurnStatus) {
        let harness = &self.thread.harness;
        match self.stopped_by() {
            _ if self.is_on_former() => {}
            Some(limit) => self.core.plan_use.stopped(harness, limit.resets_at_ms),
            None if status == TurnStatus::Completed => self.core.plan_use.works(harness),
            None => {}
        }
        if status == TurnStatus::Failed && self.says_plan() == SaysPlan::Apart {
            self.core.plan_use.may_be_used_up(harness);
        }
        let needs_mode = std::mem::take(&mut self.turn_mode.needs_mode);
        if let Some(stage) = self.thread.left.as_ref().map(|left| left.stage) {
            if needs_mode && status == TurnStatus::Failed {
                self.set_stage(LeftStage::NeedsMode);
            } else {
                let ended = match status {
                    TurnStatus::Failed => true,
                    // One that had begun was stopped, and so keeps the chat.
                    TurnStatus::Interrupted => stage != LeftStage::Began,
                    _ => false,
                };
                if ended && self.stopped_by().is_none() && self.nothing_done() && self.give_back() {
                    return;
                }
                self.thread.left = None;
                if let Err(err) = self.save_quietly() {
                    tracing::warn!(thread = %self.thread.id, err = %err.message, "forget the agent before");
                }
            }
        }
        self.look_at_usage();
    }

    /// The engine was ended while a new agent was to go on, or had just been
    /// sent what with.
    pub(super) fn on_start_cut_off(&mut self) {
        let is_free = self.turn.is_none() && !self.turn_mode.carries_on;
        if is_free && starts(&self.thread) && !(self.nothing_done() && self.give_back()) {
            self.thread.left = None;
            if let Err(err) = self.save_quietly() {
                tracing::warn!(thread = %self.thread.id, err = %err.message, "forget the agent before");
            }
        }
    }

    /// The turn that fails now, before its agent began, was to go on for another one: that one gets the chat back, or the person picks a
    /// mode, with which it goes on. Either way what is in line isn't lost.
    pub(super) fn another_goes_on(&self) -> bool {
        let (Some(left), Some(turn)) = (&self.thread.left, &self.turn) else {
            return false;
        };
        let items = || self.core.with_store(|s| s.items(&self.thread.id));
        self.turn_mode.needs_mode
            || left.limit.is_some()
                && items().is_ok_and(|items| took_over(turn, &items) == Some(false))
    }

    /// The thread's agent has done nothing for the one before.
    fn nothing_done(&self) -> bool {
        let turns = self.core.with_store(|s| s.turns(&self.thread.id));
        let Some(last) = turns.ok().and_then(|t| t.into_iter().next_back()) else {
            return false;
        };
        let before = self.thread.left.as_ref().map(|left| &left.agent);
        last.harness.as_ref() == before
            || self
                .core
                .could_not_begin(&self.thread, &last)
                .unwrap_or(false)
    }

    /// The new agent couldn't begin: the one a limit stopped has the thread
    /// again, as it was, and the person says who goes on.
    fn give_back(&mut self) -> bool {
        let Some(left) = self.thread.left.clone().filter(|l| l.limit.is_some()) else {
            return false;
        };
        let failed = self.thread.harness.clone();
        let heard_nothing = (self.thread.harness_sessions.get(failed.as_str()))
            .is_none_or(|s| s.last_seen_ordinal == 0);
        if heard_nothing {
            // Nobody knows how much of the conversation it took in.
            self.thread.native_session_id = None;
        }
        if let Err(err) = self.pick_agent(left.agent, None, None) {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "give the thread back");
            return false;
        }
        if heard_nothing && let Some(s) = self.thread.harness_sessions.get_mut(failed.as_str()) {
            s.native_session_id = None;
            s.last_seen_ordinal = 0;
            if let Err(err) = self.save_quietly() {
                tracing::warn!(thread = %self.thread.id, err = %err.message, "forget a conversation");
            }
        }
        // Nobody else takes over before the person has said something.
        self.look.in_a_row = MAX_IN_A_ROW;
        self.look_at_usage();
        true
    }

    /// The model it runs on, as far as that is known.
    fn model_now(&self) -> Option<&str> {
        let model = self.session_model.as_ref().or(self.thread.model.as_ref());
        model.map(String::as_str)
    }

    fn says_plan(&self) -> SaysPlan {
        self.core.says_plan(&self.thread.harness, self.model_now())
    }

    /// Nothing is to go on here, so nobody takes over.
    fn rests(&self) -> bool {
        self.thread.is_resolved() || self.core.is_put_away(&self.thread)
    }

    fn look_at_usage(&mut self) {
        self.look_is_moot();
        if self.rests() {
            #[cfg(test)]
            self.core.plan_use.looked();
            return;
        }
        let by_itself = self.when_low() != WhenLow::Ask;
        let harness = self.thread.harness.clone();
        let model = self.model_now().map(str::to_owned);
        let says = self.says_plan();
        let stopped = self.stopped_by();
        if stopped.is_none() && self.stays() {
            #[cfg(test)]
            self.core.plan_use.looked();
            return;
        }
        self.look.decides = by_itself && stopped.is_some();
        self.say_if_changing();
        let session = (self.session.as_ref())
            .filter(|_| says == SaysPlan::InSession)
            .filter(|_| stopped.is_none() && self.session_matches_harness())
            .filter(|_| !self.is_on_former())
            .map(|s| (s.commands.clone(), self.session_began));
        let known = self.core.plan_use.fullest(&harness, model.as_deref());
        self.look.holds_queue =
            by_itself && self.turn_flow.send_next && known.is_some_and(|l| l.used >= NEAR);
        if self.look.holds_queue {
            self.turn_flow.send_next = false;
        }
        let (core, thread, number, tx) = (
            self.core.clone(),
            self.thread.clone(),
            self.look.number,
            self.self_tx.clone(),
        );
        tokio::spawn(async move {
            if let Some((session, began)) = session {
                core.ask_own(harness.clone(), model.clone(), session, began)
                    .await;
            } else if says == SaysPlan::Apart && stopped.is_none() {
                core.ask_apart(harness.clone(), model.clone()).await;
            }
            let limit = core.plan_use.fullest(&harness, model.as_deref());
            let low = stopped.is_some() || limit.as_ref().is_some_and(aere_limits::Limit::is_low);
            let found = Found {
                used: limit.as_ref().map(|l| l.used),
                resets_at_ms: match stopped {
                    Some(limit) => limit.resets_at_ms,
                    None => limit.and_then(|l| l.resets_at_ms),
                },
                others: if low {
                    core.others_left(&thread, by_itself).await
                } else {
                    Vec::new()
                },
            };
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(ThreadCmd::UsageFound {
                    look: number,
                    low,
                    found,
                });
            }
        });
    }

    /// They were asked, and stay with the agent until this limit has reset or
    /// stops it.
    fn stays(&self) -> bool {
        (self.thread.low.as_ref()).is_some_and(|low| stays(low, now_ms()))
    }

    pub(super) fn on_usage_found(&mut self, look: u64, low: bool, found: Found) {
        self.use_what_was_found(look, low, found);
        #[cfg(test)]
        self.core.plan_use.looked();
    }

    fn use_what_was_found(&mut self, look: u64, low: bool, found: Found) {
        if look != self.look.number || self.turn.is_some() || self.prompt.has_start() {
            return;
        }
        self.look.decides = false;
        if let Err(err) = self.act_on(low, found) {
            tracing::warn!(thread = %self.thread.id, err = %err.message, "an agent runs low");
        }
        self.free_the_queue();
    }

    fn act_on(&mut self, low: bool, found: Found) -> CoreResult<()> {
        if self.thread.status == ThreadStatus::Archived || self.rests() {
            return Ok(());
        }
        if low && let Some(to) = self.pick(&found) {
            if self.in_the_way().is_none() {
                return self.hand_off(&to.harness, true);
            }
            self.look.again = true;
        }
        let offer = low.then(|| LowUsage {
            used: found.used.map(percent),
            resets_at_ms: found.resets_at_ms,
            others: found.others.iter().map(other_agent).collect(),
            staying: false,
        });
        if self.thread.low != offer {
            self.thread.low = offer;
            self.save_quietly()?;
        }
        Ok(())
    }

    /// Who takes over without a question, if the person's setting names someone
    /// who can. `None`: they are asked.
    fn pick(&self, found: &Found) -> Option<Other> {
        // One that didn't say until when may be over in a minute.
        let for_how_long = self.thread.limit.is_none_or(|l| l.resets_at_ms.is_some());
        // What the agent still has open would end with it (`holds`).
        if self.look.in_a_row >= MAX_IN_A_ROW || !for_how_long || self.limits.holds {
            return None;
        }
        let mut can = (found.others.iter()).filter(|o| self.keeps_to(&o.harness));
        match self.when_low() {
            WhenLow::Ask => None,
            // One that doesn't say what it has left can't have the most.
            WhenLow::MostLeft => can.find(|o| o.signed_in && o.left.is_some()),
            WhenLow::To(harness) => can.find(|o| o.harness == harness),
        }
        .cloned()
    }

    /// Why the agent can't be changed now.
    fn in_the_way(&self) -> Option<&'static str> {
        if self.turn.is_some() || self.prompt.has_start() {
            Some("Wait for the current turn to finish before switching agents.")
        } else if !self.thread.waiting_on.is_empty() || self.starts_again() {
            Some("Wait for background work to finish before switching agents.")
        } else if self.handovers > 0 || !self.requests.is_empty() {
            Some("Answer what the agent asked before switching agents.")
        } else {
            None
        }
    }

    /// Something of the old agent's ended that may have been in the way.
    pub(super) fn look_again(&mut self) {
        if self.look.again && self.in_the_way().is_none() {
            self.look_at_usage();
        }
    }

    /// The person's answer to the offer (`Request::HandOff`).
    pub(super) fn answer_low(&mut self, to: Option<HarnessId>) -> CoreResult<Response> {
        if to.as_ref() == Some(&self.thread.harness) {
            return self.go_on_if_cut_off();
        }
        let Some(low) = self.thread.low.clone() else {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "nobody is asking about this any more",
            ));
        };
        let Some(to) = to else {
            self.look_is_moot();
            self.look.in_a_row = 0;
            if let Some(low) = &mut self.thread.low {
                low.staying = true;
            }
            self.save_quietly()?;
            return Ok(Response::Ok);
        };
        if !low.others.iter().any(|o| o.harness == to) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("`{to}` can't go on here"),
            ));
        }
        if let Some(why) = self.in_the_way() {
            return Err(ErrorBody::new(ErrorCode::Conflict, why));
        }
        self.look_is_moot();
        self.look.in_a_row = 0;
        self.hand_off(&to, false)?;
        Ok(Response::Thread {
            thread: self.thread.clone(),
        })
    }

    /// `to` goes on with the thread. `by_itself`: by the person's setting, not
    /// by their word now.
    fn hand_off(&mut self, to: &HarnessId, by_itself: bool) -> CoreResult<()> {
        let (before, was) = (self.thread.clone(), self.picked());
        let from = before.harness.clone();
        let mode = self.mode_there(to);
        let level = label(thread_level(mode.level));
        self.set_harness(to.clone(), None, None, mode, |this| {
            this.has_left(&before, was);
            // Nobody chooses: opened again, the thread doesn't take it for that.
            if let Some(left) = &mut this.thread.left {
                left.picked_at_ms = 0;
            }
        })?;
        self.look.in_a_row += u8::from(by_itself);
        self.session_flow.restart_session = true;
        tracing::info!(thread = %self.thread.id, %from, %to, mode = level, by_itself, "another agent goes on");
        // The timeline says who took over with the next message, which is when
        // the new agent hears of the thread.
        self.thread.ran_low = by_itself;
        // What the person stopped goes on only by their word.
        let may_go_on =
            !by_itself || before.limit.is_some() && !self.core.is_stopped(&self.thread.id);
        if may_go_on && self.core.was_cut_off(&self.thread)? {
            self.carry_on();
        }
        self.save_quietly()
    }

    /// The new agent goes on with the turn that was cut off, once the old one has
    /// stopped.
    pub(super) fn on_carry_on(&mut self) {
        if !self.turn_mode.carries_on || self.turn.is_some() {
            return;
        }
        if let Err(err) = self.send_go_on(self.pictures_before()) {
            self.turn_mode.carries_on = false;
            tracing::warn!(thread = %self.thread.id, err = %err.message, "go on with another agent");
            let text = format!(
                "{} couldn't start: {}",
                harness_display(&self.thread.harness),
                err.message
            );
            let level = NoticeLevel::Warning;
            let told = self
                .new_item(
                    None,
                    ItemBody::Notice { level, text },
                    ItemStatus::Completed,
                )
                .and_then(|item| {
                    self.core
                        .commit(vec![loft_protocol::Event::ItemUpserted { item }])
                });
            if let Err(err) = told {
                tracing::error!(thread = %self.thread.id, err = %err.message, "save a notice");
            }
            if !self.give_back() {
                // It keeps the chat, and nothing waits for it to go on.
                self.look_is_moot();
            }
        }
    }

    /// What was attached to the turn that is gone on with: the new agent gets
    /// the words of the conversation, and these with them.
    fn pictures_before(&self) -> Vec<AttachmentRef> {
        let thread = &self.thread.id;
        let turns = self.core.with_store(|s| s.turns(thread));
        let last = turns.ok().and_then(|t| t.into_iter().next_back());
        last.and_then(|turn| self.core.turn_prompt(thread, &turn.id).ok())
            .map_or_else(Vec::new, |said| said.attachments)
    }

    /// The mode in which `to` goes on. How much it allows, never by a name: the
    /// other agent's means nothing to this one, whose own is looked up when it
    /// starts, among those it then says it has.
    fn mode_there(&self, to: &HarnessId) -> Picked {
        Picked {
            level: Some(self.core.level_there(&self.thread, to)),
            ..Default::default()
        }
    }

    /// Whether `to` offers what [`Self::mode_there`] says.
    fn keeps_to(&self, to: &HarnessId) -> bool {
        let level = thread_level(self.mode_there(to).level);
        self.core.keeps_to(to, level)
    }

    /// The mode in which `to` begins a chat that had another agent. Where
    /// nobody has picked one it is this agent's own default.
    fn mode_to_begin(&self, to: &HarnessId) -> Picked {
        let default = |harness| {
            let level = self.core.defaults_for(&self.thread, harness).1;
            Picked {
                level,
                open: crate::mode_open(level),
                ..Default::default()
            }
        };
        let is = self.picked();
        if is.open || is.same_as(&default(&self.thread.harness)) {
            return default(to);
        }
        Picked {
            level: is.level,
            ..Default::default()
        }
    }

    /// Not activity: `updated_at_ms` stays, and with it the sidebar's order.
    pub(super) fn save_quietly(&self) -> CoreResult<()> {
        let thread = self.thread.clone();
        self.core
            .commit(vec![loft_protocol::Event::ThreadUpdated { thread }])
            .map(|_| ())
    }
}

/// The mode a thread in `mode` goes on in with another agent: never one that
/// lets it do more. What "accept edits" and "auto" let an agent do is up to its
/// own program (Codex runs commands in its sandbox where Claude Code asks), so
/// they are kept only where the person lets that agent do as much (`own`).
pub(super) fn mode_there(mode: PermissionMode, own: PermissionMode) -> PermissionMode {
    match mode {
        PermissionMode::AcceptEdits | PermissionMode::Auto if rank(own) < rank(mode) => {
            PermissionMode::AskAll
        }
        mode => mode,
    }
}

pub(super) fn mode_of_thread(thread: &Thread) -> Picked {
    Picked {
        level: thread.permission_mode,
        id: thread.mode_id.clone(),
        open: thread.mode_open,
        unsure: thread.mode_unsure,
    }
}

fn mode_of(left: &LeftAgent) -> Picked {
    Picked {
        level: left.permission_mode,
        id: left.mode_id.clone(),
        open: left.mode_open,
        unsure: left.mode_unsure,
    }
}

/// The one of the two that allows less: the mode an agent had, or `now`.
fn lower(had: Picked, now: PermissionMode) -> Picked {
    let at_least = thread_level(had.level);
    // One that may allow more than it says is surely the lower only here.
    let is_sure = !had.open && !had.unsure && had.level.is_some();
    if now == PermissionMode::FullAccess || is_sure && rank(at_least) <= rank(now) {
        return had;
    }
    let level = if rank(at_least) < rank(now) {
        at_least
    } else {
        now
    };
    Picked {
        level: Some(level),
        ..Default::default()
    }
}

/// Whether another agent was just starting to go on with `thread`.
pub(crate) fn starts(thread: &Thread) -> bool {
    let stage = thread.left.as_ref().map(|left| left.stage);
    matches!(stage, Some(LeftStage::Starts | LeftStage::Began))
}

/// Whether the person stays with the agent that `low` is about.
pub(super) fn stays(low: &LowUsage, now_ms: i64) -> bool {
    low.staying && low.resets_at_ms.is_none_or(|at| at > now_ms)
}

fn other_agent(other: &Other) -> OtherAgent {
    OtherAgent {
        harness: other.harness.clone(),
        left: other.left.map(percent),
    }
}

/// What the new agent is told of the conversation, in a few lines for the
/// person.
pub(super) fn told<'a>(items: impl Iterator<Item = &'a Item>) -> Told {
    let mut told = Told::default();
    for item in items.filter(|i| i.parent_id.is_none() && !is_lost(i)) {
        match &item.body {
            ItemBody::UserMessage { from, text, .. }
                if text != super::CARRY_ON
                    && !matches!(
                        from,
                        Some(MessageFrom::Updates { .. } | MessageFrom::Change)
                    )
                    && !super::is_slash_command(text) =>
            {
                let line = short(text);
                if told.asked.is_empty() {
                    told.asked = line;
                } else if !line.is_empty() {
                    told.last = line;
                }
            }
            ItemBody::AssistantMessage { text } if !text.trim().is_empty() => {
                told.got_to = short(text)
            }
            _ => {}
        }
    }
    told
}

/// A message as one line of at most [`MAX_LINE`] letters.
fn short(text: &str) -> String {
    let mut out = String::new();
    let mut words = 0;
    let mut in_list = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        // One line has no lists, headings or bold.
        let item = ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m));
        if in_list && item.is_some() {
            out.push_str(" ·");
        }
        in_list = item.is_some();
        let line = item.unwrap_or(line);
        let heading = line.trim_start_matches('#');
        let line = if heading.starts_with(' ') {
            heading
        } else {
            line
        };
        for word in line.split_whitespace() {
            // Not all of a long one is looked at.
            words += 1;
            if !out.is_empty() {
                out.push(' ');
            }
            let word = word.trim_start_matches("**").trim_end_matches("**");
            out.extend(word.chars().take(MAX_LINE + 1));
            if words > MAX_LINE || out.chars().count() > MAX_LINE {
                out = out.chars().take(MAX_LINE).collect();
                out.push('…');
                return out;
            }
        }
    }
    out
}
