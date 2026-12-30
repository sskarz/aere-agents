// Changed for Aere Agents: new here.
//! The keyboard in the sidebar, as in the Finder: the arrow keys go through its rows, Return renames, ⌫ deletes, ⌘↓ or Space opens, Esc goes
//! back to the chat.
//!
//! A click never brings the keys here, so ⌫ and what is typed in a chat can't reach a row. They come by Go to Sidebar (⌃⌘S, the View
//! menu, the command bar) and no other way, not even by Tab, and a red line round one row says so.

use super::machines::{Place, What};
use super::*;
use crate::meant::Meant;
use gpui_kit::{FocusHandle, KeyBinding, KeyDownEvent, NoAction};
use loft_protocol::Doomed;
use web_time::Instant;

pub(super) const KEY_CONTEXT: &str = "SidebarKeys";

/// A row that the keys can be on.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Stop {
    Project(ProjectId),
    Chat(ThreadId),
    /// On another machine.
    There(Place),
}

pub(super) struct SidebarKeys {
    pub(super) focus: FocusHandle,
    /// The row they act on.
    at: Option<Stop>,
    /// Its place among the others, for when it goes.
    index: usize,
    /// The mark has moved: the list scrolls to it once it is drawn.
    scrolls: std::rc::Rc<std::cell::Cell<bool>>,
    /// The sidebar came out for the keys, and goes in again with them.
    is_out_for_them: bool,
    /// A name is typed in the row: the keys come back afterwards.
    renames: bool,
    meant: Meant,
    /// The mark is on one row, however often a search lists the chat.
    is_drawn: std::cell::Cell<bool>,
}

impl SidebarKeys {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            at: None,
            index: 0,
            scrolls: Default::default(),
            is_out_for_them: false,
            renames: false,
            meant: Meant::default(),
            is_drawn: Default::default(),
        }
    }

    /// Somebody else has them now, and the sidebar stays as it is.
    pub(super) fn keep_it_open(&mut self) {
        self.is_out_for_them = false;
    }

    /// A name isn't typed any more. Whether the keys were on its row before.
    pub(super) fn renamed(&mut self) -> bool {
        std::mem::take(&mut self.renames)
    }

    fn is_unsure(&self, now: Instant) -> bool {
        !self.meant.has_seen(now)
    }
}

/// Esc is for the rows here, and stops no agent. Tab goes nowhere.
pub(super) fn key_bindings() -> Vec<KeyBinding> {
    ["escape", "tab", "shift-tab"]
        .map(|keys| KeyBinding::new(keys, NoAction, Some(KEY_CONTEXT)))
        .into()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    Up,
    Down,
    Fold(bool),
    Open,
    Rename,
    Delete,
    Leave,
}

fn press(event: &KeyDownEvent, cx: &App) -> Option<Press> {
    let held = event.keystroke.modifiers;
    let is_plain = !held.modified();
    let has_only_secondary = held.secondary(cx) && held.number_of_modifiers() == 1;
    Some(match event.keystroke.key.as_str() {
        "down" if has_only_secondary => Press::Open,
        "backspace" | "delete" if is_plain || has_only_secondary => Press::Delete,
        _ if !is_plain => return None,
        "escape" => Press::Leave,
        "up" => Press::Up,
        "down" => Press::Down,
        "left" => Press::Fold(true),
        "right" => Press::Fold(false),
        "space" => Press::Open,
        "enter" => Press::Rename,
        _ => return None,
    })
}

impl WorkspaceView {
    /// Where the keys land that go to the rows. It is always there, so that a sidebar that comes out has them at once.
    pub(super) fn takes_sidebar_keys(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .absolute()
            .size_0()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.side_keys.focus)
            .on_key_down(cx.listener(Self::on_sidebar_key))
            .on_key_up(cx.listener(|this, _, _, _| this.side_keys.meant.is_up()))
    }

    /// The mark starts at the open row, never where it was the last time: the person may have been elsewhere since, and ⌫ would be
    /// about a row they aren't looking at.
    pub(crate) fn go_to_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side_keys.focus.is_focused(window) {
            return;
        }
        self.side_keys.is_out_for_them = !self.sidebar_open;
        self.sidebar_open = true;
        self.ends_picking();
        self.side_keys.focus.focus(window, cx);
        self.side_keys.renames = false;
        self.side_keys.meant = Meant::default();
        let stops = self.side_stops(cx);
        let store = self.store.read(cx);
        let selected = store
            .selected
            .as_ref()
            .filter(|_| store.place_shown().is_none());
        let thread = selected.and_then(|id| store.workspace.thread(id));
        let is_open = |stop: &&Stop| match stop {
            Stop::There(place) => store.place_shown().is_some_and(|open| is_in(open, place)),
            Stop::Chat(id) => thread.is_some_and(|t| t.id == *id),
            Stop::Project(id) => thread.is_some_and(|t| t.project_id == *id),
        };
        let at = stops.iter().find(is_open).or(stops.first()).cloned();
        if let Some(Stop::Chat(id)) = &at {
            // (It may be far down, where no row is built.)
            self.reveals = Some(id.clone());
        }
        self.marks_row(at, &stops, cx);
    }

    /// The rows from top to bottom, without those that are folded away.
    fn side_stops(&self, cx: &App) -> Vec<Stop> {
        let store = self.store.read(cx);
        let plain = store.chats_projects();
        let lists = self.lists(store, &plain);
        let chat = |row: &side_lists::Row| Stop::Chat(row.thread.id.clone());
        let mut stops: Vec<_> = lists.pinned.iter().map(chat).collect();
        let by_machine = self.has_machines(cx);
        if !by_machine || !self.is_shut() {
            for of in &lists.projects {
                stops.push(Stop::Project(of.project.id.clone()));
                stops.extend(of.found.iter().take(sidebar::FOUND).map(chat));
            }
            let seen = match by_machine {
                true => self.seen_here(lists.chats.len()),
                false => lists.chats.len(),
            };
            stops.extend(lists.chats.iter().take(seen).map(chat));
        }
        if by_machine {
            stops.extend(self.places_seen(cx).into_iter().map(Stop::There));
        }
        let mut once = Vec::with_capacity(stops.len());
        let mut seen = std::collections::HashSet::new();
        for stop in stops {
            // (A search finds a pinned one in its project too.)
            let is_new = match &stop {
                Stop::Chat(id) => seen.insert(id.clone()),
                _ => true,
            };
            if is_new {
                once.push(stop);
            }
        }
        once
    }

    fn marks_row(&mut self, at: Option<Stop>, stops: &[Stop], cx: &mut Context<Self>) {
        let index = at
            .as_ref()
            .and_then(|at| stops.iter().position(|s| s == at));
        self.side_keys.index = index.unwrap_or_default();
        self.side_keys.at = at;
        self.side_keys.scrolls.set(true);
        self.side_keys.meant.is_moved();
        cx.notify();
    }

    /// Before the window is drawn or a key is taken: the mark stays on its row, or goes to the one that took its place.
    pub(super) fn follows_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.side_keys.is_drawn.set(false);
        if !self.side_keys.focus.is_focused(window) {
            use gpui_kit::component::WindowExt as _;
            let gets_them_back = self.side_keys.renames
                || window.has_active_dialog(cx)
                || self.is_typing_in(&["PopupMenu"], window);
            // (Back from a name, a question or a menu, they are on its row again.)
            if !gets_them_back {
                self.side_keys.at = None;
                if std::mem::take(&mut self.side_keys.is_out_for_them) {
                    self.sidebar_open = false;
                }
            }
            return;
        }
        if !self.sidebar_open {
            self.side_keys.is_out_for_them = false;
            return self.leaves_sidebar(window, cx);
        }
        let stops = self.side_stops(cx);
        let at = self.side_keys.at.as_ref();
        match at.and_then(|at| stops.iter().position(|stop| stop == at)) {
            Some(index) => self.side_keys.index = index,
            None => {
                let last = stops.len().saturating_sub(1);
                let index = self.side_keys.index.min(last);
                self.marks_row(stops.get(index).cloned(), &stops, cx);
                let now = cx.background_executor().now();
                self.side_keys.meant.slips(now);
            }
        }
    }

    /// Whether the keyboard is in one of these key contexts. (Before the first picture the window can't say.)
    pub(super) fn is_typing_in(&self, contexts: &[&str], window: &Window) -> bool {
        let is_one = |at: &gpui_kit::KeyContext| contexts.iter().any(|it| at.contains(it));
        self.was_drawn && window.context_stack().iter().any(is_one)
    }

    pub(super) fn leaves_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.side_keys.renames, self.side_keys.at) = (false, None);
        self.focus.focus(window, cx);
        // (What lies over the window keeps them.)
        use gpui_kit::component::WindowExt as _;
        let is_here = self.store.read(cx).place_shown().is_none() && self.has_chat_in_view(cx);
        if is_here && !window.has_active_dialog(cx) && !window.last_input_was_touch() {
            self.focus_chat(window, cx);
            // (What an agent asks stands in the box's place.)
            let shown = self.store.read(cx).selected.clone();
            let mut forms = self.ask_forms.values();
            let form = forms.find(|form| Some(&form.read(cx).request.thread_id) == shown.as_ref());
            if let Some(form) = form.cloned() {
                form.update(cx, |form, cx| form.takes_keys(window, cx));
            }
        }
        cx.notify();
    }

    /// Return or Esc in the field a name is typed in: the keys are the rows' again, if they were before.
    pub(super) fn ends_side_rename(
        &mut self,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_there = self.side_keys.renamed();
        self.finish_rename(save, cx);
        if was_there {
            self.side_keys.focus.focus(window, cx);
        }
    }

    fn on_sidebar_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(press) = press(event, cx) else {
            return;
        };
        cx.stop_propagation();
        let now = cx.background_executor().now();
        let is_step = matches!(press, Press::Up | Press::Down);
        // Held down, ⌫ never empties the list.
        let is_repeated = match press {
            Press::Delete => !self.side_keys.meant.is_pressed(event, now),
            _ => event.is_held && !is_step,
        };
        if is_repeated {
            return;
        }
        self.follows_rows(window, cx);
        if !self.side_keys.focus.is_focused(window) {
            return;
        }
        if press == Press::Leave {
            return self.leaves_sidebar(window, cx);
        }
        let Some(at) = self.side_keys.at.clone() else {
            return;
        };
        // It was meant for a row that is gone, not for the one that stands there since a moment.
        if self.side_keys.is_unsure(now)
            && matches!(press, Press::Open | Press::Rename | Press::Delete)
        {
            return;
        }
        match press {
            Press::Up | Press::Down => {
                let stops = self.side_stops(cx);
                let index = self.side_keys.index;
                let next = match press {
                    Press::Up => index.checked_sub(1),
                    _ => Some(index + 1),
                };
                if let Some(next) = next.and_then(|next| stops.get(next)) {
                    self.marks_row(Some(next.clone()), &stops, cx);
                }
            }
            Press::Fold(folded) => {
                if let Stop::Chat(id) = at {
                    self.store
                        .update(cx, |s, cx| s.set_thread_folded(id, folded, cx));
                }
            }
            Press::Open => {
                self.side_keys.is_out_for_them = false;
                self.opens_stop(at, cx);
                self.uncover(cx);
                self.leaves_sidebar(window, cx);
            }
            Press::Rename => match at {
                Stop::Chat(id) => {
                    self.start_rename(id, window, cx);
                    self.side_keys.renames = self.renaming.is_some();
                }
                Stop::Project(id) => {
                    self.start_project_rename(id, window, cx);
                    self.side_keys.renames = self.renaming.is_some();
                }
                Stop::There(place) => machines::renames(&self.store, &place, window, cx),
            },
            Press::Delete => match at {
                Stop::Chat(id) => deleting::delete_threads(&self.store, vec![id], cx),
                Stop::Project(project_id) => {
                    deleting::delete(&self.store, vec![Doomed::Project { project_id }], cx)
                }
                Stop::There(place) => machines::removes(&self.store, &place, window, cx),
            },
            Press::Leave => {}
        }
    }

    fn opens_stop(&mut self, at: Stop, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| match at {
            Stop::Project(id) => s.open_project(id, cx),
            Stop::There(place) => s.open_place(place, cx),
            // (A closed one that a search found goes on.)
            Stop::Chat(id) => {
                let thread = s.workspace.thread(&id);
                match thread.is_some_and(|t| t.status == ThreadStatus::Archived) {
                    true => s.unarchive_thread(id, cx),
                    false => s.select_thread(id, cx),
                }
            }
        });
    }

    /// A row was pressed: with the keys in the sidebar the mark goes along, so ⌫ is never about another row than the one just clicked.
    pub(super) fn with_keys(
        &self,
        row: gpui_kit::Stateful<gpui_kit::Div>,
        stop: Stop,
        name: &str,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let has_keys = self.side_keys.focus.is_focused(window);
        if !has_keys {
            return row;
        }
        let is_marked =
            self.side_keys.at.as_ref() == Some(&stop) && !self.side_keys.is_drawn.replace(true);
        row.when(is_marked, |d| {
            let mark = div();
            #[cfg(all(test, feature = "test-support"))]
            let mark = {
                let on = name.to_owned();
                mark.debug_selector(move || format!("keys on {on}"))
            };
            let (scroll, scrolls) = (self.side_scroll.clone(), self.side_keys.scrolls.clone());
            let follows = gpui_kit::canvas(
                move |bounds, window, _| {
                    if !scrolls.replace(false) {
                        return;
                    }
                    let seen = scroll.bounds();
                    let (above, below) =
                        (seen.top() - bounds.top(), bounds.bottom() - seen.bottom());
                    let by = match (above > px(0.), below > px(0.)) {
                        (true, _) => above,
                        (_, true) => -below,
                        _ => return,
                    };
                    let mut to = scroll.offset();
                    to.y = (to.y + by).min(px(0.));
                    scroll.set_offset(to);
                    header::draws_again(window);
                },
                |_, _, _, _| {},
            );
            d.child(
                mark.absolute()
                    .top(px(-1.))
                    .bottom(px(-1.))
                    .left(px(-1.))
                    .right(px(-1.))
                    .child(follows.absolute().top_0().left_0().size_full())
                    .child(ink::outline(aere_ink::Corners::Row, p.red)),
            )
            .has_mark(true, name.to_owned())
        })
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                let stops = this.side_stops(cx);
                this.marks_row(Some(stop.clone()), &stops, cx);
            }),
        )
        // What the press opens is to be typed in.
        .on_mouse_up(
            gpui_kit::MouseButton::Left,
            cx.listener(|_, _, window, cx| {
                let view = cx.weak_entity();
                window.on_next_frame(move |window, cx| {
                    _ = view.update(cx, |this, cx| {
                        if this.side_keys.focus.is_focused(window) {
                            this.leaves_sidebar(window, cx);
                        }
                    });
                });
            }),
        )
    }
}

/// `open` is what this row stands for, or a thread in it.
fn is_in(open: &Place, row: &Place) -> bool {
    let is_it = match (&open.what, &row.what) {
        (What::Project { id: open, .. }, What::Project { id, .. }) => open == id,
        (open, row) => open == row,
    };
    is_it && open.machine == row.machine
}
