//! Who comes in: the greeting, the digits, the person's answer, and every way to get past them.

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use aere_secure::{
    ANSWER_TIME, Allowed, DeviceHandshake, DeviceStep, Gate, Guest, Identity, MAX_TRIES,
    MAX_UNASKED_NOES, Next, Now, Pairing, SecureLine, Side, Step, TRIES_TIME, Way, sign_of,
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
        peer: None,
        own_machine: None,
    }
}

fn own(binding: &str) -> Way {
    Way::Direct {
        binding: binding.to_owned(),
        peer: None,
        own_machine: Some("sams-mini".into()),
    }
}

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
    guest.is_to_connect = true;
    let mut device = DeviceHandshake::new(identity.clone(), "MacBook", kind, None, line);
    let challenge = match gate.hear(&mut guest, &device.hello(), now) {
        Step::Send(challenge) => challenge,
        Step::Refuse(why) => return Err(why),
        other => panic!("{other:?}"),
    };
    let DeviceStep::Send(proof) = device.receive(&challenge) else {
        panic!("the challenge is refused")
    };
    match gate.hear(&mut guest, &proof, now) {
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
    assert_eq!(
        visit(&mut mini.gate, mac, direct(&binding()), now),
        Ok(Step::Ask)
    );
    press(&mut mini.gate, true, now);
    mini.gate.is_mutual(mac.id());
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
        assert_eq!(step, Step::Ask);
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
        guest.is_to_connect = true;
        let line = there.cloned();
        let mut device =
            DeviceHandshake::new(mac.clone(), "MacBook", DeviceKind::Mac, None, line.clone());
        let hello = device.hello();
        let Step::Send(challenge) = mini.gate.hear(&mut guest, &hello, at(0)) else {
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
        assert_eq!((left, right), (Ok(Step::Ask), Ok(Step::Ask)));
        between.gate.asking().unwrap().code == mini.gate.asking().unwrap().code
    };
    assert!(!(0..3).all(is_same));
}

#[test]
fn another_machine_under_the_same_name_is_noticed() {
    let (mac, real) = (someone(), someone());
    let mut other = Machine::new();
    let line = binding();
    let mut guest = other.gate.guest(direct(&line)).unwrap();
    guest.is_to_connect = true;
    let known = Some(real.id().to_owned());
    let mut device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, known, Some(line));
    let Step::Send(challenge) = other.gate.hear(&mut guest, &device.hello(), at(0)) else {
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

#[test]
fn greetings_out_of_order_are_refused() {
    let mac = someone();
    let wrong = Step::Refuse(Refusal::WrongProof);
    let line = binding();
    let proof = Greeting::Prove {
        signature: String::new(),
        nonce: String::new(),
    };
    let new = |gate: &mut Gate| {
        let mut guest = gate.guest(direct(&line)).unwrap();
        guest.is_to_connect = true;
        guest
    };
    let device = || {
        let line = Some(line.clone());
        DeviceHandshake::new(mac.clone(), "MacBook", DeviceKind::Mac, None, line)
    };
    let mut mini = Machine::new();
    let mut guest = new(&mut mini.gate);
    assert_eq!(mini.gate.hear(&mut guest, &proof, at(0)), wrong);
    // Nothing more is said to it.
    let hello = device().hello();
    assert_eq!(mini.gate.hear(&mut guest, &hello, at(0)), wrong);

    // A second hello, which would have it work out other digits on the same line.
    let mut guest = new(&mut mini.gate);
    let first = mini.gate.hear(&mut guest, &hello, at(0));
    assert!(matches!(first, Step::Send(_)));
    assert_eq!(mini.gate.hear(&mut guest, &device().hello(), at(0)), wrong);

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
    guest.is_to_connect = true;
    let mut device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, None, Some(line));
    let hello = device.hello();
    let Step::Send(challenge) = mini.gate.hear(&mut guest, &hello, at(0)) else {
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
    let answer = mini.gate.hear(&mut guest, &proof, at(0));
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
        gate.hear(&mut guest, &greeting, at(0))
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
    let mut guest = mini.gate.guest(direct(&line)).unwrap();
    let device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, None, Some(line));
    let answer = mini.gate.hear(&mut guest, &device.hello(), at(0));
    assert_eq!(answer, Step::Refuse(Refusal::NotLooking));
    assert!(mini.gate.asking().is_none());
}

#[test]
fn the_page_can_close_while_a_greeting_goes_on() {
    let (mut mini, mac, line) = (Machine::new(), someone(), binding());
    let mut guest = mini.gate.guest(direct(&line)).unwrap();
    guest.is_to_connect = true;
    let mut device = DeviceHandshake::new(mac, "MacBook", DeviceKind::Mac, None, Some(line));
    let Step::Send(challenge) = mini.gate.hear(&mut guest, &device.hello(), at(0)) else {
        panic!("the hello is refused")
    };
    let DeviceStep::Send(proof) = device.receive(&challenge) else {
        panic!("the challenge is refused")
    };
    mini.gate.set_looking(false);
    let answer = mini.gate.hear(&mut guest, &proof, at(0));
    assert_eq!(answer, Step::Refuse(Refusal::NotLooking));
}

/// The person's other machine may ask without the page, until it got no answer often enough.
#[test]
fn the_persons_own_machine_asks_without_the_page() {
    let (mut mini, mac) = (Machine::sharing(false), someone());
    for no in 0..MAX_UNASKED_NOES as u64 {
        // One after the other, each after the pause for the one before.
        let now = at(no * 1_000);
        assert_eq!(
            visit(&mut mini.gate, &mac, own(&binding()), now),
            Ok(Step::Ask)
        );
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
    assert_eq!(asked, Ok(Step::Ask));
}

// Guessing

/// Each greeting that gets this machine's bytes can work out the digits, whatever comes of it: a new key, a new line, or no proof.
#[test]
fn a_few_tries_and_then_it_has_to_wait() {
    let mut mini = Machine::new();
    let hello = |gate: &mut Gate, now| {
        let line = binding();
        let mut guest = gate.guest(direct(&line)).unwrap();
        guest.is_to_connect = true;
        let device = DeviceHandshake::new(someone(), "x", DeviceKind::Mac, None, Some(line));
        gate.hear(&mut guest, &device.hello(), now)
    };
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
    for one in 0..MAX_TRIES as u64 - 1 {
        assert_eq!(ask(&mut mini.gate, at(one)), Ok(Step::Ask));
        let guest = mini.gate.asking().unwrap().guest;
        mini.gate.left(guest);
    }
    assert_eq!(ask(&mut mini.gate, at(10)), Ok(Step::Ask));
    let device = mini.gate.asking().unwrap().device.clone();
    press(&mut mini.gate, true, at(10));
    mini.gate.is_mutual(&device);
    assert_eq!(ask(&mut mini.gate, at(11)), Ok(Step::Ask));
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
    assert_eq!(new, Ok(Step::Ask));
}

#[test]
fn each_no_makes_the_next_one_wait_longer() {
    let mut gate = Machine::sharing(true).gate;
    let mut now = 0;
    for pause in [10, 20, 40, 80, 160, 300, 300, 300] {
        assert_eq!(
            visit(&mut gate, &someone(), Way::Ssh, at(now)),
            Ok(Step::Ask)
        );
        let (_, step) = press(&mut gate, false, at(now));
        assert_eq!(step, Step::Refuse(Refusal::Denied));
        let early = visit(&mut gate, &someone(), Way::Ssh, at(now + pause - 1));
        assert_eq!(early, Err(Refusal::TryLater), "{pause}");
        now += pause;
    }
    assert_eq!(
        visit(&mut gate, &someone(), Way::Ssh, at(now)),
        Ok(Step::Ask)
    );
    press(&mut gate, true, at(now));
    // From the beginning again.
    assert_eq!(
        visit(&mut gate, &someone(), Way::Ssh, at(now)),
        Ok(Step::Ask)
    );
    press(&mut gate, false, at(now));
    assert_eq!(
        visit(&mut gate, &someone(), Way::Ssh, at(now + 10)),
        Ok(Step::Ask)
    );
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
    let step = mini.gate.hear(&mut visitor.guest, &hello, at(1));
    assert_eq!(step, Step::Nothing);
    // Also while the first one's own person hasn't said yes yet.
    press(&mut mini.gate, true, at(1));
    let another = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(another, Err(Refusal::TryLater));
    mini.gate.left(visitor.guest.number());
    let another = visit(&mut mini.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(another, Ok(Step::Ask));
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
        assert_eq!(visit(&mut gate, &someone(), way, at(0)), Ok(Step::Ask));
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
    mini.gate.set_sharing(false);
    assert_eq!(
        visit(&mut mini.gate, &mac, Way::Ssh, at(70)),
        Err(Refusal::SharingOff)
    );
    let refused = visit(&mut mini.gate, &mac, direct(&binding()), at(70));
    assert_eq!(refused, Err(Refusal::NotLooking));
    mini.gate.set_looking(true);
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(70));
    assert_eq!(asked, Ok(Step::Ask));
}

#[test]
fn a_removed_device_is_out() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.set_looking(false);
    mini.gate.remove(mac.id());
    let refused = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
    assert_eq!(refused, Err(Refusal::NotLooking));
    assert_eq!(visit(&mut mini.gate, &mac, Way::Ssh, at(1)), Ok(Step::Ask));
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
        assert_eq!(visit(&mut gate, who, Way::Ssh, at(0)), Ok(Step::Ask));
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
    let way = |peer: &Identity| Way::Direct {
        binding: binding(),
        peer: Some(peer.id().to_owned()),
        own_machine: None,
    };
    let step = visit(&mut mini.gate, &mac, way(&mac), at(2));
    assert_eq!(step, Ok(welcome(&mac, DeviceKind::Mac)));
    let step = visit(&mut mini.gate, &other, way(&mac), at(2));
    assert_eq!(step, Err(Refusal::WrongProof));
}

/// Nothing is kept until both people said yes.
#[test]
fn half_a_yes_is_forgotten() {
    let (mut mini, mac) = (Machine::new(), someone());
    let ask = |mini: &mut Machine, now| {
        assert_eq!(
            visit(&mut mini.gate, &mac, direct(&binding()), now),
            Ok(Step::Ask)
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
    guest: u64,
    code: String,
    welcome: DeviceStep,
}

/// The person pressed Connect on `mac`; both machines show digits.
fn asks(mut mac: Machine, mut mini: Machine) -> Two {
    let sign = sign_of(mini.id());
    assert_eq!(mac.gate.connect(Some(sign)), Next::Nothing);
    assert_eq!(*mac.gate.pairing(), Pairing::Reaching);
    let (kind, way) = (DeviceKind::Mac, direct(&binding()));
    let visit = visit_as(&mut mini.gate, &mac.identity, kind, way, at(0));
    let (mut visitor, step) = visit.unwrap();
    assert_eq!(step, Step::Ask);
    let code = mini.gate.asking().unwrap().code.clone();
    let shown = visitor
        .device
        .receive(&Greeting::Waiting { code: code.clone() });
    assert_eq!(mac.gate.reached(&shown, at(0)), Next::Nothing);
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
        assert_eq!(two.mac.gate.say_yes(other), Next::Nothing);
        if mac_is_first {
            assert_eq!(two.mac.gate.say_yes(&two.code), Next::Nothing);
        }
        let answer = two.mini.gate.answer(true, &two.code, at(5));
        let mac_in = welcome(&two.mac.identity, DeviceKind::Mac);
        assert_eq!(answer, Some((two.guest, mac_in)));
        let next = two.mac.gate.reached(&two.welcome, at(5));
        let last = if mac_is_first {
            next
        } else {
            assert_eq!(next, Next::Nothing);
            two.mac.gate.say_yes(&two.code)
        };
        assert_eq!(last, Next::CheckItIsThere);
        assert!(two.mac.gate.devices().is_empty(), "not before it answered");
        let host = two.mini.id().to_owned();
        assert_eq!(two.mac.gate.is_there(true, at(6)), Next::Done { host });
        two.mini.gate.is_mutual(two.mac.id());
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
        (|gate| gate.connect(None), None),
    ];
    for (end, why) in ends {
        let mut two = asks(Machine::new(), Machine::new());
        assert_eq!(two.mac.gate.deadline(), Some(at(305).steady));
        assert_eq!(end(&mut two.mac.gate), Next::Leave(why), "before its yes");
        let mut two = asks(Machine::new(), Machine::new());
        two.mac.gate.reached(&two.welcome, at(5));
        assert_eq!(end(&mut two.mac.gate), Next::ForgetMe(why), "after its yes");
        assert!(two.mac.gate.devices().is_empty() && !two.mac.gate.is_sharing());
        assert_eq!(two.mac.gate.say_yes(&two.code), Next::Nothing);
    }
}

#[test]
fn a_machine_that_fell_asleep_isnt_kept() {
    let mut two = asks(Machine::new(), Machine::new());
    two.mac.gate.say_yes(&two.code);
    two.mac.gate.reached(&two.welcome, at(5));
    let next = two.mac.gate.is_there(false, at(6));
    assert_eq!(next, Next::Leave(Some(Refusal::Unanswered)));
    assert!(two.mac.gate.devices().is_empty());
    assert_eq!(
        two.mac.gate.is_there(true, at(7)),
        Next::Nothing,
        "too late"
    );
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
        let next = two.mac.gate.reached(&step, at(1));
        assert_eq!(next, Next::Leave(Some(why)));
        assert_eq!(*two.mac.gate.pairing(), Pairing::Idle);
        assert_eq!(two.mac.gate.reached(&two.welcome, at(1)), Next::Leave(None));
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
    let next = two.mac.gate.reached(&step, at(1));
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
    mac.gate.connect(None);
    assert_eq!(mac.gate.reached(&step, at(0)), Next::AskAgain);
    let again = mac.gate.reached(&step, at(1));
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
    mac.gate.connect(None);
    assert_eq!(mac.gate.reached(&step, at(1)), Next::CheckItIsThere);
}

/// It said that it doesn't know this one any more: both people see digits, once.
#[test]
fn a_known_device_can_ask_to_be_asked_about() {
    let (mut mini, mac) = (Machine::new(), someone());
    connected(&mut mini, &mac, at(0));
    mini.gate.ask_again(mac.id());
    let asked = visit(&mut mini.gate, &mac, direct(&binding()), at(1));
    assert_eq!(asked, Ok(Step::Ask));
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
    low.gate.connect(Some(sign_of(high.id())));
    high.gate.connect(Some(sign_of(low.id())));
    let refused = visit(&mut low.gate, &high.identity, direct(&binding()), at(0));
    assert_eq!(refused, Err(Refusal::TryLater));
    let asked = visit(&mut high.gate, &low.identity, direct(&binding()), at(0));
    assert_eq!(asked, Ok(Step::Ask));
    assert_eq!(*high.gate.pairing(), Pairing::Idle);
    assert_eq!(*low.gate.pairing(), Pairing::Reaching);

    // A third one doesn't get in between.
    let third = visit(&mut low.gate, &someone(), direct(&binding()), at(1));
    assert_eq!(third, Err(Refusal::TryLater));
    assert!(low.gate.asking().is_none());
}

/// The other one's question came up here first; then this one's own greeting is told to try later, and that is no trouble.
#[test]
fn the_question_that_is_up_already_goes_on() {
    let (mut low, high) = (Machine::new(), Machine::new());
    let asked = visit(&mut low.gate, &high.identity, direct(&binding()), at(0));
    assert_eq!(asked, Ok(Step::Ask));
    let later = DeviceStep::Refused(Refusal::TryLater);
    low.gate.connect(Some(sign_of(high.id())));
    assert_eq!(low.gate.reached(&later, at(0)), Next::Leave(None));
    low.gate.connect(Some(sign_of(someone().id())));
    let next = low.gate.reached(&later, at(0));
    assert_eq!(next, Next::Leave(Some(Refusal::TryLater)));
    assert!(low.gate.asking().is_some());
}
