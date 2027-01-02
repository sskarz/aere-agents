// Changed for Aere Agents: new here.
//! What a project's agents made for the person, each with a small picture, the last changed first: the grid behind "All" in the Threads tab,
//! and what the shelf there (`shelf.rs`) shows. A press opens one beside the chat (`project/artifact.rs`).
//!
//! There may be hundreds. Only the rows on the screen are built, and a picture is asked for when its card is.

use super::made::menu;
use super::search::{Query, fold};
use super::{Asking, went_away};
use crate::buttons::{self, Fits as _};
use crate::pictures::SafeImage;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    Icon, Sizable as _, VirtualListScrollHandle, h_flex, v_flex, v_virtual_list,
};
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, Hsla, ImageFormat,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, Pixels, Render,
    ScrollStrategy, SharedString, Size, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Subscription, Task, Window, canvas, div, img, prelude::FluentBuilder as _,
    px, size,
};
use loft_protocol::{
    ArtifactId, ArtifactInfo, ArtifactKind, ErrorBody, ErrorCode, ProjectId, Request, Response,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// A picture is this wide for its height, as the engine draws it.
const PICTURE_SHAPE: f32 = 1.6;
/// The words under it: title, kind/version line and maker/handle line.
const WORDS_HEIGHT: f32 = 76.;
const GAP: f32 = 12.;
/// Ink Ledger Grid: three cards across on a desktop, two on a narrow screen.
const WIDE_COLUMNS: f32 = 560.;
const TWO_COLUMNS: f32 = 260.;
/// Below this the filter bar stacks its rows instead of sharing one.
const WIDE_FILTERS: f32 = 640.;
/// Left and right of them.
pub(super) const MARGIN: f32 = 20.;
/// Room around the cards in the list for what is drawn round the one the arrows are on.
const EDGE: f32 = 7.;
/// Over the first of them.
const TOP: f32 = 14.;
/// The line with a project's name over its artifacts.
const NAME_HEIGHT: f32 = 34.;
pub(super) const TITLE_CHARACTERS: usize = 200;
/// So many screens away a card's picture is still kept.
const FAR: usize = 3;
/// So many pictures are kept for the shelf and for the threads' rows.
const KEPT_PICTURES: usize = 96;
/// So long a card says that it was updated.
const TICK: Duration = Duration::from_secs(2);

/// So long before a picture that didn't come is asked for again.
pub(super) const PAUSE: Duration = Duration::from_secs(10);

/// Where a name is typed over.
const GRID: &str = "grid";
/// The machine this engine's artifacts are on.
const HERE: &str = "here";
/// This machine's own name, or the SSH host a window is on.
fn here_label(store: &AppStore) -> SharedString {
    let name = match store.remote().filter(|host| !host.is_empty()) {
        Some(host) => crate::command_text::words_on_a_line(host, 40),
        None => format!("This {}", crate::workspace::machines::THIS),
    };
    SharedString::from(name)
}
/// What the machine scope selector calls every machine.
fn all_machines_label() -> SharedString {
    match crate::workspace::machines::THIS {
        "Mac" => "All Macs".into(),
        _ => "All computers".into(),
    }
}
/// One machine the page can be scoped to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MachineScope {
    pub id: String,
    pub name: SharedString,
    pub is_on: bool,
}
/// Which machine an artifact's files are on: another machine's thread, or this engine's own.
fn machine_of(artifact: &ArtifactInfo) -> &str {
    artifact
        .thread_id
        .is_there()
        .map_or(HERE, |(machine, _)| machine)
}
/// Whether an artifact is inside the selected machine scope (or every machine's).
fn in_machine_scope(artifact: &ArtifactInfo, machine: Option<&str>) -> bool {
    machine.is_none_or(|id| machine_of(artifact) == id)
}
/// Whether the search finds an artifact by its own machine's ID or resolved name.
fn machine_is_found(
    artifact: &ArtifactInfo,
    query: &Query,
    machine_names: &HashMap<String, SharedString>,
) -> bool {
    let id = machine_of(artifact);
    query.finds(&fold(id))
        || machine_names
            .get(id)
            .is_some_and(|name| query.finds(&fold(name)))
}
/// One machine's scope, with its display name and whether it is online.
fn machine_scope_of(id: &str, here: &SharedString, store: &AppStore) -> MachineScope {
    if id == HERE {
        return MachineScope {
            id: HERE.to_owned(),
            name: here.clone(),
            is_on: true,
        };
    }
    match store.other_machines.get(id) {
        Some(machine) => MachineScope {
            id: id.to_owned(),
            name: SharedString::from(crate::command_text::words_on_a_line(&machine.name, 40)),
            is_on: machine.is_on(),
        },
        None => MachineScope {
            id: id.to_owned(),
            name: SharedString::from(crate::command_text::words_on_a_line(id, 40)),
            is_on: false,
        },
    }
}
/// The shared-button ink frame used by the kind and machine filters.
fn ink_box(
    button: gpui_kit::component::button::Button,
    is_on: bool,
    p: &Palette,
) -> gpui_kit::component::button::Button {
    button
        .low()
        .h(px(26.))
        .px(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(match is_on {
            true => p.foreground,
            false => p.foreground.opacity(0.32),
        })
        .bg(match is_on {
            true => p.foreground,
            false => p.background,
        })
        .text_color(match is_on {
            true => p.background,
            false => p.muted_foreground,
        })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.))
}
/// One segment of the framed machine scope control.
fn machine_segment(
    button: gpui_kit::component::button::Button,
    is_on: bool,
    p: &Palette,
) -> gpui_kit::component::button::Button {
    button
        .h(px(28.))
        .px(px(10.))
        .rounded(px(0.))
        .border_0()
        .bg(match is_on {
            true => p.foreground,
            false => p.background,
        })
        .text_color(match is_on {
            true => p.background,
            false => p.muted_foreground,
        })
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.))
}

/// How many cards stand beside each other, and how wide each is.
fn columns(width: f32) -> (usize, f32) {
    let count = match width {
        w if w >= WIDE_COLUMNS => 3,
        w if w >= TWO_COLUMNS => 2,
        _ => 1,
    };
    let gaps = GAP * (count - 1) as f32;
    (count, ((width - gaps) / count as f32).max(0.))
}

/// In the order the Ink Ledger Grid has them.
const KINDS: [ArtifactKind; 7] = [
    ArtifactKind::Design,
    ArtifactKind::Video,
    ArtifactKind::Slides,
    ArtifactKind::Doc,
    ArtifactKind::Page,
    ArtifactKind::Diagram,
    ArtifactKind::Image,
];

pub(crate) fn kind_name(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Page => "Page",
        ArtifactKind::Design => "Design",
        ArtifactKind::Slides => "Slides",
        ArtifactKind::Doc => "Doc",
        ArtifactKind::Diagram => "Diagram",
        ArtifactKind::Image => "Image",
        ArtifactKind::Video => "Video",
    }
}

pub(crate) fn kind_icon(kind: ArtifactKind) -> IconName {
    match kind {
        ArtifactKind::Page => IconName::AppWindow,
        ArtifactKind::Design => IconName::Frame,
        ArtifactKind::Slides => IconName::Presentation,
        ArtifactKind::Doc => IconName::FileText,
        ArtifactKind::Diagram => IconName::Workflow,
        ArtifactKind::Image => IconName::Image,
        ArtifactKind::Video => IconName::Film,
    }
}

/// How the kind filter boxes name a kind.
pub(crate) fn kind_plural(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Page => "Pages",
        ArtifactKind::Design => "Designs",
        ArtifactKind::Slides => "Slides",
        ArtifactKind::Doc => "Docs",
        ArtifactKind::Diagram => "Diagrams",
        ArtifactKind::Image => "Images",
        ArtifactKind::Video => "Videos",
    }
}

/// Crisp square play chip centered on video previews in cards, shelf and grid.
pub(crate) fn video_play_badge(diameter: f32) -> gpui_kit::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(diameter))
                .rounded(px(6.))
                .bg(gpui_kit::rgb(0x1b1b19))
                .text_color(gpui_kit::rgb(0xf4f2ea))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::Play).size(px(diameter * 0.48))),
        )
}

/// A hard offset shadow under an ink-framed card, as far as `falls`.
pub(super) fn ink_shadow(falls: f32, p: &Palette) -> Vec<gpui_kit::BoxShadow> {
    let alpha = if p.dark { 0.42 } else { 0.12 };
    vec![gpui_kit::BoxShadow {
        color: gpui_kit::hsla(0., 0., 0.06, alpha),
        offset: gpui_kit::point(px(falls), px(falls)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// A crisp rectangular ink stamp on a preview's corner, never a pill.
pub(super) fn corner_mark(
    words: impl Into<SharedString>,
    bg: Hsla,
    fg: Hsla,
    is_left: bool,
) -> gpui_kit::Div {
    let mark = div()
        .absolute()
        .top(px(6.))
        .h(px(18.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(bg)
        .text_color(fg)
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .child(words.into());
    match is_left {
        true => mark.left(px(6.)),
        false => mark.right(px(6.)),
    }
}

/// A menu tag for a kind on an Ink Ledger card: a small rectangular ink frame.
fn kind_tag(kind: ArtifactKind, p: &Palette) -> gpui_kit::Div {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(p.foreground.opacity(0.35))
        .bg(p.muted)
        .font_family(p.mono.clone())
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.foreground)
        .child(kind_name(kind))
}

pub(crate) fn title(artifact: &ArtifactInfo) -> String {
    crate::command_text::words_on_a_line(&artifact.title, TITLE_CHARACTERS)
}

/// What the engine has for a picture. It is asked once for each version.
struct Picture {
    /// (A design's is saved many times.)
    version: (u32, u32),
    /// `None`: it hasn't come, or there is none.
    image: Option<SafeImage>,
    /// What was asked for isn't here.
    is_missing: bool,
    /// The browser that draws them may have been busy, or not there yet: it is asked once more after a while.
    again: Option<Again>,
    /// When it was wanted last: a number that only grows.
    wanted: u64,
}

enum Again {
    Later {
        _then: Task<()>,
    },
    Now,
    /// That was it.
    Was,
}

/// What the grid leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filters {
    pub kind: Option<ArtifactKind>,
    /// "coordinator", "t3", "you" or "chat".
    pub by: Option<String>,
}

impl Filters {
    fn lets_through(&self, artifact: &ArtifactInfo) -> bool {
        self.kind.is_none_or(|kind| kind == artifact.kind)
            && (self.by.as_ref()).is_none_or(|by| *by == artifact.by)
    }
}

/// What each project is called, and whether it only stands for the chats outside projects.
type Names = HashMap<ProjectId, (SharedString, bool)>;

/// A line of the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// The name of the group with this place.
    Name(usize),
    /// Some of `listed`: from, and how many.
    Cards(usize, usize),
}

/// The lines of these groups, so many cards beside each other.
fn rows(groups: &[(SharedString, usize)], across: usize) -> Vec<Row> {
    let (mut rows, mut from) = (Vec::new(), 0);
    for (ix, (name, count)) in groups.iter().enumerate() {
        if !name.is_empty() {
            rows.push(Row::Name(ix));
        }
        let until = from + count;
        while from < until {
            let few = across.min(until - from);
            rows.push(Row::Cards(from, few));
            from += few;
        }
    }
    rows
}

pub(crate) struct ArtifactsView {
    store: Entity<AppStore>,
    /// `None`: every project's, each under its name, and those of chats outside them.
    project: Option<ProjectId>,
    artifacts: Vec<ArtifactInfo>,
    /// Those of them the grid shows, in order.
    listed: Vec<usize>,
    /// How many of those stand under each name, one after the other. One without a name: a single project's.
    groups: Vec<(SharedString, usize)>,
    rows: Vec<Row>,
    query: Query,
    pub(super) filters: Filters,
    /// The machine this engine's artifacts are on.
    here: SharedString,
    /// `None`: every machine's; otherwise one machine's id.
    machine: Option<String>,
    is_here: bool,
    asking: Asking,
    was_connected: bool,
    /// All of them: whether that page is in the window, and whether something changed since it was asked for.
    is_seen: bool,
    is_old: bool,
    /// What each project is called, as the page with all of them has it.
    named: Names,
    problem: Option<SharedString>,
    pictures: HashMap<ArtifactId, Picture>,
    wanted: u64,
    /// The engine has no browser to draw them with.
    has_no_pictures: bool,
    /// Those an agent just changed, and the version each has now.
    updated: HashMap<ArtifactId, (u32, Task<()>)>,
    /// As wide as it was drawn last.
    width: Rc<std::cell::Cell<f32>>,
    sizes: Rc<Vec<Size<Pixels>>>,
    scroll: VirtualListScrollHandle,
    /// The one that the arrows are on, and what has the keys then.
    pointed: Option<(ArtifactId, FocusHandle)>,
    _subs: [Subscription; 2],
}

impl ArtifactsView {
    pub fn new(
        store: Entity<AppStore>,
        project: Option<ProjectId>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::ArtifactsChanged { project_id, .. } = event
                    && this.project.as_ref().is_none_or(|own| own == project_id)
                {
                    this.ask(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    // What was on its way went with the connection.
                    (this.pictures)
                        .retain(|_, picture| !picture.is_missing && picture.image.is_some());
                    this.has_no_pictures = false;
                    this.ask(cx);
                }
                this.was_connected = is_connected;
                this.hears_of_projects(cx);
            }),
        ];
        let here = {
            let store = store.read(cx);
            here_label(store)
        };
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            artifacts: Vec::new(),
            listed: Vec::new(),
            groups: Vec::new(),
            rows: Vec::new(),
            query: Query::default(),
            filters: Filters::default(),
            here,
            machine: None,
            is_here: false,
            asking: Asking::default(),
            is_seen: false,
            is_old: true,
            named: Names::new(),
            problem: None,
            pictures: HashMap::new(),
            wanted: 0,
            has_no_pictures: false,
            updated: HashMap::new(),
            width: Rc::default(),
            sizes: Rc::default(),
            scroll: VirtualListScrollHandle::new(),
            pointed: None,
            _subs: subs,
        };
        // It asks when it is shown first.
        if this.project.is_some() {
            this.ask(cx);
        }
        this
    }

    /// The page with all of them is in the window again, or isn't: out of sight nothing is asked.
    pub(super) fn is_seen(&mut self, is_seen: bool, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.is_seen, is_seen);
        if is_seen && !was && std::mem::take(&mut self.is_old) {
            self.ask(cx);
        }
    }

    /// Another project, or another name of one.
    fn hears_of_projects(&mut self, cx: &mut Context<Self>) {
        let here = {
            let store = self.store.read(cx);
            here_label(store)
        };
        if self.here != here {
            self.here = here;
            self.find_again(cx);
            cx.notify();
        }
        if self.project.is_some() {
            return;
        }
        let names = self.names(cx);
        if self.named != names {
            let was_there = !self.named.is_empty();
            self.named = names;
            self.find_again(cx);
            cx.notify();
            // What was in one that is gone is gone, too.
            if was_there {
                self.ask(cx);
            }
        }
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none() && !self.is_seen {
            self.is_old = true;
            return;
        }
        if self.asking.begins() {
            let store = self.store.clone();
            let request = match self.project.clone() {
                Some(project_id) => Request::ListArtifacts { project_id },
                None => Request::ListAllArtifacts,
            };
            request_in(&store, request, cx, |this, answer, cx| {
                this.got(answer, cx);
                if this.asking.ends() {
                    this.ask(cx);
                }
            });
        }
    }

    pub(super) fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::Artifacts { artifacts }) => {
                let was_here = std::mem::replace(&mut self.is_here, true);
                self.problem = None;
                self.updated
                    .retain(|id, _| artifacts.iter().any(|a| a.id == *id));
                for new in artifacts.iter().filter(|_| was_here) {
                    let old = self.artifacts.iter().find(|old| old.id == new.id);
                    if old.is_some_and(|old| old.version < new.version) {
                        self.tick(new, cx);
                    }
                }
                let is_there = |id: &ArtifactId| artifacts.iter().any(|a| a.id == *id);
                self.pictures.retain(|id, _| is_there(id));
                self.artifacts = artifacts;
                if self.project.is_none() {
                    self.named = self.names(cx);
                }
                self.find_again(cx);
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    /// It says for a moment that it was updated.
    fn tick(&mut self, artifact: &ArtifactInfo, cx: &mut Context<Self>) {
        let id = artifact.id.clone();
        let over = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                cx.background_executor().timer(TICK).await;
                _ = this.update(cx, |this, cx| {
                    this.updated.remove(&id);
                    cx.notify();
                });
            }
        });
        self.updated.insert(id, (artifact.version, over));
    }

    /// Every one of them, the last changed first.
    pub(super) fn all(&self) -> &[ArtifactInfo] {
        &self.artifacts
    }

    /// The version it has since a moment ago.
    pub(super) fn was_updated(&self, id: &ArtifactId) -> Option<u32> {
        self.updated.get(id).map(|(version, _)| *version)
    }

    /// The grid shows what matches.
    pub(super) fn look_for(&mut self, query: &Query, cx: &mut Context<Self>) {
        if self.query != *query {
            self.query = query.clone();
            self.find_again(cx);
            cx.notify();
        }
    }

    pub(crate) fn filter(&mut self, filters: Filters, cx: &mut Context<Self>) {
        if self.filters != filters {
            self.filters = filters;
            self.find_again(cx);
            cx.notify();
        }
    }

    /// The machine scope the page is narrowed to, or every machine's.
    pub(crate) fn filter_machine(&mut self, machine: Option<String>, cx: &mut Context<Self>) {
        if self.machine != machine {
            self.machine = machine;
            self.find_again(cx);
            cx.notify();
        }
    }

    /// The machines the artifacts on this page come from.
    fn machine_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = vec![HERE.to_owned()];
        for artifact in &self.artifacts {
            let id = machine_of(artifact);
            if !ids.iter().any(|known| known == id) {
                ids.push(id.to_owned());
            }
        }
        ids
    }

    /// The machines the artifacts on this page can come from.
    pub(crate) fn machines(&self, cx: &App) -> Vec<MachineScope> {
        let store = self.store.read(cx);
        self.machine_ids()
            .into_iter()
            .map(|id| machine_scope_of(&id, &self.here, store))
            .collect()
    }

    /// Who made any of them, the coordinator first and the person last.
    pub(crate) fn makers(&self) -> Vec<String> {
        let mut makers: Vec<String> = self.artifacts.iter().map(|a| a.by.clone()).collect();
        let place = |by: &String| {
            let number = by.strip_prefix('t').and_then(|n| n.parse::<u32>().ok());
            match by.as_str() {
                "coordinator" => (0, 0),
                "you" => (3, 0),
                _ => number.map_or((2, 0), |number| (1, number)),
            }
        };
        makers.sort_by(|a, b| (place(a), a).cmp(&(place(b), b)));
        makers.dedup();
        makers
    }

    fn find_again(&mut self, cx: &App) {
        let machines = self.machine_ids();
        let machine_names: HashMap<String, SharedString> = {
            let store = self.store.read(cx);
            machines
                .iter()
                .map(|id| {
                    let name = machine_scope_of(id, &self.here, store).name;
                    (id.clone(), name)
                })
                .collect()
        };
        // (The last of a kind, or of a maker, may be gone.)
        let filters = &mut self.filters;
        filters
            .kind
            .take_if(|kind| !self.artifacts.iter().any(|a| a.kind == *kind));
        filters
            .by
            .take_if(|by| !self.artifacts.iter().any(|a| a.by == *by));
        self.machine
            .take_if(|id| machines.len() <= 1 || !machines.iter().any(|machine| machine == id));
        let machine = self.machine.clone();
        let names = self.project.is_none().then_some(&self.named);
        let name = |a: &ArtifactInfo| names.and_then(|names| names.get(&a.project_id));
        let is_found = |a: &ArtifactInfo| {
            super::shelf::is_found(a, &self.query)
                || name(a).is_some_and(|(name, _)| self.query.finds(&fold(name)))
                || machine_is_found(a, &self.query, &machine_names)
        };
        let is_scoped = |a: &ArtifactInfo| in_machine_scope(a, machine.as_deref());
        let found = self.artifacts.iter().enumerate();
        // (The engine may still know some of a project that is gone.)
        let is_there = |a: &ArtifactInfo| names.is_none() || name(a).is_some();
        let found = found.filter(|(_, a)| {
            is_there(a) && self.filters.lets_through(a) && is_scoped(a) && is_found(a)
        });
        self.listed = found.map(|(ix, _)| ix).collect();
        self.groups.clear();
        let Some(names) = names else {
            self.groups
                .push((SharedString::default(), self.listed.len()));
            return;
        };
        // The project with the last change comes first, and the chats outside projects last.
        // (`None`: the chats outside projects.)
        let of = |ix: &usize| {
            let project = &self.artifacts[*ix].project_id;
            names.get(project).filter(|(_, is_plain)| !is_plain)?;
            Some(project)
        };
        let mut order: Vec<Option<&ProjectId>> = Vec::new();
        for group in self.listed.iter().map(of) {
            if !order.contains(&group) {
                order.push(group);
            }
        }
        order.sort_by_key(Option::is_none);
        let mut listed = Vec::with_capacity(self.listed.len());
        for group in order {
            let its = self.listed.iter().filter(|ix| of(ix) == group);
            let before = listed.len();
            listed.extend(its);
            let name = group.and_then(|project| names.get(project));
            let name = name.map_or("Chats".into(), |(name, _)| name.clone());
            self.groups.push((name, listed.len() - before));
        }
        self.listed = listed;
    }

    /// What each project is called, and whether it only stands for the chats outside projects.
    fn names(&self, cx: &App) -> Names {
        let store = self.store.read(cx);
        let plain = store.chats_projects();
        let named = |project: &loft_protocol::Project| {
            let is_plain = plain.contains(&project.id);
            let name = crate::command_text::words_on_a_line(&project.name, TITLE_CHARACTERS);
            let name = match name.is_empty() {
                true => "Project".to_owned(),
                false if is_plain => "Chats".to_owned(),
                false => name,
            };
            (project.id.clone(), (name.into(), is_plain))
        };
        store.workspace.projects.iter().map(named).collect()
    }

    /// What the ones the grid shows take, all versions of each.
    pub(super) fn bytes(&self) -> u64 {
        let listed = self.listed.iter();
        listed.map(|ix| self.artifacts[*ix].bytes).sum()
    }

    /// The engine has said what there is.
    pub(super) fn is_here(&self) -> bool {
        self.is_here
    }

    /// "5 artifacts · 6.1 MB"
    pub(crate) fn summary(&self) -> String {
        let count = self.listed();
        let noun = if count == 1 { "artifact" } else { "artifacts" };
        let size = crate::workspace::deleting::words::size(self.bytes());
        format!("{count} {noun} · {size}")
    }

    /// What it leaves out: a framed machine scope, maker select and rectangular ink kind boxes.
    pub(super) fn filter_bar(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let filters = &self.filters;
        let is_narrow = self.width.get() < WIDE_FILTERS;
        let by_full = filters.by.as_deref().unwrap_or("anyone");
        let by_full = crate::command_text::words_on_a_line(by_full, 40);
        let by_label =
            crate::command_text::words_on_a_line(&by_full, if is_narrow { 14 } else { 22 });
        let view = cx.weak_entity();
        let item = {
            let view = view.clone();
            move |words: String, is_on: bool, filters: Filters| {
                let view = view.clone();
                PopupMenuItem::new(words)
                    .checked(is_on)
                    .on_click(move |_, _, cx| {
                        let filters = filters.clone();
                        _ = view.update(cx, |view, cx| view.filter(filters, cx));
                    })
            }
        };
        let makers = self.makers();
        let now = filters.clone();
        let by_maker = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let with = |by| Filters { by, ..now.clone() };
            let all = item("Anyone".into(), now.by.is_none(), with(None));
            let mut menu = menu.item(all).separator();
            for by in &makers {
                let words = crate::command_text::words_on_a_line(by, 40);
                let is_on = now.by.as_ref() == Some(by);
                menu = menu.item(item(words, is_on, with(Some(by.clone()))));
            }
            menu.scrollable(true)
        };
        let maker = buttons::pop_up("maker of artifact");
        #[cfg(all(test, feature = "test-support"))]
        let maker = maker.debug_selector(|| "maker of artifact".into());
        let maker = maker
            .low()
            .label(format!("Made by: {by_label}"))
            .accessibility_label(format!("Made by: {by_full}"))
            .selected(filters.by.is_some())
            .dropdown_menu(by_maker);
        let machines = self.machines(cx);
        let machine_bar = (machines.len() > 1).then(|| {
            let mut machine_choices: Vec<(Option<String>, SharedString, bool, bool)> =
                vec![(None, all_machines_label(), self.machine.is_none(), true)];
            for machine in machines {
                let is_on = self.machine.as_deref() == Some(machine.id.as_str());
                let name = crate::command_text::words_on_a_line(
                    &machine.name,
                    if is_narrow { 14 } else { 24 },
                );
                machine_choices.push((
                    Some(machine.id),
                    SharedString::from(name),
                    is_on,
                    machine.is_on,
                ));
            }
            let machine_total = machine_choices.len();
            let mut segments: Vec<AnyElement> = Vec::new();
            for (ix, (id, label, is_on, online)) in machine_choices.into_iter().enumerate() {
                let seg_view = view.clone();
                let accessible = match &id {
                    Some(_) => format!(
                        "Machine: {label}, {}",
                        match online {
                            true => "online",
                            false => "away",
                        }
                    ),
                    None => format!("All machines: {label}"),
                };
                let segment =
                    buttons::pick(SharedString::from(format!("artifact-machine-{ix}")), is_on);
                #[cfg(all(test, feature = "test-support"))]
                let segment = {
                    let words = format!("machine {label}");
                    segment.debug_selector(move || words.clone())
                };
                let segment = machine_segment(segment, is_on, p);
                let segment = match ix + 1 < machine_total {
                    true => segment.border_r_1().border_color(p.border),
                    false => segment,
                };
                segments.push(
                    segment
                        .label(label)
                        .accessibility_label(accessible)
                        .selected(is_on)
                        .on_click(move |_, _, cx| {
                            let id = id.clone();
                            _ = seg_view.update(cx, |view, cx| view.filter_machine(id, cx));
                        })
                        .into_any_element(),
                );
            }
            h_flex()
                .flex_none()
                .items_center()
                .rounded(px(8.))
                .border(px(1.4))
                .border_color(p.foreground)
                .bg(p.background)
                .overflow_hidden()
                .shadow(ink_shadow(2., p))
                .children(segments)
                .into_any_element()
        });
        let mut choices: Vec<Option<ArtifactKind>> = vec![None];
        choices.extend(
            KINDS
                .into_iter()
                .filter(|kind| self.artifacts.iter().any(|a| a.kind == *kind))
                .map(Some),
        );
        let mut boxes: Vec<AnyElement> = Vec::new();
        for (ix, kind) in choices.into_iter().enumerate() {
            let label = kind.map_or("All", kind_plural);
            let is_on = filters.kind == kind;
            let next = Filters {
                kind,
                ..filters.clone()
            };
            let box_view = view.clone();
            let kind_button =
                buttons::pick(SharedString::from(format!("artifact-kind-{ix}")), is_on);
            #[cfg(all(test, feature = "test-support"))]
            let kind_button = {
                let words = format!("kind {label}");
                kind_button.debug_selector(move || words.clone())
            };
            boxes.push(
                ink_box(kind_button, is_on, p)
                    .label(label)
                    .accessibility_label(format!("Kind: {label}"))
                    .selected(is_on)
                    .on_click(move |_, _, cx| {
                        let next = next.clone();
                        _ = box_view.update(cx, |view, cx| view.filter(next, cx));
                    })
                    .into_any_element(),
            );
        }
        let newest = || {
            div()
                .flex_none()
                .truncate()
                .text_size(px(12.))
                .text_color(p.muted_foreground)
                .child("Newest first")
        };
        if is_narrow {
            v_flex()
                .w_full()
                .gap(px(8.))
                .children(machine_bar)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(div().min_w_0().flex_1().child(maker))
                        .child(newest()),
                )
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .children(boxes),
                )
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .children(machine_bar)
                .child(maker)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .children(boxes),
                )
                .child(newest())
                .into_any_element()
        }
    }

    /// It shows none of those there are: what it says then, and a way back to all if only the filters leave them out.
    pub(super) fn finds_none(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if self.artifacts.is_empty() || !self.listed.is_empty() {
            return None;
        }
        let place = h_flex().gap(px(10.)).items_center();
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "no artifact matches".into());
        let is_filtered = self.filters != Filters::default() || self.machine.is_some();
        let words = match self.query.is_empty() {
            true => "Nothing matches this filter.".to_owned(),
            false => super::thread_row::nothing_matches(&self.query.typed),
        };
        let clear = is_filtered.then(|| {
            let clear = buttons::soft("clear-artifact-filters");
            #[cfg(all(test, feature = "test-support"))]
            let clear = clear.debug_selector(|| "clear artifact filters".into());
            clear
                .low()
                .label("Clear Filters")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.filter(Filters::default(), cx);
                    this.filter_machine(None, cx);
                }))
        });
        let place = place
            .text_size(px(13.))
            .text_color(p.muted_foreground)
            .child(crate::reader::line("no artifact matches", words))
            .children(clear);
        Some(place.into_any_element())
    }

    /// How many the grid shows.
    pub(super) fn listed(&self) -> usize {
        self.listed.len()
    }

    /// The grid's, line by line as they stand.
    pub(super) fn lines(&self) -> Vec<Vec<ArtifactId>> {
        let (across, _) = columns(self.width.get());
        let id = |ix: &usize| self.artifacts[*ix].id.clone();
        let line = |row: Row| match row {
            Row::Name(_) => Vec::new(),
            Row::Cards(from, few) => self.listed[from..from + few].iter().map(id).collect(),
        };
        rows(&self.groups, across).into_iter().map(line).collect()
    }

    /// The arrows are on this one, as long as `keys` has them.
    pub(super) fn point(
        &mut self,
        id: Option<ArtifactId>,
        keys: &FocusHandle,
        cx: &mut Context<Self>,
    ) {
        self.pointed = id.map(|id| (id, keys.clone()));
        cx.notify();
    }

    pub(super) fn pointed(&self) -> Option<&ArtifactId> {
        self.pointed.as_ref().map(|(id, _)| id)
    }

    pub(super) fn reveal(&self, line: usize) {
        self.scroll.scroll_to_item(line, ScrollStrategy::Top);
    }

    /// Its picture, once it is here.
    pub(super) fn picture(&self, id: &ArtifactId) -> Option<SafeImage> {
        self.pictures.get(id)?.image.clone()
    }

    /// There is a picture of it, or may be: nobody said yet that there is none.
    pub(super) fn may_have_picture(&self, id: &ArtifactId) -> bool {
        match self.pictures.get(id) {
            Some(picture) => picture.image.is_some() || picture.is_missing,
            None => !self.has_no_pictures,
        }
    }

    /// Something shows it outside the grid.
    pub(super) fn want_picture(&mut self, id: &ArtifactId, cx: &mut Context<Self>) {
        let Some(ix) = self.artifacts.iter().position(|a| a.id == *id) else {
            return;
        };
        self.ask_for_picture(ix, cx);
        if self.pictures.len() > KEPT_PICTURES {
            let oldest = self.pictures.iter().min_by_key(|(_, p)| p.wanted);
            if let Some(oldest) = oldest.map(|(id, _)| id.clone()) {
                self.pictures.remove(&oldest);
            }
        }
    }

    /// The card's picture is on the screen, and hasn't been asked for.
    fn ask_for_picture(&mut self, ix: usize, cx: &mut Context<Self>) {
        let artifact = &self.artifacts[ix];
        let (id, version) = (artifact.id.clone(), (artifact.version, artifact.saves));
        self.wanted += 1;
        let wanted = self.wanted;
        if let Some(picture) = self.pictures.get_mut(&id) {
            picture.wanted = wanted;
        }
        let old = self.pictures.get(&id);
        let is_same = old.is_some_and(|old| old.version == version);
        let is_second = is_same && old.is_some_and(|old| matches!(old.again, Some(Again::Now)));
        if is_same && !is_second {
            return;
        }
        // The one before stays until the new one is here.
        let image = old.and_then(|old| old.image.clone());
        let picture = Picture {
            version,
            image,
            is_missing: true,
            again: is_second.then_some(Again::Was),
            wanted,
        };
        self.pictures.insert(id.clone(), picture);
        let request = Request::ArtifactPicture {
            artifact_id: id.clone(),
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| {
            let picture = this.pictures.get_mut(&id);
            let Some(picture) = picture.filter(|picture| picture.version == version) else {
                return;
            };
            match answer {
                Ok(Response::Picture { png }) => {
                    let image = SafeImage::small(ImageFormat::Png, png.0);
                    picture.image = image.or(picture.image.take());
                    picture.is_missing = false;
                    cx.notify();
                }
                // There is no browser.
                Err(err) if err.code == ErrorCode::Unsupported => {
                    picture.is_missing = false;
                    this.has_no_pictures = true;
                    cx.notify();
                }
                _ if picture.again.is_none() => {
                    picture.again = Some(Again::Later {
                        _then: cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(PAUSE).await;
                            _ = this.update(cx, |this, cx| {
                                if let Some(picture) = this.pictures.get_mut(&id)
                                    && matches!(picture.again, Some(Again::Later { .. }))
                                {
                                    picture.again = Some(Again::Now);
                                    cx.notify();
                                }
                            });
                        }),
                    });
                }
                _ => {
                    picture.is_missing = false;
                    cx.notify();
                }
            }
        });
    }

    /// Pictures of cards a few screens away aren't kept: the engine has them.
    fn let_go_of_far(&mut self, rows: std::ops::Range<usize>, across: usize) {
        let around = (rows.len() * FAR + 1) * across;
        let drawn = self.rows.get(rows).unwrap_or_default().iter();
        let mut drawn = drawn.filter_map(|row| match row {
            Row::Cards(from, few) => Some((*from, from + few)),
            Row::Name(_) => None,
        });
        let Some((start, first)) = drawn.next() else {
            return;
        };
        let end = drawn.next_back().map_or(first, |(_, end)| end);
        let near = start.saturating_sub(around)..end + around;
        if self.pictures.len() > near.len() {
            let near: HashSet<_> = (self.listed.iter().enumerate())
                .filter(|(ix, _)| near.contains(ix))
                .map(|(_, at)| &self.artifacts[*at].id)
                .collect();
            self.pictures.retain(|id, _| near.contains(id));
        }
    }

    fn measure(&mut self) -> usize {
        let (across, width) = columns(self.width.get());
        let height = width / PICTURE_SHAPE + WORDS_HEIGHT + GAP;
        let rows = rows(&self.groups, across);
        let sizes = rows.iter().map(|row| match row {
            Row::Name(_) => size(px(0.), px(NAME_HEIGHT)),
            Row::Cards(..) => size(px(0.), px(height)),
        });
        let sizes: Vec<_> = sizes.collect();
        if *self.sizes != sizes {
            self.sizes = Rc::new(sizes);
        }
        self.rows = rows;
        across
    }

    fn card(
        &self,
        ix: usize,
        touch: bool,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let artifact = &self.artifacts[self.listed[ix]];
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&loft_protocol::ThreadId(artifact.id.0.clone()), "card");
        let (_, width) = columns(self.width.get());
        let picture = self.pictures.get(&artifact.id);
        let picture = picture.and_then(|picture| picture.image.clone());
        let id = artifact.id.clone();
        let items = menu(
            &artifact.id,
            Some(GRID.into()),
            title(artifact),
            &self.store,
        );
        let is_new = self.store.read(cx).unread.contains(&artifact.thread_id);
        let updated = self.was_updated(&artifact.id);
        let machine = {
            let store = self.store.read(cx);
            machine_scope_of(machine_of(artifact), &self.here, store)
        };
        let machine_name = machine.name.clone();
        let made = self.store.read(cx).made.as_ref();
        let field = made.and_then(|made| made.read(cx).name_field(&artifact.id, GRID));
        let more = buttons::glyph(SharedString::from(format!("artifact-menu-{id}")))
            .accessibility_label(format!("{}, its menu", artifact.title))
            .icon(IconName::Ellipsis)
            .xsmall()
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, items.clone());
        let card = v_flex().id(SharedString::from(format!("artifact-{id}")));
        #[cfg(all(test, feature = "test-support"))]
        let card = {
            let title = artifact.title.clone();
            card.debug_selector(move || format!("artifact {title}"))
        };
        let ago = crate::settings::web::ago(artifact.updated_at_ms);
        let by = crate::command_text::words_on_a_line(&artifact.by, 40);
        let stamp_says = match updated {
            Some(version) => format!(", updated to version {version}"),
            None if is_new => ", new".to_owned(),
            None => String::new(),
        };
        let says = format!(
            "{}, {}, version {}, {}, {}, by {by}, {ago}{stamp_says}",
            artifact.handle,
            title(artifact),
            artifact.version,
            kind_name(artifact.kind),
            machine_name,
        );
        let pointed = self.pointed.as_ref();
        let is_pointed =
            pointed.is_some_and(|(at, keys)| *at == artifact.id && keys.is_focused(window));
        let mark = is_pointed.then(|| {
            let mark = div();
            #[cfg(all(test, feature = "test-support"))]
            let mark = {
                let on = artifact.id.0.clone();
                mark.debug_selector(move || format!("focus on {on}"))
            };
            mark.absolute()
                .top(px(-5.))
                .bottom(px(-5.))
                .left(px(-5.))
                .right(px(-5.))
                .child(crate::ink::outline(aere_ink::Corners::Row, p.red))
        });
        let stamp = match updated {
            Some(version) => Some(corner_mark(
                format!("✓ v{version}"),
                p.red,
                p.background,
                true,
            )),
            None => is_new.then(|| corner_mark("New", p.foreground, p.background, true)),
        };
        card.group("artifact")
            .relative()
            .children(mark)
            .says_quietly(says)
            .w(px(width))
            .flex_none()
            .rounded(px(10.))
            .border(px(1.4))
            .border_color(p.foreground)
            .bg(p.background)
            .shadow(ink_shadow(3., p))
            .hover(move |d| d.shadow(ink_shadow(4., p)))
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(width / PICTURE_SHAPE))
                    .rounded_t(px(9.))
                    .border_b(px(1.4))
                    .border_color(p.foreground)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.muted)
                    .text_color(p.muted_foreground)
                    .map(|d| match picture {
                        Some(picture) => d
                            .child(img(picture).size_full().object_fit(ObjectFit::Cover))
                            .when(artifact.kind == ArtifactKind::Video, |d| {
                                d.child(video_play_badge(32.))
                            }),
                        None if artifact.kind == ArtifactKind::Video => {
                            d.child(video_play_badge(32.))
                        }
                        None => d.child(Icon::new(kind_icon(artifact.kind)).size(px(24.))),
                    })
                    .children(stamp)
                    .child(
                        div()
                            .id("tools")
                            .absolute()
                            .top(px(6.))
                            .right(px(6.))
                            .rounded(px(6.))
                            .bg(p.background)
                            .border_1()
                            .border_color(p.foreground.opacity(0.25))
                            .when(!touch, |d| crate::reader::under_pointer(d, "artifact"))
                            .claims_press()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(more),
                    ),
            )
            .child(
                v_flex()
                    .relative()
                    .px(px(10.))
                    .pt(px(9.))
                    .pb(px(10.))
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(17.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.foreground)
                            .child(match field {
                                Some(field) => field.into_any_element(),
                                None => div().truncate().child(title(artifact)).into_any_element(),
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(kind_tag(artifact.kind, p))
                                    .child(
                                        div()
                                            .font_family(p.mono.clone())
                                            .text_size(px(10.5))
                                            .text_color(p.muted_foreground)
                                            .child(format!("v{}", artifact.version)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(p.mono.clone())
                                    .text_size(px(10.5))
                                    .text_color(p.muted_foreground)
                                    .child(ago),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .text_color(p.muted_foreground)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(div().flex_none().size(px(6.)).rounded(px(3.)).bg(
                                        match machine.is_on {
                                            true => p.success,
                                            false => p.muted_foreground.opacity(0.65),
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(machine_name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_right()
                                    .child(by.clone()),
                            ),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let artifact_id = id.clone();
                (this.store).update(cx, |_, cx| {
                    cx.emit(StoreEvent::OpenArtifact { artifact_id })
                });
            }))
            .context_menu(items)
            .into_any_element()
    }
}

fn group_name(name: SharedString, count: usize, at: usize, p: &Palette) -> AnyElement {
    let line = div().id(("group", at));
    #[cfg(all(test, feature = "test-support"))]
    let line = {
        let name = name.clone();
        line.debug_selector(move || format!("group {name}"))
    };
    let says = match count {
        1 => format!("{name}, 1 artifact"),
        count => format!("{name}, {count} artifacts"),
    };
    line.w_full()
        .h(px(NAME_HEIGHT - 8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .heads(says, 2)
        .child(
            div()
                .flex_none()
                .truncate()
                .text_size(px(12.))
                .font_weight(FontWeight::BOLD)
                .text_color(p.foreground)
                .child(name),
        )
        .child(
            div()
                .flex_none()
                .font_family(p.mono.clone())
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted_foreground)
                .child(count.to_string()),
        )
        .child(div().flex_1().h(px(1.)).bg(p.border))
        .into_any_element()
}

/// Something about an artifact is asked of the engine. What came of it is an event; what went wrong is said.
pub(crate) fn ask(store: &Entity<AppStore>, request: Request, cx: &mut App) {
    store.update(cx, |store, cx| {
        store.request_result(request, cx, |store, answer, cx| {
            if let Err(err) = answer {
                store.fail(err.message, cx);
            }
        });
    });
}

impl Render for ArtifactsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let place = v_flex().size_full();
        // (The page with all of them has the window's paper.)
        let place = place.when(self.project.is_some(), |d| d.bg(p.background));
        if let Some(problem) = &self.problem {
            let problem = div().text_sm().text_color(p.danger).child(problem.clone());
            return place.px(px(20.)).py(px(14.)).child(problem);
        }
        let across = self.measure();
        let (width, id) = (self.width.clone(), cx.entity_id());
        let list = v_virtual_list(
            cx.entity(),
            "project-artifacts",
            self.sizes.clone(),
            move |this, range, window, cx| {
                let p = Palette::of(cx);
                let touch = window.last_input_was_touch();
                let mut rows = Vec::with_capacity(range.len());
                this.let_go_of_far(range.clone(), across);
                for row in range {
                    let mut line = h_flex()
                        .size_full()
                        .px(px(EDGE))
                        .pt(px(EDGE))
                        .items_start()
                        .gap(px(GAP));
                    let (from, few) = match this.rows.get(row) {
                        Some(Row::Cards(from, few)) => (*from, *few),
                        Some(Row::Name(group)) => {
                            let (name, count) = this.groups[*group].clone();
                            line = line.child(group_name(name, count, *group, &p));
                            (0, 0)
                        }
                        None => (0, 0),
                    };
                    for ix in from..from + few {
                        this.ask_for_picture(this.listed[ix], cx);
                        line = line.child(this.card(ix, touch, &p, window, cx));
                    }
                    rows.push(line);
                }
                rows
            },
        );
        place.child(
            div()
                .flex_1()
                .min_h_0()
                .px(px(MARGIN - EDGE))
                .pt(px(TOP - EDGE))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .child(
                            canvas(
                                move |area, window, _| {
                                    let new = f32::from(area.size.width) - 2. * EDGE;
                                    if width.replace(new) != new {
                                        // (While this one is drawn, nobody hears of it.)
                                        window.on_next_frame(move |_, cx| cx.notify(id));
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .when(self.width.get() > 0., |d| {
                            d.child(list.track_scroll(&self.scroll).size_full())
                        }),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_group_begins_on_a_line_of_its_own_under_its_name() {
        let groups = [("Shop".into(), 3), ("Chats".into(), 1)];
        let lines = [
            Row::Name(0),
            Row::Cards(0, 2),
            Row::Cards(2, 1),
            Row::Name(1),
            Row::Cards(3, 1),
        ];
        assert_eq!(rows(&groups, 2), lines);
        assert_eq!(rows(&[(SharedString::default(), 2)], 2), [Row::Cards(0, 2)]);
        assert_eq!(rows(&[(SharedString::default(), 0)], 2), []);
    }

    #[test]
    fn as_many_cards_as_fit_share_the_width() {
        // Ink Ledger Grid: two across on a narrow screen, three on a desktop, one when there is no room.
        assert_eq!(columns(352.), (2, 170.));
        assert_eq!(columns(100.), (1, 100.));
        assert_eq!(columns(0.), (1, 0.));
        let (count, width) = columns(1_000.);
        assert_eq!(count, 3);
        assert_eq!(width, (1_000. - 2. * GAP) / 3.);
    }

    #[test]
    fn kind_filter_boxes_use_plain_plural_names() {
        assert_eq!(kind_plural(ArtifactKind::Video), "Videos");
        assert_eq!(kind_plural(ArtifactKind::Design), "Designs");
        assert_eq!(kind_plural(ArtifactKind::Page), "Pages");
        assert_eq!(kind_plural(ArtifactKind::Doc), "Docs");
        assert_eq!(kind_plural(ArtifactKind::Slides), "Slides");
        assert_eq!(kind_plural(ArtifactKind::Diagram), "Diagrams");
        assert_eq!(kind_plural(ArtifactKind::Image), "Images");
    }

    fn of_kind(kind: ArtifactKind) -> ArtifactInfo {
        serde_json::from_value(serde_json::json!({
            "id": "0c1d2e3f-0000-4000-8000-000000000001",
            "project_id": "p",
            "thread_id": "t",
            "handle": "a1",
            "title": "Clip",
            "kind": kind,
            "by": "t1",
            "version": 1,
            "created_at_ms": 0,
            "updated_at_ms": 0,
        }))
        .unwrap()
    }

    #[test]
    fn the_filters_narrow_by_video_kind_and_by_maker() {
        let clip = of_kind(ArtifactKind::Video);
        let mut page = of_kind(ArtifactKind::Page);
        page.by = "t2".into();
        let videos = Filters {
            kind: Some(ArtifactKind::Video),
            by: None,
        };
        assert!(videos.lets_through(&clip) && !videos.lets_through(&page));
        let mine = Filters {
            kind: None,
            by: Some("t2".into()),
        };
        assert!(mine.lets_through(&page) && !mine.lets_through(&clip));
        let all = Filters::default();
        assert!(all.lets_through(&clip) && all.lets_through(&page));
    }

    #[test]
    fn the_machine_scope_separates_this_machine_from_another() {
        let local = of_kind(ArtifactKind::Page);
        let mut other = of_kind(ArtifactKind::Design);
        other.thread_id = loft_protocol::ThreadId::there("mini", "chat");
        assert_eq!(machine_of(&local), HERE);
        assert_eq!(machine_of(&other), "mini");
        // Every machine's scope has both; one machine's scope has only its own.
        assert!(in_machine_scope(&local, None) && in_machine_scope(&other, None));
        assert!(in_machine_scope(&local, Some(HERE)));
        assert!(!in_machine_scope(&other, Some(HERE)));
        assert!(in_machine_scope(&other, Some("mini")));
        assert!(!in_machine_scope(&local, Some("mini")));
    }

    #[test]
    fn searching_a_local_machine_name_does_not_match_a_remote_artifact() {
        let local = of_kind(ArtifactKind::Page);
        let mut other = of_kind(ArtifactKind::Design);
        other.thread_id = loft_protocol::ThreadId::there("mini", "chat");
        other.title = "Other clip".into();
        let names = std::collections::HashMap::from([
            (HERE.to_owned(), SharedString::from("Local Studio")),
            ("mini".to_owned(), SharedString::from("Mac Mini")),
        ]);
        let local_name = Query::new("Local Studio");
        assert!(machine_is_found(&local, &local_name, &names));
        assert!(!machine_is_found(&other, &local_name, &names));
        let other_name = Query::new("Mac Mini");
        assert!(machine_is_found(&other, &other_name, &names));
        assert!(!machine_is_found(&local, &other_name, &names));
        // By machine ID too.
        assert!(machine_is_found(&other, &Query::new("mini"), &names));
        assert!(!machine_is_found(&local, &Query::new("mini"), &names));
    }
}
