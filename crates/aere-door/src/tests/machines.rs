//! Two machines that are connected with each other. Both are ours, without a socket or a clock.

mod terminals;
mod works;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use aere_secure::{Gate, Identity, Pairing, Way, sign_of};
use aere_wire::{About, Greeting, Id, Refusal, Route};
use futures::future::BoxFuture;
use loft_protocol::{DoorConnecting, DoorMachineState, MachineAct, MachineState, Request};
use tokio::sync::Notify;

use super::fake::project;
use super::room::Room;
use crate::host::Out;
use crate::reach::{Came, Do, Found, Others, Trouble, WorkMoved};
use crate::ssh::{Address, No};

struct Machine {
    room: Room,
    others: Others,
    /// What waits for a program here.
    moves: Vec<BoxFuture<'static, WorkMoved>>,
}

/// The machines `0` and `1`. The one with the lower key is the first.
struct Two {
    all: [Machine; 2],
    /// From the number of a line where it was made to the one where it came in.
    lines: HashMap<(usize, u64), u64>,
    made: usize,
    /// Whether a new line gets there.
    is_near: bool,
    /// Who else says that it is that machine, and is tried before it.
    liars: Vec<Lie>,
    /// Where one proved to be that machine.
    proved: Vec<SocketAddr>,
}

#[derive(Clone, Copy, Debug)]
enum Lie {
    HasAnotherKey,
    Refuses(Refusal),
    SaysNothing,
    HangsUp,
}

fn others(identity: &Arc<Identity>, name: &str) -> Others {
    // Not the numbers of the room.
    let next = Arc::new(AtomicU64::new(1_000));
    Others::new(identity.clone(), name, "linux", next, Vec::new())
}

/// Where the `n`th is tried.
fn address(n: usize) -> SocketAddr {
    SocketAddr::from(([198, 51, 100, n as u8], 47_370))
}

fn route(address: &str) -> Route {
    Route {
        addresses: vec![address.to_owned()],
        port: 47_370,
    }
}

impl Two {
    async fn new() -> Self {
        let mut rooms = [Room::new(), Room::new()];
        rooms.sort_by(|a, b| a.identity.id().cmp(b.identity.id()));
        let mut at = 0;
        let all = rooms.map(|mut room| {
            at += 1;
            let path = room.home.join("code/app");
            let project = project("p2", &format!("App {at}"), &path.to_string_lossy());
            room.engine.state().projects.push(project);
            room.host.gate.set_looking(true);
            let others = others(&room.identity, "Workshop");
            Machine {
                room,
                others,
                moves: Vec::new(),
            }
        });
        let mut two = Self {
            all,
            lines: HashMap::new(),
            made: 0,
            is_near: true,
            liars: Vec::new(),
            proved: Vec::new(),
        };
        for at in 0..2 {
            two.move_to(at, &route(&format!("192.0.2.{at}")));
            two.look(at, true);
        }
        two.settle().await;
        two
    }

    fn id(&self, at: usize) -> String {
        self.all[at].room.identity.id().to_owned()
    }

    async fn settle(&mut self) {
        for _ in 0..1_000 {
            let mut is_quiet = true;
            for at in 0..2 {
                is_quiet &= !self.go_on(at).await;
            }
            is_quiet &= !self.pass_on();
            if is_quiet {
                return;
            }
        }
        panic!("it never ends");
    }

    fn problem(&self, at: usize) -> Option<String> {
        self.connecting(at)?.problem
    }

    fn move_to(&mut self, at: usize, route: &Route) {
        let one = &mut self.all[at];
        one.others.moved(Some(route.clone()));
        one.room.host.moved(Some(route.clone()), one.room.now);
    }

    /// Aere ends there.
    fn quit(&mut self, at: usize) {
        let one = &mut self.all[at];
        one.room.host.quit(one.room.now);
        one.others.quit(&mut one.room.host.gate, one.room.now);
    }

    fn look(&mut self, at: usize, is_wanted: bool) {
        let one = &mut self.all[at];
        let (gate, now) = (&one.room.host.gate, one.room.now);
        one.others.set_wanted(is_wanted, gate, now);
    }

    /// One machine does what there is to do. Whether there was something.
    async fn go_on(&mut self, at: usize) -> bool {
        let one = &mut self.all[at];
        one.room.settle().await;
        let (gate, now) = (&mut one.room.host.gate, one.room.now);
        let left = std::mem::take(&mut one.room.for_others);
        let mut is_busy = !left.is_empty();
        for out in left {
            match out {
                Out::Next(next) => one.others.next(next, gate, now),
                Out::Mutual { device, about } => one.others.is_mutual(&device, about, gate, now),
                _ => unreachable!("the room does the rest"),
            }
        }
        one.others.follow(gate, now);
        one.moves.extend(one.others.take_jobs());
        for mut job in std::mem::take(&mut one.moves) {
            match super::room::now(&mut job).await {
                Some(moved) => {
                    is_busy = true;
                    one.others.work_moved(moved);
                }
                None => one.moves.push(job),
            }
        }
        for act in one.others.take_out() {
            is_busy = true;
            self.act(at, act).await;
        }
        is_busy
    }

    async fn act(&mut self, at: usize, act: Do) {
        let there = 1 - at;
        match act {
            Do::Dial { conn, there: goal } => {
                let now = self.all[at].room.now;
                let tried = goal.passed_over.len();
                let before: Vec<_> = (0..tried).map(address).collect();
                assert_eq!(goal.passed_over, before);
                if let Some(lie) = self.liars.get(tried).copied() {
                    self.lie(at, conn, address(tried), lie).await;
                } else if goal.ssh.is_some() {
                    let theirs = self.all[there].room.open(Way::Ssh);
                    self.lines.insert((at, conn), theirs);
                    let one = &mut self.all[at];
                    let gate = &mut one.room.host.gate;
                    one.others.opened(conn, None, None, gate, now);
                } else if tried > self.liars.len() {
                    let one = &mut self.all[at];
                    one.others.closed(conn, &mut one.room.host.gate, now);
                } else if self.is_near && goal.sign == sign_of(&self.id(there)) {
                    self.made += 1;
                    let binding = format!("line {}", self.made);
                    let way = Way::Direct {
                        binding: binding.clone(),
                        is_to_connect: goal.is_to_connect,
                        own_machine: None,
                    };
                    let theirs = self.all[there].room.open(way);
                    self.lines.insert((at, conn), theirs);
                    let one = &mut self.all[at];
                    let gate = &mut one.room.host.gate;
                    let to = Some(address(tried));
                    one.others.opened(conn, Some(binding), to, gate, now);
                } else {
                    let one = &mut self.all[at];
                    one.others.closed(conn, &mut one.room.host.gate, now);
                }
            }
            Do::Send { conn, line } => {
                if let Some(theirs) = self.lines.get(&(at, conn)) {
                    self.all[there].room.line(*theirs, &line).await;
                }
            }
            Do::End { conn } => {
                if let Some(theirs) = self.lines.remove(&(at, conn)) {
                    // What they said last isn't read any more.
                    let room = &mut self.all[there].room;
                    room.host.closed(theirs, room.now);
                    room.lines(theirs);
                }
            }
            Do::LetInAnew { device } => {
                let room = &mut self.all[at].room;
                room.host.is_let_in_anew(&device, room.now);
            }
            Do::Refuse { guest } => {
                let room = &mut self.all[at].room;
                let why = aere_wire::Refusal::TryLater;
                room.host.refuse(guest, why, room.now);
            }
            Do::Welcome { peer, .. } => assert_eq!(peer, self.id(there)),
            Do::IsAt { sign, there: at } => {
                assert_eq!(sign, sign_of(&self.id(there)));
                self.proved.push(at);
            }
            Do::Save | Do::Changed | Do::SitePort { .. } => {}
        }
    }

    async fn lie(&mut self, at: usize, conn: u64, address: SocketAddr, lie: Lie) {
        let one = &mut self.all[at];
        let (gate, now) = (&mut one.room.host.gate, one.room.now);
        let binding = "a liar's line".to_owned();
        one.others
            .opened(conn, Some(binding.clone()), Some(address), gate, now);
        let out = one.others.take_out();
        let hello = out.iter().find_map(|act| match act {
            Do::Send { conn: to, line } if *to == conn => Some(line),
            _ => None,
        });
        let hello = hello.expect("it greets");
        match lie {
            Lie::HasAnotherKey => {
                let mut other = Room::new();
                other.host.gate.set_looking(true);
                let theirs = other.open(Way::Direct {
                    binding,
                    is_to_connect: true,
                    own_machine: None,
                });
                other.line(theirs, hello).await;
                for line in other.lines(theirs) {
                    one.others.heard(conn, &line, gate, now);
                }
            }
            Lie::Refuses(why) => {
                let line = aere_wire::line(&Greeting::Refused { why });
                one.others.heard(conn, &line, gate, now);
            }
            Lie::SaysNothing => {}
            Lie::HangsUp => one.others.closed(conn, gate, now),
        }
    }

    /// What was said on the lines arrives where they were made.
    fn pass_on(&mut self) -> bool {
        let mut is_busy = false;
        for ((at, conn), theirs) in self.lines.clone() {
            let room = &mut self.all[1 - at].room;
            let (lines, is_over) = (room.lines(theirs), room.ended.contains(&theirs));
            let one = &mut self.all[at];
            let (gate, now) = (&mut one.room.host.gate, one.room.now);
            is_busy |= is_over || !lines.is_empty();
            for line in lines {
                one.others.heard(conn, &line, gate, now);
            }
            if is_over {
                self.lines.remove(&(at, conn));
                one.others.closed(conn, gate, now);
            }
        }
        is_busy
    }

    async fn wait(&mut self, seconds: u64) {
        for one in &mut self.all {
            one.room.wait(Duration::from_secs(seconds)).await;
            let gate = &mut one.room.host.gate;
            one.others.tick(gate, one.room.now);
        }
        self.settle().await;
        for one in &mut self.all {
            one.room.wait(Duration::from_millis(400)).await;
        }
        self.settle().await;
    }

    fn press_connect(&mut self, at: usize) {
        let found = Found {
            name: "Workshop".into(),
            kind: "linux".into(),
            sign: sign_of(&self.id(1 - at)),
            route: route(&format!("192.0.2.{}", 1 - at)),
        };
        let one = &mut self.all[at];
        one.others
            .connect(found, &mut one.room.host.gate, one.room.now);
    }

    /// The person gave the SSH address of the other one.
    async fn add_over_ssh(&mut self, at: usize) {
        let address = Address::read("me@workshop.local:2222").expect("an address");
        let one = &mut self.all[at];
        one.others
            .connect_ssh(address, &mut one.room.host.gate, one.room.now);
        self.settle().await;
    }

    async fn answer_here(&mut self, at: usize, allow: bool) {
        let code = self.connecting(at).and_then(|one| one.code);
        let one = &mut self.all[at];
        let gate = &mut one.room.host.gate;
        one.others
            .answer(allow, &code.unwrap_or_default(), gate, one.room.now);
        self.settle().await;
    }

    async fn answer_there(&mut self, at: usize, allow: bool) {
        let room = &mut self.all[at].room;
        let asking = room.host.gate.asking().expect("a question").code.clone();
        assert!(room.host.answer(allow, &asking, room.now));
        self.settle().await;
    }

    fn connecting(&self, at: usize) -> Option<DoorConnecting> {
        let one = &self.all[at];
        one.others.connecting(&one.room.host.gate)
    }

    fn is_asked(&self, at: usize) -> bool {
        self.all[at].room.host.gate.asking().is_some()
    }

    fn state(&self, at: usize) -> Option<DoorMachineState> {
        let machine = self.all[at].others.machine(&self.id(1 - at));
        machine.map(|machine| machine.state)
    }

    /// Neither knows anything of the other one, and nothing goes on.
    fn is_as_before(&self) {
        for one in &self.all {
            let gate = &one.room.host.gate;
            assert!(gate.devices().is_empty() && gate.asking().is_none());
            assert_eq!((gate.pairing(), gate.unconfirmed()), (&Pairing::Idle, None));
            assert!(one.others.places().is_empty());
        }
        assert!(self.lines.is_empty(), "{:?}", self.lines);
    }

    /// Each opens the other one.
    fn are_connected(&self) {
        for at in 0..2 {
            let one = &self.all[at];
            let gate = &one.room.host.gate;
            assert!(gate.is_sharing() && gate.asking().is_none());
            assert_eq!((gate.pairing(), gate.unconfirmed()), (&Pairing::Idle, None));
            assert_eq!(gate.devices().len(), 1);
            let machine = one.others.machine(&self.id(1 - at)).expect("it is known");
            assert_eq!(machine.state, DoorMachineState::On, "{:?}", machine.problem);
            assert_eq!(
                machine.projects,
                ["App".to_owned(), format!("App {}", 2 - at)]
            );
            assert_eq!(machine.kind, "linux");
            let place = &one.others.places()[0];
            assert_eq!(place.route, Some(route(&format!("192.0.2.{}", 1 - at))));
            assert_eq!(self.connecting(at), None);
        }
        assert_eq!(self.lines.len(), 2);
    }

    async fn connected() -> Self {
        let mut two = Self::new().await;
        two.press_connect(0);
        two.settle().await;
        two.answer_there(1, true).await;
        two.answer_here(0, true).await;
        two.wait(1).await;
        two.are_connected();
        two
    }

    /// Without a word, as when a network goes.
    fn break_lines(&mut self) {
        for ((at, conn), theirs) in std::mem::take(&mut self.lines) {
            let room = &mut self.all[1 - at].room;
            room.host.closed(theirs, room.now);
            let one = &mut self.all[at];
            one.others
                .closed(conn, &mut one.room.host.gate, one.room.now);
        }
    }
}

#[tokio::test]
async fn both_people_say_yes_and_each_opens_the_other() {
    for is_other_first in [true, false] {
        let mut two = Two::new().await;
        two.press_connect(0);
        two.settle().await;
        let connecting = two.connecting(0).expect("it goes on");
        let asking = two.all[1].room.host.gate.asking().expect("a question");
        assert_eq!(connecting.code.as_ref(), Some(&asking.code));
        assert!(!connecting.has_said_yes && !two.is_asked(0));
        if is_other_first {
            two.answer_there(1, true).await;
            assert!(two.connecting(0).is_some_and(|one| !one.has_said_yes));
            assert_eq!(two.state(1), None, "nothing is kept until both said yes");
            two.answer_here(0, true).await;
        } else {
            two.answer_here(0, true).await;
            assert!(two.connecting(0).is_some_and(|one| one.has_said_yes));
            assert_eq!(two.state(0), None);
            two.answer_there(1, true).await;
        }
        two.wait(1).await;
        two.are_connected();
    }
}

/// Anybody on the network can say that it is the machine that was picked, and be faster.
#[tokio::test]
async fn whoever_says_it_is_that_machine_doesnt_keep_it_away() {
    use Lie::{HangsUp, HasAnotherKey, Refuses, SaysNothing};
    for lie in [
        HasAnotherKey,
        Refuses(Refusal::WrongProof),
        Refuses(Refusal::NotLooking),
        Refuses(Refusal::SharingOff),
        Refuses(Refusal::HostIsOlder),
        Refuses(Refusal::TryLater),
        SaysNothing,
        HangsUp,
    ] {
        let mut two = Two::new().await;
        two.liars = vec![lie, HasAnotherKey];
        two.press_connect(0);
        two.settle().await;
        two.wait(10).await;
        let connecting = two.connecting(0).expect("it goes on");
        assert_eq!(connecting.problem, None, "{lie:?}");
        assert!(connecting.code.is_some() && two.is_asked(1), "{lie:?}");
        assert_eq!(two.proved, [address(2)], "{lie:?}");
        // From now on each proves which one it is.
        two.liars.clear();
        two.answer_there(1, true).await;
        two.answer_here(0, true).await;
        two.wait(1).await;
        two.are_connected();
    }
    // Nor do many of them.
    let mut two = Two::new().await;
    two.liars = vec![Refuses(Refusal::TryLater); 16];
    two.press_connect(0);
    two.settle().await;
    assert!(two.connecting(0).is_some_and(|one| one.code.is_some()));
    // It isn't there: then the person hears what was wrong.
    let texts = [
        (HasAnotherKey, "Another machine answers"),
        (Refuses(Refusal::WrongProof), "It couldn\u{2019}t prove"),
        (Refuses(Refusal::NotLooking), "It doesn\u{2019}t know"),
        (Refuses(Refusal::TryLater), "It is busy"),
        (SaysNothing, "It isn\u{2019}t reachable."),
        (HangsUp, "It isn\u{2019}t reachable."),
    ];
    for (lie, text) in texts {
        let mut two = Two::new().await;
        two.liars = vec![lie];
        two.is_near = false;
        two.press_connect(0);
        two.settle().await;
        two.wait(10).await;
        let problem = two.problem(0).expect("it is over");
        assert!(problem.starts_with(text), "{lie:?}: {problem}");
        two.is_as_before();
    }
}

/// The other person's question is up here already: there is nothing more to say than that.
#[tokio::test]
async fn one_that_is_busy_with_this_machine_is_no_problem() {
    let mut two = Two::new().await;
    two.press_connect(1);
    two.settle().await;
    assert!(two.is_asked(0));
    two.liars = vec![Lie::Refuses(Refusal::TryLater)];
    two.is_near = false;
    two.press_connect(0);
    two.settle().await;
    assert_eq!(two.connecting(0), None);
    assert!(two.is_asked(0));
}

#[tokio::test]
async fn what_the_person_hears_is_about_the_right_machine() {
    // It was found, and then the line broke.
    let mut two = Two::new().await;
    two.liars = vec![Lie::HasAnotherKey];
    two.press_connect(0);
    two.settle().await;
    assert!(two.connecting(0).is_some_and(|one| one.code.is_some()));
    two.break_lines();
    assert_eq!(two.problem(0).as_deref(), Some("The connection was lost."));

    // It never was, for as long as somebody waits.
    let mut two = Two::new().await;
    two.liars = vec![Lie::SaysNothing; 20];
    two.press_connect(0);
    two.settle().await;
    for _ in 0..6 {
        assert_eq!(two.problem(0), None);
        two.wait(10).await;
    }
    let problem = two.problem(0).expect("it is over");
    assert!(
        problem.starts_with("It isn\u{2019}t reachable."),
        "{problem}"
    );
    two.is_as_before();

    // What it refused for says more than what else is at its addresses, and asking there may have been too much.
    let older = Lie::Refuses(Refusal::HostIsOlder);
    for last in [Lie::HasAnotherKey, Lie::Refuses(Refusal::TryLater)] {
        let mut two = Two::new().await;
        two.liars = vec![older, last];
        two.is_near = false;
        two.press_connect(0);
        two.settle().await;
        let problem = two.problem(0).expect("it is over");
        assert!(problem.starts_with("Aere there is too old"), "{problem}");
    }

    // Nor among very many.
    let mut two = Two::new().await;
    two.liars = vec![Lie::HasAnotherKey; 40];
    two.press_connect(0);
    two.settle().await;
    let problem = two.problem(0).expect("it is over");
    assert!(problem.starts_with("Another machine"), "{problem}");
    two.is_as_before();
}

#[tokio::test]
async fn the_person_hears_why_a_machine_refuses() {
    let mut two = Two::new().await;
    two.all[1].room.host.gate.set_looking(false);
    two.press_connect(0);
    two.settle().await;
    let problem = two.problem(0).expect("it is over");
    assert!(problem.starts_with("It doesn\u{2019}t know"), "{problem}");
    assert_eq!(two.made, 1);
}

#[tokio::test]
async fn a_no_on_either_side_leaves_nothing() {
    let mut two = Two::new().await;
    two.press_connect(0);
    two.settle().await;
    two.answer_there(1, false).await;
    let connecting = two.connecting(0).expect("the person is told");
    let problem = connecting.problem.as_deref();
    assert_eq!(problem, Some("Nobody pressed Allow there."));
    two.is_as_before();
    two.answer_here(0, false).await;
    assert_eq!(two.connecting(0), None, "it was read");

    // Here, before and after the other person's yes.
    for is_other_first in [false, true] {
        let mut two = Two::new().await;
        two.press_connect(0);
        two.settle().await;
        if is_other_first {
            two.answer_there(1, true).await;
        }
        two.answer_here(0, false).await;
        two.is_as_before();
        assert_eq!(two.connecting(0), None);
    }
}

#[tokio::test]
async fn only_a_yes_for_the_digits_that_were_shown_counts() {
    let mut two = Two::new().await;
    two.press_connect(0);
    two.settle().await;
    two.answer_there(1, true).await;
    let one = &mut two.all[0];
    let gate = &mut one.room.host.gate;
    one.others.answer(true, "000000 ", gate, one.room.now);
    two.settle().await;
    let connecting = two.connecting(0).expect("it goes on");
    assert!(!connecting.has_said_yes && connecting.code.is_some());
    assert_eq!(two.state(0), None);
}

/// The other person said yes, and then it isn't there any more, or nobody answers here.
#[tokio::test]
async fn a_question_that_leads_nowhere_goes_away() {
    let asked = async || {
        let mut two = Two::new().await;
        two.press_connect(0);
        two.settle().await;
        two.answer_there(1, true).await;
        assert!(two.connecting(0).is_some_and(|one| one.code.is_some()));
        two
    };
    let mut two = asked().await;
    two.quit(1);
    two.settle().await;
    assert!(two.connecting(0).is_some_and(|one| one.code.is_none()));
    let gone = "Aere isn\u{2019}t open there now.";
    assert_eq!(two.problem(0).as_deref(), Some(gone));

    let mut two = asked().await;
    two.wait(310).await;
    let nobody = Some("Nobody pressed Allow here.");
    assert_eq!(two.problem(0).as_deref(), nobody);
    two.is_as_before();

    // Yes, in the last moment, to one that fell asleep.
    let mut two = asked().await;
    two.wait(290).await;
    let code = two.connecting(0).and_then(|one| one.code).expect("digits");
    let one = &mut two.all[0];
    let gate = &mut one.room.host.gate;
    one.others.answer(true, &code, gate, one.room.now);
    one.others.take_out();
    one.room.now.steady += Duration::from_secs(16);
    one.room.host.tick(one.room.now);
    two.go_on(0).await;
    let lost = Some("The connection was lost.");
    assert_eq!(two.problem(0).as_deref(), lost);
    let one = &mut two.all[0];
    one.others
        .page_closed(&mut one.room.host.gate, one.room.now);
    assert_eq!(two.connecting(0), None, "it was read");

    // Whoever turns sharing off wants nobody in.
    let mut two = asked().await;
    let room = &mut two.all[0].room;
    room.host.share(false, room.now);
    two.settle().await;
    two.answer_here(0, false).await;
    two.is_as_before();
}

/// It says yes to the digits and closes the page before the other person did.
#[tokio::test]
async fn after_a_yes_here_the_page_may_be_closed() {
    let mut two = Two::new().await;
    two.press_connect(0);
    two.settle().await;
    two.answer_here(0, true).await;
    let one = &mut two.all[0];
    let gate = &mut one.room.host.gate;
    gate.set_looking(false);
    one.others.page_closed(gate, one.room.now);
    two.look(0, false);
    two.settle().await;
    two.answer_there(1, true).await;
    two.wait(1).await;
    two.are_connected();
    // Nobody looks at the machines either.
    two.wait(60).await;
    assert_eq!(two.state(0), Some(DoorMachineState::Off));
}

#[tokio::test]
async fn both_press_connect_and_one_question_is_enough() {
    for first in [0, 1] {
        for is_at_once in [false, true] {
            let mut two = Two::new().await;
            two.press_connect(first);
            if !is_at_once {
                two.settle().await;
            }
            two.press_connect(1 - first);
            two.settle().await;
            // The one with the lower key goes on.
            assert!(two.is_asked(1) && !two.is_asked(0));
            assert!(two.connecting(0).is_some_and(|one| one.code.is_some()));
            assert_eq!(two.connecting(1), None);
            two.answer_there(1, true).await;
            two.answer_here(0, true).await;
            two.wait(1).await;
            two.are_connected();
        }
    }
}

#[tokio::test]
async fn one_that_was_set_up_anew_asks_both_again() {
    let mut two = Two::connected().await;
    two.break_lines();
    let one = &mut two.all[0];
    let gate = Gate::new(one.room.identity.clone(), "Workshop", Vec::new(), false);
    one.room.host.gate = gate;
    one.others = others(&one.room.identity, "Workshop");
    one.others
        .set_wanted(true, &one.room.host.gate, one.room.now);
    two.press_connect(0);
    two.settle().await;
    let connecting = two.connecting(0).expect("it goes on");
    assert!(connecting.code.is_some() && two.is_asked(1));
    two.answer_there(1, true).await;
    two.answer_here(0, true).await;
    two.wait(1).await;
    assert_eq!(two.state(0), Some(DoorMachineState::On));
    assert_eq!(two.all[1].room.host.gate.devices().len(), 1);
}

#[tokio::test]
async fn two_that_know_each_other_need_no_digits() {
    let mut two = Two::connected().await;
    two.press_connect(1);
    two.settle().await;
    two.wait(1).await;
    two.are_connected();
}

#[tokio::test]
async fn it_is_given_up_when_nobody_answers_or_the_page_closes() {
    let mut two = Two::new().await;
    two.press_connect(0);
    two.settle().await;
    two.wait(310).await;
    let connecting = two.connecting(0).expect("the person is told");
    assert!(connecting.problem.is_some() && connecting.code.is_none());
    two.is_as_before();

    let mut two = Two::new().await;
    two.is_near = false;
    two.press_connect(0);
    two.settle().await;
    let connecting = two.connecting(0).expect("the person is told");
    assert!(connecting.problem.is_some());
    two.is_as_before();

    let mut two = Two::new().await;
    two.press_connect(0);
    two.settle().await;
    two.break_lines();
    two.settle().await;
    let problem = two.connecting(0).and_then(|one| one.problem);
    assert_eq!(problem.as_deref(), Some("The connection was lost."));
    two.is_as_before();

    let mut two = Two::new().await;
    two.press_connect(0);
    two.settle().await;
    let one = &mut two.all[0];
    one.others
        .page_closed(&mut one.room.host.gate, one.room.now);
    two.settle().await;
    two.is_as_before();
    assert_eq!(two.connecting(0), None);
}

/// It was taken out there while there was no line, so it has to be connected again.
#[tokio::test]
async fn one_that_forgot_this_machine_can_be_connected_again() {
    let mut two = Two::connected().await;
    two.is_near = false;
    two.break_lines();
    two.settle().await;
    assert_eq!(two.all[0].others.fine().count(), 1, "it is tried again");
    let id = two.id(0);
    let one = &mut two.all[1];
    one.others.remove(&id);
    one.room.host.remove(&id, one.room.now);
    two.settle().await;
    two.all[1].room.host.gate.set_looking(false);
    two.is_near = true;
    two.wait(3).await;
    assert_eq!(two.state(0), Some(DoorMachineState::Away));
    assert_eq!(two.all[0].others.places().len(), 1);
    // Also while the network says that it is there.
    let sign = sign_of(&two.id(1));
    for _ in 0..12 {
        assert_eq!(two.all[0].others.fine().count(), 0);
        let one = &mut two.all[0];
        one.others.is_seen(&sign, one.room.now);
        assert_eq!(one.others.fine().count(), 0);
        two.wait(1).await;
    }
    two.all[1].room.host.gate.set_looking(true);
    two.press_connect(0);
    two.settle().await;
    two.answer_there(1, true).await;
    two.answer_here(0, true).await;
    two.wait(1).await;
    two.are_connected();
}

/// The app comes back to an engine that has just started: it asks for the chat on its screen before there are lines.
#[tokio::test]
async fn a_chat_that_was_asked_for_before_the_line_is_left_again() {
    let mut two = Two::connected().await;
    let machine = two.id(1);
    let chat = two.seen(0, &[HERE]).projects[0].threads[0].id.clone();
    let chat: Id = chat.parse().expect("an id");
    two.break_lines();
    let one = &mut two.all[0];
    let (next, places) = (Arc::new(AtomicU64::new(100)), one.others.places().to_vec());
    let identity = one.room.identity.clone();
    one.others = Others::new(identity, "Workshop", "linux", next, places);
    let now = one.room.now.steady;
    let named = (machine.clone(), "Mac mini");
    (one.others).read(1, named, chat, Arc::new(Notify::new()), now);
    two.look(0, true);
    two.settle().await;
    assert!(!two.all[0].others.tell(1, 5_000).is_empty());
    assert_eq!(two.all[0].others.watched(&machine), 1);
    two.all[0].others.leave(1);
    assert_eq!(two.all[0].others.watched(&machine), 0);
}

/// Any program can write into the file with the list.
#[tokio::test]
async fn one_that_nobody_allowed_here_is_never_opened() {
    let two = Two::connected().await;
    let one = &two.all[0];
    let (devices, places) = (one.room.host.gate.devices(), one.others.places());
    for is_true in [true, false] {
        let mut devices = devices.to_vec();
        if !is_true {
            devices[0].voucher = two.all[1].room.host.gate.devices()[0].voucher.clone();
        }
        let identity = one.room.identity.clone();
        let gate = Gate::new(identity.clone(), "Workshop", devices, true);
        let next = Arc::new(AtomicU64::new(0));
        let places = places.to_vec();
        let mut others = Others::new(identity, "Workshop", "linux", next, places);
        others.set_wanted(true, &gate, one.room.now);
        let has_dialed = others
            .take_out()
            .iter()
            .any(|act| matches!(act, Do::Dial { .. }));
        assert_eq!(
            (has_dialed, others.places().len()),
            (is_true, usize::from(is_true))
        );
    }
}

#[tokio::test]
async fn there_are_lines_only_while_somebody_looks() {
    let mut two = Two::connected().await;
    let made = two.made;
    two.look(0, false);
    two.wait(59).await;
    assert_eq!(two.state(0), Some(DoorMachineState::On));
    two.wait(2).await;
    assert_eq!(two.state(0), Some(DoorMachineState::Off));
    assert_eq!((two.lines.len(), two.all[0].others.deadline()), (1, None));
    let machine = two.all[0].others.machine(&two.id(1)).expect("it is known");
    assert_eq!(machine.projects.len(), 2, "what it said last");
    assert_eq!(two.all[0].others.looked_for().count(), 0);
    two.wait(3_600).await;
    assert_eq!(two.made, made);
    two.look(0, true);
    two.settle().await;
    assert_eq!(two.state(0), Some(DoorMachineState::On));
}

#[tokio::test]
async fn one_that_is_removed_is_told_and_forgets_too() {
    let mut two = Two::connected().await;
    let id = two.id(1);
    let one = &mut two.all[0];
    one.others.remove(&id);
    one.room.host.remove(&id, one.room.now);
    two.settle().await;
    for one in &two.all {
        assert!(one.room.host.gate.devices().is_empty());
        assert!(one.others.places().is_empty());
    }
    assert!(two.lines.is_empty());
}

#[tokio::test]
async fn it_goes_on_where_the_other_one_is_now() {
    let mut two = Two::connected().await;
    let far = Route {
        addresses: vec!["192.0.2.1".into(), "100.64.0.1".into()],
        port: 47_371,
    };
    two.move_to(1, &far);
    two.wait(1).await;
    assert_eq!(two.all[0].others.places()[0].route, Some(far));
    // Tailscale is off there now, and may be on again.
    two.move_to(1, &route("198.51.100.1"));
    two.wait(1).await;
    let kept = two.all[0].others.places()[0].route.clone();
    let addresses = kept.expect("a route").addresses;
    assert_eq!(addresses, ["198.51.100.1", "100.64.0.1"]);
    // What it says there is taken as what anybody said.
    let id = two.id(1);
    let one = &mut two.all[0];
    let about = About {
        kind: "linux<script>".repeat(9),
        route: Some(Route {
            addresses: vec!["-oProxyCommand=x".into(), "192.0.2.9".into()],
            port: 47_370,
        }),
    };
    let gate = &one.room.host.gate;
    one.others.is_mutual(&id, about, gate, one.room.now);
    let place = &one.others.places()[0];
    assert_eq!(place.kind, "linuxscriptlinuxscri");
    let addresses = &place.route.as_ref().expect("a route").addresses;
    assert_eq!(addresses, &["192.0.2.9", "100.64.0.1"]);
    // It can't be reached, until somebody on the network says that it is there.
    two.is_near = false;
    two.break_lines();
    two.settle().await;
    assert_eq!(two.state(0), Some(DoorMachineState::Away));
    let sign = sign_of(&two.id(1));
    assert!(two.all[0].others.looked_for().any(|one| one == sign));
    let one = &mut two.all[0];
    let made = two.made;
    two.is_near = true;
    one.room.now.steady += Duration::from_secs(1);
    one.others.is_seen(&sign, one.room.now);
    two.settle().await;
    assert_eq!(two.made, made, "it was tried a moment ago");
    let one = &mut two.all[0];
    one.room.now.steady += Duration::from_secs(10);
    one.others.is_seen("0123456789abcdef", one.room.now);
    two.settle().await;
    assert_eq!(two.made, made, "that is another one");
    let one = &mut two.all[0];
    one.others.tick(&mut one.room.host.gate, one.room.now);
    two.settle().await;
    // It was said, so it doesn't wait for its next turn.
    assert_eq!(two.state(0), Some(DoorMachineState::On));
    assert_eq!(two.all[0].others.looked_for().count(), 0);
}

/// This one has moved, and says so to a machine it opens: at once, and to one that wasn't there when it comes back.
#[tokio::test]
async fn it_says_where_it_is_now() {
    let mut two = Two::connected().await;
    let new = route("192.0.2.50");
    two.move_to(0, &new);
    two.settle().await;
    assert_eq!(two.all[1].others.places()[0].route, Some(new));
    two.break_lines();
    let newer = route("192.0.2.51");
    two.move_to(0, &newer);
    two.settle().await;
    let there = &two.all[1].others;
    assert_ne!(there.places()[0].route, Some(newer.clone()));
    two.wait(3).await;
    assert_eq!(two.all[1].others.places()[0].route, Some(newer));
}

// What the app sees of them

const HERE: [u8; 4] = [192, 0, 2, 7];
const TAILNET: [u8; 4] = [100, 64, 0, 9];

impl Two {
    fn seen(&self, at: usize, own: &[[u8; 4]]) -> loft_protocol::Machine {
        let own: Vec<_> = own.iter().map(|it| IpAddr::from(*it)).collect();
        let one = &self.all[at];
        let mut all = one
            .others
            .machines(one.room.host.gate.devices(), &own, "this one");
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    /// What came of it, once everything went where it goes.
    async fn does(&mut self, at: usize, act: MachineAct) -> Option<Result<Came, String>> {
        let (done, mut is_done) = tokio::sync::oneshot::channel();
        let id = self.id(1 - at);
        let one = &mut self.all[at];
        one.others.act(&id, act, done, one.room.now.steady);
        self.settle().await;
        self.wait(1).await;
        is_done.try_recv().ok()
    }
}

#[tokio::test]
async fn the_app_sees_what_is_there_and_why_it_isnt() {
    use loft_protocol::MachineTrouble as Why;
    let mut two = Two::connected().await;
    let seen = two.seen(0, &[HERE]);
    assert_eq!(seen.state, MachineState::On);
    assert_eq!((seen.stale_since_ms, seen.last_seen_ms), (None, None));
    let names: Vec<_> = seen.projects.iter().map(|one| &*one.name).collect();
    assert_eq!(names, ["App", "App 2"]);
    assert!(seen.agents.is_some_and(|agents| !agents.is_empty()));

    // It goes away: what it said stays, and it is known since when.
    two.is_near = false;
    two.break_lines();
    let lost = two.seen(0, &[HERE]);
    assert_eq!(lost.projects, seen.projects);
    assert!(lost.stale_since_ms.is_some_and(|at| at > 0));
    assert!(!lost.is_on());
    two.wait(30).await;
    let why = |two: &Two, own: &[[u8; 4]]| match two.seen(0, own).state {
        MachineState::Trouble { why } => why,
        other => panic!("{other:?}"),
    };
    assert_eq!(why(&two, &[HERE]), Why::Asleep);
    assert_eq!(why(&two, &[[10, 0, 0, 1]]), Why::Elsewhere);
    assert_eq!(why(&two, &[]), Why::Offline);
    let far = Route {
        addresses: vec!["192.0.2.1".into(), "100.64.0.1".into()],
        port: 47_370,
    };
    let id = two.id(1);
    let one = &mut two.all[0];
    let about = About {
        kind: "linux".into(),
        route: Some(far),
    };
    let gate = &one.room.host.gate;
    one.others.is_mutual(&id, about, gate, one.room.now);
    two.wait(30).await;
    assert_eq!(why(&two, &[[10, 0, 0, 1]]), Why::TailscaleOff);
    assert_eq!(why(&two, &[[10, 0, 0, 1], TAILNET]), Why::Asleep);
    assert!(two.seen(0, &[HERE, TAILNET]).has_tailscale);
    assert!(!two.seen(0, &[HERE]).has_tailscale);

    // The person doesn't wait for its turn.
    two.is_near = true;
    assert_eq!(
        two.does(0, MachineAct::TryAgain).await,
        Some(Ok(Came::Done))
    );
    assert!(two.seen(0, &[HERE]).is_on());
}

/// When Aere opens, before that machine has said anything.
#[tokio::test]
async fn its_projects_are_there_at_once_the_next_time() {
    let mut two = Two::connected().await;
    let name = " Shed\u{202E}\n ".to_owned();
    two.does(0, MachineAct::Rename { name }).await;
    let kept = serde_json::to_string(two.all[0].others.places()).expect("json");
    let one = &two.all[0];
    let next = Arc::new(AtomicU64::new(9_000));
    let places = serde_json::from_str(&kept).expect("places");
    let again = Others::new(one.room.identity.clone(), "W", "linux", next, places);
    let seen = again.machines(one.room.host.gate.devices(), &[], "this one");
    assert_eq!(
        (&*seen[0].name, &seen[0].state),
        ("Shed", &MachineState::Off)
    );
    assert_eq!(seen[0].projects.len(), 2);
    assert!(seen[0].chats.is_empty(), "those aren't kept");
    // Its own name again.
    let name = "  ".to_owned();
    two.does(0, MachineAct::Rename { name }).await;
    assert_ne!(two.seen(0, &[HERE]).name, "Shed");
}

/// Each says itself what it is called.
#[tokio::test]
async fn one_that_calls_itself_like_this_one_is_told_apart() {
    let mut two = Two::connected().await;
    let name = two.seen(0, &[HERE]).name;
    let one = &two.all[0];
    let devices = one.room.host.gate.devices();
    let same = one.others.machines(devices, &[], &name.to_uppercase());
    assert!(
        same[0].name.starts_with(&format!("{name} \u{00B7} ")),
        "{}",
        same[0].name
    );
    // What the person called it is theirs.
    let own = "Shed".to_owned();
    two.does(0, MachineAct::Rename { name: own }).await;
    let one = &two.all[0];
    let devices = one.room.host.gate.devices();
    assert_eq!(one.others.machines(devices, &[], "Shed")[0].name, "Shed");
}

#[tokio::test]
async fn the_person_does_things_there() {
    let mut two = Two::connected().await;
    let project = two.seen(0, &[HERE]).projects[0].clone();
    let rename = |name: &str| MachineAct::RenameProject {
        project: project.id.clone(),
        name: name.into(),
    };
    assert_eq!(two.does(0, rename("Site")).await, Some(Ok(Came::Done)));
    let told = two.all[1].room.engine.told();
    let is_it =
        |ask: &Request| matches!(ask, Request::RenameProject { name, .. } if name == "Site");
    assert!(told.iter().any(is_it), "{told:?}");
    let chat = Id::new().to_string();
    let new = MachineAct::NewChat {
        chat: chat.clone(),
        folder: None,
        agent: None,
        text: "Good morning".into(),
    };
    assert_eq!(two.does(0, new).await, Some(Ok(Came::Done)));
    let seen = two.seen(0, &[HERE]);
    assert!(
        seen.chats
            .iter()
            .any(|one| one.id.eq_ignore_ascii_case(&chat))
    );

    // Somebody looks at it, in two windows.
    let id: Id = chat.parse().expect("an id");
    let (machine, wake) = (two.id(1), Arc::new(Notify::new()));
    for reader in [1, 2] {
        let one = &mut two.all[0];
        let now = one.room.now.steady;
        one.others
            .read(reader, (machine.clone(), "Mac mini"), id, wake.clone(), now);
    }
    two.settle().await;
    for reader in [1, 2] {
        let told = two.all[0].others.tell(reader, 5_000);
        assert!(!told.is_empty());
        assert_eq!(two.all[0].others.tell(reader, 5_000), []);
    }
    two.all[0].others.leave(1);
    assert_eq!(two.all[0].others.tell(1, 5_000), []);

    // What makes no sense goes nowhere, and what can't be done says so.
    let nonsense = MachineAct::Stop {
        chat: "../x".into(),
    };
    assert!(matches!(two.does(0, nonsense).await, Some(Err(_))));
    let long = MachineAct::Send {
        project: None,
        chat: Some(chat),
        text: "x".repeat(200_000),
    };
    assert!(matches!(two.does(0, long).await, Some(Err(_))));
    two.is_near = false;
    two.break_lines();
    assert!(matches!(two.does(0, rename("Shop")).await, Some(Err(_))));
    let gone = two.id(1);
    two.all[0].others.remove(&gone);
    assert!(matches!(two.does(0, rename("Shop")).await, Some(Err(_))));
}

/// The keys go to that machine and stand in nothing that is written down here.
#[tokio::test]
async fn a_change_that_an_agent_there_asked_for_is_answered_from_here() {
    let mut two = Two::connected().await;
    let asks = super::changes::asks_for("r", &super::changes::parcels());
    two.all[1].room.engine.state().requests.push(asks.clone());
    let asks = loft_protocol::Event::RequestOpened { request: asks };
    two.all[1].room.engine.happen(asks);
    two.settle().await;
    two.wait(1).await;
    two.all[1].room.engine.told();
    let yes = MachineAct::Approve {
        chat: super::fake::CHAT.into(),
        request: "r".into(),
        keys: [(
            "PARCELS_KEY".into(),
            loft_protocol::SecretString::new("made-up"),
        )]
        .into(),
    };
    assert!(!format!("{yes:?}").contains("made-up"));
    assert_eq!(two.does(0, yes).await, Some(Ok(Came::Done)));
    let told = two.all[1].room.engine.told();
    let is_yes = |ask: &Request| matches!(ask, Request::AllowChange { keys, .. } if keys["PARCELS_KEY"].expose() == "made-up");
    assert!(told.iter().any(is_yes), "{told:?}");
}

#[tokio::test]
async fn the_folders_there_are_shown() {
    let mut two = Two::connected().await;
    let came = two.does(0, MachineAct::Folders { path: None }).await;
    let Some(Ok(Came::Folders(folders))) = came else {
        panic!("{came:?}");
    };
    assert_eq!(folders.problem, None);
    assert!(!folders.folders.is_empty() || !folders.recent.is_empty());
    let path = Some("/nowhere at all".to_owned());
    let came = two.does(0, MachineAct::Folders { path }).await;
    let Some(Ok(Came::Folders(folders))) = came else {
        panic!("{came:?}");
    };
    assert!(folders.folders.is_empty() && folders.problem.is_some());
}

// Over SSH

/// What the app there and here shows of the other one.
fn shown(two: &Two, at: usize) -> Vec<loft_protocol::Machine> {
    let one = &two.all[at];
    let devices = one.room.host.gate.devices();
    one.others.machines(devices, &[], "Here")
}

async fn added_over_ssh() -> Two {
    let mut two = Two::new().await;
    let there = &mut two.all[1].room;
    there.host.share(true, there.now);
    two.add_over_ssh(0).await;
    let new = two.connecting(0).expect("it is being added");
    assert!(new.is_over_ssh && new.has_said_yes);
    assert_eq!(new.name, "workshop");
    let asking = two.all[1].room.host.gate.asking().expect("a question");
    assert_eq!(new.code.as_ref(), Some(&asking.code));
    two.answer_there(1, true).await;
    // It says what is on it a moment later.
    two.wait(1).await;
    two
}

#[tokio::test]
async fn one_that_is_added_over_ssh_is_opened_and_cant_open_this_one() {
    let mut two = added_over_ssh().await;
    assert_eq!(two.connecting(0), None);
    let [there] = &shown(&two, 0)[..] else {
        panic!("one machine");
    };
    assert_eq!((&there.state, there.is_one_way), (&MachineState::On, true));
    assert_eq!(there.name, "Workshop");
    assert!(there.projects.iter().any(|one| one.name == "App 2"));
    assert_eq!(there.id, two.id(1));
    assert!(two.all[0].room.host.gate.devices().is_empty());
    assert!(
        shown(&two, 1).is_empty(),
        "it was told nothing of the way here"
    );

    // It is still found, so that both could be opened.
    assert_eq!(two.all[0].others.fine().count(), 0);

    // A line that drops comes back by itself, with nobody asked.
    let (conn, theirs) = two.lines.drain().next().expect("a line");
    let room = &mut two.all[1].room;
    room.host.closed(theirs, room.now);
    let one = &mut two.all[0];
    let gate = &mut one.room.host.gate;
    one.others.closed(conn.1, gate, one.room.now);
    assert!(!shown(&two, 0)[0].is_on());
    two.wait(3).await;
    assert!(shown(&two, 0)[0].is_on() && !two.is_asked(1));

    // Taken out here, nothing changes there.
    let id = two.id(1);
    two.all[0].others.remove(&id);
    two.settle().await;
    assert!(shown(&two, 0).is_empty() && two.all[0].others.places().is_empty());
    assert_eq!(two.all[1].room.host.gate.devices().len(), 1);
}

/// Another program can write into the file with the devices.
#[tokio::test]
async fn only_an_address_that_the_person_gave_is_opened() {
    let two = added_over_ssh().await;
    let (room, places) = (&two.all[0].room, two.all[0].others.places().to_vec());
    let opened = |change: &dyn Fn(&mut crate::reach::OverSsh)| {
        let mut places = places.clone();
        places[0].over_ssh.as_mut().map(change).expect("over SSH");
        let next = Arc::new(AtomicU64::new(1));
        let mut again = Others::new(room.identity.clone(), "Here", "linux", next, places);
        again.set_wanted(true, &room.host.gate, room.now);
        let out = again.take_out();
        out.iter().any(|act| matches!(act, Do::Dial { .. }))
    };
    assert!(opened(&|_| {}));
    assert!(!opened(&|it| it.address = "elsewhere".into()));
    assert!(!opened(&|it| it.voucher.clear()));
}

/// The line to the other one drops.
fn drops(two: &mut Two) {
    for (conn, theirs) in std::mem::take(&mut two.lines) {
        // (Some may be over already.)
        let room = &mut two.all[1].room;
        room.host.closed(theirs, room.now);
        let one = &mut two.all[0];
        let gate = &mut one.room.host.gate;
        one.others.closed(conn.1, gate, one.room.now);
    }
}

/// Which way each try goes, where none of them arrives.
fn ways(two: &mut Two, tries: usize) -> Vec<bool> {
    let one = &mut two.all[0];
    let (others, gate) = (&mut one.others, &mut one.room.host.gate);
    let mut ways = Vec::new();
    let mut now = one.room.now;
    while ways.len() < tries {
        for act in others.take_out() {
            if let Do::Dial { conn, there } = act {
                ways.push(there.ssh.is_some());
                others.closed(conn, gate, now);
            }
        }
        let next = others.deadline().expect("it is tried again");
        now.steady = now.steady.max(next);
        others.tick(gate, now);
    }
    ways
}

#[tokio::test]
async fn one_that_opens_both_ways_keeps_its_address_for_when_it_is_away() {
    let mut two = added_over_ssh().await;
    two.press_connect(0);
    two.settle().await;
    // It knows this one, and asks all the same: this side has to say yes.
    if two.is_asked(1) {
        two.answer_there(1, true).await;
    }
    two.answer_here(0, true).await;
    two.wait(3).await;
    assert_eq!(two.state(0), Some(DoorMachineState::On));
    assert!(!shown(&two, 0)[0].is_one_way);
    let address = |two: &Two| two.all[0].others.places()[0].address();
    assert!(address(&two).is_some());

    // Given again while it is here, the line that is there stays.
    two.add_over_ssh(0).await;
    assert_eq!(two.connecting(0), None);
    assert!(address(&two).is_some() && shown(&two, 0)[0].is_on());

    drops(&mut two);
    assert_eq!(ways(&mut two, 4), [false, true, false, true]);

    // Taken out, all of it goes.
    let id = two.id(1);
    let one = &mut two.all[0];
    one.others.remove(&id);
    one.room.host.remove(&id, one.room.now);
    one.others.follow(&one.room.host.gate, one.room.now);
    assert!(one.others.places().is_empty());
}

#[tokio::test]
async fn one_that_doesnt_want_this_machine_is_asked_only_when_the_person_tries() {
    let mut two = added_over_ssh().await;
    let id = two.id(0);
    let room = &mut two.all[1].room;
    room.host.remove(&id, room.now);
    two.settle().await;
    let place = |two: &Two| two.all[0].others.places()[0].over_ssh.clone().unwrap();
    assert!(place(&two).is_turned_away && !shown(&two, 0)[0].is_on());

    // Neither once somebody looks again, nor after a new start.
    let opened = |others: &mut Others| {
        let out = others.take_out();
        out.iter().any(|act| matches!(act, Do::Dial { .. }))
    };
    let there = two.id(1);
    let one = &mut two.all[0];
    let (gate, now) = (&one.room.host.gate, one.room.now);
    one.others.set_wanted(false, gate, now);
    one.others.set_wanted(true, gate, now);
    one.others.is_seen(&sign_of(&there), now);
    assert!(!opened(&mut one.others));
    let next = Arc::new(AtomicU64::new(1));
    let (identity, places) = (one.room.identity.clone(), one.others.places().to_vec());
    let mut again = Others::new(identity, "Here", "linux", next, places);
    again.set_wanted(true, gate, now);
    assert!(!opened(&mut again));

    // Try Again asks there, and a yes makes it as before.
    one.others.try_again(&there, now.steady);
    two.settle().await;
    assert!(two.is_asked(1));
    two.answer_there(1, true).await;
    two.wait(1).await;
    assert!(shown(&two, 0)[0].is_on() && !place(&two).is_turned_away);
}

/// Its person takes this machine out while there is no line, so nobody here hears of it.
fn takes_it_out_unheard(two: &mut Two) {
    two.break_lines();
    let id = two.id(0);
    let room = &mut two.all[1].room;
    room.host.remove(&id, room.now);
}

async fn asks_after_a_try_again(two: &mut Two) {
    let there = two.id(1);
    let one = &mut two.all[0];
    one.others.try_again(&there, one.room.now.steady);
    two.settle().await;
    assert!(two.is_asked(1));
    two.answer_there(1, true).await;
    two.wait(1).await;
    assert!(shown(two, 0)[0].is_on());
}

#[tokio::test]
async fn one_that_took_this_machine_out_unheard_asks_nobody_there() {
    let mut two = added_over_ssh().await;
    takes_it_out_unheard(&mut two);
    two.wait(3).await;
    let place = |two: &Two| two.all[0].others.places()[0].over_ssh.clone().unwrap();
    assert!(!two.is_asked(1) && two.lines.is_empty());
    assert!(place(&two).is_turned_away && !shown(&two, 0)[0].is_on());
    asks_after_a_try_again(&mut two).await;
    assert!(!place(&two).is_turned_away);
}

/// Two that open each other, and this one has the other's SSH address.
async fn both_ways_with_an_address() -> Two {
    let mut two = added_over_ssh().await;
    two.press_connect(0);
    two.settle().await;
    if two.is_asked(1) {
        two.answer_there(1, true).await;
    }
    two.answer_here(0, true).await;
    two.wait(3).await;
    assert!(shown(&two, 0)[0].is_on() && !shown(&two, 0)[0].is_one_way);
    two
}

#[tokio::test]
async fn one_that_opens_both_ways_asks_nobody_there_either() {
    // On the same network, and on another one.
    for is_near in [true, false] {
        let mut two = both_ways_with_an_address().await;
        two.is_near = is_near;
        takes_it_out_unheard(&mut two);
        let place = |two: &Two| two.all[0].others.places()[0].over_ssh.clone().unwrap();
        for _ in 0..4 {
            two.wait(20).await;
            assert!(!two.is_asked(1), "near: {is_near}");
        }
        assert!(place(&two).is_turned_away && !shown(&two, 0)[0].is_on());
        // Neither when somebody looks again.
        two.look(0, false);
        two.wait(120).await;
        two.look(0, true);
        two.wait(20).await;
        assert!(!two.is_asked(1), "near: {is_near}");
        asks_after_a_try_again(&mut two).await;
    }
}

/// It was to open both ways, and the person here changed their mind once the other one had said yes: all is as before.
#[tokio::test]
async fn a_no_to_both_ways_leaves_the_one_way() {
    let mut two = added_over_ssh().await;
    two.press_connect(0);
    two.settle().await;
    assert!(two.is_asked(1));
    two.answer_there(1, true).await;
    two.answer_here(0, false).await;
    two.wait(3).await;
    let [there] = &shown(&two, 0)[..] else {
        panic!("one machine");
    };
    assert!(there.is_on() && there.is_one_way);
    let place = two.all[0].others.places()[0].over_ssh.clone().unwrap();
    assert!(!place.is_turned_away);
    assert_eq!(two.all[1].room.host.gate.devices().len(), 1);
}

/// Connected again on the network, the address counts again too.
#[tokio::test]
async fn what_was_turned_away_is_over_once_both_say_yes() {
    let mut two = both_ways_with_an_address().await;
    takes_it_out_unheard(&mut two);
    two.wait(20).await;
    let place = |two: &Two| two.all[0].others.places()[0].over_ssh.clone().unwrap();
    assert!(place(&two).is_turned_away);
    two.press_connect(0);
    two.settle().await;
    two.answer_there(1, true).await;
    two.answer_here(0, true).await;
    assert!(!place(&two).is_turned_away);
}

/// Its SSH address leads nowhere any more: that is no reason to stop looking on the network.
#[tokio::test]
async fn whatever_is_wrong_over_ssh_the_network_is_tried_on() {
    let refused = |why| aere_wire::line(&Greeting::Refused { why });
    for wrong in [
        None,
        Some(Refusal::HostIsOlder),
        Some(Refusal::NotForAgents),
    ] {
        let mut two = both_ways_with_an_address().await;
        drops(&mut two);
        let one = &mut two.all[0];
        let (others, gate) = (&mut one.others, &mut one.room.host.gate);
        let mut now = one.room.now;
        let mut ways = Vec::new();
        while ways.len() < 4 {
            for act in others.take_out() {
                let Do::Dial { conn, there } = act else {
                    continue;
                };
                ways.push(there.ssh.is_some());
                if there.ssh.is_some() {
                    others.opened(conn, None, None, gate, now);
                    match wrong {
                        Some(why) => others.heard(conn, &refused(why), gate, now),
                        None => others.failed(conn, Trouble::Ssh(No::LoginOff), gate, now),
                    }
                } else {
                    others.closed(conn, gate, now);
                }
            }
            let next = others.deadline().expect("it is tried again");
            now.steady = now.steady.max(next);
            others.tick(gate, now);
        }
        assert_eq!(ways, [false, true, false, true]);
    }
}

#[tokio::test]
async fn why_it_cant_be_added_over_ssh_is_said_until_it_was_read() {
    let mut two = Two::new().await;
    two.add_over_ssh(0).await;
    let problem = two.problem(0).expect("it lets nobody in");
    assert!(
        problem.starts_with("It lets no other machine in. Turn on"),
        "{problem}"
    );
    two.answer_here(0, false).await;
    assert_eq!(two.connecting(0), None);
    two.is_as_before();

    // Given up while its person is asked.
    let there = &mut two.all[1].room;
    there.host.share(true, there.now);
    two.add_over_ssh(0).await;
    assert!(two.is_asked(1));
    two.answer_here(0, false).await;
    assert!(!two.is_asked(1) && two.connecting(0).is_none());
    assert!(two.all[0].others.places().is_empty());
}

#[tokio::test]
async fn the_address_of_this_very_machine_is_known_as_that() {
    let mut two = Two::new().await;
    let one = &mut two.all[0];
    let (others, gate, now) = (&mut one.others, &mut one.room.host.gate, one.room.now);
    let address = Address::read("me@here").expect("an address");
    others.connect_ssh(address, gate, now);
    let dialed = others.take_out().into_iter().find_map(|act| match act {
        Do::Dial { conn, .. } => Some(conn),
        _ => None,
    });
    let conn = dialed.expect("a line");
    others.opened(conn, None, None, gate, now);
    // Whoever comes from this machine itself is taken for one of its agents.
    let why = Refusal::NotForAgents;
    others.heard(
        conn,
        &aere_wire::line(&Greeting::Refused { why }),
        gate,
        now,
    );
    let said = others.connecting(gate).and_then(|new| new.problem);
    assert_eq!(
        said.as_deref(),
        Some(
            "That leads back to this computer, or through a tunnel. Use the machine\u{2019}s own address."
        )
    );
}
