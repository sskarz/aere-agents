// Added for Aere Agents.
//! An agent that can't go on with a conversation of its own: it was cleaned
//! up (Claude Code does that after a month), deleted, or can't be read. The
//! chat goes on in a new session, which is told what was said as another
//! agent would be (`HarnessSessionState::is_lost`).

use super::{HandoffStrategy, ItemBody, ItemStatus, ThreadActor};
use crate::CoreResult;
use crate::forks::harness_display;
use loft_protocol::{
    AttachmentRef, Event, ForkKind, HarnessId, Item, NoticeLevel, Turn, TurnStatus,
};
use loft_store::now_ms;

/// What the agent said of it ([`loft_harness::HarnessEvent::LostChat`]).
pub(super) struct Said {
    pub(super) why: String,
    pub(super) is_gone: bool,
}

/// The conversation that was let go of.
pub(super) struct Lost {
    agent: HarnessId,
    /// Its id, if the agent may have it after all.
    id: Option<String>,
}

impl ThreadActor {
    /// The agent that runs said that it has nothing to go on with. The
    /// message that found that out goes to a new session.
    pub(super) async fn begin_anew(&mut self, said: Said) {
        let agent = self.session_state.harness().cloned();
        let agent = agent.unwrap_or_else(|| self.thread.harness.clone());
        self.stop_session().await;
        self.close_what_it_asked();
        if self.turn.is_none() && !said.is_gone {
            // The next message sees whether it is so.
            return;
        }
        // (Some agents say that a turn has begun before they look.)
        self.turn_setup.turn_started = false;
        // (A yes for a step of that conversation went with it.)
        let turn = self.turn_id();
        let mut events = self.drop_sent_yes(turn.as_ref());
        self.forget_conversation(&agent, said.is_gone);
        let text = format!(
            "{} {}, so it carries on in a new session.",
            harness_display(&agent),
            said.why
        );
        let level = NoticeLevel::Info;
        let line = self.new_item(
            turn,
            ItemBody::Notice { level, text },
            ItemStatus::Completed,
        );
        events.extend(line.map(|item| Event::ItemUpserted { item }));
        let thread = self.thread.clone();
        events.push(Event::ThreadUpdated { thread });
        if let Err(err) = self.core.commit(events) {
            tracing::error!(thread = %self.thread.id, err = %err.message, "say that a conversation is lost");
        }
        if self.turn.is_none() {
            return;
        }
        let ended = if self.stop.is_stopped || self.stop.is_told_to_stop {
            self.finish_turn(TurnStatus::Interrupted, None, None)
        } else {
            match self.tell_what_was_said() {
                // It goes when its turn in line comes, or its files are safe.
                Ok(None) if self.held.is_some() => return self.own_turn_is_over(),
                Ok(None) => return,
                Ok(Some(draft)) => {
                    self.prompt.set_waiting(draft);
                    self.find_files().await;
                    return self.send_pending();
                }
                Err(err) => self.finish_turn(TurnStatus::Failed, None, Some(err.message)),
            }
        };
        if let Err(err) = ended {
            tracing::error!(thread = %self.thread.id, err = %err.message, "end a turn");
        }
    }

    fn forget_conversation(&mut self, agent: &HarnessId, is_gone: bool) {
        let is_fork = std::mem::take(&mut self.turn_setup.is_forking);
        let entry = self.thread.harness_sessions.entry(agent.0.clone());
        let entry = entry.or_default();
        let id = entry.native_session_id.take();
        let now = self.thread.native_session_id.as_ref();
        let id = id.or_else(|| now.filter(|_| *agent == self.thread.harness).cloned());
        self.lost = (!is_fork).then(|| Lost {
            agent: agent.clone(),
            id: id.filter(|_| !is_gone),
        });
        // (What a fork has of its own is what is said from now on.)
        entry.is_lost = !is_fork;
        if *agent != self.thread.harness {
            return;
        }
        self.thread.native_session_id = None;
        // The chat it is from goes on in no copy any more: it is told of that
        // too.
        match self.core.inherited(&self.thread, false) {
            Ok(Some(text)) => {
                if let Err(err) = self.core.add_summary(&self.thread.id, text) {
                    tracing::error!(thread = %self.thread.id, err = %err.message, "keep what a fork began with");
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(thread = %self.thread.id, err = %err.message, "read what a fork began with");
            }
        }
        if let Some(parent) = &mut self.thread.parent
            && parent.kind == ForkKind::Native
        {
            parent.kind = ForkKind::Handoff;
            self.handoff.handoff_pending |= is_fork;
        }
    }

    /// There is a new session. What marks the turns so far is of the lost one:
    /// no fork can go on from there.
    pub(super) fn has_begun_anew(&mut self) -> CoreResult<()> {
        let its = &self.thread.harness;
        let entry = self.thread.harness_sessions.get(&its.0);
        // (Lost a while ago, and no answer came since.)
        let is_lost = entry.is_some_and(|entry| entry.is_lost);
        let lost = self.lost.take().map(|lost| lost.agent);
        let Some(agent) = lost.or_else(|| is_lost.then(|| its.clone())) else {
            return Ok(());
        };
        let turns = self.core.with_store(|s| s.turns(&self.thread.id))?;
        let is_its = |turn: &Turn| turn.harness.as_ref().is_none_or(|its| *its == agent);
        let marked = turns
            .into_iter()
            .filter(|t| t.native_turn.is_some() && is_its(t));
        let events = marked.map(|turn| {
            let native_turn = None;
            let turn = Turn {
                native_turn,
                ..turn
            };
            Event::TurnUpdated { turn }
        });
        self.core.commit(events.collect())?;
        Ok(())
    }

    /// The turn is over and no new session has begun: what was in the way may
    /// be gone the next time, and the conversation there.
    pub(super) fn may_still_have_it(&mut self) {
        let Some(Lost {
            agent,
            id: Some(id),
        }) = self.lost.take()
        else {
            return;
        };
        // What was started in its place has nothing worth keeping.
        self.line_flags.unprompted = false;
        self.session_flow.restart_session = true;
        if agent == self.thread.harness {
            self.thread.native_session_id = Some(id.clone());
        }
        let entry = self.thread.harness_sessions.entry(agent.0).or_default();
        entry.native_session_id = Some(id);
        entry.is_lost = false;
    }

    /// Has the running turn bring what was said in the thread, and gives back
    /// its message if that had gone out.
    fn tell_what_was_said(&mut self) -> CoreResult<Option<(String, Vec<AttachmentRef>)>> {
        // There is nothing to compact.
        let waits = self.prompt.take_after_compact();
        let has_start = self.prompt.has_start();
        match waits {
            Some(message) if has_start => self.prompt.set_waiting(message),
            _ if !has_start => {
                // All that was sent since is in the one message now.
                self.unread.clear();
                self.note_goes_again();
            }
            _ => {}
        }
        let prompt = match self.prompt.pending_clone() {
            Some(prompt) => prompt,
            None => {
                let (mut texts, mut attachments) = (Vec::new(), Vec::new());
                for (_, message) in self.messages_of_turn()? {
                    let (agent, from) = (&self.thread.harness, message.from.as_ref());
                    texts.push(self.core.delivered(agent, from, &message.text));
                    attachments.extend(message.attachments);
                }
                (texts.join("\n\n"), attachments)
            }
        };
        let plan = self.plan_cross_harness_handoff(&prompt.0, &prompt.1)?;
        self.pending_handoff_ctx = None;
        let item = self.active_handoff.take().and_then(|(item, _)| item);
        if let Some(plan) = plan {
            if let Some(id) = &item
                && let Some(mut item) = self.load_item(id)?
            {
                tells_all(&mut item, &plan.prepared);
                self.core.commit(vec![Event::ItemUpserted { item }])?;
            }
            self.pending_handoff_ctx = Some(plan.prepared.context);
            self.active_handoff = Some((item, false));
        } else {
            self.active_handoff = item.map(|item| (Some(item), false));
        }
        Ok((!self.prompt.has_start()).then_some(prompt))
    }
}

/// The line that another agent goes on was for one that knew the start.
fn tells_all(item: &mut Item, now: &crate::handoff::PreparedHandoff) {
    if let ItemBody::Handoff {
        strategy,
        selected_items,
        omitted_items,
        text,
        ..
    } = &mut item.body
    {
        *strategy = HandoffStrategy::Full;
        *selected_items = now.selected_items;
        *omitted_items = now.omitted_items;
        text.clone_from(&now.context.inline);
        item.updated_at_ms = now_ms();
    }
}
