use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aere_wire::{DeviceKind, Greeting, Refusal};
use serde::{Deserialize, Serialize};

use crate::handshake::{Device, DeviceStep, HostHandshake, HostStep, new_nonce};
use crate::identity::{Identity, sign_of};
use crate::names::clean_name;

/// How long a new device's question waits for the person.
pub const ANSWER_TIME: Duration = Duration::from_secs(300);
/// This many greetings that would end in a question may begin within [`TRIES_TIME`], on direct lines.
pub const MAX_TRIES: usize = 5;
pub const TRIES_TIME: Duration = Duration::from_secs(300);
/// Questions that came up without the page and got no yes. After these the page has to be open.
pub const MAX_UNASKED_NOES: usize = 3;
/// After a Don't Allow, how long until anyone new may ask again; twice as long after each one more, up to [`MAX_PAUSE`].
const PAUSE: Duration = Duration::from_secs(10);
const MAX_PAUSE: Duration = Duration::from_secs(300);
/// The other machine's question may have begun a little later than this one's.
const PAIRING_TIME: Duration = Duration::from_secs(305);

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
    /// [`Identity::voucher`]. Without a right one the device is asked about again, so a list that another program wrote lets nobody in.
    pub voucher: String,
    pub allowed_at: i64,
    pub last_seen: i64,
    /// It connects without SSH.
    pub is_direct: bool,
    /// Allowed here, while its own person hasn't said yes yet.
    pub is_unconfirmed: bool,
}

/// How a connection came in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// The system let it in with the person's own login.
    Ssh,
    Direct {
        /// [`crate::DirectLine::binding`].
        binding: String,
        /// [`crate::DirectLine::peer`]: this line is somebody's already, and nobody else comes in on it.
        peer: Option<String>,
        /// The person's own other machine, by Tailscale's name for it; `None`: it isn't, or nobody knows.
        own_machine: Option<String>,
    },
}

/// One connection that wants to come in, from its first line until it is let in or refused.
pub struct Guest {
    number: u64,
    is_direct: bool,
    peer: Option<String>,
    own_machine: Option<String>,
    /// [`aere_wire::DirectWord::Connects`] was said on its line: the person there pressed Connect. Without it nobody is asked: one that
    /// was removed here comes back by itself and doesn't know yet.
    pub is_to_connect: bool,
    handshake: HostHandshake,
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
    /// Save [`Gate::devices`], then send [`Greeting::Welcome`]. It is in.
    Welcome {
        device: String,
        kind: DeviceKind,
    },
    /// Send [`Greeting::Waiting`] with [`Asking::code`], and ask the person ([`Gate::asking`]).
    Ask,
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
    is_direct: bool,
}

/// A machine that was allowed here a moment ago, on a direct line, and whose own person hasn't said yes yet.
struct Unconfirmed {
    guest: u64,
    device: String,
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
}

/// What to do on the line to the machine that is being connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    /// Say [`aere_wire::Request::AskAgain`], close the line and dial again. That machine lets this one in, but isn't known here, so both people
    /// have to see digits.
    AskAgain,
    /// Ping it, and say with [`Gate::is_there`] whether it answered: it may have fallen asleep since its person said yes.
    CheckItIsThere,
    /// Save [`Gate::devices`], then say [`aere_wire::Request::Mutual`]. Each opens the other's projects now.
    Done {
        host: String,
    },
    /// Say [`aere_wire::Request::ForgetMe`], then close it: that person said yes already.
    ForgetMe(Option<Refusal>),
    /// Close it. With a reason: tell the person here.
    Leave(Option<Refusal>),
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
    asking: Option<Asking>,
    unconfirmed: Option<Unconfirmed>,
    to_ask_again: BTreeSet<String>,
    tries: Vec<Instant>,
    noes: u32,
    quiet_until: Option<Instant>,
    unasked_noes: usize,
    connecting: Connecting,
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
            name: clean_name(name),
            devices,
            is_sharing,
            is_looking: false,
            guests: 0,
            asking: None,
            unconfirmed: None,
            to_ask_again: BTreeSet::new(),
            tries: Vec::new(),
            noes: 0,
            quiet_until: None,
            unasked_noes: 0,
            connecting: Connecting::default(),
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

    /// Off: end all connections too.
    pub fn set_sharing(&mut self, is_sharing: bool) {
        self.is_sharing = is_sharing;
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
        let (binding, peer, own_machine) = match way {
            Way::Ssh if !self.is_sharing => return Err(Refusal::SharingOff),
            Way::Ssh => (None, None, None),
            Way::Direct {
                binding,
                peer,
                own_machine,
            } => {
                if !self.is_sharing && !self.is_looking && own_machine.is_none() {
                    return Err(Refusal::NotLooking);
                }
                (Some(binding), peer, own_machine)
            }
        };
        self.guests += 1;
        Ok(Guest {
            number: self.guests,
            is_direct: binding.is_some(),
            peer,
            own_machine,
            is_to_connect: false,
            handshake: HostHandshake::new(&self.name, binding, new_nonce()),
            is_counted: false,
            is_waiting: false,
        })
    }

    pub fn hear(&mut self, guest: &mut Guest, greeting: &Greeting, now: Now) -> Step {
        if guest.is_waiting {
            return Step::Nothing;
        }
        // Before this machine says its name and its random bytes.
        if let Greeting::Hello { device, .. } = greeting
            && guest.is_direct
        {
            if !self.may_ask(device, guest) {
                return Step::Refuse(Refusal::NotLooking);
            }
            if !self.may_try(device, guest, now) {
                return Step::Refuse(Refusal::TryLater);
            }
        }
        match guest.handshake.receive(greeting, &self.identity) {
            Ok(HostStep::Send(greeting)) => Step::Send(greeting),
            Ok(HostStep::Proved { device, code }) => self
                .proved(guest, device, code, now)
                .unwrap_or_else(Step::Refuse),
            Err(why) => Step::Refuse(why),
        }
    }

    fn proved(
        &mut self,
        guest: &mut Guest,
        device: Device,
        code: String,
        now: Now,
    ) -> Result<Step, Refusal> {
        if !self.is_sharing && !guest.is_direct {
            return Err(Refusal::SharingOff);
        }
        if guest.peer.as_ref().is_some_and(|peer| *peer != device.id) {
            return Err(Refusal::WrongProof);
        }
        if guest.is_direct && !self.may_ask(&device.id, guest) {
            return Err(Refusal::NotLooking);
        }
        if let Some(index) = self.known(&device.id, guest) {
            let known = &mut self.devices[index];
            known.last_seen = now.unix;
            known.name = device.name;
            known.is_direct |= guest.is_direct;
            // Once a phone, always one, whatever it says it is now.
            let kind = match known.kind {
                DeviceKind::Phone => DeviceKind::Phone,
                DeviceKind::Mac => device.kind,
            };
            return Ok(Step::Welcome {
                device: device.id,
                kind,
            });
        }
        // The page may have closed while the greeting went on.
        if guest.is_direct && !(self.may_be_new(guest) && guest.is_counted) {
            return Err(Refusal::NotLooking);
        }
        let is_quiet = self.quiet_until.is_some_and(|until| now.steady < until);
        if self.asking.is_some() || self.unconfirmed.is_some() || is_quiet {
            return Err(Refusal::TryLater);
        }
        if guest.is_direct && !self.gives_way_to(&device.id) {
            return Err(Refusal::TryLater);
        }
        self.to_ask_again.remove(&device.id);
        guest.is_waiting = true;
        self.asking = Some(Asking {
            guest: guest.number,
            device: device.id,
            name: device.name,
            kind: device.kind,
            code,
            unasked_from: guest.own_machine.clone().filter(|_| !self.is_looking),
            until: now.steady + ANSWER_TIME,
            is_direct: guest.is_direct,
        });
        Ok(Step::Ask)
    }

    /// Its person pressed Connect there, and the person here has the page open, or it is another machine of their own.
    fn may_be_new(&self, guest: &Guest) -> bool {
        let is_own = guest.own_machine.is_some() && self.unasked_noes < MAX_UNASKED_NOES;
        guest.is_direct && guest.is_to_connect && (self.is_looking || is_own)
    }

    fn may_ask(&self, device: &str, guest: &Guest) -> bool {
        let is_listed = self.devices.iter().any(|known| known.id == device);
        self.may_be_new(guest) || self.is_sharing && is_listed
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

    /// Before a new device on a direct line is told this machine's random bytes. From then on it can work out the six digits, before it
    /// goes on and before the person sees anything. A machine in between could begin over and over, until they are the ones the other
    /// machine shows, or begin with both until two of its numbers are the same. So each beginning counts, whatever comes of it, over all
    /// lines and keys. Five in five minutes on each machine are 25 pairs: one chance in 40,000. Only an Allow clears them.
    fn may_try(&mut self, device: &str, guest: &mut Guest, now: Now) -> bool {
        if self.known(device, guest).is_some() {
            return true;
        }
        self.tries
            .retain(|began| now.steady.saturating_duration_since(*began) < TRIES_TIME);
        if self.tries.len() >= MAX_TRIES {
            return false;
        }
        self.tries.push(now.steady);
        guest.is_counted = true;
        true
    }

    /// The person's answer. `code`: the digits they saw, since another device may be asking by now. What it returns is for the guest with
    /// that number; `None`: nobody with these digits asks any more, so nothing was done.
    pub fn answer(&mut self, allow: bool, code: &str, now: Now) -> Option<(u64, Step)> {
        let asked = self.asking.take_if(|asking| asking.code == code)?;
        if !allow {
            self.says_no(&asked, now);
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
            let was_known = self.is_sharing && self.is_vouched(&asked.device);
            self.unconfirmed = Some(Unconfirmed {
                guest: asked.guest,
                device: asked.device.clone(),
                was_known,
            });
            if was_known {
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
        self.devices.push(Allowed {
            voucher: self.identity.voucher(&id, kind),
            id,
            name,
            kind,
            allowed_at: now.unix,
            last_seen: now.unix,
            is_direct,
            is_unconfirmed,
        });
    }

    /// The person here allowed that machine: the list alone can be written by any program of this user.
    fn is_vouched(&self, device: &str) -> bool {
        self.devices.iter().any(|known| {
            known.id == device
                && known.kind == DeviceKind::Mac
                && !known.is_unconfirmed
                && self
                    .identity
                    .has_vouched(device, known.kind, &known.voucher)
        })
    }

    /// `device`, which is in, said [`aere_wire::Request::Mutual`] on a direct line: its person allowed this machine too. Save
    /// [`Self::devices`] and [`Self::is_sharing`].
    pub fn is_mutual(&mut self, device: &str) {
        if self
            .unconfirmed
            .take_if(|one| one.device == device)
            .is_none()
        {
            return;
        }
        self.is_sharing = true;
        for known in &mut self.devices {
            if known.id == device {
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
    /// one's yes. If one of the two people hadn't said yes, it is as if nobody had asked. Save [`Self::devices`].
    pub fn left(&mut self, guest: u64) {
        if let Some(asked) = self.asking.take_if(|asking| asking.guest == guest) {
            self.nothing_came_of(&asked);
        }
        if let Some(left) = self.unconfirmed.take_if(|one| one.guest == guest)
            && !left.was_known
        {
            self.remove(&left.device);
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

    /// The person removed it, or it said [`aere_wire::Request::ForgetMe`]. End its connections.
    pub fn remove(&mut self, device: &str) {
        self.devices.retain(|known| known.id != device);
        self.to_ask_again.remove(device);
        self.unconfirmed.take_if(|one| one.device == device);
    }

    // Time

    /// When something has waited long enough.
    pub fn deadline(&self) -> Option<Instant> {
        let asking = self.asking.as_ref().map(|asking| asking.until);
        asking.into_iter().chain(self.connecting.until).min()
    }

    /// Nobody answered in time: what to do with the guest that asked, and with the line to the machine that is being connected.
    pub fn tick(&mut self, now: Now) -> (Option<(u64, Refusal)>, Next) {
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
        (refused, next)
    }

    // Connecting another machine

    /// The person pressed Connect. `sign`: the machine's mark, where it was found by it. What it returns is for the line before, if there
    /// was one; then dial, say [`aere_wire::DirectWord::Connects`], greet with a [`crate::DeviceHandshake`] and tell [`Self::reached`] each
    /// step of it.
    pub fn connect(&mut self, sign: Option<String>) -> Next {
        let before = self.stop(None);
        self.connecting.state = Pairing::Reaching;
        self.connecting.sign = sign;
        before
    }

    pub fn reached(&mut self, step: &DeviceStep, now: Now) -> Next {
        if self.connecting.state == Pairing::Idle {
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
        if !self.connecting.sign.as_ref().is_none_or(is_it) {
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
                Next::AskAgain
            }
            _ => self.stop(Some(Refusal::WrongProof)),
        }
    }

    fn finish(&mut self) -> Next {
        self.connecting.state = Pairing::Finishing;
        Next::CheckItIsThere
    }

    /// Allow was pressed here. `code`: the digits they saw.
    pub fn say_yes(&mut self, code: &str) -> Next {
        match &mut self.connecting.state {
            Pairing::Asks {
                code: shown,
                said_yes,
            } if shown == code && !*said_yes => *said_yes = true,
            _ => return Next::Nothing,
        }
        if self.connecting.host.is_some() {
            self.finish()
        } else {
            Next::Nothing
        }
    }

    /// Whether it answered the ping of [`Next::CheckItIsThere`]. Save [`Self::is_sharing`] too.
    pub fn is_there(&mut self, is_there: bool, now: Now) -> Next {
        if self.connecting.state != Pairing::Finishing {
            return Next::Nothing;
        }
        if !is_there {
            self.connecting = Connecting::default();
            return Next::Leave(Some(Refusal::Unanswered));
        }
        let Some((host, name)) = std::mem::take(&mut self.connecting).host else {
            return Next::Leave(None);
        };
        self.is_sharing = true;
        self.allow(host.clone(), name, DeviceKind::Mac, true, false, now);
        Next::Done { host }
    }

    /// Don't Allow or Cancel was pressed, or the line broke.
    pub fn cancel(&mut self) -> Next {
        self.stop(None)
    }

    fn stop(&mut self, why: Option<Refusal>) -> Next {
        let old = std::mem::take(&mut self.connecting);
        if old.state == Pairing::Idle {
            Next::Nothing
        } else if old.host.is_some() {
            Next::ForgetMe(why)
        } else {
            Next::Leave(why)
        }
    }

    fn is_asked_by_it(&self) -> bool {
        let asking = self.asking.as_ref().map(|asking| sign_of(&asking.device));
        asking.is_some() && asking == self.connecting.sign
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
