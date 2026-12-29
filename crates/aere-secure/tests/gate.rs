//! Who comes in: the greeting, the digits, the person's answer, and every way to get past them.

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use aere_secure::{
    ANSWER_TIME, Allowed, DeviceHandshake, DeviceStep, GREETING_TIME, Gate, Guest, Identity,
    MAX_STRANGER_TRIES, MAX_TRIES, MAX_UNASKED_NOES, Next, Now, Pairing, REACHING_TIME, SecureLine,
    Side, Step, TRIES_TIME, Way, sign_of,
};
use aere_wire::{DeviceKind, Greeting, Refusal};

/// The time in these tests: this many seconds after some moment.
fn at(seconds: u64) -> Now {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    Now {
        steady: *START + Duration::from_secs(seconds),
        unix: 1_798_300_800 + seconds as i64,
    }
}

/// A line between two machines: what both sign.
fn binding() -> String {
    let mut dials = SecureLine::new(Side::Dials);
    let answer = SecureLine::new(Side::Listens).opening().to_vec();
    dials.take(&answer).unwrap();
    dials.binding().unwrap().to_owned()
}

fn direct(binding: &str) -> Way {
    Way::Direct {
        binding: binding.to_owned(),
        is_to_connect: true,
        own_machine: None,
    }
}

/// Nobody pressed Connect there.
fn by_itself(binding: &str) -> Way {
    Way::Direct {
        binding: binding.to_owned(),
        is_to_connect: false,
        own_machine: None,
    }
}

fn own(binding: &str) -> Way {
    Way::Direct {
        binding: binding.to_owned(),
        is_to_connect: true,
        own_machine: Some("sams-mini".into()),
    }
}

const ASK: Step = Step::Ask { gave_way: false };

struct Machine {
    identity: Arc<Identity>,
    gate: Gate,
}

impl Machine {
    /// With its page for connecting open.
    fn new() -> Self {
        let mut machine = Self::sharing(false);
        machine.gate.set_looking(true);
        machine
    }

    fn sharing(is_sharing: bool) -> Self {
        let identity = Arc::new(Identity::new());
        let gate = Gate::new(identity.clone(), "Mini", Vec::new(), is_sharing);
        Self { identity, gate }
    }

    fn id(&self) -> &str {
        self.identity.id()
    }

    /// The gate after Aere was started again.
    fn restart(&mut self) {
        let devices = self.gate.devices().to_vec();
        let is_sharing = self.gate.is_sharing();
        self.gate = Gate::new(self.identity.clone(), "Mini", devices, is_sharing);
    }
}

struct Visitor {
    guest: Guest,
    device: DeviceHandshake,
}

/// A device that gets as far as the gate's answer to its proof. `Err`: it was refused before.
fn visit_as(
    gate: &mut Gate,
    identity: &Arc<Identity>,
    kind: DeviceKind,
    way: Way,
    now: Now,
) -> Result<(Visitor, Step), Refusal> {
    let line = match &way {
        Way::Ssh => None,
        Way::Direct { binding, .. } => Some(binding.clone()),
    };
    let mut guest = gate.guest(way)?;
    let mut device = DeviceHandshake::new(identity.clone(), "MacBook", kind, None, line);
    let challenge = match gate.hear(&mut guest, &device.hello(), None, now) {
        Step::Send(challenge) => challenge,
        Step::Refuse(why) => return Err(why),
        other => panic!("{other:?}"),
    };
    let DeviceStep::Send(proof) = device.receive(&challenge) else {
        panic!("the challenge is refused")
    };
    match gate.hear(&mut guest, &proof, None, now) {
        Step::Refuse(why) => Err(why),
        step => Ok((Visitor { guest, device }, step)),
    }
}

fn visit(gate: &mut Gate, identity: &Arc<Identity>, way: Way, now: Now) -> Result<Step, Refusal> {
    visit_as(gate, identity, DeviceKind::Mac, way, now).map(|(_, step)| step)
}

fn someone() -> Arc<Identity> {
    Arc::new(Identity::new())
}

fn welcome(identity: &Identity, kind: DeviceKind) -> Step {
    Step::Welcome {
        device: identity.id().to_owned(),
        kind,
    }
}

/// The person presses a button under the digits that are up.
fn press(gate: &mut Gate, allow: bool, now: Now) -> (u64, Step) {
    let code = gate.asking().unwrap().code.clone();
    gate.answer(allow, &code, now).unwrap()
}

/// `mac` is allowed on `mini` for good.
fn connected(mini: &mut Machine, mac: &Arc<Identity>, now: Now) {
    assert_eq!(visit(&mut mini.gate, mac, direct(&binding()), now), Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, now);
    mini.gate.is_mutual(guest, at(0));
}

// The digits

#[test]
fn a_new_device_shows_the_same_digits_on_both_sides() {
    for way in [Way::Ssh, direct(&binding())] {
        let mut mini = Machine::sharing(true);
        mini.gate.set_looking(true);
        let mac = someone();
        let visit = visit_as(&mut mini.gate, &mac, DeviceKind::Mac, way, at(0));
        let (mut visitor, step) = visit.unwrap();
        assert_eq!(step, ASK);
        let asking = mini.gate.asking().unwrap();
        assert_eq!((&*asking.device, &*asking.name), (mac.id(), "MacBook"));
        assert_eq!(asking.guest, visitor.guest.number());
        assert_eq!(asking.until, at(0).steady + ANSWER_TIME);
        assert_eq!(asking.unasked_from, None);
        let code = asking.code.clone();
        assert_eq!(code.len(), 7);
        // What the host sends isn't what is shown.
        let waiting = Greeting::Waiting {
            code: "111 111".into(),
        };
        let shown = visitor.device.receive(&waiting);
        assert_eq!(shown, DeviceStep::ShowCode(code.clone()));
        let wrong = if code == "000 000" {
            "000 001"
        } else {
            "000 000"
        };
        assert_eq!(mini.gate.answer(true, wrong, at(1)), None);
        let answer = mini.gate.answer(true, &code, at(1)).unwrap();
        let expected = (visitor.guest.number(), welcome(&mac, DeviceKind::Mac));
        assert_eq!(answer, expected);
        assert_eq!(mini.gate.answer(true, &code, at(1)), None, "once");
        let welcome = visitor.device.receive(&Greeting::Welcome {
            app: "x".repeat(99),
        });
        let expected = DeviceStep::Welcome {
            host: mini.id().into(),
            name: "Mini".into(),
            app: "x".repeat(40),
        };
        assert_eq!(welcome, expected);
    }
}

/// Someone in between passes every word on, over two lines of their own.
#[test]
fn someone_in_between_cant_pass_the_greeting_on() {
    let mac = someone();
    let (left, right) = (binding(), binding());
    for (there, here) in [
        (Some(&left), Some(&right)),
        (None, Some(&right)),
        (Some(&left), None),
        (Some(&left), Some(&left)),
    ] {
        let mut mini = Machine::sharing(true);
        mini.gate.set_looking(true);
        let way = here.map_or(Way::Ssh, |line| direct(line));
        let mut guest = mini.gate.guest(way).unwrap();
        let line = there.cloned();
        let mut device =
            DeviceHandshake::new(mac.clone(), "MacBook", DeviceKind::Mac, None, line.clone());
        let hello = device.hello();
        let Step::Send(challenge) = mini.gate.hear(&mut guest, &hello, None, at(0)) else {
            panic!("the hello is refused")
        };
        let answer = device.receive(&challenge);
        let is_same = there == here;
        assert_eq!(matches!(answer, DeviceStep::Send(_)), is_same);
        if !is_same {
            assert_eq!(answer, DeviceStep::Refused(Refusal::WrongProof));
        }
    }
}

/// Or pretends to be each machine to the other, with keys of their own: then the digits differ, and both people look at them.
#[test]
fn someone_in_between_shows_other_digits() {
    // Once in a million they are the same by chance. Not three times in a row.
    let is_same = |_| {
        let (mut mini, mut between) = (Machine::new(), Machine::new());
        let (mac, false_mac) = (someone(), someone());
        let left = visit(&mut between.gate, &mac, direct(&binding()), at(0));
        let right = visit(&mut mini.gate, &false_mac, direct(&binding()), at(0));
        assert_eq!((left, right), (Ok(ASK), Ok(ASK)));
        between.gate.asking().unwrap().code == mini.gate.asking().unwrap().code
    };
    assert!(!(0..3).all(is_same));
}

#[test]
fn another_machine_under_the_same_name_is_noticed() {
    let (mac, real) = (someone(), someone());
    let mut other = Machine::new();
    let line = binding();
    let new = |known| {
        let line = Some(line.clone());
        DeviceHandshake::new(mac.clone(), "MacBook", DeviceKind::Mac, known, line)
    };
    // By its key, or by the mark that the person picked.
    for mut device in [
        new(Some(real.id().to_owned())),
        new(None).only(Some(sign_of(real.id()))),
    ] {
        let mut guest = other.gate.guest(direct(&line)).unwrap();
        let Step::Send(challenge) = other.gate.hear(&mut guest, &device.hello(), None, at(0))
        else {
            panic!("the hello is refused")
        };
        let name = "Mini".to_owned();
        assert_eq!(device.receive(&challenge), DeviceStep::OtherHost { name });
        // It proves nothing to that one, and shows no digits.
        let waiting = Greeting::Waiting {
            code: "111 111".into(),
        };
        let wrong = DeviceStep::Refused(Refusal::WrongProof);
        assert_eq!(device.receive(&waiting), wrong);
    }
}

#[test]
fn greetings_out_of_order_are_refused() {
    let mac = someone();
    let wrong = Step::Refuse(Refusal::WrongProof);
    let line = binding();
    let proof = Greeting::Prove {
        signature: String::new(),
        nonce: String::new(),
    };
    let new = |gate: &mut Gate| gate.guest(direct(&line)).unwrap();
    let device = || {
        let line = Some(line.clone());
        DeviceHandshake::new(mac.clone(), "MacBook", DeviceKind::Mac, None, line)
    };
    let mut mini = Machine::new();
    let mut guest = new(&mut mini.gate);
    assert_eq!(mini.gate.hear(&mut guest, &proof, None, at(0)), wrong);
    // Nothing more is said to it.
    let hello = device().hello();
    assert_eq!(mini.gate.hear(&mut guest, &hello, None, at(0)), wrong);

    // A second hello, which would have it work out other digits on the same line.
    let mut guest = new(&mut mini.gate);
    let first = mini.gate.hear(&mut guest, &hello, None, at(0));
    assert!(matches!(first, Step::Send(_)));
    assert_eq!(
        mini.gate.hear(&mut guest, &device().hello(), None, at(0)),
        wrong
    );

    let mut device = device();
    for early in [
        Greeting::Welcome { app: "1".into() },
        Greeting::Waiting { code: "1".into() },
        proof,
        hello,
    ] {
        let answer = device.receive(&early);
        assert_eq!(answer, DeviceStep::Refused(Refusal::WrongProof));
    }
}

/// Its bytes were fixed before it knew the host's: other ones, with better digits, don't fit.
#[test]
fn a_device_cant_choose_its_bytes_afterwards() {
    let (mut mini, mac, line) = (Machine::new(), someone(), binding());
    let mut guest = mini.gate.guest(direct(&line)).unwrap();
    let mut device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, None, Some(line));
    let hello = device.hello();
    let Step::Send(challenge) = mini.gate.hear(&mut guest, &hello, None, at(0)) else {
        panic!("the hello is refused")
    };
    let Greeting::Challenge { nonce: other, .. } = &challenge else {
        panic!("{challenge:?}")
    };
    let DeviceStep::Send(Greeting::Prove { signature, .. }) = device.receive(&challenge) else {
        panic!("the challenge is refused")
    };
    let proof = Greeting::Prove {
        signature,
        nonce: other.clone(),
    };
    let answer = mini.gate.hear(&mut guest, &proof, None, at(0));
    assert_eq!(answer, Step::Refuse(Refusal::WrongProof));
    assert!(mini.gate.asking().is_none());
}

#[test]
fn versions_with_nothing_in_common_say_which_is_older() {
    let mac = someone();
    let hello = |change: fn(&mut i64, &mut i64)| {
        let mut hello =
            DeviceHandshake::new(mac.clone(), "MacBook", DeviceKind::Mac, None, None).hello();
        if let Greeting::Hello {
            version, oldest, ..
        } = &mut hello
        {
            change(version, oldest);
        }
        hello
    };
    let answer = |greeting: Greeting| {
        let mut gate = Machine::sharing(true).gate;
        let mut guest = gate.guest(Way::Ssh).unwrap();
        gate.hear(&mut guest, &greeting, None, at(0))
    };
    let older = answer(hello(|version, oldest| (*version, *oldest) = (0, 0)));
    assert_eq!(older, Step::Refuse(Refusal::DeviceIsOlder));
    let newer = answer(hello(|version, oldest| (*version, *oldest) = (99, 98)));
    assert_eq!(newer, Step::Refuse(Refusal::HostIsOlder));
    let both = answer(hello(|version, _| *version = 99));
    let Step::Send(Greeting::Challenge { version, .. }) = both else {
        panic!("{both:?}")
    };
    assert_eq!(version, aere_wire::VERSION);

    // A phone wants a host that knows what a phone is.
    let challenge = |version| Greeting::Challenge {
        version,
        host: mac.id().into(),
        name: String::new(),
        nonce: mac.id().into(),
        signature: String::new(),
    };
    for (kind, version, why) in [
        (DeviceKind::Mac, 0, Refusal::HostIsOlder),
        (DeviceKind::Phone, 1, Refusal::HostIsOlder),
        (DeviceKind::Mac, 99, Refusal::DeviceIsOlder),
    ] {
        let mut device = DeviceHandshake::new(someone(), "x", kind, None, None);
        let answer = device.receive(&challenge(version));
        assert_eq!(answer, DeviceStep::Refused(why));
    }
}

// Who is asked about

#[test]
fn nobody_is_asked_without_a_reason() {
    let mac = someone();
    let not_looking = Err(Refusal::NotLooking);
    // The page is closed, and sharing is off.
    let mut mini = Machine::sharing(false);
    let refused = visit(&mut mini.gate, &mac, direct(&binding()), at(0));
    assert_eq!(refused, not_looking);
    assert_eq!(
        visit(&mut mini.gate, &mac, Way::Ssh, at(0)),
        Err(Refusal::SharingOff)
    );
    // Sharing is on: others come in here, but this one isn't known.
    let mut mini = Machine::sharing(true);
    let refused = visit(&mut mini.gate, &mac, direct(&binding()), at(0));
    assert_eq!(refused, not_looking);
    // The page is open, but nobody pressed Connect there.
    let mut mini = Machine::new();
    let line = binding();
    let mut guest = mini.gate.guest(by_itself(&line)).unwrap();
    let device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, None, Some(line));
    let answer = mini.gate.hear(&mut guest, &device.hello(), None, at(0));
    assert_eq!(answer, Step::Refuse(Refusal::NotLooking));
    assert!(mini.gate.asking().is_none());
}

#[test]
fn the_page_can_close_while_a_greeting_goes_on() {
    let (mut mini, mac, line) = (Machine::new(), someone(), binding());
    let mut guest = mini.gate.guest(direct(&line)).unwrap();
    let mut device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, None, Some(line));
    let Step::Send(challenge) = mini.gate.hear(&mut guest, &device.hello(), None, at(0)) else {
        panic!("the hello is refused")
    };
    let DeviceStep::Send(proof) = device.receive(&challenge) else {
        panic!("the challenge is refused")
    };
    mini.gate.set_looking(false);
    let answer = mini.gate.hear(&mut guest, &proof, None, at(0));
    assert_eq!(answer, Step::Refuse(Refusal::NotLooking));
}

/// The person's other machine may ask without the page, until it got no answer often enough.
#[test]
fn the_persons_own_machine_asks_without_the_page() {
    let (mut mini, mac) = (Machine::sharing(false), someone());
    for no in 0..MAX_UNASKED_NOES as u64 {
        // One after the other, each after the pause for the one before.
        let now = at(no * 1_000);
        assert_eq!(visit(&mut mini.gate, &mac, own(&binding()), now), Ok(ASK));
        let from = mini.gate.asking().unwrap().unasked_from.as_deref();
        assert_eq!(from, Some("sams-mini"));
        match no {
            0 => drop(press(&mut mini.gate, false, now)),
            1 => mini.gate.left(mini.gate.asking().unwrap().guest),
            _ => drop(mini.gate.tick(at(no * 1_000 + 300))),
        }
        assert!(mini.gate.asking().is_none());
    }
    let refused = visit(&mut mini.gate, &mac, own(&binding()), at(9_000));
    assert_eq!(refused, Err(Refusal::NotLooking));
    mini.gate.set_looking(true);
    mini.gate.set_looking(false);
    let asked = visit(&mut mini.gate, &mac, own(&binding()), at(9_000));
    assert_eq!(asked, Ok(ASK));
}

// Guessing

/// It says hello and nothing more.
fn hello_only(gate: &mut Gate, way: Way, now: Now) -> Step {
    let line = match &way {
        Way::Ssh => None,
        Way::Direct { binding, .. } => Some(binding.clone()),
    };
    let mut guest = gate.guest(way).unwrap();
    let device = DeviceHandshake::new(someone(), "x", DeviceKind::Mac, None, line);
    gate.hear(&mut guest, &device.hello(), None, now)
}

/// Each greeting that gets this machine's bytes can work out the digits, whatever comes of it: a new key, a new line, or no proof.
#[test]
fn a_few_tries_and_then_it_has_to_wait() {
    let mut mini = Machine::new();
    let hello = |gate: &mut Gate, now| hello_only(gate, own(&binding()), now);
    for one in 0..MAX_TRIES as u64 {
        assert!(matches!(hello(&mut mini.gate, at(one)), Step::Send(_)));
    }
    let later = Step::Refuse(Refusal::TryLater);
    let time = TRIES_TIME.as_secs();
    assert_eq!(hello(&mut mini.gate, at(10)), later);
    assert_eq!(
        hello(&mut mini.gate, at(time - 1)),
        later,
        "a refused one isn't counted"
    );
    // The first one is long enough ago; the second isn't yet.
    assert!(matches!(hello(&mut mini.gate, at(time)), Step::Send(_)));
    assert_eq!(hello(&mut mini.gate, at(time)), later);
}

#[test]
fn only_a_yes_clears_the_tries() {
    let mut mini = Machine::new();
    let ask = |gate: &mut Gate, now| visit(gate, &someone(), direct(&binding()), now);
    for one in 0..MAX_STRANGER_TRIES as u64 - 1 {
        assert_eq!(ask(&mut mini.gate, at(one)), Ok(ASK));
        let guest = mini.gate.asking().unwrap().guest;
        mini.gate.left(guest);
    }
    assert_eq!(ask(&mut mini.gate, at(10)), Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, at(10));
    mini.gate.is_mutual(guest, at(10));
    assert_eq!(ask(&mut mini.gate, at(11)), Ok(ASK));
}

/// Whoever is on the same network can use up the tries of others like them, and no more.
#[test]
fn strangers_leave_tries_for_the_persons_own_machines() {
    let mut mini = Machine::sharing(true);
    mini.gate.set_looking(true);
    let later = Step::Refuse(Refusal::TryLater);
    for one in 0..20 {
        let step = hello_only(&mut mini.gate, direct(&binding()), at(0));
        let is_in_time = one < MAX_STRANGER_TRIES;
        assert_eq!(matches!(step, Step::Send(_)), is_in_time);
        assert_eq!(step == later, !is_in_time);
    }
    let guest = |gate: &mut Gate| gate.asking().unwrap().guest;
    let asked = visit(&mut mini.gate, &someone(), Way::Ssh, at(0));
    assert_eq!(asked, Ok(ASK));
    let first = guest(&mut mini.gate);
    mini.gate.left(first);
    let asked = visit(&mut mini.gate, &someone(), own(&binding()), at(0));
    assert_eq!(asked, Ok(ASK));
    // Five in all, however they came.
    assert_eq!(hello_only(&mut mini.gate, Way::Ssh, at(0)), later);
}

#[test]
fn it_is_known_until_when_nobody_new_may_ask() {
    let mut mini = Machine::sharing(true);
    mini.gate.set_looking(true);
    let full = |mini: &Machine, now| mini.gate.full_until(at(now));
    let time = TRIES_TIME.as_secs();
    for one in 0..MAX_STRANGER_TRIES as u64 {
        assert_eq!(full(&mini, one), None);
        hello_only(&mut mini.gate, direct(&binding()), at(one));
    }
    // With the first of them there is room for one again.
    assert_eq!(full(&mini, 10), Some(at(time).steady));
    let first = MAX_STRANGER_TRIES as u64;
    for one in first..MAX_TRIES as u64 {
        hello_only(&mut mini.gate, Way::Ssh, at(one));
    }
    assert_eq!(full(&mini, 10), Some(at(time).steady));
    assert_eq!(full(&mini, time - 1), Some(at(time).steady));
    assert_eq!(full(&mini, time), None);
    let step = hello_only(&mut mini.gate, direct(&binding()), at(time));
    assert!(matches!(step, Step::Send(_)));
    assert_eq!(full(&mini, time), Some(at(time + 1).steady));

    // Over SSH alone, and after a no.
    let mut mini = Machine::sharing(true);
    for one in 0..MAX_TRIES as u64 {
        assert_eq!(full(&mini, one), None);
        hello_only(&mut mini.gate, Way::Ssh, at(one));
    }
    assert_eq!(full(&mini, 10), Some(at(time).steady));
    let mut mini = Machine::sharing(true);
    assert_eq!(visit(&mut mini.gate, &someone(), Way::Ssh, at(0)), Ok(ASK));
    press(&mut mini.gate, false, at(3));
    assert_eq!(full(&mini, 12), Some(at(13).steady));
    assert_eq!(full(&mini, 13), None);
}

/// A device that is known isn't slowed down by somebody else's tries, nor counted.
#[test]
fn a_known_device_needs_no_try() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    for _ in 0..2 * MAX_TRIES {
        let known = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
        assert_eq!(known, Ok(welcome(&mac, DeviceKind::Mac)));
    }
    let new = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(new, Ok(ASK));
}

#[test]
fn each_no_makes_the_next_one_wait_longer() {
    let mut gate = Machine::sharing(true).gate;
    let ask = |gate: &mut Gate, now| visit(gate, &someone(), Way::Ssh, at(now));
    // The pauses are seen one after the other, long enough apart that the tries don't matter.
    let pauses = [10, 20, 40, 80, 160, 300, 300, 300];
    for (now, pause) in (0..).step_by(1_000).zip(pauses) {
        assert_eq!(ask(&mut gate, now), Ok(ASK));
        let (_, step) = press(&mut gate, false, at(now));
        assert_eq!(step, Step::Refuse(Refusal::Denied));
        let early = ask(&mut gate, now + pause - 1);
        assert_eq!(early, Err(Refusal::TryLater), "{pause}");
        assert_eq!(ask(&mut gate, now + pause), Ok(ASK), "{pause}");
        let guest = gate.asking().unwrap().guest;
        gate.left(guest);
    }
    assert_eq!(ask(&mut gate, 9_000), Ok(ASK));
    press(&mut gate, true, at(9_000));
    // From the beginning again.
    assert_eq!(ask(&mut gate, 9_000), Ok(ASK));
    press(&mut gate, false, at(9_000));
    assert_eq!(ask(&mut gate, 9_009), Err(Refusal::TryLater));
    assert_eq!(ask(&mut gate, 9_010), Ok(ASK));
}

#[test]
fn one_question_at_a_time() {
    let (mut mini, mac) = (Machine::new(), someone());
    let visit_one = visit_as(
        &mut mini.gate,
        &mac,
        DeviceKind::Mac,
        direct(&binding()),
        at(0),
    );
    let (mut visitor, _) = visit_one.unwrap();
    let another = visit(&mut mini.gate, &someone(), direct(&binding()), at(0));
    assert_eq!(another, Err(Refusal::TryLater));
    assert_eq!(mini.gate.asking().unwrap().device, mac.id());
    // The one that waits says something else meanwhile: nothing happens.
    let hello = visitor.device.hello();
    let step = mini.gate.hear(&mut visitor.guest, &hello, None, at(1));
    assert_eq!(step, Step::Nothing);
    // Also while the first one's own person hasn't said yes yet.
    press(&mut mini.gate, true, at(1));
    let another = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(another, Err(Refusal::TryLater));
    mini.gate.left(visitor.guest.number());
    let another = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(another, Ok(ASK));
}

#[test]
fn a_question_ends_by_itself() {
    for (way, why) in [
        (direct(&binding()), Refusal::Unanswered),
        (Way::Ssh, Refusal::Denied),
    ] {
        let mut gate = Machine::sharing(true).gate;
        gate.set_looking(true);
        assert_eq!(gate.deadline(), None);
        assert_eq!(visit(&mut gate, &someone(), way, at(0)), Ok(ASK));
        let (guest, code) = {
            let asking = gate.asking().unwrap();
            (asking.guest, asking.code.clone())
        };
        assert_eq!(gate.deadline(), Some(at(300).steady));
        assert_eq!(gate.tick(at(299)), (None, Next::Nothing));
        assert_eq!(gate.tick(at(300)), (Some((guest, why)), Next::Nothing));
        assert_eq!(gate.deadline(), None);
        assert_eq!(gate.answer(true, &code, at(300)), None, "too late");
        assert!(gate.devices().is_empty());
    }
}

// Those who were allowed

#[test]
fn an_allowed_device_comes_in_without_a_question() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    assert!(mini.gate.is_sharing());
    mini.restart();
    let mac_in = Ok(welcome(&mac, DeviceKind::Mac));
    assert_eq!(
        visit(&mut mini.gate, &mac, direct(&binding()), at(50)),
        mac_in
    );
    let known = &mini.gate.devices()[0];
    assert_eq!(
        (known.allowed_at, known.last_seen),
        (at(0).unix, at(50).unix)
    );
    assert!(known.is_direct && !known.is_unconfirmed);
    mini.gate.last_heard(mac.id(), at(60).unix);
    assert_eq!(mini.gate.devices()[0].last_seen, at(60).unix);
    // Sharing off: nobody comes in, and with the page open the person is asked.
    mini.gate.stop_sharing();
    assert_eq!(
        visit(&mut mini.gate, &mac, Way::Ssh, at(70)),
        Err(Refusal::SharingOff)
    );
    let refused = visit(&mut mini.gate, &mac, direct(&binding()), at(70));
    assert_eq!(refused, Err(Refusal::NotLooking));
    mini.gate.set_looking(true);
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(70));
    assert_eq!(asked, Ok(ASK));
}

#[test]
fn a_removed_device_is_out() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.set_looking(false);
    mini.gate.remove(mac.id());
    let refused = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
    assert_eq!(refused, Err(Refusal::NotLooking));
    assert_eq!(visit(&mut mini.gate, &mac, Way::Ssh, at(1)), Ok(ASK));
}

/// The list is a file that other programs of this user can write. Without this machine's own word it lets nobody in.
#[test]
fn a_list_somebody_else_wrote_lets_nobody_in() {
    let (mut mini, mac, phone) = (Machine::new(), someone(), someone());
    connected(&mut mini, &mac, at(0));
    visit_as(
        &mut mini.gate,
        &phone,
        DeviceKind::Phone,
        direct(&binding()),
        at(1),
    )
    .unwrap();
    press(&mut mini.gate, true, at(1));
    let [real, real_phone] = mini.gate.devices() else {
        panic!("{:?}", mini.gate.devices())
    };
    let stranger = someone();
    let of = |identity: &Identity, voucher: &str| Allowed {
        id: identity.id().into(),
        voucher: voucher.into(),
        ..real.clone()
    };
    let as_mac = Allowed {
        kind: DeviceKind::Mac,
        ..real_phone.clone()
    };
    let own_word = stranger.voucher(stranger.id(), DeviceKind::Mac);
    for (who, forged) in [
        (&stranger, of(&stranger, "")),
        (&stranger, of(&stranger, &real.voucher)),
        (&stranger, of(&stranger, &own_word)),
        (&phone, as_mac),
    ] {
        let mut gate = Gate::new(mini.identity.clone(), "Mini", vec![forged], true);
        assert_eq!(visit(&mut gate, who, Way::Ssh, at(0)), Ok(ASK));
        let mut gate = Gate::new(mini.identity.clone(), "Mini", gate.devices().to_vec(), true);
        let refused = visit(&mut gate, who, direct(&binding()), at(0));
        assert_eq!(refused, Err(Refusal::NotLooking));
    }
}

#[test]
fn a_phone_stays_a_phone() {
    let (mut mini, phone) = (Machine::new(), someone());
    let kind = DeviceKind::Phone;
    visit_as(&mut mini.gate, &phone, kind, direct(&binding()), at(0)).unwrap();
    let (_, step) = press(&mut mini.gate, true, at(0));
    assert_eq!(step, welcome(&phone, kind));
    // Nobody presses anything on this machine for a phone: it only opens this one.
    let device = &mini.gate.devices()[0];
    assert!(mini.gate.is_sharing() && !device.is_unconfirmed);
    assert_eq!(device.kind, kind);
    // It says it is a Mac now.
    let again = visit(&mut mini.gate, &phone, direct(&binding()), at(1));
    assert_eq!(again, Ok(welcome(&phone, kind)));
}

/// Two greetings on one line: what the first one proved holds for the second.
#[test]
fn a_line_that_is_somebodys_lets_nobody_else_in() {
    let (mut mini, mac, other) = (Machine::new(), someone(), someone());
    connected(&mut mini, &mac, at(0));
    connected(&mut mini, &other, at(1));
    for (who, answer) in [
        (&mac, welcome(&mac, DeviceKind::Mac)),
        (&other, Step::Refuse(Refusal::WrongProof)),
    ] {
        let (mut visitor, proof) = halfway(&mut mini.gate, who, direct(&binding()));
        // Proved while the greeting went on.
        let peer = Some(mac.id());
        let step = mini.gate.hear(&mut visitor.guest, &proof, peer, at(0));
        assert_eq!(step, answer);
    }
}

/// Nothing is kept until both people said yes.
#[test]
fn half_a_yes_is_forgotten() {
    let (mut mini, mac) = (Machine::new(), someone());
    let ask = |mini: &mut Machine, now| {
        assert_eq!(
            visit(&mut mini.gate, &mac, direct(&binding()), now),
            Ok(ASK)
        );
        press(&mut mini.gate, true, now).0
    };
    let guest = ask(&mut mini, at(0));
    assert!(mini.gate.devices()[0].is_unconfirmed && !mini.gate.is_sharing());
    mini.gate.left(guest + 1);
    assert_eq!(mini.gate.devices().len(), 1, "somebody else left");
    mini.gate.left(guest);
    assert!(mini.gate.devices().is_empty());
    // Aere ended in between.
    ask(&mut mini, at(1));
    mini.restart();
    assert!(mini.gate.devices().is_empty() && !mini.gate.is_sharing());
}

// Both ways

struct Two {
    mac: Machine,
    mini: Machine,
    line: u64,
    guest: u64,
    code: String,
    welcome: DeviceStep,
}

/// The person pressed Connect on `mac`; both machines show digits.
fn asks(mut mac: Machine, mut mini: Machine) -> Two {
    let sign = sign_of(mini.id());
    let (line, before) = mac.gate.connect(Some(sign), at(0));
    assert_eq!(before, Next::Nothing);
    assert_eq!(*mac.gate.pairing(), Pairing::Reaching);
    let (kind, way) = (DeviceKind::Mac, direct(&binding()));
    let visit = visit_as(&mut mini.gate, &mac.identity, kind, way, at(0));
    let (mut visitor, step) = visit.unwrap();
    assert_eq!(step, ASK);
    let code = mini.gate.asking().unwrap().code.clone();
    let shown = visitor
        .device
        .receive(&Greeting::Waiting { code: code.clone() });
    assert_eq!(mac.gate.reached(line, &shown, at(0)), Next::Nothing);
    let asks = Pairing::Asks {
        code: code.clone(),
        said_yes: false,
    };
    assert_eq!(*mac.gate.pairing(), asks);
    let welcome = visitor
        .device
        .receive(&Greeting::Welcome { app: "1".into() });
    Two {
        guest: visitor.guest.number(),
        line,
        mac,
        mini,
        code,
        welcome,
    }
}

#[test]
fn both_people_say_yes_and_both_machines_open_each_other() {
    for mac_is_first in [true, false] {
        let mut two = asks(Machine::new(), Machine::new());
        let other = if two.code == "000 000" {
            "000 001"
        } else {
            "000 000"
        };
        assert_eq!(two.mac.gate.say_yes(other, at(0)), Next::Nothing);
        if mac_is_first {
            assert_eq!(two.mac.gate.say_yes(&two.code, at(0)), Next::Nothing);
        }
        let answer = two.mini.gate.answer(true, &two.code, at(5));
        let mac_in = welcome(&two.mac.identity, DeviceKind::Mac);
        assert_eq!(answer, Some((two.guest, mac_in)));
        let next = two.mac.gate.reached(two.line, &two.welcome, at(5));
        let last = if mac_is_first {
            next
        } else {
            assert_eq!(next, Next::Nothing);
            two.mac.gate.say_yes(&two.code, at(0))
        };
        assert_eq!(last, Next::CheckItIsThere);
        assert!(two.mac.gate.devices().is_empty(), "not before it answered");
        let host = two.mini.id().to_owned();
        assert_eq!(
            two.mac.gate.is_there(two.line, true, at(6)),
            Next::Done { host, asked: None }
        );
        two.mini.gate.is_mutual(two.guest, at(0));
        assert_eq!(*two.mac.gate.pairing(), Pairing::Idle);
        assert_eq!(two.mac.gate.deadline(), None);
        // Each lets the other in from now on, after a restart too.
        let Two {
            mut mac, mut mini, ..
        } = two;
        let ids = (mac.identity.clone(), mini.identity.clone());
        for (host, device) in [(&mut mini, &ids.0), (&mut mac, &ids.1)] {
            host.restart();
            assert!(host.gate.is_sharing());
            let step = visit(&mut host.gate, device, direct(&binding()), at(7));
            assert_eq!(step, Ok(welcome(device, DeviceKind::Mac)));
        }
    }
}

/// Its person said yes already and would have this machine in the list for nothing.
#[test]
fn the_other_machine_is_told_when_nothing_comes_of_it() {
    type End = fn(&mut Gate) -> Next;
    let ends: [(End, Option<Refusal>); 3] = [
        (|gate| gate.cancel(), None),
        (|gate| gate.tick(at(305)).1, Some(Refusal::Unanswered)),
        (|gate| gate.connect(None, at(0)).1, None),
    ];
    for (end, why) in ends {
        let mut two = asks(Machine::new(), Machine::new());
        assert_eq!(two.mac.gate.deadline(), Some(at(305).steady));
        assert_eq!(end(&mut two.mac.gate), Next::Leave(why), "before its yes");
        let mut two = asks(Machine::new(), Machine::new());
        two.mac.gate.reached(two.line, &two.welcome, at(5));
        assert_eq!(end(&mut two.mac.gate), Next::ForgetMe(why), "after its yes");
        assert!(two.mac.gate.devices().is_empty() && !two.mac.gate.is_sharing());
        assert_eq!(two.mac.gate.say_yes(&two.code, at(0)), Next::Nothing);
    }
}

#[test]
fn a_machine_that_fell_asleep_isnt_kept() {
    let mut two = asks(Machine::new(), Machine::new());
    two.mac.gate.say_yes(&two.code, at(0));
    two.mac.gate.reached(two.line, &two.welcome, at(5));
    let next = two.mac.gate.is_there(two.line, false, at(6));
    assert_eq!(next, Next::Lost);
    assert!(two.mac.gate.devices().is_empty());
    let late = two.mac.gate.is_there(two.line, true, at(7));
    assert_eq!(late, Next::Leave(None));
    assert!(two.mac.gate.devices().is_empty() && !two.mac.gate.is_sharing());
}

#[test]
fn no_or_a_broken_greeting_ends_it() {
    for (step, why) in [
        (DeviceStep::Refused(Refusal::Denied), Refusal::Denied),
        (
            DeviceStep::OtherHost { name: "x".into() },
            Refusal::WrongProof,
        ),
    ] {
        let mut two = asks(Machine::new(), Machine::new());
        let next = two.mac.gate.reached(two.line, &step, at(1));
        assert_eq!(next, Next::Leave(Some(why)));
        assert_eq!(*two.mac.gate.pairing(), Pairing::Idle);
        assert_eq!(
            two.mac.gate.reached(two.line, &two.welcome, at(1)),
            Next::Leave(None)
        );
    }
}

/// The one that answers isn't the one that was found.
#[test]
fn another_machine_at_that_address_is_refused() {
    let mut two = asks(Machine::new(), Machine::new());
    let DeviceStep::Welcome { name, app, .. } = two.welcome else {
        panic!("{:?}", two.welcome)
    };
    let step = DeviceStep::Welcome {
        host: someone().id().into(),
        name,
        app,
    };
    let next = two.mac.gate.reached(two.line, &step, at(1));
    assert_eq!(next, Next::Leave(Some(Refusal::WrongProof)));
}

/// A machine that lets this one in at once, while nobody here has ever seen its digits, could be anyone.
#[test]
fn an_unknown_machine_that_says_welcome_has_to_show_digits() {
    let (mut mac, mini) = (Machine::new(), Machine::new());
    let step = DeviceStep::Welcome {
        host: mini.id().into(),
        name: "Mini".into(),
        app: "1".into(),
    };
    let (line, _) = mac.gate.connect(None, at(0));
    let Next::AskAgain { line: new } = mac.gate.reached(line, &step, at(0)) else {
        panic!("{:?}", mac.gate.pairing())
    };
    // What still comes on the line before is nothing any more.
    assert_eq!(mac.gate.reached(line, &step, at(1)), Next::Leave(None));
    assert_eq!(*mac.gate.pairing(), Pairing::Reaching);
    let again = mac.gate.reached(new, &step, at(1));
    assert_eq!(again, Next::Leave(Some(Refusal::WrongProof)));

    // One that is known here is connected without any.
    let (mut mac, mini) = (Machine::new(), Machine::new());
    connected(&mut mac, &mini.identity, at(0));
    let DeviceStep::Welcome { name, app, .. } = step else {
        panic!()
    };
    let step = DeviceStep::Welcome {
        host: mini.id().into(),
        name,
        app,
    };
    let (line, _) = mac.gate.connect(None, at(0));
    let next = mac.gate.reached(line, &step, at(1));
    assert_eq!(next, Next::CheckItIsThere);
}

/// It said that it doesn't know this one any more: both people see digits, once.
#[test]
fn a_known_device_can_ask_to_be_asked_about() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, at(1));
    // Nothing came of it: it is known as it was before.
    mini.gate.left(guest);
    let known = visit(&mut mini.gate, &mac, direct(&binding()), at(2));
    assert_eq!(known, Ok(welcome(&mac, DeviceKind::Mac)));
}

/// Both people press Connect at once. One question is enough: the machine with the lower key goes on.
#[test]
fn both_press_connect_at_once() {
    let (mut low, mut high) = (Machine::new(), Machine::new());
    if low.id() > high.id() {
        std::mem::swap(&mut low, &mut high);
    }
    low.gate.connect(Some(sign_of(high.id())), at(0));
    high.gate.connect(Some(sign_of(low.id())), at(0));
    let refused = visit(&mut low.gate, &high.identity, direct(&binding()), at(0));
    assert_eq!(refused, Err(Refusal::TryLater));
    let asked = visit(&mut high.gate, &low.identity, direct(&binding()), at(0));
    assert_eq!(asked, Ok(Step::Ask { gave_way: true }));
    assert_eq!(*high.gate.pairing(), Pairing::Idle);
    assert_eq!(*low.gate.pairing(), Pairing::Reaching);
}

/// The other one's question came up here first; then this one's own greeting is told to try later, and that is no trouble.
#[test]
fn the_question_that_is_up_already_goes_on() {
    let (mut low, high) = (Machine::new(), Machine::new());
    let asked = visit(&mut low.gate, &high.identity, direct(&binding()), at(0));
    assert_eq!(asked, Ok(ASK));
    let later = DeviceStep::Refused(Refusal::TryLater);
    let (line, _) = low.gate.connect(Some(sign_of(high.id())), at(0));
    let next = low.gate.reached(line, &later, at(0));
    assert_eq!(next, Next::Leave(None));
    let (line, _) = low.gate.connect(Some(sign_of(someone().id())), at(0));
    let next = low.gate.reached(line, &later, at(0));
    assert_eq!(next, Next::Leave(Some(Refusal::TryLater)));
    assert!(low.gate.asking().is_some());
}

// More of the rules, each on its own

/// The guest and its device after the hello was answered.
fn halfway(gate: &mut Gate, identity: &Arc<Identity>, way: Way) -> (Visitor, Greeting) {
    let line = match &way {
        Way::Ssh => None,
        Way::Direct { binding, .. } => Some(binding.clone()),
    };
    let mut guest = gate.guest(way).unwrap();
    let mut device = DeviceHandshake::new(identity.clone(), "MacBook", DeviceKind::Mac, None, line);
    let Step::Send(challenge) = gate.hear(&mut guest, &device.hello(), None, at(0)) else {
        panic!("the hello is refused")
    };
    let DeviceStep::Send(proof) = device.receive(&challenge) else {
        panic!("the challenge is refused")
    };
    // It has shown its bytes: with another challenge now the host could choose the digits.
    let wrong = DeviceStep::Refused(Refusal::WrongProof);
    assert_eq!(device.receive(&challenge), wrong);
    (Visitor { guest, device }, proof)
}

#[test]
fn a_proof_counts_once() {
    let wrong = Step::Refuse(Refusal::WrongProof);
    let mut mini = Machine::new();
    let mac = someone();
    connected(&mut mini, &mac, at(0));
    let (mut visitor, proof) = halfway(&mut mini.gate, &mac, direct(&binding()));
    let step = mini.gate.hear(&mut visitor.guest, &proof, None, at(0));
    assert_eq!(step, welcome(&mac, DeviceKind::Mac));
    assert_eq!(
        mini.gate.hear(&mut visitor.guest, &proof, None, at(0)),
        wrong
    );
    // Nor is there a second one after a wrong one.
    let (mut visitor, proof) = halfway(&mut mini.gate, &mac, direct(&binding()));
    let Greeting::Prove { nonce, .. } = &proof else {
        panic!()
    };
    let signature = String::new();
    let nonce = nonce.clone();
    let bad = Greeting::Prove { signature, nonce };
    assert_eq!(mini.gate.hear(&mut visitor.guest, &bad, None, at(0)), wrong);
    assert_eq!(
        mini.gate.hear(&mut visitor.guest, &proof, None, at(0)),
        wrong
    );
}

#[test]
fn a_hello_that_isnt_one_is_refused() {
    let line = binding();
    let hello = DeviceHandshake::new(someone(), "x", DeviceKind::Mac, None, Some(line.clone()));
    let changes: [fn(&mut Greeting); 4] = [
        |hello| {
            if let Greeting::Hello { device, .. } = hello {
                *device = "x".into()
            }
        },
        |hello| {
            if let Greeting::Hello { sealed, .. } = hello {
                *sealed = "x".into()
            }
        },
        |hello| {
            if let Greeting::Hello { kind, .. } = hello {
                *kind = Some(String::new())
            }
        },
        |hello| {
            if let Greeting::Hello {
                oldest, version, ..
            } = hello
            {
                *oldest = 3;
                *version = 3
            }
        },
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let mut mini = Machine::new();
        let mut guest = mini.gate.guest(direct(&line)).unwrap();
        let mut hello = hello.hello();
        change(&mut hello);
        let why = [
            Refusal::WrongProof,
            Refusal::WrongProof,
            Refusal::WrongProof,
            Refusal::HostIsOlder,
        ][index];
        assert_eq!(
            mini.gate.hear(&mut guest, &hello, None, at(0)),
            Step::Refuse(why),
            "{index}"
        );
    }
}

#[test]
fn a_refusal_is_passed_on() {
    let mut device = DeviceHandshake::new(someone(), "x", DeviceKind::Mac, None, None);
    let why = Refusal::SharingOff;
    assert_eq!(
        device.receive(&Greeting::Refused { why }),
        DeviceStep::Refused(why)
    );
}

/// 25 pairs of tries in five minutes, one chance in 40,000: the numbers are the rule.
#[test]
fn the_limits_that_the_digits_rest_on() {
    assert_eq!((MAX_TRIES, MAX_STRANGER_TRIES), (5, 3));
    assert_eq!(MAX_UNASKED_NOES, 3);
    let five_minutes = Duration::from_secs(300);
    assert_eq!((TRIES_TIME, ANSWER_TIME), (five_minutes, five_minutes));
    assert_eq!(GREETING_TIME, Duration::from_secs(20));
}

/// Refused before a word is said, and before this machine says its name.
#[test]
fn nothing_is_said_to_whoever_may_not_come() {
    let mut mini = Machine::sharing(false);
    assert_eq!(mini.gate.guest(Way::Ssh).err(), Some(Refusal::SharingOff));
    let line = binding();
    assert_eq!(
        mini.gate.guest(direct(&line)).err(),
        Some(Refusal::NotLooking)
    );
    let hello = |gate: &mut Gate, way, identity: &Arc<Identity>| {
        let mut guest = gate.guest(way).unwrap();
        let hello =
            DeviceHandshake::new(identity.clone(), "x", DeviceKind::Mac, None, None).hello();
        gate.hear(&mut guest, &hello, None, at(1))
    };
    let not_looking = Step::Refuse(Refusal::NotLooking);
    // Sharing, and somebody unknown; more often than there are tries, and none is counted.
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.set_looking(false);
    for _ in 0..=MAX_TRIES {
        let answer = hello(&mut mini.gate, direct(&line), &someone());
        assert_eq!(answer, not_looking);
    }
    mini.gate.set_looking(true);
    let asked = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    // Known, but sharing is off, and it comes by itself.
    mini.gate.stop_sharing();
    let way = Way::Direct {
        binding: line,
        is_to_connect: false,
        own_machine: Some("sams-mini".into()),
    };
    assert_eq!(hello(&mut mini.gate, way, &mac), not_looking);
}

#[test]
fn what_changes_while_a_greeting_goes_on_counts() {
    type Change = fn(&mut Gate, &str);
    let changes: [(Way, Change, Refusal); 4] = [
        (
            Way::Ssh,
            |gate, _| drop(gate.stop_sharing()),
            Refusal::SharingOff,
        ),
        // It was known when it began, so its try wasn't counted.
        (
            direct(&binding()),
            |gate, mac| gate.remove(mac),
            Refusal::TryLater,
        ),
        (
            direct(&binding()),
            |gate, mac| gate.ask_again(mac),
            Refusal::TryLater,
        ),
        (
            direct(&binding()),
            |gate, _| {
                gate.stop_sharing();
                gate.set_looking(false);
            },
            Refusal::NotLooking,
        ),
    ];
    for (way, change, why) in changes {
        let (mut mini, mac) = (Machine::new(), someone());
        connected(&mut mini, &mac, at(0));
        let (mut visitor, proof) = halfway(&mut mini.gate, &mac, way);
        change(&mut mini.gate, mac.id());
        let step = mini.gate.hear(&mut visitor.guest, &proof, None, at(0));
        assert_eq!(step, Step::Refuse(why));
    }
}

#[test]
fn a_known_device_says_what_it_is_called_now() {
    let (mut mini, mac) = (Machine::sharing(true), someone());
    assert_eq!(visit(&mut mini.gate, &mac, Way::Ssh, at(0)), Ok(ASK));
    press(&mut mini.gate, true, at(0));
    let known = mini.gate.devices()[0].clone();
    assert_eq!((&*known.name, known.is_direct), ("MacBook", false));
    let mut old = known;
    old.name = "Old".into();
    let mut gate = Gate::new(mini.identity.clone(), "Mini", vec![old], true);
    for (way, is_direct) in [
        (Way::Ssh, false),
        (direct(&binding()), true),
        (Way::Ssh, true),
    ] {
        assert_eq!(
            visit(&mut gate, &mac, way, at(1)),
            Ok(welcome(&mac, DeviceKind::Mac))
        );
        let known = &gate.devices()[0];
        assert_eq!((&*known.name, known.is_direct), ("MacBook", is_direct));
    }
    // It was allowed as a Mac: saying it is a phone now gets it nothing that only a phone may.
    let phone = visit_as(&mut gate, &mac, DeviceKind::Phone, Way::Ssh, at(1));
    assert_eq!(phone.unwrap().1, welcome(&mac, DeviceKind::Mac));
    assert_eq!(gate.devices()[0].kind, DeviceKind::Mac);
    // Later wins, and for this one alone.
    gate.last_heard(someone().id(), at(99).unix);
    gate.last_heard(mac.id(), at(0).unix);
    assert_eq!(gate.devices()[0].last_seen, at(1).unix);
}

/// Somebody else who is refused and leaves takes nobody's question away.
#[test]
fn only_the_one_that_asks_ends_its_question() {
    let mut mini = Machine::new();
    let mac = someone();
    assert_eq!(
        visit(&mut mini.gate, &mac, direct(&binding()), at(0)),
        Ok(ASK)
    );
    let other = mini.gate.guest(direct(&binding())).unwrap();
    mini.gate.left(other.number());
    assert_eq!(mini.gate.asking().unwrap().device, mac.id());
    // Allowed, its own yes missing: somebody else's doesn't count for it.
    press(&mut mini.gate, true, at(0));
    mini.gate.is_mutual(other.number(), at(0));
    assert!(mini.gate.devices()[0].is_unconfirmed && !mini.gate.is_sharing());
    // Removed meanwhile: the next one may ask.
    mini.gate.remove(mac.id());
    let next = visit(&mut mini.gate, &someone(), direct(&binding()), at(0));
    assert_eq!(next, Ok(ASK));
}

#[test]
fn one_that_isnt_confirmed_doesnt_come_in_twice() {
    let (mut mini, known, mac) = (Machine::new(), someone(), someone());
    connected(&mut mini, &known, at(0));
    assert_eq!(
        visit(&mut mini.gate, &mac, direct(&binding()), at(0)),
        Ok(ASK)
    );
    press(&mut mini.gate, true, at(0));
    for way in [Way::Ssh, direct(&binding())] {
        let again = visit(&mut mini.gate, &mac, way, at(1));
        assert_eq!(again, Err(Refusal::TryLater));
    }
}

/// A question with the page open isn't one that nobody expected.
#[test]
fn noes_with_the_page_open_dont_count_against_it() {
    let (mut mini, mac) = (Machine::new(), someone());
    for no in 0..=MAX_UNASKED_NOES as u64 {
        let now = at(no * 1_000);
        mini.gate.set_looking(true);
        assert_eq!(visit(&mut mini.gate, &mac, own(&binding()), now), Ok(ASK));
        assert_eq!(mini.gate.asking().unwrap().unasked_from, None);
        mini.gate.set_looking(false);
        press(&mut mini.gate, false, now);
    }
    let ask = |gate: &mut Gate, seconds| visit(gate, &mac, own(&binding()), at(seconds));
    // Two without it, then a yes: from the beginning.
    for seconds in [10_000, 11_000] {
        assert_eq!(ask(&mut mini.gate, seconds), Ok(ASK));
        press(&mut mini.gate, false, at(seconds));
    }
    assert_eq!(ask(&mut mini.gate, 12_000), Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, at(12_000));
    mini.gate.left(guest);
    for seconds in [13_000, 14_000, 15_000] {
        assert_eq!(ask(&mut mini.gate, seconds), Ok(ASK));
        press(&mut mini.gate, false, at(seconds));
        // Closing the page that wasn't open changes nothing.
        mini.gate.set_looking(false);
    }
    assert_eq!(ask(&mut mini.gate, 16_000), Err(Refusal::NotLooking));
}

/// Over SSH it was let in by the system: only its direct line is asked about again.
#[test]
fn asked_again_only_on_a_direct_line_and_kept_once() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    let ssh = visit(&mut mini.gate, &mac, Way::Ssh, at(1));
    assert_eq!(ssh, Ok(welcome(&mac, DeviceKind::Mac)));
    // Sharing off: the person is asked. Half a yes changes nothing, and a whole one leaves a single entry.
    mini.gate.stop_sharing();
    mini.gate.set_looking(true);
    assert_eq!(
        visit(&mut mini.gate, &mac, direct(&binding()), at(1)),
        Ok(ASK)
    );
    let (guest, _) = press(&mut mini.gate, true, at(1));
    assert!(mini.gate.is_still_allowed(mac.id()) && !mini.gate.is_sharing());
    mini.gate.left(guest);
    assert_eq!(mini.gate.devices().len(), 1);
    assert!(!mini.gate.is_still_allowed(mac.id()) && !mini.gate.is_sharing());
    assert_eq!(
        visit(&mut mini.gate, &mac, direct(&binding()), at(2)),
        Ok(ASK)
    );
    let (guest, _) = press(&mut mini.gate, true, at(2));
    mini.gate.is_mutual(guest, at(2));
    assert_eq!(mini.gate.devices().len(), 1);
    assert!(mini.gate.is_still_allowed(mac.id()) && mini.gate.is_sharing());
}

#[test]
fn a_late_answer_over_ssh_is_a_no_and_a_direct_one_isnt() {
    for (way, next) in [
        (Way::Ssh, Err(Refusal::TryLater)),
        (direct(&binding()), Ok(ASK)),
    ] {
        let mut gate = Machine::sharing(true).gate;
        gate.set_looking(true);
        assert_eq!(visit(&mut gate, &someone(), way, at(0)), Ok(ASK));
        gate.tick(at(300));
        assert_eq!(visit(&mut gate, &someone(), Way::Ssh, at(301)), next);
    }
}

/// The list is a file that other programs can write: what is in it connects no machine without digits.
#[test]
fn a_forged_entry_doesnt_replace_the_digits() {
    let (mut mac, mini, phone) = (Machine::new(), Machine::new(), someone());
    connected(&mut mac, &mini.identity, at(0));
    let real = mac.gate.devices()[0].clone();
    // The key of a phone, which may do less: neither made a Mac here, nor connected to as one.
    let voucher = mac.identity.voucher(phone.id(), DeviceKind::Phone);
    let as_phone = Allowed {
        id: phone.id().into(),
        kind: DeviceKind::Phone,
        voucher: voucher.clone(),
        ..real.clone()
    };
    let mut gate = Gate::new(mac.identity.clone(), "Mac", vec![as_phone], true);
    let (line, _) = gate.connect(None, at(0));
    gate.reached(line, &DeviceStep::ShowCode("111 111".into()), at(0));
    gate.say_yes("111 111", at(0));
    let (host, name, app) = (phone.id().into(), "Mini".into(), "1".into());
    let next = gate.reached(line, &DeviceStep::Welcome { host, name, app }, at(1));
    assert_eq!(next, Next::Leave(Some(Refusal::WrongProof)));
    assert_eq!(gate.devices()[0].kind, DeviceKind::Phone);

    let stranger = someone();
    let forged = [
        Allowed {
            id: stranger.id().into(),
            ..real.clone()
        },
        Allowed {
            id: phone.id().into(),
            voucher,
            ..real
        },
    ];
    for one in forged {
        let host = one.id.clone();
        let mut gate = Gate::new(mac.identity.clone(), "Mac", vec![one], true);
        let (line, _) = gate.connect(None, at(0));
        let (name, app) = ("Mini".into(), "1".into());
        let step = DeviceStep::Welcome { host, name, app };
        let next = gate.reached(line, &step, at(1));
        assert!(matches!(next, Next::AskAgain { .. }), "{next:?}");
    }
    // Allowed here and not confirmed yet.
    let (mut mac, mini) = (Machine::new(), Machine::new());
    let asked = visit(&mut mac.gate, &mini.identity, direct(&binding()), at(0));
    assert_eq!(asked, Ok(ASK));
    press(&mut mac.gate, true, at(0));
    let (line, _) = mac.gate.connect(None, at(0));
    let (host, name, app) = (mini.id().into(), "Mini".into(), "1".into());
    let step = DeviceStep::Welcome { host, name, app };
    let next = mac.gate.reached(line, &step, at(1));
    assert!(matches!(next, Next::AskAgain { .. }), "{next:?}");
}

#[test]
fn what_is_kept_of_a_machine_that_was_connected() {
    let mut two = asks(Machine::new(), Machine::new());
    two.mac.gate.say_yes(&two.code, at(0));
    // The digits are said again: neither the yes nor the time begins anew.
    let again = DeviceStep::ShowCode(two.code.clone());
    assert_eq!(
        two.mac.gate.reached(two.line, &again, at(100)),
        Next::Nothing
    );
    assert_eq!(two.mac.gate.deadline(), Some(at(305).steady));
    assert_eq!(
        two.mac.gate.reached(two.line, &two.welcome, at(5)),
        Next::CheckItIsThere
    );
    assert_eq!(
        two.mac.gate.reached(two.line, &two.welcome, at(5)),
        Next::Nothing,
        "twice"
    );
    two.mac.gate.is_there(two.line, true, at(6));
    let kept = &two.mac.gate.devices()[0];
    assert_eq!((&*kept.name, kept.is_direct), ("Mini", true));
    two.mini.gate.answer(true, &two.code, at(5));
    let kept = &two.mini.gate.devices()[0];
    assert_eq!((&*kept.name, kept.is_direct), ("MacBook", true));
}

#[test]
fn a_ping_that_is_never_answered_ends_too() {
    let mut two = asks(Machine::new(), Machine::new());
    two.mac.gate.say_yes(&two.code, at(0));
    two.mac.gate.reached(two.line, &two.welcome, at(5));
    let next = two.mac.gate.tick(at(305)).1;
    assert_eq!(next, Next::ForgetMe(Some(Refusal::Unanswered)));
}

#[test]
fn the_first_of_two_deadlines_counts() {
    let mut two = asks(Machine::new(), Machine::new());
    // Over SSH a third one may ask meanwhile: this one's own request goes on.
    two.mac.gate.start_sharing();
    assert_eq!(
        visit(&mut two.mac.gate, &someone(), Way::Ssh, at(1)),
        Ok(ASK)
    );
    assert!(matches!(two.mac.gate.pairing(), Pairing::Asks { .. }));
    assert_eq!(two.mac.gate.deadline(), Some(at(301).steady));
}

/// Found by its address, so its mark isn't known.
#[test]
fn try_later_from_an_unknown_machine_is_said() {
    let mut mac = Machine::new();
    let (line, _) = mac.gate.connect(None, at(0));
    let why = Refusal::TryLater;
    let next = mac.gate.reached(line, &DeviceStep::Refused(why), at(0));
    assert_eq!(next, Next::Leave(Some(why)));
}

/// Whether its key is lower or higher.
#[test]
fn a_third_machine_never_gets_in_between() {
    let mut three = [Machine::new(), Machine::new(), Machine::new()];
    three.sort_by(|a, b| a.id().cmp(b.id()));
    let [low, mut middle, high] = three;
    let target = sign_of(someone().id());
    for third in [&low, &high] {
        middle.gate.connect(Some(target.clone()), at(0));
        let asked = visit(&mut middle.gate, &third.identity, direct(&binding()), at(0));
        assert_eq!(asked, Err(Refusal::TryLater));
        assert_eq!(*middle.gate.pairing(), Pairing::Reaching);
    }
}

/// Known over SSH until now.
#[test]
fn a_known_device_connects_directly_from_now_on() {
    let (mut mini, mac) = (Machine::sharing(true), someone());
    assert_eq!(visit(&mut mini.gate, &mac, Way::Ssh, at(0)), Ok(ASK));
    press(&mut mini.gate, true, at(0));
    mini.gate.set_looking(true);
    mini.gate.ask_again(mac.id());
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, at(1));
    assert!(
        !mini.gate.devices()[0].is_direct,
        "not before its person said yes"
    );
    mini.gate.is_mutual(guest, at(0));
    assert!(mini.gate.devices()[0].is_direct);
}

/// Over SSH too: a program that got the person's login would otherwise begin until the digits are the ones another machine shows.
#[test]
fn tries_over_ssh_count_as_well() {
    let mut gate = Machine::sharing(true).gate;
    let begin = |gate: &mut Gate, way| {
        let mut guest = gate.guest(way).unwrap();
        let device = DeviceHandshake::new(someone(), "x", DeviceKind::Mac, None, None);
        matches!(
            gate.hear(&mut guest, &device.hello(), None, at(0)),
            Step::Send(_)
        )
    };
    for _ in 0..MAX_TRIES {
        assert!(begin(&mut gate, Way::Ssh));
    }
    assert!(!begin(&mut gate, Way::Ssh));
    let direct = visit(&mut gate, &someone(), own(&binding()), at(0));
    assert_eq!(direct, Err(Refusal::TryLater), "all ways in together");
}

/// Kept open, two of them would have the same digits some day.
#[test]
fn a_greeting_doesnt_wait_for_ever() {
    let time = GREETING_TIME.as_secs();
    for (seconds, answer) in [(time - 1, ASK), (time, Step::Refuse(Refusal::TryLater))] {
        let mut mini = Machine::new();
        let (mut visitor, proof) = halfway(&mut mini.gate, &someone(), direct(&binding()));
        let step = mini
            .gate
            .hear(&mut visitor.guest, &proof, None, at(seconds));
        assert_eq!(step, answer);
    }
}

#[test]
fn a_no_takes_a_known_device_out_of_the_list() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    press(&mut mini.gate, false, at(1));
    assert!(mini.gate.devices().is_empty() && !mini.gate.is_still_allowed(mac.id()));
}

/// Allowed over SSH since: what the direct line had to be asked about is answered.
#[test]
fn a_yes_ends_asking_again() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    mini.gate.remove(mac.id());
    assert_eq!(visit(&mut mini.gate, &mac, Way::Ssh, at(1)), Ok(ASK));
    press(&mut mini.gate, true, at(1));
    let known = visit(&mut mini.gate, &mac, direct(&binding()), at(2));
    assert_eq!(known, Ok(welcome(&mac, DeviceKind::Mac)));
}

#[test]
fn a_phone_is_asked_about_as_one_whatever_it_says_now() {
    let (mut mini, phone) = (Machine::new(), someone());
    let way = direct(&binding());
    visit_as(&mut mini.gate, &phone, DeviceKind::Phone, way, at(0)).unwrap();
    press(&mut mini.gate, true, at(0));
    mini.gate.ask_again(phone.id());
    let asked = visit(&mut mini.gate, &phone, direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    assert_eq!(mini.gate.asking().unwrap().kind, DeviceKind::Phone);
    let (_, step) = press(&mut mini.gate, true, at(1));
    assert_eq!(step, welcome(&phone, DeviceKind::Phone));
}

#[test]
fn an_answer_that_comes_too_late_is_none() {
    let mut mini = Machine::new();
    let asked = visit(&mut mini.gate, &someone(), direct(&binding()), at(0));
    assert_eq!(asked, Ok(ASK));
    let code = mini.gate.asking().unwrap().code.clone();
    // Nobody called `tick` yet.
    assert_eq!(mini.gate.answer(true, &code, at(300)), None);
    assert!(mini.gate.devices().is_empty());
    assert!(mini.gate.answer(true, &code, at(299)).is_some());
}

/// Its person never says yes, and it stays on the line.
#[test]
fn half_a_yes_has_an_end() {
    let (mut mini, mac) = (Machine::new(), someone());
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(0));
    assert_eq!(asked, Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, at(10));
    assert_eq!(mini.gate.unconfirmed(), Some(mac.id()));
    assert!(
        mini.gate.is_still_allowed(mac.id()),
        "its person may say yes"
    );
    assert_eq!(mini.gate.deadline(), Some(at(315).steady));
    assert_eq!(mini.gate.tick(at(314)), (None, Next::Nothing));
    let late = Some((guest, Refusal::Unanswered));
    assert_eq!(mini.gate.tick(at(315)), (late, Next::Nothing));
    assert_eq!(mini.gate.deadline(), None);
    assert!(mini.gate.devices().is_empty() && !mini.gate.is_still_allowed(mac.id()));
}

#[test]
fn forgetting_goes_as_far_as_the_one_that_asks_for_it() {
    // Its person said no after the yes here: nothing is left of it.
    let (mut mini, mac) = (Machine::new(), someone());
    let ask = |mini: &mut Machine, now| {
        let asked = visit(&mut mini.gate, &mac, direct(&binding()), now);
        assert_eq!(asked, Ok(ASK));
        press(&mut mini.gate, true, now).0
    };
    let guest = ask(&mut mini, at(0));
    mini.gate.forget_me(guest, mac.id());
    assert!(mini.gate.devices().is_empty() && mini.gate.unconfirmed().is_none());
    // The same, but it was known before: that stays.
    connected(&mut mini, &mac, at(1));
    mini.gate.ask_again(mac.id());
    let guest = ask(&mut mini, at(2));
    mini.gate.forget_me(guest, mac.id());
    assert!(mini.gate.is_still_allowed(mac.id()));
    // It removed this machine.
    mini.gate.forget_me(guest, someone().id());
    assert!(mini.gate.is_still_allowed(mac.id()), "somebody else");
    mini.gate.forget_me(guest, mac.id());
    assert!(mini.gate.devices().is_empty());
    // Over SSH the person here allowed it, and only they take that back.
    assert_eq!(visit(&mut mini.gate, &mac, Way::Ssh, at(3)), Ok(ASK));
    let (guest, _) = press(&mut mini.gate, true, at(3));
    mini.gate.forget_me(guest, mac.id());
    assert!(mini.gate.is_still_allowed(mac.id()));
}

#[test]
fn no_sharing_ends_everything_that_goes_on() {
    // A question.
    let mut two = asks(Machine::new(), Machine::new());
    assert_eq!(two.mini.gate.stop_sharing(), Next::Nothing);
    assert_eq!(two.mini.gate.answer(true, &two.code, at(1)), None);
    // Half a yes.
    let mut two = asks(Machine::new(), Machine::new());
    two.mini.gate.answer(true, &two.code, at(1)).unwrap();
    assert_eq!(two.mini.gate.stop_sharing(), Next::Nothing);
    two.mini.gate.is_mutual(two.guest, at(0));
    assert!(two.mini.gate.devices().is_empty() && !two.mini.gate.is_sharing());
    // The machine that is being connected from here.
    assert_eq!(two.mac.gate.stop_sharing(), Next::Leave(None));
    assert_eq!(two.mac.gate.say_yes(&two.code, at(0)), Next::Nothing);
    let next = two.mac.gate.reached(two.line, &two.welcome, at(1));
    assert_eq!(next, Next::Leave(None));
    // One that is in.
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    assert!(mini.gate.is_still_allowed(mac.id()));
    mini.gate.stop_sharing();
    assert!(!mini.gate.is_still_allowed(mac.id()));
}

/// The person pressed Connect anew: a line from before says nothing about the machine they see now.
#[test]
fn what_an_old_line_says_doesnt_count() {
    let mut two = asks(Machine::new(), Machine::new());
    let old = two.line;
    let target = Some(sign_of(someone().id()));
    let (line, before) = two.mac.gate.connect(target, at(0));
    assert_eq!(before, Next::Leave(None));
    for step in [
        two.welcome,
        DeviceStep::ShowCode("111 111".into()),
        DeviceStep::Refused(Refusal::Denied),
    ] {
        assert_eq!(two.mac.gate.reached(old, &step, at(1)), Next::Leave(None));
        assert_eq!(*two.mac.gate.pairing(), Pairing::Reaching);
    }
    assert_eq!(two.mac.gate.is_there(old, true, at(1)), Next::Leave(None));
    assert_eq!(two.mac.gate.lost(old), Next::Leave(None));
    assert_eq!(*two.mac.gate.pairing(), Pairing::Reaching);
    // This one's own.
    assert_eq!(two.mac.gate.lost(line), Next::Lost);
    assert_eq!(*two.mac.gate.pairing(), Pairing::Idle);
}

/// Its own greeting, sent back to it over a line somebody else holds.
#[test]
fn a_machine_isnt_asked_about_itself() {
    let mut mini = Machine::new();
    let itself = mini.identity.clone();
    let refused = visit(&mut mini.gate, &itself, direct(&binding()), at(0));
    assert_eq!(refused, Err(Refusal::WrongProof));
}

/// Half a yes for one opens nothing to another that is in the list while sharing is off.
#[test]
fn half_a_yes_is_for_that_one_alone() {
    let (mut mini, old, new) = (Machine::new(), someone(), someone());
    connected(&mut mini, &old, at(0));
    mini.gate.stop_sharing();
    let asked = visit(&mut mini.gate, &new, direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    press(&mut mini.gate, true, at(1));
    assert!(mini.gate.is_still_allowed(new.id()));
    assert!(!mini.gate.is_still_allowed(old.id()));
}

#[test]
fn a_greeting_over_ssh_doesnt_wait_for_ever_either() {
    let mut mini = Machine::sharing(true);
    let (mut visitor, proof) = halfway(&mut mini.gate, &someone(), Way::Ssh);
    let late = at(GREETING_TIME.as_secs());
    let step = mini.gate.hear(&mut visitor.guest, &proof, None, late);
    assert_eq!(step, Step::Refuse(Refusal::TryLater));
}

#[test]
fn a_mac_isnt_a_phone_because_another_one_is() {
    let (mut mini, phone) = (Machine::new(), someone());
    let way = direct(&binding());
    visit_as(&mut mini.gate, &phone, DeviceKind::Phone, way, at(0)).unwrap();
    press(&mut mini.gate, true, at(0));
    let asked = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(asked, Ok(ASK));
    assert_eq!(mini.gate.asking().unwrap().kind, DeviceKind::Mac);
}

/// The person's yes is this machine's own word, whatever stood in the list before.
#[test]
fn a_yes_replaces_a_forged_entry() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    let mut forged = mini.gate.devices()[0].clone();
    forged.voucher = String::new();
    mini.gate = Gate::new(mini.identity.clone(), "Mini", vec![forged], true);
    mini.gate.set_looking(true);
    connected(&mut mini, &mac, at(1));
    let known = visit(&mut mini.gate, &mac, direct(&binding()), at(2));
    assert_eq!(known, Ok(welcome(&mac, DeviceKind::Mac)));
}

/// It had asked to be asked about, and then the person here connected it.
#[test]
fn connecting_it_from_here_ends_asking_again() {
    let (mut mac, mini) = (Machine::new(), Machine::new());
    connected(&mut mac, &mini.identity, at(0));
    mac.gate.ask_again(mini.id());
    let mut two = asks(mac, mini);
    two.mac.gate.say_yes(&two.code, at(0));
    two.mac.gate.reached(two.line, &two.welcome, at(5));
    two.mac.gate.is_there(two.line, true, at(6));
    let way = direct(&binding());
    let known = visit(&mut two.mac.gate, &two.mini.identity, way, at(7));
    assert_eq!(known, Ok(welcome(&two.mini.identity, DeviceKind::Mac)));
}

/// An answer to a ping that nobody asked for is no yes, and one on a line from before is none either.
#[test]
fn a_ping_replaces_nobodys_yes() {
    let mut two = asks(Machine::new(), Machine::new());
    let next = two.mac.gate.reached(two.line, &two.welcome, at(5));
    assert_eq!(next, Next::Nothing, "the person here hasn't said yes");
    let next = two.mac.gate.is_there(two.line, true, at(5));
    assert_eq!(next, Next::Leave(None));
    assert!(two.mac.gate.devices().is_empty());
    assert_eq!(two.mac.gate.say_yes(&two.code, at(0)), Next::CheckItIsThere);
    let next = two.mac.gate.is_there(two.line - 1, true, at(6));
    assert_eq!(next, Next::Leave(None));
    assert!(two.mac.gate.devices().is_empty());
}

/// It may say so on another of its connections, over SSH say.
#[test]
fn forget_me_counts_on_any_of_its_connections() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    assert_eq!(
        visit(&mut mini.gate, &mac, direct(&binding()), at(1)),
        Ok(ASK)
    );
    let (guest, _) = press(&mut mini.gate, true, at(1));
    mini.gate.forget_me(guest + 1, mac.id());
    assert!(mini.gate.devices().is_empty() && mini.gate.unconfirmed().is_none());
}

#[test]
fn a_machine_connected_from_here_isnt_forgotten_with_its_old_question() {
    let mut two = asks(Machine::new(), Machine::new());
    // Mini had asked here and was allowed; then it fell asleep, and its line still counts as open.
    let (mac, mini) = (&mut two.mac, &two.mini);
    mac.gate.cancel();
    assert_eq!(
        visit(&mut mac.gate, &mini.identity, direct(&binding()), at(0)),
        Ok(ASK)
    );
    let (guest, _) = press(&mut mac.gate, true, at(0));
    let (line, _) = mac.gate.connect(Some(sign_of(mini.id())), at(0));
    mac.gate
        .reached(line, &DeviceStep::ShowCode(two.code.clone()), at(20));
    mac.gate.say_yes(&two.code, at(0));
    mac.gate.reached(line, &two.welcome, at(21));
    assert!(matches!(
        mac.gate.is_there(line, true, at(22)),
        Next::Done { .. }
    ));
    assert_eq!(mac.gate.tick(at(305)).0, None);
    mac.gate.left(guest);
    assert!(mac.gate.is_still_allowed(mini.id()));
}

#[test]
fn stopping_before_a_known_machine_answered_changes_nothing_there() {
    let (mut mac, mini) = (Machine::new(), Machine::new());
    connected(&mut mac, &mini.identity, at(0));
    let (line, _) = mac.gate.connect(Some(sign_of(mini.id())), at(0));
    let (host, name, app) = (mini.id().into(), "Mini".into(), "1".into());
    let step = DeviceStep::Welcome { host, name, app };
    assert_eq!(mac.gate.reached(line, &step, at(1)), Next::CheckItIsThere);
    assert_eq!(mac.gate.deadline(), Some(at(60).steady));
    assert_eq!(
        mac.gate.cancel(),
        Next::Leave(None),
        "nobody said yes for this"
    );
}

/// It took the line and says nothing: others may ask here again after a while.
#[test]
fn a_silent_machine_isnt_waited_for_for_ever() {
    let mut mac = Machine::new();
    mac.gate.connect(None, at(10));
    let end = at(10 + REACHING_TIME.as_secs());
    assert_eq!(mac.gate.deadline(), Some(end.steady));
    let refused = visit(&mut mac.gate, &someone(), direct(&binding()), at(11));
    assert_eq!(refused, Err(Refusal::TryLater));
    let gone = Next::Leave(Some(Refusal::Unanswered));
    assert_eq!(mac.gate.tick(end), (None, gone));
    let asked = visit(&mut mac.gate, &someone(), direct(&binding()), end);
    assert_eq!(asked, Ok(ASK));
}

#[test]
fn a_yes_after_the_end_is_none() {
    // Nobody called `tick` yet.
    let mut two = asks(Machine::new(), Machine::new());
    assert_eq!(two.mac.gate.say_yes(&two.code, at(305)), Next::Nothing);
    let next = two.mac.gate.reached(two.line, &two.welcome, at(305));
    assert_eq!(next, Next::Nothing, "the yes didn't count");
    two.mini.gate.answer(true, &two.code, at(5)).unwrap();
    two.mini.gate.is_mutual(two.guest, at(310));
    assert!(!two.mini.gate.is_sharing());
    two.mini.gate.is_mutual(two.guest, at(309));
    assert!(two.mini.gate.is_sharing());
}

/// This one was allowed a moment ago, then the person here pressed Connect as well.
#[test]
fn a_machine_that_was_just_allowed_goes_on() {
    let (mut mac, mini) = (Machine::new(), Machine::new());
    let asked = visit(&mut mac.gate, &mini.identity, direct(&binding()), at(0));
    assert_eq!(asked, Ok(ASK));
    press(&mut mac.gate, true, at(0));
    let (line, _) = mac.gate.connect(Some(sign_of(mini.id())), at(1));
    let later = DeviceStep::Refused(Refusal::TryLater);
    assert_eq!(mac.gate.reached(line, &later, at(1)), Next::Leave(None));
    assert_eq!(mac.gate.unconfirmed(), Some(mini.id()));
}

/// Its key alone, which it didn't prove, gets no word out of this machine and uses up no try.
#[test]
fn whoever_says_a_known_key_needs_the_page_where_it_is_asked_about() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    mini.gate.set_looking(false);
    let line = binding();
    let mut guest = mini.gate.guest(direct(&line)).unwrap();
    let device = DeviceHandshake::new(mac, "x", DeviceKind::Mac, None, Some(line));
    let step = mini.gate.hear(&mut guest, &device.hello(), None, at(1));
    assert_eq!(step, Step::Refuse(Refusal::NotLooking));
}

#[test]
fn names_of_machines_are_shown_clean() {
    let (mut mini, mac, line) = (Machine::sharing(false), someone(), binding());
    let way = Way::Direct {
        binding: line,
        is_to_connect: true,
        own_machine: Some("a\u{202E}b\n".into()),
    };
    assert_eq!(visit(&mut mini.gate, &mac, way, at(0)), Ok(ASK));
    let asking = mini.gate.asking().unwrap();
    assert_eq!(asking.unasked_from.as_deref(), Some("ab"));
    // And this one's own, as it is now.
    let mut mini = Machine::new();
    mini.gate.set_name("Studio\n");
    let mut guest = mini.gate.guest(direct(&binding())).unwrap();
    let device = DeviceHandshake::new(mac, "x", DeviceKind::Mac, None, None);
    let step = mini.gate.hear(&mut guest, &device.hello(), None, at(0));
    assert!(
        matches!(&step, Step::Send(Greeting::Challenge { name, .. }) if name == "Studio"),
        "{step:?}"
    );
}

/// Removed here while it is being connected: its answer doesn't bring it back.
#[test]
fn a_machine_that_was_removed_meanwhile_stays_out() {
    // Known already, and the ping is on its way.
    let (mut mac, mini) = (Machine::new(), Machine::new());
    connected(&mut mac, &mini.identity, at(0));
    let (line, _) = mac.gate.connect(None, at(0));
    let (host, name, app) = (mini.id().into(), "Mini".into(), "1".into());
    let step = DeviceStep::Welcome { host, name, app };
    assert_eq!(mac.gate.reached(line, &step, at(1)), Next::CheckItIsThere);
    mac.gate.remove(someone().id());
    assert_eq!(*mac.gate.pairing(), Pairing::Finishing, "somebody else");
    mac.gate.remove(mini.id());
    assert_eq!(mac.gate.is_there(line, true, at(2)), Next::Leave(None));
    assert!(mac.gate.devices().is_empty());
    // The person here said yes, and the other one hasn't yet.
    let mut two = asks(Machine::new(), Machine::new());
    two.mac.gate.say_yes(&two.code, at(1));
    two.mac.gate.remove(two.mini.id());
    let next = two.mac.gate.reached(two.line, &two.welcome, at(2));
    assert_eq!(next, Next::Leave(None));
}

/// Its old question over SSH is still up when it is connected from here.
#[test]
fn a_machine_that_was_connected_isnt_asked_about_any_more() {
    let mut two = asks(Machine::sharing(true), Machine::new());
    let mini = two.mini.identity.clone();
    let asked = visit(&mut two.mac.gate, &mini, Way::Ssh, at(1));
    assert_eq!(asked, Ok(ASK));
    let asking = two.mac.gate.asking().unwrap().clone();
    two.mac.gate.say_yes(&two.code, at(2));
    two.mac.gate.reached(two.line, &two.welcome, at(2));
    let done = Next::Done {
        host: mini.id().into(),
        asked: Some(asking.guest),
    };
    assert_eq!(two.mac.gate.is_there(two.line, true, at(3)), done);
    assert_eq!(two.mac.gate.answer(false, &asking.code, at(4)), None);
    assert!(two.mac.gate.is_still_allowed(mini.id()));
}
