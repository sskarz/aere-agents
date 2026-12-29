// Changed for Aere Agents: new here.
//! The side panel beside a chat, and beside a project's page. A project's threads belong next to its coordinator, so there it is out from the
//! start; beside a chat it comes when it is wanted. Each is as wide as it was left.

use super::WorkspaceView;
use gpui_kit::{App, Context, Window};
use loft_protocol::{ArtifactId, ThreadId};
use std::{cell::Cell, collections::HashSet, rc::Rc};

struct Side {
    open: bool,
    /// As last laid out (it slides, and comes back, at it). Zero until it is out for the first time.
    width: Rc<Cell<f32>>,
}

pub(crate) struct Sides {
    /// The panel now beside the conversation.
    pub open: bool,
    pub width: Rc<Cell<f32>>,
    /// It is a project's page.
    pub on_project: bool,
    /// What the other kind of page has.
    other: Side,
    /// It is out, but nobody asked: where it would take the conversation's place it doesn't.
    unasked: bool,
    /// The window has no room for both.
    pub cramped: bool,
    /// Chats whose panel the person closed: nothing opens it there unasked.
    pub closed_in: HashSet<ThreadId>,
    /// The page that shows is of another kind than the one before.
    pub turned: bool,
}

impl Default for Sides {
    fn default() -> Self {
        let side = |open| Side {
            open,
            width: Rc::default(),
        };
        let chats = side(false);
        Self {
            open: chats.open,
            width: chats.width,
            on_project: false,
            other: side(true),
            unasked: false,
            cramped: false,
            closed_in: HashSet::new(),
            turned: false,
        }
    }
}

impl Sides {
    pub fn is_out(&self) -> bool {
        self.open && !(self.unasked && self.cramped)
    }

    fn turn_to(&mut self, project: bool) {
        if self.on_project != project {
            self.on_project = project;
            std::mem::swap(&mut self.open, &mut self.other.open);
            std::mem::swap(&mut self.width, &mut self.other.width);
            self.unasked = project;
            self.turned = true;
        }
    }
}

impl WorkspaceView {
    /// The panel is that of the page that shows.
    pub(crate) fn sync_sides(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        // With nothing open it stays as it was, and with several chats side by side too: a press into another of them moves nothing.
        if store.selected.is_none() || store.panes().len() > 1 {
            return;
        }
        let on_project = store.project_shown().is_some();
        if on_project != self.sides.on_project {
            self.sides.turn_to(on_project);
            // It never comes over the whole page by itself.
            self.panel.update(cx, |panel, cx| {
                if panel.maximized {
                    panel.set_maximized(false, cx);
                }
            });
        }
    }

    pub(crate) fn open_panel(&mut self) {
        self.sides.open = true;
        self.sides.unasked = false;
    }

    /// An agent made something it would like to show. It never takes the place of what the person has there.
    pub(crate) fn show_artifact(
        &mut self,
        thread_id: &ThreadId,
        id: &ArtifactId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.read(cx);
        let is_shown = store.selected.as_ref() == Some(thread_id) && store.panes().len() <= 1;
        let is_wanted = !self.sides.closed_in.contains(thread_id);
        let has_room = !self.sides.is_out() && !self.sides.cramped;
        if is_shown && is_wanted && has_room {
            self.open_panel();
            let id = id.clone();
            self.panel.update(cx, |panel, cx| {
                panel.open_artifact(thread_id, id, window, cx)
            });
        }
    }

    /// The person opens or closes it.
    pub(crate) fn toggle_panel(&mut self, cx: &App) {
        let here = self.store.read(cx).selected.clone();
        if self.sides.is_out() {
            self.sides.open = false;
            self.sides.closed_in.extend(here);
        } else {
            self.open_panel();
            if let Some(here) = here {
                self.sides.closed_in.remove(&here);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Sides;

    #[test]
    fn each_kind_of_page_has_its_own_panel() {
        let mut sides = Sides::default();
        assert!(!sides.is_out());
        sides.turn_to(true);
        assert!(sides.is_out());
        sides.width.set(392.);
        sides.open = false;
        sides.turn_to(false);
        assert_eq!((sides.is_out(), sides.width.get()), (false, 0.));
        sides.open = true;
        sides.turn_to(true);
        assert_eq!((sides.is_out(), sides.width.get()), (false, 392.));
    }

    #[test]
    fn a_projects_page_shows_its_coordinator_first_where_there_is_no_room_for_both() {
        let mut sides = Sides {
            cramped: true,
            ..Sides::default()
        };
        sides.turn_to(true);
        assert!(!sides.is_out());
        sides.cramped = false;
        assert!(sides.is_out());
    }
}
