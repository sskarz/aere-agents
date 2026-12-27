// Changed for Aere Agents: new here.
//! A request's card takes no press and no key right after it came under the pointer: they were meant for what was there before it.
//! It can come there by being new, by coming back with its chat, or by taking the place of another request's.

use crate::store::AppStore;
use gpui_kit::{
    App, Bounds, DispatchPhase, Entity, HitboxBehavior, IntoElement, MouseDownEvent, Pixels,
    Styled as _, canvas,
};
use loft_protocol::RequestId;
use std::time::Duration;
use web_time::Instant;

/// So long a card takes nothing.
const ALL: Duration = Duration::from_millis(700);
/// So long it doesn't take the second press of a double-click.
const DOUBLE: Duration = Duration::from_secs(3);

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
}

impl JustCame {
    /// A frame begins: its cards say so again.
    pub(crate) fn next_frame(&mut self) {
        self.last = std::mem::take(&mut self.now);
    }

    /// A request was answered: the others may move up.
    pub(crate) fn start_over(&mut self) {
        (self.last, self.now) = Default::default();
    }

    fn drawn(&mut self, id: &RequestId, at: Bounds<Pixels>, now: Instant) {
        let stood = |card: &&Card| card.id == *id;
        let others = |card: &Card| card.id != *id && card.at.intersects(&at);
        let since = (self.last.iter().find(stood))
            .filter(|_| !self.last.iter().any(others))
            .map_or(now, |card| card.since);
        let id = id.clone();
        self.now.push(Card { id, at, since });
    }

    /// Whether a key, or the `clicks`th press in a row, comes too soon for this one.
    pub(crate) fn is_too_soon(&self, id: &RequestId, clicks: usize, now: Instant) -> bool {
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
    let cards = store.read(cx).requests_just_came.clone();
    let (drawn, id) = (cards.clone(), id.clone());
    let pressed = id.clone();
    canvas(
        move |bounds, window, cx| {
            let at = bounds.intersect(&window.content_mask().bounds);
            if !at.is_empty() {
                let now = cx.background_executor().now();
                drawn.borrow_mut().drawn(&id, at, now);
            }
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        },
        move |_, card, window, _| {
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
