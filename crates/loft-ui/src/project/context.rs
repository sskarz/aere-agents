// Changed for Aere Agents: new here.
//! The Context tab of a project's page: what its agents know and have to work with. So far the notes, the newest first, which its agents and the
//! person keep for later chats; a press opens one (`project/notes.rs`).
//!
//! What a note is called and says is mostly an agent's words: shown as text, on its line.

use super::context_keys::{Marked, Spot};
use super::folders::{self, Place};
use super::given::{Change, Given, LOCATE, drawing, folder_name, last_part, pick_folder};
use super::note_menu::{self, Offers, Renaming};
use super::notes::{NoteEvent, NoteForm};
use super::plugins::Kit;
use super::shared;
use super::tools::{self, Act, At};
use super::{Asking, market, plugin_pictures, went_away};
use crate::agent_plugins;
use crate::agent_plugins::items::{self, Group, Item, Items};
use crate::buttons::{self, Fits as _, Tip as _};
use crate::reader::Says as _;
use crate::settings::{
    self,
    project_card::{self, Page},
};
use crate::store::work_folders::FolderChange;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, MoveDown};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _, Sizable as _, VirtualListScrollHandle, h_flex, v_flex,
    v_virtual_list,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    WeakEntity, Window, canvas, div, prelude::FluentBuilder as _, px, size,
};
use loft_protocol::project_kit::{SignIn, called};
use loft_protocol::{
    ContextChange, ErrorBody, GoneNote, HarnessId, LeftOutBy, NoteInfo, NotesOverview,
    ProjectContext, ProjectId, ProjectSkill, Request, Response, WorkFolder,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const HEAD_HEIGHT: f32 = 44.;
const NOTE_HEIGHT: f32 = 54.;
const GONE_HEIGHT: f32 = 42.;
const PROBLEM_HEIGHT: f32 = 50.;
const PROBLEM_LINES: usize = 2;
/// What a note is called, at the longest.
const NAME_CHARACTERS: usize = 200;

/// What a tile takes, with the room around it.
const TILE_WIDTH: f32 = 88.;
const TILE_HEIGHT: f32 = 104.;
/// One that agents have, with their logos.
const AGENTS_TILE_HEIGHT: f32 = 124.;
/// So many of those at first: a long list of skills would push the folders and notes far down.
const MOST_OF_AGENTS: usize = 18;
const TITLE_HEIGHT: f32 = 40.;
const SHEET_HEIGHT: f32 = 158.;
/// As much of the instructions as the sheet has room for, and more.
const SHEET_CHARACTERS: usize = 600;
const SHEET_LINES: usize = 4;
/// So long a folder that was taken out can be had back.
const UNDO: Duration = Duration::from_secs(8);

/// By what the list is in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Order {
    Name,
    #[default]
    Edited,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    Everything,
    Tools,
    Skills,
    Folders,
    Notes,
}

impl Filter {
    const ALL: [(Self, &str); 5] = [
        (Self::Everything, "Everything"),
        (Self::Tools, "Tools"),
        (Self::Skills, "Skills"),
        (Self::Folders, "Folders"),
        (Self::Notes, "Notes"),
    ];

    fn has(self, kind: Self) -> bool {
        self == Self::Everything || self == kind
    }
}

/// A picture with its name, by its place in the project's list of such.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tile {
    /// A plugin, or a tool of the person's own.
    Kit(usize),
    Skill(usize),
    /// The last one: where more comes from.
    Marketplace,
}

/// What was taken out, while it can be had back.
struct Removed {
    id: u64,
    name: String,
    /// What brings it back.
    back: Change,
    /// Its place among the folders and notes. `None`: it had a picture.
    at: Option<usize>,
    _over: Task<()>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    /// What is wrong with what the person gave the project.
    Problem(String),
    /// The person's words for every chat, as much as fits.
    Instructions,
    Title(&'static str),
    /// Tools and skills beside each other.
    Tiles(Vec<Tile>),
    /// "From your agents". Press it for the settings that have all of it.
    AgentsTitle,
    /// Those, by their place among [`Items`].
    AgentsTiles(Vec<usize>),
    /// So many more of them.
    MoreOfAgents(usize),
    /// "Name" and "Edited".
    Head,
    /// One that was begun and has no name yet.
    New,
    Note(NoteInfo),
    Folder(Folder),
    /// What was taken out last, by its name.
    Removed(u64, String),
    /// So many were deleted. Press it for them.
    Gone(usize),
    GoneNote(GoneNote),
    Nothing(&'static str),
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Instructions => SHEET_HEIGHT,
            Self::Title(_) | Self::AgentsTitle => TITLE_HEIGHT,
            Self::AgentsTiles(_) => AGENTS_TILE_HEIGHT,
            Self::Tiles(_) => TILE_HEIGHT,
            Self::Head | Self::Nothing(_) => HEAD_HEIGHT,
            Self::Problem(_) => PROBLEM_HEIGHT,
            Self::New | Self::Note(_) | Self::Folder(_) | Self::GoneNote(_) => NOTE_HEIGHT,
            Self::Gone(_) | Self::Removed(..) | Self::MoreOfAgents(_) => GONE_HEIGHT,
        }
    }

    /// Those of the list, which keep their places under the pointer.
    fn key(&self) -> Option<(bool, &str)> {
        match self {
            Self::Note(note) => Some((true, &note.file)),
            Self::Folder(folder) => Some((false, &folder.of.path)),
            _ => None,
        }
    }
}

/// One of the folders the project works in.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Folder {
    pub(super) of: WorkFolder,
    is_missing: bool,
    changed_at_ms: Option<i64>,
}

/// What the rows are made of.
struct Shows<'a> {
    notes: &'a NotesOverview,
    /// `None`: the engine hasn't said yet.
    given: Option<&'a ProjectContext>,
    folders: &'a [Folder],
    kit: &'a [Rc<Kit>],
    /// What comes from the person's agents.
    agents: &'a [Item],
    /// However many there are.
    shows_all_of_agents: bool,
    /// The project was put away.
    is_away: bool,
    problem: Option<String>,
    order: Order,
    filter: Filter,
    /// What the person looks for, in small letters.
    words: &'a str,
    has_new: bool,
    /// The deleted ones, folded or not. `None`: they aren't shown.
    gone: Option<bool>,
    /// So many tiles fit beside each other.
    across: usize,
}

impl Shows<'_> {
    fn rows(&self) -> Vec<Row> {
        let is_meant = |name: &str| name.to_lowercase().contains(self.words);
        // (What it says of itself counts too.)
        let says = |name: &str, line: &str| is_meant(name) || is_meant(line);
        let is_searched = !self.words.is_empty();
        let mut rows = Vec::new();
        rows.extend(self.problem.clone().map(Row::Problem));
        if self.given.is_some() && self.filter == Filter::Everything && !is_searched {
            rows.push(Row::Instructions);
        }
        let of = |kind: Filter| self.given.filter(|_| self.filter.has(kind)).into_iter();
        let kit = of(Filter::Tools).flat_map(|_| self.kit.iter().enumerate());
        let kit = kit.filter(|(_, kit)| is_meant(kit.name()));
        let skills = of(Filter::Skills).flat_map(|given| given.skills.iter().enumerate());
        let skills = skills.filter(|(_, skill)| says(&skill.name, &skill.description));
        let has_market = self.given.is_some()
            && !self.is_away
            && !is_searched
            && (self.filter.has(Filter::Tools) || self.filter.has(Filter::Skills));
        let tiles: Vec<Tile> = (kit.map(|(ix, _)| Tile::Kit(ix)))
            .chain(skills.map(|(ix, _)| Tile::Skill(ix)))
            .chain(has_market.then_some(Tile::Marketplace))
            .collect();
        if !tiles.is_empty() {
            rows.push(Row::Title("Only in this project"));
            let lines = tiles.chunks(self.across.max(1));
            rows.extend(lines.map(|line| Row::Tiles(line.to_vec())));
        }
        let of_agents = self.given.is_some().then_some(self.agents);
        let of_agents = of_agents
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, item)| {
                let kind = match item.group {
                    Group::Plugin => Filter::Tools,
                    Group::Skill => Filter::Skills,
                };
                self.filter.has(kind) && is_meant(&item.name)
            });
        let of_agents: Vec<usize> = of_agents.map(|(ix, _)| ix).collect();
        if !of_agents.is_empty() {
            rows.push(Row::AgentsTitle);
            // (Never "Show 1 more".)
            let is_all =
                self.shows_all_of_agents || is_searched || of_agents.len() <= MOST_OF_AGENTS + 1;
            let most = if is_all {
                of_agents.len()
            } else {
                MOST_OF_AGENTS
            };
            let lines = of_agents[..most].chunks(self.across.max(1));
            rows.extend(lines.map(|line| Row::AgentsTiles(line.to_vec())));
            let more = of_agents.len() - most;
            rows.extend((more > 0).then_some(Row::MoreOfAgents(more)));
        }
        let has_pictures = !tiles.is_empty() || !of_agents.is_empty();
        let mut listed: Vec<(&str, i64, Row)> = Vec::new();
        if self.filter.has(Filter::Notes) {
            let notes = self.notes.notes.iter();
            let notes = notes.filter(|note| says(&note.name, &note.description));
            listed.extend(notes.map(|note| {
                let at = note.at_ms.unwrap_or_default();
                (note.name.as_str(), at, Row::Note(note.clone()))
            }));
        }
        if self.filter.has(Filter::Folders) {
            listed.extend(self.folders.iter().filter_map(|folder| {
                let name = last_part(&folder.of.path);
                let at = folder.changed_at_ms.unwrap_or(i64::MIN);
                is_meant(name).then(|| (name, at, Row::Folder(folder.clone())))
            }));
        }
        match self.order {
            Order::Name => listed.sort_by_cached_key(|(name, ..)| in_order(name)),
            Order::Edited => listed.sort_by_key(|(_, at, _)| std::cmp::Reverse(*at)),
        }
        let has_new = self.has_new && self.filter.has(Filter::Notes) && !is_searched;
        if !listed.is_empty() || has_new {
            rows.push(Row::Head);
            rows.extend(has_new.then_some(Row::New));
            rows.extend(listed.into_iter().map(|(_, _, row)| row));
        } else if is_searched {
            rows.extend((!has_pictures).then_some(Row::Nothing("Nothing here by that name.")));
        } else {
            rows.push(Row::Nothing(match self.filter {
                Filter::Everything => "No folders or notes yet.",
                Filter::Folders => "No folders yet.",
                Filter::Notes => "No notes yet.",
                Filter::Tools | Filter::Skills if has_pictures => return rows,
                Filter::Tools => "No tools.",
                Filter::Skills => "No skills.",
            }));
        }
        let gone = &self.notes.gone;
        if !gone.is_empty() && self.filter.has(Filter::Notes) && !is_searched {
            rows.extend(self.gone.map(|_| Row::Gone(gone.len())));
            if self.gone == Some(true) {
                rows.extend(gone.iter().cloned().map(Row::GoneNote));
            }
        }
        rows
    }
}

pub(crate) struct ContextView {
    pub(super) store: Entity<AppStore>,
    project: ProjectId,
    /// `None` until the engine said.
    pub(super) notes: Option<NotesOverview>,
    asking: Asking,
    /// The engine was there when it was looked at last.
    was_connected: bool,
    /// The project was put away then.
    was_away: bool,
    problem: Option<SharedString>,
    pub(super) given: Entity<Given>,
    /// What the person's agents have for every chat.
    pub(super) agents: Items,
    shows_all_of_agents: bool,
    /// The one whose switches are open.
    pub(super) card: Option<Item>,
    pub(super) folders: Vec<Folder>,
    removed: Vec<Removed>,
    /// So many were taken out until now.
    took_out: u64,
    /// The note whose name is typed over.
    pub(super) renaming: Option<Renaming>,
    filter: Filter,
    /// What the person looks for.
    pub(super) search: Option<(Entity<InputState>, Subscription)>,
    /// As wide as it was drawn last, and how many tiles that has room for.
    width: Rc<Cell<f32>>,
    across: usize,
    pub(super) rows: Vec<Row>,
    sizes: Rc<Vec<Size<Pixels>>>,
    order: Order,
    shows_gone: bool,
    /// The pointer is over the list: every row keeps its place, so that a press gets the one it was meant for.
    /// It is there while the list is drawn: gone from the screen, the list hears nothing of the pointer.
    pointer: WeakEntity<bool>,
    /// The note that has the list's place, and those that were left with something not saved. A new one has no file.
    open: Option<Option<String>>,
    forms: HashMap<Option<String>, (Entity<NoteForm>, Subscription)>,
    /// The list has the keyboard: where the arrows are in it is `marked`.
    pub(super) focus: FocusHandle,
    pub(super) marked: Marked,
    pub(super) scroll: VirtualListScrollHandle,
    _subs: [Subscription; 6],
}

impl ContextView {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let given = cx.new(|cx| Given::new(store.clone(), project.clone(), cx));
        let pictures = plugin_pictures::of(&store, cx);
        let board = agent_plugins::of(&store, cx);
        items::look(&board, cx);
        let subs = [
            cx.observe(&board, |this, board, cx| {
                let agents = items::of(board.read(cx));
                if this.agents != agents {
                    // (One that is gone takes its switches along.)
                    this.card = this
                        .card
                        .take()
                        .filter(|card| agents.all.iter().any(|item| item.is(card)));
                    this.agents = agents;
                    this.list(cx);
                    cx.notify();
                }
            }),
            cx.observe(&pictures, |_, _, cx| cx.notify()),
            cx.observe(&given, |this, _, cx| {
                this.list(cx);
                cx.notify();
            }),
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::NotesChanged { project_id } = event
                    && *project_id == this.project
                {
                    this.ask(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.ask(cx);
                    this.looks_at_folders(cx);
                }
                this.was_connected = is_connected;
                this.follow_folders(cx);
                let is_away = At::of(&this.project, store.read(cx)).is_away;
                if std::mem::replace(&mut this.was_away, is_away) != is_away {
                    this.list(cx);
                    cx.notify();
                }
            }),
            // The person may have put a folder back, or changed something in one.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.looks_at_folders(cx);
                    items::look(&agent_plugins::of(&this.store, cx), cx);
                }
            }),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            was_away: At::of(&project, store.read(cx)).is_away,
            store,
            project,
            notes: None,
            asking: Asking::default(),
            problem: None,
            given,
            agents: items::of(board.read(cx)),
            shows_all_of_agents: false,
            card: None,
            folders: Vec::new(),
            removed: Vec::new(),
            took_out: 0,
            renaming: None,
            filter: Filter::default(),
            search: None,
            width: Rc::default(),
            across: 1,
            rows: Vec::new(),
            sizes: Rc::default(),
            order: Order::default(),
            shows_gone: false,
            pointer: WeakEntity::new_invalid(),
            open: None,
            forms: HashMap::new(),
            focus: cx.focus_handle().tab_stop(true),
            marked: Marked::default(),
            scroll: VirtualListScrollHandle::new(),
            _subs: subs,
        };
        this.ask(cx);
        this.looks_at_folders(cx);
        this.follow_folders(cx);
        this
    }

    /// Whether they are there, and what changed last.
    fn looks_at_folders(&self, cx: &mut Context<Self>) {
        let (store, project) = (self.store.clone(), self.project.clone());
        // (This may come from the store's own news.)
        cx.defer(move |cx| store.update(cx, |store, cx| store.look_at_folders(&project, cx)));
    }

    fn follow_folders(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let folders = store.project(&self.project).map(|p| &p.folders);
        let folders = folders.into_iter().flatten().map(|folder| Folder {
            is_missing: store.is_folder_missing(&folder.path),
            changed_at_ms: store.folder_changed_at(&folder.path),
            of: folder.clone(),
        });
        let folders: Vec<_> = folders.collect();
        if folders != self.folders {
            self.folders = folders;
            self.list(cx);
            cx.notify();
            let (store, project) = (self.store.clone(), self.project.clone());
            cx.defer(move |cx| {
                store.update(cx, |store, cx| store.look_at_new_folders(&project, cx));
            });
        }
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.asking.begins() {
            let project_id = self.project.clone();
            let store = self.store.clone();
            request_in(
                &store,
                Request::ListNotes { project_id },
                cx,
                |this, answer, cx| {
                    this.got(answer, cx);
                    if this.asking.ends() {
                        this.ask(cx);
                    }
                },
            );
        }
    }

    pub(super) fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::Notes { notes }) => {
                self.notes = Some(notes);
                self.problem = None;
                self.list(cx);
                self.tell_forms(cx);
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    fn list(&mut self, cx: &gpui_kit::App) {
        let Some(notes) = &self.notes else { return };
        let words = self
            .search
            .as_ref()
            .map(|(words, _)| words.read(cx).value());
        let words = words.map(|words| words.trim().to_lowercase());
        let shows = Shows {
            notes,
            given: self.given.read(cx).context.as_ref(),
            folders: &self.folders,
            kit: &self.given.read(cx).kit,
            agents: &self.agents.all,
            shows_all_of_agents: self.shows_all_of_agents,
            is_away: At::of(&self.project, self.store.read(cx)).is_away,
            problem: self.given.read(cx).said(),
            order: self.order,
            filter: self.filter,
            words: words.as_deref().unwrap_or_default(),
            // (While it is open the list isn't there.)
            has_new: self.forms.contains_key(&None),
            gone: crate::theme::extras(cx).then_some(self.shows_gone),
            across: self.across,
        };
        let mut new = shows.rows();
        let pointer = self.pointer.upgrade();
        if pointer.is_some_and(|is_over| *is_over.read(cx)) {
            let places: HashMap<_, _> = (self.rows.iter().filter_map(Row::key)).zip(0..).collect();
            let from = new.iter().position(|row| row.key().is_some());
            let count = new.iter().filter(|row| row.key().is_some()).count();
            if let Some(from) = from {
                // Those that came meanwhile stand under the others.
                new[from..from + count].sort_by_key(|row| {
                    let place = row.key().and_then(|key| places.get(&key).copied());
                    place.unwrap_or(usize::MAX)
                });
            }
        }
        let had_pictures = self.removed.iter().filter(|gone| gone.at.is_none());
        for gone in had_pictures.filter(|_| self.filter.has(Filter::Tools)) {
            let is_over =
                |row: &Row| matches!(row, Row::Title(_) | Row::Tiles(_) | Row::Removed(..));
            let over = new.iter().rposition(is_over);
            let over = over.or_else(|| new.iter().rposition(|row| *row == Row::Instructions));
            let line = Row::Removed(gone.id, gone.name.clone());
            new.insert(over.map_or(0, |at| at + 1), line);
        }
        for gone in &self.removed {
            let Some(at) = (gone.at.as_ref()).filter(|_| self.filter.has(Filter::Folders)) else {
                continue;
            };
            let is_listed = |row: &Row| row.key().is_some();
            let from = new.iter().position(is_listed);
            let from = from.or_else(|| new.iter().position(|row| matches!(row, Row::Nothing(_))));
            let from = from.unwrap_or(new.len());
            let count = new.iter().filter(|row| is_listed(row)).count();
            let line = Row::Removed(gone.id, gone.name.clone());
            new.insert(from + at.min(&count), line);
        }
        self.rows = new;
        let sizes = self.rows.iter().map(|row| size(px(0.), px(row.height())));
        self.sizes = Rc::new(sizes.collect());
    }
}

impl ContextView {
    /// The notes that are open, or were left with something not saved, hear what became of them.
    fn tell_forms(&mut self, cx: &mut Context<Self>) {
        let Some(notes) = &self.notes else { return };
        for (file, (form, _)) in &self.forms {
            let Some(file) = file else { continue };
            let there = notes.notes.iter().find(|note| note.file == *file);
            let there = there.cloned();
            form.update(cx, |form, cx| form.hears(there, cx));
        }
    }

    pub(crate) fn open(
        &mut self,
        note: Option<NoteInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = note.as_ref().map(|note| note.file.clone());
        if !self.forms.contains_key(&file) {
            let (store, project) = (self.store.clone(), self.project.clone());
            let form = cx.new(|cx| NoteForm::new(store, project, note, window, cx));
            let sub = cx.subscribe_in(&form, window, |this, form, event, window, cx| {
                this.heard(form, event, cx);
                // The next key isn't for what stands behind it (a request that waits).
                if this.open.is_none() && window.last_input_was_keyboard() {
                    this.focus.focus(window, cx);
                }
            });
            self.forms.insert(file.clone(), (form, sub));
        }
        self.forms[&file]
            .0
            .update(cx, |form, cx| form.focus(window, cx));
        self.open = Some(file);
        cx.notify();
    }

    fn heard(&mut self, form: &Entity<NoteForm>, event: &NoteEvent, cx: &mut Context<Self>) {
        let Some(key) = (self.forms.iter())
            .find(|(_, (there, _))| there == form)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        let is_open = self.open.as_ref() == Some(&key);
        match event {
            NoteEvent::Left { is_saved } => {
                if *is_saved {
                    self.forms.remove(&key);
                }
                if is_open {
                    self.open = None;
                }
            }
            NoteEvent::Named { file } => {
                let file = Some(file.clone());
                if let Some(form) = self.forms.remove(&key) {
                    self.forms.insert(file.clone(), form);
                }
                if is_open {
                    self.open = Some(file);
                }
            }
        }
        self.list(cx);
        cx.notify();
    }

    fn delete(&mut self, note: &NoteInfo, cx: &mut Context<Self>) {
        let (store, project) = (self.store.clone(), self.project.clone());
        let (file, name) = (note.file.clone(), note.name.clone());
        let key = Some(file.clone());
        note_menu::send_delete(&store, &project, file, name, cx, move |this, answer, cx| {
            if answer.is_ok() {
                // What was written in it and not saved waits for it to be put back.
                let is_changed = |(form, _): &(Entity<NoteForm>, _)| form.read(cx).is_changed(cx);
                if !this.forms.get(&key).is_some_and(is_changed) {
                    this.forms.remove(&key);
                }
            }
            this.changed(answer, cx);
        });
    }

    pub(super) fn act_on_note(
        &mut self,
        act: note_menu::Act,
        note: &NoteInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = note.file.clone();
        match act {
            note_menu::Act::Open => self.open(Some(note.clone()), window, cx),
            note_menu::Act::PutBack(version) => {
                let (store, project) = (self.store.clone(), self.project.clone());
                note_menu::send_put_back(&store, &project, file, version, cx, Self::changed);
            }
            note_menu::Act::Show(file) => cx.reveal_path(&file),
            // (Its form has what was begun in it, and its name too.)
            note_menu::Act::Rename if self.forms.contains_key(&Some(file.clone())) => {
                self.open(Some(note.clone()), window, cx);
            }
            note_menu::Act::Rename => note_menu::rename_in_place(self, note, 15., window, cx),
            note_menu::Act::Delete => self.delete(note, cx),
        }
    }

    fn put_back(&mut self, file: String, version: String, cx: &mut Context<Self>) {
        let request = Request::RestoreNote {
            project_id: self.project.clone(),
            file,
            version,
        };
        self.change(request, cx, |_, _| {});
    }

    fn change(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            if answer.is_ok() {
                then(this, cx);
            }
            this.changed(answer, cx);
        });
    }

    fn changed(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            // (The event brings the list too. This is for the one that asked, right away.)
            Ok(answer @ Response::Notes { .. }) => self.got(Ok(answer), cx),
            Ok(Response::Note { note, .. }) => {
                self.marked.is_called(note.file);
                self.ask(cx);
            }
            Ok(_) => self.ask(cx),
            Err(err) => {
                (self.store).update(cx, |store, cx| store.fail(err.message, cx));
            }
        }
    }

    fn row(&self, ix: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        match &self.rows[ix] {
            Row::Problem(problem) => {
                let place = div().size_full().px(px(9.)).text_sm();
                #[cfg(all(test, feature = "test-support"))]
                let place = place.debug_selector(|| "what is wrong with it".into());
                let said = div().text_color(p.danger).line_clamp(PROBLEM_LINES);
                let said = said.child(problem.clone()).id("problem");
                let whole: SharedString = problem.clone().into();
                let said = said.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx)
                });
                place.child(said).into_any_element()
            }
            Row::Instructions => {
                let sheet = self.sheet(p, cx);
                let sheet = self.with_mark(Spot::Instructions, "Instructions", sheet, p, cx);
                sheet.w_full().into_any_element()
            }
            Row::Title(title) => div()
                .size_full()
                .px(px(9.))
                .pt(px(14.))
                .text_sm()
                .text_color(p.muted_foreground)
                .child(*title)
                .into_any_element(),
            Row::Tiles(tiles) => {
                let has = self.given.read(cx);
                let kit = has.kit.clone();
                let Some(given) = has.context.clone() else {
                    return div().into_any_element();
                };
                let mut one = |tile: &Tile| {
                    let (spot, name, tile) = match tile {
                        Tile::Kit(ix) => {
                            let kit = kit.get(*ix)?;
                            let spot = Spot::Kit(kit.id().to_owned());
                            (spot, kit.name().to_owned(), self.kit(kit, p, cx))
                        }
                        Tile::Skill(ix) => {
                            let skill = given.skills.get(*ix)?;
                            let spot = Spot::Skill(skill.id.clone());
                            (spot, name_of(skill), self.skill(skill, p, cx))
                        }
                        Tile::Marketplace => {
                            (Spot::Marketplace, "Marketplace".into(), self.market(p, cx))
                        }
                    };
                    Some(self.with_mark(spot, name, tile, p, cx).flex_none())
                };
                let tiles: Vec<_> = tiles.iter().filter_map(&mut one).collect();
                h_flex()
                    .size_full()
                    .items_start()
                    .children(tiles)
                    .into_any_element()
            }
            Row::AgentsTitle => self.agents_title(p, cx),
            Row::AgentsTiles(tiles) => {
                let tiles = tiles.iter().filter_map(|ix| self.agents.all.get(*ix));
                let mut one = |item: &Item| {
                    let (spot, tile) = (Spot::of_agents(item), self.of_agents(item, p, cx));
                    self.with_mark(spot, item.name.clone(), tile, p, cx)
                        .flex_none()
                };
                let tiles: Vec<_> = tiles.map(&mut one).collect();
                (h_flex().size_full().items_start())
                    .children(tiles)
                    .into_any_element()
            }
            Row::MoreOfAgents(count) => {
                let more = buttons::bare("more-of-agents")
                    .low()
                    .debug_selector(|| "more of agents".into())
                    .label(format!("Show {count} more"));
                let more =
                    more.on_click(cx.listener(|this, _, _, cx| this.show_more_of_agents(cx)));
                let more = h_flex().h_full().items_center().px(px(4.)).child(more);
                let more = more.into_any_element();
                (h_flex().size_full().items_center())
                    .child(self.with_mark(
                        Spot::MoreOfAgents,
                        format!("Show {count} more"),
                        more,
                        p,
                        cx,
                    ))
                    .into_any_element()
            }
            Row::Nothing(words) => h_flex()
                .size_full()
                .px(px(9.))
                .items_center()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(*words)
                .into_any_element(),
            Row::Folder(folder) => {
                let spot = Spot::Folder(folder.of.path.clone());
                let row = self.folder(folder, p, cx);
                let name = folder_name(&folder.of.path);
                let row = self.with_mark(spot, name, row, p, cx);
                row.w_full().into_any_element()
            }
            Row::Removed(id, name) => {
                let id = *id;
                let undo = buttons::bare(("undo-folder", id as usize)).low();
                #[cfg(all(test, feature = "test-support"))]
                let undo = undo.debug_selector(|| "undo folder".into());
                h_flex()
                    .size_full()
                    .px(px(9.))
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(div().min_w_0().truncate().child(format!("Removed {name}")))
                    .child(
                        undo.label("Undo")
                            .on_click(cx.listener(move |this, _, _, cx| this.undo(id, cx))),
                    )
                    .into_any_element()
            }
            Row::Head => self.head(p, cx),
            Row::New => {
                let (icon, under) = (IconName::FileText, "Not saved yet");
                let row = self.line("new".into(), icon, "New note", under, p);
                let row = row
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .says_quietly("New note, not saved yet")
                    .on_click(cx.listener(|this, _, window, cx| this.open(None, window, cx)));
                let row = row.into_any_element();
                let row = self.with_mark(Spot::NewNote, "New note", row, p, cx);
                row.w_full().into_any_element()
            }
            Row::Note(note) => {
                let row = self.note(note, p, cx);
                let spot = Spot::Note(note.file.clone());
                let row = self.with_mark(spot, note.name.clone(), row, p, cx);
                row.w_full().into_any_element()
            }
            Row::Gone(count) => {
                let line = h_flex().id("gone");
                #[cfg(all(test, feature = "test-support"))]
                let line = line.debug_selector(|| "deleted notes".into());
                line.h(px(34.))
                    .mt(px(8.))
                    .px(px(9.))
                    .gap_1()
                    .items_center()
                    .rounded(px(aere_ink::Corners::Row.radius()))
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .unfolds(format!("{count} deleted"), self.shows_gone)
                    .child(format!("{count} deleted"))
                    .child(crate::items::chevron(self.shows_gone))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shows_gone = !this.shows_gone;
                        this.list(cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::GoneNote(gone) => self.gone(gone, p, cx),
        }
    }

    fn head(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let by = |id: &'static str, words: &'static str, order: Order| {
            let is_on = self.order == order;
            // (Which way it goes from here: A is on top, and so is the newest.)
            let arrow = match order {
                Order::Name => IconName::ArrowUp,
                Order::Edited => IconName::ArrowDown,
            };
            let button = h_flex();
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(|| id.into());
            button
                .id(id)
                .gap_1()
                .items_center()
                .cursor_pointer()
                .when(is_on, |d| d.text_color(p.foreground))
                .hover(|d| d.text_color(p.foreground))
                .says(format!("Sort by {}", words.to_lowercase()))
                .picked(is_on)
                .child(words)
                .when(is_on, |d| d.child(Icon::new(arrow).xsmall()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.order = order;
                    // (No row keeps its place now.)
                    this.rows.clear();
                    this.list(cx);
                    cx.notify();
                }))
        };
        h_flex()
            .size_full()
            .px(px(9.))
            .gap(px(12.))
            .items_center()
            .text_sm()
            .text_color(p.muted_foreground)
            .child(by("by-name", "Name", Order::Name))
            .child(div().flex_1())
            .child(by("by-edited", "Edited", Order::Edited))
            .into_any_element()
    }

    /// What is over the list: what adds to it, looks in it and shows less of it.
    fn top(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let named = |name: &'static str, button: Button| {
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(move || name.into());
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = name;
            button
        };
        let project = self.store.read(cx).project(&self.project);
        let is_away = project.is_some_and(|project| project.is_archived);
        let view = cx.weak_entity();
        let add = named("add context", buttons::glyph("add-context"))
            .icon(IconName::Plus)
            .tip("Add")
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                let item = |words: &'static str, icon: IconName, what: Filter| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(words).icon(icon);
                    item.on_click(move |_, window, cx| {
                        _ = view.update(cx, |view, cx| view.add(what, window, cx));
                    })
                };
                let market = PopupMenuItem::new("Marketplace…").icon(IconName::Store);
                let opens = view.clone();
                let market = market.on_click(move |_, window, cx| {
                    _ = opens.update(cx, |view, cx| view.open_market(window, cx));
                });
                menu.item(market)
                    .separator()
                    .item(item("Folder…", IconName::Folder, Filter::Folders))
                    .item(item("Note", IconName::FileText, Filter::Notes))
                    .separator()
                    .item(item("Your Own Tool…", IconName::Plug, Filter::Tools))
                    .item(item("Skill Folder…", IconName::BookOpen, Filter::Skills))
            });
        let (view, filter) = (cx.weak_entity(), self.filter);
        let less = named("filter context", buttons::glyph("filter-context"))
            .icon(IconName::ListFilter)
            .selected(filter != Filter::Everything)
            .tip("Show")
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
                for (what, words) in Filter::ALL {
                    let view = view.clone();
                    let item = PopupMenuItem::new(words).checked(what == filter);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        _ = view.update(cx, |view, cx| view.shows(what, cx));
                    }));
                }
                menu
            });
        let look = named("search context", buttons::glyph("search-context"));
        let look = match self.search {
            Some(_) => look.icon(IconName::X).tip("Close"),
            None => look.icon(IconName::Search).tip("Search"),
        };
        h_flex()
            .h(px(48.))
            .flex_none()
            .pl(px(20.))
            .pr(px(14.))
            .gap(px(2.))
            .items_center()
            .child(div().flex_1().min_w_0().map(|d| {
                match &self.search {
                    Some((words, _)) => d
                        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                            cx.stop_propagation();
                            this.leaves_search(window, cx);
                        }))
                        .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                            cx.stop_propagation();
                            this.enters_list(window, cx);
                        }))
                        .child(Input::new(words).appearance(false).small()),
                    None => d
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child("Context"),
                }
            }))
            .children((!is_away).then_some(add))
            .child(look.on_click(cx.listener(|this, _, window, cx| this.look(window, cx))))
            .child(less)
    }

    fn add(&mut self, what: Filter, window: &mut Window, cx: &mut Context<Self>) {
        if what == Filter::Notes {
            self.open(None, window, cx);
            return;
        }
        if what == Filter::Tools {
            shared::open_add_card(&self.store, &self.project, window, cx);
            return;
        }
        let given = self.given.clone();
        let store = self.store.clone();
        let asks = (what == Filter::Skills).then_some(super::given::PICK_SKILL);
        pick_folder(&self.store, asks, window, cx, move |path, cx| {
            if what != Filter::Skills {
                let change = FolderChange::Add { path };
                return given.update(cx, |given, cx| given.change(change, cx, says(store)));
            }
            let had: Vec<_> = (given.read(cx).skills().iter())
                .map(|skill| skill.id.clone())
                .collect();
            let of = given.clone();
            let then = move |problem: Option<SharedString>, cx: &mut gpui_kit::App| {
                if problem.is_some() {
                    return says(store)(problem, cx);
                }
                // (The list is being taken in.)
                cx.defer(move |cx| {
                    let skills = of.read(cx).skills();
                    let new = skills.iter().find(|skill| !had.contains(&skill.id));
                    let name = new.map(|skill| tools::called(&skill.name));
                    if let Some(name) = name {
                        let said = format!("Added {name} to this project.");
                        store.update(cx, |_, cx| tools::says(said, cx));
                    }
                });
            };
            let change = ContextChange::AddSkill { path };
            given.update(cx, |given, cx| given.change(change, cx, then));
        });
    }

    fn shows(&mut self, what: Filter, cx: &mut Context<Self>) {
        self.filter = what;
        self.rows.clear();
        self.list(cx);
        cx.notify();
    }

    /// The field to look for something comes, or goes.
    pub(super) fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = match self.search.take() {
            Some(_) => None,
            None => {
                let words = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
                words.update(cx, |words, cx| words.focus(window, cx));
                let sub = cx.subscribe(&words, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.list(cx);
                        cx.notify();
                    }
                });
                Some((words, sub))
            }
        };
        self.list(cx);
        cx.notify();
    }

    pub(super) fn is_put_away(&self, cx: &App) -> bool {
        At::of(&self.project, self.store.read(cx)).is_away
    }

    pub(super) fn show_more_of_agents(&mut self, cx: &mut Context<Self>) {
        self.shows_all_of_agents = true;
        self.list(cx);
        cx.notify();
    }

    pub(super) fn open_instructions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (store, project) = (self.store.clone(), self.project.clone());
        project_card::write_instructions(store, project, window, cx);
    }

    /// (What it needs is said where it is changed.)
    pub(super) fn open_kit(&mut self, kit: &Kit, window: &mut Window, cx: &mut Context<Self>) {
        match kit.look().is_bad {
            _ if self.is_put_away(cx) => {}
            true => self.edit(Page::Tools, window, cx),
            false => self.act(Act::Edit, kit, window, cx),
        }
    }

    /// (What is wrong with it is said where it is changed.)
    pub(super) fn open_skill(
        &mut self,
        skill: &ProjectSkill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_elsewhere = At::of(&self.project, self.store.read(cx)).is_elsewhere;
        match skill.problem.is_some() || is_elsewhere {
            true => self.edit(Page::Tools, window, cx),
            false => super::given::open_skill(skill, cx),
        }
    }

    /// To where the instructions and skills are changed.
    fn edit(&self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        project_card::show(self.store.clone(), self.project.clone(), page, window, cx);
    }

    pub(super) fn open_market(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        market::open(&self.store, &self.project, window, cx);
    }

    pub(super) fn act(&mut self, act: Act, kit: &Kit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = kit.change(act) else {
            let is_new = !self.given.read(cx).checking.contains(kit.id());
            // (A plugin's check says so by itself.)
            if let Kit::Tool(tool) = kit
                && act == Act::Check
                && is_new
            {
                tools::says_checking(&self.store, &tool.name, cx);
            }
            (self.given).update(cx, |given, cx| given.act(act, kit, window, cx));
            return;
        };
        if act == Act::Remove {
            self.take_out(change, kit.back(), kit.look().name, None, cx);
            return;
        }
        let store = self.store.clone();
        (self.given).update(cx, |given, cx| given.change(change, cx, says(store)));
    }

    pub(super) fn take_out_instructions(&mut self, cx: &mut Context<Self>) {
        let given = self.given.read(cx).context.as_ref();
        let Some(text) = given.map(|given| given.instructions.clone()) else {
            return;
        };
        let change = ContextChange::Instructions {
            text: String::new(),
            over: text.clone(),
        };
        let back = ContextChange::Instructions {
            text,
            over: String::new(),
        };
        self.take_out(change, back, "the project’s instructions".into(), None, cx);
    }

    pub(super) fn act_on_folder(
        &mut self,
        act: folders::Act,
        folder: &WorkFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = folder.path.clone();
        let (given, store) = (self.given.clone(), self.store.clone());
        match act {
            folders::Act::Show => cx.reveal_path(&PathBuf::from(path)),
            folders::Act::Locate => {
                pick_folder(&self.store, Some(LOCATE), window, cx, move |now, cx| {
                    let change = FolderChange::Locate { path, now };
                    given.update(cx, |given, cx| given.change(change, cx, says(store)));
                });
            }
            folders::Act::Copies(own_copy) => {
                let change = FolderChange::Copies { path, own_copy };
                given.update(cx, |given, cx| given.change(change, cx, says(store)));
            }
            folders::Act::Remove => self.take_out_folder(folder, cx),
        }
    }

    /// Folders from the file manager, dropped anywhere on the tab.
    fn drops(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        for path in paths.iter().filter(|path| path.is_dir()) {
            let path = path.to_string_lossy().into_owned();
            let store = self.store.clone();
            let change = FolderChange::Add { path };
            (self.given).update(cx, |given, cx| given.change(change, cx, says(store)));
        }
    }

    fn take_out_folder(&mut self, folder: &WorkFolder, cx: &mut Context<Self>) {
        let path = folder.path.clone();
        let mut listed = self.rows.iter().filter_map(Row::key);
        let at = listed.position(|key| key == (false, &*path));
        let name = folder_name(&path);
        let place = self.folders.iter().position(|one| one.of.path == path);
        let back = FolderChange::PutBack {
            folder: folder.clone(),
            at: place.unwrap_or_default(),
        };
        let change = FolderChange::Remove { path };
        self.take_out(change, back, name, Some(at.unwrap_or_default()), cx);
    }

    pub(super) fn take_out(
        &mut self,
        change: impl Into<Change>,
        back: impl Into<Change>,
        name: String,
        at: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let back = back.into();
        let (view, store) = (cx.weak_entity(), self.store.clone());
        self.given.update(cx, |given, cx| {
            given.change(change, cx, move |problem, cx| {
                if problem.is_some() {
                    says(store)(problem, cx);
                    return;
                }
                cx.defer(move |cx| {
                    _ = view.update(cx, |this, cx| this.is_out(name, back, at, cx));
                });
            });
        });
    }

    fn is_out(&mut self, name: String, back: Change, at: Option<usize>, cx: &mut Context<Self>) {
        self.took_out += 1;
        let id = self.took_out;
        let over = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO).await;
            _ = this.update(cx, |this, cx| {
                this.removed.retain(|gone| gone.id != id);
                this.list(cx);
                cx.notify();
            });
        });
        self.removed.push(Removed {
            id,
            name,
            back,
            at,
            _over: over,
        });
        self.list(cx);
        cx.notify();
    }

    fn undo(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.removed.iter().position(|gone| gone.id == id) else {
            return;
        };
        let gone = self.removed.remove(at);
        let (view, store) = (cx.weak_entity(), self.store.clone());
        let change = gone.back.clone();
        self.given.update(cx, |given, cx| {
            given.change(change, cx, move |problem, cx| {
                let is_back = problem.is_none();
                says(store)(problem, cx);
                // The engine may be away for a moment.
                if !is_back {
                    cx.defer(move |cx| {
                        _ = view.update(cx, |this, cx| {
                            this.is_out(gone.name, gone.back, gone.at, cx)
                        });
                    });
                }
            });
        });
        self.list(cx);
        cx.notify();
    }

    /// The person's words, on a sheet that goes on under the edge.
    fn sheet(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let given = self.given.read(cx);
        let words = given.context.as_ref().map(|given| &given.instructions);
        let words: String = words.map_or_else(String::new, |words| {
            let lines = words.lines().filter(|line| !line.trim().is_empty());
            let lines: Vec<_> = lines.take(SHEET_LINES).collect();
            lines.join("\n").chars().take(SHEET_CHARACTERS).collect()
        });
        let has_words = !words.is_empty();
        let plain_words = match has_words {
            true => crate::text::plain_summary(&words, SHEET_CHARACTERS),
            false => super::given::HINT.to_owned(),
        };
        let body = if has_words {
            div()
                .w_full()
                .text_sm()
                .text_color(p.muted_foreground)
                .overflow_hidden()
                .child(crate::text::rendered(
                    "instructions-preview-md",
                    crate::command_text::words(&words),
                    p,
                ))
        } else {
            div()
                .w_full()
                .text_sm()
                .text_color(p.muted_foreground)
                .line_clamp(SHEET_LINES)
                .text_ellipsis()
                .child(plain_words.clone())
        };
        let is_away = At::of(&self.project, self.store.read(cx)).is_away;
        let view = cx.weak_entity();
        let desk = div().id("instructions");
        #[cfg(all(test, feature = "test-support"))]
        let desk = desk.debug_selector(|| "instructions".into());
        div()
            .size_full()
            .px(px(9.))
            .pb(px(16.))
            .child(
                desk.relative()
                    .size_full()
                    .rounded(px(14.))
                    .overflow_hidden()
                    .bg(p.muted)
                    .cursor_pointer()
                    .says_quietly("Instructions")
                    .aria_description(plain_words)
                    .child(
                        div()
                            .absolute()
                            .top(px(20.))
                            .left(px(26.))
                            .right(px(26.))
                            .h(px(SHEET_HEIGHT))
                            .child(crate::ink::sheet(p.foreground, p))
                            .child(
                                v_flex()
                                    .relative()
                                    .px(px(20.))
                                    .pt(px(10.))
                                    .gap(px(9.))
                                    .items_start()
                                    .child(
                                        crate::ink::title(19.)
                                            .relative()
                                            .child(crate::reader::title("Instructions"))
                                            .child(crate::ink::underline(p)),
                                    )
                                    .child(body),
                            ),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_instructions(window, cx)))
                    .context_menu(move |menu, _, _| {
                        let (opens, deletes) = (view.clone(), view.clone());
                        let item = PopupMenuItem::new("Open Project Settings…");
                        let item = item.icon(IconName::Settings);
                        let menu = menu.item(item.on_click(move |_, window, cx| {
                            _ = opens.update(cx, |this, cx| this.edit(Page::General, window, cx));
                        }));
                        if !has_words || is_away {
                            return menu;
                        }
                        let item = PopupMenuItem::new("Delete Instructions").icon(IconName::Trash);
                        menu.separator().item(item.on_click(move |_, _, cx| {
                            _ = deletes.update(cx, Self::take_out_instructions);
                        }))
                    }),
            )
            .into_any_element()
    }

    fn skill(&self, skill: &ProjectSkill, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = name_of(skill);
        let problem = (skill.problem.as_ref())
            .map(|problem| crate::command_text::words_on_a_line(problem, 1_000));
        let tile = v_flex().id(SharedString::from(format!("skill-{}", skill.id)));
        #[cfg(all(test, feature = "test-support"))]
        let tile = {
            let name = name.clone();
            tile.debug_selector(move || format!("skill {name}"))
        };
        let picture = drawing(IconName::BookOpen, 50., p);
        let is_bad = problem.is_some();
        let at = At::of(&self.project, self.store.read(cx));
        let (view, opens, of, said) =
            (cx.weak_entity(), skill.clone(), skill.clone(), name.clone());
        Self::tile(tile, picture, name, skill.is_on, problem, is_bad, p)
            .on_click(cx.listener(move |this, _, window, cx| this.open_skill(&opens, window, cx)))
            .context_menu(move |menu, _, _| {
                let (view, said) = (view.clone(), said.clone());
                super::given::skill_menu(menu, &of, at, move |change, back, cx| {
                    _ = view.update(cx, |this, cx| match back {
                        Some(back) => this.take_out(change, back, said.clone(), None, cx),
                        None => {
                            let store = this.store.clone();
                            this.given
                                .update(cx, |given, cx| given.change(change, cx, says(store)));
                        }
                    });
                })
            })
            .into_any_element()
    }

    fn kit(&self, kit: &Rc<Kit>, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let look = kit.look();
        let is_bad = look.is_bad;
        let picture = kit.picture((&self.store, &self.project), 50., p, cx);
        let tile = v_flex().id(SharedString::from(format!("tool-{}", kit.id())));
        #[cfg(all(test, feature = "test-support"))]
        let tile = {
            let name = look.name.clone();
            tile.debug_selector(move || format!("tool {name}"))
        };
        let at = At::of(&self.project, self.store.read(cx));
        let (view, opens, of) = (cx.weak_entity(), kit.clone(), kit.clone());
        let is_told = is_bad || look.sign_in == SignIn::Waiting;
        let tip = is_told.then_some(look.line);
        Self::tile(tile, picture, look.name, kit.is_on(), tip, is_bad, p)
            .on_click(cx.listener(move |this, _, window, cx| this.open_kit(&opens, window, cx)))
            .context_menu(move |menu, _, _| {
                let (view, kit) = (view.clone(), of.clone());
                of.menu(menu, at, move |act, window, cx| {
                    _ = view.update(cx, |this, cx| this.act(act, &kit, window, cx));
                })
            })
            .into_any_element()
    }

    /// The settings are of this computer's agents, so another one's aren't opened from here.
    fn can_open_settings(&self, cx: &gpui_kit::App) -> bool {
        self.store.read(cx).remote().is_none()
    }

    fn agents_title(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let opens = self.can_open_settings(cx);
        let words = if opens {
            "From your agents ›"
        } else {
            "From your agents"
        };
        let words = div()
            .id("from-your-agents")
            .debug_selector(|| "from your agents".into())
            .px(px(9.))
            .text_sm()
            .text_color(p.muted_foreground)
            .child(words);
        let words = words.when(opens, |d| {
            d.cursor_pointer()
                .says("From your agents")
                .hover(|d| d.text_color(p.foreground))
                .on_click(cx.listener(|this, _, _, cx| {
                    settings::open_plugins(this.store.clone(), None, cx);
                }))
        });
        (h_flex().size_full().items_start().pt(px(14.)))
            .child(words)
            .into_any_element()
    }

    /// Something that agents have for every chat, with their logos.
    fn of_agents(&self, item: &Item, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let context = self.given.read(cx).context.as_ref();
        let off = context.map(|context| context.agents_off.clone());
        let off = Rc::new(off.unwrap_or_default());
        let is_gone = item.is_gone(&off);
        // (No room for both: that it is off counts more.)
        let owners = item
            .owners
            .iter()
            .filter(|_| !is_gone || item.owners.len() < 3);
        let logos = owners.map(|owner| {
            let logo = crate::brand::agent_logo(owner.agent.as_str(), px(14.), p);
            // (One agent of several goes without it: only its logo is dim.)
            let is_dim = !is_gone && !owner.is_on(&off);
            div()
                .flex_none()
                .when(is_dim, |d| d.opacity(0.4))
                .child(logo)
        });
        let under = h_flex()
            .h(px(16.))
            .gap(px(4.))
            .items_center()
            .children(logos)
            .when(is_gone, |d| {
                let words = div().text_size(px(11.5)).child("Off here");
                d.child(words.text_color(p.muted_foreground))
            });
        let kind = match item.group {
            Group::Plugin => "plugin",
            Group::Skill => "skill",
        };
        let id = SharedString::from(format!("agents-{kind}-{}", item.name));
        let named = format!("agents {kind} {}", item.name);
        let tile = v_flex().id(id.clone()).debug_selector(move || named);
        let picture = items::picture(item, &self.store, 50., p, cx);
        let (view, of) = (cx.weak_entity(), item.clone());
        let (their_off, opens) = (off.clone(), self.can_open_settings(cx));
        let is_away = At::of(&self.project, self.store.read(cx)).is_away;
        let store = self.store.clone();
        let tile = Self::tile(tile, picture, item.name.clone(), !is_gone, None, false, p)
            .child(under)
            .context_menu(move |mut menu, _, cx| {
                for owner in &of.owners {
                    let name = called(&store.read(cx).harness_name(&owner.agent));
                    let can = owner.part.is_some();
                    let name = if can {
                        name
                    } else {
                        format!("{name} (Always On)")
                    };
                    let is_on = owner.is_on(&their_off);
                    let (view, of, agent) = (view.clone(), of.clone(), owner.agent.clone());
                    let turns = move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                        _ = view.update(cx, |this, cx| this.turns(&of, &agent, !is_on, cx));
                    };
                    let row = PopupMenuItem::new(name).checked(is_on);
                    menu = menu.item(row.disabled(!can || is_away).on_click(turns));
                }
                if !opens {
                    return menu;
                }
                let (view, of) = (view.clone(), of.clone());
                let settings = PopupMenuItem::new("Open in Settings").icon(IconName::Settings);
                menu.separator().item(settings.on_click(move |_, _, cx| {
                    _ = view.update(cx, |this, cx| this.opens_in_settings(&of, cx));
                }))
            });
        let is_open = self.card.as_ref().is_some_and(|card| card.is(item));
        let (view, of) = (cx.weak_entity(), item.clone());
        let card = is_open.then(|| self.card_of(item, off, is_away, opens, p, cx));
        let card = std::cell::RefCell::new(card);
        let list = Popover::new(SharedString::from(format!("{id}-switches")))
            .anchor(gpui_kit::Anchor::TopCenter)
            .offset(px(4.))
            .appearance(false)
            .open(is_open)
            .on_open_change(move |is_open: &bool, _, cx| {
                _ = view.update(cx, |this, cx| {
                    match is_open {
                        true => this.card = Some(of.clone()),
                        false if this.card.as_ref().is_some_and(|card| card.is(&of)) => {
                            this.card = None;
                        }
                        false => {}
                    }
                    cx.notify();
                });
            })
            .trigger(Pressed(tile.into_any_element()))
            .content(move |_, _, _| div().children(card.take()));
        list.into_any_element()
    }

    /// A switch for each agent that has it.
    fn card_of(
        &self,
        item: &Item,
        off: Rc<LeftOutBy>,
        is_away: bool,
        opens: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = item.owners.iter().enumerate().map(|(ix, owner)| {
            let name = called(&self.store.read(cx).harness_name(&owner.agent));
            let named = format!("turn {} for {}", item.name, owner.agent);
            let (of, agent) = (item.clone(), owner.agent.clone());
            let end = match owner.part {
                None => (div().text_size(px(12.5)))
                    .text_color(p.muted_foreground)
                    .child("Always on"),
                Some(_) => div().debug_selector(move || named).child(
                    Switch::new(("for-agent", ix))
                        .accessibility_label(format!("{} for {name}", item.name))
                        .cursor_pointer()
                        .small()
                        .checked(owner.is_on(&off))
                        .disabled(is_away)
                        .on_click(cx.listener(move |this, is_on: &bool, _, cx| {
                            this.turns(&of, &agent, *is_on, cx);
                        })),
                ),
            };
            let name = (div().flex_1().min_w_0().truncate())
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .child(name);
            h_flex()
                .h(px(36.))
                .gap(px(9.))
                .items_center()
                .child(crate::brand::agent_logo(owner.agent.as_str(), px(18.), p))
                .child(name)
                .child(end)
        });
        let rows: Vec<_> = rows.collect();
        let of = item.clone();
        let settings = opens.then(|| {
            let button = buttons::bare("open-in-settings")
                .on_row()
                .debug_selector(|| "open in settings".into())
                .label("Open in Settings");
            let button = button.on_click(cx.listener(move |this, _, _, cx| {
                this.card = None;
                this.opens_in_settings(&of, cx);
                cx.notify();
            }));
            (h_flex().mt(px(6.)).pt(px(6.)))
                .border_t_1()
                .border_color(p.border)
                // (Its words begin where the others do.)
                .child(h_flex().ml(px(-13.)).child(button))
        });
        v_flex()
            .debug_selector(|| "agents card".into())
            .w(px(270.))
            .p(px(14.))
            .bg(p.background)
            .border(px(1.5))
            .border_color(p.foreground)
            .rounded(px(14.))
            .child(
                (div().pb(px(8.)).truncate().text_size(px(14.)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(item.name.clone()),
            )
            .children(rows)
            .children(settings)
            .into_any_element()
    }

    fn turns(&mut self, item: &Item, agent: &HarnessId, is_on: bool, cx: &mut Context<Self>) {
        let parts = item.parts(Some(agent));
        let change = ContextChange::TurnAgents { parts, is_on };
        let store = self.store.clone();
        (self.given).update(cx, |given, cx| given.change(change, cx, says(store)));
    }

    fn opens_in_settings(&self, item: &Item, cx: &mut Context<Self>) {
        let agent = item.owners.first().map(|owner| &owner.agent);
        settings::open_plugins(self.store.clone(), agent, cx);
    }

    fn market(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let tile = v_flex().id("marketplace");
        #[cfg(all(test, feature = "test-support"))]
        let tile = tile.debug_selector(|| "marketplace tile".into());
        let store = Icon::new(IconName::Store).size(px(25.));
        // (Drawn with the pen: it is a place to go to, not something the project has.)
        let picture = (div().relative().size(px(50.)).flex())
            .items_center()
            .justify_center()
            .child(crate::ink::sheet(p.foreground, p))
            .child(div().relative().child(store));
        let name = "Marketplace".to_owned();
        Self::tile(tile, picture, name, true, None, false, p)
            .font_weight(FontWeight::SEMIBOLD)
            .on_click(cx.listener(|this, _, window, cx| this.open_market(window, cx)))
            .into_any_element()
    }

    fn tile(
        tile: gpui_kit::Stateful<gpui_kit::Div>,
        picture: gpui_kit::Div,
        name: String,
        is_on: bool,
        tip: Option<String>,
        is_bad: bool,
        p: &Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let tip: SharedString = tip.unwrap_or_else(|| name.clone()).into();
        tile.w(px(TILE_WIDTH))
            .h_full()
            .flex_none()
            .pt(px(6.))
            .gap(px(8.))
            .items_center()
            .font_weight(FontWeight::MEDIUM)
            .rounded(px(aere_ink::Corners::Row.radius()))
            .cursor_pointer()
            // (The arrows go to it.)
            .says_quietly(match is_on {
                true => name.clone(),
                false => format!("{name}, off"),
            })
            .when(is_bad, |d| d.aria_value("needs you"))
            .when(*tip != *name, |d| d.aria_description(tip.clone()))
            .hover(|d| d.bg(p.hover))
            .child(
                div()
                    .relative()
                    .child(picture.when(!is_on, |d| d.opacity(0.4)))
                    .when(is_bad, |d| {
                        let mark = div().absolute().top(px(-6.)).right(px(-6.));
                        d.child(mark.child(crate::ink::needs_you(p)))
                    }),
            )
            .child(
                div()
                    .max_w_full()
                    .px(px(4.))
                    .truncate()
                    .text_sm()
                    .when(!is_on, |d| d.text_color(p.muted_foreground))
                    .child(name),
            )
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
    }

    fn folder(&self, folder: &Folder, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let path = &folder.of.path;
        let name = folder_name(path);
        let id = SharedString::from(format!("folder-{path}"));
        let options = buttons::glyph("folder-options");
        #[cfg(all(test, feature = "test-support"))]
        let options = {
            let name = name.clone();
            options.debug_selector(move || format!("options {name}"))
        };
        let shown = crate::workspace::tilde_path_str(path);
        let shown: SharedString = crate::command_text::words_on_a_line(&shown, 1_000).into();
        let under = match folder.is_missing {
            true => div().text_color(p.warning).child(folders::MISSING),
            false => div().child("Folder"),
        };
        let place = Place::of(path, self.store.read(cx));
        let row = self.line_with(id, IconName::Folder, &name, under, Some(shown), p);
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(move || format!("folder {name}"));
        let folder_now = self.store.read(cx).as_found(&folder.of);
        let (view, of) = (cx.weak_entity(), folder.of.clone());
        let acts: folders::Acts = Rc::new(move |act, window, cx| {
            _ = view.update(cx, |this, cx| this.act_on_folder(act, &of, window, cx));
        });
        let opens = place.opens();
        let (of, on) = (folder_now, acts.clone());
        let offers = move |menu, _: &mut Window, _: &mut gpui_kit::Context<PopupMenu>| {
            folders::menu(menu, &of, place, &on)
        };
        row.children(folder.changed_at_ms.map(|at| {
            div()
                .flex_none()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(crate::settings::web::ago(at))
        }))
        .child(
            options
                .icon(IconName::Ellipsis)
                .xsmall()
                .tip("Options")
                .accessibility_label(format!("{}, its menu", folder_name(path)))
                .dropdown_menu(offers.clone()),
        )
        .when_some(opens, |d, act| {
            d.cursor_pointer()
                .says_quietly(folder_name(path))
                .hover(|d| d.bg(p.hover))
                .on_click(move |_, window, cx| acts(act, window, cx))
        })
        .context_menu(offers)
        .into_any_element()
    }

    /// The first line, the one under it, and what stands at its end.
    fn line(
        &self,
        id: SharedString,
        icon: IconName,
        name: &str,
        under: impl IntoElement,
        p: &Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        self.line_with(id, icon, name, under, None, p)
    }

    /// `tip` stands under its words alone: over the whole row it would cover the menu at its end.
    fn line_with(
        &self,
        id: SharedString,
        icon: IconName,
        name: &str,
        under: impl IntoElement,
        tip: Option<SharedString>,
        p: &Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        self.line_of(id, icon, name, one_name(name), under, tip, p)
    }

    /// `shown` stands where its name is.
    #[allow(clippy::too_many_arguments)]
    fn line_of(
        &self,
        id: SharedString,
        icon: IconName,
        name: &str,
        shown: AnyElement,
        under: impl IntoElement,
        tip: Option<SharedString>,
        p: &Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        #[cfg(not(all(test, feature = "test-support")))]
        let _ = name;
        let row = h_flex().id(id);
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let name = name.to_owned();
            row.debug_selector(move || format!("note {name}"))
        };
        row.group("note")
            .size_full()
            .px(px(9.))
            .gap(px(11.))
            .items_center()
            .rounded(px(aere_ink::Corners::Row.radius()))
            .child(div().flex_none().child(Icon::new(icon).size(px(18.))))
            .child(
                v_flex()
                    .id("words")
                    .flex_1()
                    .min_w_0()
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                .build(window, cx)
                        })
                    })
                    .child(shown)
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(under),
                    ),
            )
    }

    fn note(&self, note: &NoteInfo, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let file = note.file.clone();
        let under = match self.forms.contains_key(&Some(file.clone())) {
            true => "Not saved yet",
            false if note.is_rule => "Your rule",
            false => "Note",
        };
        let id = SharedString::from(format!("note-{file}"));
        let options = buttons::glyph(SharedString::from(format!("note-options-{file}")));
        #[cfg(all(test, feature = "test-support"))]
        let options = {
            let name = note.name.clone();
            options.debug_selector(move || format!("options {name}"))
        };
        let when = note.at_ms.map(crate::settings::web::ago);
        let opens = note.clone();
        let offers = Offers::of(note, self.notes.as_ref(), self.store.read(cx));
        let (view, one) = (cx.weak_entity(), note.clone());
        let acts: note_menu::Acts = Rc::new(move |act, window, cx| {
            _ = view.update(cx, |this, cx| this.act_on_note(act, &one, window, cx));
        });
        let offers = {
            let acts = acts.clone();
            move |menu, window: &mut Window, cx: &mut gpui_kit::Context<PopupMenu>| {
                note_menu::menu(menu, &offers, &acts, window, cx)
            }
        };
        let renaming = self.renaming.as_ref().filter(|it| it.file == note.file);
        let plain_name = crate::text::plain_summary(&note.name, NAME_CHARACTERS);
        let name = match renaming {
            Some(it) => it.field.clone().into_any_element(),
            None => one_name(&plain_name),
        };
        self.line_of(id, IconName::FileText, &note.name, name, under, None, p)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .says_quietly(plain_name)
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .children(when),
            )
            .child(
                options
                    .icon(IconName::Ellipsis)
                    .xsmall()
                    .tip("Options")
                    // (The row's own keys open it too.)
                    .tab_stop(false)
                    .accessibility_label(format!("{}, its menu", note.name))
                    .dropdown_menu(offers.clone()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Some(opens.clone()), window, cx);
            }))
            .context_menu(offers)
            .into_any_element()
    }

    fn gone(&self, gone: &GoneNote, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let id = SharedString::from(format!("gone-{}", gone.file));
        let name = gone.file.strip_suffix(".md").unwrap_or(&gone.file);
        let back = buttons::soft(SharedString::from(format!("put-back-{}", gone.file))).low();
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "put back".into());
        let (file, id_back) = (gone.file.clone(), gone.version.id.clone());
        let when = crate::settings::web::ago(gone.version.at_ms);
        self.line(id, IconName::FileText, name, when, p)
            .text_color(p.muted_foreground)
            .child(
                back.label("Put Back")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.put_back(file.clone(), id_back.clone(), cx);
                    })),
            )
            .into_any_element()
    }
}

impl Render for ContextView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let place = div().size_full().bg(p.background);
        self.takes_keys_back(window, cx);
        self.draws_mark(window, cx);
        // (The next key isn't for what stands behind it.)
        let has_keys = self.focus.is_focused(window);
        let place = place.when(has_keys, |place| place.key_context(super::KEY_CONTEXT));
        if let Some(form) = (self.open.as_ref()).and_then(|file| self.forms.get(file)) {
            return place.track_focus(&self.focus).child(form.0.clone());
        }
        if let Some(problem) = &self.problem {
            let problem = div().text_sm().text_color(p.danger).child(problem.clone());
            return (place.track_focus(&self.focus))
                .px(px(20.))
                .py(px(14.))
                .child(problem);
        }
        if self.notes.is_none() {
            return place.track_focus(&self.focus);
        }
        // The list comes back, if it does, in order.
        let pointer = window.use_keyed_state("pointer", cx, |_, _| false);
        if pointer.downgrade() != self.pointer {
            self.pointer = pointer.downgrade();
            self.list(cx);
        }
        let across = ((self.width.get() / TILE_WIDTH) as usize).max(1);
        if across != self.across {
            self.across = across;
            self.list(cx);
        }
        let (width, id) = (self.width.clone(), cx.entity_id());
        let measures = canvas(
            move |area, window, _| {
                let new = f32::from(area.size.width);
                if width.replace(new) != new {
                    // (While this one is drawn, nobody hears of it.)
                    window.on_next_frame(move |_, cx| cx.notify(id));
                }
            },
            |_, _, _, _| {},
        );
        let list = div()
            .id("project-context-list")
            .size_full()
            // A press beside everything leaves the keyboard where it was.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .key_context(super::context_keys::KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_list_key))
            .on_key_up(cx.listener(|this, _, _, _| this.is_key_up()))
            .holds("Context")
            .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                _ = (this.pointer).update(cx, |pointer, _| *pointer = *is_over);
                if !is_over {
                    this.list(cx);
                    cx.notify();
                }
            }));
        let list = list.px(px(11.)).child(
            div()
                .relative()
                .size_full()
                .child(measures.absolute().size_full())
                .child(
                    v_virtual_list(
                        cx.entity(),
                        "project-context",
                        self.sizes.clone(),
                        |this, range, _, cx| {
                            let p = Palette::of(cx);
                            range
                                .filter(|ix| *ix < this.rows.len())
                                .map(|ix| this.row(ix, &p, cx))
                                .collect::<Vec<_>>()
                        },
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
        );
        let top = self.top(cx);
        let store = self.store.read(cx);
        let is_away = (store.project(&self.project)).is_some_and(|project| project.is_archived);
        let is_here = !store.is_elsewhere();
        let place = place.when(is_here && !is_away, |place| {
            place
                .drag_over::<gpui_kit::ExternalPaths>({
                    let over = p.hover;
                    move |style, _, _, _| style.bg(over)
                })
                .on_drop(cx.listener(|this, paths: &gpui_kit::ExternalPaths, _, cx| {
                    this.drops(paths.paths(), cx);
                }))
        });
        let list = div().flex_1().min_h_0().child(list);
        place.child(v_flex().size_full().child(top).child(list))
    }
}

impl note_menu::Renames for ContextView {
    fn renaming(&mut self) -> &mut Option<Renaming> {
        &mut self.renaming
    }

    fn rename(&mut self, file: String, name: String, cx: &mut Context<Self>) {
        self.marked.renames(&file);
        let (store, project) = (self.store.clone(), self.project.clone());
        note_menu::send_rename(&store, &project, file, name, cx, Self::changed);
    }
}

/// Names as the person counts: "note 2" comes before "note 10".
fn in_order(name: &str) -> Vec<(u8, u64, String)> {
    let name = name.to_lowercase();
    let mut parts = Vec::new();
    let mut rest = name.as_str();
    while !rest.is_empty() {
        let is_number = rest.starts_with(|c: char| c.is_ascii_digit());
        let end = rest.find(|c: char| c.is_ascii_digit() != is_number);
        let (part, after) = rest.split_at(end.unwrap_or(rest.len()));
        parts.push(match part.parse() {
            Ok(number) if is_number => (0, number, String::new()),
            _ => (1, 0, part.to_owned()),
        });
        rest = after;
    }
    parts
}

/// What a skill is called, on a line.
pub(super) fn name_of(skill: &ProjectSkill) -> String {
    crate::command_text::words_on_a_line(&skill.name, NAME_CHARACTERS)
}

fn one_name(name: &str) -> AnyElement {
    div()
        .truncate()
        .text_ellipsis_middle()
        .child(crate::command_text::words_on_a_line(name, NAME_CHARACTERS))
        .into_any_element()
}

/// What opens a card when it is pressed.
struct Pressed(AnyElement);

impl IntoElement for Pressed {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        self.0
    }
}

impl gpui_kit::component::Selectable for Pressed {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

/// What the engine says against a change is told where the app tells such things.
fn says(store: Entity<AppStore>) -> impl FnOnce(Option<SharedString>, &mut gpui_kit::App) {
    move |problem, cx| {
        if let Some(problem) = problem {
            cx.defer(move |cx| store.update(cx, |store, cx| store.fail(problem, cx)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(agents: &[Item], filter: Filter, words: &str, shows_all_of_agents: bool) -> Vec<Row> {
        let (notes, given) = Default::default();
        let shows = Shows {
            notes: &notes,
            given: Some(&given),
            folders: &[],
            kit: &[],
            agents,
            shows_all_of_agents,
            is_away: true,
            problem: None,
            order: Order::Name,
            filter,
            words,
            has_new: false,
            gone: None,
            across: 4,
        };
        shows.rows()
    }

    fn called_item(name: &str, group: Group) -> Item {
        Item {
            group,
            name: name.to_owned(),
            picture: loft_protocol::agent_rows::Picture::Logo(None),
            owners: Vec::new(),
        }
    }

    #[test]
    fn a_name_counts_as_the_person_does() {
        let mut names = vec![
            "note 10", "Zebra", "Note 2", "apple", "note", "note 2b", "10", "9",
        ];
        names.sort_by_cached_key(|name| in_order(name));
        let sorted = [
            "9", "10", "apple", "note", "Note 2", "note 2b", "note 10", "Zebra",
        ];
        assert_eq!(names, sorted);
        // Too long for a number.
        assert!(in_order("99999999999999999999999") > in_order("5"));
    }

    #[test]
    fn what_a_note_says_of_itself_is_looked_in_too() {
        let note = |name: &str, description: &str| NoteInfo {
            file: format!("{name}.md"),
            name: name.to_owned(),
            description: description.to_owned(),
            is_rule: false,
            bytes: 1,
            by: None,
            at_ms: None,
        };
        let notes = NotesOverview {
            notes: vec![
                note("Soil", "How wet it is"),
                note("Beds", "Where they are"),
            ],
            ..NotesOverview::default()
        };
        let skill = ProjectSkill {
            also_in: Vec::new(),
            id: "1".into(),
            name: "water".into(),
            description: "Keeps it all WET".into(),
            is_on: true,
            problem: None,
            path: String::new(),
        };
        let given = ProjectContext {
            skills: vec![skill],
            ..ProjectContext::default()
        };
        let shows = Shows {
            notes: &notes,
            given: Some(&given),
            folders: &[],
            kit: &[],
            agents: &[],
            shows_all_of_agents: false,
            is_away: false,
            problem: None,
            order: Order::Name,
            filter: Filter::Everything,
            words: "wet",
            has_new: false,
            gone: None,
            across: 4,
        };
        let rows = shows.rows();
        let has = |name: &str| {
            let mut rows = rows.iter();
            rows.any(|row| matches!(row, Row::Note(note) if note.name == name))
        };
        assert!(has("Soil") && !has("Beds"));
        assert!(rows.iter().any(|row| matches!(row, Row::Tiles(_))));
    }

    #[test]
    fn a_long_list_from_the_agents_is_cut() {
        let skills = |count: usize| -> Vec<Item> {
            let skills = (0..count).map(|n| called_item(&format!("skill {n}"), Group::Skill));
            let tool = called_item("Tool", Group::Plugin);
            [tool].into_iter().chain(skills).collect()
        };
        let shown = |rows: &[Row]| -> (usize, Option<usize>) {
            let tiles = rows.iter().map(|row| match row {
                Row::AgentsTiles(tiles) => tiles.len(),
                _ => 0,
            });
            let more = rows.iter().find_map(|row| match row {
                Row::MoreOfAgents(more) => Some(*more),
                _ => None,
            });
            (tiles.sum(), more)
        };
        let all = Filter::Everything;
        // (Never "Show 1 more".)
        assert_eq!(shown(&rows(&skills(18), all, "", false)), (19, None));
        assert_eq!(shown(&rows(&skills(19), all, "", false)), (18, Some(2)));
        assert_eq!(shown(&rows(&skills(19), all, "", true)), (20, None));
        assert_eq!(shown(&rows(&skills(19), all, "skill", false)), (19, None));
        assert_eq!(
            shown(&rows(&skills(19), Filter::Tools, "", false)),
            (1, None)
        );
        assert_eq!(
            shown(&rows(&skills(3), Filter::Skills, "", false)),
            (3, None)
        );
        assert_eq!(
            shown(&rows(&skills(3), Filter::Notes, "", false)),
            (0, None)
        );
    }

    #[test]
    fn nothing_is_said_only_where_nothing_is() {
        let tool = [called_item("Tool", Group::Plugin)];
        let says = |agents: &[Item], filter, words: &str| {
            let rows = rows(agents, filter, words, false);
            rows.into_iter().find_map(|row| match row {
                Row::Nothing(said) => Some(said),
                _ => None,
            })
        };
        assert_eq!(says(&tool, Filter::Tools, ""), None);
        assert_eq!(says(&tool, Filter::Skills, ""), Some("No skills."));
        assert_eq!(says(&[], Filter::Tools, ""), Some("No tools."));
        assert_eq!(says(&tool, Filter::Everything, "tool"), None);
        assert_eq!(
            says(&tool, Filter::Everything, "x"),
            Some("Nothing here by that name.")
        );
    }
}
