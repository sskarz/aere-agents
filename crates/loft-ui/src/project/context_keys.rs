// Changed for Aere Agents: new here.
//! The keyboard in the Context tab: the arrows go through all that is in it, and a red line round one says where they are. Return
//! renames a note and opens anything else, ⌘↓ opens, ⌫ takes it out of the project. As in today's app.

use super::context::{ContextView, Row, Tile};
use super::folders::{self, Place};
use super::note_menu;
use super::tools::Act;
use crate::agent_plugins::items::Group;
use crate::meant::Meant;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::{
    AnyElement, Bounds, Context, Focusable as _, InteractiveElement as _, KeyDownEvent,
    MouseButton, ParentElement as _, Pixels, ScrollStrategy, Styled as _, Window, div, px,
};
use loft_protocol::ContextChange;
use std::cell::Cell;
use std::rc::Rc;
use web_time::Instant;

/// The keys of the list are its own there.
pub(crate) const KEY_CONTEXT: &str = "ProjectContext";

/// Something the arrows go to. By what it is and not by its place: the list is made again whenever something changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    Instructions,
    Kit(String),
    Skill(String),
    Marketplace,
    /// What agents have for every chat, by its kind and name.
    OfAgents(bool, String),
    MoreOfAgents,
    NewNote,
    Note(String),
    Folder(String),
}

impl Spot {
    /// What stands in the place of one that is gone is of the same kind, so a second ⌫ never takes something else.
    fn is_like(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// Where the arrows are.
#[derive(Default)]
pub(super) struct Marked {
    /// The one, and its place among those of its kind.
    at: Option<(Spot, usize)>,
    /// Where that was drawn last, for its menu.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The engine is told another name for it.
    is_renamed: bool,
    /// Its name is typed over, and the keys come back afterwards.
    waits_for_name: bool,
    meant: Meant,
    /// What has the line while this picture is drawn.
    shown: Option<Spot>,
}

impl Marked {
    pub(super) fn renames(&mut self, file: &str) {
        self.is_renamed = matches!(&self.at, Some((Spot::Note(it), _)) if it == file);
    }

    /// The note that was renamed has this file now.
    pub(super) fn is_called(&mut self, file: String) {
        if std::mem::take(&mut self.is_renamed)
            && let Some((spot, _)) = &mut self.at
        {
            *spot = Spot::Note(file);
            self.meant.is_moved();
        }
    }
}

/// Which of them has the mark now: the same as before, else what took its place, else the last of its kind.
fn found(marked: &Option<(Spot, usize)>, spots: &[(Spot, usize)]) -> Option<usize> {
    let (was, place) = marked.as_ref()?;
    let same = spots.iter().position(|(spot, _)| spot == was);
    same.or_else(|| {
        let alike = |ix: &usize| spots[*ix].0.is_like(was);
        let alike: Vec<usize> = (0..spots.len()).filter(alike).collect();
        alike.get(*place).or(alike.last()).copied()
    })
}

impl ContextView {
    /// All of them in order, each with its row.
    fn spots(&self, cx: &gpui_kit::App) -> Vec<(Spot, usize)> {
        let given = self.given.read(cx);
        let skills = given.context.as_ref().map(|context| &context.skills);
        let of_tile = |tile: &Tile| match tile {
            Tile::Kit(ix) => Some(Spot::Kit(given.kit.get(*ix)?.id().to_owned())),
            Tile::Skill(ix) => Some(Spot::Skill(skills?.get(*ix)?.id.clone())),
            Tile::Marketplace => Some(Spot::Marketplace),
        };
        let mut spots = Vec::new();
        for (at, row) in self.rows.iter().enumerate() {
            let mut one = |spot| spots.push((spot, at));
            match row {
                Row::Instructions => one(Spot::Instructions),
                Row::Tiles(tiles) => tiles.iter().filter_map(of_tile).for_each(one),
                Row::AgentsTiles(tiles) => {
                    let items = tiles.iter().filter_map(|ix| self.agents.all.get(*ix));
                    items.map(Spot::of_agents).for_each(one)
                }
                Row::MoreOfAgents(_) => one(Spot::MoreOfAgents),
                Row::New => one(Spot::NewNote),
                Row::Note(note) => one(Spot::Note(note.file.clone())),
                Row::Folder(folder) => one(Spot::Folder(folder.of.path.clone())),
                _ => {}
            }
        }
        spots
    }

    pub(super) fn marked(&self, cx: &gpui_kit::App) -> Option<Spot> {
        let mut spots = self.spots(cx);
        let at = found(&self.marked.at, &spots)?;
        Some(spots.swap_remove(at).0)
    }

    /// The same, and it is what the mark is on from now.
    fn follows_mark(&mut self, now: Instant, cx: &gpui_kit::App) -> Option<Spot> {
        let spot = self.marked(cx);
        if let (Some(spot), Some((at, _))) = (&spot, &mut self.marked.at)
            && at != spot
        {
            *at = spot.clone();
            if self.marked.shown.as_ref() != Some(spot) {
                self.marked.meant.slips(now);
            }
        }
        spot
    }

    /// Before the list is drawn.
    pub(super) fn draws_mark(&mut self, window: &Window, cx: &gpui_kit::App) {
        let has_keys = self.focus.is_focused(window);
        let spot = has_keys.then(|| self.marked(cx)).flatten();
        let is_another =
            spot.is_some() && spot.as_ref() != self.marked.at.as_ref().map(|(at, _)| at);
        if is_another && spot != self.marked.shown {
            self.marked.meant.slips(cx.background_executor().now());
        }
        self.marked.shown = spot;
    }

    pub(super) fn is_key_up(&mut self) {
        self.marked.meant.is_up();
    }

    /// The name that was typed over is done: the keys are the list's again, if they were before.
    pub(super) fn takes_keys_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.waits_for_name && self.renaming.is_none() {
            self.marked.waits_for_name = false;
            if window.last_input_was_keyboard() {
                self.focus.focus(window, cx);
            }
        }
    }

    fn mark(&mut self, at: usize, spots: &[(Spot, usize)], cx: &mut Context<Self>) {
        let Some((spot, row)) = spots.get(at) else {
            return;
        };
        let place = spots[..at].iter().filter(|(it, _)| it.is_like(spot));
        self.marked.at = Some((spot.clone(), place.count()));
        self.marked.is_renamed = false;
        self.marked.meant.is_moved();
        self.scroll.scroll_to_item(*row, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// From the field over the list: ↓ goes to the first, and Esc leaves the field.
    pub(super) fn enters_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let spots = self.spots(cx);
        self.focus.focus(window, cx);
        self.mark(0, &spots, cx);
    }

    /// Esc in the field.
    pub(super) fn leaves_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_some() {
            self.look(window, cx);
            self.focus.focus(window, cx);
        }
    }

    fn steps(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let spots = self.spots(cx);
        let to = match found(&self.marked.at, &spots) {
            None => Some(0),
            Some(at) => at.checked_add_signed(by),
        };
        match (to, &self.search) {
            (Some(to), _) => self.mark(to, &spots, cx),
            // Over the first is the field.
            (None, Some((words, _))) => words.focus_handle(cx).focus(window, cx),
            (None, None) => {}
        }
    }

    pub(super) fn on_list_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (Not while a name is typed over, or a button in a row has the keyboard.)
        if !self.focus.is_focused(window) {
            return;
        }
        let key = &event.keystroke;
        let held = &key.modifiers;
        let is_plain = !held.modified();
        let is_secondary = held.secondary(cx) && held.number_of_modifiers() == 1;
        let now = cx.background_executor().now();
        let marked = self.follows_mark(now, cx);
        let is_step = is_plain && matches!(&*key.key, "up" | "down" | "left" | "right");
        // It was meant for one that is gone, not for what stands there since a moment.
        let has_seen = is_step || self.marked.meant.has_seen(now);
        let is_tile = matches!(
            marked,
            Some(Spot::Kit(_) | Spot::Skill(_) | Spot::Marketplace | Spot::OfAgents(..))
        );
        match (key.key.as_str(), marked) {
            ("backspace" | "delete", Some(spot)) if is_plain || is_secondary => {
                // (Held down, it takes out one.)
                if self.marked.meant.is_pressed(event, now) && has_seen {
                    self.takes_out(spot, window, cx);
                }
            }
            ("down" | "enter" | "space" | "f2", Some(_)) if !has_seen => {}
            ("down", Some(spot)) if is_secondary && !event.is_held => self.opens(spot, window, cx),
            ("down", _) if is_plain => self.steps(1, window, cx),
            ("up", _) if is_plain => self.steps(-1, window, cx),
            ("right", _) if is_plain && is_tile => self.steps(1, window, cx),
            ("left", _) if is_plain && is_tile => self.steps(-1, window, cx),
            ("enter" | "f2", Some(Spot::Note(file))) if is_plain && !event.is_held => {
                self.acts_on_note(note_menu::Act::Rename, &file, window, cx);
                self.marked.waits_for_name = self.renaming.is_some();
            }
            ("enter" | "space", Some(spot)) if is_plain && !event.is_held => {
                self.opens(spot, window, cx);
            }
            (_, Some(_)) if note_menu::opens_by_key(key, &self.marked.bounds, window, cx) => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn acts_on_note(
        &mut self,
        act: note_menu::Act,
        file: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut notes = self.notes.iter().flat_map(|notes| &notes.notes);
        if let Some(note) = notes.find(|note| note.file == file).cloned() {
            self.act_on_note(act, &note, window, cx);
        }
    }

    /// What a press on it does.
    fn opens(&mut self, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        match spot {
            Spot::Instructions => self.open_instructions(window, cx),
            Spot::Marketplace => self.open_market(window, cx),
            Spot::MoreOfAgents => self.show_more_of_agents(cx),
            Spot::NewNote => self.open(None, window, cx),
            Spot::Note(file) => self.acts_on_note(note_menu::Act::Open, &file, window, cx),
            Spot::Kit(id) => {
                let kit = self.given.read(cx).kit.iter().find(|kit| kit.id() == id);
                if let Some(kit) = kit.cloned() {
                    self.open_kit(&kit, window, cx);
                }
            }
            Spot::Skill(id) => {
                let given = self.given.read(cx).context.as_ref();
                let skill = given.and_then(|it| it.skills.iter().find(|skill| skill.id == id));
                if let Some(skill) = skill.cloned() {
                    self.open_skill(&skill, window, cx);
                }
            }
            Spot::OfAgents(..) => {
                let mut all = self.agents.all.iter();
                self.card = all.find(|item| Spot::of_agents(item) == spot).cloned();
                cx.notify();
            }
            Spot::Folder(path) => {
                let folder = self.folders.iter().find(|folder| folder.of.path == path);
                let act = Place::of(&path, self.store.read(cx)).opens();
                if let Some((folder, act)) = folder.map(|it| it.of.clone()).zip(act) {
                    self.act_on_folder(act, &folder, window, cx);
                }
            }
        }
    }

    /// Out of the project, with Undo.
    fn takes_out(&mut self, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        let is_away = self.is_put_away(cx);
        match spot {
            Spot::Note(file) => self.acts_on_note(note_menu::Act::Delete, &file, window, cx),
            Spot::Instructions if !is_away => {
                let given = self.given.read(cx).context.as_ref();
                if given.is_some_and(|given| !given.instructions.trim().is_empty()) {
                    self.take_out_instructions(cx);
                }
            }
            Spot::Kit(id) => {
                let kit = self.given.read(cx).kit.iter().find(|kit| kit.id() == id);
                if let Some(kit) = kit.cloned() {
                    self.act(Act::Remove, &kit, window, cx);
                }
            }
            Spot::Skill(id) => {
                let given = self.given.read(cx).context.as_ref();
                let skill = given.and_then(|it| it.skills.iter().find(|skill| skill.id == id));
                if let Some(name) = skill.map(|skill| super::context::name_of(skill)) {
                    let back = ContextChange::RestoreSkill { id: id.clone() };
                    self.take_out(ContextChange::RemoveSkill { id }, back, name, None, cx);
                }
            }
            Spot::Folder(path) => {
                let folder = self.folders.iter().find(|folder| folder.of.path == path);
                if let Some(folder) = folder.map(|it| it.of.clone()) {
                    self.act_on_folder(folders::Act::Remove, &folder, window, cx);
                }
            }
            // Nothing of the project's.
            Spot::Instructions
            | Spot::Marketplace
            | Spot::OfAgents(..)
            | Spot::MoreOfAgents
            | Spot::NewNote => {}
        }
    }

    /// The line round what the arrows are on. A press on it puts them there.
    pub(super) fn with_mark(
        &self,
        spot: Spot,
        name: impl Into<gpui_kit::SharedString>,
        what: AnyElement,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let is_marked = self.marked.shown.as_ref() == Some(&spot);
        let id = gpui_kit::SharedString::from(format!("{spot:?}"));
        let line = is_marked.then(|| {
            let line = div();
            #[cfg(all(test, feature = "test-support"))]
            let line = {
                let on = spot.said();
                line.debug_selector(move || format!("context keys on {on}"))
            };
            (line.absolute().inset(px(1.)))
                .child(crate::ink::outline(aere_ink::Corners::Row, p.red))
                .child(note_menu::place(&self.marked.bounds))
        });
        let presses = cx.listener(move |this, _, window, cx| {
            let spots = this.spots(cx);
            if let Some(at) = spots.iter().position(|(it, _)| *it == spot) {
                this.mark(at, &spots, cx);
                this.focus.focus(window, cx);
            }
        });
        div()
            .id(id)
            .has_mark(is_marked, name)
            .relative()
            .h_full()
            .capture_any_mouse_down({
                move |event, window, cx| {
                    if event.button == MouseButton::Left {
                        presses(event, window, cx);
                    }
                }
            })
            .child(what)
            .children(line)
    }
}

impl Spot {
    pub(super) fn of_agents(item: &crate::agent_plugins::items::Item) -> Self {
        Self::OfAgents(item.group == Group::Skill, item.name.clone())
    }

    /// By this the tests know it.
    #[cfg(all(test, feature = "test-support"))]
    fn said(&self) -> String {
        match self {
            Self::Instructions => "instructions".into(),
            Self::Marketplace => "marketplace".into(),
            Self::MoreOfAgents => "more".into(),
            Self::NewNote => "new note".into(),
            Self::OfAgents(_, name) => name.clone(),
            Self::Kit(id) | Self::Skill(id) | Self::Note(id) | Self::Folder(id) => id.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_stays_or_goes_to_what_took_its_place() {
        let notes = |names: &[&str]| {
            let notes = names.iter().map(|name| Spot::Note((*name).to_owned()));
            let folder = Spot::Folder("/made/up".into());
            let all = std::iter::once(Spot::Instructions)
                .chain(notes)
                .chain([folder]);
            all.zip(0..).collect::<Vec<_>>()
        };
        let marked = |name: &str, place| Some((Spot::Note(name.to_owned()), place));
        assert_eq!(found(&None, &notes(&["a"])), None);
        // The same one, wherever it is now.
        assert_eq!(found(&marked("b", 1), &notes(&["b", "a"])), Some(1));
        // The next, the last, and none of another kind.
        assert_eq!(found(&marked("a", 0), &notes(&["b", "c"])), Some(1));
        assert_eq!(found(&marked("c", 2), &notes(&["a", "b"])), Some(2));
        assert_eq!(found(&marked("a", 0), &notes(&[])), None);
    }
}
