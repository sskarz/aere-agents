//! This machine's screen for the devices that may look at or control it ([`aere_wire::ScreenGrant`]).
//!
//! Rules (matching `MacScreen.swift`, `ScreenHands.swift` and `docs/features/screen.md` in aere-browser):
//! - At most two distinct devices at a time (`MAX_SHARES = 2`).
//! - A device that was stopped here cannot reopen for 20 seconds (`QUIET_AFTER_STOP`).
//! - At most 5 openings in 10 seconds per device (`MAX_OPENINGS`, `OPENINGS_WITHIN`).
//! - Nobody is watched without seeing it: `update_marks` runs before capture starts, and `shows_marks` must return `true`
//!   before any picture leaves or any remote input is performed.
//! - Every message is checked against live `Gate::grants`; control is checked separately (`ScreenGrant::Control`) and live
//!   OS permission (`Screen::may_control`, `AXIsProcessTrusted` on macOS).
//! - Local person goes first: for 1 s after `person_moved_at`, remote input calls `let_go()`.
//! - Held mouse buttons and modifier keys are persisted via `Screen::save_held` so the next start releases them after a crash.
//! - Zero polling while idle: next picture is requested only when `pace.may_go() && desk.has_room(stream)`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

use aere_secure::Now;
use aere_wire::{
    BytesKind, BytesProblem, ControlState, DisplayInfo, Hand, HandsBudget, HandsHeld, HandsRule,
    Heard, Picture, ScreenAway, ScreenButton, ScreenClip, ScreenGrant, ScreenModifiers,
    ScreenOpening, ScreenPace, ScreenSize, ScreenWord,
};
use futures::FutureExt as _;

use super::{Done, Host, Out};
use crate::engine::{CopyGate, PreparedAct, ScreenCapture, ScreenShareInfo};

/// Each active stream keeps the encoder busy.
pub(super) const MAX_SHARES: usize = 2;
/// After Stop on this machine, that device waits before reopening.
pub(super) const QUIET_AFTER_STOP: Duration = Duration::from_secs(20);
/// Per-device opening rate limit.
pub(super) const MAX_OPENINGS: usize = 5;
pub(super) const OPENINGS_WITHIN: Duration = Duration::from_secs(10);
/// Coalesce rapid room/display requests from a viewer.
const REFIT_PAUSE: Duration = Duration::from_millis(250);
/// Coalesce rapid keyframe requests from a viewer (`ScreenWord::Again`).
const AGAIN_PAUSE: Duration = Duration::from_millis(500);
/// Local person moves the mouse or presses a key -> remote input yields for 1 s.
const PERSON_PRIORITY: Duration = Duration::from_secs(1);
/// Aere's own device/permission cards ignore presses for 2 s after remote input.
const DEVICE_CARD_GUARD: Duration = Duration::from_secs(2);
/// Delay before retrying capture after a transient encode error.
const RETRY_PAUSE: Duration = Duration::from_millis(100);
/// Reserve room in `Desk::MAX_WAITING_WORDS` for control words (`Away`, `Control`, `Stopped`).
const COPY_WORD_HEADROOM: usize = 8;
/// Do not start another `Copy` while more than this many words are still queued for a slow viewer.
const COPY_MAX_WAITING_WORDS: usize = 16;
/// Hardware encoder maximum cap.
const MAX_CAPTURE_WIDTH: i64 = 3_840;
const MAX_CAPTURE_HEIGHT: i64 = 2_304;

/// A stream, and the connection it is on.
type At = (u64, i64);

#[derive(Default)]
pub(super) struct Screens {
    shares: BTreeMap<At, Share>,
    stopped_at: HashMap<String, Instant>,
    opened_at: HashMap<String, VecDeque<Instant>>,
    /// When the last remote input action ran (for `is_person_here`).
    last_remote_act: Option<Instant>,
    /// Whether the last persisted held set was non-empty (or failed to clear).
    had_held: bool,
    /// Conservative snapshot last confirmed persisted by `Screen::save_held`.
    last_saved_held: Option<HandsHeld>,
    /// Buttons, modifiers, and keys whose OS release events were skipped or failed.
    pending_releases: HandsHeld,
    /// True when prior-run crash leftovers on disk could not yet be released/cleared.
    /// Blocks new down events and prevents live writes from clobbering the leftovers file.
    leftovers_pending: bool,
    /// Previous OS Accessibility state, to release leftovers when flipped false -> true.
    last_may_control: bool,
    next_turn: u64,
    next_control_gen: u64,
}

struct Share {
    device: String,
    name: String,
    room: ScreenSize,
    wanted_display: Option<i64>,
    display: Option<i64>,
    display_size: ScreenSize,
    size: ScreenSize,
    capture: Option<Box<dyn ScreenCapture>>,
    turn: u64,
    control_gen: u64,
    pace: ScreenPace,
    is_making: bool,
    is_copying: bool,
    /// Generated keys reserved in the journal while an async `Copy` job is in flight.
    copy_keys: Vec<u16>,
    /// Shared cancellation/injection gate for the in-flight async `Copy` job.
    copy_gate: Option<std::sync::Arc<CopyGate>>,
    has_sent: bool,
    last_again: Option<Instant>,
    away: Option<ScreenAway>,
    said_displays: Option<(Vec<DisplayInfo>, Option<i64>)>,
    control: Option<ControlState>,
    rule: HandsRule,
    budget: HandsBudget,
    /// Pending debounced room/display updates.
    pending_room: Option<ScreenSize>,
    pending_display: Option<i64>,
    refit_at: Option<Instant>,
    retry_at: Option<Instant>,
    is_over: bool,
}

impl Screens {
    pub(super) fn mark_leftovers_pending(&mut self) {
        self.leftovers_pending = true;
        self.had_held = true;
        self.last_saved_held = None;
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        let refits = self.shares.values().filter_map(|share| share.refit_at);
        let retries = self.shares.values().filter_map(|share| share.retry_at);
        refits.chain(retries).min()
    }

    /// True if a device's input ran within the last 2 s (local device/permission cards ignore presses then).
    pub(super) fn is_person_here(&self, now: Instant) -> bool {
        self.last_remote_act
            .is_none_or(|at| now.saturating_duration_since(at) >= DEVICE_CARD_GUARD)
    }

    /// Active share descriptors for the local overlay marks and `DoorStatus::screen_shares`.
    pub(super) fn share_infos(&self) -> Vec<ScreenShareInfo> {
        self.shares
            .values()
            .filter(|share| !share.is_over && share.away.is_none())
            .filter_map(|share| {
                Some(ScreenShareInfo {
                    device: share.device.clone(),
                    name: share.name.clone(),
                    display: share.display?,
                    is_controlled: share.control == Some(ControlState::On),
                })
            })
            .collect()
    }

    fn combined_held(&self) -> Option<HandsHeld> {
        let mut combined = self.pending_releases.clone();
        for share in self.shares.values() {
            merge_held(&mut combined, &share.rule.held());
            for &key in &share.copy_keys {
                if key < 128 && !combined.keys.contains(&key) {
                    combined.keys.push(key);
                }
            }
        }
        combined.keys.sort_unstable();
        (!combined.is_empty()).then_some(combined)
    }

    fn active_held_without_pending(&self) -> HandsHeld {
        let mut active = HandsHeld::default();
        for share in self.shares.values() {
            merge_held(&mut active, &share.rule.held());
            for &key in &share.copy_keys {
                if key < 128 && !active.keys.contains(&key) {
                    active.keys.push(key);
                }
            }
        }
        active.keys.sort_unstable();
        active
    }

    fn has_device(&self, device: &str) -> bool {
        self.shares
            .values()
            .any(|share| !share.is_over && share.device == device)
    }

    fn active_devices_except(&self, device: &str) -> usize {
        let mut seen = Vec::new();
        for share in self.shares.values() {
            if !share.is_over && share.device != device && !seen.contains(&share.device) {
                seen.push(share.device.clone());
            }
        }
        seen.len()
    }
}

fn merge_held(into: &mut HandsHeld, other: &HandsHeld) {
    for button in ScreenButton::ALL {
        if other.buttons.contains(&button) && !into.buttons.contains(&button) {
            into.buttons.push(button);
        }
    }
    into.modifiers = into.modifiers.union(other.modifiers);
    for &key in &other.keys {
        if key < 128 && !into.keys.contains(&key) {
            into.keys.push(key);
        }
    }
    into.keys.sort_unstable();
}

fn held_covers(saved: Option<&HandsHeld>, needed: &HandsHeld) -> bool {
    if needed.is_empty() {
        return true;
    }
    let Some(saved) = saved else {
        return false;
    };
    saved.modifiers.contains(needed.modifiers)
        && needed
            .buttons
            .iter()
            .all(|button| saved.buttons.contains(button))
        && needed
            .keys
            .iter()
            .filter(|&&key| key < 128)
            .all(|key| saved.keys.contains(key))
}

fn merge_keys(into: &mut HandsHeld, keys: &[u16]) {
    for &key in keys {
        if key < 128 && !into.keys.contains(&key) {
            into.keys.push(key);
        }
    }
    into.keys.sort_unstable();
}

fn record_failed_act(
    pending: &mut HandsHeld,
    act: &aere_wire::HandAct,
    prev_mods: ScreenModifiers,
    generated_keys: &[u16],
) {
    match act {
        aere_wire::HandAct::Button {
            button,
            is_down: false,
            ..
        } => {
            if !pending.buttons.contains(button) {
                pending.buttons.push(*button);
            }
        }
        aere_wire::HandAct::Key {
            code,
            is_down: false,
        } => merge_keys(pending, &[*code]),
        aere_wire::HandAct::Modifiers(next) => {
            let released = ScreenModifiers(prev_mods.0 & !next.0);
            pending.modifiers = pending.modifiers.union(released);
        }
        aere_wire::HandAct::Text(_)
        | aere_wire::HandAct::Letter(_)
        | aere_wire::HandAct::Copy
        | aere_wire::HandAct::Paste { .. } => merge_keys(pending, generated_keys),
        aere_wire::HandAct::Move { .. }
        | aere_wire::HandAct::Scroll { .. }
        | aere_wire::HandAct::Button { is_down: true, .. }
        | aere_wire::HandAct::Key { is_down: true, .. } => {}
    }
}

fn modifier_release_keys() -> [(ScreenModifiers, u16); 5] {
    [
        (ScreenModifiers::SHIFT, 0x38),
        (ScreenModifiers::CONTROL, 0x3B),
        (ScreenModifiers::OPTION, 0x3A),
        (ScreenModifiers::COMMAND, 0x37),
        (ScreenModifiers::FUNCTION, 0x3F),
    ]
}

fn elapsed_secs(now: Instant) -> f64 {
    // Monotonic seconds relative to an arbitrary first call inside this module.
    // Using a local OnceLock<Instant> avoids wall-clock jumps and never uses SystemTime.
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = *EPOCH.get_or_init(|| now);
    now.saturating_duration_since(start).as_secs_f64()
}

fn fit_for_display(display_size: ScreenSize, room: ScreenSize) -> ScreenSize {
    let capped_room = ScreenSize::new(
        room.width.min(MAX_CAPTURE_WIDTH),
        room.height.min(MAX_CAPTURE_HEIGHT),
    );
    display_size.fitted(capped_room)
}

impl Host {
    pub(super) fn is_screen(&self, at: At) -> bool {
        self.screens.shares.contains_key(&at)
    }

    /// Whether this device is currently viewing this machine's screen.
    pub fn views_screen(&self, device: &str) -> bool {
        self.screens.has_device(device)
    }

    /// Active shares for `DoorStatus::screen_shares`.
    pub fn screen_shares(&self) -> Vec<ScreenShareInfo> {
        self.screens.share_infos()
    }

    /// Whether Aere's own device/permission cards may accept a press right now.
    pub fn is_person_here(&self, now: Now) -> bool {
        self.screens.is_person_here(now.steady)
    }

    #[cfg(test)]
    pub(crate) fn screen_bytes_waiting(&self, at: At) -> usize {
        let (conn, stream) = at;
        self.conns
            .get(&conn)
            .map_or(0, |one| one.desk.stream_bytes_waiting(stream))
    }

    #[cfg(test)]
    pub(crate) fn screen_is_open(&self, at: At) -> bool {
        let (conn, stream) = at;
        self.conns
            .get(&conn)
            .is_some_and(|one| one.desk.is_open(stream))
    }

    #[cfg(test)]
    pub(crate) fn queue_screen_copy_words(&mut self, at: At, count: usize) {
        let (conn, stream) = at;
        if let Some(one) = self.conns.get_mut(&conn) {
            let big = vec![0x42_u8; BytesKind::Screen.window()];
            one.desk.send(stream, &big);
            for _ in 0..count {
                one.desk.say(
                    stream,
                    &ScreenWord::Copied {
                        part: "w".into(),
                        is_last: false,
                    },
                );
            }
        }
    }

    /// Open a new screen stream for `at`.
    pub(super) fn open_screen(&mut self, at: At, what: ScreenOpening, now: Now) {
        let Some(device) = self.device_at(at) else {
            return self.end_stream(at, BytesProblem::NotAllowed);
        };
        let screen = self.engine.screen();
        if !screen.is_offered() {
            return self.end_stream(at, BytesProblem::Refused);
        }
        if self.gate.grants(&device).screen == ScreenGrant::Off {
            return self.end_stream(at, BytesProblem::NotAllowed);
        }
        if let Some(&stopped_at) = self.screens.stopped_at.get(&device) {
            if now.steady.saturating_duration_since(stopped_at) <= QUIET_AFTER_STOP {
                return self.end_stream(at, BytesProblem::Stopped);
            }
            self.screens.stopped_at.remove(&device);
        }
        // At most MAX_SHARES distinct devices at a time (checked before rate limit so blocked 3rd devices get TooMany).
        if self.screens.active_devices_except(&device) >= MAX_SHARES {
            return self.end_stream(at, BytesProblem::TooMany);
        }
        // Rate limit openings per device.
        let times = self.screens.opened_at.entry(device.clone()).or_default();
        while times
            .front()
            .is_some_and(|&t| now.steady.saturating_duration_since(t) >= OPENINGS_WITHIN)
        {
            times.pop_front();
        }
        if times.len() >= MAX_OPENINGS {
            return self.end_stream(at, BytesProblem::Refused);
        }
        times.push_back(now.steady);
        // Replace any existing stream for the same device cleanly.
        let old: Vec<At> = self
            .screens
            .shares
            .iter()
            .filter(|(_, share)| share.device == device)
            .map(|(old_at, _)| *old_at)
            .collect();
        for old_at in old {
            self.drop_share(old_at);
            self.end_stream(old_at, BytesProblem::Lost);
        }
        let name = self
            .gate
            .devices()
            .iter()
            .find(|known| known.id == device)
            .map_or_else(|| "Device".to_owned(), |known| known.name.clone());
        self.screens.next_control_gen += 1;
        let control_gen = self.screens.next_control_gen;
        let share = Share {
            device,
            name,
            room: what.room.bounded(),
            wanted_display: what.display,
            display: None,
            display_size: ScreenSize::new(0, 0),
            size: ScreenSize::new(0, 0),
            capture: None,
            turn: 0,
            control_gen,
            pace: ScreenPace::new(0),
            is_making: false,
            is_copying: false,
            copy_keys: Vec::new(),
            copy_gate: None,
            has_sent: false,
            last_again: None,
            away: None,
            said_displays: None,
            control: None,
            rule: HandsRule::new(),
            budget: HandsBudget::new(),
            pending_room: None,
            pending_display: None,
            refit_at: None,
            retry_at: None,
            is_over: false,
        };
        self.screens.shares.insert(at, share);
        self.follow_screens(now);
        self.out.push(Out::Show);
    }

    pub(super) fn heard_screen(&mut self, at: At, heard: Heard, now: Now) {
        match heard {
            Heard::Opened { .. } => {}
            Heard::Bytes(bytes) => {
                // Screen streams carry words from the viewer, never raw bytes; acknowledge to keep flow control clean.
                self.desk(at, |desk, stream| desk.took(stream, bytes.0.len()));
            }
            Heard::Word(word) => match aere_wire::read::<ScreenWord>(word.as_bytes()) {
                Some(ScreenWord::Room { size }) => {
                    if let Some(share) = self.screens.shares.get_mut(&at) {
                        share.pending_room = Some(size.bounded());
                        share.refit_at.get_or_insert(now.steady + REFIT_PAUSE);
                    }
                }
                Some(ScreenWord::Show { display }) => {
                    if let Some(share) = self.screens.shares.get_mut(&at) {
                        share.pending_display = Some(display);
                        share.refit_at.get_or_insert(now.steady + REFIT_PAUSE);
                    }
                }
                Some(ScreenWord::Again {}) => {
                    if let Some(share) = self.screens.shares.get_mut(&at)
                        && share.last_again.is_none_or(|prev| {
                            now.steady.saturating_duration_since(prev) >= AGAIN_PAUSE
                        })
                        && let Some(capture) = &share.capture
                    {
                        share.last_again = Some(now.steady);
                        capture.again();
                    }
                }
                Some(ScreenWord::Hands { hands }) => self.use_screen(at, hands, now),
                Some(
                    ScreenWord::Displays { .. }
                    | ScreenWord::Away { .. }
                    | ScreenWord::Control { .. }
                    | ScreenWord::Copied { .. }
                    | ScreenWord::Stopped {},
                )
                | None => {}
            },
            Heard::Room => {
                let (conn, stream) = at;
                // Exclude queued `Word` messages (such as large `Copied` chunks) so they never stall pacing.
                // In-flight `under_way` matches `MacScreen.swift` because `Took` is untagged on the shared wire (`RemoteBytes.swift`).
                let pending = self.conns.get(&conn).map_or(0, |one| {
                    one.desk.stream_under_way(stream) + one.desk.stream_bytes_waiting(stream)
                });
                if let Some(share) = self.screens.shares.get_mut(&at)
                    && share.pace.took(pending, elapsed_secs(now.steady))
                    && let Some(capture) = &share.capture
                {
                    capture.carry(share.pace.rate());
                }
                self.request_next_picture(at);
            }
            Heard::Finished => self.desk(at, |desk, stream| desk.finish(stream)),
            Heard::Ended(_) => {
                self.drop_share(at);
                self.update_screen_marks();
                self.out.push(Out::Show);
            }
        }
    }

    /// Control state for a device, checked live against both grant and OS permission.
    fn control_state_of(&mut self, device: &str) -> ControlState {
        if self.gate.grants(device).screen != ScreenGrant::Control {
            return ControlState::Off;
        }
        let allowed = self.engine.screen().may_control();
        if allowed && (!self.screens.last_may_control || self.screens.leftovers_pending) {
            let recovered = self.engine.screen().let_go_of_leftovers();
            // Recovery owns the on-disk journal: always invalidate our cached snapshot
            // so subsequent downs cannot skip a pre-save against stale state.
            self.screens.last_saved_held = None;
            self.screens.had_held = !recovered;
            self.screens.leftovers_pending = !recovered;
            self.screens.last_may_control = recovered;
        } else if !allowed {
            self.screens.last_may_control = false;
        }
        if allowed && !self.screens.leftovers_pending {
            ControlState::On
        } else {
            ControlState::NotAllowedThere
        }
    }

    fn say_screen_word(&mut self, at: At, word: &ScreenWord) {
        self.desk(at, |desk, stream| desk.say(stream, word));
    }

    fn sync_control(&mut self, at: At) -> ControlState {
        let Some(device) = self.screens.shares.get(&at).map(|s| s.device.clone()) else {
            return ControlState::Off;
        };
        let state = self.control_state_of(&device);
        let mut to_release = None;
        let mut changed = false;
        if let Some(share) = self.screens.shares.get_mut(&at)
            && share.control != Some(state)
        {
            if state != ControlState::On
                && let Some(display) = share.display
            {
                let held_mods = share.rule.modifiers();
                let mut acts = share.rule.let_go();
                let copy_keys = std::mem::take(&mut share.copy_keys);
                let copy_was_posted = share.copy_gate.take().is_none_or(|gate| gate.cancel());
                if copy_was_posted {
                    for key in copy_keys {
                        acts.push(aere_wire::HandAct::Key {
                            code: key,
                            is_down: false,
                        });
                    }
                }
                to_release = Some((display, held_mods, acts));
            }
            self.screens.next_control_gen += 1;
            share.control_gen = self.screens.next_control_gen;
            share.is_copying = false;
            share.control = Some(state);
            changed = true;
        }
        if let Some((display, held_mods, acts)) = to_release {
            let screen = self.engine.screen();
            for act in acts {
                if !screen.act(display, act.clone()) {
                    record_failed_act(&mut self.screens.pending_releases, &act, held_mods, &[]);
                }
            }
            self.persist_held();
        }
        if state == ControlState::On
            && !self.screens.pending_releases.is_empty()
            && let Some(display) = self.screens.shares.get(&at).and_then(|s| s.display)
        {
            self.retry_pending_releases(display);
        }
        if changed {
            self.say_screen_word(at, &ScreenWord::Control { state });
            self.update_screen_marks();
        }
        state
    }

    fn use_screen(&mut self, at: At, hands: Vec<Hand>, now: Now) {
        let state = self.sync_control(at);
        if let Some(why) = self.picture_away(at) {
            self.drop_capture(at);
            self.say_away(at, Some(why));
            self.update_screen_marks();
            return;
        }
        let screen = self.engine.screen();
        let can_act = {
            let Some(share) = self.screens.shares.get(&at) else {
                return;
            };
            state == ControlState::On
                && share.capture.is_some()
                && share.has_sent
                && share.away.is_none()
        };
        if !can_act {
            self.release_share_hands(at);
            return;
        }
        // Local person goes first: ignore remote input for 1 s after local pointer/key activity.
        if screen
            .person_moved_at()
            .is_some_and(|moved| now.steady.saturating_duration_since(moved) < PERSON_PRIORITY)
        {
            self.release_share_hands(at);
            return;
        }
        let (conn, stream) = at;
        let words_waiting = self
            .conns
            .get(&conn)
            .map_or(0, |one| one.desk.stream_words_waiting(stream));
        let now_secs = elapsed_secs(now.steady);
        let Some((display, turn, control_gen, mut is_copying, before_rule, before_mods)) =
            self.screens.shares.get(&at).and_then(|share| {
                Some((
                    share.display?,
                    share.turn,
                    share.control_gen,
                    share.is_copying,
                    share.rule.clone(),
                    share.rule.modifiers(),
                ))
            })
        else {
            return;
        };
        if self.screens.leftovers_pending {
            return;
        }
        if !self.screens.pending_releases.is_empty() {
            self.retry_pending_releases(display);
        }
        let mut conservative = self.screens.combined_held().unwrap_or_default();
        let mut over_budget = false;
        let mut acts = Vec::new();
        if let Some(share) = self.screens.shares.get_mut(&at) {
            for hand in hands {
                if !share.budget.takes(&hand, now_secs) {
                    over_budget = true;
                    break;
                }
                let new_acts = share.rule.heed(hand, share.display_size);
                merge_held(&mut conservative, &share.rule.held());
                acts.extend(new_acts);
            }
            if over_budget {
                acts.extend(share.rule.let_go());
            }
        }
        // Plan each action ONCE (including unicode key 0 and live keyboard layout lookup)
        // so the persisted snapshot and executed events are guaranteed identical.
        let prepared_acts: Vec<PreparedAct> = acts
            .into_iter()
            .map(|act| screen.prepare_act(act))
            .collect();
        for prepared in &prepared_acts {
            merge_keys(&mut conservative, &prepared.generated_keys);
        }
        // Write-ahead journal: persist a conservative held-state snapshot covering every
        // intermediate down state and prepared generated key BEFORE posting any event.
        // Fail closed if persistence fails.
        let needs_pre_save = !conservative.is_empty()
            && (!self.screens.had_held
                || !held_covers(self.screens.last_saved_held.as_ref(), &conservative));
        if needs_pre_save {
            if !screen.save_held(Some(&conservative)) {
                if let Some(share) = self.screens.shares.get_mut(&at) {
                    share.rule = before_rule;
                }
                if over_budget {
                    self.release_share_hands(at);
                }
                return;
            }
            self.screens.had_held = true;
            self.screens.last_saved_held = Some(conservative);
        }
        let mut ran_act = false;
        let mut cur_mods = before_mods;
        for prepared in prepared_acts {
            match prepared.act {
                aere_wire::HandAct::Copy => {
                    if is_copying || words_waiting >= COPY_MAX_WAITING_WORDS {
                        continue;
                    }
                    is_copying = true;
                    ran_act = true;
                    let gate = std::sync::Arc::new(CopyGate::new());
                    if let Some(share) = self.screens.shares.get_mut(&at) {
                        share.is_copying = true;
                        share.copy_keys = prepared.generated_keys.clone();
                        share.copy_gate = Some(gate.clone());
                    }
                    let screen = screen.clone();
                    let job = screen
                        .copy_prepared(display, &prepared, gate)
                        .map(move |text| Done::ScreenCopied(at, turn, control_gen, text));
                    self.out.push(Out::Start(job.boxed()));
                }
                _ => {
                    let ok = screen.act_prepared(display, &prepared);
                    if ok {
                        ran_act = true;
                    } else {
                        record_failed_act(
                            &mut self.screens.pending_releases,
                            &prepared.act,
                            cur_mods,
                            &prepared.generated_keys,
                        );
                    }
                    if let aere_wire::HandAct::Modifiers(next) = prepared.act {
                        cur_mods = next;
                    }
                }
            }
        }
        if ran_act {
            self.screens.last_remote_act = Some(now.steady);
        }
        // Clear or tighten the journal ONLY AFTER all release events succeeded.
        // Any skipped/failed releases remain in `pending_releases`, and in-flight
        // `Copy` keys remain in `share.copy_keys`.
        if self.screens.combined_held() != self.screens.last_saved_held {
            self.persist_held();
        }
    }

    fn release_share_hands(&mut self, at: At) {
        let released = self.screens.shares.get_mut(&at).and_then(|share| {
            let held = share.rule.held();
            let acts = share.rule.let_go();
            let copy_keys = std::mem::take(&mut share.copy_keys);
            let copy_was_posted = share.copy_gate.take().is_none_or(|gate| gate.cancel());
            let copy_keys = if copy_was_posted {
                copy_keys
            } else {
                Vec::new()
            };
            (!acts.is_empty() || !copy_keys.is_empty()).then_some((
                share.display,
                held,
                acts,
                copy_keys,
            ))
        });
        if let Some((display, held, acts, copy_keys)) = released {
            if let Some(display) = display {
                let screen = self.engine.screen();
                for act in acts {
                    if !screen.act(display, act.clone()) {
                        record_failed_act(
                            &mut self.screens.pending_releases,
                            &act,
                            held.modifiers,
                            &[],
                        );
                    }
                }
                for key in copy_keys {
                    if !screen.act(
                        display,
                        aere_wire::HandAct::Key {
                            code: key,
                            is_down: false,
                        },
                    ) {
                        merge_keys(&mut self.screens.pending_releases, &[key]);
                    }
                }
            } else {
                // No display handle available to post releases; keep everything pending.
                merge_held(&mut self.screens.pending_releases, &held);
                merge_keys(&mut self.screens.pending_releases, &copy_keys);
            }
            self.persist_held();
        }
    }

    fn retry_pending_releases(&mut self, display: i64) {
        if self.screens.pending_releases.is_empty() {
            return;
        }
        let screen = self.engine.screen();
        if !screen.may_control() || screen.is_locked() {
            return;
        }
        let active = self.screens.active_held_without_pending();
        let mut changed = false;

        let buttons: Vec<ScreenButton> = self.screens.pending_releases.buttons.clone();
        for button in buttons {
            if active.buttons.contains(&button) {
                continue;
            }
            let act = aere_wire::HandAct::Button {
                button,
                is_down: false,
                count: 1,
                at: aere_wire::ScreenPoint::new(0.0, 0.0),
            };
            if screen.act(display, act) {
                self.screens
                    .pending_releases
                    .buttons
                    .retain(|b| *b != button);
                changed = true;
            }
        }

        let keys: Vec<u16> = self.screens.pending_releases.keys.clone();
        for key in keys {
            if active.keys.contains(&key) {
                continue;
            }
            let act = aere_wire::HandAct::Key {
                code: key,
                is_down: false,
            };
            if screen.act(display, act) {
                self.screens.pending_releases.keys.retain(|k| *k != key);
                changed = true;
            }
        }

        // Release each pending modifier individually as a release-only virtual key-up
        // so retrying NEVER posts modifier downs for active shares or skips unposted ups.
        if self
            .screens
            .pending_releases
            .modifiers
            .contains(ScreenModifiers::CAPS_LOCK)
        {
            self.screens.pending_releases.modifiers = ScreenModifiers(
                self.screens.pending_releases.modifiers.0 & !ScreenModifiers::CAPS_LOCK.0,
            );
            changed = true;
        }
        for (flag, vk) in modifier_release_keys() {
            if !self.screens.pending_releases.modifiers.contains(flag)
                || active.modifiers.contains(flag)
            {
                continue;
            }
            if screen.act(
                display,
                aere_wire::HandAct::Key {
                    code: vk,
                    is_down: false,
                },
            ) {
                self.screens.pending_releases.modifiers =
                    ScreenModifiers(self.screens.pending_releases.modifiers.0 & !flag.0);
                changed = true;
            }
        }

        if changed {
            self.persist_held();
        }
    }

    fn persist_held(&mut self) -> bool {
        // Never overwrite or clear prior-run leftovers while recovery is still pending.
        if self.screens.leftovers_pending {
            return false;
        }
        let held = self.screens.combined_held();
        let has_held = held.is_some();
        if !has_held && !self.screens.had_held {
            return true;
        }
        if self.engine.screen().save_held(held.as_ref()) {
            self.screens.had_held = has_held;
            self.screens.last_saved_held = held;
            true
        } else {
            // Keep `had_held` true if clearing/updating failed so recovery stays conservative.
            self.screens.had_held = true;
            false
        }
    }

    pub(super) fn screen_copied(
        &mut self,
        at: At,
        turn: u64,
        control_gen: u64,
        text: Option<String>,
        now: Now,
    ) {
        let Some(share) = self.screens.shares.get_mut(&at) else {
            return;
        };
        if share.turn != turn || share.control_gen != control_gen || share.is_over {
            return;
        }
        share.is_copying = false;
        let copy_keys = std::mem::take(&mut share.copy_keys);
        let copy_was_posted = share.copy_gate.take().is_none_or(|gate| gate.was_posted());
        let display = share.display;
        if !copy_keys.is_empty() {
            if copy_was_posted {
                if let Some(display) = display {
                    let screen = self.engine.screen();
                    for key in copy_keys {
                        if !screen.act(
                            display,
                            aere_wire::HandAct::Key {
                                code: key,
                                is_down: false,
                            },
                        ) {
                            merge_keys(&mut self.screens.pending_releases, &[key]);
                        }
                    }
                } else {
                    merge_keys(&mut self.screens.pending_releases, &copy_keys);
                }
            }
            self.persist_held();
        }
        if self.sync_control(at) != ControlState::On || self.picture_away(at).is_some() {
            return;
        }
        let still_same_gen = self
            .screens
            .shares
            .get(&at)
            .is_some_and(|share| share.turn == turn && share.control_gen == control_gen);
        if !still_same_gen {
            return;
        }
        let parts = text
            .as_deref()
            .and_then(ScreenClip::parts)
            .unwrap_or_else(|| vec![String::new()]);
        let (conn, stream) = at;
        let waiting = self
            .conns
            .get(&conn)
            .map_or(0, |one| one.desk.stream_words_waiting(stream));
        if waiting + parts.len() + COPY_WORD_HEADROOM > aere_wire::Desk::MAX_WAITING_WORDS {
            return;
        }
        let last = parts.len().saturating_sub(1);
        for (index, part) in parts.into_iter().enumerate() {
            self.say_screen_word(
                at,
                &ScreenWord::Copied {
                    part,
                    is_last: index == last,
                },
            );
        }
        self.follow_streams(now);
    }

    /// Returns `Some(away)` when pictures must stop leaving right now (locked, OS permission lost, or overlay marks gone).
    fn picture_away(&self, at: At) -> Option<ScreenAway> {
        let share = self.screens.shares.get(&at)?;
        let screen = self.engine.screen();
        if screen.is_locked() {
            return Some(ScreenAway::Locked);
        }
        if !screen.is_allowed() {
            return Some(ScreenAway::NotAllowedThere);
        }
        if !share
            .display
            .is_some_and(|display| screen.shows_marks(&share.device, display))
        {
            return Some(ScreenAway::Broken);
        }
        None
    }

    pub(super) fn screen_picture(&mut self, at: At, turn: u64, picture: Option<Picture>, now: Now) {
        let active =
            self.screens.shares.get(&at).is_some_and(|share| {
                share.turn == turn && share.capture.is_some() && !share.is_over
            });
        if !active {
            return;
        }
        if let Some(why) = self.picture_away(at) {
            self.drop_capture(at);
            self.say_away(at, Some(why));
            self.update_screen_marks();
            self.follow_streams(now);
            return;
        }
        let encoded = {
            let Some(share) = self.screens.shares.get_mut(&at) else {
                return;
            };
            share.is_making = false;
            picture.and_then(|pic| pic.encode())
        };
        match encoded {
            Some(bytes) if bytes.len() <= Picture::MAX_BYTES => {
                if let Some(share) = self.screens.shares.get_mut(&at) {
                    share.has_sent = true;
                    share.pace.send(bytes.len(), elapsed_secs(now.steady));
                }
                self.desk(at, |desk, stream| desk.send(stream, &bytes));
                self.request_next_picture(at);
            }
            Some(_) => {
                if let Some(share) = self.screens.shares.get(&at)
                    && let Some(capture) = &share.capture
                {
                    capture.again();
                }
                self.request_next_picture(at);
            }
            None => {
                self.drop_capture(at);
                self.say_away(at, Some(ScreenAway::Broken));
                if let Some(share) = self.screens.shares.get_mut(&at) {
                    share.retry_at = Some(now.steady + RETRY_PAUSE);
                }
                self.update_screen_marks();
            }
        }
        self.follow_streams(now);
    }

    pub(super) fn screen_ended(&mut self, at: At, turn: u64, is_stopped: bool, now: Now) {
        let matches = self
            .screens
            .shares
            .get(&at)
            .is_some_and(|share| share.turn == turn && !share.is_over);
        if !matches {
            return;
        }
        if is_stopped {
            if let Some(device) = self.screens.shares.get(&at).map(|s| s.device.clone()) {
                self.stop_screen(&device, now);
            }
        } else {
            self.drop_capture(at);
            self.say_away(at, Some(ScreenAway::Broken));
            if let Some(share) = self.screens.shares.get_mut(&at) {
                share.retry_at = Some(now.steady + RETRY_PAUSE);
            }
            self.update_screen_marks();
            self.follow_streams(now);
        }
    }

    fn request_next_picture(&mut self, at: At) {
        if !self
            .screens
            .shares
            .get(&at)
            .is_some_and(|share| !share.is_over && share.capture.is_some())
        {
            return;
        }
        if let Some(why) = self.picture_away(at) {
            self.drop_capture(at);
            self.say_away(at, Some(why));
            self.update_screen_marks();
            return;
        }
        let (conn, stream) = at;
        let has_room = self
            .conns
            .get_mut(&conn)
            .is_some_and(|one| one.desk.has_room(stream));
        let job = {
            let Some(share) = self.screens.shares.get_mut(&at) else {
                return;
            };
            if share.is_making || share.is_over || !share.pace.may_go() || !has_room {
                return;
            }
            let Some(capture) = &share.capture else {
                return;
            };
            share.is_making = true;
            let turn = share.turn;
            capture
                .next_picture()
                .map(move |picture| Done::ScreenPicture(at, turn, picture))
        };
        self.out.push(Out::Move(job.boxed()));
    }

    fn say_away(&mut self, at: At, away: Option<ScreenAway>) {
        let changed = match self.screens.shares.get_mut(&at) {
            Some(share) if share.away != away => {
                share.away = away;
                true
            }
            _ => false,
        };
        if changed {
            self.say_screen_word(at, &ScreenWord::Away { why: away });
        }
    }

    fn update_screen_marks(&self) {
        let infos = self.screens.share_infos();
        self.engine.screen().update_marks(&infos);
    }

    pub(super) fn follow_screens(&mut self, now: Now) {
        let ats: Vec<At> = self.screens.shares.keys().copied().collect();
        if ats.is_empty() {
            self.update_screen_marks();
            return;
        }
        let screen = self.engine.screen();
        let displays = DisplayInfo::bounded_list(screen.displays());
        let base_away = if screen.is_locked() {
            Some(ScreenAway::Locked)
        } else if !screen.is_allowed() {
            Some(ScreenAway::NotAllowedThere)
        } else if displays.is_empty() {
            Some(ScreenAway::NoDisplay)
        } else {
            None
        };
        for at in ats {
            self.sync_control(at);
            let chosen = {
                let Some(share) = self.screens.shares.get(&at) else {
                    continue;
                };
                displays
                    .iter()
                    .find(|d| Some(d.id) == share.wanted_display)
                    .or_else(|| displays.first())
                    .cloned()
            };
            let shown_id = chosen.as_ref().map(|d| d.id);
            let need_displays = self.screens.shares.get(&at).is_some_and(|share| {
                share
                    .said_displays
                    .as_ref()
                    .is_none_or(|(prev, prev_shown)| *prev != displays || *prev_shown != shown_id)
            });
            if need_displays {
                if let Some(share) = self.screens.shares.get_mut(&at) {
                    share.said_displays = Some((displays.clone(), shown_id));
                }
                self.say_screen_word(
                    at,
                    &ScreenWord::Displays {
                        displays: displays.clone(),
                        shown: shown_id,
                    },
                );
            }
            if let Some(why) = base_away {
                self.drop_capture(at);
                self.say_away(at, Some(why));
                continue;
            }
            let Some(chosen) = chosen else {
                self.drop_capture(at);
                self.say_away(at, Some(ScreenAway::NoDisplay));
                continue;
            };
            // Ensure overlay marks include this share BEFORE checking shows_marks.
            let display_changed = self
                .screens
                .shares
                .get(&at)
                .is_some_and(|share| share.display != Some(chosen.id));
            if display_changed {
                self.drop_capture(at);
            }
            if let Some(share) = self.screens.shares.get_mut(&at) {
                share.display = Some(chosen.id);
                share.display_size = chosen.size;
                share.away = None;
            }
            self.update_screen_marks();
            let device = self
                .screens
                .shares
                .get(&at)
                .map(|share| share.device.clone());
            // Nobody is watched without seeing it.
            let marks_visible = device.is_some_and(|device| screen.shows_marks(&device, chosen.id));
            if !marks_visible {
                self.drop_capture(at);
                self.say_away(at, Some(ScreenAway::Broken));
                continue;
            }
            if !self.screens.pending_releases.is_empty() {
                self.retry_pending_releases(chosen.id);
            }
            let room = self
                .screens
                .shares
                .get(&at)
                .map_or(ScreenSize::new(1_280, 720), |s| s.room);
            let target_size = fit_for_display(chosen.size, room);
            let has_capture = self
                .screens
                .shares
                .get(&at)
                .is_some_and(|share| share.capture.is_some());
            if has_capture {
                if let Some(share) = self.screens.shares.get_mut(&at)
                    && share.size != target_size
                {
                    share.size = target_size;
                    share.pace.fit(target_size.pixels());
                    if let Some(capture) = &share.capture {
                        capture.carry(share.pace.rate());
                        capture.fit(chosen.id, target_size);
                    }
                }
                self.say_away(at, None);
                self.request_next_picture(at);
                continue;
            }
            let pace = ScreenPace::new(target_size.pixels());
            let Some(capture) = screen.start(chosen.id, target_size, pace.rate()) else {
                self.say_away(at, Some(ScreenAway::Broken));
                if let Some(share) = self.screens.shares.get_mut(&at) {
                    share.retry_at = Some(now.steady + RETRY_PAUSE);
                }
                continue;
            };
            self.screens.next_turn += 1;
            let turn = self.screens.next_turn;
            let stopped = capture
                .stopped()
                .map(move |is_stopped| Done::ScreenEnded(at, turn, is_stopped));
            if let Some(share) = self.screens.shares.get_mut(&at) {
                share.size = target_size;
                share.pace = pace;
                share.turn = turn;
                share.is_making = false;
                share.is_copying = false;
                share.copy_keys.clear();
                share.copy_gate = None;
                share.has_sent = false;
                share.retry_at = None;
                share.capture = Some(capture);
            }
            self.out.push(Out::Move(stopped.boxed()));
            self.say_away(at, None);
            self.request_next_picture(at);
        }
        self.update_screen_marks();
        self.follow_streams(now);
    }

    /// The person at this machine pressed Stop.
    pub fn stop_screen(&mut self, device: &str, now: Now) {
        self.screens
            .stopped_at
            .insert(device.to_owned(), now.steady);
        let ats: Vec<At> = self
            .screens
            .shares
            .iter()
            .filter(|(_, share)| share.device == device)
            .map(|(at, _)| *at)
            .collect();
        for at in ats {
            self.desk(at, |desk, stream| desk.drop_waiting(stream));
            self.say_screen_word(at, &ScreenWord::Stopped {});
            self.drop_share(at);
            self.end_stream(at, BytesProblem::Stopped);
        }
        self.update_screen_marks();
        self.follow_streams(now);
        self.out.push(Out::Show);
    }

    pub(super) fn screen_grants_changed(&mut self, device: &str, now: Now) {
        let ats: Vec<At> = self
            .screens
            .shares
            .iter()
            .filter(|(_, share)| share.device == device)
            .map(|(at, _)| *at)
            .collect();
        for at in ats {
            self.sync_control(at);
        }
        self.follow_streams(now);
    }

    pub(super) fn end_screens_of(&mut self, device: &str, why: BytesProblem, now: Now) {
        let ats: Vec<At> = self
            .screens
            .shares
            .iter()
            .filter(|(_, share)| share.device == device)
            .map(|(at, _)| *at)
            .collect();
        for at in ats {
            self.drop_share(at);
        }
        for conn in self.conns_of(device) {
            if let Some(one) = self.conns.get_mut(&conn) {
                one.desk.end_all(BytesKind::Screen, why);
                self.shells.use_desk(conn);
            }
        }
        self.update_screen_marks();
        self.follow_streams(now);
        self.out.push(Out::Show);
    }

    pub(super) fn leave_screens(&mut self, conn: u64, _now: Now) {
        let ats: Vec<At> = self
            .screens
            .shares
            .keys()
            .filter(|(c, _)| *c == conn)
            .copied()
            .collect();
        if ats.is_empty() {
            return;
        }
        for at in ats {
            self.drop_share(at);
        }
        self.update_screen_marks();
        self.out.push(Out::Show);
    }

    pub(super) fn tick_screens(&mut self, now: Now) {
        let mut refit = false;
        let mut retry = false;
        for share in self.screens.shares.values_mut() {
            if share.refit_at.is_some_and(|at| now.steady >= at) {
                share.refit_at = None;
                if let Some(room) = share.pending_room.take() {
                    share.room = room;
                }
                if let Some(display) = share.pending_display.take() {
                    share.wanted_display = Some(display);
                }
                refit = true;
            }
            if share.retry_at.is_some_and(|at| now.steady >= at) {
                share.retry_at = None;
                retry = true;
            }
        }
        if refit || retry {
            self.follow_screens(now);
        }
    }

    fn drop_capture(&mut self, at: At) {
        self.release_share_hands(at);
        // Drop any queued picture bytes so stale frames never leave after lock, revoke, or marks loss.
        self.desk(at, |desk, stream| desk.drop_waiting(stream));
        if let Some(share) = self.screens.shares.get_mut(&at) {
            share.turn += 1;
            self.screens.next_control_gen += 1;
            share.control_gen = self.screens.next_control_gen;
            share.is_making = false;
            share.is_copying = false;
            share.has_sent = false;
            if let Some(capture) = share.capture.take() {
                capture.end();
            }
        }
    }

    fn drop_share(&mut self, at: At) {
        self.drop_capture(at);
        if let Some(mut share) = self.screens.shares.remove(&at) {
            share.is_over = true;
        }
    }
}
