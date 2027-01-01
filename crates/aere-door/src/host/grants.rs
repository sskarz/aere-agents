//! What each device may on this machine besides opening projects ([`Grants`]). It is off until the person says yes here, in Settings or on
//! the card that comes when the device asks, and they can take it back at any time: what is open ends at once.
//!
//! What was said lasts in the list of devices, signed ([`aere_secure::Gate::sign_grants`]).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use aere_secure::Now;
use aere_wire::{BytesKind, BytesProblem, Event, GrantAsk, GrantState, Grants, ScreenGrant};

use super::{CANT, Host, NOT_ALLOWED, Out, Who};

/// Nobody answered: as good as a no.
const ANSWER_TIME: Duration = Duration::from_secs(300);
/// After a no, and twice as long after each further one: a device that somebody else holds could go on asking until a card is pressed
/// by mistake.
const COOL_DOWN: Duration = Duration::from_secs(10);
const MAX_REFUSALS: u32 = 3;

/// Whether `port` on this machine's loopback may be forwarded to another machine: a program's port
/// from 1024 up (never one Aere puts other machines' sites at, 43,000 to 43,999) and never one of
/// Aere's own door ports (47,370 to 47,373). The engine's own `[web]` port is refused by
/// [`Host::may_use_ports`]' caller through [`crate::engine::Engine::own_port`].
pub(crate) fn may_open_port(port: u16) -> bool {
    port != 0 && aere_wire::may_open(i64::from(port)) && !crate::PORTS.contains(&port)
}

const IS_ASKING: &str = "That machine is asking about something else. Answer that first.";
const ASK_THERE: &str = "Allow it on that machine, in Settings, Your machines.";
const SAID_NO: &str = "That machine said no just now. Try again in a moment.";

#[derive(Default)]
pub(super) struct Wishes {
    /// The person is asked about this one.
    asking: Option<Wish>,
    until: Option<Instant>,
    said_no: HashMap<String, GrantAsk>,
    /// Those that got no yes, how often, and until when they may not ask again.
    refused: HashMap<String, (u32, Instant)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Wish {
    pub device: String,
    pub ask: GrantAsk,
}

impl Wishes {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.until
    }

    fn settle(&mut self) {
        self.asking = None;
        self.until = None;
    }
}

impl Host {
    /// What the person here has to answer ([`Host::answer_wish`]).
    pub fn wish(&self) -> Option<&Wish> {
        self.wishes.asking.as_ref()
    }

    /// Whether this machine's own loopback sites may be opened for `device` (`host::ports`).
    /// Every other computer of the person's that was allowed here and still may come in may:
    /// there is no separate switch for it, only the device's own yes. Never a phone. Each port is
    /// checked by [`may_open_port`] and the engine's own listeners by
    /// [`crate::engine::Engine::own_port`].
    pub(super) fn may_use_ports(&self, device: &str, is_phone: bool) -> bool {
        !is_phone && !self.gate.is_phone(device) && self.gate.is_still_allowed(device)
    }

    // Browser guests are the other side of the door: this computer opens another machine's chat
    // and runs its agent's step in this computer's browser only after the person here presses
    // Allow on the card for that chat and site (`reach/guests.rs`, `docs/who-may.md`). That card
    // is never answered by a device's grant, by full access, or for good in this run of the engine.

    /// What this machine has to offer at all.
    fn offers(&self) -> Vec<BytesKind> {
        let mut offers = vec![BytesKind::Terminal];
        if self.engine.screen().is_offered() {
            offers.push(BytesKind::Screen);
        }
        offers
    }

    fn grant_state(&self, device: &str) -> GrantState {
        let asking = self.wish().filter(|wish| wish.device == device);
        GrantState {
            grants: self.gate.grants(device),
            offers: self
                .offers()
                .into_iter()
                .map(|kind| kind.name().to_owned())
                .collect(),
            asking: asking.map(|wish| wish.ask),
            said_no: self.wishes.said_no.get(device).copied(),
            work: self.work_for(device),
        }
    }

    /// The terminals first: a page that hears it may have one then knows which there are.
    pub(super) fn say_grants(&mut self) {
        self.say_shells();
        for (conn, state) in self.new_grants() {
            self.say(conn, Event::Grants { state });
        }
    }

    /// For those who heard something else last. They count as said.
    pub(super) fn new_grants(&mut self) -> Vec<(u64, GrantState)> {
        let conns = self.conns.iter().filter_map(|(conn, one)| {
            let Who::In(device, _) = &one.who else {
                return None;
            };
            let state = self.grant_state(device);
            (one.grants.as_ref() != Some(&state)).then_some((*conn, state))
        });
        let conns: Vec<_> = conns.collect();
        for (conn, state) in &conns {
            if let Some(one) = self.conns.get_mut(conn) {
                one.grants = Some(state.clone());
            }
        }
        conns
    }

    /// The person here decided, in Settings or on the card. False: there is no such device, or a remote device acted within
    /// the last two seconds while expanding permissions (taking away always works).
    pub fn grant(&mut self, device: &str, grants: Grants, now: Now) -> bool {
        let before = self.gate.grants(device);
        let screen_rank = |grant: ScreenGrant| match grant {
            ScreenGrant::Off => 0_u8,
            ScreenGrant::Look => 1,
            ScreenGrant::Control => 2,
        };
        let is_expanding = (grants.terminal && !before.terminal)
            || screen_rank(grants.screen) > screen_rank(before.screen);
        if is_expanding && !self.is_person_here(now) {
            return false;
        }
        let screen_offered = self.engine.screen().is_offered();
        // Only what can be had here.
        let grants = Grants {
            screen: if screen_offered {
                grants.screen
            } else {
                ScreenGrant::Off
            },
            ..grants
        };
        if !self.gate.grant(device, grants) {
            return false;
        }
        self.wishes.said_no.remove(device);
        self.wishes.refused.remove(device);
        // They answered it that way.
        if self.wish().is_some_and(|wish| wish.device == device) {
            self.wishes.settle();
        }
        self.out.push(Out::Save);
        if !grants.terminal {
            self.end_shells_of(device, BytesProblem::NotAllowed, now);
        }
        if grants.screen == ScreenGrant::Off {
            self.end_screens_of(device, BytesProblem::NotAllowed, now);
        } else {
            if before.screen == ScreenGrant::Off {
                self.engine.screen().ask_screen_access();
            }
            if grants.screen == ScreenGrant::Control && before.screen != ScreenGrant::Control {
                self.engine.screen().ask_control_access();
            }
            self.screen_grants_changed(device, now);
        }
        self.say_grants();
        true
    }

    /// It wants none of it any more, by its own word. A no from here still counts, and a question it takes back that way is one: else it could ask
    /// again and again.
    pub(super) fn gives_back(&mut self, device: &str, now: Now) {
        if self.wish().is_some_and(|wish| wish.device == device) {
            self.refuse_wish(now);
        }
        let refused = self.wishes.refused.get(device).copied();
        self.grant(device, Grants::NONE, now);
        if let Some(refused) = refused {
            self.wishes.refused.insert(device.to_owned(), refused);
        }
    }

    /// A device asks for one of them. `None`: the person here is asked, or needn't be.
    pub(super) fn wants(&mut self, device: &str, ask: GrantAsk, now: Now) -> Option<String> {
        let no = |why: &str| Some(why.to_owned());
        if !self.gate.is_still_allowed(device) {
            return no(NOT_ALLOWED);
        }
        if !self.offers().contains(&ask.kind()) {
            return no(CANT);
        }
        if self.gate.grants(device).has(ask) {
            return None;
        }
        if let Some(wish) = self.wish() {
            let is_it = wish.device == device && wish.ask == ask;
            return if is_it { None } else { no(IS_ASKING) };
        }
        if self.gate.asking().is_some() || self.gate.unconfirmed().is_some() {
            return no(IS_ASKING);
        }
        if let Some((count, until)) = self.wishes.refused.get(device) {
            if *count >= MAX_REFUSALS {
                return no(ASK_THERE);
            }
            if now.steady < *until {
                return no(SAID_NO);
            }
        }
        self.wishes.said_no.remove(device);
        let device = device.to_owned();
        self.wishes.asking = Some(Wish { device, ask });
        self.wishes.until = Some(now.steady + ANSWER_TIME);
        self.out.push(Out::Show);
        self.say_grants();
        None
    }

    /// `None`: Don't Allow. False: nobody asks for that any more.
    pub fn answer_wish(&mut self, about: &Wish, picked: Option<Grants>, now: Now) -> bool {
        if self.wish() != Some(about) {
            return false;
        }
        // Allow under a card where nothing new was picked says no.
        let has = self.gate.grants(&about.device);
        match picked.filter(|picked| *picked != has || picked.has(about.ask)) {
            Some(picked) => self.grant(&about.device, picked, now),
            None => {
                self.refuse_wish(now);
                true
            }
        }
    }

    fn refuse_wish(&mut self, now: Now) {
        let Some(Wish { device, ask }) = self.wishes.asking.take() else {
            return;
        };
        self.wishes.settle();
        let refused = self.wishes.refused.get(&device);
        let count = refused.map_or(0, |(count, _)| *count) + 1;
        let until = now.steady + COOL_DOWN * 2_u32.pow(count.min(MAX_REFUSALS) - 1);
        self.wishes.refused.insert(device.clone(), (count, until));
        self.wishes.said_no.insert(device, ask);
        self.out.push(Out::Show);
        self.say_grants();
    }

    pub(super) fn tick_wishes(&mut self, now: Now) {
        if self.wishes.until.is_some_and(|until| now.steady >= until) {
            self.refuse_wish(now);
        }
    }

    /// It is in again: what it was told before is old.
    pub(super) fn is_back(&mut self, device: &str) {
        self.wishes.said_no.remove(device);
    }

    /// The person let it in once more, here or by connecting it from here. That is no yes to a terminal, whatever else of it is connected
    /// still.
    pub fn is_let_in_anew(&mut self, device: &str, now: Now) {
        self.drop_grants(device, false, now);
        self.say_grants();
    }

    /// It is taken out, or may not come in for now (`is_for_good`: false): a question of it is over, and so is what it opened.
    pub(super) fn drop_grants(&mut self, device: &str, is_for_good: bool, now: Now) {
        if self.wish().is_some_and(|wish| wish.device == device) {
            self.wishes.settle();
            self.out.push(Out::Show);
        }
        if is_for_good {
            self.wishes.said_no.remove(device);
            self.wishes.refused.remove(device);
        }
        self.end_shells_of(device, BytesProblem::NotAllowed, now);
        self.end_screens_of(device, BytesProblem::NotAllowed, now);
        self.end_ports_of(device);
        self.end_works_of(device, now);
    }
}
