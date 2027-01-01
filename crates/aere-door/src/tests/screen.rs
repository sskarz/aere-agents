//! This machine's screen for the devices that may look at or control it: grants, overlay marks before pictures or input,
//! Stop cooldown, two-device cap, live control permission check, local person priority, device-card guard, rate budget,
//! and crash-recovery held state.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aere_wire::{
    BytesKind, BytesProblem, ControlState, Desk, DeviceKind, DisplayInfo, Event, GrantAsk,
    GrantState, Grants, Hand, HandAct, HandsHeld, Heard, Picture, PictureReader, Request as Asked,
    ScreenAway, ScreenButton, ScreenGrant, ScreenModifiers, ScreenOpening, ScreenPoint, ScreenSize,
    ScreenWord,
};
use futures::FutureExt as _;
use futures::future::BoxFuture;
use tokio::sync::Notify;

use super::room::{Phone, Room};
use crate::engine::{CopyGate, PreparedAct, Screen, ScreenCapture, ScreenShareInfo};
use crate::host::Wish;

const SECOND: Duration = Duration::from_secs(1);

const LOOK: Grants = Grants {
    screen: ScreenGrant::Look,
    terminal: false,
};
const CONTROL: Grants = Grants {
    screen: ScreenGrant::Control,
    terminal: false,
};
const TERMINAL: Grants = Grants {
    screen: ScreenGrant::Off,
    terminal: true,
};

#[derive(Clone, Debug, PartialEq)]
enum JournalEvent {
    Save(Option<HandsHeld>, bool),
    Act(HandAct),
}

#[derive(Default)]
struct FakeScreenState {
    offered: bool,
    allowed: bool,
    may_control: bool,
    locked: bool,
    shows_marks: bool,
    displays: Vec<DisplayInfo>,
    marks: Vec<ScreenShareInfo>,
    acts: Vec<(i64, HandAct)>,
    saved_held: Option<HandsHeld>,
    journal_log: Vec<JournalEvent>,
    fail_save_held: bool,
    fail_clear_held: bool,
    fail_releases: bool,
    fail_release_keys: Vec<u16>,
    fail_text_act: bool,
    fail_leftovers: bool,
    report_generated_keys: bool,
    resolved_key_override: Option<(u16, bool)>,
    prepared_log: Vec<PreparedAct>,
    copy_async_gate: bool,
    copy_inject_count: usize,
    save_calls: usize,
    leftover_calls: usize,
    ask_screen_calls: usize,
    ask_control_calls: usize,
    again_calls: usize,
    copy_calls: usize,
    person_moved_at: Option<Instant>,
    copy_result: Option<String>,
    pictures: VecDeque<Option<Picture>>,
    picture_notify: Arc<Notify>,
    capture_ends: usize,
}

#[derive(Clone)]
struct FakeScreen(Arc<Mutex<FakeScreenState>>);

impl FakeScreen {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(FakeScreenState {
            offered: true,
            allowed: true,
            may_control: true,
            locked: false,
            shows_marks: true,
            displays: vec![DisplayInfo {
                id: 1,
                name: "Studio Display".into(),
                size: ScreenSize::new(1_001, 501),
            }],
            ..FakeScreenState::default()
        })))
    }

    fn push_picture(&self, picture: Option<Picture>) {
        let notify = {
            let mut state = self.0.lock().unwrap();
            state.pictures.push_back(picture);
            state.picture_notify.clone()
        };
        notify.notify_waiters();
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeScreenState> {
        self.0.lock().unwrap()
    }
}

struct FakeCapture {
    state: Arc<Mutex<FakeScreenState>>,
    stop_notify: Arc<Notify>,
}

impl ScreenCapture for FakeCapture {
    fn next_picture(&self) -> BoxFuture<'static, Option<Picture>> {
        let state = self.state.clone();
        async move {
            loop {
                let notify = {
                    let mut guard = state.lock().unwrap();
                    if let Some(pic) = guard.pictures.pop_front() {
                        return pic;
                    }
                    guard.picture_notify.clone()
                };
                notify.notified().await;
            }
        }
        .boxed()
    }

    fn again(&self) {
        self.state.lock().unwrap().again_calls += 1;
    }
    fn fit(&self, _display: i64, _size: ScreenSize) {}
    fn carry(&self, _rate: f64) {}

    fn stopped(&self) -> BoxFuture<'static, bool> {
        let notify = self.stop_notify.clone();
        async move {
            notify.notified().await;
            false
        }
        .boxed()
    }

    fn end(&self) {
        self.state.lock().unwrap().capture_ends += 1;
    }
}

impl Screen for FakeScreen {
    fn is_offered(&self) -> bool {
        self.state().offered
    }

    fn is_allowed(&self) -> bool {
        self.state().allowed
    }

    fn may_control(&self) -> bool {
        self.state().may_control
    }

    fn is_locked(&self) -> bool {
        self.state().locked
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        self.state().displays.clone()
    }

    fn shows_marks(&self, device: &str, display: i64) -> bool {
        let state = self.state();
        state.shows_marks
            && state
                .marks
                .iter()
                .any(|mark| mark.device == device && mark.display == display)
    }

    fn update_marks(&self, shares: &[ScreenShareInfo]) {
        self.state().marks = shares.to_vec();
    }

    fn start(
        &self,
        _display: i64,
        _size: ScreenSize,
        _rate: f64,
    ) -> Option<Box<dyn ScreenCapture>> {
        Some(Box::new(FakeCapture {
            state: self.0.clone(),
            stop_notify: Arc::new(Notify::new()),
        }))
    }

    fn act(&self, display: i64, act: HandAct) -> bool {
        let mut state = self.state();
        let is_release = matches!(
            act,
            HandAct::Button { is_down: false, .. }
                | HandAct::Key { is_down: false, .. }
                | HandAct::Modifiers(ScreenModifiers::NONE)
        );
        let is_key_blocked = matches!(
            act,
            HandAct::Key {
                code,
                is_down: false,
            } if state.fail_release_keys.contains(&code)
        );
        if (is_release && state.fail_releases)
            || is_key_blocked
            || (matches!(act, HandAct::Text(_)) && state.fail_text_act)
        {
            return false;
        }
        state.journal_log.push(JournalEvent::Act(act.clone()));
        state.acts.push((display, act));
        true
    }

    fn generated_keys(&self, act: &HandAct) -> Vec<u16> {
        if !self.state().report_generated_keys {
            return Vec::new();
        }
        let mut keys = Vec::new();
        match act {
            HandAct::Text(text) => {
                if text.contains('\n') {
                    keys.push(0x24);
                }
                if text.contains('\t') {
                    keys.push(0x30);
                }
                if text.chars().any(|ch| ch != '\n' && ch != '\t') {
                    keys.push(0x00);
                }
            }
            HandAct::Letter(_) => {
                let code = self
                    .state()
                    .resolved_key_override
                    .map_or(0x00, |(code, _)| code);
                keys.push(code);
            }
            HandAct::Copy => keys.push(0x08),
            HandAct::Paste { .. } => keys.push(0x09),
            _ => {}
        }
        keys.sort_unstable();
        keys
    }

    fn prepare_act(&self, act: HandAct) -> PreparedAct {
        let state = self.state();
        if !state.report_generated_keys {
            return PreparedAct::plain(act, Vec::new());
        }
        let resolved_key = if matches!(act, HandAct::Letter(_)) {
            state.resolved_key_override
        } else {
            None
        };
        drop(state);
        let generated_keys = self.generated_keys(&act);
        PreparedAct {
            act,
            generated_keys,
            resolved_key,
        }
    }

    fn act_prepared(&self, display: i64, prepared: &PreparedAct) -> bool {
        self.state().prepared_log.push(prepared.clone());
        self.act(display, prepared.act.clone())
    }

    fn copy(&self, _display: i64) -> BoxFuture<'static, Option<String>> {
        let mut state = self.state();
        state.copy_calls += 1;
        let text = state.copy_result.clone();
        std::future::ready(text).boxed()
    }

    fn copy_prepared(
        &self,
        _display: i64,
        _prepared: &PreparedAct,
        gate: Arc<CopyGate>,
    ) -> BoxFuture<'static, Option<String>> {
        let shared = self.0.clone();
        let async_gate = {
            let mut state = shared.lock().unwrap();
            state.copy_calls += 1;
            state.copy_async_gate
        };
        if !async_gate {
            let text = gate.try_inject(|| {
                let mut state = shared.lock().unwrap();
                state.copy_inject_count += 1;
                state.copy_result.clone()
            });
            return std::future::ready(text.flatten()).boxed();
        }
        async move {
            gate.try_inject(|| {
                let mut state = shared.lock().unwrap();
                state.copy_inject_count += 1;
                state.copy_result.clone()
            })
            .flatten()
        }
        .boxed()
    }

    fn ask_screen_access(&self) {
        self.state().ask_screen_calls += 1;
    }

    fn ask_control_access(&self) {
        self.state().ask_control_calls += 1;
    }

    fn save_held(&self, held: Option<&HandsHeld>) -> bool {
        let mut state = self.state();
        state.save_calls += 1;
        let ok = if held.is_some() {
            !state.fail_save_held
        } else {
            !state.fail_clear_held && !state.fail_save_held
        };
        state
            .journal_log
            .push(JournalEvent::Save(held.cloned(), ok));
        if ok {
            state.saved_held = held.cloned();
        }
        ok
    }

    fn let_go_of_leftovers(&self) -> bool {
        let mut state = self.state();
        state.leftover_calls += 1;
        if state.fail_leftovers {
            return false;
        }
        state.saved_held = None;
        true
    }

    fn person_moved_at(&self) -> Option<Instant> {
        self.state().person_moved_at
    }
}

#[derive(Default)]
struct Viewer {
    conn: u64,
    desk: Desk,
    grants: Vec<GrantState>,
    heard: Vec<(i64, Heard)>,
    reader: PictureReader,
    pictures: Vec<Picture>,
}

impl Viewer {
    async fn go(&mut self, room: &mut Room) {
        loop {
            for (stream, message) in self.desk.said() {
                let line = aere_wire::line(&Asked::Stream { stream, message });
                room.line(self.conn, &line).await;
            }
            let events = room.events(self.conn);
            if events.is_empty() {
                return;
            }
            for event in events {
                match event {
                    Event::Stream { stream, message } => self.desk.hear(stream, message),
                    Event::Grants { state } => self.grants.push(state),
                    _ => {}
                }
                for (stream, heard) in self.desk.heard() {
                    if let Heard::Bytes(bytes) = &heard {
                        self.pictures.extend(self.reader.take(&bytes.0));
                        self.desk.took(stream, bytes.0.len());
                    }
                    self.heard.push((stream, heard));
                }
            }
        }
    }

    async fn open(&mut self, room: &mut Room, display: Option<i64>) -> i64 {
        let opening = ScreenOpening {
            room: ScreenSize::new(1_280, 720),
            display,
        };
        let stream = self.desk.open(BytesKind::Screen, &opening);
        self.go(room).await;
        stream
    }

    fn words(&mut self) -> Vec<ScreenWord> {
        std::mem::take(&mut self.heard)
            .into_iter()
            .filter_map(|(_, heard)| match heard {
                Heard::Word(word) => aere_wire::read(word.as_bytes()),
                _ => None,
            })
            .collect()
    }
}

fn keyframe() -> Picture {
    Picture {
        is_whole: true,
        size: ScreenSize::new(1_000, 500),
        units: vec![vec![0x67, 1], vec![0x68, 2], vec![0x65, 3, 4]],
    }
}

async fn setup(grants: Option<Grants>) -> (Room, Phone, FakeScreen, Viewer) {
    let mut room = Room::new();
    let screen = FakeScreen::new();
    room.engine.state().screen = Some(Arc::new(screen.clone()));
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    let mut viewer = Viewer {
        conn,
        ..Viewer::default()
    };
    room.wait(SECOND).await;
    viewer.go(&mut room).await;
    if let Some(grants) = grants {
        assert!(room.host.grant(phone.identity.id(), grants, room.now));
        room.settle().await;
        viewer.go(&mut room).await;
    }
    (room, phone, screen, viewer)
}

#[tokio::test]
async fn screen_requires_its_own_grant_and_asks_for_it() {
    let (mut room, phone, screen, mut viewer) = setup(None).await;
    let state = viewer.grants.pop().expect("grant state");
    assert_eq!(state.offers, ["terminal", "screen"]);
    assert_eq!(state.grants, Grants::NONE);

    viewer.open(&mut room, None).await;
    assert_eq!(
        viewer.heard.pop().map(|(_, h)| h),
        Some(Heard::Ended(Some(BytesProblem::NotAllowed)))
    );

    // Asking for Look opens a wish card for Look.
    let ask = Asked::AskGrant {
        id: "ask-look".into(),
        ask: GrantAsk::Look,
    };
    assert_eq!(room.press(viewer.conn, &ask).await, None);
    let wish = Wish {
        device: phone.identity.id().to_owned(),
        ask: GrantAsk::Look,
    };
    assert_eq!(room.host.wish(), Some(&wish));
    assert!(room.host.answer_wish(&wish, Some(LOOK), room.now));
    room.settle().await;
    viewer.go(&mut room).await;
    assert_eq!(screen.state().ask_screen_calls, 1);
    assert_eq!(screen.state().ask_control_calls, 0);

    // Asking for Control asks separately.
    let ask_ctrl = Asked::AskGrant {
        id: "ask-ctrl".into(),
        ask: GrantAsk::Control,
    };
    assert_eq!(room.press(viewer.conn, &ask_ctrl).await, None);
    let ctrl_wish = Wish {
        device: phone.identity.id().to_owned(),
        ask: GrantAsk::Control,
    };
    assert_eq!(room.host.wish(), Some(&ctrl_wish));
    assert!(room.host.answer_wish(&ctrl_wish, Some(CONTROL), room.now));
    assert_eq!(screen.state().ask_control_calls, 1);
}

#[tokio::test]
async fn no_picture_leaves_without_visible_marks() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    screen.state().shows_marks = false;
    screen.push_picture(Some(keyframe()));
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.pictures.is_empty());
    assert!(viewer.words().contains(&ScreenWord::Away {
        why: Some(ScreenAway::Broken),
    }));
}

#[tokio::test]
async fn stop_ends_share_immediately_and_enforces_cooldown() {
    let (mut room, phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert_eq!(viewer.pictures.len(), 1);
    assert!(!screen.state().marks.is_empty());

    room.host.stop_screen(phone.identity.id(), room.now);
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(screen.state().marks.is_empty());
    assert!(viewer.words().contains(&ScreenWord::Stopped {}));

    // Reopening immediately is refused with Stopped.
    viewer.open(&mut room, None).await;
    assert_eq!(
        viewer.heard.pop().map(|(_, h)| h),
        Some(Heard::Ended(Some(BytesProblem::Stopped)))
    );

    // After 20 seconds cooldown, reopening succeeds.
    room.wait(Duration::from_secs(21)).await;
    screen.push_picture(Some(keyframe()));
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert_eq!(viewer.pictures.len(), 2);
}

#[tokio::test]
async fn at_most_two_devices_may_view_at_once() {
    let (mut room, _p1, screen, mut v1) = setup(Some(LOOK)).await;
    let p2 = Phone::new(DeviceKind::Mac);
    let p3 = Phone::new(DeviceKind::Phone);
    let c2 = room.come_in(&p2).await;
    let c3 = room.come_in(&p3).await;
    room.host.grant(p2.identity.id(), LOOK, room.now);
    room.host.grant(p3.identity.id(), LOOK, room.now);
    room.settle().await;
    let mut v2 = Viewer {
        conn: c2,
        ..Viewer::default()
    };
    let mut v3 = Viewer {
        conn: c3,
        ..Viewer::default()
    };
    v1.open(&mut room, None).await;
    v2.open(&mut room, None).await;
    v3.open(&mut room, None).await;
    assert_eq!(screen.state().marks.len(), 2);
    assert_eq!(
        v3.heard.pop().map(|(_, h)| h),
        Some(Heard::Ended(Some(BytesProblem::TooMany)))
    );
}

#[tokio::test]
async fn control_tracks_held_state_respects_local_priority_and_releases_on_revoke() {
    let (mut room, phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.words().contains(&ScreenWord::Control {
        state: ControlState::On,
    }));

    // Press left button + hold Command: held state is persisted.
    let press = ScreenWord::Hands {
        hands: vec![
            Hand::Modifiers {
                modifiers: ScreenModifiers::COMMAND,
            },
            Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.5, 0.5),
            },
        ],
    };
    viewer.desk.say(stream, &press);
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: vec![ScreenButton::Left],
            modifiers: ScreenModifiers::COMMAND,
            keys: Vec::new(),
        })
    );
    assert!(
        !room.host.is_person_here(room.now),
        "device cards guard against remote input for 2 seconds"
    );
    // Expanding permissions while guarded fails; revoking/stopping always succeeds.
    assert!(!room.host.grant(
        phone.identity.id(),
        Grants {
            screen: ScreenGrant::Control,
            terminal: true,
        },
        room.now
    ));
    assert!(!room.host.answer(true, "000 000", room.now));

    // Local person moves mouse -> remote input is ignored and held state is released.
    screen.state().person_moved_at = Some(room.now.steady);
    let move_hand = ScreenWord::Hands {
        hands: vec![Hand::Move {
            point: ScreenPoint::new(0.1, 0.1),
        }],
    };
    viewer.desk.say(stream, &move_hand);
    viewer.go(&mut room).await;
    assert_eq!(screen.state().saved_held, None);

    // Downgrading Control -> Look sends Control::Off immediately.
    room.host.grant(phone.identity.id(), LOOK, room.now);
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.words().contains(&ScreenWord::Control {
        state: ControlState::Off,
    }));
}

#[tokio::test]
async fn copy_sends_clipboard_only_while_control_is_granted() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().copy_result = Some("copied text".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.words().contains(&ScreenWord::Copied {
        part: "copied text".into(),
        is_last: true,
    }));
}

#[tokio::test]
async fn look_only_viewer_cannot_send_input_or_copy() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    screen.state().copy_result = Some("secret".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    let hands = ScreenWord::Hands {
        hands: vec![
            Hand::Move {
                point: ScreenPoint::new(0.5, 0.5),
            },
            Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.5, 0.5),
            },
            Hand::Key {
                code: 8,
                is_down: true,
            },
            Hand::Paste {
                part: "hi".into(),
                is_last: true,
                yields: false,
            },
            Hand::Copy {},
        ],
    };
    viewer.desk.say(stream, &hands);
    viewer.go(&mut room).await;
    room.settle().await;
    viewer.go(&mut room).await;

    assert!(screen.state().acts.is_empty());
    assert_eq!(screen.state().copy_calls, 0);
    assert!(
        !viewer
            .words()
            .iter()
            .any(|word| matches!(word, ScreenWord::Copied { .. }))
    );
}

#[tokio::test]
async fn open_screen_is_rate_limited_and_third_device_always_gets_too_many() {
    let (mut room, _p1, screen, mut v1) = setup(Some(LOOK)).await;
    let p2 = Phone::new(DeviceKind::Mac);
    let p3 = Phone::new(DeviceKind::Phone);
    let c2 = room.come_in(&p2).await;
    let c3 = room.come_in(&p3).await;
    room.host.grant(p2.identity.id(), LOOK, room.now);
    room.host.grant(p3.identity.id(), LOOK, room.now);
    room.settle().await;
    let mut v2 = Viewer {
        conn: c2,
        ..Viewer::default()
    };
    let mut v3 = Viewer {
        conn: c3,
        ..Viewer::default()
    };
    v1.open(&mut room, None).await;
    v2.open(&mut room, None).await;
    // Blocked 3rd device retrying 7 times must still get TooMany (not Refused).
    for _ in 0..7 {
        v3.open(&mut room, None).await;
        assert_eq!(
            v3.heard.pop().map(|(_, h)| h),
            Some(Heard::Ended(Some(BytesProblem::TooMany)))
        );
    }

    // Free a slot and open 5 times in <10s; the 6th is rate-limited with Refused.
    assert_eq!(screen.state().marks.len(), 2);
    for _ in 0..4 {
        v1.open(&mut room, None).await;
    }
    v1.open(&mut room, None).await;
    assert_eq!(
        v1.heard.pop().map(|(_, h)| h),
        Some(Heard::Ended(Some(BytesProblem::Refused)))
    );
}

#[tokio::test]
async fn in_flight_picture_dropped_when_marks_lock_or_permission_changes() {
    // 1. Overlay marks disappear before next picture arrives.
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    screen.state().shows_marks = false;
    screen.push_picture(Some(keyframe()));
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.pictures.is_empty());
    assert!(viewer.words().contains(&ScreenWord::Away {
        why: Some(ScreenAway::Broken),
    }));

    // 2. Screen locks before next picture arrives.
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    screen.state().locked = true;
    screen.push_picture(Some(keyframe()));
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.pictures.is_empty());
    assert!(viewer.words().contains(&ScreenWord::Away {
        why: Some(ScreenAway::Locked),
    }));

    // 3. OS permission disappears before next picture arrives.
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    screen.state().allowed = false;
    screen.push_picture(Some(keyframe()));
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.pictures.is_empty());
    assert!(viewer.words().contains(&ScreenWord::Away {
        why: Some(ScreenAway::NotAllowedThere),
    }));
}

#[tokio::test]
async fn locked_disallowed_and_unoffered_stop_capture_and_block_input() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert_eq!(viewer.pictures.len(), 1);

    // Unoffered refuses opening (rejected at Desk::hear_opener before open_screen runs).
    let (mut room2, _p2, screen2, mut viewer2) = setup(Some(CONTROL)).await;
    screen2.state().offered = false;
    viewer2.open(&mut room2, None).await;
    assert_eq!(
        viewer2.heard.pop().map(|(_, h)| h),
        Some(Heard::Ended(Some(BytesProblem::NotAllowed)))
    );

    // Locking stops capture and blocks input.
    screen.state().locked = true;
    room.host.changed(crate::engine::Change::Screen, room.now);
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(screen.state().capture_ends > 0);
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 8,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;
    assert!(screen.state().acts.is_empty());
}

#[tokio::test]
async fn disconnect_releases_held_modifier_keys_and_clears_saved_held() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Hold Command virtual key directly via Hand::Key (0x37).
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x37,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::NONE,
            keys: vec![0x37],
        })
    );

    room.host.closed(viewer.conn, room.now);
    assert_eq!(screen.state().saved_held, None);
    assert!(screen.state().acts.iter().any(|(_, act)| {
        *act == HandAct::Key {
            code: 0x37,
            is_down: false,
        }
    }));
}

#[tokio::test]
async fn copy_coalesces_concurrent_requests_and_drops_reply_after_revoke() {
    let (mut room, phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().copy_result = Some("secret".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Hold the async copy job in flight (Room's slow mode) while revoking Control.
    room.is_slow = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}, Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().copy_calls, 1);

    // Revoke Control before the in-flight copy job resolves: reply must be dropped.
    assert!(room.host.grant(phone.identity.id(), LOOK, room.now));
    room.go_on().await;
    viewer.go(&mut room).await;
    assert!(
        !viewer
            .words()
            .iter()
            .any(|word| matches!(word, ScreenWord::Copied { .. }))
    );
}

#[tokio::test]
async fn again_requests_are_rate_limited() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    for _ in 0..5 {
        viewer.desk.say(stream, &ScreenWord::Again {});
    }
    viewer.go(&mut room).await;
    assert_eq!(screen.state().again_calls, 1);

    room.wait(Duration::from_millis(600)).await;
    viewer.desk.say(stream, &ScreenWord::Again {});
    viewer.go(&mut room).await;
    assert_eq!(screen.state().again_calls, 2);
}

#[tokio::test]
async fn noop_hands_do_not_trigger_card_guard() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Move {
                    point: ScreenPoint::new(f64::NAN, 0.5),
                },
                Hand::Key {
                    code: 999,
                    is_down: true,
                },
                Hand::Text {
                    text: String::new(),
                },
            ],
        },
    );
    viewer.go(&mut room).await;
    assert!(screen.state().acts.is_empty());
    assert!(room.host.is_person_here(room.now));
}

#[tokio::test]
async fn mixed_batch_hitting_budget_still_triggers_card_guard() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Drain budget with 3 no-op control-only texts (weight 6,000 -> cost 151 each -> 147 left; 0 acts).
    for _ in 0..3 {
        viewer.desk.say(
            stream,
            &ScreenWord::Hands {
                hands: vec![Hand::Text {
                    text: "\u{0001}".repeat(1_000),
                }],
            },
        );
    }
    viewer.go(&mut room).await;
    assert!(screen.state().acts.is_empty());
    assert!(room.host.is_person_here(room.now));

    // Mixed batch: valid Move (cost 1 -> runs real act) followed by budget-exhausting Text (cost 151 > 146).
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Move {
                    point: ScreenPoint::new(0.3, 0.3),
                },
                Hand::Text {
                    text: "\u{0001}".repeat(1_000),
                },
            ],
        },
    );
    viewer.go(&mut room).await;
    assert!(
        screen
            .state()
            .acts
            .iter()
            .any(|(_, act)| matches!(act, HandAct::Move { .. })),
        "valid move in mixed batch must execute"
    );
    assert!(
        !room.host.is_person_here(room.now),
        "2 s card guard must fire even when a later hand in the batch hits the budget"
    );
}

#[tokio::test]
async fn wish_answers_reject_cross_kind_requests() {
    let (mut room, phone, _screen, viewer) = setup(None).await;
    let ask = Asked::AskGrant {
        id: "ask-look".into(),
        ask: GrantAsk::Look,
    };
    assert_eq!(room.press(viewer.conn, &ask).await, None);
    let wrong_terminal = Wish {
        device: phone.identity.id().to_owned(),
        ask: GrantAsk::Terminal,
    };
    assert!(
        !room
            .host
            .answer_wish(&wrong_terminal, Some(TERMINAL), room.now)
    );
    // Original Look wish is still pending.
    let right_look = Wish {
        device: phone.identity.id().to_owned(),
        ask: GrantAsk::Look,
    };
    assert_eq!(room.host.wish(), Some(&right_look));
    assert!(room.host.answer_wish(&right_look, Some(LOOK), room.now));

    let ask_term = Asked::AskGrant {
        id: "ask-term".into(),
        ask: GrantAsk::Terminal,
    };
    assert_eq!(room.press(viewer.conn, &ask_term).await, None);
    let wrong_control = Wish {
        device: phone.identity.id().to_owned(),
        ask: GrantAsk::Control,
    };
    assert!(
        !room
            .host
            .answer_wish(&wrong_control, Some(CONTROL), room.now)
    );
    assert_eq!(room.host.wish(), Some(&wrong_terminal));
}

#[tokio::test]
async fn confirm_guard_blocks_allow_within_two_seconds_of_remote_input() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    assert_eq!(
        crate::door::confirm_guard(true, room.host.is_person_here(room.now)),
        crate::CardResult::Ok
    );
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.2, 0.2),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        crate::door::confirm_guard(true, room.host.is_person_here(room.now)),
        crate::CardResult::Wait
    );
    assert_eq!(
        crate::door::confirm_guard(false, room.host.is_person_here(room.now)),
        crate::CardResult::Ok
    );
    room.wait(Duration::from_secs(2)).await;
    assert_eq!(
        crate::door::confirm_guard(true, room.host.is_person_here(room.now)),
        crate::CardResult::Ok
    );
}

#[tokio::test]
async fn use_screen_rejects_input_immediately_without_change_screen() {
    for case in ["locked", "disallowed", "marks_off"] {
        let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
        screen.push_picture(Some(keyframe()));
        let stream = viewer.open(&mut room, None).await;
        room.settle().await;
        viewer.go(&mut room).await;
        let ends_before = screen.state().capture_ends;

        match case {
            "locked" => screen.state().locked = true,
            "disallowed" => screen.state().allowed = false,
            "marks_off" => screen.state().shows_marks = false,
            _ => unreachable!(),
        }
        // Send input directly WITHOUT sending Change::Screen first.
        viewer.desk.say(
            stream,
            &ScreenWord::Hands {
                hands: vec![Hand::Key {
                    code: 8,
                    is_down: true,
                }],
            },
        );
        viewer.go(&mut room).await;
        assert!(screen.state().acts.is_empty(), "{case}: no input allowed");
        assert!(
            screen.state().capture_ends > ends_before,
            "{case}: capture must end immediately"
        );
        let expected_away = match case {
            "locked" => ScreenAway::Locked,
            "disallowed" => ScreenAway::NotAllowedThere,
            "marks_off" => ScreenAway::Broken,
            _ => unreachable!(),
        };
        assert!(
            viewer.words().contains(&ScreenWord::Away {
                why: Some(expected_away),
            }),
            "{case}: expected Away({expected_away:?})"
        );
    }
}

#[tokio::test]
async fn drop_capture_discards_queued_picture_bytes() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(LOOK)).await;
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    // Push a huge keyframe AFTER viewer.open (which calls viewer.go and drains acks),
    // so chunks queue behind the stream window on the host before the viewer reads them.
    let big = Picture {
        is_whole: true,
        size: ScreenSize::new(1_000, 500),
        units: vec![vec![0x67, 1], vec![0x68, 2], vec![0x65; 1_200_000]],
    };
    screen.push_picture(Some(big));
    room.settle().await;
    // Confirm there are queued byte chunks on the host stream before locking.
    let waiting_before = room.host.screen_bytes_waiting((viewer.conn, stream));
    assert!(waiting_before > 0, "expected queued picture chunks");

    screen.state().locked = true;
    room.host.changed(crate::engine::Change::Screen, room.now);
    let waiting_after = room.host.screen_bytes_waiting((viewer.conn, stream));
    assert_eq!(waiting_after, 0, "drop_capture must clear queued bytes");
}

#[tokio::test]
async fn copy_discarded_across_revoke_regrant_and_share_replacement() {
    // 1. Revoke Control then regrant Control before the in-flight copy resolves.
    let (mut room, phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().copy_result = Some("stale-secret".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    room.is_slow = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().copy_calls, 1);

    assert!(room.host.grant(phone.identity.id(), LOOK, room.now));
    room.wait(Duration::from_secs(3)).await;
    assert!(room.host.grant(phone.identity.id(), CONTROL, room.now));
    room.go_on().await;
    viewer.go(&mut room).await;
    assert!(
        !viewer
            .words()
            .iter()
            .any(|word| matches!(word, ScreenWord::Copied { .. })),
        "copy started before revoke+regrant must be discarded"
    );

    // 2. Replace share before an in-flight copy resolves.
    room.is_slow = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    let _new_stream = viewer.open(&mut room, None).await;
    room.go_on().await;
    viewer.go(&mut room).await;
    assert!(
        !viewer
            .words()
            .iter()
            .any(|word| matches!(word, ScreenWord::Copied { .. })),
        "copy started on replaced share must be discarded"
    );
}

#[tokio::test]
async fn coalesced_duplicate_copy_does_not_trigger_card_guard() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().copy_result = Some("ok".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    room.is_slow = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().copy_calls, 1);
    assert!(!room.host.is_person_here(room.now));

    // Wait past the 2 s guard; a coalesced duplicate Copy must not re-arm the guard.
    room.wait(Duration::from_secs(3)).await;
    assert!(room.host.is_person_here(room.now));
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().copy_calls, 1);
    assert!(room.host.is_person_here(room.now));
    room.go_on().await;
}

#[tokio::test]
async fn copy_burst_does_not_overflow_waiting_words() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().copy_result = Some("a".repeat(120_000));
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Fill the stream window with words queued behind it, then attempt another Copy.
    room.host.queue_screen_copy_words((viewer.conn, stream), 20);
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().copy_calls, 0);
    assert!(room.host.screen_is_open((viewer.conn, stream)));
}

#[tokio::test]
async fn disconnect_releases_buttons_modifiers_and_keys() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Modifiers {
                    modifiers: ScreenModifiers::SHIFT,
                },
                Hand::Button {
                    button: ScreenButton::Right,
                    is_down: true,
                    count: 1,
                    at: ScreenPoint::new(0.4, 0.4),
                },
                Hand::Key {
                    code: 0x37,
                    is_down: true,
                },
            ],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: vec![ScreenButton::Right],
            modifiers: ScreenModifiers::SHIFT,
            keys: vec![0x37],
        })
    );

    room.host.closed(viewer.conn, room.now);
    assert_eq!(screen.state().saved_held, None);
    let acts = &screen.state().acts;
    assert!(acts.iter().any(|(_, act)| matches!(
        act,
        HandAct::Button {
            button: ScreenButton::Right,
            is_down: false,
            ..
        }
    )));
    assert!(
        acts.iter()
            .any(|(_, act)| *act == HandAct::Modifiers(ScreenModifiers::NONE))
    );
    assert!(acts.iter().any(|(_, act)| {
        *act == HandAct::Key {
            code: 0x37,
            is_down: false,
        }
    }));
}

#[tokio::test]
async fn door_wish_routing_rejects_cross_kind_requests() {
    let (mut room, phone, _screen, viewer) = setup(None).await;
    let id = phone.identity.id().to_owned();

    let ask_look = Asked::AskGrant {
        id: "ask-look".into(),
        ask: GrantAsk::Look,
    };
    assert_eq!(room.press(viewer.conn, &ask_look).await, None);
    assert_eq!(
        crate::door::answer_wish_for_host(&mut room.host, id.clone(), Some(true), room.now),
        crate::CardResult::Gone
    );
    assert_eq!(
        crate::door::answer_screen_wish_for_host(
            &mut room.host,
            id.clone(),
            Some(ScreenGrant::Look),
            room.now
        ),
        crate::CardResult::Ok
    );

    let ask_term = Asked::AskGrant {
        id: "ask-term".into(),
        ask: GrantAsk::Terminal,
    };
    assert_eq!(room.press(viewer.conn, &ask_term).await, None);
    assert_eq!(
        crate::door::answer_screen_wish_for_host(
            &mut room.host,
            id.clone(),
            Some(ScreenGrant::Control),
            room.now
        ),
        crate::CardResult::Gone
    );
    assert_eq!(
        crate::door::answer_wish_for_host(&mut room.host, id, Some(true), room.now),
        crate::CardResult::Ok
    );
}

#[tokio::test]
async fn same_batch_down_and_up_journals_conservatively_before_posting_and_clears_after() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Button {
                    button: ScreenButton::Left,
                    is_down: true,
                    count: 1,
                    at: ScreenPoint::new(0.25, 0.5),
                },
                Hand::Button {
                    button: ScreenButton::Left,
                    is_down: false,
                    count: 1,
                    at: ScreenPoint::new(0.25, 0.5),
                },
            ],
        },
    );
    viewer.go(&mut room).await;

    let log = screen.state().journal_log.clone();
    assert_eq!(log.len(), 4, "unexpected journal/act log: {log:?}");
    let expected_held = HandsHeld {
        buttons: vec![ScreenButton::Left],
        modifiers: ScreenModifiers::NONE,
        keys: Vec::new(),
    };
    assert_eq!(log[0], JournalEvent::Save(Some(expected_held), true));
    assert!(matches!(
        log[1],
        JournalEvent::Act(HandAct::Button {
            button: ScreenButton::Left,
            is_down: true,
            ..
        })
    ));
    assert!(matches!(
        log[2],
        JournalEvent::Act(HandAct::Button {
            button: ScreenButton::Left,
            is_down: false,
            ..
        })
    ));
    assert_eq!(log[3], JournalEvent::Save(None, true));
    assert_eq!(screen.state().saved_held, None);
}

#[tokio::test]
async fn journal_write_failure_fails_closed_before_posting_down_events() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    screen.state().fail_save_held = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x37,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;

    assert!(
        screen.state().acts.is_empty(),
        "must fail closed and post no down event when journal save fails"
    );
    assert_eq!(screen.state().saved_held, None);
    assert!(room.host.is_person_here(room.now));

    // Once persistence recovers, the same key down succeeds with journal before act.
    screen.state().fail_save_held = false;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x37,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;

    let log = screen.state().journal_log.clone();
    assert_eq!(
        log,
        vec![
            JournalEvent::Save(
                Some(HandsHeld {
                    buttons: Vec::new(),
                    modifiers: ScreenModifiers::NONE,
                    keys: vec![0x37],
                }),
                true
            ),
            JournalEvent::Act(HandAct::Key {
                code: 0x37,
                is_down: true,
            }),
        ]
    );
}

#[tokio::test]
async fn journal_write_failure_preserves_previously_held_state_and_skips_new_down() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.1, 0.2),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().acts.len(), 1);

    // Inject journal failure for a new Right button down.
    screen.state().fail_save_held = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Button {
                button: ScreenButton::Right,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.2, 0.3),
            }],
        },
    );
    viewer.go(&mut room).await;

    assert_eq!(
        screen.state().acts.len(),
        1,
        "new Right down must not post after journal failure"
    );
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: vec![ScreenButton::Left],
            modifiers: ScreenModifiers::NONE,
            keys: Vec::new(),
        })
    );

    // Recover and disconnect: only Left was held, so only Left is released before clearing.
    screen.state().fail_save_held = false;
    screen.state().journal_log.clear();
    room.host.closed(viewer.conn, room.now);
    let log = screen.state().journal_log.clone();
    assert_eq!(log.len(), 2, "unexpected disconnect log: {log:?}");
    assert!(matches!(
        log[0],
        JournalEvent::Act(HandAct::Button {
            button: ScreenButton::Left,
            is_down: false,
            ..
        })
    ));
    assert_eq!(log[1], JournalEvent::Save(None, true));
}

#[tokio::test]
async fn clear_failure_after_release_keeps_journal_dirty_and_retries() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x38,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;

    screen.state().fail_clear_held = true;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x38,
                is_down: false,
            }],
        },
    );
    viewer.go(&mut room).await;

    // Release event was posted before the failed clear; journal stays populated on disk.
    assert_eq!(
        screen.state().journal_log,
        vec![
            JournalEvent::Act(HandAct::Key {
                code: 0x38,
                is_down: false,
            }),
            JournalEvent::Save(None, false),
        ]
    );
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::NONE,
            keys: vec![0x38],
        })
    );

    // Once clearing works again, the next input retries clearing the stale journal.
    screen.state().fail_clear_held = false;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.5, 0.5),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().saved_held, None);
    assert_eq!(
        screen.state().journal_log.last(),
        Some(&JournalEvent::Save(None, true))
    );
}

#[tokio::test]
async fn control_revoke_posts_releases_before_clearing_journal() {
    let (mut room, phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Modifiers {
                    modifiers: ScreenModifiers::COMMAND,
                },
                Hand::Button {
                    button: ScreenButton::Left,
                    is_down: true,
                    count: 1,
                    at: ScreenPoint::new(0.3, 0.3),
                },
            ],
        },
    );
    viewer.go(&mut room).await;
    screen.state().journal_log.clear();

    assert!(room.host.grant(phone.identity.id(), LOOK, room.now));
    room.settle().await;
    let log = screen.state().journal_log.clone();
    assert_eq!(log.len(), 3, "unexpected revoke log: {log:?}");
    assert!(matches!(
        log[0],
        JournalEvent::Act(HandAct::Button {
            button: ScreenButton::Left,
            is_down: false,
            ..
        })
    ));
    assert_eq!(
        log[1],
        JournalEvent::Act(HandAct::Modifiers(ScreenModifiers::NONE))
    );
    assert_eq!(log[2], JournalEvent::Save(None, true));
}

#[tokio::test]
async fn skipped_release_retains_journal_across_batches_and_retries_later() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Hold Left button + Shift modifier.
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Modifiers {
                    modifiers: ScreenModifiers::SHIFT,
                },
                Hand::Button {
                    button: ScreenButton::Left,
                    is_down: true,
                    count: 1,
                    at: ScreenPoint::new(0.2, 0.2),
                },
            ],
        },
    );
    viewer.go(&mut room).await;

    let expected_held = HandsHeld {
        buttons: vec![ScreenButton::Left],
        modifiers: ScreenModifiers::SHIFT,
        keys: Vec::new(),
    };
    assert_eq!(screen.state().saved_held, Some(expected_held.clone()));

    // Simulate OS skipping releases (e.g. local-priority window or failed CGEventPost).
    screen.state().fail_releases = true;
    screen.state().person_moved_at = Some(room.now.steady);
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.5, 0.5),
            }],
        },
    );
    viewer.go(&mut room).await;

    // Even though rule.let_go() ran, journal MUST still hold Left + Shift!
    assert_eq!(screen.state().saved_held, Some(expected_held.clone()));

    // Wait past local priority, keep fail_releases on, send another Move:
    // pending releases still fail and stay preserved in the journal.
    room.wait(Duration::from_secs(2)).await;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.6, 0.6),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().saved_held, Some(expected_held));

    // Once releases can post again, the next batch retries them and clears the journal AFTER.
    screen.state().fail_releases = false;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.7, 0.7),
            }],
        },
    );
    viewer.go(&mut room).await;

    let log = screen.state().journal_log.clone();
    let up_idx = log
        .iter()
        .position(|ev| {
            matches!(
                ev,
                JournalEvent::Act(HandAct::Button {
                    button: ScreenButton::Left,
                    is_down: false,
                    ..
                })
            )
        })
        .expect("ButtonUp(Left) must be retried");
    let mods_idx = log
        .iter()
        .position(|ev| {
            *ev == JournalEvent::Act(HandAct::Key {
                code: 0x38,
                is_down: false,
            })
        })
        .expect("Shift release-only key-up (0x38) must be retried");
    let clear_idx = log
        .iter()
        .position(|ev| *ev == JournalEvent::Save(None, true))
        .expect("journal clear must follow retried releases");
    let move_idx = log
        .iter()
        .position(|ev| matches!(ev, JournalEvent::Act(HandAct::Move { .. })))
        .expect("trailing Move must still run");
    assert!(up_idx < clear_idx && mods_idx < clear_idx);
    assert!(clear_idx < move_idx);
    assert!(
        !log.iter()
            .any(|ev| matches!(ev, JournalEvent::Act(HandAct::Modifiers(_))))
    );
    assert_eq!(screen.state().saved_held, None);
}

#[tokio::test]
async fn generated_keys_are_journaled_before_text_letter_paste_and_copy() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().report_generated_keys = true;
    screen.state().copy_result = Some("copied".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // 1. Text with newline + tab + unicode pre-saves [0x00, 0x24, 0x30] BEFORE posting and clears after.
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Text {
                text: "a\nb\tc".into(),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().journal_log,
        vec![
            JournalEvent::Save(
                Some(HandsHeld {
                    buttons: Vec::new(),
                    modifiers: ScreenModifiers::NONE,
                    keys: vec![0x00, 0x24, 0x30],
                }),
                true
            ),
            JournalEvent::Act(HandAct::Text("a\nb\tc".into())),
            JournalEvent::Save(None, true),
        ]
    );

    // 2. Pre-save failure blocks Letter and Paste from posting at all.
    screen.state().fail_save_held = true;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Letter { letter: "a".into() },
                Hand::Paste {
                    part: "hi".into(),
                    is_last: true,
                    yields: false,
                },
            ],
        },
    );
    viewer.go(&mut room).await;
    assert!(
        !screen
            .state()
            .journal_log
            .iter()
            .any(|ev| matches!(ev, JournalEvent::Act(_)))
    );

    // 3. Failed Text post retains its generated keys in pending_releases.
    screen.state().fail_save_held = false;
    screen.state().fail_text_act = true;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Text {
                text: "line1\nline2".into(),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::NONE,
            keys: vec![0x00, 0x24],
        })
    );

    // Recover and send Move -> retries releasing 0x24 and clears journal.
    screen.state().fail_text_act = false;
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.4, 0.4),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().saved_held, None);

    // 4. Async Copy keeps its generated key [0x08] in the journal while in flight.
    room.is_slow = true;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::NONE,
            keys: vec![0x08],
        })
    );
    room.go_on().await;
    viewer.go(&mut room).await;
    assert_eq!(screen.state().saved_held, None);
}

#[tokio::test]
async fn over_budget_batch_orders_journal_before_prefix_and_fails_closed_on_save_error() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Hold Left button (consumes 1 of 600 budget).
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.1, 0.1),
            }],
        },
    );
    viewer.go(&mut room).await;

    // Drain remaining budget down to 1.0 using Move batches (598 moves).
    for _ in 0..9 {
        let moves: Vec<Hand> = (0..64)
            .map(|_| Hand::Move {
                point: ScreenPoint::new(0.2, 0.2),
            })
            .collect();
        viewer.desk.say(stream, &ScreenWord::Hands { hands: moves });
        viewer.go(&mut room).await;
    }
    let tail: Vec<Hand> = (0..22)
        .map(|_| Hand::Move {
            point: ScreenPoint::new(0.2, 0.2),
        })
        .collect();
    viewer.desk.say(stream, &ScreenWord::Hands { hands: tail });
    viewer.go(&mut room).await;

    // Budget is 1.0: ButtonDown(Right) is accepted, trailing Move overflows budget.
    // With save failing, Right down MUST NOT be posted; only prior Left is released.
    screen.state().fail_save_held = true;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![
                Hand::Button {
                    button: ScreenButton::Right,
                    is_down: true,
                    count: 1,
                    at: ScreenPoint::new(0.3, 0.3),
                },
                Hand::Move {
                    point: ScreenPoint::new(0.4, 0.4),
                },
            ],
        },
    );
    viewer.go(&mut room).await;
    assert!(
        !screen.state().journal_log.iter().any(|ev| matches!(
            ev,
            JournalEvent::Act(HandAct::Button {
                button: ScreenButton::Right,
                ..
            })
        )),
        "new Right down must not post when pre-save fails on over-budget batch"
    );
    assert!(screen.state().journal_log.iter().any(|ev| matches!(
        ev,
        JournalEvent::Act(HandAct::Button {
            button: ScreenButton::Left,
            is_down: false,
            ..
        })
    )));
}

#[tokio::test]
async fn failed_leftover_recovery_retries_on_next_control_check() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().may_control = false;
    screen.state().fail_leftovers = true;
    screen.push_picture(Some(keyframe()));
    viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Grant Accessibility while leftover recovery fails -> must remain eligible to retry.
    screen.state().may_control = true;
    screen.state().leftover_calls = 0;
    room.host.changed(crate::engine::Change::Screen, room.now);
    room.settle().await;
    assert_eq!(screen.state().leftover_calls, 1);

    // Recover leftover posting -> next check retries and succeeds.
    screen.state().fail_leftovers = false;
    room.host.changed(crate::engine::Change::Screen, room.now);
    room.settle().await;
    assert_eq!(screen.state().leftover_calls, 2);

    // Once recovered, further checks do not re-run leftover recovery.
    room.host.changed(crate::engine::Change::Screen, room.now);
    room.settle().await;
    assert_eq!(screen.state().leftover_calls, 2);
}

#[tokio::test]
async fn recovery_failure_blocks_downs_and_success_invalidates_cached_snapshot() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    let leftover = HandsHeld {
        buttons: vec![ScreenButton::Left],
        modifiers: ScreenModifiers::COMMAND,
        keys: vec![0x08],
    };
    screen.state().saved_held = Some(leftover.clone());
    screen.state().may_control = false;
    screen.state().fail_leftovers = true;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;
    assert!(viewer.words().contains(&ScreenWord::Control {
        state: ControlState::NotAllowedThere,
    }));

    // Accessibility granted while leftover recovery fails: must stay NotAllowedThere,
    // keep the prior journal intact on disk, and block new down events.
    screen.state().may_control = true;
    screen.state().leftover_calls = 0;
    screen.state().save_calls = 0;
    screen.state().acts.clear();
    room.host.changed(crate::engine::Change::Screen, room.now);
    room.settle().await;
    viewer.go(&mut room).await;
    assert_eq!(screen.state().leftover_calls, 1);
    assert!(!viewer.words().contains(&ScreenWord::Control {
        state: ControlState::On,
    }));

    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x09,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;
    assert!(
        screen.state().acts.is_empty(),
        "new down must stay blocked while recovery is pending"
    );
    assert_eq!(
        screen.state().save_calls,
        0,
        "persist_held must not overwrite prior-run leftovers while recovery is pending"
    );
    assert_eq!(screen.state().saved_held, Some(leftover));

    // Once recovery succeeds, it clears the journal and invalidates the host cache
    // so the very next down triggers a fresh pre-save.
    screen.state().fail_leftovers = false;
    room.host.changed(crate::engine::Change::Screen, room.now);
    room.settle().await;
    viewer.go(&mut room).await;
    assert_eq!(screen.state().saved_held, None);
    assert!(viewer.words().contains(&ScreenWord::Control {
        state: ControlState::On,
    }));

    screen.state().save_calls = 0;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Key {
                code: 0x09,
                is_down: true,
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().save_calls, 1);
    assert_eq!(
        screen.state().journal_log[0],
        JournalEvent::Save(
            Some(HandsHeld {
                buttons: Vec::new(),
                modifiers: ScreenModifiers::NONE,
                keys: vec![0x09],
            }),
            true
        )
    );
}

#[tokio::test]
async fn modifier_retry_uses_release_only_keys_and_retains_partial_failures() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Hold Shift + Command, then force release failure on local priority.
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Modifiers {
                modifiers: ScreenModifiers::SHIFT.union(ScreenModifiers::COMMAND),
            }],
        },
    );
    viewer.go(&mut room).await;

    screen.state().fail_releases = true;
    screen.state().person_moved_at = Some(room.now.steady);
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.2, 0.2),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::SHIFT.union(ScreenModifiers::COMMAND),
            keys: Vec::new(),
        })
    );

    // Partial retry: Shift (0x38) release succeeds, Command (0x37) release still fails.
    room.wait(Duration::from_secs(2)).await;
    screen.state().fail_releases = false;
    screen.state().fail_release_keys = vec![0x37];
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.3, 0.3),
            }],
        },
    );
    viewer.go(&mut room).await;

    let log = screen.state().journal_log.clone();
    assert!(
        !log.iter()
            .any(|ev| matches!(ev, JournalEvent::Act(HandAct::Modifiers(_)))),
        "modifier retries must use release-only key-ups, never HandAct::Modifiers"
    );
    assert!(log.contains(&JournalEvent::Act(HandAct::Key {
        code: 0x38,
        is_down: false,
    })));
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::COMMAND,
            keys: Vec::new(),
        })
    );

    // Unblock Command (0x37) and send Move: Command releases and journal clears.
    screen.state().fail_release_keys.clear();
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Move {
                point: ScreenPoint::new(0.4, 0.4),
            }],
        },
    );
    viewer.go(&mut room).await;
    assert!(
        screen
            .state()
            .journal_log
            .contains(&JournalEvent::Act(HandAct::Key {
                code: 0x37,
                is_down: false,
            }))
    );
    assert_eq!(screen.state().saved_held, None);
}

#[tokio::test]
async fn prepare_act_journals_unicode_zero_and_reuses_resolved_key_verbatim() {
    let (mut room, _phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().report_generated_keys = true;
    screen.state().resolved_key_override = Some((0x2E, true));
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Letter uses the single resolved key plan for both journal and act_prepared.
    screen.state().journal_log.clear();
    screen.state().prepared_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Letter {
                letter: "é".into()
            }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().journal_log,
        vec![
            JournalEvent::Save(
                Some(HandsHeld {
                    buttons: Vec::new(),
                    modifiers: ScreenModifiers::NONE,
                    keys: vec![0x2E],
                }),
                true
            ),
            JournalEvent::Act(HandAct::Letter("é".into())),
            JournalEvent::Save(None, true),
        ]
    );
    assert_eq!(screen.state().prepared_log.len(), 1);
    assert_eq!(
        screen.state().prepared_log[0].resolved_key,
        Some((0x2E, true))
    );

    // Plain unicode text journals virtual key 0 before posting.
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Text { text: "hi".into() }],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(
        screen.state().journal_log,
        vec![
            JournalEvent::Save(
                Some(HandsHeld {
                    buttons: Vec::new(),
                    modifiers: ScreenModifiers::NONE,
                    keys: vec![0x00],
                }),
                true
            ),
            JournalEvent::Act(HandAct::Text("hi".into())),
            JournalEvent::Save(None, true),
        ]
    );
}

#[tokio::test]
async fn cancelled_in_flight_copy_never_injects_or_posts_spurious_key_up() {
    let (mut room, phone, screen, mut viewer) = setup(Some(CONTROL)).await;
    screen.state().report_generated_keys = true;
    screen.state().copy_async_gate = true;
    screen.state().copy_result = Some("secret".into());
    screen.push_picture(Some(keyframe()));
    let stream = viewer.open(&mut room, None).await;
    room.settle().await;
    viewer.go(&mut room).await;

    // Hold the async Copy future before its first poll while revoking Control.
    room.is_slow = true;
    screen.state().journal_log.clear();
    viewer.desk.say(
        stream,
        &ScreenWord::Hands {
            hands: vec![Hand::Copy {}],
        },
    );
    viewer.go(&mut room).await;
    assert_eq!(screen.state().copy_calls, 1);
    assert_eq!(screen.state().copy_inject_count, 0);
    assert_eq!(
        screen.state().saved_held,
        Some(HandsHeld {
            buttons: Vec::new(),
            modifiers: ScreenModifiers::NONE,
            keys: vec![0x08],
        })
    );

    // Revoke Control before the future is polled: CopyGate cancels injection
    // and avoids posting an unnecessary key-up for the unposted Copy.
    assert!(room.host.grant(phone.identity.id(), LOOK, room.now));
    room.go_on().await;
    viewer.go(&mut room).await;

    assert_eq!(screen.state().copy_inject_count, 0);
    assert!(
        !screen.state().journal_log.iter().any(|ev| {
            *ev == JournalEvent::Act(HandAct::Key {
                code: 0x08,
                is_down: false,
            })
        }),
        "unposted cancelled Copy must not post a spurious key-up"
    );
    assert_eq!(screen.state().saved_held, None);
    assert!(
        !viewer
            .words()
            .iter()
            .any(|word| matches!(word, ScreenWord::Copied { .. }))
    );
}
