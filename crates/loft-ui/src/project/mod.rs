// Changed for Aere Agents: new here.
//! A project's page: its coordinator's chat, and beside it the project's threads. The chat is drawn like any other; what only a project has is
//! here.

pub(crate) mod allowed;
pub(crate) mod artifact;
pub(crate) mod artifacts;
pub(crate) mod cards;
pub(crate) mod changes;
mod comments;
pub(crate) mod context;
pub(crate) mod context_keys;
pub(crate) mod design;
pub(crate) mod design_chrome;
pub(crate) mod folders;
pub(crate) mod given;
pub(crate) mod handoff;
pub(crate) mod header;
pub(crate) mod icon_picker;
pub(crate) mod library;
pub(crate) mod list;
pub(crate) mod made;
pub(crate) mod market;
pub(crate) mod mode_palette;
mod naming;
pub(crate) mod new_thread;
mod note_flight;
pub(crate) mod note_menu;
pub(crate) mod notebook;
mod notes;
pub(crate) mod passing;
pub(crate) mod perm_history;
mod plan;
mod plugin_card;
pub(crate) mod plugin_pictures;
pub(crate) mod plugins;
mod present;
pub(crate) mod search;
pub(crate) mod shared;
pub(crate) mod sheet;
mod shelf;
pub(crate) mod task_panel;
pub(crate) mod tasks;
pub(crate) mod thread_panel;
pub(crate) mod thread_row;
pub(crate) mod threads;
pub(crate) mod tools;
mod video_artifact;

pub(crate) use thread_row::tip;

use crate::store::AppStore;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{App, Entity, Subscription, Window};
use loft_protocol::ErrorBody;

/// Where a note or a comment is written: a shortcut pressed there answers no request.
pub(crate) const KEY_CONTEXT: &str = "Made";

/// The engine isn't there. Whoever asked it something asks again when it is back.
pub(crate) fn went_away(store: &Entity<AppStore>, err: &ErrorBody, cx: &App) -> bool {
    store.read(cx).is_away() || crate::panel::page::lost_connection(err)
}

/// Something is asked again whenever it changed, but never twice at a time: agents may change it many times in a row.
#[derive(Default)]
pub(crate) struct Asking {
    is_out: bool,
    is_old: bool,
}

impl Asking {
    /// Whether to ask now. If not, `ends` says to.
    pub(crate) fn begins(&mut self) -> bool {
        self.is_old = self.is_out;
        !std::mem::replace(&mut self.is_out, true)
    }

    /// The answer is there. Whether to ask once more, because something changed meanwhile.
    pub(crate) fn ends(&mut self) -> bool {
        self.is_out = false;
        std::mem::take(&mut self.is_old)
    }
}

/// Closes the dialog that shows `card` once that is done, and then does `then`. One time: the card changes also while the dialog goes, and
/// closing again would close the one behind it.
fn when_done<T: 'static>(
    card: &Entity<T>,
    is_open: fn(&T) -> bool,
    then: impl Fn(&Entity<T>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Subscription {
    let is_done = std::cell::Cell::new(false);
    window.observe(card, cx, move |card, window, cx| {
        if !is_open(card.read(cx)) && !is_done.replace(true) {
            window.close_dialog(cx);
            then(&card, window, cx);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::Asking;

    #[test]
    fn many_changes_in_a_row_are_asked_for_once_more() {
        let mut asking = Asking::default();
        assert!(asking.begins());
        assert!(!asking.begins());
        assert!(!asking.begins());
        assert!(asking.ends());
        assert!(asking.begins());
        assert!(!asking.ends());
    }
}
