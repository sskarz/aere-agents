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
    AnyElement, App, Context, Entity, FocusHandle, ImageFormat, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Pixels, Render, ScrollStrategy, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, Window,
    canvas, div, img, prelude::FluentBuilder as _, px, size,
};
use loft_protocol::{
    ArtifactId, ArtifactInfo, ArtifactKind, ErrorBody, ErrorCode, ProjectId, Request, Response,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

/// A picture is this wide for its height, as the engine draws it.
const PICTURE_SHAPE: f32 = 1.6;
/// The words under it.
const WORDS_HEIGHT: f32 = 58.;
const GAP: f32 = 14.;
/// Left and right of them.
pub(super) const MARGIN: f32 = 20.;
/// Room around the cards in the list for what is drawn round the one the arrows are on.
const EDGE: f32 = 7.;
/// Over the first of them.
const TOP: f32 = 14.;
/// The line with a project's name over its artifacts.
const NAME_HEIGHT: f32 = 34.;
/// A card isn't narrower, unless the panel is.
const CARD_WIDTH: f32 = 150.;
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

/// How many cards stand beside each other, and how wide each is.
fn columns(width: f32) -> (usize, f32) {
    let count = (((width + GAP) / (CARD_WIDTH + GAP)).floor() as usize).max(1);
    let gaps = GAP * (count - 1) as f32;
    (count, ((width - gaps) / count as f32).max(0.))
}

/// In the order a menu has them.
const KINDS: [ArtifactKind; 7] = [
    ArtifactKind::Design,
    ArtifactKind::Slides,
    ArtifactKind::Page,
    ArtifactKind::Doc,
    ArtifactKind::Diagram,
    ArtifactKind::Image,
    ArtifactKind::Video,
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

/// Crisp play overlay centered on video artifact previews in cards, shelf and grid.
pub(crate) fn video_play_badge(diameter: f32) -> gpui_kit::Div {
    div()
        .absolute()
        .size(px(diameter))
        .rounded_full()
        .bg(gpui_kit::black().opacity(0.62))
        .text_color(gpui_kit::white())
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(IconName::Play).size(px(diameter * 0.48)))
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
        if self.project.is_some() {
            return;
        }
        let names = self.names(cx);
        if self.named != names {
            let was_there = !self.named.is_empty();
            self.named = names;
            self.find_again();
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
                self.find_again();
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
            self.find_again();
            cx.notify();
        }
    }

    pub(crate) fn filter(&mut self, filters: Filters, cx: &mut Context<Self>) {
        if self.filters != filters {
            self.filters = filters;
            self.find_again();
            cx.notify();
        }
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

    fn find_again(&mut self) {
        // (The last of a kind, or of a maker, may be gone.)
        let filters = &mut self.filters;
        filters
            .kind
            .take_if(|kind| !self.artifacts.iter().any(|a| a.kind == *kind));
        filters
            .by
            .take_if(|by| !self.artifacts.iter().any(|a| a.by == *by));
        let names = self.project.is_none().then_some(&self.named);
        let name = |a: &ArtifactInfo| names.and_then(|names| names.get(&a.project_id));
        let is_found = |a: &ArtifactInfo| {
            super::shelf::is_found(a, &self.query)
                || name(a).is_some_and(|(name, _)| self.query.finds(&fold(name)))
        };
        let found = self.artifacts.iter().enumerate();
        // (The engine may still know some of a project that is gone.)
        let is_there = |a: &ArtifactInfo| names.is_none() || name(a).is_some();
        let found =
            found.filter(|(_, a)| is_there(a) && self.filters.lets_through(a) && is_found(a));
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

    /// What it leaves out, and how the cards stand.
    pub(super) fn filter_bar(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let filters = &self.filters;
        let kind = filters
            .kind
            .map_or("all".to_owned(), |kind| kind_name(kind).to_lowercase());
        let by = filters.by.as_deref().unwrap_or("anyone");
        let by = crate::command_text::words_on_a_line(by, 40);
        let chip = |id: &'static str, words: String, is_on: bool| {
            let chip = buttons::pop_up(id);
            #[cfg(all(test, feature = "test-support"))]
            let chip = chip.debug_selector(move || id.into());
            chip.low().label(words).selected(is_on)
        };
        let view = cx.weak_entity();
        let item = move |words: String, is_on: bool, filters: Filters| {
            let view = view.clone();
            PopupMenuItem::new(words)
                .checked(is_on)
                .on_click(move |_, _, cx| {
                    let filters = filters.clone();
                    _ = view.update(cx, |view, cx| view.filter(filters, cx));
                })
        };
        let kinds = KINDS.into_iter();
        let kinds = kinds.filter(|kind| self.artifacts.iter().any(|a| a.kind == *kind));
        let kinds: Vec<_> = kinds.collect();
        let (makers, now, make) = (self.makers(), filters.clone(), item.clone());
        let by_kind = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let with = |kind| Filters {
                kind,
                ..now.clone()
            };
            let all = make("All Kinds".into(), now.kind.is_none(), with(None));
            let mut menu = menu.item(all).separator();
            for kind in &kinds {
                let is_on = now.kind == Some(*kind);
                menu = menu.item(make(kind_name(*kind).into(), is_on, with(Some(*kind))));
            }
            menu
        };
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
        let is_on = filters.kind.is_some();
        h_flex()
            .w_full()
            .gap(px(8.))
            .child(chip("kind of artifact", format!("Kind: {kind}"), is_on).dropdown_menu(by_kind))
            .child(
                chip(
                    "maker of artifact",
                    format!("Made by: {by}"),
                    filters.by.is_some(),
                )
                .dropdown_menu(by_maker),
            )
            .child(div().flex_1())
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(p.muted_foreground)
                    .child("Newest first"),
            )
            .into_any_element()
    }

    /// It shows none of those there are: what it says then, and a way back to all if only the filters leave them out.
    pub(super) fn finds_none(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if self.artifacts.is_empty() || !self.listed.is_empty() {
            return None;
        }
        let place = h_flex().gap(px(10.)).items_center();
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "no artifact matches".into());
        let is_filtered = self.filters != Filters::default();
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
                .on_click(cx.listener(|this, _, _, cx| this.filter(Filters::default(), cx)))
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
        let when = crate::settings::web::ago(artifact.updated_at_ms);
        let says = format!(
            "{}, {}, {}, {when}",
            artifact.handle,
            title(artifact),
            kind_name(artifact.kind)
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
        card.group("artifact")
            .relative()
            .children(mark)
            .says_quietly(says)
            .w(px(width))
            .flex_none()
            .gap(px(7.))
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(width / PICTURE_SHAPE))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.muted)
                    .text_color(p.muted_foreground)
                    .group_hover("artifact", |d| d.border_color(p.foreground))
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
                    }),
            )
            .child(
                h_flex()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(match field {
                                Some(field) => field.into_any_element(),
                                None => div().truncate().child(title(artifact)).into_any_element(),
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .text_color(p.muted_foreground)
                                    .child(format!("{} · {when}", kind_name(artifact.kind))),
                            ),
                    )
                    .child(
                        div()
                            .id("tools")
                            .flex_none()
                            .when(!touch, |d| crate::reader::under_pointer(d, "artifact"))
                            .claims_press()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(more),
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

fn group_name(name: SharedString, at: usize, p: &Palette) -> AnyElement {
    let line = div().id(("group", at));
    #[cfg(all(test, feature = "test-support"))]
    let line = {
        let name = name.clone();
        line.debug_selector(move || format!("group {name}"))
    };
    line.w_full()
        .h(px(NAME_HEIGHT - 8.))
        .truncate()
        .text_sm()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(p.muted_foreground)
        .heads(name.clone(), 2)
        .child(name)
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
                            let name = this.groups[*group].0.clone();
                            line = line.child(group_name(name, *group, &p));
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
        assert_eq!(columns(352.), (2, 169.));
        assert_eq!(columns(100.), (1, 100.));
        assert_eq!(columns(0.), (1, 0.));
        let (count, width) = columns(1_000.);
        assert_eq!(count, 6);
        assert!(width >= CARD_WIDTH);
    }
}
