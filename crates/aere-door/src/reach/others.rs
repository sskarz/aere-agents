//! The machines that this one opens, and the one that the person is connecting now. The gate decides about that one.
//!
//! Two machines are always connected both ways: those here are the gate's devices that say where they are.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aere_secure::{
    DeviceStep, Gate, Identity, Next, Now, Pairing, clean_kind, clean_route, sign_of,
};
use aere_wire::{About, Refusal, Request, Route};
use loft_protocol::{DoorConnecting, DoorMachine, DoorMachineState};
use serde::{Deserialize, Serialize};

use super::link::{Act, Link, State, Trouble};
use super::pages::Pages;
use super::said::Known;
use super::terminals::Terminals;
use super::works::Works;
use crate::net::There;
use crate::tailscale::is_tailscale_text;

/// Once nobody looks at the machines any more, the lines to them stay this long.
const IDLE_TIME: Duration = Duration::from_secs(60);

/// So many addresses are tried where another one answers.
const MAX_PASSED_OVER: usize = 32;

/// Where a machine was the last time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Place {
    /// Its key.
    pub id: String,
    /// As in [`About::kind`].
    pub kind: String,
    /// `None`: it didn't say. The network may know.
    pub route: Option<Route>,
    /// What the person calls it here. `None`: as it calls itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// As it last said, so that they are there at once when Aere opens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<Known>,
}

/// One that could be connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub name: String,
    pub kind: String,
    pub sign: String,
    pub route: Route,
}

/// What whoever has the sockets is to do.
#[derive(Debug, PartialEq)]
pub(crate) enum Do {
    /// Make a line with this number.
    Dial {
        conn: u64,
        there: There,
    },
    Send {
        conn: u64,
        line: Vec<u8>,
    },
    /// That machine proved that it is `peer`, and the line is its own now.
    Welcome {
        conn: u64,
        peer: String,
    },
    /// The machine that is being connected proved that it is there.
    IsAt {
        sign: String,
        there: SocketAddr,
    },
    /// After what was sent.
    End {
        conn: u64,
    },
    /// How a machine is reached, or what it says of itself.
    Changed,
    /// The gate's devices, or [`Others::places`].
    Save,
    /// Refuse this guest: the machine that it is can come in by itself now.
    Refuse {
        guest: u64,
    },
}

pub(super) struct One {
    pub link: Link,
    conn: Option<u64>,
    /// When it was there last, in seconds since 1970. `None`: not since Aere opened.
    pub on_until: Option<i64>,
    was_on: bool,
}

impl One {
    fn new(link: Link) -> Self {
        Self {
            link,
            conn: None,
            on_until: None,
            was_on: false,
        }
    }
}

/// The one that is being connected.
struct New {
    found: Found,
    /// Its number at the gate.
    line: u64,
    /// Allow was pressed here.
    has_said_yes: bool,
    /// `None`: it is over, and `problem` says why.
    one: Option<One>,
    problem: Option<Trouble>,
    /// Where the line goes that is there now.
    at: Option<SocketAddr>,
    /// Where it was tried already, and something else answered or nobody said who it is.
    passed_over: Vec<SocketAddr>,
    /// What was wrong there.
    missed: Option<Trouble>,
}

enum Which {
    New,
    Known(String),
}

pub(crate) struct Others {
    identity: Arc<Identity>,
    name: String,
    /// Numbers for lines: the host's come from the same place.
    next: Arc<AtomicU64>,
    pub(super) places: Vec<Place>,
    pub(super) known: HashMap<String, One>,
    pub(super) pages: Pages,
    pub(super) terminals: Terminals,
    pub(super) works: Works,
    new: Option<New>,
    is_wanted: bool,
    /// When the lines are let go.
    idle_at: Option<Instant>,
    /// What this machine says of itself.
    about: About,
    /// The time, in seconds since 1970, when something last came or was done.
    unix: i64,
    /// The same on the other clock. `None`: nothing did.
    pub(super) steady: Option<Instant>,
    pub(super) out: Vec<Do>,
}

impl Others {
    pub fn new(
        identity: Arc<Identity>,
        name: &str,
        kind: &str,
        next: Arc<AtomicU64>,
        places: Vec<Place>,
    ) -> Self {
        Self {
            identity,
            name: name.to_owned(),
            next,
            places,
            known: HashMap::new(),
            pages: Pages::default(),
            terminals: Terminals::default(),
            works: Works::default(),
            new: None,
            is_wanted: false,
            idle_at: None,
            about: About {
                kind: kind.to_owned(),
                route: None,
            },
            unix: 0,
            steady: None,
            out: Vec::new(),
        }
    }

    pub fn take_out(&mut self) -> Vec<Do> {
        std::mem::take(&mut self.out)
    }

    pub fn places(&self) -> &[Place] {
        &self.places
    }

    /// Those that needn't be connected again: whatever is wrong, it is tried again by itself.
    pub fn fine(&self) -> impl Iterator<Item = &Place> {
        self.places.iter().filter(|place| {
            let one = self.known.get(&place.id);
            one.is_none_or(|one| !one.link.needs_person())
        })
    }

    /// Each of the known ones.
    fn each(&mut self, act: impl Fn(&mut Link)) {
        for id in self.known.keys().cloned().collect::<Vec<_>>() {
            self.one(&id, &act);
        }
    }

    pub(super) fn one(&mut self, id: &str, act: impl FnOnce(&mut Link)) {
        if let Some(one) = self.known.get_mut(id) {
            act(&mut one.link);
            self.act_on_known(id);
        }
    }

    pub fn has(&self, conn: u64) -> bool {
        self.which(conn).is_some()
    }

    fn which(&self, conn: u64) -> Option<Which> {
        let is_it = |one: &One| one.conn == Some(conn);
        if self
            .new
            .iter()
            .filter_map(|new| new.one.as_ref())
            .any(is_it)
        {
            return Some(Which::New);
        }
        let mut known = self.known.iter();
        let (id, _) = known.find(|(_, one)| is_it(one))?;
        Some(Which::Known(id.clone()))
    }

    // Lines

    /// `binding` and `at`: `None` over SSH.
    pub fn opened(
        &mut self,
        conn: u64,
        binding: Option<String>,
        at: Option<SocketAddr>,
        gate: &mut Gate,
        now: Now,
    ) {
        if let (Some(Which::New), Some(new)) = (self.which(conn), &mut self.new) {
            new.at = at;
        }
        self.with(conn, gate, now, |link| link.opened(binding, now.steady));
    }

    pub fn heard(&mut self, conn: u64, line: &[u8], gate: &mut Gate, now: Now) {
        self.with(conn, gate, now, |link| link.heard(line, now.steady));
    }

    pub fn closed(&mut self, conn: u64, gate: &mut Gate, now: Now) {
        self.with(conn, gate, now, |link| link.ended(now.steady));
    }

    fn with(&mut self, conn: u64, gate: &mut Gate, now: Now, act: impl FnOnce(&mut Link)) {
        (self.unix, self.steady) = (now.unix, Some(now.steady));
        match self.which(conn) {
            Some(Which::New) => {
                if let Some(one) = self.new.as_mut().and_then(|new| new.one.as_mut()) {
                    act(&mut one.link);
                }
                self.act_on_new(gate, now);
            }
            Some(Which::Known(id)) => self.one(&id, act),
            None => {}
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        let new = self.new.iter().filter_map(|new| new.one.as_ref());
        let links = self.known.values().chain(new);
        links
            .filter_map(|one| one.link.deadline())
            .chain(self.idle_at)
            .chain(self.terminals_deadline())
            .min()
    }

    pub fn tick(&mut self, gate: &mut Gate, now: Now) {
        (self.unix, self.steady) = (now.unix, Some(now.steady));
        self.each(|link| link.tick(now.steady));
        self.tick_terminals(now.steady);
        if let Some(one) = self.new.as_mut().and_then(|new| new.one.as_mut()) {
            one.link.tick(now.steady);
            self.act_on_new(gate, now);
        }
        if self.idle_at.take_if(|at| *at <= now.steady).is_some() {
            self.let_go();
        }
    }

    // The machines that are known

    /// Somebody looks at them: only then there are lines to them.
    pub fn set_wanted(&mut self, is_wanted: bool, gate: &Gate, now: Now) {
        if std::mem::replace(&mut self.is_wanted, is_wanted) == is_wanted {
            return;
        }
        if is_wanted {
            self.idle_at = None;
            self.follow(gate, now);
            self.each(|link| link.connect(now.steady));
        } else if !self.known.is_empty() {
            self.idle_at = Some(now.steady + IDLE_TIME);
        }
    }

    /// The gate's devices may be others now.
    pub fn follow(&mut self, gate: &Gate, now: Now) {
        (self.unix, self.steady) = (now.unix, Some(now.steady));
        // One that the person allowed, and which comes in directly itself. A phone has nothing to open.
        let is_open = |id: &str| {
            let mut devices = gate.devices().iter();
            devices.any(|device| device.id == id && device.is_direct) && gate.is_vouched(id)
        };
        let before = self.places.len();
        self.places.retain(|place| is_open(&place.id));
        if self.places.len() != before {
            self.out.push(Do::Save);
        }
        let gone = self.known.keys().filter(|id| !is_open(id));
        for id in gone.cloned().collect::<Vec<_>>() {
            self.close(&id);
        }
        // The other one's question goes on instead, or the person removed that machine.
        if gate.pairing() == &Pairing::Idle
            && self.new.as_ref().is_some_and(|new| new.one.is_some())
        {
            self.leave_new(None);
        }
        if !self.is_wanted {
            return;
        }
        for place in self.places.clone() {
            if !self.known.contains_key(&place.id) {
                let link = Link::new(self.identity.clone(), &self.name, place.id.clone());
                self.known.insert(place.id.clone(), One::new(link));
                self.show_again(&place.id, now);
                self.one(&place.id, |link| link.connect(now.steady));
            }
        }
    }

    /// Nothing of Aere's answers there.
    pub fn refused(&mut self, conn: u64, gate: &mut Gate, now: Now) {
        self.with(conn, gate, now, |link| link.is_closed(now.steady));
    }

    /// It is on the network now, says somebody there.
    pub fn is_seen(&mut self, sign: &str, now: Now) {
        let known = self.known.keys().find(|id| sign_of(id) == sign);
        if let Some(id) = known.cloned() {
            self.one(&id, |link| link.hint(now.steady));
        }
    }

    /// Somebody wants to go there.
    pub fn tries(&mut self, id: &str, now: Now) {
        self.one(id, |link| link.hint(now.steady));
    }

    /// It is in here, and says that this machine may open it, and where it is: whatever kept this one from it may be over.
    pub fn is_mutual(&mut self, id: &str, about: About, gate: &Gate, now: Now) {
        self.is_at(id, about);
        self.follow(gate, now);
        self.one(id, |link| link.hint(now.steady));
    }

    pub fn network_changed(&mut self, now: Now) {
        self.each(|link| link.network_changed(now.steady));
    }

    /// This machine is reached there now.
    pub fn moved(&mut self, route: Option<Route>) {
        if self.about.route != route {
            self.about.route = route;
            let about = self.about.clone();
            self.each(|link| {
                link.say(&Request::Mutual {
                    about: about.clone(),
                })
            });
        }
    }

    /// That machine says where it is. Only one that this one opens is asked for that.
    fn is_at(&mut self, id: &str, about: About) {
        let old = self.places.iter().find(|place| place.id == id);
        let mut route = about.route.as_ref().and_then(clean_route);
        let old_route = old.and_then(|place| place.route.clone());
        if let (Some(new), Some(old)) = (&mut route, &old_route) {
            keep_tailscale(new, old);
        }
        let new = Place {
            id: id.to_owned(),
            kind: clean_kind(about.kind),
            route: route.or(old_route),
            name: old.and_then(|place| place.name.clone()),
            projects: old.map(|place| place.projects.clone()).unwrap_or_default(),
        };
        if old != Some(&new) {
            self.places.retain(|place| place.id != id);
            self.places.push(new);
            self.out.push(Do::Save);
        }
    }

    /// The person takes it out of the list. It is told, if it is there.
    pub fn remove(&mut self, id: &str) {
        if let Some(one) = self.known.get_mut(id) {
            one.link.say(&Request::ForgetMe {});
            self.close(id);
        }
    }

    fn close(&mut self, id: &str) {
        self.one(id, Link::close);
        self.known.remove(id);
    }

    /// What they said of themselves stays.
    fn let_go(&mut self) {
        self.each(Link::close);
    }

    fn act_on_known(&mut self, id: &str) {
        let Some(mut one) = self.known.remove(id) else {
            return;
        };
        let (mut is_new, mut has_changed, mut is_listed) = (false, false, false);
        let mut streams = Vec::new();
        for act in one.link.take_out() {
            match act {
                Act::Dial => {
                    let place = self.places.iter().find(|place| place.id == id);
                    let there = There {
                        routes: place
                            .and_then(|place| place.route.clone())
                            .into_iter()
                            .collect(),
                        sign: sign_of(id),
                        host: Some(id.to_owned()),
                        is_to_connect: false,
                        // Whoever answers there proves at once that it is this one.
                        passed_over: Vec::new(),
                    };
                    self.dial(&mut one, there);
                }
                Act::IsAt(about) => self.is_at(id, about),
                Act::Changed => {
                    self.keep(id, &one.link);
                    self.out.push(Do::Changed);
                    has_changed = true;
                }
                Act::Stream(stream, heard) => streams.push((stream, heard)),
                Act::Terminals => is_listed = true,
                Act::Reached(_) | Act::IsThere(_) => {}
                act @ (Act::Chat(_) | Act::Done { .. } | Act::Folders { .. }) => {
                    self.pages.hear(id, act);
                }
                Act::IsOn { .. } => {
                    self.pass_on(&mut one, act);
                    // It may not know where this one is today.
                    let about = self.about.clone();
                    one.link.say(&Request::Mutual { about });
                    is_new = true;
                }
                act => self.pass_on(&mut one, act),
            }
        }
        let was_on = std::mem::replace(&mut one.was_on, one.link.is_on());
        if was_on && !one.was_on {
            one.on_until = Some(self.unix);
        }
        self.known.insert(id.to_owned(), one);
        if is_new {
            self.act_on_known(id);
        }
        for (stream, heard) in streams {
            if self.is_work(id, stream) {
                self.heard_work(id, stream, heard);
            } else {
                self.heard_stream(id, stream, heard);
            }
        }
        if is_listed {
            self.terminals_are_listed(id);
        }
        if has_changed {
            self.look_at_terminals(id);
        }
    }

    /// Its projects are shown at once when Aere opens the next time.
    fn keep(&mut self, id: &str, link: &Link) {
        let place = self.places.iter_mut().find(|place| place.id == id);
        if let (Some(place), Some(said)) = (place, link.said()) {
            let known = said.known();
            if place.projects != known {
                place.projects = known;
                self.out.push(Do::Save);
            }
        }
    }

    fn dial(&mut self, one: &mut One, there: There) {
        let conn = self.next.fetch_add(1, Ordering::Relaxed);
        one.conn = Some(conn);
        self.out.push(Do::Dial { conn, there });
    }

    fn pass_on(&mut self, one: &mut One, act: Act) {
        let Some(conn) = one.conn else {
            return;
        };
        match act {
            Act::Send(line) => self.out.push(Do::Send { conn, line }),
            Act::IsOn { host: peer, .. } => self.out.push(Do::Welcome { conn, peer }),
            Act::HangUp => {
                one.conn = None;
                self.out.push(Do::End { conn });
            }
            _ => {}
        }
    }

    // Connecting one

    /// The person pressed Connect.
    pub fn connect(&mut self, found: Found, gate: &mut Gate, now: Now) {
        let (line, before) = gate.connect(Some(found.sign.clone()), now);
        self.next(before, gate, now);
        self.new = Some(New {
            found,
            line,
            has_said_yes: false,
            one: None,
            problem: None,
            at: None,
            passed_over: Vec::new(),
            missed: None,
        });
        self.begin(gate, now);
    }

    fn begin(&mut self, gate: &mut Gate, now: Now) {
        if let Some(new) = &mut self.new {
            let sign = Some(new.found.sign.clone());
            let mut link = Link::connecting(self.identity.clone(), &self.name, sign);
            link.connect(now.steady);
            new.one = Some(One::new(link));
        }
        self.act_on_new(gate, now);
    }

    /// Allow or Don't Allow here. `code`: the digits they saw.
    pub fn answer(&mut self, allow: bool, code: &str, gate: &mut Gate, now: Now) {
        let next = if allow {
            gate.say_yes(code, now)
        } else {
            gate.cancel()
        };
        if let Some(new) = &mut self.new {
            new.has_said_yes = has_said_yes(gate);
        }
        self.next(next, gate, now);
        if !allow {
            // The words about it were read.
            self.new = None;
        }
    }

    /// Nobody could say yes any more.
    pub fn page_closed(&mut self, gate: &mut Gate, now: Now) {
        if !has_said_yes(gate) {
            self.answer(false, "", gate, now);
        }
    }

    pub fn quit(&mut self, gate: &mut Gate, now: Now) {
        self.answer(false, "", gate, now);
        self.is_wanted = false;
        self.let_go();
    }

    fn act_on_new(&mut self, gate: &mut Gate, now: Now) {
        loop {
            let Some(new) = &mut self.new else {
                return;
            };
            let line = new.line;
            let Some(mut one) = new.one.take() else {
                return;
            };
            let there = There {
                routes: vec![new.found.route.clone()],
                sign: new.found.sign.clone(),
                host: None,
                is_to_connect: true,
                passed_over: new.passed_over.clone(),
            };
            let acts = one.link.take_out();
            if acts.is_empty() {
                new.one = Some(one);
                return;
            }
            // It is busy with this one: both pressed Connect.
            let is_busy = &State::Trouble(Trouble::Refused(Refusal::TryLater));
            let is_busy_with_this = one.link.state() == is_busy && gate.is_asked_by_it();
            if let State::Trouble(
                why @ (Trouble::OtherMachine | Trouble::Unreachable | Trouble::Refused(_)),
            ) = one.link.state()
                && !is_busy_with_this
                && !one.link.is_it()
                && gate.pairing() == &Pairing::Reaching
                && new.passed_over.len() < MAX_PASSED_OVER
                && let Some(at) = new.at.take()
            {
                // Anybody on the network can say that it is that machine. The right one may be at another address, and nobody proves
                // whose refusal it is.
                new.passed_over.push(at);
                if new
                    .missed
                    .as_ref()
                    .is_none_or(|old| weight(old) <= weight(why))
                {
                    new.missed = Some(why.clone());
                }
                for act in acts {
                    self.pass_on(&mut one, act);
                }
                return self.begin(gate, now);
            }
            let mut nexts = Vec::new();
            for act in acts {
                match act {
                    Act::Dial => self.dial(&mut one, there.clone()),
                    Act::Reached(step) => {
                        if let (DeviceStep::Send(_), Some(new)) = (&step, &self.new)
                            && let Some(there) = new.at
                        {
                            let sign = new.found.sign.clone();
                            self.out.push(Do::IsAt { sign, there });
                        }
                        nexts.push(gate.reached(line, &step, now));
                    }
                    Act::IsThere(is) => nexts.push(gate.is_there(line, is, now)),
                    Act::IsAt(about) => {
                        if let (Some(new), Some(route)) = (&mut self.new, about.route) {
                            new.found.kind = clean_kind(about.kind);
                            if let Some(route) = clean_route(&route) {
                                new.found.route = route;
                            }
                        }
                    }
                    Act::Changed => self.out.push(Do::Changed),
                    act => self.pass_on(&mut one, act),
                }
            }
            // The line broke, and the gate wasn't told by a step.
            let is_lost = match one.link.state() {
                State::Trouble(
                    why @ (Trouble::Unreachable | Trouble::Lost | Trouble::Ended(_)),
                ) => Some(why.clone()),
                _ => None,
            };
            if let Some(new) = &mut self.new {
                new.one = Some(one);
            }
            for next in nexts {
                self.next(next, gate, now);
            }
            if let Some(why) = is_lost
                && self.new.as_ref().is_some_and(|new| new.line == line)
            {
                gate.lost(line);
                // Where there was nobody left to try, it is what was wrong before.
                let why = self.missed().unwrap_or(why);
                self.end_new(Some(why));
            }
        }
    }

    /// What the gate wants done with the machine that is being connected.
    pub fn next(&mut self, next: Next, gate: &mut Gate, now: Now) {
        match next {
            Next::Nothing => {}
            Next::AskAgain { line } => {
                self.say_to_new(&Request::AskAgain {});
                self.end_new(None);
                if let Some(new) = &mut self.new {
                    new.line = line;
                    // It is there after all.
                    (new.at, new.missed) = (None, None);
                    new.passed_over.clear();
                }
                self.begin(gate, now);
            }
            Next::CheckItIsThere => {
                if let Some(one) = self.new.as_mut().and_then(|new| new.one.as_mut()) {
                    one.link.check(now.steady);
                }
                self.act_on_new(gate, now);
            }
            Next::Done { host, asked } => self.is_connected(host, asked, now),
            Next::ForgetMe(why) => {
                self.say_to_new(&Request::ForgetMe {});
                self.leave_new(why);
            }
            Next::Leave(why) => self.leave_new(why),
            Next::Lost => self.end_new(Some(Trouble::Lost)),
        }
    }

    /// What was wrong where the machine was looked for. `None`: it was found.
    fn missed(&self) -> Option<Trouble> {
        let new = self.new.as_ref()?;
        let is_it = new.one.as_ref().is_some_and(|one| one.link.is_it());
        new.missed.clone().filter(|_| !is_it)
    }

    /// Without a reason there is nothing to tell: the person did it, or the other machine's question goes on.
    fn leave_new(&mut self, why: Option<Refusal>) {
        let is_told = why.is_some();
        let has_said_yes = self.new.as_ref().is_some_and(|new| new.has_said_yes);
        let one = self.new.as_ref().and_then(|new| new.one.as_ref());
        let is_in = one.is_some_and(|one| one.link.is_on());
        let is_it = one.is_some_and(|one| one.link.is_it());
        let missed = self.missed();
        self.end_new(why.map(|why| {
            match why {
                // Nobody was asked.
                Refusal::Unanswered if !is_it => missed.unwrap_or(Trouble::Unreachable),
                Refusal::WrongProof if !is_it => missed.unwrap_or(Trouble::Refused(why)),
                // Each of its addresses counted as a try.
                Refusal::TryLater if !is_it => missed
                    .filter(is_about_version)
                    .unwrap_or(Trouble::Refused(why)),
                Refusal::Unanswered if is_in && has_said_yes => Trouble::Lost,
                Refusal::Unanswered if is_in => Trouble::NobodyHere,
                why => Trouble::Refused(why),
            }
        }));
        if !is_told {
            self.new = None;
        }
    }

    fn say_to_new(&mut self, request: &Request) {
        if let Some(one) = self.new.as_mut().and_then(|new| new.one.as_mut()) {
            one.link.say(request);
        }
    }

    fn end_new(&mut self, why: Option<Trouble>) {
        let Some(new) = &mut self.new else {
            return;
        };
        let one = new.one.take();
        new.problem = why.or(new.problem.take());
        if let Some(mut one) = one {
            one.link.close();
            for act in one.link.take_out() {
                self.pass_on(&mut one, act);
            }
        }
    }

    fn is_connected(&mut self, host: String, asked: Option<u64>, now: Now) {
        let Some(mut new) = self.new.take() else {
            return;
        };
        let Some(mut one) = new.one.take() else {
            return;
        };
        one.link.is_kept();
        let about = self.about.clone();
        one.link.say(&Request::Mutual { about });
        // One that was here before: this line is the newer one.
        self.close(&host);
        let old = self.places.iter().position(|place| place.id == host);
        let old = old.map(|at| self.places.remove(at));
        let (name, projects) = old.map_or((None, Vec::new()), |old| (old.name, old.projects));
        self.places.push(Place {
            id: host.clone(),
            kind: new.found.kind,
            route: Some(new.found.route),
            name,
            projects,
        });
        (self.unix, self.steady) = (now.unix, Some(now.steady));
        self.known.insert(host.clone(), one);
        self.show_again(&host, now);
        // Before that machine hears that it may come in.
        self.out.push(Do::Save);
        self.act_on_known(&host);
        if let Some(guest) = asked {
            self.out.push(Do::Refuse { guest });
        }
        if !self.is_wanted {
            self.idle_at = Some(now.steady + IDLE_TIME);
        }
    }

    // What the person sees

    pub fn machine(&self, id: &str) -> Option<DoorMachine> {
        let place = self.places.iter().find(|place| place.id == id)?;
        let link = self.known.get(id).map(|one| &one.link);
        let (state, problem) = match link.map(Link::state) {
            None | Some(State::Off) => (DoorMachineState::Off, None),
            Some(State::Reaching | State::Waits { .. }) => (DoorMachineState::Reaching, None),
            Some(State::On) => (DoorMachineState::On, None),
            Some(State::Trouble(why)) => (DoorMachineState::Away, Some(why.text().to_owned())),
        };
        let projects = match link.and_then(Link::said) {
            Some(said) => said.projects.iter().map(|one| one.name.clone()).collect(),
            None => place.projects.iter().map(|one| one.name.clone()).collect(),
        };
        Some(DoorMachine {
            kind: place.kind.clone(),
            state,
            problem,
            projects,
        })
    }

    pub fn connecting(&self, gate: &Gate) -> Option<DoorConnecting> {
        let new = self.new.as_ref()?;
        let (code, has_said_yes) = match gate.pairing() {
            Pairing::Asks { code, said_yes } => (Some(code.clone()), *said_yes),
            Pairing::Finishing => (None, true),
            Pairing::Idle | Pairing::Reaching => (None, false),
        };
        Some(DoorConnecting {
            name: new.found.name.clone(),
            kind: new.found.kind.clone(),
            code,
            has_said_yes,
            problem: new.problem.as_ref().map(|why| why.text().to_owned()),
        })
    }

    /// Whose marks are looked for on the network.
    pub fn looked_for(&self) -> impl Iterator<Item = String> {
        let away = self
            .known
            .iter()
            .filter(|(_, one)| !matches!(one.link.state(), State::Off | State::On));
        away.map(|(id, _)| sign_of(id))
    }
}

/// How much it says about the machine that was looked for. Any refusal is more than that something else is there.
fn weight(why: &Trouble) -> u8 {
    match why {
        _ if is_about_version(why) => 2,
        Trouble::Refused(why) if *why != Refusal::WrongProof => 1,
        _ => 0,
    }
}

fn is_about_version(why: &Trouble) -> bool {
    matches!(
        why,
        Trouble::Refused(Refusal::HostIsOlder | Refusal::DeviceIsOlder)
    )
}

/// Allow was pressed here, and it goes on.
fn has_said_yes(gate: &Gate) -> bool {
    matches!(
        gate.pairing(),
        Pairing::Asks { said_yes: true, .. } | Pairing::Finishing
    )
}

/// It has Tailscale off now, but may have it on again when it is needed.
fn keep_tailscale(new: &mut Route, old: &Route) {
    if new.addresses.iter().any(|one| is_tailscale_text(one)) {
        return;
    }
    let kept = old.addresses.iter().filter(|one| is_tailscale_text(one));
    let kept: Vec<_> = kept.take(aere_wire::MAX_ADDRESSES / 2).cloned().collect();
    new.addresses
        .truncate(aere_wire::MAX_ADDRESSES - kept.len());
    new.addresses.extend(kept);
}
