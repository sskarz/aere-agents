//! Terminals of the machines that this one opens, on a screen here. The shell belongs to the machine it runs on: it goes on when the line is
//! gone, and is taken up again where it was, by itself, once the line is there and this machine still may.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aere_wire::{
    BytesKind, BytesProblem, Desk, Heard, Id, TerminalOpening, TerminalSize, TerminalWord,
};
use loft_protocol::{MachineTerminals, TerminalLook, TerminalOver, TerminalThereAct, TerminalTold};
use tokio::sync::Notify;

use super::link::Link;
use super::others::Others;

/// Before one is taken up again, where only its stream was gone. Twice as long each time.
const PAUSE: Duration = Duration::from_secs(1);
const MAX_PAUSE: Duration = Duration::from_secs(60);
/// What is typed and that machine hasn't taken yet.
const MAX_TYPED: usize = 16 * 1024 * 1024;
/// Terminals on screen here at once.
const MAX_VIEWERS: usize = 64;
/// More than any terminal has written.
const MAX_PLACE: i64 = 1 << 50;

/// One terminal on one screen here.
struct Viewer {
    look: TerminalLook,
    opening: TerminalOpening,
    stream: Option<i64>,
    is_in_use: bool,
    /// Its shell ended, or there is nothing (more) to show.
    is_over: bool,
    /// What comes before this was written before.
    live: i64,
    /// When it is taken up again, and how often it was in vain.
    again: Option<Instant>,
    tries: u32,
    typing: VecDeque<Vec<u8>>,
    typed: usize,
    out: Vec<TerminalTold>,
    /// Of `out`, so much came over the line and counts there.
    untaken: usize,
    wake: Arc<Notify>,
}

/// What a stream is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Viewer(u64),
    /// Only to close this terminal.
    Closer(Id),
}

#[derive(Default)]
pub(super) struct Terminals {
    viewers: HashMap<u64, Viewer>,
    /// By the machine, and the number on its link.
    streams: HashMap<(String, i64), Owner>,
    /// The person closed them here, and their machine still lists them.
    closing: Vec<(String, Id)>,
    /// Those that were opened from here, by their machine, as long as this engine runs.
    own: HashMap<String, HashSet<Id>>,
}

impl Viewer {
    fn say(&mut self, told: TerminalTold) {
        // Of these only the last counts, so a machine that says them all the time fills nothing here.
        let is_same = |old: &TerminalTold| {
            matches!(
                (old, &told),
                (TerminalTold::Size { .. }, TerminalTold::Size { .. })
                    | (TerminalTold::InUse { .. }, TerminalTold::InUse { .. })
                    | (TerminalTold::Reset, TerminalTold::Reset)
            )
        };
        self.out.retain(|old| !is_same(old));
        self.out.push(told);
        self.wake.notify_one();
    }

    fn say_bytes(&mut self, bytes: &[u8], is_old: bool) {
        if bytes.is_empty() {
            return;
        }
        if let Some(TerminalTold::Bytes { data, is_old: was }) = self.out.last_mut()
            && *was == is_old
        {
            data.0.extend_from_slice(bytes);
        } else {
            let data = bytes.to_vec().into();
            self.out.push(TerminalTold::Bytes { data, is_old });
        }
        self.wake.notify_one();
    }

    fn end(&mut self, why: TerminalOver) {
        self.is_over = true;
        self.say(TerminalTold::Over { why });
    }

    /// Where the bytes that follow begin.
    fn begin(&mut self, place: i64, modes: &str, live: i64) {
        // (A number from another machine, and it is added to.)
        if !(0..=live).contains(&place) || live >= MAX_PLACE {
            return;
        }
        self.live = live;
        self.opening.is_known = true;
        self.tries = 0;
        if self.opening.have == Some(place) {
            return;
        }
        self.opening.have = Some(place);
        // What wasn't shown yet needn't be.
        self.out
            .retain(|told| !matches!(told, TerminalTold::Bytes { .. }));
        self.say(TerminalTold::Reset);
        self.say_bytes(modes.as_bytes(), true);
    }

    fn take(&mut self, bytes: &[u8]) {
        self.untaken += bytes.len();
        let place = self.opening.have.unwrap_or(0);
        let old = usize::try_from(self.live - place).unwrap_or(0);
        let (old, new) = bytes.split_at(old.min(bytes.len()));
        let length = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        self.opening.have = Some(place.saturating_add(length));
        self.say_bytes(old, true);
        self.say_bytes(new, false);
    }
}

/// As the person's window says it. `None`: that is no terminal.
fn opening(look: &TerminalLook) -> Option<TerminalOpening> {
    let id = |text: &Option<String>| match text {
        Some(text) => text.parse().map(Some).ok(),
        None => Some(None),
    };
    Some(TerminalOpening {
        terminal: look.terminal.parse().ok()?,
        chat: id(&look.chat)?,
        project: id(&look.project)?,
        is_known: look.is_known,
        size: TerminalSize::new(look.cols, look.rows),
        have: None,
    })
}

impl Others {
    /// One comes on screen. `viewer`: a number that nobody had before.
    pub fn look(&mut self, viewer: u64, look: TerminalLook, wake: Arc<Notify>, now: Instant) {
        self.steady = Some(now);
        let is_there = self.places.iter().any(|place| place.id == look.machine);
        let found = opening(&look).filter(|_| is_there);
        let is_full = self.terminals.viewers.len() >= MAX_VIEWERS;
        let mut new = Viewer {
            opening: found.clone().unwrap_or(TerminalOpening {
                terminal: Id::NO_PROJECT,
                chat: None,
                project: None,
                is_known: true,
                size: TerminalSize::new(look.cols, look.rows),
                have: None,
            }),
            look,
            stream: None,
            is_in_use: false,
            is_over: false,
            live: 0,
            again: None,
            tries: 0,
            typing: VecDeque::new(),
            typed: 0,
            out: Vec::new(),
            untaken: 0,
            wake,
        };
        if found.is_none() || is_full {
            new.end(TerminalOver::Refused);
        }
        self.terminals.viewers.insert(viewer, new);
        self.take_up(viewer);
    }

    /// What is new for this one since it was asked for the last time.
    pub fn tell_terminal(&mut self, viewer: u64) -> Vec<TerminalTold> {
        let Some(one) = self.terminals.viewers.get_mut(&viewer) else {
            return Vec::new();
        };
        let told = std::mem::take(&mut one.out);
        // As much more may come.
        let count = std::mem::take(&mut one.untaken);
        if let (Some(stream), true) = (one.stream, count > 0) {
            let machine = one.look.machine.clone();
            self.streams(&machine, |desk| desk.took(stream, count));
        }
        told
    }

    /// It is off the screen. The terminal goes on there.
    pub fn leave_terminal(&mut self, viewer: u64) {
        if let Some(one) = self.terminals.viewers.remove(&viewer)
            && let Some(stream) = one.stream
        {
            let machine = one.look.machine;
            self.terminals.streams.remove(&(machine.clone(), stream));
            self.streams(&machine, |desk| {
                desk.took(stream, one.untaken);
                desk.finish(stream);
            });
        }
    }

    /// From the window that has it on screen. False: there is none, or it isn't there now.
    pub fn use_terminal(&mut self, view: &str, act: TerminalThereAct) -> bool {
        // (A window that came back to the engine may be there twice for a moment.)
        let all = self.terminals.viewers.iter_mut();
        let its = all.filter(|(_, one)| one.look.view == view);
        let Some((&viewer, one)) = its.max_by_key(|(number, _)| **number) else {
            return false;
        };
        if let TerminalThereAct::Size { cols, rows } = act {
            one.opening.size = TerminalSize::new(cols, rows);
        }
        let Some(stream) = one.stream.filter(|_| !one.is_over) else {
            return false;
        };
        // (Whoever says its size uses it. A machine that took that for granted since this one came back doesn't say so again.)
        if matches!(act, TerminalThereAct::Size { .. }) && !one.is_in_use {
            one.is_in_use = true;
            one.say(TerminalTold::InUse { is: true });
        }
        match act {
            TerminalThereAct::Size { .. } => {
                let word = TerminalWord::Size {
                    size: one.opening.size,
                };
                let machine = one.look.machine.clone();
                self.streams(&machine, |desk| desk.say(stream, &word));
            }
            TerminalThereAct::Answer { .. } if !one.is_in_use => {}
            TerminalThereAct::Type { data } | TerminalThereAct::Answer { data } => {
                if one.typed + data.0.len() > MAX_TYPED {
                    return false;
                }
                one.typed += data.0.len();
                one.typing.push_back(data.0);
                self.type_on(viewer);
            }
        }
        true
    }

    /// As much as there is room for.
    fn type_on(&mut self, viewer: u64) {
        let Some(one) = self.terminals.viewers.get_mut(&viewer) else {
            return;
        };
        let (Some(stream), machine) = (one.stream, one.look.machine.clone()) else {
            return;
        };
        let mut typing = std::mem::take(&mut one.typing);
        let mut sent = 0;
        self.streams(&machine, |desk| {
            while let Some(mut next) = typing.pop_front() {
                if !desk.has_room(stream) {
                    typing.push_front(next);
                    return;
                }
                let rest = next.split_off(next.len().min(Desk::MAX_PIECE));
                sent += next.len();
                desk.send(stream, &next);
                if !rest.is_empty() {
                    typing.push_front(rest);
                }
            }
        });
        if let Some(one) = self.terminals.viewers.get_mut(&viewer) {
            one.typing = typing;
            one.typed = one.typed.saturating_sub(sent);
        }
    }

    /// The person closed it: what runs in it ends. False: its machine isn't there, and it may be that it never was.
    pub fn close_terminal(&mut self, machine: &str, terminal: Id) -> bool {
        // One that was on screen may be there before that machine lists it.
        let mut was_seen = false;
        for one in self.terminals.viewers.values_mut() {
            if one.look.machine == machine && one.opening.terminal == terminal {
                // It isn't taken up again.
                was_seen |= !std::mem::replace(&mut one.is_over, true);
            }
        }
        let key = (machine.to_owned(), terminal);
        let is_listed = self.known.get(machine).is_some_and(|one| {
            let mut all = one.link.terminals().iter();
            all.any(|one| one.id.parse() == Ok(terminal))
        });
        let may_be = was_seen || is_listed;
        if may_be && !self.terminals.closing.contains(&key) {
            self.terminals.closing.push(key);
        }
        self.say_close(machine, terminal) || may_be
    }

    /// The person takes that machine out here: nobody would see any more what goes on running there.
    pub fn close_own_terminals(&mut self, machine: &str) {
        self.terminals.closing.retain(|(its, _)| its != machine);
        let own = self.terminals.own.remove(machine).unwrap_or_default();
        let listed = self.known.get(machine).map(|one| one.link.terminals());
        let listed = listed.unwrap_or_default().iter();
        let there: HashSet<Id> = listed.filter_map(|one| one.id.parse().ok()).collect();
        for terminal in own.intersection(&there) {
            self.say_close(machine, *terminal);
        }
    }

    fn say_close(&mut self, machine: &str, terminal: Id) -> bool {
        let what = TerminalOpening {
            terminal,
            chat: None,
            project: None,
            is_known: true,
            size: TerminalSize::new(80, 24),
            have: None,
        };
        let Some(stream) = self.open_stream(machine, &what, Owner::Closer(terminal)) else {
            return false;
        };
        let close = TerminalWord::Close {};
        self.streams(machine, |desk| desk.say(stream, &close));
        true
    }

    fn open_stream(&mut self, machine: &str, what: &TerminalOpening, owner: Owner) -> Option<i64> {
        let link = &mut self.known.get_mut(machine)?.link;
        let stream = link.open_stream(BytesKind::Terminal, what)?;
        // Before anything can be heard about it.
        let key = (machine.to_owned(), stream);
        self.terminals.streams.insert(key, owner);
        self.one(machine, |_| {});
        Some(stream)
    }

    fn streams<T>(&mut self, machine: &str, act: impl FnOnce(&mut Desk) -> T) {
        self.one(machine, |link: &mut Link| {
            link.with_streams(act);
        });
    }

    // What that machine says

    /// It is there again, or its person said yes, or it lists others now.
    pub(super) fn look_at_terminals(&mut self, machine: &str) {
        let link = self.known.get(machine).map(|one| &one.link);
        if !link.is_some_and(|link| link.may_open(BytesKind::Terminal)) {
            return;
        }
        let is_waiting = |one: &Viewer| {
            one.look.machine == machine
                && one.stream.is_none()
                && !one.is_over
                && one.again.is_none()
        };
        let viewers = self.terminals.viewers.iter();
        let waiting = viewers.filter(|(_, one)| is_waiting(one));
        for viewer in waiting.map(|(number, _)| *number).collect::<Vec<_>>() {
            self.take_up(viewer);
        }
        // The line may have gone before that machine heard it.
        let streams = &self.terminals.streams;
        let is_said = |terminal: Id| {
            let mut its = streams.iter().filter(|((its, _), _)| its == machine);
            its.any(|(_, owner)| *owner == Owner::Closer(terminal))
        };
        let closing = self.terminals.closing.iter();
        let left = closing.filter(|(its, terminal)| its == machine && !is_said(*terminal));
        for terminal in left.map(|(_, terminal)| *terminal).collect::<Vec<_>>() {
            self.say_close(machine, terminal);
        }
    }

    /// It listed those that run. What isn't among them is closed.
    pub(super) fn terminals_are_listed(&mut self, machine: &str) {
        let Some(link) = self.known.get(machine).map(|one| &one.link) else {
            return;
        };
        let is_there = |terminal: Id| {
            let mut all = link.terminals().iter();
            all.any(|one| one.id.parse() == Ok(terminal))
        };
        // (It may just be opening one that is to be closed: that is over with its answer.)
        let streams = &self.terminals.streams;
        let is_asked = |terminal: Id| {
            let mut its = streams.iter().filter(|((its, _), _)| its == machine);
            its.any(|(_, owner)| *owner == Owner::Closer(terminal))
        };
        self.terminals
            .closing
            .retain(|(its, terminal)| its != machine || is_there(*terminal) || is_asked(*terminal));
    }

    fn take_up(&mut self, viewer: u64) {
        let Some(one) = self.terminals.viewers.get_mut(&viewer) else {
            return;
        };
        if one.is_over || one.stream.is_some() {
            return;
        }
        let (machine, mut opening) = (one.look.machine.clone(), one.opening.clone());
        if one.look.is_back {
            // It has nothing on screen, and is no new one.
            opening.have.get_or_insert(0);
        }
        let Some(stream) = self.open_stream(&machine, &opening, Owner::Viewer(viewer)) else {
            return;
        };
        if !opening.is_known {
            let own = self.terminals.own.entry(machine).or_default();
            own.insert(opening.terminal);
        }
        if let Some(one) = self.terminals.viewers.get_mut(&viewer) {
            one.stream = Some(stream);
            one.again = None;
            // Who opens it uses it. One that comes back is told whether it still does.
            if opening.have.is_none() {
                one.is_in_use = true;
                one.say(TerminalTold::InUse { is: true });
            }
        }
    }

    pub(super) fn heard_stream(&mut self, machine: &str, stream: i64, heard: Heard) {
        let key = (machine.to_owned(), stream);
        let is_over = matches!(heard, Heard::Ended(_));
        let owner = match is_over {
            true => self.terminals.streams.remove(&key),
            false => self.terminals.streams.get(&key).copied(),
        };
        match (owner, heard) {
            (Some(Owner::Viewer(viewer)), heard) => self.heard_viewer(machine, viewer, heard),
            // Nobody wants to see it, and it mustn't hold up the end.
            (_, Heard::Bytes(bytes)) => {
                self.streams(machine, |desk| desk.took(stream, bytes.0.len()));
            }
            (Some(Owner::Closer(_)), Heard::Word(word)) => {
                if let Some(TerminalWord::Ended { .. }) = aere_wire::read(word.as_bytes()) {
                    self.streams(machine, |desk| desk.finish(stream));
                }
            }
            (_, Heard::Finished) => self.streams(machine, |desk| desk.finish(stream)),
            (Some(Owner::Closer(terminal)), Heard::Ended(problem)) => {
                if matches!(problem, None | Some(BytesProblem::NothingThere)) {
                    let done = (machine.to_owned(), terminal);
                    self.terminals.closing.retain(|one| *one != done);
                }
            }
            _ => {}
        }
    }

    fn heard_viewer(&mut self, machine: &str, viewer: u64, heard: Heard) {
        let steady = self.steady;
        let Some(one) = self.terminals.viewers.get_mut(&viewer) else {
            return;
        };
        let Some(stream) = one.stream else { return };
        match heard {
            Heard::Bytes(bytes) => one.take(&bytes.0),
            Heard::Word(word) => match aere_wire::read::<TerminalWord>(word.as_bytes()) {
                Some(TerminalWord::From { place, modes, live }) => one.begin(place, &modes, live),
                Some(TerminalWord::InUse { is_in_use }) => {
                    one.is_in_use = is_in_use;
                    one.say(TerminalTold::InUse { is: is_in_use });
                }
                Some(TerminalWord::Size { size }) => {
                    let (cols, rows) = size.bounded();
                    one.say(TerminalTold::Size { cols, rows });
                }
                Some(TerminalWord::Ended { code }) => {
                    if !std::mem::replace(&mut one.is_over, true) {
                        one.say(TerminalTold::Ended { code });
                    }
                    self.streams(machine, |desk| desk.finish(stream));
                }
                Some(TerminalWord::Close {}) | None => {}
            },
            Heard::Room => self.type_on(viewer),
            Heard::Finished => self.streams(machine, |desk| desk.finish(stream)),
            Heard::Ended(problem) => {
                one.stream = None;
                // What was typed for a line that is gone isn't typed into whatever is there later.
                one.typing.clear();
                (one.typed, one.untaken) = (0, 0);
                if one.is_over {
                    return;
                }
                match problem {
                    Some(BytesProblem::NothingThere) => one.end(TerminalOver::Gone),
                    Some(BytesProblem::TooMany) if !one.opening.is_known => {
                        one.end(TerminalOver::TooMany);
                    }
                    Some(BytesProblem::Refused) if !one.opening.is_known => {
                        one.end(TerminalOver::Refused);
                    }
                    // The line, or only this stream. What stands in the way else is said beside it.
                    _ => {
                        let pause = PAUSE.saturating_mul(1 << one.tries.min(6)).min(MAX_PAUSE);
                        one.tries += 1;
                        one.again = steady.map(|now| now + pause);
                    }
                }
            }
            Heard::Opened { .. } => {}
        }
    }

    pub(super) fn terminals_deadline(&self) -> Option<Instant> {
        let viewers = self.terminals.viewers.values();
        viewers.filter_map(|one| one.again).min()
    }

    pub(super) fn tick_terminals(&mut self, now: Instant) {
        let mut due = Vec::new();
        for (viewer, one) in &mut self.terminals.viewers {
            if one.again.take_if(|at| *at <= now).is_some() {
                due.push(*viewer);
            }
        }
        for viewer in due {
            self.take_up(viewer);
        }
    }

    // What the person sees

    /// `None`: that machine hasn't said anything of them on this line.
    pub(super) fn terminals_of(&self, machine: &str) -> Option<MachineTerminals> {
        let link = &self.known.get(machine)?.link;
        let state = link.grants()?;
        let closing = &self.terminals.closing;
        let is_closing = |id: &str| {
            let mut its = closing.iter().filter(|(its, _)| its == machine);
            its.any(|(_, terminal)| id.parse() == Ok(*terminal))
        };
        let all = link.terminals().iter();
        let is_terminal = |ask: Option<aere_wire::GrantAsk>| {
            ask.is_some_and(|ask| ask.kind() == BytesKind::Terminal)
        };
        Some(MachineTerminals {
            is_offered: state.offers(BytesKind::Terminal),
            is_allowed: state.grants.terminal,
            is_asking: is_terminal(state.asking),
            said_no: is_terminal(state.said_no),
            all: all.filter(|one| !is_closing(&one.id)).cloned().collect(),
        })
    }
}
