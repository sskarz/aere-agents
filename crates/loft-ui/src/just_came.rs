// Changed for Aere Agents: new here.
//! A request's card takes no press and no key right after it came under the pointer: they were meant for what was there before it.
//! It can come there by being new, by coming back with its chat, by taking the place of another request's, or by being pushed there. Where a
//! person scrolls it to is no surprise to them.

use crate::store::AppStore;
use gpui_kit::{
    App, Bounds, DispatchPhase, Entity, HitboxBehavior, IntoElement, MouseDownEvent, Pixels, Point,
    ScrollEvent, Styled as _, canvas,
};
use loft_protocol::RequestId;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

/// So long a card takes nothing.
const ALL: Duration = Duration::from_millis(700);
/// So long it doesn't take the second press of a double-click.
const DOUBLE: Duration = Duration::from_secs(3);
/// So long after a key somebody may still be typing.
const TYPING: Duration = Duration::from_secs(1);
/// So long after a turn of the wheel what moves may be moved by it.
const SCROLLING: Duration = Duration::from_millis(300);

struct Card {
    id: RequestId,
    /// What of it is on the screen, and since when it is there.
    at: Bounds<Pixels>,
    since: Instant,
}

/// The requests' cards on the screen, in the last frame and in this one.
#[derive(Default)]
pub struct JustCame {
    last: Vec<Card>,
    now: Vec<Card>,
    /// The last key, wherever it went, and the last turn of the wheel.
    typed: Option<Instant>,
    scrolled: Option<Instant>,
}

fn within(then: Option<Instant>, time: Duration, now: Instant) -> bool {
    then.is_some_and(|then| now.duration_since(then) < time)
}

impl JustCame {
    /// A frame begins: its cards say so again.
    pub(crate) fn next_frame(&mut self) {
        self.last = std::mem::take(&mut self.now);
    }

    /// A request was answered: the others may move up.
    pub(crate) fn start_over(&mut self) {
        self.last.clear();
        self.now.clear();
    }

    /// A key was pressed in the window.
    pub(crate) fn typed(&mut self, now: Instant) {
        self.typed = Some(now);
    }

    /// Somebody may be typing: what comes now doesn't take the keys from them.
    pub(crate) fn is_typing(&self, now: Instant) -> bool {
        within(self.typed, TYPING, now)
    }

    fn drawn(&mut self, id: &RequestId, at: Bounds<Pixels>, pointer: Point<Pixels>, now: Instant) {
        let scrolled = within(self.scrolled, SCROLLING, now);
        let stood = |card: &&Card| {
            let pushed = at.contains(&pointer) && !card.at.contains(&pointer);
            card.id == *id && (scrolled || !pushed)
        };
        let others = |card: &Card| card.id != *id && card.at.intersects(&at);
        let since = (self.last.iter().find(stood))
            .filter(|_| !self.last.iter().any(others))
            .map_or(now, |card| card.since);
        let id = id.clone();
        self.now.push(Card { id, at, since });
    }

    /// Whether a key comes too soon for this one. Then the next ones do too, as long as they keep coming.
    pub(crate) fn ignores_key(&mut self, id: &RequestId, now: Instant) -> bool {
        let ignores = self.is_too_soon(id, 1, now);
        if ignores && let Some(card) = self.now.iter_mut().find(|card| card.id == *id) {
            card.since = now;
        }
        ignores
    }

    /// Whether a key, or the `clicks`th press in a row, comes too soon for this one.
    fn is_too_soon(&self, id: &RequestId, clicks: usize, now: Instant) -> bool {
        self.now
            .iter()
            .find(|card| card.id == *id)
            .is_none_or(|card| {
                let age = now.duration_since(card.since);
                age < ALL || (clicks > 1 && age < DOUBLE)
            })
    }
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
                    && (cards.borrow()).is_too_soon(&pressed, e.click_count, now)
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
