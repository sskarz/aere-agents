// Added for Aere Agents: new here.
//! Agents that write to somebody outside their own project: to another project's coordinator, by that project's name, and back to whoever
//! wrote to them, by the address in Aere's line above the message.
//!
//! - Nobody writes first to another project's thread, or to a chat outside projects, and nothing of them can be read.
//! - Whoever writes first reaches only one that may do no more than itself. An answer goes back whatever the chat that asked may do.
//! - It arrives as an agent's message, never as the person's word.
//! - How much goes to and fro is counted between two sides (`aere_inbox::Talk`): projects, or a chat outside them.

use super::{Caller, Done, agent, is_called, plain, trouble};
use crate::agent_limits::{has_more, one_line, rank, thread_level, writer};
use crate::handoff::is_lost;
use crate::projects::wire;
use crate::thread::{Outgoing, ThreadCmd, from_outside, is_line_full};
use crate::{Core, CoreResult, Way};
use aere_inbox::{Talk, Unsent};
use aere_tools::answer::threads::{self as words, OtherProject, Peer, Problem, Reached};
use aere_tools::{ChatAddress, Refusal, limits};
use aere_wire::CardKind;
use loft_protocol::{
    Event, HarnessId, ItemBody, ItemStatus, MessageFrom, Project, Response, Thread, ThreadId,
    ThreadRole, TurnId,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// A title in a message's saved sender, and of the text on the line in the sender's chat.
const TITLE: usize = 60;
pub(super) const SHOWN: usize = 300;

/// What an answer to thread `id` goes to.
pub(crate) fn address(id: &ThreadId) -> ChatAddress {
    ChatAddress(id.address())
}

/// What agents are told is what is counted.
const _: () =
    assert!(limits::ACROSS == Talk::MAX_ACROSS && limits::ACROSS_IN_ALL == Talk::MAX_ACROSS_IN_ALL);

/// In the saved form of each message from outside the project (`MessageFrom`).
const FROM_OUTSIDE: &str = "\"who\":\"other_";

fn refused(why: OtherProject) -> Refusal {
    Problem::Other(why).into()
}

/// Whose messages `thread`'s are counted with: its project's, or its own outside projects.
fn side(thread: &Thread) -> &str {
    match thread.role {
        Some(_) => thread.project_id.as_str(),
        None => thread.id.as_str(),
    }
}

/// What `thread` is called, in the project called `project`.
fn peer(thread: &Thread, project: String) -> Peer {
    match thread.role {
        None => Peer::Chat(one_line(&thread.title, TITLE)),
        Some(ThreadRole::Coordinator) => Peer::Coordinator(project),
        Some(ThreadRole::Thread { number, .. }) => Peer::Thread {
            thread: aere_tools::ThreadId(number),
            project,
        },
    }
}

impl Caller {
    /// `None`: a chat outside projects.
    fn own_project(&self) -> Option<&Project> {
        self.me.role.is_some().then_some(&self.project)
    }

    /// Who a message to somebody outside the project is from. `answers`: that one wrote first.
    fn as_sender(&self, answers: bool) -> MessageFrom {
        let project = self.project.name.clone();
        match self.me.role {
            Some(ThreadRole::Coordinator) => MessageFrom::OtherProject {
                name: project,
                thread: Some(self.me.id.clone()),
                answers,
                may_answer: false,
            },
            Some(ThreadRole::Thread { number, .. }) => MessageFrom::OtherThread {
                number,
                project,
                thread: self.me.id.clone(),
                may_answer: false,
            },
            None => MessageFrom::OtherChat {
                title: one_line(&self.me.title, TITLE),
                thread: self.me.id.clone(),
            },
        }
    }
}

impl Core {
    /// Whether there is a project that the chat `me`, outside all of them, can write to.
    pub(super) fn reaches_projects(&self, me: &Thread) -> bool {
        let is_outside = me.role.is_none()
            && self
                .project(&me.project_id)
                .is_ok_and(|own| self.is_chats(&own));
        is_outside
            && self.with_store(|s| s.projects()).is_ok_and(|all| {
                all.iter()
                    .any(|other| !other.is_archived && !self.is_chats(other))
            })
    }

    /// The one other project called `name`.
    fn project_called(&self, caller: &Caller, name: &str) -> Result<Project, Refusal> {
        let all = self.with_store(|s| s.projects()).map_err(trouble)?;
        let (put_away, others): (Vec<_>, Vec<_>) = all
            .into_iter()
            .filter(|other| other.id != caller.project.id && !self.is_chats(other))
            .partition(|other| other.is_archived);
        let own = caller.own_project();
        let is_it = |other: &&Project| is_called(&other.name, name);
        // “Site” and “SITE” can both be meant.
        let bare = name.trim_matches(['"', '\u{201C}', '\u{201D}', '\'', ' ', '\n']);
        let is_exactly = |other: &&Project| other.name == name || other.name == bare;
        if own.as_ref().is_some_and(is_exactly) {
            return Err(refused(OtherProject::Own));
        }
        let mut called: Vec<_> = others.iter().filter(is_exactly).collect();
        if called.is_empty() {
            called = others.iter().filter(is_it).collect();
        }
        match called[..] {
            [] => {}
            [one] => return Ok(one.clone()),
            [one, ..] => {
                return Err(refused(OtherProject::SeveralCalled {
                    name: one.name.clone(),
                    count: called.len(),
                }));
            }
        }
        Err(refused(
            if own.is_some_and(|own| is_called(&own.name, name)) {
                OtherProject::Own
            } else if let Some(one) = put_away.iter().find(is_it) {
                OtherProject::Archived(one.name.clone())
            } else {
                OtherProject::NoneCalled {
                    name: name.to_owned(),
                    others: others.into_iter().map(|other| other.name).collect(),
                }
            },
        ))
    }

    /// Who wrote to `me`, going by its newest message that `is_it`.
    fn who_wrote(
        &self,
        me: &ThreadId,
        is_it: impl Fn(&MessageFrom) -> bool,
    ) -> CoreResult<Option<MessageFrom>> {
        self.with_store(|s| {
            s.find_item_with(me, FROM_OUTSIDE, |item| match item.body {
                // (One that the agent never got asks for no answer.)
                ItemBody::UserMessage {
                    from: Some(from), ..
                } if item.status != ItemStatus::Failed && is_it(&from) => Some(from),
                _ => None,
            })
        })
    }

    pub(super) async fn write_to_project(
        self: &Arc<Self>,
        caller: &Caller,
        name: &str,
        text: &str,
    ) -> Done {
        if caller.project.is_archived {
            return Err(refused(OtherProject::OwnIsArchived));
        }
        let other = self.project_called(caller, name)?;
        let coordinator = || {
            self.coordinator_of(&other.id)
                .and_then(|id| self.load_thread(&id).ok())
        };
        let mut there = coordinator();
        if !there.as_ref().is_some_and(Thread::is_started) {
            // Until it has its first message nobody else starts or deletes it.
            let _opening = self.projects.opening(&other.id).await;
            there = coordinator();
            if !there.as_ref().is_some_and(Thread::is_started) {
                return self.write_to_first(caller, there, &other, text).await;
            }
        }
        let peer = Peer::Coordinator(other.name.clone());
        let to = there.ok_or_else(|| refused(OtherProject::CantWake(peer.clone())))?;
        // This very chat, not one before it. (An answer isn't one that is answered: it doesn't open the way for more.)
        let has_asked = |from: &MessageFrom| {
            matches!(from, MessageFrom::OtherProject { thread: Some(thread), answers: false, .. }
                if *thread == to.id)
        };
        let asked = self.who_wrote(&caller.me.id, has_asked).map_err(trouble)?;
        let answers = asked.is_some();
        self.write_across(caller, &to, peer, text, answers).await
    }

    /// `text` goes to the coordinator of a project that nobody has written in: to `there`, which was only opened, or to a new one. It
    /// asked nothing, so this is no answer.
    async fn write_to_first(
        self: &Arc<Self>,
        caller: &Caller,
        there: Option<Thread>,
        other: &Project,
        text: &str,
    ) -> Done {
        // A message would take the Undo away from the person.
        if (there.as_ref()).is_some_and(|to| self.is_in_place_of_another(&to.id)) {
            return Err(refused(OtherProject::IsReplaced(other.name.clone())));
        }
        let harness = match &there {
            Some(to) => to.harness.clone(),
            None => self.first_agent(caller, other).map_err(trouble)?,
        };
        if !self.is_set_up(&harness) {
            return Err(refused(OtherProject::AgentNotReady {
                project: other.name.clone(),
                agent: agent(&harness),
            }));
        }
        let cant_start = |err: loft_protocol::ErrorBody| {
            tracing::warn!(project = %other.id, err = %err.message, "a coordinator wasn't started");
            refused(OtherProject::CantStart(other.name.clone()))
        };
        let is_new = there.is_none();
        let mut to = match there {
            Some(to) => to,
            None => self
                .first_coordinator(&other.id, harness)
                .map_err(cant_start)?,
        };
        let is_held = self.hold_first(&mut to, &caller.me);
        let peer = Peer::Coordinator(other.name.clone());
        // Before it is there: one that can't be written to isn't made.
        if let Some(answer) = self.check_across(caller, &to, &peer, text, false)? {
            return Ok(answer);
        }
        let ready = if is_new {
            let created = Event::ThreadCreated { thread: to.clone() };
            self.commit(vec![created]).map(|_| ())
        } else if is_held {
            let by = Box::new(caller.me.clone());
            let hold = |reply| ThreadCmd::HoldFirst { by, reply };
            self.thread_call(&to.id, hold).await.map(|_| ())
        } else {
            Ok(())
        };
        if let Err(err) = ready {
            self.did_not_arrive(&caller.me.id, &to.id);
            return Err(cant_start(err));
        }
        // (Where that fails the chat stays, empty: the person may have begun to write in it already.)
        self.send_across(caller, &to, &peer, text, false)
            .await
            .map_err(cant_start)?;
        Ok(words::sent_across(&peer, Reached::First))
    }

    /// An agent that works in the mode it picks itself says which one only once it runs, so nobody knows yet whether that is more than `me`
    /// has. `to` then gets the one the person's settings name, and picks none. Whether it did.
    pub(crate) fn hold_first(&self, to: &mut Thread, me: &Thread) -> bool {
        let is_unsaid = to.mode_open && has_more(to, &writer(me));
        let is_no_more =
            rank(thread_level(to.permission_mode)) <= rank(thread_level(me.permission_mode));
        if is_unsaid && is_no_more && !me.mode_unsure {
            self.hold_to(to, me);
            return true;
        }
        false
    }

    /// The agent that a project's first coordinator runs: the one the person picked for it, else the one they last began a chat with. If that
    /// isn't there any more, the one that writes. (With several picked, each has its model, and the last begun counts among them.)
    fn first_agent(&self, caller: &Caller, project: &Project) -> CoreResult<HarnessId> {
        let picked = &project.defaults.coordinator;
        let fits = |harness: &HarnessId| {
            picked.is_empty() || picked.keys().any(|one| one == harness.as_str())
        };
        if let (Some(one), 1) = (picked.keys().next(), picked.len()) {
            return Ok(HarnessId(one.clone()));
        }
        let threads = self.with_store(|s| s.threads())?;
        let begun = threads.into_iter().filter(|thread| {
            let is_persons = thread.number().is_none() && thread.automation_id.is_none();
            is_persons && thread.is_started() && fits(&thread.harness)
        });
        let last = begun.max_by_key(|thread| thread.created_at_ms);
        let last = last
            .map(|thread| thread.harness)
            .filter(|harness| self.is_set_up(harness));
        if last.is_some() || picked.is_empty() {
            return Ok(last.unwrap_or_else(|| caller.me.harness.clone()));
        }
        let mut of_picked: Vec<_> = picked.keys().map(|one| HarnessId(one.clone())).collect();
        let ready = of_picked.iter().position(|one| self.is_set_up(one));
        Ok(of_picked.swap_remove(ready.unwrap_or(0)))
    }

    /// The answer to a thread of another project, or a chat outside projects, that wrote to `caller` from `to`.
    pub(super) async fn answer_across(
        self: &Arc<Self>,
        caller: &Caller,
        to: ChatAddress,
        text: &str,
    ) -> Done {
        if caller.project.is_archived {
            return Err(refused(OtherProject::OwnIsArchived));
        }
        let is_it = |from: &MessageFrom| match from {
            MessageFrom::OtherThread { thread, .. } | MessageFrom::OtherChat { thread, .. } => {
                address(thread) == to
            }
            _ => false,
        };
        let wrote = self.who_wrote(&caller.me.id, is_it).map_err(trouble)?;
        let (id, is_gone) = match wrote {
            Some(MessageFrom::OtherThread {
                number,
                project,
                thread,
                ..
            }) => {
                let is_gone = OtherProject::ThreadGone {
                    thread: aere_tools::ThreadId(number),
                    project,
                };
                (thread, is_gone)
            }
            Some(MessageFrom::OtherChat { thread, .. }) => (thread, OtherProject::ChatGone),
            _ => return Err(refused(OtherProject::NeverWrote)),
        };
        // By its id: its project may have another name by now.
        let there = self.now_in(&id).map_err(trouble)?;
        let there = there.and_then(|to| Some((self.project(&to.project_id).ok()?, to)));
        let Some((project, to)) = there else {
            return Err(refused(is_gone));
        };
        if to.role.is_some() {
            if project.is_archived {
                return Err(refused(OtherProject::Archived(project.name)));
            }
            // It became one of the project's own.
            if project.id == caller.project.id {
                return Err(refused(OtherProject::Own));
            }
        }
        let peer = peer(&to, project.name);
        self.write_across(caller, &to, peer, text, true).await
    }

    async fn write_across(
        self: &Arc<Self>,
        caller: &Caller,
        to: &Thread,
        peer: Peer,
        text: &str,
        answers: bool,
    ) -> Done {
        if let Some(answer) = self.check_across(caller, to, &peer, text, answers)? {
            return Ok(answer);
        }
        match self.send_across(caller, to, &peer, text, answers).await {
            Ok(waits) => {
                let reached = if waits { Reached::Busy } else { Reached::Now };
                Ok(words::sent_across(&peer, reached))
            }
            Err(err) if is_line_full(&err) => Err(refused(OtherProject::QueueFull(peer))),
            Err(_) => Err(refused(OtherProject::CantWake(peer))),
        }
    }

    /// Whether `text` may go to `to`: then it is counted. An answer: it went there already.
    fn check_across(
        &self,
        caller: &Caller,
        to: &Thread,
        peer: &Peer,
        text: &str,
        answers: bool,
    ) -> Result<Option<aere_tools::Answer>, Refusal> {
        if !answers {
            self.check_agent_reaches(&caller.me.id, to, "the coordinator it writes to")
                .map_err(trouble)?;
        }
        let own = || caller.own_project().map(|own| own.name.clone());
        let id = |id: &str| wire(id).unwrap_or(aere_wire::Id::from(Uuid::nil()));
        let sender = aere_inbox::Sender {
            chat: id(caller.me.id.as_str()),
            side: id(side(&caller.me)),
            is_coordinator: caller.me.is_coordinator(),
        };
        let (chat, other) = (id(to.id.as_str()), id(side(to)));
        let text = plain(text);
        match self.talk(|talk, now| talk.send(now, sender, chat, Some(other), &text)) {
            Ok(()) => Ok(None),
            Err(Unsent::Repeat) => Ok(Some(words::already_sent_across(peer))),
            Err(Unsent::TooFast) => Err(Problem::SentTooMany.into()),
            Err(Unsent::WaitsForPerson | Unsent::AcrossFull) => {
                Err(refused(OtherProject::TooManyExchanges {
                    own: own(),
                    other: peer.clone(),
                }))
            }
            Err(Unsent::AcrossInAllFull) => Err(refused(OtherProject::TooManyInAll { own: own() })),
        }
    }

    /// Whether it waits there for a turn to end.
    async fn send_across(
        self: &Arc<Self>,
        caller: &Caller,
        to: &Thread,
        peer: &Peer,
        text: &str,
        answers: bool,
    ) -> CoreResult<bool> {
        let text = plain(text);
        let message = Outgoing {
            text: text.clone(),
            attachments: Vec::new(),
            from: Some(caller.as_sender(answers)),
            // It asked, whatever it may do: what comes is marked as an agent's.
            most: (!answers).then(|| writer(&caller.me)),
            lifted: None,
            answers: None,
            is_typed: false,
            with_others: Vec::new(),
        };
        let _writing = self.projects.writing(&caller.me.id, &to.id).await;
        let sent = self.deliver(&to.id, message).await;
        if sent.is_err() {
            self.did_not_arrive(&caller.me.id, &to.id);
            return sent;
        }
        if let (true, Some(project)) = (to.is_coordinator(), wire(to.project_id.as_str())) {
            self.talk(|talk, _| talk.other_side_wrote(project));
        }
        let name = match peer {
            Peer::Coordinator(project) => project.clone(),
            Peer::Thread { project, .. } => format!("{project}, {}", to.title),
            Peer::Chat(title) => title.clone(),
        };
        if let Some(thread) = wire(to.id.as_str()) {
            let kind = CardKind::Asked {
                thread,
                name: one_line(&name, 2 * TITLE),
                text: one_line(&text, SHOWN),
            };
            let shown = self.thread_call(&caller.me.id, |reply| ThreadCmd::NewCard { kind, reply });
            // (It went, whether the person sees that here or not.)
            if let Err(err) = shown.await {
                tracing::warn!(thread = %caller.me.id, err = %err.message, "no line about a message");
            }
        }
        sent
    }

    /// The agent of `to` couldn't start, so what `writers` wrote to it from outside its project is gone. Their agents were told that it went,
    /// or waits. The person reads in each of those chats that it didn't; the agent there gets no turn for it, and may write the same again.
    pub(crate) fn say_it_cant_start(self: &Arc<Self>, to: &ThreadId, writers: Vec<ThreadId>) {
        for writer in writers {
            let (core, to) = (self.clone(), to.clone());
            tokio::spawn(async move {
                if let Err(err) = core.say_unsent(&writer, &to).await {
                    tracing::warn!(thread = %writer, err = %err.message, "say that a message wasn't sent");
                }
            });
        }
    }

    async fn say_unsent(self: &Arc<Self>, writer: &ThreadId, to: &ThreadId) -> CoreResult<()> {
        let _writing = self.projects.writing(writer, to).await;
        self.did_not_arrive(writer, to);
        if let Some(there) = self.now_in(writer)? {
            self.did_not_arrive(&there.id, to);
        }
        self.say_of_message(writer, to, words::unsent_across, true)
            .await
    }

    /// A line in the chat of `writer`, as it is now, about what it wrote to `to`.
    async fn say_of_message(
        self: &Arc<Self>,
        writer: &ThreadId,
        to: &ThreadId,
        words: fn(&Peer) -> String,
        is_news: bool,
    ) -> CoreResult<()> {
        let Some(there) = self.now_in(writer)? else {
            return Ok(());
        };
        let to = self.load_thread(to)?;
        let text = words(&peer(&to, self.project(&to.project_id)?.name));
        let say = |reply| ThreadCmd::SayOfMessage {
            text,
            is_news,
            reply,
        };
        self.thread_call(&there.id, say).await.map(|_| ())
    }

    /// The person has a turn's message sent again. If it was lost on its way from outside the project, the person read that it wasn't sent
    /// in the chat that wrote it: they read there too that it is now, and its agent can't send it a second time.
    pub(crate) async fn retry_turn(
        self: &Arc<Self>,
        id: &ThreadId,
        turn: &TurnId,
    ) -> CoreResult<Response> {
        let items = self.with_store(|s| s.items(id))?;
        let mut messages = (items.into_iter())
            .filter(|item| item.turn_id.as_ref() == Some(turn) && item.parent_id.is_none())
            .filter_map(|item| {
                let is_lost = is_lost(&item);
                match item.body {
                    ItemBody::UserMessage {
                        from: Some(MessageFrom::Allowed),
                        ..
                    } => None,
                    ItemBody::UserMessage { text, from, .. } => {
                        Some((item.id, text, from, is_lost))
                    }
                    _ => None,
                }
            })
            .peekable();
        let first = messages.peek().and_then(|(_, _, from, _)| from.clone());
        let outside: Vec<_> = messages
            .filter_map(|(item, text, from, is_lost)| {
                let writer = from_outside(from.as_ref())?.clone();
                Some((item, writer, text, from, is_lost))
            })
            .collect();
        // The turn's message is of one sender. What another one had in it stays that one's: they hear of it if it gets lost again.
        let is_apart = |writer: &ThreadId| from_outside(first.as_ref()) != Some(writer);
        let apart = || outside.iter().filter(|(_, writer, ..)| is_apart(writer));
        let without = apart().map(|(item, ..)| item.clone()).collect();
        let mut others: Vec<_> = apart()
            .filter_map(|(_, _, text, from, _)| Some((from.clone()?, text.clone())))
            .collect();
        let mut message = match self.turn_prompt_without(id, turn, &without) {
            // Only a file was with it, and that is gone.
            Err(err) if err.code == loft_protocol::ErrorCode::NotFound && !others.is_empty() => {
                let (from, text) = others.remove(0);
                Outgoing {
                    from: Some(from),
                    ..Outgoing::typed(text, Vec::new())
                }
            }
            message => message?,
        };
        message.with_others = others;

        let lost: Vec<_> = (outside.into_iter())
            .filter(|(.., is_lost)| *is_lost)
            .map(|(_, writer, text, ..)| (writer, text))
            .collect();
        let writers: BTreeSet<_> = lost.iter().map(|(writer, _)| writer.clone()).collect();
        // (A chat that took its place would be the one to send it again.)
        let mut there = HashMap::new();
        for writer in &writers {
            let now = self.now_in(writer)?.map(|there| there.id);
            there.insert(writer.clone(), now.filter(|now| now != writer));
        }
        // What becomes of it this time is said after this.
        let mut writing = Vec::new();
        for writer in &writers {
            writing.push(self.projects.writing(writer, id).await);
        }
        let mut before = Vec::new();
        for (writer, text) in &lost {
            for chat in std::iter::once(writer).chain(&there[writer]) {
                if let (Some(chat), Some(to)) = (wire(chat.as_str()), wire(id.as_str())) {
                    let was = self.talk(|talk, _| talk.goes_after_all(chat, to, text));
                    before.push((chat, to, was));
                }
            }
        }
        let sent = self.send_in(id, message, Way::Send).await;
        if sent.is_err() {
            for (chat, to, was) in before.into_iter().rev() {
                self.talk(|talk, _| talk.put_back(chat, to, was));
            }
            return sent;
        }
        for writer in &writers {
            let said = self.say_of_message(writer, id, words::sent_after_all, false);
            // (It went, whether the person sees that there or not.)
            if let Err(err) = said.await {
                tracing::warn!(thread = %writer, err = %err.message, "say that a message was sent after all");
            }
        }
        sent
    }
}
