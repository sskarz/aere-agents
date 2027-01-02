// Changed for Aere Agents: new here.
//! What was made in a chat, on a card in it: that something is being made, the thing itself with its picture, what changed, or why it couldn't
//! be saved. And what can be done with an artifact wherever one shows: its menu, another name, deleting it with a way back.
//!
//! A card keeps what was so when it was put there. What the artifact is called now, its picture, and that it is gone, the engine is asked when
//! the card is drawn, and again when the artifact changes. Titles and notes are an agent's words: shown as text, and nothing more.

use super::Asking;
use super::artifacts::{
    PAUSE, TITLE_CHARACTERS, ask, kind_icon, kind_name, title, video_play_badge,
};
use super::naming::{NameField, Named};
use crate::buttons::{self, Fits as _};
use crate::command_text::words_on_a_line;
use crate::pictures::SafeImage;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use aere_wire::ArtifactCard;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, ImageFormat,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, Window,
    div, img, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    ArtifactId, ArtifactInfo, ArtifactKind, ErrorBody, ErrorCode, Item, ItemStatus, Request,
    Response,
};
use std::collections::HashMap;
use std::time::Duration;

/// As wide as a card gets, and as high as one with a picture is at least.
const CARD: (f32, f32) = (520., 88.);
const PICTURE: (f32, f32) = (120., 72.);
/// On the line of a change.
const SMALL: (f32, f32) = (58., 34.);
const NOTE_CHARACTERS: usize = 140;
/// Why something couldn't be saved is told whole, within reason.
const WHY_CHARACTERS: usize = 1_000;
/// So many artifacts are known at a time: more than are on a screen.
const MOST: usize = 64;
/// How long the picture of a design is left as it is while that is changed.
const CHANGES: Duration = Duration::from_secs(3);
/// The engine ended while something was made, and the card doesn't say that yet.
const INTERRUPTED: &str = "It stopped before this was saved.";

/// An artifact that a card in some chat is about.
#[derive(Default)]
struct Known {
    /// `None`: nobody has said yet.
    info: Option<ArtifactInfo>,
    is_gone: bool,
    picture: Option<SafeImage>,
    /// The version whose picture was asked for, and how often that was saved.
    pictured: Option<(u32, u32)>,
    /// The one that didn't come, and so was asked for twice.
    again: Option<(u32, u32)>,
    /// A design is being changed: its picture is asked for after a while.
    waits: Option<Task<()>>,
    asking: Asking,
    /// When it was drawn last: a number that only grows.
    drawn: u64,
}

struct Renaming {
    id: ArtifactId,
    place: SharedString,
    field: Entity<NameField>,
    _named: Subscription,
}

/// What a window knows of the artifacts that its chats have cards of.
pub(crate) struct Made {
    store: gpui_kit::WeakEntity<AppStore>,
    known: HashMap<ArtifactId, Known>,
    drawn: u64,
    was_connected: bool,
    /// The one that gets another name, and the card of it that the person began that on.
    renaming: Option<Renaming>,
    _subs: [Subscription; 2],
}

impl Made {
    pub(crate) fn of(store: &Entity<AppStore>, cx: &mut App) -> Entity<Self> {
        if let Some(made) = &store.read(cx).made {
            return made.clone();
        }
        let made = cx.new(|cx| Self::new(store, cx));
        store.update(cx, |store, _| store.made = Some(made.clone()));
        made
    }

    fn new(store: &Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(store, |this, _, event, cx| {
                if let StoreEvent::ArtifactsChanged { artifact_id, .. } = event
                    && this.known.contains_key(artifact_id)
                {
                    this.ask(artifact_id.clone(), cx);
                }
            }),
            // What changed while the engine was away wasn't told. (A card asks again when it is drawn.)
            cx.observe(store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.known.clear();
                }
                this.was_connected = is_connected;
            }),
        ];
        Self {
            was_connected: store.read(cx).client().is_some(),
            store: store.downgrade(),
            known: HashMap::new(),
            drawn: 0,
            renaming: None,
            _subs: subs,
        }
    }

    /// A card of it is drawn.
    fn wants(&mut self, id: &ArtifactId, cx: &mut Context<Self>) {
        self.drawn += 1;
        let drawn = self.drawn;
        if let Some(known) = self.known.get_mut(id) {
            known.drawn = drawn;
            return;
        }
        if self.known.len() >= MOST {
            let oldest = self.known.iter().min_by_key(|(_, known)| known.drawn);
            if let Some(oldest) = oldest.map(|(id, _)| id.clone()) {
                self.known.remove(&oldest);
            }
        }
        let known = Known {
            drawn,
            ..Known::default()
        };
        self.known.insert(id.clone(), known);
        self.ask(id.clone(), cx);
    }

    fn ask(&mut self, id: ArtifactId, cx: &mut Context<Self>) {
        let Some(known) = self.known.get_mut(&id) else {
            return;
        };
        let Some(store) = self.store.upgrade() else {
            return;
        };
        if !known.asking.begins() {
            return;
        }
        let request = Request::ReadArtifact {
            artifact_id: id.clone(),
        };
        request_in(&store, request, cx, move |this, answer, cx| {
            this.got(&id, answer, cx);
            let again = this.known.get_mut(&id);
            if again.is_some_and(|known| known.asking.ends()) {
                this.ask(id, cx);
            }
        });
    }

    fn got(
        &mut self,
        id: &ArtifactId,
        answer: Result<Response, ErrorBody>,
        cx: &mut Context<Self>,
    ) {
        let Some(known) = self.known.get_mut(id) else {
            return;
        };
        match answer {
            Ok(Response::Artifact { artifact, .. }) => {
                known.is_gone = false;
                known.info = Some(artifact);
                self.ask_for_picture(id, cx);
            }
            Err(err) if err.code == ErrorCode::NotFound => known.is_gone = true,
            _ => {}
        }
        self.changed(cx);
    }

    /// The chats are drawn again.
    fn changed(&self, cx: &mut Context<Self>) {
        _ = self.store.update(cx, |_, cx| cx.notify());
    }

    fn ask_for_picture(&mut self, id: &ArtifactId, cx: &mut Context<Self>) {
        let (Some(known), Some(store)) = (self.known.get_mut(id), self.store.upgrade()) else {
            return;
        };
        let version = (known.info.as_ref()).map(|info| (info.version, info.saves));
        if version.is_none() || known.pictured == version {
            return;
        }
        let is_same = known.pictured.map(|(of, _)| of) == version.map(|(of, _)| of);
        if is_same && known.waits.is_none() {
            let id = id.clone();
            known.waits = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CHANGES).await;
                _ = this.update(cx, |this, cx| {
                    if let Some(known) = this.known.get_mut(&id) {
                        known.pictured = None;
                        this.ask_for_picture(&id, cx);
                    }
                });
            }));
        }
        if is_same {
            return;
        }
        known.waits = None;
        known.pictured = version;
        let request = Request::ArtifactPicture {
            artifact_id: id.clone(),
        };
        let id = id.clone();
        request_in(&store, request, cx, move |this, answer, cx| {
            let known = this.known.get_mut(&id);
            let Some(known) = known.filter(|known| known.pictured == version) else {
                return;
            };
            match answer {
                Ok(Response::Picture { png }) => {
                    // The one before stays when this one can't be shown.
                    let new = SafeImage::small(ImageFormat::Png, png.0);
                    known.picture = new.or(known.picture.take());
                    this.changed(cx);
                }
                // There is no browser to draw it.
                Err(err) if err.code == ErrorCode::Unsupported => {}
                // It may have been busy, or not there yet.
                _ if known.again != version => {
                    known.again = version;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(PAUSE).await;
                        _ = this.update(cx, |this, cx| {
                            let known = this.known.get_mut(&id);
                            if let Some(known) = known.filter(|known| known.pictured == version) {
                                known.pictured = None;
                                this.ask_for_picture(&id, cx);
                            }
                        });
                    })
                    .detach();
                }
                // It is asked again with the next change.
                _ => {}
            }
        });
    }

    /// The field that stands where the name of `id` does, on the card where it was asked for.
    pub(super) fn name_field(&self, id: &ArtifactId, place: &str) -> Option<Entity<NameField>> {
        let now = self.renaming.as_ref()?;
        (now.id == *id && now.place == place).then(|| now.field.clone())
    }

    fn rename(
        &mut self,
        id: ArtifactId,
        place: SharedString,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| NameField::new(title, 14., window, cx));
        let sub = cx.subscribe(&field, |this, _, Named(name), cx| {
            let Some(Renaming {
                id: artifact_id, ..
            }) = this.renaming.take()
            else {
                return;
            };
            if let (Some(title), Some(store)) = (name.clone(), this.store.upgrade()) {
                let request = Request::RenameArtifact { artifact_id, title };
                cx.defer(move |cx| ask(&store, request, cx));
            }
            this.changed(cx);
        });
        self.renaming = Some(Renaming {
            id,
            place,
            field,
            _named: sub,
        });
        self.changed(cx);
    }
}

/// It is deleted, and a notice says so for a while, with the way back.
pub(crate) fn delete(store: &Entity<AppStore>, id: ArtifactId, title: String, cx: &mut App) {
    store.update(cx, |store, cx| {
        let artifact_id = id.clone();
        let request = Request::DeleteArtifact { artifact_id };
        store.request_result(request, cx, move |store, answer, cx| match answer {
            Ok(_) => cx.emit(StoreEvent::ArtifactDeleted {
                artifact_id: id,
                title,
            }),
            Err(err) => store.fail(err.message, cx),
        });
    });
}

/// The notice of a deletion.
pub(crate) fn says_deleted(
    store: &Entity<AppStore>,
    id: &ArtifactId,
    title: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let (artifact_id, name, store) = (id.clone(), title.to_owned(), store.clone());
    let undo = move |cx: &mut App| {
        let deleted = StoreEvent::ArtifactDeleted {
            artifact_id: artifact_id.clone(),
            title: name.clone(),
        };
        let artifact_id = artifact_id.clone();
        store.update(cx, |store, cx| {
            let request = Request::RestoreArtifact { artifact_id };
            store.request_result(request, cx, move |store, answer, cx| {
                let Err(err) = answer else {
                    return;
                };
                let is_away = store.is_away() || crate::panel::page::lost_connection(&err);
                store.fail(err.message, cx);
                // The way back stays while the engine can't be asked.
                if is_away {
                    cx.emit(deleted);
                }
            });
        });
    };
    let said = format!("Deleted {title}");
    // (The one of the try before may still be on its way out.)
    let key = format!("{} {}", id.0, uuid::Uuid::new_v4());
    super::shared::says_with_undo(said, key, "undo delete", undo, window, cx);
}

/// Its menu, the same on every card of it. `place`: which card that is, for the field that takes a new name; `None`
/// where there is no name to change.
pub(crate) fn menu(
    id: &ArtifactId,
    place: Option<SharedString>,
    title: String,
    store: &Entity<AppStore>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + 'static {
    let (id, store) = (id.clone(), store.clone());
    move |menu, _, _| {
        let emits = |words: &'static str, icon: IconName, event: StoreEvent| {
            let store = store.clone();
            PopupMenuItem::new(words)
                .icon(icon)
                .on_click(move |_, _, cx| {
                    let event = event.clone();
                    store.update(cx, |_, cx| cx.emit(event));
                })
        };
        let open = StoreEvent::OpenArtifact {
            artifact_id: id.clone(),
        };
        let whole = StoreEvent::OpenArtifactPage {
            artifact_id: Some(id.clone()),
        };
        let rename = place.clone().map(|place| {
            let (store, id, title) = (store.clone(), id.clone(), title.clone());
            PopupMenuItem::new("Rename…")
                .icon(IconName::Pencil)
                .on_click(move |_, window, cx| {
                    let (id, place, title) = (id.clone(), place.clone(), title.clone());
                    let made = Made::of(&store, cx);
                    made.update(cx, |made, cx| made.rename(id, place, title, window, cx));
                })
        });
        let delete_it = {
            let (store, id, title) = (store.clone(), id.clone(), title.clone());
            PopupMenuItem::new("Delete Artifact")
                .icon(IconName::Trash)
                .on_click(move |_, _, cx| delete(&store, id.clone(), title.clone(), cx))
        };
        menu.item(emits("Open", IconName::PanelRight, open))
            .item(emits(FULL_PAGE, IconName::ArrowUpRight, whole))
            .separator()
            .when_some(rename, |menu, rename| menu.item(rename).separator())
            .item(delete_it)
    }
}

/// Where the Mac app opens a tab, this one has a page of the window.
pub(crate) const FULL_PAGE: &str = "Open Full Page";

fn id_on(card: &ArtifactCard) -> Option<ArtifactId> {
    let id = card.artifact?;
    Some(ArtifactId(uuid::Uuid::from(id).to_string()))
}

fn kind_on(card: &ArtifactCard) -> Option<ArtifactKind> {
    let kind = serde_json::Value::from(card.kind.as_deref()?);
    serde_json::from_value(kind).ok()
}

/// Called for each card that is drawn, before it is.
pub(super) fn ensure(card: &ArtifactCard, store: &Entity<AppStore>, cx: &mut App) {
    if card.state != "refused"
        && let Some(id) = id_on(card)
    {
        let made = Made::of(store, cx);
        made.update(cx, |made, cx| made.wants(&id, cx));
    }
}

/// "Page · v2 · by t3"
fn meta(card: &ArtifactCard) -> String {
    let mut parts = vec![kind_on(card).map_or("Artifact", kind_name).to_owned()];
    if card.version > 0 {
        parts.push(format!("v{}", card.version));
    }
    parts.extend(whose(card));
    parts.join(" · ")
}

/// (A chat outside projects has only its own.)
fn whose(card: &ArtifactCard) -> Option<String> {
    let by = words_on_a_line(&card.by, 40);
    let is_named = !by.is_empty() && by != "chat";
    let how = if card.is_from_thread { "from" } else { "by" };
    is_named.then(|| format!("{how} {by}"))
}

/// What a chat has of one that is made, was made or changed, or couldn't be saved.
pub(super) fn chat_card(
    card: &ArtifactCard,
    item: &Item,
    store: &Entity<AppStore>,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let id = id_on(card);
    let made = store.read(cx).made.as_ref().map(|made| made.read(cx));
    let known = made
        .zip(id.as_ref())
        .and_then(|(made, id)| made.known.get(id));
    let now = known.and_then(|known| known.info.as_ref());
    // The person may have given it another name since.
    let name = now.map_or_else(|| words_on_a_line(&card.title, TITLE_CHARACTERS), title);
    let handle = words_on_a_line(&card.handle, 12);
    let picture = |size: (f32, f32)| {
        let picture = known.and_then(|known| known.picture.clone());
        picture_of(picture, kind_on(card), size, p)
    };
    let field = made.zip(id.as_ref());
    let field = field.and_then(|(made, id)| made.name_field(id, &item.id.0));
    let drawn = Drawn {
        key: item.id.0.clone(),
        store,
        p,
        name,
        handle,
        id,
    };
    let is_gone = known.is_some_and(|known| known.is_gone);
    match card.state.as_str() {
        "making" if item.status == ItemStatus::InProgress => drawn.making(card),
        "making" => drawn.refused(INTERRUPTED, false),
        "refused" => drawn.refused(&card.note, card.is_storage_full),
        _ if is_gone => drawn.deleted(),
        "updated" => drawn.updated(card, picture(SMALL), field),
        _ => drawn.saved(card, picture(PICTURE), field),
    }
}

fn picture_of(
    picture: Option<SafeImage>,
    kind: Option<ArtifactKind>,
    (width, height): (f32, f32),
    p: &Palette,
) -> gpui_kit::Div {
    let icon = Icon::new(kind.map_or(IconName::Layers, kind_icon)).size(px(height / 3.));
    let is_video = kind == Some(ArtifactKind::Video);
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(6.))
        .border_1()
        .border_color(p.border)
        .bg(p.muted)
        .text_color(p.muted_foreground)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .map(|d| match picture {
            Some(picture) => d
                .child(img(picture).size_full().object_fit(ObjectFit::Cover))
                .when(is_video, |d| {
                    d.child(video_play_badge((height * 0.48).clamp(18., 28.)))
                }),
            None if is_video => d.child(video_play_badge((height * 0.48).clamp(18., 28.))),
            None => d.child(icon),
        })
}

/// One card, as it is drawn now.
struct Drawn<'a> {
    key: String,
    store: &'a Entity<AppStore>,
    p: &'a Palette,
    name: String,
    /// "a4"
    handle: String,
    id: Option<ArtifactId>,
}

impl Drawn<'_> {
    fn place(&self, says: String) -> gpui_kit::Stateful<gpui_kit::Div> {
        let place = div().id(SharedString::from(format!("artifact-card-{}", self.key)));
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "artifact card".into());
        place.relative().w_full().max_w(px(CARD.0)).holds(says)
    }

    fn dashed(&self, says: String) -> gpui_kit::Stateful<gpui_kit::Div> {
        self.place(says)
            .rounded(px(aere_ink::Corners::Card.radius()))
            .border_1()
            .border_dashed()
            .border_color(self.p.border)
    }

    fn small(&self, words: impl Into<SharedString>) -> gpui_kit::Div {
        div()
            .text_sm()
            .text_color(self.p.muted_foreground)
            .child(words.into())
    }

    fn making(&self, card: &ArtifactCard) -> AnyElement {
        let words = format!("Making “{}”…", self.name);
        self.dashed(words.clone())
            .min_h(px(CARD.1))
            .p(px(8.))
            .flex()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .flex_none()
                    .w(px(PICTURE.0))
                    .h(px(PICTURE.1))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::ink::wave(true, self.p)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        crate::reader::line("making", words)
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(self.small(meta(card)).truncate()),
            )
            .into_any_element()
    }

    fn refused(&self, why: &str, is_full: bool) -> AnyElement {
        let words = format!("Couldn’t save “{}”", self.name);
        let why = words_on_a_line(why, WHY_CHARACTERS);
        let store = self.store.clone();
        let manage = is_full.then(|| {
            let manage = buttons::soft(SharedString::from(format!("manage-{}", self.key)));
            #[cfg(all(test, feature = "test-support"))]
            let manage = manage.debug_selector(|| "manage artifacts".into());
            manage
                .low()
                .accessibility_label("Manage artifacts")
                .label("Manage…")
                .on_click(move |_, _, cx| {
                    let all = StoreEvent::OpenArtifactPage { artifact_id: None };
                    store.update(cx, |_, cx| cx.emit(all));
                })
        });
        self.place(words.clone())
            .child(crate::ink::sheet(self.p.warning, self.p))
            .child(
                h_flex()
                    .relative()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .child(crate::ink::mark(&aere_ink::CAREFUL, self.p.warning))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                crate::reader::line("refused", words)
                                    .text_color(self.p.warning)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                crate::reader::line("why", why)
                                    .text_sm()
                                    .text_color(self.p.muted_foreground),
                            ),
                    )
                    .children(manage.map(|manage| div().flex_none().child(manage))),
            )
            .into_any_element()
    }

    fn deleted(&self) -> AnyElement {
        let words = format!("{} · {} was deleted", self.handle, self.name);
        self.dashed(words.clone())
            .px(px(14.))
            .py(px(9.))
            .child(
                crate::reader::line("gone", words)
                    .truncate()
                    .text_sm()
                    .text_color(self.p.muted_foreground),
            )
            .into_any_element()
    }

    /// It opens beside the chat, wherever on the card the press is.
    fn opens(&self, place: gpui_kit::Stateful<gpui_kit::Div>) -> gpui_kit::Stateful<gpui_kit::Div> {
        let Some(artifact_id) = self.id.clone() else {
            return place;
        };
        let store = self.store.clone();
        place
            .cursor_pointer()
            .claims_press()
            .on_click(move |_, _, cx| {
                let artifact_id = artifact_id.clone();
                store.update(cx, |_, cx| {
                    cx.emit(StoreEvent::OpenArtifact { artifact_id })
                });
            })
    }

    fn button(
        &self,
        look: fn(SharedString) -> gpui_kit::component::button::Button,
        words: &'static str,
        event: impl Fn(ArtifactId) -> StoreEvent + 'static,
    ) -> gpui_kit::component::button::Button {
        let button = look(SharedString::from(format!("{words}-{}", self.key)));
        #[cfg(all(test, feature = "test-support"))]
        let button = {
            let says = format!("{words} {}", self.handle);
            button.debug_selector(move || says)
        };
        let (store, id) = (self.store.clone(), self.id.clone());
        button
            .low()
            .accessibility_label(format!("{words} {}, {}", self.handle, self.name))
            .label(words)
            .on_click(move |_, _, cx| {
                // (The card opens it too.)
                cx.stop_propagation();
                if let Some(id) = id.clone() {
                    store.update(cx, |_, cx| cx.emit(event(id)));
                }
            })
    }

    fn open_button(
        &self,
        look: fn(SharedString) -> gpui_kit::component::button::Button,
    ) -> gpui_kit::component::button::Button {
        self.button(look, "Open", |artifact_id| StoreEvent::OpenArtifact {
            artifact_id,
        })
    }

    fn with_menu(&self, card: gpui_kit::Stateful<gpui_kit::Div>) -> AnyElement {
        match &self.id {
            Some(id) => card
                .context_menu(menu(
                    id,
                    Some(self.key.clone().into()),
                    self.name.clone(),
                    self.store,
                ))
                .into_any_element(),
            None => card.into_any_element(),
        }
    }

    fn saved(
        &self,
        card: &ArtifactCard,
        picture: gpui_kit::Div,
        field: Option<Entity<NameField>>,
    ) -> AnyElement {
        let meta = meta(card);
        let says = format!("Artifact {}, {}, {meta}", self.handle, self.name);
        let name = match field {
            Some(field) => field.into_any_element(),
            None => div()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(self.name.clone())
                .into_any_element(),
        };
        let whole = self.button(buttons::bare, "Full Page", |id| {
            StoreEvent::OpenArtifactPage {
                artifact_id: Some(id),
            }
        });
        let card = self
            .opens(self.place(says))
            .child(crate::ink::sheet(self.p.foreground, self.p))
            .child(
                h_flex()
                    .relative()
                    .min_h(px(CARD.1))
                    .p(px(8.))
                    .pr(px(12.))
                    .gap_x(px(14.))
                    .gap_y(px(6.))
                    .flex_wrap()
                    .items_center()
                    .child(picture)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(130.))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(self.p.muted_foreground)
                                    .children(
                                        kind_on(card)
                                            .map(|kind| Icon::new(kind_icon(kind)).size(px(11.))),
                                    )
                                    .child(self.handle.to_uppercase()),
                            )
                            .child(name)
                            .child(self.small(meta).truncate()),
                    )
                    .child(
                        v_flex()
                            .flex_none()
                            .gap(px(4.))
                            .child(self.open_button(buttons::main))
                            .child(whole.icon(IconName::ArrowUpRight)),
                    ),
            );
        self.with_menu(card)
    }

    /// "Updated a4 · Pricing page to v2 — Shorter heading"
    fn updated(
        &self,
        card: &ArtifactCard,
        picture: gpui_kit::Div,
        field: Option<Entity<NameField>>,
    ) -> AnyElement {
        let named = format!("{} · {}", self.handle, self.name);
        let mut rest = format!(" to v{}", card.version);
        if card.is_from_thread
            && let Some(from) = whose(card)
        {
            rest += &format!(" · {from}");
        }
        let note = words_on_a_line(&card.note, NOTE_CHARACTERS);
        if !note.is_empty() {
            rest += &format!(" — {note}");
        }
        let whole = format!("Updated {named}{rest}");
        let bold = "Updated ".len()..("Updated ".len() + named.len());
        let look = gpui_kit::HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            color: Some(self.p.foreground),
            ..Default::default()
        };
        let line = gpui_kit::StyledText::new(whole.clone()).with_highlights([(bold, look)]);
        let card = self
            .opens(self.place(whole))
            .child(crate::ink::sheet(self.p.border, self.p))
            .child(
                h_flex()
                    .relative()
                    .items_center()
                    .gap(px(12.))
                    .px(px(10.))
                    .py(px(7.))
                    .child(picture)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_clamp(2)
                            .text_sm()
                            .text_color(self.p.muted_foreground)
                            .map(|d| match field {
                                Some(field) => d.child(field),
                                None => d.child(line),
                            }),
                    )
                    .child(div().flex_none().child(self.open_button(buttons::soft))),
            );
        self.with_menu(card)
    }
}
