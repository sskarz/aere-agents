// Changed for Aere Agents: new here.
//! A project's page: its coordinator's chat, and beside it the project's threads. The chat is drawn like any other; what only a project has is
//! here.

pub(crate) mod allowed;
pub(crate) mod artifact;
pub(crate) mod artifacts;
pub(crate) mod cards;
mod comments;
pub(crate) mod context;
pub(crate) mod given;
pub(crate) mod given;
pub(crate) mod header;
pub(crate) mod header;
pub(crate) mod list;
pub(crate) mod list;
mod naming;
mod naming;
pub(crate) mod new_thread;
pub(crate) mod new_thread;
mod notes;
mod notes;
mod notes;
mod plan;
mod plan;
pub(crate) mod search;
pub(crate) mod search;
mod shelf;
mod shelf;
pub(crate) mod thread_panel;
pub(crate) mod thread_panel;
mod thread_row;
mod thread_row;
pub(crate) mod threads;

pub(crate) use thread_row::tip;

use crate::store::AppStore;
use gpui_kit::{App, Entity};
use loft_protocol::ErrorBody;

/// Where a note or a comment is written: a shortcut pressed there answers no request.
pub(crate) const KEY_CONTEXT: &str = "Made";

/// The engine isn't there. Whoever asked it something asks again when it is back.
fn went_away(store: &Entity<AppStore>, err: &ErrorBody, cx: &App) -> bool {
    store.read(cx).is_away() || crate::panel::page::lost_connection(err)
}

/// Something is asked again whenever it changed, but never twice at a time: agents may change it many times in a row.
#[derive(Default)]
struct Asking {
    is_out: bool,
    is_old: bool,
}

impl Asking {
    /// Whether to ask now. If not, `ends` says to.
    fn begins(&mut self) -> bool {
        self.is_old = self.is_out;
        !std::mem::replace(&mut self.is_out, true)
    }

    /// The answer is there. Whether to ask once more, because something changed meanwhile.
    fn ends(&mut self) -> bool {
        self.is_out = false;
        std::mem::take(&mut self.is_old)
    }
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
