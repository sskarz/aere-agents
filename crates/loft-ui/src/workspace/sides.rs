// Changed for Aere Agents: new here.
//! The side panel beside a chat, and beside a project's page. A project's threads belong next to its coordinator, so there it is out from the
//! start; beside a chat it comes when it is wanted. Each is as wide as it was left.

use super::WorkspaceView;
use crate::panel::Tab;
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::{App, Context, Entity, Window};
use loft_protocol::{ArtifactId, ThreadId};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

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
    /// The chat that shows, and those whose panel was out when they last did (what each comes back with where `ui.extras` is off).
    chat: Option<ThreadId>,
    out_in: HashSet<ThreadId>,
    /// A press began in another of the chats side by side and isn't over: what it was meant for stays where it is until then.
    pub is_pressed: bool,
    /// The page that shows is of another kind than the one before.
    pub turned: bool,
    /// What `width` is the width of, and how wide the others were.
    name: &'static str,
    widths: HashMap<&'static str, f32>,
    /// What `width` was made to fit the window, and what it would be with more room.
    fitted: Option<(f32, f32)>,
    /// How much of the chat's right side it covers, and the message box makes room for.
    pub(super) covers: Rc<Cell<f32>>,
}

/// The panel beside a project's page.
pub(super) struct OnProject {
    /// A width that the window follows, one that was dragged, and an artifact's: each has its own.
    pub name: &'static str,
    pub first: f32,
    pub least: f32,
    pub most: f32,
}

/// A window with less room than this has the snug panel, until the person drags it: the chat keeps a whole column.
const ROOMY: f32 = 1_260.;
const WIDE: f32 = 488.;
pub(super) const SNUG: f32 = 420.;
/// The list and a thread are as narrow and as wide as this.
const LEAST: f32 = 320.;
const MOST: f32 = 600.;
/// The coordinator's chat keeps so much beside it.
pub(super) const PROJECT_CHAT_MIN: f32 = 420.;
/// In a window narrower than this the list, or a thread, lies over the chat instead of beside it.
pub(super) const NARROW: f32 = 1_100.;
/// An artifact stands beside the chat from this window and this room on. Else it has the chat's place.
pub(super) const MADE_WINDOW: f32 = 760.;
pub(super) const MADE_ROOM: f32 = MADE_LEAST + PROJECT_CHAT_MIN;
/// An artifact has this share of the room, and at least so much.
const MADE_SHARE: f32 = 0.55;
const MADE_LEAST: f32 = 480.;

pub(super) fn on_a_project(room: f32, chosen: Option<f32>, is_made: bool) -> OnProject {
    let (name, first) = match chosen {
        _ if is_made => {
            return OnProject {
                name: "project-artifact",
                first: (room * MADE_SHARE).max(MADE_LEAST),
                least: LEAST,
                most: f32::MAX,
            };
        }
        Some(chosen) => ("project-panel", chosen),
        None if room >= ROOMY => ("project-panel-wide", WIDE),
        None => ("project-panel-snug", SNUG),
    };
    OnProject {
        name,
        first: first.clamp(LEAST, MOST),
        least: LEAST,
        most: MOST,
    }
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
            chat: None,
            out_in: HashSet::new(),
            is_pressed: false,
            turned: false,
            name: "",
            widths: HashMap::new(),
            fitted: None,
            covers: Rc::default(),
        }
    }
}

impl Sides {
    pub fn is_out(&self) -> bool {
        self.open && !(self.unasked && self.cramped)
    }

    /// The panel that shows is this one, as wide as it was left. `first`: it wasn't out yet.
    pub(super) fn named(&mut self, name: &'static str, first: f32) {
        if self.name != name {
            self.unfit();
            if self.width.get() > 0. {
                self.widths.insert(self.name, self.width.get());
            }
            self.name = name;
            self.width
                .set(self.widths.get(name).copied().unwrap_or(first));
        } else if self.width.get() <= 0. {
            self.width.set(first);
        }
    }

    /// No narrower and no wider than the window has room for now. With more room it is again as wide as it was left.
    pub(super) fn fit(&mut self, least: f32, most: f32) {
        self.unfit();
        let wanted = self.width.get();
        let fits = wanted.clamp(least, most);
        self.width.set(fits);
        self.fitted = Some((fits, wanted));
    }

    /// As wide as it was left, whatever the room, unless it was dragged since.
    fn unfit(&mut self) {
        if let Some((fits, wanted)) = self.fitted.take()
            && self.width.get() == fits
        {
            self.width.set(wanted);
        }
    }

    fn turn_to(&mut self, project: bool) {
        if self.on_project != project {
            self.unfit();
            self.on_project = project;
            std::mem::swap(&mut self.open, &mut self.other.open);
            std::mem::swap(&mut self.width, &mut self.other.width);
            self.unasked = project;
            self.turned = true;
        }
    }

    /// This chat shows now, or none.
    fn shows(&mut self, chat: Option<ThreadId>) {
        if self.chat == chat {
            return;
        }
        // (A project's page has a panel of its own meanwhile.)
        let is_out = match self.on_project {
            true => self.other.open,
            false => self.open,
        };
        if let Some(left) = std::mem::replace(&mut self.chat, chat) {
            match is_out {
                true => self.out_in.insert(left),
                false => self.out_in.remove(&left),
            };
        }
    }

    /// The panel beside this chat is as it was left there: nothing else opened it. Beside several it never takes the place of one unasked.
    fn comes_back(&mut self, has_several: bool) {
        let was_out = (self.chat.as_ref()).is_some_and(|chat| self.out_in.contains(chat));
        self.turned |= self.open != was_out;
        self.open = was_out;
        self.unasked = has_several;
    }
}

impl WorkspaceView {
    /// The panel is that of the page that shows.
    pub(crate) fn sync_sides(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        // With nothing open it stays as it was. With several chats side by side too, where all have one panel: a press into another of
        // them moves nothing.
        let Some(here) = store.selected.clone() else {
            return;
        };
        let extras = crate::theme::extras(cx);
        let has_several = store.panes().len() > 1;
        let on_project = match extras && has_several {
            true => self.sides.on_project,
            false => store.project_shown().is_some(),
        };
        let chat = (!on_project).then_some(here);
        let is_another = chat.is_some() && chat != self.sides.chat;
        self.sides.shows(chat);
        if on_project != self.sides.on_project {
            self.sides.turn_to(on_project);
            // It never comes over the whole page by itself.
            self.panel.update(cx, |panel, cx| {
                if panel.maximized {
                    panel.set_maximized(false, cx);
                }
            });
        }
        // Each chat has its own panel, and one with nothing in it isn't open.
        if is_another && !extras {
            self.sides.comes_back(has_several);
            self.panel
                .update(cx, |panel, cx| panel.set_maximized(false, cx));
        }
        if has_several && !extras {
            // The panel of the chat that was pressed slides in or out.
            self.sides.turned = false;
        }
        if on_project || extras {
            return;
        }
        if self.sides.open && !self.panel.read(cx).has_tabs(cx) {
            self.sides.open = false;
            self.panel
                .update(cx, |panel, cx| panel.set_maximized(false, cx));
        }
    }

    /// The button is up again: the panel is that of the chat that was pressed. What the press was for comes after.
    pub(super) fn press_is_over(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.sides.is_pressed) {
            self.sync_sides(cx);
            cx.notify();
        }
    }

    /// The person let go of the panel's edge. On a project's page it stays so wide, next time too.
    pub(super) fn panel_was_dragged(
        &mut self,
        state: &Entity<ResizableState>,
        cx: &mut Context<Self>,
    ) {
        let Some(width) = state.read(cx).sizes().get(1).map(|w| f32::from(*w)) else {
            return;
        };
        self.sides.width.set(width);
        if self.sides.name.starts_with("project-panel") {
            self.sides.widths.insert("project-panel", width);
            self.store
                .update(cx, |store, _| store.beside.width = Some(width));
            cx.defer(crate::windows::save_session);
        }
        cx.notify();
    }

    pub(crate) fn open_panel(&mut self) {
        self.sides.open = true;
        self.sides.unasked = false;
    }

    /// An agent made something it would like to show. It never takes the place of what the person has there, nor
    /// comes before what they left there if the agent didn't ask (`by_itself`).
    pub(crate) fn show_artifact(
        &mut self,
        thread_id: &ThreadId,
        id: &ArtifactId,
        by_itself: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.read(cx);
        let is_shown = store.selected.as_ref() == Some(thread_id) && store.panes().len() <= 1;
        let is_wanted = !self.sides.closed_in.contains(thread_id);
        let has_room = !self.sides.is_out() && !self.sides.cramped;
        let is_free = !by_itself || !self.panel.read(cx).has_tabs(cx);
        if is_shown && is_wanted && has_room && is_free {
            self.open_panel();
            let id = id.clone();
            self.panel.update(cx, |panel, cx| {
                panel.open_artifact(thread_id, id, window, cx)
            });
        }
    }

    /// Whether the window's corner has a button for it: beside a chat without anything in it only the keys and the command bar bring it.
    pub(super) fn has_panel(&self, cx: &App) -> bool {
        crate::theme::extras(cx) || self.sides.is_out() || self.panel.read(cx).has_tabs(cx)
    }

    /// The person opens or closes it.
    pub(crate) fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel_on(Tab::Changes, window, cx)
    }

    /// `first` is what it shows with nothing in it yet.
    pub(super) fn toggle_panel_on(
        &mut self,
        first: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.store.read(cx).selected.clone();
        if self.sides.is_out() {
            self.sides.open = false;
            self.sides.closed_in.extend(here);
        } else {
            self.open_panel();
            if !crate::theme::extras(cx) && !self.panel.read(cx).has_tabs(cx) {
                self.panel
                    .update(cx, |panel, cx| panel.show(first, window, cx));
            }
            if let Some(here) = here {
                self.sides.closed_in.remove(&here);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Sides, on_a_project};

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
    fn the_panel_of_a_project_leaves_the_chat_a_column() {
        let wide = |room, chosen| on_a_project(room, chosen, false).first;
        assert_eq!((wide(1_259., None), wide(1_260., None)), (420., 488.));
        // Dragged, it follows no window.
        assert_eq!(
            (wide(900., Some(500.)), wide(2_000., Some(500.))),
            (500., 500.)
        );
        // Whatever the file of an earlier session says.
        assert_eq!((wide(900., Some(-4.)), wide(900., Some(9e9))), (320., 600.));
        assert_eq!(on_a_project(1_000., Some(500.), true).first, 550.);
    }

    #[test]
    fn each_panel_is_as_wide_as_it_was_left() {
        let mut sides = Sides::default();
        sides.named("a", 420.);
        assert_eq!(sides.width.get(), 420.);
        sides.width.set(400.);
        sides.named("b", 550.);
        assert_eq!(sides.width.get(), 550.);
        sides.named("a", 420.);
        assert_eq!(sides.width.get(), 400.);
    }

    #[test]
    fn a_window_that_was_narrow_for_a_while_leaves_the_width_as_it_was() {
        let mut sides = Sides::default();
        sides.named("a", 420.);
        sides.width.set(550.);
        for (most, is) in [(600., 550.), (380., 380.), (330., 330.), (600., 550.)] {
            sides.fit(320., most);
            assert_eq!(sides.width.get(), is);
        }
        // Another one in between.
        sides.fit(320., 380.);
        sides.named("b", 500.);
        sides.named("a", 420.);
        sides.fit(320., 600.);
        assert_eq!(sides.width.get(), 550.);
        // Dragged while the window is narrow: that is what counts.
        sides.fit(320., 380.);
        sides.width.set(350.);
        sides.fit(320., 600.);
        assert_eq!(sides.width.get(), 350.);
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
