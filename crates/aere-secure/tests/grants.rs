//! What a device may besides opening projects: only by this machine's own word, and only by the last one.

use std::sync::{Arc, LazyLock};
use std::time::Instant;

use aere_secure::{
    Allowed, DeviceHandshake, DeviceStep, Gate, GrantStamp, Identity, KeyStore, Now, Step, Way,
};
use aere_wire::{DeviceKind, Grants, ScreenGrant};

const TERMINAL: Grants = Grants {
    screen: ScreenGrant::Off,
    terminal: true,
};

fn at(seconds: u64) -> Now {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    Now {
        steady: *START + std::time::Duration::from_secs(seconds),
        unix: seconds as i64,
    }
}

/// `device` comes in over SSH, and is allowed where the person is asked.
fn comes_in(gate: &mut Gate, device: &Arc<Identity>, name: &str) {
    let mut guest = gate.guest(Way::Ssh).unwrap();
    let mut hand = DeviceHandshake::new(device.clone(), name, DeviceKind::Phone, None, None);
    let Step::Send(challenge) = gate.hear(&mut guest, &hand.hello(), None, at(0)) else {
        panic!("no challenge")
    };
    let DeviceStep::Send(proof) = hand.receive(&challenge) else {
        panic!("no proof")
    };
    if matches!(gate.hear(&mut guest, &proof, None, at(0)), Step::Ask { .. }) {
        let code = gate.asking().unwrap().code.clone();
        gate.answer(true, &code, at(0)).unwrap();
    }
}

struct Machine {
    identity: Arc<Identity>,
    gate: Gate,
    stamp: Option<GrantStamp>,
}

impl Machine {
    fn new() -> Self {
        let identity = Arc::new(Identity::new());
        let gate = Gate::new(identity.clone(), "Mini", Vec::new(), true);
        Self {
            identity,
            gate,
            stamp: None,
        }
    }

    /// As it is on the disk. (The stamp only where it is another one.)
    fn save(&mut self) -> Vec<Allowed> {
        self.stamp = self.gate.sign_grants().or(self.stamp.take());
        self.gate.devices().to_vec()
    }

    /// What `device` may when Aere starts with this list.
    fn started_with(&self, list: Vec<Allowed>, device: &Identity) -> Grants {
        let mut gate = Gate::new(self.identity.clone(), "Mini", list, true);
        assert_eq!(gate.grants(device.id()), Grants::NONE, "not read yet");
        gate.read_grants(self.stamp.as_ref());
        gate.grants(device.id())
    }
}

#[test]
fn being_let_in_is_not_enough() {
    let (mut mini, phone) = (Machine::new(), Arc::new(Identity::new()));
    comes_in(&mut mini.gate, &phone, "Phone");
    assert_eq!(mini.gate.grants(phone.id()), Grants::NONE);
    let mut list = mini.save();
    assert!(mini.stamp.is_none(), "nothing to sign");
    // Whoever writes the list can say it, but not sign it.
    list[0].grants = Some(TERMINAL);
    assert_eq!(mini.started_with(list.clone(), &phone), Grants::NONE);
    list[0].grant_voucher = Some(list[0].voucher.clone());
    assert_eq!(mini.started_with(list, &phone), Grants::NONE);
    assert!(!mini.gate.grant("nobody", TERMINAL));
}

#[test]
fn a_yes_lasts_and_only_the_last_one_counts() {
    let mut mini = Machine::new();
    let (phone, laptop) = (Arc::new(Identity::new()), Arc::new(Identity::new()));
    comes_in(&mut mini.gate, &phone, "Phone");
    comes_in(&mut mini.gate, &laptop, "Laptop");
    assert!(mini.gate.grant(phone.id(), TERMINAL));
    assert!(mini.gate.grant(laptop.id(), TERMINAL));
    assert_eq!(mini.gate.grants(phone.id()), TERMINAL);
    let first = mini.save();
    assert!(mini.gate.sign_grants().is_none(), "nothing is new");
    assert_eq!(mini.started_with(first.clone(), &phone), TERMINAL);

    // For another device, or for more than the person said.
    let mut forged = first.clone();
    forged[1].grant_voucher = forged[0].grant_voucher.clone();
    assert_eq!(mini.started_with(forged, &laptop), Grants::NONE);
    let mut forged = first.clone();
    forged[0].grants = Some(Grants {
        screen: ScreenGrant::Control,
        terminal: true,
    });
    assert_eq!(mini.started_with(forged, &phone), Grants::NONE);

    // Taken back from one: the other keeps its own, and the list from before gives nothing back.
    mini.gate.grant(phone.id(), Grants::NONE);
    assert_eq!(mini.gate.grants(phone.id()), Grants::NONE);
    let second = mini.save();
    assert_eq!(mini.started_with(second.clone(), &laptop), TERMINAL);
    assert_eq!(mini.started_with(second.clone(), &phone), Grants::NONE);
    assert_eq!(mini.started_with(first.clone(), &phone), Grants::NONE);
    assert_eq!(mini.started_with(first, &laptop), Grants::NONE);
    // Without its stamp none counts.
    mini.stamp = None;
    assert_eq!(mini.started_with(second, &laptop), Grants::NONE);
}

#[test]
fn whoever_is_removed_or_let_in_anew_has_none() {
    let (mut mini, phone) = (Machine::new(), Arc::new(Identity::new()));
    comes_in(&mut mini.gate, &phone, "Phone");
    mini.gate.grant(phone.id(), TERMINAL);
    let before = mini.save();
    // Sharing is off: nobody may anything, though it isn't forgotten.
    mini.gate.stop_sharing();
    assert_eq!(mini.gate.grants(phone.id()), Grants::NONE);
    mini.gate.start_sharing();
    assert_eq!(mini.gate.grants(phone.id()), TERMINAL);

    mini.gate.remove(phone.id());
    assert_eq!(mini.gate.grants(phone.id()), Grants::NONE);
    mini.save();
    assert_eq!(mini.started_with(before, &phone), Grants::NONE);
    comes_in(&mut mini.gate, &phone, "Phone");
    assert_eq!(mini.gate.devices().len(), 1);
    assert_eq!(mini.gate.grants(phone.id()), Grants::NONE);

    // Asked about while it is still in the list: sharing was off.
    mini.gate.grant(phone.id(), TERMINAL);
    mini.gate.stop_sharing();
    mini.gate.set_looking(true);
    mini.gate.start_sharing();
    assert_eq!(mini.gate.grants(phone.id()), TERMINAL);
}

/// Any device can take another name: whoever is asked about it is told what it was called.
#[test]
fn a_device_that_calls_itself_something_else_is_known() {
    let (mut mini, phone) = (Machine::new(), Arc::new(Identity::new()));
    comes_in(&mut mini.gate, &phone, "Phone");
    assert_eq!(mini.gate.devices()[0].old_name(), None);
    comes_in(&mut mini.gate, &phone, "Sam\u{2019}s MacBook");
    let device = &mini.gate.devices()[0];
    assert_eq!(device.name, "Sam\u{2019}s MacBook");
    assert_eq!(device.old_name(), Some("Phone"));
    mini.gate.has_used(phone.id(), 7);
    assert_eq!(mini.gate.devices()[0].last_used, Some(7));

    // One from a list that had no such thing.
    let mut list = mini.gate.devices().to_vec();
    list[0].first_name = None;
    let mut gate = Gate::new(mini.identity.clone(), "Mini", list, true);
    comes_in(&mut gate, &phone, "Mini");
    assert_eq!(gate.devices()[0].old_name(), Some("Sam\u{2019}s MacBook"));
}

#[test]
fn the_stamp_is_kept_like_a_key() {
    let folder = tempfile::tempdir().unwrap();
    let keys = KeyStore::open(folder.path().join("keys")).unwrap();
    assert!(keys.grant_stamp().unwrap().is_none());
    let identity = keys.identity().unwrap();
    let phone = Identity::new();
    let mut mini = Machine::new();
    comes_in(&mut mini.gate, &Arc::new(Identity::new()), "Phone");
    let id = mini.gate.devices()[0].id.clone();
    mini.gate.grant(&id, TERMINAL);
    let stamp = mini.gate.sign_grants().unwrap();
    let voucher = identity.grant_voucher(phone.id(), TERMINAL, &stamp);
    keys.save_grant_stamp(&stamp).unwrap();
    let kept = keys.grant_stamp().unwrap().unwrap();
    assert!(identity.has_granted(phone.id(), TERMINAL, &kept, &voucher));
    assert!(!identity.has_granted("phone", TERMINAL, &kept, &voucher));
    let more = Grants::NONE;
    assert!(!identity.has_granted(phone.id(), more, &kept, &voucher));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = std::fs::metadata(folder.path().join("keys/grants")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
}
