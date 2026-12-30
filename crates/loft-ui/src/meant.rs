// Changed for Aere Agents: new here.
//! ⌫ and Return in a list that the arrow keys go through: whether a press was meant for the row that has the mark now.

use gpui_kit::KeyDownEvent;
use std::time::Duration;
use web_time::Instant;

/// A row that came under the mark by itself takes so long to be seen.
const SEEN: Duration = Duration::from_millis(700);
/// The longest that a held key is silent: before it begins to repeat.
const HELD: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Meant {
    /// ⌫ went down then, or came again, and hasn't come up.
    down: Option<Instant>,
    /// The mark went to another row by itself.
    slipped: Option<Instant>,
}

impl Meant {
    /// For keys that change something: not for a row that stands there since a moment.
    pub(crate) fn has_seen(&self, now: Instant) -> bool {
        !(self.slipped).is_some_and(|then| now.duration_since(then) < SEEN)
    }

    /// Whether ⌫ was pressed, not held down since the last time. (`is_held` is never set on X11.)
    pub(crate) fn is_pressed(&mut self, event: &KeyDownEvent, now: Instant) -> bool {
        let before = self.down.replace(now);
        !event.is_held && !before.is_some_and(|then| now.duration_since(then) < HELD)
    }

    /// A key came up.
    pub(crate) fn is_up(&mut self) {
        self.down = None;
    }

    pub(crate) fn slips(&mut self, now: Instant) {
        self.slipped = Some(now);
    }

    /// The person moved it.
    pub(crate) fn is_moved(&mut self) {
        self.slipped = None;
    }
}
