// Changed for Aere Agents: new here.
//! A request's card takes no press and no key right after it came under the pointer: they were meant for what was there before it.
//! It can come there by being new, by coming back with its chat, by taking the place of another request's, or by being pushed there. Where a
//! person scrolls it to is no surprise to them.

use crate::store::AppStore;
use gpui_kit::{
    App, Bounds, ClickEvent, DispatchPhase, Entity, HitboxBehavior, IntoElement, MouseDownEvent,
    Pixels, Point, ScrollEvent, Styled as _, canvas,
};
use loft_protocol::RequestId;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

/// So long a card takes nothing.
pub(crate) const ALL: Duration = Duration::from_millis(700);
/// So long it doesn't take the second press of a double-click.
const DOUBLE: Duration = Duration::from_secs(3);
/// So long nothing is taken by a card that somebody has read and that only went
/// up or down: in a chat that is being written it does so all the time.
const MOVED: Duration = Duration::from_millis(300);
/// So long it takes to read a question.
const READ: Duration = Duration::from_secs(2);
/// So long after a key somebody may still be typing.
const TYPING: Duration = Duration::from_secs(1);
/// So long after a turn of the wheel what moves may be moved by it.
const SCROLLING: Duration = Duration::from_millis(300);

/// So many of them are remembered.
const MOST: usize = 100;

struct Card {
    id: RequestId,
    /// What of it is on the screen, and since when it is there.
    at: Bounds<Pixels>,
    since: Instant,
    /// Since when it can be read, wherever it was meanwhile.
    seen: Instant,
}

impl Card {
    fn is_read(&self, now: Instant) -> bool {
        now.duration_since(self.seen) >= READ
    }
}

/// The requests' cards on the screen, in the last frame and in this one.
#[derive(Default)]
pub struct JustCame {
    last: Vec<Card>,
    now: Vec<Card>,
    /// Those that stood long enough to be read, wherever they went since. The last ones.
    read: VecDeque<RequestId>,
    /// The last key, wherever it went, and the last turn of the wheel.
    typed: Option<Instant>,
    scrolled: Option<Instant>,
    /// When the keys went from a form to the message box by themselves, and whether an Enter was held back since.
    moved: Option<Instant>,
    has_seen_enter: bool,
}

fn within(then: Option<Instant>, time: Duration, now: Instant) -> bool {
    then.is_some_and(|then| now.duration_since(then) < time)
}

impl JustCame {
    /// A frame begins: its cards say so again.
    pub(crate) fn next_frame(&mut self, now: Instant) {
        self.keep_read(now);
        self.last = std::mem::take(&mut self.now);
    }

    /// A request was answered: the others may move up.
    pub(crate) fn start_over(&mut self, now: Instant) {
        self.keep_read(now);
        self.last.clear();
        self.now.clear();
    }

    /// What stood here until now may have been read.
    fn keep_read(&mut self, now: Instant) {
        for card in self.now.iter().filter(|card| card.is_read(now)) {
            if !self.read.contains(&card.id) {
                self.read.truncate(MOST - 1);
                self.read.push_front(card.id.clone());
            }
        }
    }

    /// A key was pressed in the window.
    pub(crate) fn typed(&mut self, now: Instant) {
        // After a pause the person knows where they type.
        if !within(self.moved, TYPING, now) && !self.is_typing(now) {
            (self.moved, self.has_seen_enter) = (None, false);
        }
        self.typed = Some(now);
    }

    /// The keys go somewhere else now than where the person began to type.
    pub(crate) fn keys_moved(&mut self, now: Instant) {
        self.moved = Some(now);
    }

    /// Whether this Enter was meant for what had the keys before. The next one isn't, if there was time to see it.
    pub(crate) fn is_enter_of_before(&mut self, now: Instant) -> bool {
        let Some(moved) = self.moved else {
            return false;
        };
        let has_paused = !within(Some(moved), TYPING, now) && !self.is_typing(now);
        if has_paused || (self.has_seen_enter && !within(Some(moved), ALL, now)) {
            (self.moved, self.has_seen_enter) = (None, false);
            return false;
        }
        (self.moved, self.has_seen_enter) = (Some(now), true);
        true
    }

    /// Somebody may be typing: what comes now doesn't take the keys from them.
    pub(crate) fn is_typing(&self, now: Instant) -> bool {
        within(self.typed, TYPING, now)
    }

    fn drawn(&mut self, id: &RequestId, at: Bounds<Pixels>, pointer: Point<Pixels>, now: Instant) {
        let scrolled = within(self.scrolled, SCROLLING, now);
        let stood = |card: &&Card| {
            // Its answers go along with its edges, and stand under each other: another one may be under the pointer now. (It grows upwards.)
            let edges = |at: &Bounds<Pixels>| (at.left(), at.right(), at.bottom());
            let moved = edges(&card.at) != edges(&at);
            let pushed = at.contains(&pointer) && (moved || !card.at.contains(&pointer));
            card.id == *id && (scrolled || !pushed)
        };
        let others = |card: &Card| card.id != *id && card.at.intersects(&at);
        let read_and_moved = |card: &&Card| {
            // (With another height its answers may stand elsewhere in it.)
            let edges = |at: &Bounds<Pixels>| (at.left(), at.right(), at.size.height);
            card.id == *id
                && card.is_read(now)
                && edges(&card.at) == edges(&at)
                && card.at.contains(&pointer)
        };
        let mut last = self.last.iter().filter(|_| !self.last.iter().any(others));
        let since = match last.clone().find(stood) {
            Some(card) => card.since,
            None => last.find(read_and_moved).map_or(now, |card| {
                // (It doesn't get older by moving.)
                let short = now.checked_sub(ALL - MOVED).unwrap_or(now);
                card.since.max(short)
            }),
        };
        let seen = self.last.iter().filter(|card| card.id == *id);
        let seen = seen.map(|card| card.seen).min().unwrap_or(now);
        let id = id.clone();
        self.now.push(Card {
            id,
            at,
            since,
            seen,
        });
    }

    /// Whether a key comes too soon for this one. Then the next ones do too, as long as they keep coming.
    pub(crate) fn ignores_key(&mut self, id: &RequestId, now: Instant) -> bool {
        let ignores = self.is_too_soon(id, 1, now);
        if ignores {
            for card in self.now.iter_mut().filter(|card| card.id == *id) {
                card.since = now;
            }
        }
        ignores
    }

    /// Whether somebody can have read this one: what they wrote before was about something else.
    pub(crate) fn was_there_to_read(&self, id: &RequestId, now: Instant) -> bool {
        let mut here = self.now.iter().filter(|card| card.id == *id);
        here.any(|card| card.is_read(now) || self.read.contains(id))
    }

    /// Whether a key, or the `clicks`th press in a row, comes too soon for this one. A request may be on the screen twice, in its chat and
    /// on its coordinator's card: then the one that came last counts.
    fn is_too_soon(&self, id: &RequestId, clicks: usize, now: Instant) -> bool {
        let cards = self.now.iter().filter(|card| card.id == *id);
        cards.map(|card| card.since).max().is_none_or(|since| {
            let age = now.duration_since(since);
            age < ALL || (clicks > 1 && age < DOUBLE)
        })
    }
}

/// A button of the card was pressed with a key, which was meant for something else. (Presses of the pointer never get to one too soon.)
pub(crate) fn ignores(
    store: &Entity<AppStore>,
    id: &RequestId,
    pressed: &ClickEvent,
    cx: &App,
) -> bool {
    let now = cx.background_executor().now();
    let cards = &store.read(cx).requests_just_came;
    matches!(pressed, ClickEvent::Keyboard(_)) && cards.borrow_mut().ignores_key(id, now)
}

/// Goes under all that a request's card shows, as large as the card.
pub(crate) fn guard(
    store: &Entity<AppStore>,
    id: &RequestId,
    cx: &App,
) -> impl IntoElement + use<> {
    guard_among(store.read(cx).requests_just_came.clone(), id)
}

/// The same, where the window has cards of its own.
pub(crate) fn guard_among(
    cards: Rc<RefCell<JustCame>>,
    id: &RequestId,
) -> impl IntoElement + use<> {
    let (drawn, id) = (cards.clone(), id.clone());
    let pressed = id.clone();
    canvas(
        move |bounds, window, cx| {
            let at = bounds.intersect(&window.content_mask().bounds);
            if !at.is_empty() {
                let now = cx.background_executor().now();
                (drawn.borrow_mut()).drawn(&id, at, window.mouse_position(), now);
            }
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        },
        move |_, card, window, _| {
            let scrolled = cards.clone();
            window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    scrolled.borrow_mut().scrolled = Some(cx.background_executor().now());
                }
            });
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                let now = cx.background_executor().now();
                if phase == DispatchPhase::Capture
                    && card.is_hovered(window)
                    && ((cards.borrow()).is_too_soon(&pressed, e.click_count, now)
                        || crate::reader::press::is_astray(e, card.bounds, window))
                {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, px, size};

    fn at(y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(y)), size(px(100.), px(50.)))
    }

    #[test]
    fn a_request_on_the_screen_twice_waits_for_the_one_that_came_last() {
        let id = RequestId("a".into());
        let (away, on_the_second) = (point(px(500.), px(500.)), point(px(50.), px(220.)));
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let mut cards = JustCame::default();
        cards.drawn(&id, at(0.), away, time(0));
        assert!(!cards.is_too_soon(&id, 1, time(5_000)));
        // The other one comes under the pointer.
        cards.next_frame(time(5_000));
        cards.drawn(&id, at(0.), on_the_second, time(5_000));
        cards.drawn(&id, at(200.), on_the_second, time(5_000));
        assert!(cards.is_too_soon(&id, 1, time(5_600)));
        // A key that comes too soon puts both off.
        assert!(cards.ignores_key(&id, time(5_600)));
        assert!(cards.is_too_soon(&id, 1, time(6_200)));
        assert!(!cards.is_too_soon(&id, 1, time(6_400)));
    }

    /// Its buttons go along with its edges: another one may be under the pointer now.
    #[test]
    fn a_request_that_gets_narrower_under_the_pointer_takes_no_press_at_first() {
        let id = RequestId("a".into());
        let pointer = point(px(50.), px(20.));
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let narrow = Bounds::new(point(px(0.), px(0.)), size(px(80.), px(50.)));
        let mut cards = JustCame::default();
        cards.drawn(&id, at(0.), pointer, time(0));
        cards.next_frame(time(5_000));
        cards.drawn(&id, at(0.), pointer, time(5_000));
        assert!(!cards.is_too_soon(&id, 1, time(5_000)));
        cards.next_frame(time(5_100));
        cards.drawn(&id, narrow, pointer, time(5_100));
        assert!(cards.is_too_soon(&id, 1, time(5_700)));
        assert!(!cards.is_too_soon(&id, 1, time(5_900)));
        // Nor does one that goes down by a row, but not for so long.
        let lower = Bounds::new(point(px(0.), px(10.)), narrow.size);
        cards.next_frame(time(10_000));
        cards.drawn(&id, narrow, pointer, time(10_000));
        cards.next_frame(time(10_100));
        cards.drawn(&id, lower, pointer, time(10_100));
        assert!(cards.is_too_soon(&id, 1, time(10_250)));
        assert!(!cards.is_too_soon(&id, 1, time(10_410)));
        // With the pointer elsewhere it was there to see.
        let away = point(px(500.), px(500.));
        cards.next_frame(time(20_000));
        cards.drawn(&id, lower, away, time(20_000));
        cards.next_frame(time(20_100));
        cards.drawn(&id, narrow, away, time(20_100));
        assert!(!cards.is_too_soon(&id, 1, time(20_100)));
    }

    /// The chat it stands in is being written: every line lifts it.
    #[test]
    fn a_request_that_goes_up_all_the_time_can_be_pressed() {
        let id = RequestId("a".into());
        let pointer = point(px(50.), px(220.));
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let mut cards = JustCame::default();
        let mut could = 0;
        for line in 0..12 {
            let now = 400 * line;
            cards.next_frame(time(now));
            cards.drawn(&id, at(215. - line as f32), pointer, time(now));
            could += usize::from(!cards.is_too_soon(&id, 1, time(now + 350)));
        }
        // Not before it can have been read.
        assert_eq!(could, 7);
    }

    #[test]
    fn a_request_that_moves_was_there_to_read() {
        let id = RequestId("a".into());
        let pointer = point(px(50.), px(220.));
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let mut cards = JustCame::default();
        cards.drawn(&id, at(0.), pointer, time(0));
        assert!(!cards.was_there_to_read(&id, time(1_900)));
        cards.next_frame(time(3_000));
        cards.drawn(&id, at(200.), pointer, time(3_000));
        assert!(cards.is_too_soon(&id, 1, time(3_100)));
        assert!(cards.was_there_to_read(&id, time(3_100)));
        // Not on the screen any more, and back: they know it.
        cards.next_frame(time(4_000));
        assert!(!cards.was_there_to_read(&id, time(4_000)));
        cards.next_frame(time(9_000));
        cards.drawn(&id, at(0.), pointer, time(9_000));
        assert!(cards.was_there_to_read(&id, time(9_000)));
    }

    #[test]
    fn a_request_that_was_only_glimpsed_wasnt_read() {
        let id = RequestId("a".into());
        let pointer = point(px(500.), px(500.));
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let mut cards = JustCame::default();
        cards.drawn(&id, at(0.), pointer, time(0));
        cards.next_frame(time(100));
        cards.next_frame(time(60_000));
        cards.drawn(&id, at(0.), pointer, time(60_000));
        assert!(!cards.was_there_to_read(&id, time(60_100)));
        assert!(cards.was_there_to_read(&id, time(62_000)));
    }

    #[test]
    fn an_enter_that_was_meant_for_what_had_the_keys_is_held_back_once() {
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        let mut keys = JustCame::default();
        keys.typed(time(0));
        assert!(!keys.is_enter_of_before(time(100)));
        keys.keys_moved(time(200));
        // They type on, however long, and send.
        for ms in (300..4_000).step_by(300) {
            keys.typed(time(ms));
        }
        assert!(keys.is_enter_of_before(time(4_100)));
        assert!(
            keys.is_enter_of_before(time(4_200)),
            "too soon to have seen it"
        );
        assert!(!keys.is_enter_of_before(time(5_000)));
        assert!(!keys.is_enter_of_before(time(5_100)));
        // After a pause it is theirs.
        keys.keys_moved(time(10_000));
        keys.typed(time(12_000));
        assert!(!keys.is_enter_of_before(time(12_100)));
        keys.keys_moved(time(20_000));
        assert!(!keys.is_enter_of_before(time(22_000)));
    }

    #[test]
    fn a_request_that_isnt_on_the_screen_takes_nothing() {
        let id = RequestId("a".into());
        assert!(JustCame::default().is_too_soon(&id, 1, Instant::now()));
    }
}
