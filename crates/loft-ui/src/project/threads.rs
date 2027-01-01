// Changed for Aere Agents: new here.
//! The Threads tab of a project's page: a search over its threads and artifacts, the artifacts on a shelf, and under it the threads by what they
//! need. A press opens a thread in the list's place (`thread_panel.rs`). What a row says is in `list.rs`, how it is drawn in `thread_row.rs`.
//!
//! A project may have hundreds of them. Only the rows on the screen are built; the list is made again when a thread or a card changes, not while
//! an agent writes, and is drawn again only when it reads otherwise.

use super::artifacts::ArtifactsView;
use super::list::{Group, Index, Look, Read, Row, Word, is_listed, words};
use super::search::{Filter, Query};
use super::shelf::Shelf;
use super::thread_row::{PADDING, Shape, time_stands_for};
use crate::buttons::{self, Tip as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use crate::workspace::thread_safety::{self, Alert, Check, Edits};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, VirtualListScrollHandle, v_virtual_list};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, NoAction,
    ParentElement as _, Pixels, Render, ScrollStrategy, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, canvas,
    div, prelude::FluentBuilder as _, px, size,
};
use loft_protocol::{
    ArtifactId, HarnessId, ProjectId, Request, Response, Thread, ThreadId, ThreadStatus,
    ThreadWorkspace,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

/// While the panel fills the page, the list is a column in its middle.
pub(crate) const COLUMN: f32 = 800.;
/// A row that came under the keys by itself takes so long to be seen.
const SEEN: Duration = Duration::from_millis(700);
/// So long nothing was typed before it is looked for.
const PAUSE: Duration = Duration::from_millis(120);
/// The engine looks through what threads were told: so many answers.
const TOLD: u32 = 200;
/// The keys of the list are its own there.
pub(crate) const KEY_CONTEXT: &str = "ProjectThreads";

/// Tab is one of the list's keys: without these it would go to the next button first.
pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    let tab = |keys| KeyBinding::new(keys, NoAction, Some(KEY_CONTEXT));
    vec![tab("tab"), tab("shift-tab")]
}

pub(crate) enum ListEvent {
    /// The person is done here: back to the message box.
    Leave,
    /// "New thread".
    AskForThread,
    /// It gets another name, over its chat.
    Rename(ThreadId),
}

/// What the keyboard is on.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    Thread(ThreadId),
    Artifact(ArtifactId),
}

impl Target {
    #[cfg(all(test, feature = "test-support"))]
    pub fn name(&self) -> String {
        match self {
            Self::Thread(id) => id.0.clone(),
            Self::Artifact(id) => id.0.clone(),
        }
    }
}

/// A key of the list, for what it is on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    Up,
    Down,
    Left,
    Right,
    Open,
    Rename,
    Delete,
    ToSearch,
    Leave,
}

fn press(event: &KeyDownEvent, cx: &App) -> Option<Press> {
    let held = event.keystroke.modifiers;
    let is_plain = !held.modified();
    let has_only_secondary = held.secondary(cx) && held.number_of_modifiers() == 1;
    match event.keystroke.key.as_str() {
        "escape" => Some(Press::Leave),
        "tab" => Some(Press::ToSearch),
        "down" if has_only_secondary => Some(Press::Open),
        "backspace" | "delete" if is_plain || has_only_secondary => Some(Press::Delete),
        _ if !is_plain => None,
        "up" => Some(Press::Up),
        "down" => Some(Press::Down),
        "left" => Some(Press::Left),
        "right" => Some(Press::Right),
        "enter" => Some(Press::Rename),
        _ => None,
    }
}

pub(crate) struct ThreadsView {
    pub(super) store: Entity<AppStore>,
    pub(super) project: ProjectId,
    /// What the project's agents made, and the pictures of it.
    pub(super) made: Entity<ArtifactsView>,
    /// How many each thread made.
    counts: HashMap<ThreadId, usize>,
    pub(super) rows: Vec<Row>,
    /// As high as each row is, from the top on.
    pub(super) shapes: Vec<Shape>,
    sizes: Rc<Vec<Size<Pixels>>>,
    /// So many of `shapes` stay as they are: the pointer is over the rows.
    held: usize,
    is_measured: bool,
    /// As wide as it was drawn last.
    pub(super) width: Rc<Cell<f32>>,
    measured_width: f32,
    scroll: VirtualListScrollHandle,
    /// The threads that wait for the person.
    waiting: Vec<ThreadId>,
    words: HashMap<ThreadId, Word>,
    /// The coordinator's chat, how often its cards had changed when `words` were read, and the watch on it.
    chat: Option<(EntityId, usize, Subscription)>,
    pub(super) look: Look,
    index: Index,
    pub(crate) search: Entity<InputState>,
    /// What was typed is looked for in a moment.
    typed: Option<Task<()>>,
    pub(super) shelf: Shelf,
    /// All of the artifacts, in the list's place.
    shows_grid: bool,
    /// Whether the pointer is over the list. It is there while the list is drawn: gone from the screen, the list hears nothing of the pointer.
    pointer: WeakEntity<bool>,
    /// Another project's page shows.
    is_away: bool,
    /// The filter's menu is open, over the list.
    has_menu: bool,
    pub(super) keys: FocusHandle,
    /// What the keys are for, and where it stood.
    pub(super) pointed: Option<Target>,
    place: (usize, usize),
    /// When the keys went to another row by themselves, because theirs was gone.
    slipped: Option<Instant>,
    /// Until one of the times shown reads otherwise.
    clock: Option<Task<()>>,
    /// Thread safety warnings on each row.
    alerts: HashMap<ThreadId, Vec<Alert>>,
    /// Watched thread models, for what their edit steps changed.
    safety_subs: HashMap<ThreadId, Subscription>,
    /// The last merge check sent for each thread (its signature), and those on the way.
    checked: HashMap<ThreadId, String>,
    checking: HashSet<ThreadId>,
    _subs: [Subscription; 3],
}

impl EventEmitter<ListEvent> for ThreadsView {}

impl ThreadsView {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let made = cx.new(|cx| ArtifactsView::new(store.clone(), Some(project.clone()), cx));
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search threads and artifacts"));
        let subs = [
            cx.observe(&store, |this, store, cx| {
                // It is read again once its page is back.
                let Some(shown) = store.read(cx).project_shown() else {
                    return;
                };
                let is_away = *shown != this.project;
                let was_away = std::mem::replace(&mut this.is_away, is_away);
                match is_away {
                    false => this.read_again(cx),
                    // Another project's page: this one starts anew.
                    true if !was_away => this.start_over(cx),
                    true => {}
                }
            }),
            cx.observe(&made, |this, _, cx| {
                this.count(cx);
                // (A picture may have come, or turned out to be none.)
                this.is_measured = false;
                this.list(cx);
                cx.notify();
            }),
            cx.subscribe(&search, |this, _, event, cx| match event {
                InputEvent::Change => this.type_on(cx),
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            }),
        ];
        let mut this = Self {
            store,
            project,
            made,
            counts: HashMap::new(),
            rows: Vec::new(),
            shapes: Vec::new(),
            sizes: Rc::default(),
            held: 0,
            is_measured: false,
            width: Rc::default(),
            measured_width: 0.,
            scroll: VirtualListScrollHandle::new(),
            waiting: Vec::new(),
            words: HashMap::new(),
            chat: None,
            look: Look::default(),
            index: Index::new(),
            search,
            typed: None,
            shelf: Shelf::default(),
            shows_grid: false,
            pointer: WeakEntity::new_invalid(),
            is_away: false,
            has_menu: false,
            keys: cx.focus_handle(),
            pointed: None,
            place: (0, 0),
            slipped: None,
            clock: None,
            alerts: HashMap::new(),
            safety_subs: HashMap::new(),
            checked: HashMap::new(),
            checking: HashSet::new(),
            _subs: subs,
        };
        this.shelf.is_folded = this.store.read(cx).has_folded_shelf(&this.project);
        this.read_again(cx);
        this
    }

    // -- what is listed ---------------------------------------------------------

    /// No filter, nothing folded or shown whole, and no artifacts in the list's place.
    fn start_over(&mut self, cx: &mut Context<Self>) {
        let query = std::mem::take(&mut self.look.query);
        let told = std::mem::take(&mut self.look.told);
        self.look = Look {
            query,
            told,
            ..Look::default()
        };
        self.shelf.made_by = None;
        self.made
            .update(cx, |made, cx| made.filter(Default::default(), cx));
        self.shows_grid = false;
        self.pointed = None;
        self.is_measured = false;
        cx.notify();
    }

    fn read_again(&mut self, cx: &mut Context<Self>) {
        self.sync_safety(cx);
        let store = self.store.read(cx);
        let chat = (store.coordinator(&self.project)).and_then(|t| store.threads.get(&t.id));
        match chat.cloned() {
            Some(chat) => {
                let changes = chat.read(cx).card_changes;
                let watched = self.chat.take().filter(|(id, ..)| *id == chat.entity_id());
                if watched.as_ref().is_none_or(|(_, read, _)| *read != changes) {
                    self.words = words(chat.read(cx));
                }
                let watch = match watched {
                    Some((.., watch)) => watch,
                    None => cx.observe(&chat, |this, chat, cx| {
                        let changes = chat.read(cx).card_changes;
                        // Most of what happens there is an agent writing.
                        if this
                            .chat
                            .as_ref()
                            .is_some_and(|(_, read, _)| *read != changes)
                        {
                            this.read_again(cx);
                        }
                    }),
                };
                self.chat = Some((chat.entity_id(), changes, watch));
            }
            None => {
                self.chat = None;
                self.words.clear();
            }
        }
        self.list(cx);
    }

    /// Watches active threads' edit steps and checks what the threads with work merge into.
    fn sync_safety(&mut self, cx: &mut Context<Self>) {
        let (project, mut active) = {
            let store = self.store.read(cx);
            let Some(project) = store
                .workspace
                .projects
                .iter()
                .find(|p| p.id == self.project)
                .cloned()
            else {
                self.alerts.clear();
                return;
            };
            let active: Vec<Thread> = store
                .workspace
                .threads
                .iter()
                .filter(|t| {
                    t.project_id == project.id && is_listed(t) && thread_safety::is_active(t)
                })
                .cloned()
                .collect();
            (project, active)
        };
        active.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| a.id.0.cmp(&b.id.0))
        });
        active.truncate(16);
        let ids: HashSet<ThreadId> = active.iter().map(|t| t.id.clone()).collect();
        self.safety_subs.retain(|id, _| ids.contains(id));
        self.checked.retain(|id, _| ids.contains(id));
        self.checking.retain(|id| ids.contains(id));
        let missing: Vec<ThreadId> = {
            let store = self.store.read(cx);
            active
                .iter()
                .filter(|t| !store.threads.contains_key(&t.id))
                .map(|t| t.id.clone())
                .collect()
        };
        if !missing.is_empty() {
            self.store.update(cx, |store, cx| {
                for id in missing {
                    store.ensure_thread(&id, cx);
                }
            });
        }
        let entities: Vec<(ThreadId, Entity<crate::store::ThreadState>)> = {
            let store = self.store.read(cx);
            active
                .iter()
                .filter_map(|t| {
                    store
                        .threads
                        .get(&t.id)
                        .map(|state| (t.id.clone(), state.clone()))
                })
                .collect()
        };
        for (id, state) in entities {
            if !self.safety_subs.contains_key(&id) {
                let sub = cx.observe(&state, |this, state, cx| {
                    // While its agent writes, item events arrive many times: the list is read
                    // again when the turn ends (the workspace's update) instead.
                    let busy = {
                        let id = state.read(cx).id.clone();
                        let store = this.store.read(cx);
                        store.workspace.thread(&id).is_some_and(|t| {
                            matches!(
                                t.status,
                                ThreadStatus::Running | ThreadStatus::WaitingApproval
                            )
                        })
                    };
                    if !busy {
                        this.read_again(cx);
                    }
                });
                self.safety_subs.insert(id, sub);
            }
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let alerts = {
            let store = self.store.read(cx);
            let mut edits: HashMap<ThreadId, Edits> = HashMap::new();
            for thread in &active {
                let Some(model) = store
                    .threads
                    .get(&thread.id)
                    .and_then(|state| state.read(cx).model.as_ref())
                else {
                    continue;
                };
                let changes = thread_safety::edits_of(model, &project, now_ms);
                if !changes.files.is_empty() || !changes.real.is_empty() {
                    edits.insert(thread.id.clone(), changes);
                }
            }
            let checks = thread_safety::checks_of(&self.store, &active);
            let threads: Vec<Thread> = store
                .workspace
                .threads
                .iter()
                .filter(|t| t.project_id == self.project)
                .cloned()
                .collect();
            thread_safety::alerts(&project, &threads, &edits, &checks, now_ms)
        };
        if self.alerts != alerts {
            self.alerts = alerts;
            self.is_measured = false;
        }
        self.refresh_checks(&active, cx);
    }

    /// Asks git, read only, what each thread with its own copy and work merges into.
    fn refresh_checks(&mut self, active: &[Thread], cx: &mut Context<Self>) {
        for thread in active {
            let should = matches!(&thread.workspace, ThreadWorkspace::Worktree { .. })
                && thread.glance.has_work
                && !thread.landed
                && !matches!(
                    thread.status,
                    ThreadStatus::Running | ThreadStatus::WaitingApproval
                );
            if !should {
                thread_safety::forget(&self.store, &thread.id);
                self.checked.remove(&thread.id);
                continue;
            }
            let signature = format!(
                "{}|{}|{}",
                thread.updated_at_ms, thread.glance.has_work, thread.landed
            );
            if self.checked.get(&thread.id) == Some(&signature)
                || self.checking.contains(&thread.id)
            {
                continue;
            }
            self.checked.insert(thread.id.clone(), signature);
            self.checking.insert(thread.id.clone());
            let id = thread.id.clone();
            let body = Request::LookAtMerge {
                thread_id: id.clone(),
            };
            request_in(&self.store, body, cx, move |this, answer, cx| {
                this.checking.remove(&id);
                if let Ok(Response::Merge { look }) = answer {
                    thread_safety::remember(&this.store, &id, Check::of(&look));
                }
                this.read_again(cx);
            });
        }
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn artifacts(&self) -> Entity<ArtifactsView> {
        self.made.clone()
    }

    pub(crate) fn waiting(&self) -> &[ThreadId] {
        &self.waiting
    }

    fn count(&mut self, cx: &App) {
        self.counts.clear();
        for artifact in self.made.read(cx).all() {
            *self.counts.entry(artifact.thread_id.clone()).or_default() += 1;
        }
    }

    pub(super) fn list(&mut self, cx: &mut Context<Self>) {
        let pointer = self.pointer.upgrade();
        let is_held = pointer.is_some_and(|p| self.has_menu || *p.read(cx));
        let was_held = self.held > 0;
        if self.read_rows(is_held && !self.rows.is_empty(), cx) || (was_held && !is_held) {
            // (What was held may lie otherwise now.)
            self.is_measured = false;
            cx.notify();
        }
    }

    /// The person asked for something else: it is drawn again whatever comes of it.
    pub(super) fn list_again(&mut self, is_held: bool, cx: &mut Context<Self>) {
        self.read_rows(is_held, cx);
        self.is_measured = false;
        cx.notify();
    }

    /// Whether the rows read otherwise now.
    fn read_rows(&mut self, is_held: bool, cx: &mut Context<Self>) -> bool {
        let all = self.made.read(cx).all();
        // The last of them went: back to the list.
        self.shows_grid &= !all.is_empty();
        self.shelf.list(all, &self.look.query, is_held);
        let shows = !self.shelf.items.is_empty() && self.look.filter == Filter::Everything;
        self.look.has_shelf = shows;
        let store = self.store.read(cx);
        let threads = (store.workspace.threads.iter()).filter(|t| t.project_id == self.project);
        let read = Read::new(
            threads,
            &store.unread,
            &self.words,
            &self.counts,
            &self.alerts,
            &self.look,
        );
        let rows = match is_held {
            true => read.held(&self.rows),
            false => read.rows(&mut self.index),
        };
        self.waiting = read.waiting();
        self.held = if is_held { self.rows.len() } else { 0 };
        let is_new = rows != self.rows;
        if is_new {
            self.rows = rows;
            self.clock = None;
        }
        is_new
    }

    /// How high each row is. A width or a font is only known where it is drawn.
    fn measure(&mut self, window: &Window, cx: &App) {
        let width = self.width.get();
        let is_same_width = self.measured_width == width;
        if std::mem::replace(&mut self.is_measured, true) && is_same_width {
            return;
        }
        self.measured_width = width;
        let made = self.made.read(cx);
        let mut pictures: HashMap<&ThreadId, Vec<ArtifactId>> = HashMap::new();
        for artifact in made.all() {
            if made.may_have_picture(&artifact.id) {
                let of = pictures.entry(&artifact.thread_id).or_default();
                of.push(artifact.id.clone());
            }
        }
        let shelf = self.shelf.height(&self.look.query);
        let shapes: Vec<Shape> = (self.rows.iter().enumerate())
            .map(|(ix, row)| {
                let before = self.shapes.get(ix).filter(|_| ix < self.held);
                match (before, row) {
                    // Nothing moves under the pointer.
                    (Some(before), _) if is_same_width || matches!(row, Row::Gone) => {
                        before.clone()
                    }
                    (_, Row::Thread(line)) => {
                        let own = pictures.get(&line.id).map_or(&[][..], Vec::as_slice);
                        Shape::of(row, shelf, own, width, window)
                    }
                    _ => Shape::of(row, shelf, &[], width, window),
                }
            })
            .collect();
        if shapes != self.shapes || self.sizes.len() != shapes.len() {
            let sizes = shapes.iter().map(|shape| size(px(0.), px(shape.height)));
            self.sizes = Rc::new(sizes.collect());
            self.shapes = shapes;
        }
    }

    // -- what the person does with it -------------------------------------------

    pub(super) fn open(&mut self, id: ThreadId, beside: bool, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| match beside {
            true => s.open_pane(id, cx),
            false => s.open_beside(id, cx),
        });
    }

    pub(super) fn ask_for_a_thread(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ListEvent::AskForThread);
    }

    pub(super) fn fold(&mut self, group: Group, cx: &mut Context<Self>) {
        let is_folded = self.rows.iter().any(
            |row| matches!(row, Row::Heading { group: g, is_folded: true, .. } if *g == group),
        );
        if is_folded {
            self.look.folded.remove(&group);
        } else {
            self.look.folded.insert(group);
        }
        self.look.chose_resolved |= group == Group::Resolved;
        // Asked for, so everything may take its place.
        self.list_again(false, cx);
    }

    pub(super) fn show_whole(&mut self, group: Group, cx: &mut Context<Self>) {
        self.look.whole.insert(group);
        self.list_again(false, cx);
    }

    pub(super) fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.look.filter = filter;
        self.to_the_top();
        self.list_again(false, cx);
    }

    pub(super) fn to_the_top(&self) {
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    pub(crate) fn show_grid(&mut self, shows: bool, cx: &mut Context<Self>) {
        self.shows_grid = shows;
        self.pointed = None;
        if shows {
            self.shelf.made_by = None;
            self.list_again(false, cx);
        }
        cx.notify();
    }

    /// The group's threads, whatever hid them.
    pub(crate) fn reveal(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.shows_grid = false;
        self.look.filter = Filter::Everything;
        self.look.folded.remove(&group);
        self.set_search("", window, cx);
        let at = (self.rows.iter())
            .position(|row| matches!(row, Row::Heading { group: g, .. } if *g == group));
        if let Some(at) = at {
            self.scroll.scroll_to_item(at, ScrollStrategy::Top);
        }
    }

    // -- the search -------------------------------------------------------------

    fn type_on(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.search.read(cx).value().trim().is_empty() {
            self.look_for("", cx);
            return;
        }
        self.typed = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            _ = this.update(cx, |this, cx| {
                let typed = this.search.read(cx).value();
                this.look_for(&typed, cx);
            });
        }));
    }

    fn look_for(&mut self, typed: &str, cx: &mut Context<Self>) {
        self.typed = None;
        let query = Query::new(typed);
        if query == self.look.query {
            return;
        }
        self.look.query = query.clone();
        self.look.told = HashSet::new();
        self.shelf.to_the_start();
        self.made.update(cx, |made, cx| made.look_for(&query, cx));
        self.list_again(false, cx);
        if query.is_empty() {
            return;
        }
        // What a thread was told only the engine knows.
        let request = Request::SearchThreads {
            query: query.typed.clone(),
            limit: TOLD,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| {
            if let Ok(Response::SearchHits { hits }) = answer
                && this.look.query == query
            {
                let told = hits.into_iter().filter(|hit| hit.from_user);
                this.look.told = told.map(|hit| hit.thread_id).collect();
                this.list(cx);
            }
        });
    }

    /// At once, without the moment's wait.
    fn set_search(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        let words = SharedString::from(words.to_owned());
        self.search
            .update(cx, |s, cx| s.set_value(words.clone(), window, cx));
        self.look_for(&words, cx);
        self.list_again(false, cx);
    }

    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_search("", window, cx);
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    /// The field, with what is in it selected.
    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..s.value().len(), cx);
        });
    }

    /// Esc: what is typed goes, then the field.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.read(cx).value().is_empty() {
            cx.emit(ListEvent::Leave);
        } else {
            self.clear_search(window, cx);
        }
    }

    /// Return in the field: what stands first.
    fn open_first(&mut self, cx: &mut Context<Self>) {
        // (Return may come before the moment is over.)
        let typed = self.search.read(cx).value();
        self.look_for(&typed, cx);
        if self.look.query.is_empty() {
            return;
        }
        let threads = |this: &Self| {
            this.rows.iter().find_map(|row| match row {
                Row::Thread(line) => Some(Target::Thread(line.id.clone())),
                _ => None,
            })
        };
        let first = match self.shows_grid {
            true => (self.made.read(cx).lines().first()).map(|l| Target::Artifact(l[0].clone())),
            false => threads(self).or_else(|| {
                let first = self.shelf.items.first();
                first.map(|id| Target::Artifact(id.clone()))
            }),
        };
        if let Some(first) = first {
            self.open_target(first, cx);
        }
    }

    fn open_target(&mut self, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Thread(id) => self.open(id, false, cx),
            Target::Artifact(artifact_id) => self.store.update(cx, |_, cx| {
                cx.emit(StoreEvent::OpenArtifact { artifact_id })
            }),
        }
    }

    // -- the keyboard -----------------------------------------------------------

    /// What the arrows go through, line by line: a thread is one, and so are the shelf's cards.
    fn lines(&self, cx: &App) -> Vec<Vec<Target>> {
        let cards = |ids: &[ArtifactId]| ids.iter().cloned().map(Target::Artifact).collect();
        if self.shows_grid {
            let lines = self.made.read(cx).lines();
            return lines.iter().map(|line| cards(line)).collect();
        }
        let line = |row: &Row| match row {
            Row::Thread(line) => Some(vec![Target::Thread(line.id.clone())]),
            Row::Shelf if self.shelf.shows_cards(&self.look.query) => {
                Some(cards(&self.shelf.items)).filter(|cards: &Vec<_>| !cards.is_empty())
            }
            _ => None,
        };
        self.rows.iter().filter_map(line).collect()
    }

    fn point_at(&mut self, place: (usize, usize), lines: &[Vec<Target>], cx: &mut Context<Self>) {
        let Some(line) = lines.get(place.0.min(lines.len().saturating_sub(1))) else {
            self.pointed = None;
            return cx.notify();
        };
        let column = place.1.min(line.len() - 1);
        self.place = (place.0.min(lines.len() - 1), column);
        self.pointed = line.get(column).cloned();
        // Into view.
        if self.shows_grid {
            self.made.read(cx).reveal(self.place.0);
            let id = self.pointed.as_ref().and_then(|target| match target {
                Target::Artifact(id) => Some(id.clone()),
                Target::Thread(_) => None,
            });
            let keys = self.keys.clone();
            self.made.update(cx, |made, cx| made.point(id, &keys, cx));
        } else {
            let at = self.rows.iter().position(|row| match (row, &self.pointed) {
                (Row::Thread(line), Some(Target::Thread(id))) => line.id == *id,
                (Row::Shelf, Some(Target::Artifact(_))) => true,
                _ => false,
            });
            if let Some(at) = at {
                self.scroll.scroll_to_item(at, ScrollStrategy::Top);
            }
            if let Some(Target::Artifact(id)) = &self.pointed {
                self.shelf.reveal(id);
            }
        }
        cx.notify();
    }

    /// Something in the list was pressed: the arrows go through it from now on. Who pressed it with a key goes on from there with Tab.
    pub(super) fn takes_keys(
        &self,
        pressed: &gpui_kit::ClickEvent,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !matches!(pressed, gpui_kit::ClickEvent::Keyboard(_)) {
            self.keys.focus(window, cx);
        }
    }

    /// The list was made again: the keys stay with what they were for, or go to what took its place.
    fn follow_pointed(&mut self, cx: &mut Context<Self>) {
        let Some(pointed) = &self.pointed else {
            return;
        };
        let lines = self.lines(cx);
        let same = lines.iter().enumerate().find_map(|(at, line)| {
            let column = line.iter().position(|target| target == pointed)?;
            Some((at, column))
        });
        match same {
            Some(place) => self.place = place,
            None => {
                self.point_at(self.place, &lines, cx);
                self.slipped = Some(cx.background_executor().now());
            }
        }
    }

    /// Down from the search field. False: nothing is listed.
    fn enter_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let lines = self.lines(cx);
        if lines.is_empty() {
            return false;
        }
        self.keys.focus(window, cx);
        self.point_at((0, 0), &lines, cx);
        true
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keys.is_focused(window) {
            return;
        }
        let Some(press) = press(event, cx) else {
            return;
        };
        cx.stop_propagation();
        let is_step = matches!(press, Press::Up | Press::Down | Press::Left | Press::Right);
        // Held down, ⌫ never empties a list.
        if event.is_held && !is_step {
            return;
        }
        self.follow_pointed(cx);
        // It was meant for a row that is gone, not for the one that stands there since a moment.
        let now = cx.background_executor().now();
        let is_new = (self.slipped).is_some_and(|then| now.duration_since(then) < SEEN);
        if is_new && matches!(press, Press::Open | Press::Rename | Press::Delete) {
            return;
        }
        let (line, column) = self.place;
        let Some(pointed) = self.pointed.clone() else {
            if press == Press::Leave {
                cx.emit(ListEvent::Leave);
            } else {
                self.focus_search(window, cx);
            }
            return;
        };
        match press {
            Press::Leave => cx.emit(ListEvent::Leave),
            Press::ToSearch => self.focus_search(window, cx),
            Press::Up if line == 0 => self.focus_search(window, cx),
            Press::Up => self.point_at((line - 1, column), &self.lines(cx), cx),
            Press::Down => {
                // On the last one before "Show more" it goes on.
                if let Some(group) = self.more_after(&pointed) {
                    self.show_whole(group, cx);
                }
                let lines = self.lines(cx);
                if line + 1 < lines.len() {
                    self.point_at((line + 1, column), &lines, cx);
                }
            }
            Press::Left if column > 0 => self.point_at((line, column - 1), &self.lines(cx), cx),
            Press::Left => {}
            Press::Right => {
                let lines = self.lines(cx);
                if column + 1 < lines[line].len() {
                    self.point_at((line, column + 1), &lines, cx);
                }
            }
            Press::Open => self.open_target(pointed, cx),
            Press::Rename => match pointed {
                Target::Thread(id) => cx.emit(ListEvent::Rename(id)),
                target => self.open_target(target, cx),
            },
            Press::Delete => match pointed {
                Target::Thread(id) => {
                    crate::workspace::deleting::delete_threads(&self.store, vec![id], cx);
                }
                Target::Artifact(id) => {
                    let made = self.made.read(cx).all();
                    let of = made.iter().find(|artifact| artifact.id == id);
                    if let Some(title) = of.map(super::artifacts::title) {
                        super::made::delete(&self.store, id, title, cx);
                    }
                }
            },
        }
    }

    /// The group whose "Show more" stands right under `target`.
    fn more_after(&self, target: &Target) -> Option<Group> {
        let is_it = |row: &Row| matches!((row, target), (Row::Thread(line), Target::Thread(id)) if line.id == *id);
        let at = self.rows.iter().position(is_it)?;
        match self.rows.get(at + 1)? {
            Row::More { group, .. } => Some(*group),
            _ => None,
        }
    }

    // -- drawing ----------------------------------------------------------------

    fn search_box(&self, p: &Palette, window: &Window, cx: &Context<Self>) -> AnyElement {
        let field = self.search.read(cx);
        let is_empty = field.value().is_empty();
        let is_focused = field.focus_handle(cx).is_focused(window);
        let hint = crate::keymap::hint("search_threads", cx);
        let clear = div().id("clear-search");
        #[cfg(all(test, feature = "test-support"))]
        let clear = clear.debug_selector(|| "clear search".into());
        let clear = clear
            .size(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(p.muted_foreground)
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .says("Clear the search")
            .child(Icon::new(IconName::X).size(px(14.)))
            .claims_press()
            .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)));
        let place = div().id("search-box");
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "search threads".into());
        place
            .key_context(super::KEY_CONTEXT)
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(38.))
            .pl(px(13.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(3.))
            .rounded(px(11.))
            .bg(p.muted)
            .when(is_focused, |d| {
                d.child(crate::ink::outline(aere_ink::Corners::Card, p.foreground))
            })
            .child(
                Icon::new(IconName::Search)
                    .size(px(16.))
                    .flex_none()
                    .text_color(p.muted_foreground),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search)
                        .appearance(false)
                        .text_size(px(14.5)),
                ),
            )
            .when(!is_empty, |d| d.child(clear))
            .when(is_empty && !hint.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .pr(px(2.))
                        .text_size(px(12.5))
                        .text_color(p.muted_foreground)
                        .child(hint),
                )
            })
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.escape(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                cx.stop_propagation();
                this.enter_list(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                this.open_first(cx);
            }))
            .into_any_element()
    }

    /// The agents that have a thread here, by name.
    fn agents(&self, cx: &App) -> Vec<(String, String)> {
        let threads = self.store.read(cx).workspace.threads.iter();
        let here = threads.filter(|t| t.project_id == self.project && is_listed(t));
        let ids: HashSet<&HarnessId> = here.map(|t| &t.harness).collect();
        let named = ids.into_iter().map(|id| {
            let name = crate::workspace::harness_name(id).to_owned();
            (name, id.as_str().to_owned())
        });
        let mut agents: Vec<_> = named.collect();
        agents.sort();
        agents
    }

    fn filter_button(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let is_on = self.look.filter != Filter::Everything;
        let color = if is_on { p.red } else { p.muted_foreground };
        let agents = self.agents(cx);
        let chosen = self.look.filter.clone();
        let view = cx.weak_entity();
        let watch = view.clone();
        let button = buttons::glyph("filter-threads");
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "filter threads".into());
        button
            .size(px(34.))
            .p_0()
            .rounded(px(10.))
            .when(is_on, |b| b.bg(p.muted))
            .tip("Filter threads")
            .child(crate::ink::mark(&aere_ink::FEWER, color))
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                let item = |name: String, filter: Filter| {
                    let view = view.clone();
                    PopupMenuItem::new(name)
                        .checked(chosen == filter)
                        .on_click(move |_, _, cx| {
                            let filter = filter.clone();
                            _ = view.update(cx, |view, cx| view.set_filter(filter, cx));
                        })
                };
                let mut menu = menu
                    .item(item("Everything".into(), Filter::Everything))
                    .separator()
                    .item(item("New Since You Looked".into(), Filter::Unread))
                    .item(item("With a Pull Request".into(), Filter::PullRequest))
                    .item(item("With an Artifact".into(), Filter::Artifact));
                if agents.len() > 1 {
                    menu = menu.separator();
                    for (name, id) in &agents {
                        menu = menu.item(item(name.clone(), Filter::Agent(id.clone())));
                    }
                }
                menu
            })
            .on_open_change(move |open, _, cx| {
                let open = *open;
                _ = watch.update(cx, |view, cx| {
                    view.has_menu = open;
                    view.list(cx);
                });
            })
            .into_any_element()
    }

    /// Over the whole of the artifacts: the way back, and how many there are.
    fn grid_bar(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let back = div().id("back-to-threads");
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "back to threads".into());
        let words = self.made.read(cx).summary();
        div()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .child(
                back.h_full()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(14.))
                    .text_color(p.muted_foreground)
                    .cursor_pointer()
                    .hover(|d| d.text_color(p.foreground))
                    .child(
                        Icon::new(IconName::ArrowLeft)
                            .size(px(15.))
                            .text_color(p.foreground),
                    )
                    .says("Back to the threads")
                    .child("Threads")
                    .on_click(cx.listener(|this, _, _, cx| this.show_grid(false, cx))),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(p.muted_foreground)
                    .child(words),
            )
            .into_any_element()
    }

    /// The times in the rows are drawn again when they read otherwise.
    fn watch_the_clock(&mut self, cx: &mut Context<Self>) {
        if self.clock.is_some() {
            return;
        }
        let threads = self.rows.iter().filter_map(|row| match row {
            Row::Thread(line) => Some(line.since_ms),
            _ => None,
        });
        let made = self.made.read(cx).all().iter().map(|a| a.updated_at_ms);
        let made = made.filter(|_| self.look.has_shelf);
        let now = chrono::Utc::now().timestamp_millis();
        self.clock = time_stands_for(threads.chain(made), now).map(|stands| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(stands).await;
                _ = this.update(cx, |this, cx| {
                    this.clock = None;
                    cx.notify();
                });
            })
        });
    }
}

impl Render for ThreadsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        // It lives as long as the list is drawn frame after frame.
        let pointer = window.use_keyed_state("pointer", cx, |_, _| false);
        if pointer.downgrade() != self.pointer {
            self.pointer = pointer.downgrade();
            self.has_menu = false;
            self.list_again(false, cx);
        }
        self.measure(window, cx);
        self.follow_pointed(cx);
        self.watch_the_clock(cx);
        let shows_grid = self.shows_grid;
        let top = div()
            .flex_none()
            .px(px(PADDING))
            .pt(px(12.))
            .pb(px(4.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(shows_grid, |d| d.child(self.grid_bar(&p, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    // (Its mark ends where the rows do.)
                    .when(!shows_grid, |d| d.mr(px(-6.)))
                    .child(self.search_box(&p, window, cx))
                    .when(!shows_grid, |d| d.child(self.filter_button(&p, cx))),
            )
            .when(shows_grid, |d| {
                let filters = self.made.update(cx, |made, cx| made.filter_bar(&p, cx));
                d.child(div().pt(px(6.)).child(filters))
            });
        let (width, id) = (self.width.clone(), cx.entity_id());
        let list = div()
            .id("project-threads-list")
            // (Not while a button in it has the keys: Tab goes on from there.)
            .when(self.keys.is_focused(window), |d| d.key_context(KEY_CONTEXT))
            .track_focus(&self.keys)
            .on_key_down(cx.listener(Self::on_key))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                _ = this.pointer.update(cx, |pointer, _| *pointer = *is_over);
                this.list(cx);
            }))
            .child(
                canvas(
                    move |area, _, cx| {
                        let new = f32::from(area.size.width);
                        if width.replace(new) != new {
                            cx.notify(id);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        // How it lies isn't known before it was drawn once.
        if self.width.get() == 0. {
            window.request_animation_frame();
        }
        let none = shows_grid.then(|| self.made.update(cx, |made, cx| made.finds_none(&p, cx)));
        let list = if let Some(none) = none.flatten() {
            list.child(div().px(px(PADDING)).pt(px(18.)).child(none))
        } else if shows_grid {
            list.child(self.made.clone())
        } else if self.width.get() > 0. {
            list.child(
                v_virtual_list(
                    cx.entity(),
                    "project-threads",
                    self.sizes.clone(),
                    |this, range, window, cx| {
                        let p = Palette::of(cx);
                        let shown =
                            range.start.min(this.shapes.len())..range.end.min(this.shapes.len());
                        for shape in &this.shapes[shown.clone()] {
                            for id in shape.pictures() {
                                this.made.update(cx, |made, cx| made.want_picture(id, cx));
                            }
                        }
                        shown
                            .map(|ix| this.row(ix, &p, window, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
        } else {
            list
        };
        div()
            .size_full()
            .flex()
            .justify_center()
            .bg(p.background)
            .child(
                div()
                    .w_full()
                    .max_w(px(COLUMN))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(top)
                    .child(list),
            )
    }
}
