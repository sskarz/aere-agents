// Changed for Aere Agents: new here.
//! What a project's agents made for the person, each with a small picture, the last changed first: the grid behind "All" in the Threads tab,
//! and what the shelf there (`shelf.rs`) shows. A press opens one beside the chat (`project/artifact.rs`).
//!
//! There may be hundreds. Only the rows on the screen are built, and a picture is asked for when its card is.

use super::search::Query;
use super::{Asking, went_away};
use crate::pictures::SafeImage;
use crate::press::ClaimsPress as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    Icon, Sizable as _, VirtualListScrollHandle, h_flex, v_flex, v_virtual_list,
};
use gpui_kit::{
    AnyElement, App, Context, Entity, ImageFormat, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Pixels, Render, ScrollStrategy, SharedString, Size,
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
/// A card isn't narrower, unless the panel is.
const CARD_WIDTH: f32 = 150.;
pub(super) const TITLE_CHARACTERS: usize = 200;
/// So many screens away a card's picture is still kept.
const FAR: usize = 3;
/// So long the engine can take a deletion back.
pub(super) const UNDO: Duration = Duration::from_secs(28);

/// So many pictures are kept for the shelf and for the threads' rows.
const KEPT_PICTURES: usize = 96;
/// So long a card says that it was updated.
const TICK: Duration = Duration::from_secs(2);

/// So long before a picture that didn't come is asked for again.
const PAUSE: Duration = Duration::from_secs(10);

/// How many cards stand beside each other, and how wide each is.
fn columns(width: f32) -> (usize, f32) {
    let count = (((width + GAP) / (CARD_WIDTH + GAP)).floor() as usize).max(1);
    let gaps = GAP * (count - 1) as f32;
    (count, ((width - gaps) / count as f32).max(0.))
}

pub(crate) fn kind_name(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Page => "Page",
        ArtifactKind::Doc => "Document",
        ArtifactKind::Diagram => "Diagram",
        ArtifactKind::Image => "Picture",
    }
}

pub(crate) fn kind_icon(kind: ArtifactKind) -> IconName {
    match kind {
        ArtifactKind::Page => IconName::AppWindow,
        ArtifactKind::Doc => IconName::FileText,
        ArtifactKind::Diagram => IconName::Workflow,
        ArtifactKind::Image => IconName::Image,
    }
}

pub(crate) fn title(artifact: &ArtifactInfo) -> String {
    crate::command_text::words_on_a_line(&artifact.title, TITLE_CHARACTERS)
}

/// What the engine has for a picture. It is asked once for each version.
struct Picture {
    version: u32,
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

pub(crate) struct ArtifactsView {
    store: Entity<AppStore>,
    project: ProjectId,
    artifacts: Vec<ArtifactInfo>,
    /// Those of them the grid shows, in order.
    listed: Vec<usize>,
    query: Query,
    is_here: bool,
    asking: Asking,
    was_connected: bool,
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
    /// The one that was deleted last, while that can be undone.
    deleted: Option<(ArtifactId, SharedString, Task<()>)>,
    _subs: [Subscription; 2],
}

impl ArtifactsView {
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::ArtifactsChanged { project_id, .. } = event
                    && *project_id == this.project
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
            }),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            artifacts: Vec::new(),
            listed: Vec::new(),
            query: Query::default(),
            is_here: false,
            asking: Asking::default(),
            problem: None,
            pictures: HashMap::new(),
            wanted: 0,
            has_no_pictures: false,
            updated: HashMap::new(),
            width: Rc::default(),
            sizes: Rc::default(),
            scroll: VirtualListScrollHandle::new(),
            deleted: None,
            _subs: subs,
        };
        this.ask(cx);
        this
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.asking.begins() {
            let project_id = self.project.clone();
            let store = self.store.clone();
            let request = Request::ListArtifacts { project_id };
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
                if self.deleted.as_ref().is_some_and(|(id, ..)| is_there(id)) {
                    self.deleted = None;
                }
                self.artifacts = artifacts;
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

    fn find_again(&mut self) {
        let found = self.artifacts.iter().enumerate();
        let found = found.filter(|(_, a)| super::shelf::is_found(a, &self.query));
        self.listed = found.map(|(ix, _)| ix).collect();
    }

    /// How many the grid shows.
    pub(super) fn listed(&self) -> usize {
        self.listed.len()
    }

    /// The grid's, line by line as they stand.
    pub(super) fn lines(&self) -> Vec<Vec<ArtifactId>> {
        let (across, _) = columns(self.width.get());
        let id = |ix: &usize| self.artifacts[*ix].id.clone();
        let lines = self.listed.chunks(across);
        lines.map(|line| line.iter().map(id).collect()).collect()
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
        let (id, version) = (artifact.id.clone(), artifact.version);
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
        let near = (rows.start * across).saturating_sub(around)..rows.end * across + around;
        if self.pictures.len() > near.len() {
            let near: HashSet<_> = (self.listed.iter().enumerate())
                .filter(|(ix, _)| near.contains(ix))
                .map(|(_, at)| &self.artifacts[*at].id)
                .collect();
            self.pictures.retain(|id, _| near.contains(id));
        }
    }

    pub(crate) fn delete(&mut self, id: ArtifactId, cx: &mut Context<Self>) {
        let Some(artifact) = self.artifacts.iter().find(|a| a.id == id) else {
            return;
        };
        let title = title(artifact).into();
        let store = self.store.clone();
        let request = Request::DeleteArtifact {
            artifact_id: id.clone(),
        };
        request_in(&store, request, cx, move |this, answer, cx| match answer {
            Ok(_) => {
                this.is_gone(id, title, cx);
                this.ask(cx);
            }
            Err(err) => this
                .store
                .update(cx, |store, cx| store.fail(err.message, cx)),
        });
    }

    /// It can be had back for a while.
    fn is_gone(&mut self, id: ArtifactId, title: SharedString, cx: &mut Context<Self>) {
        let over = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO).await;
            _ = this.update(cx, |this, cx| {
                this.deleted = None;
                cx.notify();
            });
        });
        self.deleted = Some((id, title, over));
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some((id, title, _)) = self.deleted.take() else {
            return;
        };
        let store = self.store.clone();
        let request = Request::RestoreArtifact {
            artifact_id: id.clone(),
        };
        request_in(&store, request, cx, |this, answer, cx| {
            let Err(err) = answer else { return };
            // The engine may be away for a moment.
            if this.deleted.is_none() {
                this.is_gone(id, title, cx);
            }
            (this.store).update(cx, |store, cx| store.fail(err.message, cx));
        });
        cx.notify();
    }

    /// What was deleted last, and the way back.
    pub(super) fn undo_bar(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.deleted.as_ref().map(|(_, title, _)| {
            let undo = Button::new("undo-delete");
            #[cfg(all(test, feature = "test-support"))]
            let undo = undo.debug_selector(|| "undo delete".into());
            h_flex()
                .flex_none()
                .h(px(40.))
                .px(px(20.))
                .gap_2()
                .items_center()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(div().min_w_0().truncate().child(title.clone()))
                .child(div().flex_none().child("deleted"))
                .child(
                    undo.cursor_pointer()
                        .label("Undo")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
                .into_any_element()
        })
    }

    fn measure(&mut self) -> usize {
        let (across, width) = columns(self.width.get());
        let rows = self.listed.len().div_ceil(across);
        let height = width / PICTURE_SHAPE + WORDS_HEIGHT + GAP;
        let is_new = |sizes: &Vec<Size<Pixels>>| {
            sizes.len() != rows || sizes.first().is_some_and(|s| s.height != px(height))
        };
        if is_new(&self.sizes) {
            self.sizes = Rc::new(vec![size(px(0.), px(height)); rows]);
        }
        across
    }

    fn card(&self, ix: usize, touch: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let artifact = &self.artifacts[self.listed[ix]];
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&loft_protocol::ThreadId(artifact.id.0.clone()), "card");
        let (_, width) = columns(self.width.get());
        let picture = self.pictures.get(&artifact.id);
        let picture = picture.and_then(|picture| picture.image.clone());
        let id = artifact.id.clone();
        let view = cx.weak_entity();
        let items = menu(artifact, &self.store, move |id, cx| {
            _ = view.update(cx, |view, cx| view.delete(id, cx));
        });
        let more = Button::new(SharedString::from(format!("artifact-menu-{id}")))
            .cursor_pointer()
            .icon(IconName::Ellipsis)
            .ghost()
            .xsmall()
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, items.clone());
        let card = v_flex().id(SharedString::from(format!("artifact-{id}")));
        #[cfg(all(test, feature = "test-support"))]
        let card = {
            let title = artifact.title.clone();
            card.debug_selector(move || format!("artifact {title}"))
        };
        let when = crate::settings::web::ago(artifact.updated_at_ms);
        card.group("artifact")
            .w(px(width))
            .flex_none()
            .gap(px(7.))
            .cursor_pointer()
            .child(
                div()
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
                        Some(picture) => {
                            d.child(img(picture).size_full().object_fit(ObjectFit::Cover))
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
                            .child(div().truncate().child(title(artifact)))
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
                            .when(!touch, |d| {
                                d.invisible().group_hover("artifact", |d| d.visible())
                            })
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

/// What can be done with an artifact, wherever it shows.
pub(crate) fn menu(
    artifact: &ArtifactInfo,
    store: &Entity<AppStore>,
    delete: impl Fn(ArtifactId, &mut App) + Clone + 'static,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static {
    let (id, version) = (artifact.id.clone(), artifact.version);
    let store = store.clone();
    move |menu, _, _| {
        let (copy, to_delete, delete) = (id.clone(), id.clone(), delete.clone());
        let store = store.clone();
        let duplicate = PopupMenuItem::new("Make a Copy")
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| {
                let artifact_id = copy.clone();
                let request = Request::DuplicateArtifact {
                    artifact_id,
                    version,
                };
                ask(&store, request, cx);
            });
        let remove = PopupMenuItem::new("Delete")
            .icon(IconName::Trash)
            .on_click(move |_, _, cx| delete(to_delete.clone(), cx));
        menu.item(duplicate).separator().item(remove)
    }
}

impl Render for ArtifactsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let place = v_flex().size_full().bg(p.background);
        if let Some(problem) = &self.problem {
            let problem = div().text_sm().text_color(p.danger).child(problem.clone());
            return place.px(px(20.)).py(px(14.)).child(problem);
        }
        let across = self.measure();
        let deleted = self.undo_bar(&p, cx);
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
                    let all = row * across..((row + 1) * across).min(this.listed.len());
                    let mut line = h_flex().size_full().items_start().gap(px(GAP));
                    for ix in all {
                        this.ask_for_picture(this.listed[ix], cx);
                        line = line.child(this.card(ix, touch, &p, cx));
                    }
                    rows.push(line);
                }
                rows
            },
        );
        // It isn't known how many fit before it was drawn once.
        if self.is_here && !self.listed.is_empty() && self.width.get() == 0. {
            window.request_animation_frame();
        }
        place.children(deleted).child(
            div().flex_1().min_h_0().px(px(20.)).pt(px(14.)).child(
                div()
                    .relative()
                    .size_full()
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
    fn as_many_cards_as_fit_share_the_width() {
        assert_eq!(columns(352.), (2, 169.));
        assert_eq!(columns(100.), (1, 100.));
        assert_eq!(columns(0.), (1, 0.));
        let (count, width) = columns(1_000.);
        assert_eq!(count, 6);
        assert!(width >= CARD_WIDTH);
    }
}
