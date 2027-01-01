//! One machine that this one opens: how it is reached, what it says, and what the person does there.
//!
//! What it said stays while it is away. A press that got no answer before the line broke is sent again with its id once it is back: that
//! machine does it once.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aere_secure::{DeviceHandshake, DeviceStep, Identity};
use aere_wire::{
    About, BytesKind, Chat, Desk, DeviceKind, Ending, Event, GrantState, Greeting, Heard, Id,
    Numbered, PortMessage, Refusal, Request,
};
use loft_protocol::{MachineFolders, MachineTerminal};
use serde::Serialize;

use super::said::{Said, folders, terminals};
use crate::ssh::No;

/// A line has to be there by then, and the greeting done.
const REACH_TIME: Duration = Duration::from_secs(40);
/// One that is being connected proves at once who it is, if it is there.
const GREETING_TIME: Duration = Duration::from_secs(3);
/// Where something was asked and nothing at all comes back, the line is dead.
const ANSWER_TIME: Duration = Duration::from_secs(20);
/// What is typed is answered sooner than that, so nothing else has to be asked.
const ECHO_TIME: Duration = Duration::from_secs(2);
/// Between two tries, where somebody says that it is there.
const HINT_PAUSE: Duration = Duration::from_secs(10);
/// Between two tries, at most.
const MAX_PAUSE: Duration = Duration::from_secs(300);
/// A press isn't sent again after this long: the person has moved on, and so may that chat have.
const PRESS_LIFETIME: Duration = Duration::from_secs(120);
/// Chats on screen here at once.
const MAX_WATCHED: usize = 32;
/// Presses that wait for an answer.
const MAX_PRESSES: usize = 64;

pub(crate) const UNSURE: &str =
    "The connection dropped, so it may not have arrived. Look at the chat before you try again.";
pub(crate) const NOT_THERE: &str = "That machine isn\u{2019}t reachable now.";

/// How it is reached now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Off,
    Reaching,
    /// Its person is asked: both show these digits.
    Waits {
        code: String,
    },
    On,
    Trouble(Trouble),
}

/// Why it isn't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// No answer: asleep, off, or on another network. Or nothing of Aere's answers.
    Unreachable,
    /// The machine is there, and nothing of Aere's answers.
    Closed,
    /// It was there, and then the line broke.
    Lost,
    Refused(Refusal),
    Ended(Ending),
    /// Another machine is there now.
    OtherMachine,
    /// Its person said yes, and nobody did here.
    NobodyHere,
    /// The address leads to this machine.
    ThisOne,
    /// While it is added over SSH.
    NotSharing,
    Ssh(No),
}

impl Trouble {
    /// For the person.
    pub fn text(&self) -> Cow<'static, str> {
        if let Self::Ssh(No::Other(Some(said))) = self {
            return Cow::Owned(said.clone());
        }
        if let Self::Ssh(No::TailscaleAuth(Some(link))) = self {
            return Cow::Owned(format!("Sign in to Tailscale there first: {link}"));
        }
        Cow::Borrowed(self.words())
    }

    fn words(&self) -> &'static str {
        const SHARING_OFF: &str = "It lets no other machine in now. Connect it again.";
        const NOT_OPEN: &str = "Aere isn\u{2019}t open there.";
        match self {
            Self::Closed => NOT_OPEN,
            Self::Unreachable => {
                "It isn\u{2019}t reachable. It may be asleep or off, on another network, or Aere isn\u{2019}t open there."
            }
            Self::Lost => "The connection was lost.",
            Self::OtherMachine => "Another machine answers in its place.",
            Self::NobodyHere => "Nobody pressed Allow here.",
            Self::NotSharing => {
                "It lets no other machine in. Turn on \u{201C}Let your devices in\u{201D} there: Settings, Your Machines. In an older Aere, connect both on that page."
            }
            Self::ThisOne => {
                "That leads back to this computer, or through a tunnel. Use the machine\u{2019}s own address."
            }
            Self::Ssh(why) => match why {
                No::UnknownName => {
                    "No machine answers to that name. Write it as you would after \u{201C}ssh\u{201D} in a terminal."
                }
                No::LoginOff => {
                    "It takes no SSH. On a Mac, turn on Remote Login: System Settings, General, Sharing."
                }
                No::KeyRefused => "It doesn\u{2019}t accept this computer\u{2019}s SSH key.",
                No::FirstTime => {
                    "This computer never connected to it before. Run ssh once in a terminal and check its fingerprint."
                }
                No::KeyChanged => {
                    "It shows another SSH key than before: it was set up again, or another machine answers in its place. If you know why, remove its old line from ~/.ssh/known_hosts."
                }
                No::Missing => {
                    "Aere isn\u{2019}t on it. Put Aere there and open it, then try again."
                }
                No::TailscaleAuth(_) => {
                    "Tailscale wants you to sign in there first. Open its link, then try again."
                }
                No::Other(_) => "SSH ended without saying why.",
            },
            Self::Refused(why) => match why {
                Refusal::Denied | Refusal::Unanswered => "Nobody pressed Allow there.",
                Refusal::TryLater => {
                    "It is busy with another machine, or was asked too often. Try again in five minutes."
                }
                Refusal::SharingOff => SHARING_OFF,
                Refusal::HostIsOlder => "Aere there is too old for this one. Update it there.",
                Refusal::DeviceIsOlder => "Aere here is too old for that one. Update it here.",
                Refusal::NotOpen => NOT_OPEN,
                Refusal::NotLooking => {
                    "It doesn\u{2019}t know this computer. Open the page for connecting on both, then connect it."
                }
                Refusal::NotForAgents | Refusal::WrongProof => {
                    "It couldn\u{2019}t prove which machine it is."
                }
            },
            Self::Ended(why) => match why {
                Ending::SharingOff => SHARING_OFF,
                Ending::Removed => {
                    "This computer was taken out of the list there. Connect it again."
                }
                Ending::AgentsOff => "Agents are off there.",
                Ending::Quitting => "Aere isn\u{2019}t open there now.",
            },
        }
    }

    /// Whether it may be fine again without the person doing something.
    fn may_pass(&self, was_known: bool) -> bool {
        match self {
            Self::Unreachable | Self::Closed | Self::Lost => true,
            Self::Refused(why) => match why {
                Refusal::NotOpen => true,
                Refusal::TryLater => was_known,
                _ => false,
            },
            Self::Ended(why) => *why == Ending::Quitting,
            // On another network a stranger may have its address.
            Self::OtherMachine => was_known,
            Self::NobodyHere | Self::ThisOne | Self::NotSharing => false,
            // Its name may be known on another network.
            Self::Ssh(why) => *why == No::UnknownName,
        }
    }
}

/// What the link wants done, or tells.
#[derive(Debug, PartialEq)]
pub(crate) enum Act {
    /// Make a line. Then [`Link::opened`] or [`Link::ended`].
    Dial,
    Send(Vec<u8>),
    HangUp,
    /// While it is being connected: a step of the greeting, for the gate.
    Reached(DeviceStep),
    /// It is in, and this is who that machine is.
    IsOn {
        host: String,
        name: String,
        /// Its person had to say yes to this machine once more.
        is_anew: bool,
    },
    /// The state, or its projects.
    Changed,
    /// Where it is now.
    IsAt(About),
    /// This chat is another one now, or gone.
    Chat(Id),
    /// `problem`: why it wasn't done.
    Done {
        press: String,
        problem: Option<String>,
    },
    /// `None`: it didn't say.
    Folders {
        id: String,
        folders: Option<MachineFolders>,
    },
    /// Whether it answered [`Link::check`].
    IsThere(bool),
    /// About a stream that was opened here ([`Link::open_stream`]). Once the line is gone each of them hears that it ended.
    Stream(i64, Heard),
    /// It said which terminals run there now.
    Terminals,
    /// What it said on a port stream opened here ([`Link::say`] with `Request::Port`).
    Port {
        stream: i64,
        message: PortMessage,
    },
    /// An agent there wants a step done in this computer's browser (for its chat there).
    Browse {
        id: String,
        chat: Id,
        agent: String,
        step: String,
    },
    /// Nobody waits for that step any more.
    StopBrowsing {
        id: String,
    },
    /// That chat ended there.
    BrowsingDone {
        chat: Id,
    },
    /// Connected again: only those chats still have something open here.
    BrowsingOpen {
        chats: Vec<Id>,
    },
}

#[derive(Default)]
struct Watched {
    /// So many show it here.
    count: usize,
    chat: Option<Chat>,
    is_gone: bool,
}

struct Press {
    id: String,
    request: Request,
    until: Instant,
}

pub(crate) struct Link {
    identity: Arc<Identity>,
    /// What people call this machine.
    name: String,
    /// The key of the machine it has to be. `None`: it is being connected, and whoever is there is shown to the person.
    host: Option<String>,
    /// Its mark, while its key isn't known.
    sign: Option<String>,
    is_new: bool,
    /// Whether the next try goes another way: what is wrong with this one needn't be with that.
    pub has_other_way: bool,
    /// This try goes over SSH.
    pub is_over_ssh: bool,
    /// The person wants it now, so its person may be asked.
    may_ask: bool,
    state: State,
    handshake: Option<DeviceHandshake>,
    /// It proved that it is the one that is looked for.
    is_it: bool,
    /// The number of the next line from there.
    expected: i64,
    said: Option<Said>,
    watched: HashMap<Id, Watched>,
    presses: VecDeque<Press>,
    /// Folders that it was asked for.
    looks: HashSet<String>,
    is_checking: bool,
    /// The streams that were opened here on this line.
    desk: Desk,
    /// What the person there allowed this machine. `None`: it hasn't said on this line.
    grants: Option<GrantState>,
    terminals: Vec<MachineTerminal>,
    tries: u32,
    dialed_at: Option<Instant>,
    /// Somebody said that it is there while this one was trying.
    is_hinted: bool,
    /// When to try again.
    again: Option<Instant>,
    /// What is wrong doesn't pass by itself.
    needs_person: bool,
    /// Something has to come until then.
    patience: Option<Instant>,
    /// Bytes went there and nothing came since: then it is asked whether it is still there.
    is_unheard: Option<Instant>,
    /// Its person was asked since the last time it was there, on this line or on one before.
    has_asked: bool,
    /// The latest time it was told of.
    latest: Instant,
    out: Vec<Act>,
}

impl Link {
    /// One that was allowed on both. `host`: its key.
    pub fn new(identity: Arc<Identity>, name: &str, host: String) -> Self {
        Self {
            host: Some(host),
            is_new: false,
            ..Self::connecting(identity, name, None)
        }
    }

    /// One that the person is connecting. `sign`: its mark.
    pub fn connecting(identity: Arc<Identity>, name: &str, sign: Option<String>) -> Self {
        Self {
            identity,
            name: name.to_owned(),
            is_new: true,
            has_other_way: false,
            is_over_ssh: false,
            may_ask: false,
            host: None,
            sign,
            state: State::Off,
            handshake: None,
            is_it: false,
            expected: 1,
            said: None,
            watched: HashMap::new(),
            presses: VecDeque::new(),
            looks: HashSet::new(),
            is_checking: false,
            desk: Desk::default(),
            grants: None,
            terminals: Vec::new(),
            tries: 0,
            dialed_at: None,
            is_hinted: false,
            again: None,
            needs_person: false,
            patience: None,
            is_unheard: None,
            has_asked: false,
            latest: Instant::now(),
            out: Vec::new(),
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// What it last said, also while it is away.
    pub fn said(&self) -> Option<&Said> {
        self.said.as_ref()
    }

    /// `None`: it hasn't said yet. `Err`: it isn't there any more.
    pub fn chat(&self, chat: Id) -> Option<Result<&Chat, ()>> {
        let watched = self.watched.get(&chat)?;
        match &watched.chat {
            Some(chat) => Some(Ok(chat)),
            None => watched.is_gone.then_some(Err(())),
        }
    }

    /// It has to be connected again. Until it is, or lets this one in after all.
    pub fn needs_person(&self) -> bool {
        self.needs_person
    }

    /// Its person doesn't want this machine there, or wasn't there to say so.
    pub fn is_unwelcome(&self) -> bool {
        matches!(
            self.state,
            State::Trouble(
                Trouble::Refused(Refusal::Denied | Refusal::Unanswered | Refusal::NotLooking)
                    | Trouble::Ended(Ending::Removed)
            )
        )
    }

    /// That was so before: it isn't asked again by itself.
    pub fn was_turned_away(&mut self) {
        if !self.is_unwelcome() {
            self.close();
            self.needs_person = true;
            self.set(State::Trouble(Trouble::Ended(Ending::Removed)));
        }
    }

    /// Whether the right machine is there, whatever else is wrong.
    pub fn is_it(&self) -> bool {
        self.is_it
    }

    pub fn take_out(&mut self) -> Vec<Act> {
        std::mem::take(&mut self.out)
    }

    pub fn deadline(&self) -> Option<Instant> {
        let press = self.presses.front().map(|press| press.until);
        self.again
            .into_iter()
            .chain(self.patience)
            .chain(self.is_unheard)
            .chain(press)
            .min()
    }

    pub fn tick(&mut self, now: Instant) {
        self.latest = now;
        if self.is_unheard.take_if(|at| *at <= now).is_some() && self.is_on() && !self.is_checking {
            self.check(now);
        }
        if self.patience.take_if(|at| *at <= now).is_some() {
            let why = match self.state {
                State::On => Trouble::Lost,
                _ => Trouble::Unreachable,
            };
            self.stop(why, now);
        }
        if self.again.take_if(|at| *at <= now).is_some() {
            self.dial(now);
        }
        // Also while it is there: one that never says what came of a press mustn't come back to it when the person has gone on.
        self.let_presses_go(now);
    }

    pub fn is_on(&self) -> bool {
        self.state == State::On
    }

    fn set(&mut self, state: State) {
        if self.state != state {
            self.state = state;
            self.out.push(Act::Changed);
        }
    }

    // The line

    /// Now, also where it waits to try again by itself.
    pub fn connect(&mut self, now: Instant) {
        if matches!(self.state, State::Off | State::Trouble(_)) {
            self.dial(now);
        }
    }

    /// The person tries it again: a question may come up there.
    pub fn connect_and_ask(&mut self, now: Instant) {
        self.may_ask = true;
        self.connect(now);
    }

    /// Somebody says that it is there. They may say so all the time, and it may not be true.
    pub fn hint(&mut self, now: Instant) {
        match self.state {
            State::Reaching => self.is_hinted = true,
            State::Trouble(_) => {
                let at = self.dialed_at.map_or(now, |at| at + HINT_PAUSE);
                if at <= now {
                    self.dial(now);
                } else {
                    self.again = Some(self.again.map_or(at, |again| again.min(at)));
                }
            }
            _ => {}
        }
    }

    /// Another network, or this machine was asleep: whatever couldn't be reached may be there now, and what was there may not.
    pub fn network_changed(&mut self, now: Instant) {
        self.tries = 0;
        match self.state {
            State::On => self.check(now),
            State::Trouble(_) if self.again.is_some() => self.dial(now),
            State::Reaching => self.is_hinted = true,
            _ => {}
        }
    }

    fn dial(&mut self, now: Instant) {
        self.again = None;
        self.is_hinted = false;
        self.dialed_at = Some(now);
        self.patience = Some(now + REACH_TIME);
        self.set(State::Reaching);
        self.out.push(Act::Dial);
    }

    /// The line is there. `binding`: which one it is; `None` over SSH.
    pub fn opened(&mut self, binding: Option<String>, now: Instant) {
        if self.state != State::Reaching {
            return;
        }
        if self.is_new && binding.is_some() {
            // Another address may be the right one.
            self.patience = Some(now + GREETING_TIME);
        }
        let handshake = DeviceHandshake::new(
            self.identity.clone(),
            &self.name,
            DeviceKind::Mac,
            self.host.clone(),
            binding,
        )
        .only(self.sign.clone());
        self.out
            .push(Act::Send(aere_wire::line(&handshake.hello())));
        self.handshake = Some(handshake);
        self.expected = 1;
    }

    /// Something is at its address that refuses the line.
    pub fn is_closed(&mut self, now: Instant) {
        if self.state == State::Reaching {
            self.stop(Trouble::Closed, now);
        }
    }

    /// `ssh` didn't get there.
    pub fn failed(&mut self, why: Trouble, now: Instant) {
        if matches!(self.state, State::Reaching) {
            self.stop(why, now);
        }
    }

    /// There is no line, or not any more.
    pub fn ended(&mut self, now: Instant) {
        let why = match self.state {
            State::Off | State::Trouble(_) => return,
            State::Reaching => Trouble::Unreachable,
            State::Waits { .. } | State::On => Trouble::Lost,
        };
        self.stop(why, now);
    }

    /// The person doesn't want it any more, or Aere ends.
    pub fn close(&mut self) {
        self.hang_up();
        self.may_ask = false;
        self.again = None;
        self.finish_presses(|_| true);
        self.set(State::Off);
    }

    fn hang_up(&mut self) {
        if matches!(
            self.state,
            State::Reaching | State::Waits { .. } | State::On
        ) {
            self.out.push(Act::HangUp);
        }
        (self.patience, self.is_unheard) = (None, None);
        self.handshake = None;
        if std::mem::take(&mut self.is_checking) {
            self.out.push(Act::IsThere(false));
        }
        self.grants = None;
        self.desk.line_ended();
        self.say_streams();
        let looks = std::mem::take(&mut self.looks);
        let none = |id| Act::Folders { id, folders: None };
        self.out.extend(looks.into_iter().map(none));
    }

    fn stop(&mut self, why: Trouble, now: Instant) {
        self.hang_up();
        // (Its SSH address may lead elsewhere by now, or to an older program.)
        let is_about_way = match why {
            Trouble::Ssh(_) => true,
            Trouble::OtherMachine
            | Trouble::Refused(Refusal::HostIsOlder | Refusal::NotForAgents) => self.is_over_ssh,
            _ => false,
        };
        let may_pass = why.may_pass(self.said.is_some()) || self.has_other_way && is_about_way;
        self.needs_person |= !may_pass;
        self.may_ask &= may_pass;
        // One that is being connected is the person's to try again.
        if !self.is_new && may_pass {
            self.tries += 1;
            // 2, 4, 8 … seconds.
            let pause = Duration::from_secs(1 << self.tries.min(9)).min(MAX_PAUSE);
            self.again = Some(now + pause);
            self.let_presses_go(now);
        } else {
            self.finish_presses(|_| true);
        }
        self.set(State::Trouble(why));
        if std::mem::take(&mut self.is_hinted) && !self.is_new {
            self.hint(now);
        }
    }

    pub fn heard(&mut self, line: &[u8], now: Instant) {
        if self.is_on() {
            return self.hear(line, now);
        }
        // What a shell's start-up files print may come first.
        let greeting = aere_wire::read_from_stranger::<Greeting>(line);
        let Some((handshake, greeting)) = self.handshake.as_mut().zip(greeting) else {
            return;
        };
        let step = handshake.receive(&greeting);
        match &step {
            DeviceStep::Send(greeting) => {
                self.is_it = true;
                if self.is_new {
                    self.patience = Some(now + ANSWER_TIME);
                }
                self.out.push(Act::Send(aere_wire::line(greeting)));
            }
            // It took this machine out, and nobody here asked for a question there.
            DeviceStep::ShowCode(_) if !self.is_new && !self.may_ask => {
                self.stop(Trouble::Ended(Ending::Removed), now);
            }
            DeviceStep::ShowCode(code) => {
                // Its person has minutes for that, and the gate counts them.
                self.patience = None;
                self.has_asked = true;
                self.set(State::Waits { code: code.clone() });
            }
            DeviceStep::Refused(why) => self.stop(Trouble::Refused(*why), now),
            DeviceStep::OtherHost { .. } => self.stop(Trouble::OtherMachine, now),
            DeviceStep::Welcome { host, name, .. } => {
                self.patience = None;
                self.handshake = None;
                self.tries = 0;
                self.host = Some(host.clone());
                self.sign = None;
                self.needs_person = false;
                self.may_ask = false;
                let is_anew = std::mem::take(&mut self.has_asked);
                self.set(State::On);
                self.out.push(Act::IsOn {
                    host: host.clone(),
                    name: name.clone(),
                    is_anew,
                });
                self.catch_up(now);
            }
        }
        if self.is_new {
            self.out.push(Act::Reached(step));
        }
    }

    /// Both people said yes: from now on it is tried again by itself.
    pub fn is_kept(&mut self) {
        self.is_new = false;
    }

    /// It is there again: what was missed, and what the person did meanwhile.
    fn catch_up(&mut self, now: Instant) {
        self.let_presses_go(now);
        let watched = self.watched.iter();
        let watch = watched.map(|(chat, watched)| Request::Watch {
            chat: *chat,
            have: watched.chat.as_ref().map(Chat::mark),
            most: None,
        });
        let presses = self.presses.iter().map(|press| press.request.clone());
        for request in watch.chain(presses).collect::<Vec<_>>() {
            self.ask(&request, now);
        }
        // This computer's browser is offered for agents there, who still ask its person for each
        // chat and each site (`reach/guests.rs`).
        self.say(&Request::OffersBrowser { offers: true });
    }

    /// Something of theirs has to come soon.
    fn ask(&mut self, request: &Request, now: Instant) {
        // (Nothing can come of it, and what is going on meanwhile, such as its person's answer, takes its own time.)
        if !self.is_on() {
            return;
        }
        self.say(request);
        self.patience.get_or_insert(now + ANSWER_TIME);
    }

    pub fn say(&mut self, request: &Request) {
        if self.is_on() {
            self.out.push(Act::Send(aere_wire::line(request)));
        }
    }

    /// Whether it is still there: [`Act::IsThere`] says so.
    pub fn check(&mut self, now: Instant) {
        if !self.is_on() {
            return self.out.push(Act::IsThere(false));
        }
        if !std::mem::replace(&mut self.is_checking, true) {
            self.ask(&Request::Ping {}, now);
        }
    }

    // What it says

    fn hear(&mut self, line: &[u8], now: Instant) {
        // Whatever it is: something long may be on its way before the answer.
        (self.patience, self.is_unheard, self.latest) = (None, None, now);
        if std::mem::take(&mut self.is_checking) {
            self.out.push(Act::IsThere(true));
        }
        let Some(numbered) = aere_wire::read::<Numbered>(line) else {
            return;
        };
        if numbered.n != self.expected {
            // None can go missing on one line. If one did, everything on screen is asked for again.
            for chat in self.watched.keys().copied().collect::<Vec<_>>() {
                self.watch_anew(chat, now);
            }
        }
        self.expected = numbered.n.saturating_add(1);
        match numbered.event {
            Some(Event::Projects { projects }) => {
                let mut projects = *projects;
                if let Some(about) = projects.about.take() {
                    self.out.push(Act::IsAt(about));
                }
                let said = Some(Said::new(projects));
                if self.said != said {
                    self.said = said;
                    self.out.push(Act::Changed);
                }
            }
            Some(Event::Chat { chat }) => {
                if let Some(watched) = self.watched.get_mut(&chat.id) {
                    let id = chat.id;
                    watched.is_gone = false;
                    // (A machine keeps to the limits before it sends. One that doesn't is held to them here.)
                    watched.chat = Some(chat.received());
                    self.out.push(Act::Chat(id));
                }
            }
            Some(Event::Changed { change }) => {
                let change = change.fitted();
                let id = change.chat;
                let Some(watched) = self.watched.get_mut(&id) else {
                    return;
                };
                if watched
                    .chat
                    .as_mut()
                    .is_some_and(|chat| chat.apply(&change))
                {
                    self.out.push(Act::Chat(id));
                } else {
                    self.watch_anew(id, now);
                }
            }
            Some(Event::Gone { chat }) => {
                if let Some(watched) = self.watched.get_mut(&chat) {
                    watched.chat = None;
                    watched.is_gone = true;
                    self.out.push(Act::Chat(chat));
                }
            }
            Some(Event::Done { id, problem }) => {
                let at = self.presses.iter().position(|press| press.id == id);
                if at.and_then(|at| self.presses.remove(at)).is_some() {
                    self.out.push(Act::Done { press: id, problem });
                }
            }
            Some(Event::Folders { id, folders: found }) => {
                if self.looks.remove(&id) {
                    let folders = Some(folders(found));
                    self.out.push(Act::Folders { id, folders });
                }
            }
            Some(Event::Stream { stream, message }) => {
                self.with_streams(|desk| desk.hear(stream, message))
            }
            Some(Event::Port { stream, message }) => {
                self.out.push(Act::Port { stream, message });
            }
            Some(Event::Browse {
                id,
                chat,
                agent,
                step,
            }) => self.out.push(Act::Browse {
                id,
                chat,
                agent,
                step,
            }),
            Some(Event::StopBrowsing { id }) => self.out.push(Act::StopBrowsing { id }),
            Some(Event::BrowsingDone { chat }) => self.out.push(Act::BrowsingDone { chat }),
            Some(Event::BrowsingOpen { chats }) => self.out.push(Act::BrowsingOpen { chats }),
            Some(Event::Grants { state }) => {
                if !state.grants.terminal {
                    self.terminals.clear();
                }
                self.grants = Some(state);
                self.out.push(Act::Changed);
            }
            Some(Event::Terminals { terminals: all }) => {
                self.terminals = terminals(all);
                self.out.extend([Act::Terminals, Act::Changed]);
            }
            Some(Event::Ended { why }) => self.stop(Trouble::Ended(why), now),
            // To a phone, to one that offered its browser, or from a newer Aere.
            _ => {}
        }
    }

    fn watch_anew(&mut self, chat: Id, now: Instant) {
        let watch = Request::Watch {
            chat,
            have: None,
            most: None,
        };
        self.ask(&watch, now);
    }

    // Streams

    /// What the person there allowed this machine. `None`: it hasn't said on this line, or there is none.
    pub fn grants(&self) -> Option<&GrantState> {
        self.grants.as_ref()
    }

    /// Those that run there, as it last said.
    pub fn terminals(&self) -> &[MachineTerminal] {
        &self.terminals
    }

    /// Whether one of this kind can be opened there now: the line itself is there, that machine has such a thing, and its person said yes, or
    /// for an agent's `ssh`, didn't say never.
    pub fn may_open(&self, kind: BytesKind) -> bool {
        let grants = self.grants.as_ref().filter(|_| self.is_on());
        grants.is_some_and(|state| state.may_open(kind))
    }

    /// `None`: not now. [`Act::Stream`] says what comes of it.
    pub fn open_stream(&mut self, kind: BytesKind, what: &impl Serialize) -> Option<i64> {
        let may = self.may_open(kind) && self.desk.count() < Desk::MAX_STREAMS;
        may.then(|| self.with_streams(|desk| desk.open(kind, what)))
    }

    pub fn with_streams<T>(&mut self, act: impl FnOnce(&mut Desk) -> T) -> T {
        let done = act(&mut self.desk);
        self.say_streams();
        done
    }

    fn say_streams(&mut self) {
        for (stream, message) in self.desk.said() {
            self.say(&Request::Stream { stream, message });
            if self.is_on() {
                self.is_unheard.get_or_insert(self.latest + ECHO_TIME);
            }
        }
        let heard = self.desk.heard().into_iter();
        self.out
            .extend(heard.map(|(stream, heard)| Act::Stream(stream, heard)));
    }

    // What the person does

    /// Every `watch` has its `unwatch`: two windows may show the same chat. False: too many are on screen.
    pub fn watch(&mut self, chat: Id, now: Instant) -> bool {
        if self.watched.len() >= MAX_WATCHED && !self.watched.contains_key(&chat) {
            return false;
        }
        let watched = self.watched.entry(chat).or_default();
        watched.count += 1;
        if watched.count == 1 {
            self.watch_anew(chat, now);
        }
        true
    }

    #[cfg(test)]
    pub fn watched(&self) -> usize {
        self.watched.len()
    }

    pub fn unwatch(&mut self, chat: Id) {
        let Some(watched) = self.watched.get_mut(&chat) else {
            return;
        };
        watched.count -= 1;
        if watched.count == 0 {
            self.watched.remove(&chat);
            self.say(&Request::Unwatch { chat });
        }
    }

    /// A request with an id of its own. [`Act::Done`] says what came of it.
    pub fn press(&mut self, request: Request, now: Instant) {
        let Some(id) = request.press().map(str::to_owned) else {
            return self.say(&request);
        };
        if !self.is_on() || self.presses.len() >= MAX_PRESSES {
            let problem = Some(NOT_THERE.to_owned());
            return self.out.push(Act::Done { press: id, problem });
        }
        self.ask(&request, now);
        self.presses.push_back(Press {
            id,
            request,
            until: now + PRESS_LIFETIME,
        });
    }

    /// The folders there, `None`: where to begin. A question, not a press: whoever still wants to know asks again.
    pub fn folders(&mut self, id: String, path: Option<String>, now: Instant) {
        if !self.is_on() {
            return self.out.push(Act::Folders { id, folders: None });
        }
        self.looks.insert(id.clone());
        self.ask(&Request::Folders { id, path }, now);
    }

    fn let_presses_go(&mut self, now: Instant) {
        self.finish_presses(|press| press.until <= now);
    }

    fn finish_presses(&mut self, is_over: impl Fn(&Press) -> bool) {
        let (over, left): (VecDeque<_>, _) = std::mem::take(&mut self.presses)
            .into_iter()
            .partition(is_over);
        self.presses = left;
        self.out.extend(over.into_iter().map(|press| Act::Done {
            press: press.id,
            problem: Some(UNSURE.to_owned()),
        }));
    }
}
