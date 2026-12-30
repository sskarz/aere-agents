use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aere_wire::{DeviceKind, Grants, Greeting, Refusal};
use serde::{Deserialize, Serialize};

use crate::handshake::{Device, DeviceStep, HostHandshake, HostStep, new_nonce};
use crate::identity::{GrantStamp, Identity, sign_of};
use crate::names::clean_name;

/// How long a new device's question waits for the person.
pub const ANSWER_TIME: Duration = Duration::from_secs(300);
/// A greeting has to be finished within this time. Close a connection, a silent one too, on which nobody has come in or is asked about
/// by then: that isn't in [`Gate::deadline`].
pub const GREETING_TIME: Duration = Duration::from_secs(20);
/// This many greetings that would end in a question may begin within [`TRIES_TIME`].
pub const MAX_TRIES: usize = 5;
/// So many of them may be on direct lines from machines that nobody knows. The rest is left for the person's own, which
/// Tailscale names, and for SSH: a stranger on the same network can't keep those out. A new machine without either has to wait then, up to
/// [`TRIES_TIME`]: say so to the person.
pub const MAX_STRANGER_TRIES: usize = 3;
pub const TRIES_TIME: Duration = Duration::from_secs(300);
/// Questions that came up without the page and got no yes. After these the page has to be open.
pub const MAX_UNASKED_NOES: usize = 3;
/// After a Don't Allow, how long until anyone new may ask again; twice as long after each one more, up to [`MAX_PAUSE`].
const PAUSE: Duration = Duration::from_secs(10);
const MAX_PAUSE: Duration = Duration::from_secs(300);
/// The other machine's question may have begun a little later than this one's.
const PAIRING_TIME: Duration = Duration::from_secs(305);

/// A machine that is being connected has this long until there are digits, or until it is in if it is known.
pub const REACHING_TIME: Duration = Duration::from_secs(60);

/// The time, handed in.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// One that never goes back: the limits count with it.
    pub steady: Instant,
    /// Seconds since 1970, to show to people.
    pub unix: i64,
}

/// A device the person allowed here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Allowed {
    /// Its public key.
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    /// [`Identity::voucher`]. Without a right one the device is asked about again, so another program can't add one to the list. It can put
    /// back an entry that was there before, and change the words in one: only the key and the kind are signed.
    pub voucher: String,
    pub allowed_at: i64,
    pub last_seen: i64,
    /// It connects without SSH.
    pub is_direct: bool,
    /// Allowed here, while its own person hasn't said yes yet.
    pub is_unconfirmed: bool,
    /// What it called itself when the person allowed it. Any device can take another name later: whoever is asked about it is told both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    /// What else it may do here, as it was saved. Ask [`Gate::grants`]: these count only with the right voucher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Grants>,
    /// [`Identity::grant_voucher`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_voucher: Option<String>,
    /// When it used one of them last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<i64>,
}

impl Allowed {
    /// What it called itself when it was allowed, where it is called something else now.
    pub fn old_name(&self) -> Option<&str> {
        self.first_name.as_deref().filter(|name| *name != self.name)
    }
}

/// How a connection came in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// The system let it in with the person's own login.
    Ssh,
    Direct {
        /// [`crate::DirectLine::binding`].
        binding: String,
        /// [`aere_wire::DirectWord::Connects`] was said on this line: the person there pressed Connect. Without it nobody is asked: one
        /// that was removed here comes back by itself and doesn't know yet.
        is_to_connect: bool,
        /// The person's own other machine, by Tailscale's name for it; `None`: it isn't, or nobody knows.
        own_machine: Option<String>,
    },
}

/// One connection that wants to come in, from its first line until it is let in or refused.
pub struct Guest {
    number: u64,
    is_direct: bool,
    is_to_connect: bool,
    own_machine: Option<String>,
    handshake: HostHandshake,
    /// When it said hello.
    began: Option<Instant>,
    is_counted: bool,
    is_waiting: bool,
}

impl Guest {
    /// What it is called in [`Asking`] and in what the [`Gate`] answers.
    pub fn number(&self) -> u64 {
        self.number
    }
}

/// What to do with a [`Guest`].
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Send(Greeting),
    /// On a direct line first [`crate::DirectLine::is_now`]: where that says no, call [`Gate::left`] and close it. Otherwise save
    /// [`Gate::devices`] and [`Gate::is_sharing`], then send [`Greeting::Welcome`]. It is in.
    Welcome {
        device: String,
        kind: DeviceKind,
    },
    /// Send [`Greeting::Waiting`] with [`Asking::code`], and ask the person ([`Gate::asking`]). `gave_way`: this machine was connecting
    /// that one at the same moment, and its own question goes on instead: close the line this one dialled.
    Ask {
        gave_way: bool,
    },
    /// Send it, and close.
    Refuse(Refusal),
    Nothing,
}

/// The device that the person is asked about now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asking {
    pub guest: u64,
    pub device: String,
    pub name: String,
    pub kind: DeviceKind,
    /// The six digits, the same on both sides.
    pub code: String,
    /// The page for connecting isn't open here, so the person may not expect it: what Tailscale calls the machine. Say so.
    pub unasked_from: Option<String>,
    pub until: Instant,
    /// Otherwise it came over SSH, with the person's own login.
    pub is_direct: bool,
}

/// A machine that was allowed here a moment ago, on a direct line, and whose own person hasn't said yes yet.
struct Unconfirmed {
    guest: u64,
    device: String,
    until: Instant,
    /// It could open this machine before, one way. That stays if nothing comes of this.
    was_known: bool,
}

/// Connecting another machine from here: the person pressed Connect.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Pairing {
    #[default]
    Idle,
    Reaching,
    /// Show the digits. `said_yes`: now it is the other machine's turn.
    Asks {
        code: String,
        said_yes: bool,
    },
    /// Both said yes.
    Finishing,
}

#[derive(Default)]
struct Connecting {
    state: Pairing,
    /// [`sign_of`] the machine, where it is known.
    sign: Option<String>,
    /// Its key and its name, once it let this one in: its person said yes, or it had known this one before.
    host: Option<(String, String)>,
    asked_again: bool,
    until: Option<Instant>,
    /// Which line it is on.
    line: u64,
}

/// What to do on a line to a machine that is being connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    /// Say [`aere_wire::Request::AskAgain`], close the line and dial again; the new line has this number. That machine lets this one in, but
    /// isn't known here, so both people have to see digits.
    AskAgain {
        line: u64,
    },
    /// Ping it, and say within a few seconds with [`Gate::is_there`] whether it answered: it may have fallen asleep since its person said
    /// yes.
    CheckItIsThere,
    /// Save [`Gate::devices`], then say [`aere_wire::Request::Mutual`]. Each opens the other's projects now. `asked`: a guest that waited
    /// for an answer about the same machine. Refuse it with [`Refusal::TryLater`]: it can come in now.
    Done {
        host: String,
        asked: Option<u64>,
    },
    /// Say [`aere_wire::Request::ForgetMe`], then close it: that person said yes already.
    ForgetMe(Option<Refusal>),
    /// Close it. With a reason: tell the person here.
    Leave(Option<Refusal>),
    /// Close it, and tell the person here that the other machine is gone.
    Lost,
}

/// Who may come in: the devices the person allowed, the one that is asking now, and how often anyone may try. One for each machine.
///
/// It decides; whoever has the sockets does what it says. Nothing is kept until both people said yes. Call [`Self::tick`] at
/// [`Self::deadline`].
pub struct Gate {
    identity: Arc<Identity>,
    name: String,
    devices: Vec<Allowed>,
    is_sharing: bool,
    is_looking: bool,
    guests: u64,
    lines: u64,
    asking: Option<Asking>,
    unconfirmed: Option<Unconfirmed>,
    to_ask_again: BTreeSet<String>,
    /// When each began, and whether it was a stranger's.
    tries: Vec<(Instant, bool)>,
    noes: u32,
    quiet_until: Option<Instant>,
    unasked_noes: usize,
    connecting: Connecting,
    /// What devices may do besides opening projects. Only those that may something.
    granted: BTreeMap<String, Grants>,
    /// The same as it is signed in `devices`.
    signed: BTreeMap<String, Grants>,
}

impl Gate {
    /// `name`: this machine's. `devices`: as they were saved. Those whose person hadn't said yes when Aere ended are forgotten.
    pub fn new(
        identity: Arc<Identity>,
        name: &str,
        mut devices: Vec<Allowed>,
        is_sharing: bool,
    ) -> Self {
        devices.retain(|device| !device.is_unconfirmed);
        Self {
            identity,
            name: name.to_owned(),
            devices,
            is_sharing,
            is_looking: false,
            guests: 0,
            lines: 0,
            asking: None,
            unconfirmed: None,
            to_ask_again: BTreeSet::new(),
            tries: Vec::new(),
            noes: 0,
            quiet_until: None,
            unasked_noes: 0,
            connecting: Connecting::default(),
            granted: BTreeMap::new(),
            signed: BTreeMap::new(),
        }
    }

    pub fn devices(&self) -> &[Allowed] {
        &self.devices
    }

    pub fn asking(&self) -> Option<&Asking> {
        self.asking.as_ref()
    }

    pub fn pairing(&self) -> &Pairing {
        &self.connecting.state
    }

    /// Other devices may open this machine's projects. Goes on by itself with the first one that is connected.
    pub fn is_sharing(&self) -> bool {
        self.is_sharing
    }

    /// The device that was allowed here while its own person hasn't said yes yet.
    pub fn unconfirmed(&self) -> Option<&str> {
        self.unconfirmed.as_ref().map(|one| &*one.device)
    }

    /// Whether `device`, which came in, may still do something: the person may have removed it, or stopped sharing, a moment ago.
    pub fn is_still_allowed(&self, device: &str) -> bool {
        let may_open = self.is_sharing || self.unconfirmed() == Some(device);
        may_open && self.devices.iter().any(|known| known.id == device)
    }

    // What a device may besides

    /// Takes up what was saved. `stamp`: the last that [`Self::sign_grants`] gave. Without it, or with another one, nobody may anything: a
    /// list from before that somebody put back gives nothing back. Until this is called nobody may either.
    pub fn read_grants(&mut self, stamp: Option<&GrantStamp>) {
        for known in &mut self.devices {
            let signed = known.grants.zip(known.grant_voucher.as_deref());
            let is_right = stamp.zip(signed).is_some_and(|(stamp, (grants, voucher))| {
                self.identity.has_granted(&known.id, grants, stamp, voucher)
            });
            match known.grants.filter(|_| is_right) {
                Some(grants) if grants != Grants::NONE => {
                    self.granted.insert(known.id.clone(), grants);
                }
                _ => (known.grants, known.grant_voucher) = (None, None),
            }
        }
        self.signed = self.granted.clone();
    }

    /// Ask it again before each thing the device does.
    pub fn grants(&self, device: &str) -> Grants {
        match self.granted.get(device) {
            Some(grants) if self.is_still_allowed(device) => *grants,
            _ => Grants::NONE,
        }
    }

    /// The person here decided. False: that device isn't in the list. Save what [`Self::sign_grants`] says.
    pub fn grant(&mut self, device: &str, grants: Grants) -> bool {
        self.granted.remove(device);
        let is_known = self.devices.iter().any(|known| known.id == device);
        if is_known && grants != Grants::NONE {
            self.granted.insert(device.to_owned(), grants);
        }
        is_known
    }

    /// [`Self::sign_grants`] has something to say.
    pub fn has_unsigned_grants(&self) -> bool {
        self.granted != self.signed
    }

    /// Before [`Self::devices`] are saved. `Some`: what a device may has changed, and all of it is signed anew. Save this first: if the list
    /// doesn't get there after it, nobody may anything, and never more than the person said.
    pub fn sign_grants(&mut self) -> Option<GrantStamp> {
        if !self.has_unsigned_grants() {
            return None;
        }
        let stamp = GrantStamp::new();
        for known in &mut self.devices {
            let grants = self.granted.get(&known.id).copied();
            known.grants = grants;
            known.grant_voucher =
                grants.map(|grants| self.identity.grant_voucher(&known.id, grants, &stamp));
        }
        self.signed = self.granted.clone();
        Some(stamp)
    }

    /// `device` used what it may.
    pub fn has_used(&mut self, device: &str, unix: i64) {
        for known in &mut self.devices {
            if known.id == device {
                known.last_used = Some(unix);
            }
        }
    }

    /// All that were allowed before may come in again.
    pub fn start_sharing(&mut self) {
        self.is_sharing = true;
    }

    /// End all connections of devices too, also of one that waits for an answer. What it returns is for the line to a machine that is being
    /// connected.
    pub fn stop_sharing(&mut self) -> Next {
        self.is_sharing = false;
        self.asking = None;
        if let Some(guest) = self.unconfirmed.as_ref().map(|one| one.guest) {
            self.left(guest);
        }
        self.stop(None)
    }

    /// This machine has another name now.
    pub fn set_name(&mut self, name: &str) {
        self.name = name.to_owned();
    }

    /// The page for connecting machines is open here.
    pub fn set_looking(&mut self, is_looking: bool) {
        self.is_looking = is_looking;
        if is_looking {
            self.unasked_noes = 0;
        }
    }

    // Coming in

    pub fn guest(&mut self, way: Way) -> Result<Guest, Refusal> {
        let (binding, is_to_connect, own_machine) = match way {
            Way::Ssh if !self.is_sharing => return Err(Refusal::SharingOff),
            Way::Ssh => (None, false, None),
            Way::Direct {
                binding,
                is_to_connect,
                own_machine,
            } => {
                if !self.is_sharing && !self.is_looking && own_machine.is_none() {
                    return Err(Refusal::NotLooking);
                }
                let own_machine = own_machine.map(|name| clean_name(&name));
                (Some(binding), is_to_connect, own_machine)
            }
        };
        self.guests += 1;
        Ok(Guest {
            number: self.guests,
            is_direct: binding.is_some(),
            is_to_connect,
            own_machine,
            handshake: HostHandshake::new(&self.name, binding, new_nonce()),
            began: None,
            is_counted: false,
            is_waiting: false,
        })
    }

    /// `peer`: [`crate::DirectLine::peer`] as it is now. A line that is somebody's lets nobody else in. `None` over SSH.
    pub fn hear(
        &mut self,
        guest: &mut Guest,
        greeting: &Greeting,
        peer: Option<&str>,
        now: Now,
    ) -> Step {
        if guest.is_waiting {
            return Step::Nothing;
        }
        // Before this machine says its name and its random bytes.
        if let Greeting::Hello { device, .. } = greeting {
            if guest.is_direct && !self.may_ask(device, guest) {
                return Step::Refuse(Refusal::NotLooking);
            }
            if !self.may_try(device, guest, now) {
                return Step::Refuse(Refusal::TryLater);
            }
            guest.began.get_or_insert(now.steady);
        }
        // Otherwise a machine in between could keep many begun ones, until the digits of two are the same.
        let is_late = |began| now.steady.saturating_duration_since(began) >= GREETING_TIME;
        if guest.began.is_some_and(is_late) {
            return Step::Refuse(Refusal::TryLater);
        }
        match guest.handshake.receive(greeting, &self.identity) {
            Ok(HostStep::Send(greeting)) => Step::Send(greeting),
            Ok(HostStep::Proved { device, code }) => self
                .proved(guest, device, code, peer, now)
                .unwrap_or_else(Step::Refuse),
            Err(why) => Step::Refuse(why),
        }
    }

    fn proved(
        &mut self,
        guest: &mut Guest,
        device: Device,
        code: String,
        peer: Option<&str>,
        now: Now,
    ) -> Result<Step, Refusal> {
        if !self.is_sharing && !guest.is_direct {
            return Err(Refusal::SharingOff);
        }
        if peer.is_some_and(|peer| peer != device.id) {
            return Err(Refusal::WrongProof);
        }
        if let Some(index) = self.known(&device.id, guest) {
            let known = &mut self.devices[index];
            known.last_seen = now.unix;
            // (A list from before this was kept.)
            if known.first_name.is_none() {
                known.first_name = Some(known.name.clone());
            }
            known.name = device.name;
            known.is_direct |= guest.is_direct;
            // What the person allowed. What it says now it could have made up, to be let do what only a phone, or only another machine, may.
            let kind = known.kind;
            return Ok(Step::Welcome {
                device: device.id,
                kind,
            });
        }
        // The page may have closed while the greeting went on.
        if guest.is_direct && !self.may_be_new(guest) {
            return Err(Refusal::NotLooking);
        }
        // It was known when it began.
        if !guest.is_counted {
            return Err(Refusal::TryLater);
        }
        let is_quiet = self.quiet_until.is_some_and(|until| now.steady < until);
        if self.asking.is_some() || self.unconfirmed.is_some() || is_quiet {
            return Err(Refusal::TryLater);
        }
        let was_connecting = self.connecting.state != Pairing::Idle;
        if guest.is_direct && !self.gives_way_to(&device.id) {
            return Err(Refusal::TryLater);
        }
        self.to_ask_again.remove(&device.id);
        guest.is_waiting = true;
        let kind = if self.is_phone(&device.id) {
            DeviceKind::Phone
        } else {
            device.kind
        };
        self.asking = Some(Asking {
            guest: guest.number,
            device: device.id,
            name: device.name,
            kind,
            code,
            unasked_from: guest.own_machine.clone().filter(|_| !self.is_looking),
            until: now.steady + ANSWER_TIME,
            is_direct: guest.is_direct,
        });
        Ok(Step::Ask {
            gave_way: was_connecting && guest.is_direct,
        })
    }

    /// Once a phone, always one, whatever it says it is now.
    pub fn is_phone(&self, device: &str) -> bool {
        self.devices
            .iter()
            .any(|known| known.id == device && known.kind == DeviceKind::Phone)
    }

    /// Its person pressed Connect there, and the person here has the page open, or it is another machine of their own.
    fn may_be_new(&self, guest: &Guest) -> bool {
        let is_own = guest.own_machine.is_some() && self.unasked_noes < MAX_UNASKED_NOES;
        guest.is_direct && guest.is_to_connect && (self.is_looking || is_own)
    }

    fn may_ask(&self, device: &str, guest: &Guest) -> bool {
        self.may_be_new(guest) || self.known(device, guest).is_some()
    }

    /// It is allowed here and needn't be asked about: its place in the list. With sharing off it is as if nobody had ever been allowed:
    /// the person is asked, and their yes turns it on.
    fn known(&self, device: &str, guest: &Guest) -> Option<usize> {
        if !self.is_sharing || guest.is_direct && self.to_ask_again.contains(device) {
            return None;
        }
        self.devices.iter().position(|known| {
            known.id == device
                && !known.is_unconfirmed
                && self
                    .identity
                    .has_vouched(device, known.kind, &known.voucher)
        })
    }

    /// Before a new device is told this machine's random bytes. From then on it can work out the six digits, before it goes on and before
    /// the person sees anything. A machine in between could begin over and over, until they are the ones the other machine shows, or begin
    /// with both until two of its numbers are the same. So each beginning counts, whatever comes of it, over all lines, keys and ways in,
    /// and ends after [`GREETING_TIME`]. Five in five minutes on each machine are 25 pairs: one chance in 40,000. Only an Allow clears
    /// them.
    fn may_try(&mut self, device: &str, guest: &mut Guest, now: Now) -> bool {
        if self.known(device, guest).is_some() {
            return true;
        }
        self.tries
            .retain(|(began, _)| now.steady.saturating_duration_since(*began) < TRIES_TIME);
        let is_stranger = guest.is_direct && guest.own_machine.is_none();
        let strangers = self.tries.iter().filter(|(_, is)| *is).count();
        if self.tries.len() >= MAX_TRIES || is_stranger && strangers >= MAX_STRANGER_TRIES {
            return false;
        }
        self.tries.push((now.steady, is_stranger));
        guest.is_counted = true;
        true
    }

    /// The person's answer. `code`: the digits they saw, since another device may be asking by now. What it returns is for the guest with
    /// that number; `None`: nobody with these digits asks any more, so nothing was done. After a Don't Allow save [`Self::devices`] too:
    /// one that was known and had to be asked about again isn't any more.
    pub fn answer(&mut self, allow: bool, code: &str, now: Now) -> Option<(u64, Step)> {
        let is_it = |asking: &mut Asking| asking.code == code && now.steady < asking.until;
        let asked = self.asking.take_if(is_it)?;
        if !allow {
            self.says_no(&asked, now);
            self.remove(&asked.device);
            return Some((asked.guest, Step::Refuse(Refusal::Denied)));
        }
        self.noes = 0;
        self.tries.clear();
        self.unasked_noes = 0;
        let welcome = Step::Welcome {
            device: asked.device.clone(),
            kind: asked.kind,
        };
        // A Mac is asked back by its own person; a phone only opens this one.
        let is_unconfirmed = asked.is_direct && asked.kind == DeviceKind::Mac;
        if is_unconfirmed {
            let was_known = self.is_vouched(&asked.device);
            self.unconfirmed = Some(Unconfirmed {
                guest: asked.guest,
                device: asked.device.clone(),
                // Its person's own question ends by then.
                until: now.steady + PAIRING_TIME,
                was_known,
            });
            if was_known {
                // It is let in anew: what else it may is asked anew too.
                self.granted.remove(&asked.device);
                return Some((asked.guest, welcome));
            }
        } else if asked.is_direct {
            self.is_sharing = true;
        }
        self.allow(
            asked.device,
            asked.name,
            asked.kind,
            asked.is_direct,
            is_unconfirmed,
            now,
        );
        Some((asked.guest, welcome))
    }

    fn says_no(&mut self, asked: &Asking, now: Now) {
        self.quiet_until = Some(now.steady + MAX_PAUSE.min(PAUSE * 2_u32.pow(self.noes.min(5))));
        self.noes = self.noes.saturating_add(1);
        self.nothing_came_of(asked);
    }

    fn nothing_came_of(&mut self, asked: &Asking) {
        if asked.unasked_from.is_some() {
            self.unasked_noes += 1;
        }
    }

    fn allow(
        &mut self,
        id: String,
        name: String,
        kind: DeviceKind,
        is_direct: bool,
        is_unconfirmed: bool,
        now: Now,
    ) {
        self.devices.retain(|device| device.id != id);
        self.to_ask_again.remove(&id);
        self.granted.remove(&id);
        self.devices.push(Allowed {
            voucher: self.identity.voucher(&id, kind),
            id,
            first_name: Some(name.clone()),
            name,
            kind,
            allowed_at: now.unix,
            last_seen: now.unix,
            is_direct,
            is_unconfirmed,
            grants: None,
            grant_voucher: None,
            last_used: None,
        });
    }

    /// The person here allowed that machine: the list alone can be written by any program of this user. Only such a one is opened by itself.
    pub fn is_vouched(&self, device: &str) -> bool {
        self.devices.iter().any(|known| {
            known.id == device
                && known.kind == DeviceKind::Mac
                && !known.is_unconfirmed
                && self
                    .identity
                    .has_vouched(device, known.kind, &known.voucher)
        })
    }

    /// The guest with this number, which is in, said [`aere_wire::Request::Mutual`]: its person allowed this machine too. Save
    /// [`Self::devices`] and [`Self::is_sharing`].
    pub fn is_mutual(&mut self, guest: u64, now: Now) {
        let is_it = |one: &mut Unconfirmed| one.guest == guest && now.steady < one.until;
        let Some(one) = self.unconfirmed.take_if(is_it) else {
            return;
        };
        self.is_sharing = true;
        for known in &mut self.devices {
            if known.id == one.device {
                known.is_unconfirmed = false;
                known.is_direct = true;
            }
        }
    }

    /// `device`, which is in, said [`aere_wire::Request::AskAgain`] on a direct line: it doesn't know this machine, so its person has to see
    /// digits. End its connection.
    pub fn ask_again(&mut self, device: &str) {
        if self.devices.iter().any(|known| known.id == device) {
            self.to_ask_again.insert(device.to_owned());
        }
    }

    /// The connection of the guest with this number is over, whether it was let in or not, or the person here stopped waiting for the other
    /// one's yes: then end it. If one of the two people hadn't said yes, it is as if nobody had asked. Save [`Self::devices`].
    pub fn left(&mut self, guest: u64) {
        if let Some(asked) = self.asking.take_if(|asking| asking.guest == guest) {
            self.nothing_came_of(&asked);
        }
        if let Some(left) = self.unconfirmed.take_if(|one| one.guest == guest)
            && !left.was_known
        {
            self.take_out(&left.device);
        }
    }

    /// When `device` was last heard, once its connection is over.
    pub fn last_heard(&mut self, device: &str, unix: i64) {
        for known in &mut self.devices {
            if known.id == device {
                known.last_seen = known.last_seen.max(unix);
            }
        }
    }

    /// `device`, which came in as the guest with this number, said [`aere_wire::Request::ForgetMe`]. Save [`Self::devices`], and end its
    /// connections.
    pub fn forget_me(&mut self, guest: u64, device: &str) {
        if self
            .unconfirmed
            .as_ref()
            .is_some_and(|one| one.guest == guest)
        {
            // Its person said no this time. What it could do before stays.
            self.left(guest);
        } else if self
            .devices
            .iter()
            .any(|known| known.id == device && known.is_direct)
        {
            self.remove(device);
        }
    }

    /// The person removed it. End its connections, also the one to it that is being made.
    pub fn remove(&mut self, device: &str) {
        self.take_out(device);
        let connecting = &self.connecting;
        let is_it = connecting.sign == Some(sign_of(device));
        if is_it || matches!(&connecting.host, Some((host, _)) if host == device) {
            self.connecting = Connecting::default();
        }
    }

    fn take_out(&mut self, device: &str) {
        self.devices.retain(|known| known.id != device);
        self.to_ask_again.remove(device);
        self.granted.remove(device);
        self.unconfirmed.take_if(|one| one.device == device);
    }

    // Time

    /// Until when no device that is new here may ask, because so many tried or the person said no. Those who are known come in all the
    /// same.
    pub fn full_until(&self, now: Now) -> Option<Instant> {
        // When there is room again, once `count` of these are `limit` at most.
        let room =
            |tries: Vec<Instant>, limit: usize| tries.get(tries.len().checked_sub(limit)?).copied();
        let of = |only_strangers: bool| {
            let tries = self.tries.iter();
            let tries = tries.filter(|(_, is_stranger)| *is_stranger || !only_strangers);
            let ends = tries.map(|(began, _)| *began + TRIES_TIME);
            ends.filter(|end| *end > now.steady).collect::<Vec<_>>()
        };
        let quiet = self.quiet_until.filter(|until| *until > now.steady);
        let all = [
            room(of(false), MAX_TRIES),
            room(of(true), MAX_STRANGER_TRIES),
            quiet,
        ];
        all.into_iter().flatten().max()
    }

    /// When something has waited long enough.
    pub fn deadline(&self) -> Option<Instant> {
        let asking = self.asking.as_ref().map(|asking| asking.until);
        let unconfirmed = self.unconfirmed.as_ref().map(|one| one.until);
        let all = [asking, unconfirmed, self.connecting.until];
        all.into_iter().flatten().min()
    }

    /// Somebody didn't answer in time: which guest to refuse, whether it was let in already or not, and what to do with the line to the
    /// machine that is being connected. Save [`Self::devices`].
    pub fn tick(&mut self, now: Now) -> (Option<(u64, Refusal)>, Next) {
        let unconfirmed = self.unconfirmed.as_ref();
        let left = unconfirmed.filter(|one| now.steady >= one.until);
        let left = left.map(|one| one.guest);
        if let Some(guest) = left {
            self.left(guest);
        }
        let late = self.asking.take_if(|asking| now.steady >= asking.until);
        let refused = late.map(|asked| {
            let why = if asked.is_direct {
                self.nothing_came_of(&asked);
                Refusal::Unanswered
            } else {
                self.says_no(&asked, now);
                Refusal::Denied
            };
            (asked.guest, why)
        });
        let is_late = self
            .connecting
            .until
            .is_some_and(|until| now.steady >= until);
        let next = if is_late {
            self.stop(Some(Refusal::Unanswered))
        } else {
            Next::Nothing
        };
        let left = left.map(|guest| (guest, Refusal::Unanswered));
        // Never both: nobody is asked about while another one is unconfirmed.
        (refused.or(left), next)
    }

    // Connecting another machine

    /// The person pressed Connect. `sign`: the machine's mark, where it was found by it. What it returns: the number of the new line, and
    /// what to do with the one before. Then dial, say [`aere_wire::DirectWord::Connects`], greet with a [`crate::DeviceHandshake`] and tell
    /// [`Self::reached`] each step of it.
    pub fn connect(&mut self, sign: Option<String>, now: Now) -> (u64, Next) {
        let before = self.stop(None);
        self.lines += 1;
        self.connecting = Connecting {
            state: Pairing::Reaching,
            sign,
            line: self.lines,
            until: Some(now.steady + REACHING_TIME),
            ..Connecting::default()
        };
        (self.lines, before)
    }

    fn is_on(&self, line: u64) -> bool {
        self.connecting.state != Pairing::Idle && self.connecting.line == line
    }

    pub fn reached(&mut self, line: u64, step: &DeviceStep, now: Now) -> Next {
        // From a line before this one: what is said there isn't what the person sees.
        if !self.is_on(line) {
            return Next::Leave(None);
        }
        match step {
            DeviceStep::Send(_) => Next::Nothing,
            DeviceStep::ShowCode(code) => {
                if self.connecting.state == Pairing::Reaching {
                    self.connecting.until = Some(now.steady + PAIRING_TIME);
                    self.connecting.state = Pairing::Asks {
                        code: code.clone(),
                        said_yes: false,
                    };
                }
                Next::Nothing
            }
            DeviceStep::Welcome { host, name, .. } => self.let_in(host, name),
            // Both pressed Connect, and the other machine's question is the one that goes on: it is up here now.
            DeviceStep::Refused(Refusal::TryLater) if self.is_asked_by_it() => self.stop(None),
            DeviceStep::Refused(why) => self.stop(Some(*why)),
            DeviceStep::OtherHost { .. } => self.stop(Some(Refusal::WrongProof)),
        }
    }

    fn let_in(&mut self, host: &str, name: &str) -> Next {
        if self.connecting.host.is_some() {
            return Next::Nothing;
        }
        let is_it = |sign: &String| *sign == sign_of(host);
        // A phone has nothing to connect to: somebody has its key.
        if !self.connecting.sign.as_ref().is_none_or(is_it) || self.is_phone(host) {
            return self.stop(Some(Refusal::WrongProof));
        }
        let is_known = self.is_vouched(host);
        match self.connecting.state {
            // The other person was faster.
            Pairing::Asks { said_yes, .. } => {
                self.connecting.host = Some((host.to_owned(), name.to_owned()));
                if said_yes {
                    self.finish()
                } else {
                    Next::Nothing
                }
            }
            Pairing::Reaching if is_known => {
                self.connecting.host = Some((host.to_owned(), name.to_owned()));
                self.finish()
            }
            // It could be anyone: this machine was set up anew, or has removed it.
            Pairing::Reaching if !self.connecting.asked_again => {
                self.connecting.asked_again = true;
                self.lines += 1;
                self.connecting.line = self.lines;
                Next::AskAgain { line: self.lines }
            }
            _ => self.stop(Some(Refusal::WrongProof)),
        }
    }

    fn finish(&mut self) -> Next {
        self.connecting.state = Pairing::Finishing;
        Next::CheckItIsThere
    }

    /// Allow was pressed here. `code`: the digits they saw.
    pub fn say_yes(&mut self, code: &str, now: Now) -> Next {
        if self
            .connecting
            .until
            .is_some_and(|until| now.steady >= until)
        {
            return Next::Nothing;
        }
        match &mut self.connecting.state {
            Pairing::Asks {
                code: shown,
                said_yes,
            } if shown == code => *said_yes = true,
            _ => return Next::Nothing,
        }
        if self.connecting.host.is_some() {
            self.finish()
        } else {
            Next::Nothing
        }
    }

    /// Whether it answered the ping of [`Next::CheckItIsThere`]. Save [`Self::is_sharing`] too.
    pub fn is_there(&mut self, line: u64, is_there: bool, now: Now) -> Next {
        if !self.is_on(line) || self.connecting.state != Pairing::Finishing {
            return Next::Leave(None);
        }
        if !is_there {
            return self.lost(line);
        }
        let Some((host, name)) = std::mem::take(&mut self.connecting).host else {
            return Next::Leave(None);
        };
        self.is_sharing = true;
        // What it asked here before is answered with this.
        self.unconfirmed.take_if(|one| one.device == host);
        let asked = self.asking.take_if(|asking| asking.device == host);
        self.allow(host.clone(), name, DeviceKind::Mac, true, false, now);
        Next::Done {
            host,
            asked: asked.map(|asked| asked.guest),
        }
    }

    /// The line with this number broke.
    pub fn lost(&mut self, line: u64) -> Next {
        if !self.is_on(line) {
            return Next::Leave(None);
        }
        self.connecting = Connecting::default();
        Next::Lost
    }

    /// Don't Allow or Cancel was pressed.
    pub fn cancel(&mut self) -> Next {
        self.stop(None)
    }

    fn stop(&mut self, why: Option<Refusal>) -> Next {
        let old = std::mem::take(&mut self.connecting);
        if old.state == Pairing::Idle {
            Next::Nothing
        } else if old.host.is_some_and(|(host, _)| !self.is_vouched(&host)) {
            Next::ForgetMe(why)
        } else {
            Next::Leave(why)
        }
    }

    /// The machine that is being connected asks here at the same time.
    pub fn is_asked_by_it(&self) -> bool {
        let asking = self.asking.as_ref().map(|asking| &*asking.device);
        // Or it was allowed here a moment ago.
        let device = asking.or(self.unconfirmed());
        device.is_some() && device.map(sign_of) == self.connecting.sign
    }

    /// Both people pressed Connect at once: one question is enough. The machine with the lower key goes on with its own, and this one's gives
    /// way: [`Self::pairing`] is idle then, and its line is to be closed.
    fn gives_way_to(&mut self, device: &str) -> bool {
        if self.connecting.state == Pairing::Idle {
            return true;
        }
        // Busy with a third one, or this one goes on.
        if self.connecting.sign != Some(sign_of(device)) || device >= self.identity.id() {
            return false;
        }
        self.connecting = Connecting::default();
        true
    }
}
