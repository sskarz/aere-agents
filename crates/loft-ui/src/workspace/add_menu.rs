// Changed for Aere Agents: new here.
//! What is behind the + of a message box: files, images, and the folders of the chat, which stand nowhere else. The folders come in the place of the
//! tiles, and what can be done with one in the place of those.

use super::SHOW_IN;
use crate::folder_search::{self, FolderSearch, FolderSearchEvent, Own, ROW, WIDE};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, ConnState, Step};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, ease_out_quint, prelude::FluentBuilder as _, px, svg,
};
use loft_protocol::{
    AddedCopy, AddedFolder, Project, Request, Response, Thread, ThreadId, folder_name,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How wide the tiles are together.
const TILES_WIDE: f32 = 288.;
/// One page comes in the place of the other, from the side it is on.
const SLIDES: Duration = Duration::from_millis(240);
const FAR: f32 = 18.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AddEvent {
    Files,
    Images,
    /// The system's own panel is to show.
    Browse,
    /// A new chat, to begin in another folder.
    Another,
    /// Apple's installer for its developer tools is to open.
    GetTools,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
enum Page {
    Tiles,
    Folders,
    /// What can be done with this one.
    Folder(String),
}

/// A folder of the chat's.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mine {
    path: String,
    /// It can be worked on in a copy, as far as it is known.
    is_git: bool,
    /// A copy needs Apple's developer tools, which aren't there.
    needs_tools: bool,
    own_copy: bool,
    pub waits: bool,
    /// The person took it out, and the agent that runs has it still.
    leaves: bool,
    /// The one a chat outside projects begins in.
    is_first: bool,
    /// That goes on as it began.
    is_used: bool,
    can_go: bool,
    /// Where the chat works for it.
    place: PathBuf,
}

/// The folders of `chat` that aren't its project's, as they stand behind the +. `project`: `None` for a chat outside projects.
pub(super) fn folders_of_chat(
    chat: &Thread,
    project: Option<&Project>,
    found: impl Fn(&str) -> Option<Found>,
) -> Vec<Mine> {
    let is_begun = chat.is_started() || chat.parent.is_some();
    let first = chat.folder.as_ref().filter(|_| project.is_none());
    let first = first.map(|path| Mine {
        path: path.clone(),
        is_git: chat.workspace.is_apart() || found(path).is_some(),
        needs_tools: found(path) == Some(Found::NeedsTools),
        own_copy: chat.workspace.is_apart(),
        waits: false,
        leaves: false,
        is_first: true,
        is_used: is_begun,
        can_go: !is_begun,
        place: match is_begun {
            true => PathBuf::from(&chat.cwd),
            false => PathBuf::from(path),
        },
    });
    let is_projects = |added: &AddedFolder| {
        let has = |project: &Project| project.folders.iter().any(|f| f.path == added.path);
        added.is_projects && project.is_some_and(has)
    };
    // (One that only the end of its agent keeps is gone in a moment.)
    let is_there = |added: &&AddedFolder| (!added.leaves || added.waits) && !is_projects(added);
    let added = chat.added.iter().filter(is_there);
    let added = added.map(|added| Mine {
        path: added.path.clone(),
        is_git: added.is_git,
        needs_tools: false,
        own_copy: added.own_copy,
        waits: added.waits,
        leaves: added.leaves,
        is_first: false,
        is_used: added.is_used || added.copy.is_some(),
        can_go: true,
        place: match &added.copy {
            Some(copy) => in_copy(copy, &added.path),
            None => PathBuf::from(&added.path),
        },
    });
    first.into_iter().chain(added).collect()
}

/// What is known of a folder that there can be copies of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Found {
    Git,
    /// Once Apple's developer tools are there.
    NeedsTools,
}

/// The folder in the copy of its repository.
fn in_copy(copy: &AddedCopy, folder: &str) -> PathBuf {
    let place = PathBuf::from(&copy.path);
    match Path::new(folder).strip_prefix(&copy.repo) {
        Ok(inside) if inside != Path::new("") => place.join(inside),
        _ => place,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    /// It is worked on in a copy, or right there.
    Copies(bool),
    GetTools,
    Show,
    ToProject,
    Another,
    Remove,
}

fn acts(folder: &Mine, is_here: bool, is_in_project: bool) -> Vec<Act> {
    let mut acts = Vec::new();
    if folder.is_git && !folder.is_used {
        acts.extend([Act::Copies(true), Act::Copies(false)]);
        if is_here && folder.needs_tools {
            acts.push(Act::GetTools);
        }
    }
    if is_here {
        acts.push(Act::Show);
    }
    if is_in_project {
        acts.push(Act::ToProject);
    }
    if folder.is_first && folder.is_used {
        acts.push(Act::Another);
    }
    if folder.can_go {
        acts.push(Act::Remove);
    }
    acts
}

pub(super) struct AddMenu {
    store: Entity<AppStore>,
    search: Entity<FolderSearch>,
    focus: FocusHandle,
    /// The chat it is open for.
    chat: Option<ThreadId>,
    /// Whether the message can have more files.
    has_room: bool,
    page: Page,
    /// The arrow keys' place on a page without a field: none before one was pressed.
    at: Option<usize>,
    /// What stood there on a folder's page: it changes as the chat goes on.
    on: Option<Act>,
    /// How often another page came since it opened, and from which side.
    turned: usize,
    goes_back: bool,
    /// Whether these folders have saved versions, once the engine said so, and those it was asked about.
    found: HashMap<String, Option<Found>>,
    asked: HashSet<String>,
    _subs: [Subscription; 2],
}

impl EventEmitter<AddEvent> for AddMenu {}

impl Focusable for AddMenu {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.page {
            Page::Folders => self.search.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

impl AddMenu {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = {
            let store = store.clone();
            cx.new(|cx| FolderSearch::new(store, window, cx))
        };
        let subs = [
            cx.subscribe_in(&search, window, Self::searched),
            cx.observe(&store, |this, _, cx| {
                if this.chat.is_some() {
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            search,
            focus: cx.focus_handle(),
            chat: None,
            has_room: true,
            page: Page::Tiles,
            at: None,
            on: None,
            turned: 0,
            goes_back: false,
            found: HashMap::new(),
            asked: HashSet::new(),
            _subs: subs,
        }
    }

    pub fn is_open_for(&self, chat: &ThreadId) -> bool {
        self.chat.as_ref() == Some(chat)
    }

    pub fn chat(&self) -> Option<&ThreadId> {
        self.chat.as_ref()
    }

    /// It opens, with its folders right away if `at_folders`.
    pub fn opens(
        &mut self,
        chat: ThreadId,
        has_room: bool,
        at_folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.chat, self.has_room) = (Some(chat), has_room);
        (self.page, self.at, self.turned) = (Page::Tiles, None, 0);
        self.asked.clear();
        // (It may have been closed on the page with the field.)
        window.focus(&self.focus, cx);
        if at_folders {
            self.turns_to(Page::Folders, false, window, cx);
            self.turned = 0;
        }
        cx.notify();
    }

    pub fn closes(&mut self, cx: &mut Context<Self>) {
        if self.chat.take().is_some() {
            cx.notify();
        }
    }

    fn turns_to(
        &mut self,
        page: Page,
        goes_back: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if page == Page::Folders {
            let own = own(&self.folders(cx));
            self.search
                .update(cx, |search, cx| search.opens(own, window, cx));
        } else {
            window.focus(&self.focus, cx);
        }
        (self.page, self.goes_back, self.at) = (page, goes_back, None);
        self.turned += 1;
        cx.notify();
    }

    fn thread(&self, cx: &App) -> Option<Thread> {
        let chat = self.chat.as_ref()?;
        self.store.read(cx).workspace.thread(chat).cloned()
    }

    /// The chat's project, if it is in one.
    fn project(&self, thread: &Thread, cx: &App) -> Option<Project> {
        let store = self.store.read(cx);
        let project = store.project(&thread.project_id)?;
        (!store.is_chats(project)).then(|| project.clone())
    }

    fn folders(&self, cx: &App) -> Vec<Mine> {
        let Some(thread) = self.thread(cx) else {
            return vec![];
        };
        let project = self.project(&thread, cx);
        let found = |path: &str| self.found.get(path).copied().flatten();
        folders_of_chat(&thread, project.as_ref(), found)
    }

    /// Whether the first folder can be worked on in a copy is asked once, and again after the connection was lost or when the menu opens: never with
    /// every picture drawn, also when the answer is an error. (Of the others the engine says it.)
    fn asks_about_the_first(&mut self, cx: &mut Context<Self>) {
        let folder = self.thread(cx).and_then(|thread| {
            let is_known = thread.workspace.is_apart();
            thread.folder.filter(|_| !is_known)
        });
        let Some(path) = folder else {
            return;
        };
        if matches!(self.store.read(cx).conn, ConnState::Disconnected(_)) {
            self.asked.clear();
        } else if self.asked.insert(path.clone()) {
            let look = Request::LookAtFolder { path: path.clone() };
            let store = self.store.clone();
            crate::store::request_in(&store, look, cx, move |this: &mut Self, answer, cx| {
                if let Ok(Response::Folders { folders }) = answer {
                    let folder = folders.first().filter(|folder| folder.is_git);
                    let found = folder.map(|folder| match folder.needs_tools {
                        true => Found::NeedsTools,
                        false => Found::Git,
                    });
                    this.found.insert(path, found);
                    cx.notify();
                }
            });
        }
    }

    fn searched(
        &mut self,
        _: &Entity<FolderSearch>,
        event: &FolderSearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FolderSearchEvent::Pick(path) => {
                self.steps(Step::Add(path.clone()), cx);
                // (It stays open, with the folder among the chat's.)
                self.search
                    .update(cx, |search, cx| search.was_picked(window, cx));
            }
            FolderSearchEvent::Open(path)
                if (self.folders(cx).iter()).any(|f| f.leaves && f.path == *path) =>
            {
                self.steps(Step::Add(path.clone()), cx);
            }
            FolderSearchEvent::Open(path) => {
                self.turns_to(Page::Folder(path.clone()), false, window, cx);
            }
            FolderSearchEvent::Back => self.turns_to(Page::Tiles, true, window, cx),
            FolderSearchEvent::Browse => cx.emit(AddEvent::Browse),
            FolderSearchEvent::Close => cx.emit(AddEvent::Close),
        }
    }

    fn steps(&self, step: Step, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat.clone() {
            (self.store).update(cx, |store, cx| store.change_chat_folders(chat, step, cx));
        }
    }

    fn does(&mut self, act: Act, folder: &Mine, window: &mut Window, cx: &mut Context<Self>) {
        let path = folder.path.clone();
        let step = match act {
            Act::Copies(own_copy) => {
                if own_copy != folder.own_copy && !(own_copy && folder.needs_tools) {
                    self.steps(Step::Copies(path, own_copy), cx);
                }
                return;
            }
            Act::GetTools => return cx.emit(AddEvent::GetTools),
            Act::Show => {
                cx.reveal_path(&folder.place);
                return cx.emit(AddEvent::Close);
            }
            Act::Another => return cx.emit(AddEvent::Another),
            Act::ToProject => Step::ToProject(path),
            Act::Remove => Step::Remove(path),
        };
        self.steps(step, cx);
        self.turns_to(Page::Folders, true, window, cx);
    }

    /// What Return does on a page without a field, and how many such things there are.
    fn presses(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.page.clone() {
            Page::Tiles => match at {
                0 if self.has_room => cx.emit(AddEvent::Files),
                1 if self.has_room => cx.emit(AddEvent::Images),
                2 => self.turns_to(Page::Folders, false, window, cx),
                _ => {}
            },
            Page::Folder(path) => {
                let folder = self.folders(cx).into_iter().find(|f| f.path == path);
                let act = folder.and_then(|f| Some((*self.acts(&f, cx).get(at)?, f)));
                if let Some((act, folder)) = act {
                    self.does(act, &folder, window, cx);
                }
            }
            Page::Folders => {}
        }
    }

    fn acts(&self, folder: &Mine, cx: &App) -> Vec<Act> {
        let is_in_project = (self.thread(cx)).is_some_and(|t| self.project(&t, cx).is_some());
        acts(folder, !self.store.read(cx).is_elsewhere(), is_in_project)
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let is_ours = |key: &str| {
            ["enter", "space", "backspace", "up", "down", "left", "right"].contains(&key)
        };
        if self.page != Page::Folders && is_ours(&event.keystroke.key) {
            cx.stop_propagation();
        }
        let mut acts = Vec::new();
        let (count, is_page) = match &self.page {
            Page::Tiles => (3, false),
            Page::Folders => return,
            Page::Folder(path) => {
                let folders = self.folders(cx);
                let folder = folders.iter().find(|folder| folder.path == *path);
                acts = folder.map_or(vec![], |folder| self.acts(folder, cx));
                (acts.len(), true)
            }
        };
        let last = count.saturating_sub(1);
        match (event.keystroke.key.as_str(), is_page) {
            ("right", false) | ("down", true) => {
                self.at = Some(self.at.map_or(0, |at| (at + 1).min(last)));
            }
            ("left", false) | ("up", true) => {
                self.at = Some(self.at.map_or(last, |at| at.saturating_sub(1)));
            }
            ("left" | "backspace", true) => self.turns_to(Page::Folders, true, window, cx),
            ("enter" | "space", _) => match self.at {
                // (Another took its place.)
                Some(at) if is_page && acts.get(at) != self.on.as_ref() => self.at = None,
                Some(at) => return self.presses(at, window, cx),
                None => return,
            },
            _ => return,
        }
        self.on = self.at.and_then(|at| acts.get(at).copied());
        cx.notify();
    }

    fn tiles(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let folders = self.folders(cx);
        let waits = folders.iter().any(|folder| folder.waits);
        let count = (!folders.is_empty()).then(|| {
            h_flex()
                .debug_selector(move || {
                    let kind = if waits { "waiting" } else { "count" };
                    format!("folders {kind}")
                })
                .absolute()
                .top(px(6.))
                .left_1_2()
                .ml(px(7.))
                .min_w(px(17.))
                .h(px(17.))
                .px(px(4.))
                .justify_center()
                .items_center()
                .rounded(px(9.))
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .map(|d| match waits {
                    true => (d.bg(p.background).text_color(p.muted_foreground))
                        .border(px(1.4))
                        .border_dashed()
                        .border_color(p.muted_foreground),
                    false => d.bg(p.foreground).text_color(p.background),
                })
                .child(folders.len().to_string())
        });
        let attach = crate::keymap::display("secondary-u");
        let mut count = count.map(IntoElement::into_any_element);
        let tiles = [
            ("files", "Files", FILES, format!("Attach files ({attach})")),
            ("images", "Images", IMAGES, "Attach images".to_owned()),
            (
                "folder",
                "Folder",
                FOLDER,
                "Folders of this chat".to_owned(),
            ),
        ];
        let tiles = tiles
            .into_iter()
            .enumerate()
            .map(|(ix, (name, word, drawing, says))| {
                let works = self.has_room || name == "folder";
                let ink = if works {
                    p.foreground
                } else {
                    p.faint_foreground
                };
                let hover = p.hover;
                v_flex()
                    .id(name)
                    .debug_selector(move || format!("add-{name}"))
                    .role(gpui_kit::Role::Button)
                    .aria_label(says.clone())
                    .relative()
                    .flex_1()
                    .h(px(74.))
                    .gap(px(7.))
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .text_color(ink)
                    .child(svg().data(drawing).size(px(26.)).text_color(ink))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(px(17.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(word),
                    )
                    .when(self.at == Some(ix), |d| d.bg(hover))
                    .has_mark(self.at == Some(ix), word)
                    .when(name == "folder", |d| d.children(count.take()))
                    .when(name != "folder", |d| {
                        d.tooltip(move |window, cx| Tooltip::new(says.clone()).build(window, cx))
                    })
                    .claims_press()
                    .when(works, |d| {
                        (d.cursor_pointer().hover(move |d| d.bg(hover))).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.presses(ix, window, cx);
                            },
                        ))
                    })
            });
        h_flex()
            .debug_selector(|| "add-menu".into())
            .w(px(TILES_WIDE))
            .p(px(6.))
            .gap(px(4.))
            .children(tiles)
            .into_any_element()
    }

    fn page(&self, folder: &Mine, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let project = (self.thread(cx)).and_then(|thread| self.project(&thread, cx));
        let mut list = v_flex().p(px(6.));
        for (ix, act) in self.acts(folder, cx).into_iter().enumerate() {
            let (icon, title, detail) = match act {
                Act::Copies(true) => {
                    let detail = match folder.needs_tools {
                        true => "Needs Apple's developer tools",
                        false => "You merge it",
                    };
                    (IconName::Copy, "Own copy".into(), detail)
                }
                Act::Copies(false) => (IconName::Pencil, "Your files".into(), "Changes them"),
                Act::GetTools => {
                    let title = "Get Apple's Developer Tools…";
                    (IconName::Download, title.into(), "")
                }
                Act::Show => (IconName::FolderOpen, SHOW_IN.into(), ""),
                Act::ToProject => {
                    let name = project.as_ref().map_or("", |project| &project.name);
                    (IconName::Layers, format!("Add to {name}"), "")
                }
                Act::Another => (IconName::Plus, "New Chat in Another Folder".into(), ""),
                Act::Remove => (IconName::X, "Remove".into(), ""),
            };
            let is_on = act == Act::Copies(folder.own_copy);
            let is_off = act == Act::Copies(true) && folder.needs_tools;
            let (hover, says) = (p.hover, title.clone());
            let row = h_flex()
                .id(("folder-act", ix))
                .debug_selector(move || format!("act {says}"))
                .role(gpui_kit::Role::MenuItem)
                .aria_label(title.clone())
                .w_full()
                .h(px(ROW))
                .px(px(10.))
                .gap(px(11.))
                .items_center()
                .rounded(px(9.))
                .map(|d| match is_off {
                    true => d.text_color(p.muted_foreground),
                    false => d.cursor_pointer().hover(move |d| d.bg(hover)),
                })
                .when(self.at == Some(ix), |d| d.bg(hover))
                .has_mark(self.at == Some(ix), title.clone())
                .child(Icon::new(icon).size(px(16.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .when(!detail.is_empty(), |d| {
                    let quiet = div().text_size(px(12.5)).text_color(p.muted_foreground);
                    d.child(quiet.flex_none().child(detail))
                })
                .when(is_on, |d| {
                    d.child(Icon::new(IconName::Check).size(px(16.)).text_color(p.red))
                })
                .claims_press()
                .on_click(cx.listener(move |this, _, window, cx| this.presses(ix, window, cx)));
            list = list.child(row);
            if act == Act::Copies(false) {
                list = list.child(div().h(px(1.)).mx(px(10.)).my(px(5.)).bg(p.border));
            }
        }
        let name = SharedString::from(folder_name(&folder.path).to_owned());
        let full = crate::workspace::tilde_path_str(&folder.path);
        let back = folder_search::back_button(p).on_click(cx.listener(|this, _, window, cx| {
            this.turns_to(Page::Folders, true, window, cx);
        }));
        v_flex()
            .debug_selector(|| "folder page".into())
            .w(px(WIDE))
            .child(
                h_flex()
                    .mx(px(6.))
                    .pt(px(5.))
                    .pb(px(1.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(back)
                    .child(
                        div()
                            .id("folder-name")
                            .flex_1()
                            .min_w_0()
                            .px(px(6.))
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name)
                            .tooltip(move |window, cx| {
                                Tooltip::new(full.clone()).build(window, cx)
                            }),
                    ),
            )
            .child(list)
            .into_any_element()
    }
}

/// As the list shows them.
fn own(folders: &[Mine]) -> Vec<Own> {
    let own = folders.iter().map(|folder| Own {
        path: folder.path.clone(),
        detail: match (folder.leaves, folder.is_git, folder.own_copy) {
            (true, ..) => Some("Still open"),
            (_, true, true) => Some("Own copy"),
            (_, true, false) => Some("Your files"),
            _ => None,
        },
        waits: folder.waits,
        leaves: folder.leaves,
    });
    own.collect()
}

impl Render for AddMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        if self.chat.is_some() {
            self.asks_about_the_first(cx);
        }
        let folders = self.folders(cx);
        let mut page = None;
        if let Page::Folder(path) = &self.page {
            // (One that is gone has no page: it shows as an empty one for as long as it takes to go back.)
            let folder = folders.iter().find(|folder| folder.path == *path);
            page = folder.map(|folder| self.page(folder, &p, cx));
        }
        let page = match (&self.page, page) {
            (Page::Tiles, _) => self.tiles(&p, cx),
            (_, Some(page)) => page,
            (_, None) => {
                let project = self.thread(cx).and_then(|t| self.project(&t, cx));
                let its = project.map(|project| project.folders).unwrap_or_default();
                let its = its.into_iter().map(|folder| folder.path).collect();
                self.search
                    .update(cx, |search, cx| search.has(own(&folders), its, cx));
                self.search.clone().into_any_element()
            }
        };
        let from = if self.goes_back { -FAR } else { FAR };
        let page = div().relative().child(page);
        let page = match self.turned {
            0 => page.into_any_element(),
            turned => page
                .with_animation(
                    ("page", turned),
                    Animation::new(SLIDES).with_easing(ease_out_quint()),
                    move |d, along| d.left(px(from * (1. - along))).opacity(along),
                )
                .into_any_element(),
        };
        div()
            .relative()
            .text_color(p.foreground)
            .when(self.page != Page::Folders, |d| {
                (d.track_focus(&self.focus)).on_key_down(cx.listener(Self::key))
            })
            .child(crate::ink::sheet(p.foreground, &p))
            // (What slides in stays on the sheet.)
            .child(div().relative().overflow_hidden().child(page))
    }
}

/// A page with a turned corner and two lines of writing.
const FILES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 26 26" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.4 4.2C9 3.9 12.300 4.100 15.800 4L20 8.300C20.200 13 19.900 17.500 20 21.900C15.400 22.200 10.900 21.900 6.200 22.100C6 16.200 6.300 10.200 6.400 4.200Z"/><path d="M15.700 4.100C15.900 5.500 15.700 7 15.800 8.400C17.200 8.300 18.600 8.500 19.900 8.300"/><path d="M9.300 12.900C11.700 12.700 14.200 13 16.700 12.800"/><path d="M9.200 16.900C11 16.700 12.900 17 14.600 16.800"/></svg>"#;
/// A picture: a frame, a sun and hills.
const IMAGES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 26 26" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6.100C10 5.800 16 6.200 22.100 6C21.900 10.800 22.200 15.700 22 20.300C16 20.500 10 20.200 3.900 20.400C4.100 15.700 3.800 10.800 4 6.100Z"/><path d="M9.300 9C10.500 8.900 11.200 9.800 11.100 10.800C11 11.900 10 12.500 9 12.300C8 12.100 7.400 11.200 7.700 10.200C7.900 9.500 8.500 9.100 9.300 9Z"/><path d="M4.300 18.800C6.500 16.900 8 15.600 9.700 14.800C11.200 15.700 12.100 16.600 13.200 17.500C14.700 15.500 16 13.700 17.300 12.400C19 13.800 20.400 15.500 21.700 17.200"/></svg>"#;
/// A folder with its tab.
const FOLDER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 26 26" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.700 8C3.600 6.600 4.300 5.800 5.700 5.900C7.200 5.700 8.600 5.900 10.100 5.800L12.400 8.500C15 8.300 17.600 8.500 20.300 8.400C21.700 8.300 22.400 9.100 22.300 10.500C22.500 13.300 22.200 16.200 22.300 19C22.300 20.300 21.600 21 20.300 20.900C15.300 21.100 10.400 20.800 5.500 21C4.300 21 3.600 20.300 3.700 19.100C3.800 15.400 3.500 11.700 3.700 8Z"/></svg>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn chat(more: Value) -> Thread {
        let mut chat = json!({
            "id": "c", "project_id": "p", "title": "Kettles", "harness": "claude",
            "status": "idle", "cwd": "/w", "created_at_ms": 0, "updated_at_ms": 0,
        });
        let more = more.as_object().unwrap().clone();
        chat.as_object_mut().unwrap().extend(more);
        serde_json::from_value(chat).unwrap()
    }

    fn names(folders: &[Mine]) -> Vec<&str> {
        folders.iter().map(|folder| folder.path.as_str()).collect()
    }

    #[test]
    fn a_chats_folders_are_those_the_person_gave_it() {
        let git = Some(Found::Git);
        let mails = json!({"path": "/mails", "is_git": true, "own_copy": true});
        let tea = json!({"path": "/tea", "waits": true, "is_used": true});
        let gone = json!({"path": "/gone", "leaves": true});
        let open = json!({"path": "/open", "leaves": true, "waits": true, "is_git": true});
        let given = json!({"folder": "/site", "added": [mails, tea, gone]});
        // Taken out, one stands there for as long as the agent has it.
        let leaving = chat(json!({"added": [gone, open]}));
        let leaving = own(&folders_of_chat(&leaving, None, |_| git));
        assert_eq!(leaving.len(), 1);
        assert_eq!(leaving[0].detail, Some("Still open"));
        let new = chat(given.clone());
        let all = folders_of_chat(&new, None, |path| (path == "/site").then_some(Found::Git));
        assert_eq!(names(&all), ["/site", "/mails", "/tea"]);
        // What can be said of each before the chat begins.
        let modes = [Act::Copies(true), Act::Copies(false)];
        assert_eq!(
            acts(&all[0], false, false),
            [&modes[..], &[Act::Remove]].concat()
        );
        assert_eq!(
            acts(&all[1], false, false),
            [&modes[..], &[Act::Remove]].concat()
        );
        assert_eq!(
            acts(&all[2], true, true),
            [Act::Show, Act::ToProject, Act::Remove]
        );
        assert_eq!(
            own(&all)
                .iter()
                .map(|own| (own.detail, own.waits))
                .collect::<Vec<_>>(),
            [
                (Some("Your files"), false),
                (Some("Own copy"), false),
                (None, true)
            ]
        );
        // Without Apple's developer tools there is a way to them, where they
        // are missing.
        let tools = folders_of_chat(&new, None, |_| Some(Found::NeedsTools));
        assert_eq!(
            acts(&tools[0], true, false),
            [&modes[..], &[Act::GetTools, Act::Show, Act::Remove]].concat()
        );
        assert_eq!(
            acts(&tools[0], false, false),
            [&modes[..], &[Act::Remove]].concat()
        );
        // The one it began in stays, as it began.
        let mut begun = given;
        begun["started_at_ms"] = json!(1);
        let begun = chat(begun);
        let all = folders_of_chat(&begun, None, |_| git);
        assert_eq!(acts(&all[0], true, false), [Act::Show, Act::Another]);
        assert_eq!(all[0].place, Path::new("/w"));
        // A thread's own folder is its project's, as is what was given to that.
        let project = |folders: &[&str]| -> Project {
            let folders: Vec<_> = folders.iter().map(|path| json!({"path": path})).collect();
            let project = json!({"id": "p", "name": "Shop", "root_path": "/w", "created_at_ms": 0, "folders": folders});
            serde_json::from_value(project).unwrap()
        };
        let mut thread = begun;
        thread.added[0].is_projects = true;
        let its = folders_of_chat(&thread, Some(&project(&["/site", "/mails"])), |_| git);
        assert_eq!(names(&its), ["/tea"]);
        // (Until the person takes it from there again.)
        let its = folders_of_chat(&thread, Some(&project(&["/site"])), |_| git);
        assert_eq!(names(&its), ["/mails", "/tea"]);
    }

    #[test]
    fn a_copy_is_shown_where_the_folder_is_in_it() {
        let copy = AddedCopy {
            path: "/copies/shop".into(),
            repo: "/code/shop".into(),
            branch: "b".into(),
            base: "main".into(),
        };
        assert_eq!(in_copy(&copy, "/code/shop"), Path::new("/copies/shop"));
        let inside = in_copy(&copy, "/code/shop/theme");
        assert_eq!(inside, Path::new("/copies/shop/theme"));
    }
}
