// Changed for Aere Agents: new here.
//! One artifact beside the chat: a page of the daemon's browser, over it what it is called, its versions and what can be done
//! with it, under it the person's comments (`project/comments.rs`).
//!
//! Its name, what is said of its versions and where its links go are an agent's words: shown as text, and a link opens only once the person
//! has read where it goes.

use super::artifacts::{TITLE_CHARACTERS, UNDO, ask, kind_icon, kind_name, title};
use super::comments::Comments;
use super::{Asking, went_away};
use crate::panel::page::{PageEvent, PageView};
use crate::press::ClaimsPress as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use aere_wire::ArtifactCard;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, WeakEntity, Window, div, px,
};
use loft_protocol::{
    ArtifactComment, ArtifactFormat, ArtifactId, ArtifactInfo, ArtifactKind, ArtifactVersion,
    ErrorBody, ErrorCode, Item, Request, RequestId, Response,
};
use std::time::Duration;

/// So long it says that there is a new version.
const SAYS_UPDATED: Duration = Duration::from_secs(8);
const SHOW_BEFORE: &str = "Show the One Before";
const MAKE_LATEST: &str = "Make It the Latest";
const NOTE_CHARACTERS: usize = 80;

/// A version, as it is on the screen or about to be.
struct Shown {
    version: u32,
    page: Entity<PageView>,
    _subs: [Subscription; 2],
}

pub(crate) struct ArtifactView {
    pub(super) store: Entity<AppStore>,
    pub(super) id: ArtifactId,
    pub(super) artifact: Option<ArtifactInfo>,
    versions: Vec<ArtifactVersion>,
    asking: Asking,
    was_connected: bool,
    problem: Option<SharedString>,
    is_deleted: bool,
    /// It was deleted just now, and the engine can still take that back.
    undo: Option<Task<()>>,
    /// `None`: the latest, whichever that is.
    picked: Option<u32>,
    shown: Option<Shown>,
    /// Another version is being made ready. The one before stands until it is there.
    next: Option<Shown>,
    /// There was a new version, and this is the one before it.
    updated: Option<(u32, Task<()>)>,
    /// Where a link goes that the person pressed.
    pub(super) link: Option<Link>,
    renaming: Option<(Entity<InputState>, Subscription)>,
    pub(super) comments: Comments,
    /// Has the keys while the person comments, and the page doesn't.
    pub(super) focus: FocusHandle,
    _subs: [Subscription; 2],
}

impl ArtifactView {
    pub fn new(store: Entity<AppStore>, id: ArtifactId, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::ArtifactsChanged { artifact_id, .. } = event
                    && *artifact_id == this.id
                {
                    this.read(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.read(cx);
                }
                this.was_connected = is_connected;
            }),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            id,
            artifact: None,
            versions: Vec::new(),
            asking: Asking::default(),
            problem: None,
            is_deleted: false,
            undo: None,
            picked: None,
            shown: None,
            next: None,
            updated: None,
            link: None,
            renaming: None,
            comments: Comments::default(),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        this.read(cx);
        this
    }

    /// What its tab says.
    pub fn title(&self) -> String {
        self.artifact.as_ref().map_or_else(String::new, title)
    }

    pub(super) fn is_gone_for_good(&self) -> bool {
        self.is_deleted && self.undo.is_none()
    }

    pub fn kind(&self) -> Option<ArtifactKind> {
        self.artifact.as_ref().map(|artifact| artifact.kind)
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        if self.asking.begins() {
            let artifact_id = self.id.clone();
            let store = self.store.clone();
            let request = Request::ReadArtifact { artifact_id };
            request_in(&store, request, cx, |this, answer, cx| {
                this.got(answer, cx);
                if this.asking.ends() {
                    this.read(cx);
                }
            });
        }
    }

    pub(super) fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::Artifact {
                artifact,
                versions,
                comments,
            }) => {
                self.is_deleted = false;
                self.undo = None;
                self.problem = None;
                self.is_newer(&artifact, cx);
                self.artifact = Some(artifact);
                self.versions = versions;
                self.heard(comments, cx);
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) if err.code == ErrorCode::NotFound => {
                if self.artifact.is_some() && !self.is_deleted {
                    self.undo = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(UNDO).await;
                        _ = this.update(cx, |this, cx| {
                            this.undo = None;
                            cx.notify();
                        });
                    }));
                }
                self.is_deleted = true;
                self.shown = None;
                self.next = None;
            }
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    fn is_newer(&mut self, new: &ArtifactInfo, cx: &mut Context<Self>) {
        let Some(old) = self.artifact.as_ref().map(|old| old.version) else {
            return;
        };
        if self.picked.is_none() && old < new.version {
            let over = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SAYS_UPDATED).await;
                _ = this.update(cx, |this, cx| {
                    this.updated = None;
                    cx.notify();
                });
            });
            self.updated = Some((old, over));
        }
    }

    /// Its tab was closed with something in it that isn't saved. Only that is kept.
    pub fn rests(&mut self) {
        self.shown = None;
        self.next = None;
        self.link = None;
    }

    /// Something was changed, and the answer has it as it is now.
    fn change(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self) + 'static,
    ) {
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| match answer {
            Ok(answer) => {
                then(this);
                this.got(Ok(answer), cx);
                // The person did it.
                this.updated = None;
            }
            Err(err) => this
                .store
                .update(cx, |store, cx| store.fail(err.message, cx)),
        });
    }

    pub(super) fn page(&self) -> Option<&Entity<PageView>> {
        self.shown.as_ref().map(|shown| &shown.page)
    }

    /// The version on the screen.
    pub(super) fn version(&self) -> Option<u32> {
        self.shown.as_ref().map(|shown| shown.version)
    }

    pub(super) fn is_changing(&self) -> bool {
        self.next.is_some()
    }

    fn pick(&mut self, version: u32, cx: &mut Context<Self>) {
        let is_latest =
            (self.artifact.as_ref()).is_some_and(|artifact| artifact.version == version);
        self.picked = (!is_latest).then_some(version);
        self.updated = None;
        cx.notify();
    }

    /// The line over the page has one press, and what it does changes.
    fn press(&mut self, button: &'static str, cx: &mut Context<Self>) {
        match (button, &self.updated, self.picked) {
            (SHOW_BEFORE, Some((before, _)), _) => self.pick(*before, cx),
            (MAKE_LATEST, None, Some(version)) => {
                let artifact_id = self.id.clone();
                let request = Request::MakeArtifactLatest {
                    artifact_id,
                    version,
                };
                self.change(request, cx, move |this| {
                    this.picked.take_if(|picked| *picked == version);
                });
            }
            _ => {}
        }
    }

    /// What stands there is what should, or is on its way.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(artifact) = &self.artifact else {
            return;
        };
        let wanted = self.picked.unwrap_or(artifact.version);
        if self.version() == Some(wanted) {
            self.next = None;
            return;
        }
        if self.next.as_ref().is_none_or(|next| next.version != wanted) {
            let (store, id) = (self.store.clone(), self.id.clone());
            let page = cx.new(|cx| PageView::for_artifact(store, id, wanted, window, cx));
            let subs = [
                cx.subscribe(&page, |this, page, event, cx| match event {
                    PageEvent::Drawn => this.drawn(&page, cx),
                    // (The one the person reads isn't changed under their eyes.)
                    // Nor is one opened from a page they can't see yet.
                    PageEvent::Link(target)
                        if this.link.is_none() && this.page() == Some(&page) =>
                    {
                        this.link = Link::new(target);
                        cx.notify();
                    }
                    _ => {}
                }),
                // It may also say why it can't be shown.
                cx.observe(&page, |this, page, cx| {
                    let is_next = this.next.as_ref().is_some_and(|next| next.page == page);
                    if is_next && page.read(cx).is_settled() {
                        cx.notify();
                    }
                }),
            ];
            self.next = Some(Shown {
                version: wanted,
                page,
                _subs: subs,
            });
        }
        let is_there = |next: &Shown| next.page.read(cx).is_settled();
        if self.shown.is_none() || self.next.as_ref().is_some_and(is_there) {
            self.shown = self.next.take();
            self.link = None;
            self.turned(cx);
        }
    }

    fn drawn(&mut self, page: &Entity<PageView>, cx: &mut Context<Self>) {
        if self.page() == Some(page) {
            self.look_for_pins_soon(cx);
        }
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(title.clone(), window, cx);
            input
        });
        // A menu that closes gives the keys back to what had them.
        let field = input.clone();
        window.on_next_frame(move |window, cx| {
            field.update(cx, |field, cx| {
                field.focus(window, cx);
                field.set_selected_range(0..title.len(), cx);
            });
        });
        let sub = cx.subscribe(&input, |this, input, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let title = input.read(cx).value().trim().to_owned();
                if this.renaming.take().is_some() && !title.is_empty() && title != this.title() {
                    let artifact_id = this.id.clone();
                    this.change(Request::RenameArtifact { artifact_id, title }, cx, |_| {});
                }
                cx.notify();
            }
        });
        self.renaming = Some((input, sub));
        cx.notify();
    }

    /// The person says where to, and the engine writes it there.
    fn save(&self, format: ArtifactFormat, cx: &mut Context<Self>) {
        let Some(version) = self.version() else {
            return;
        };
        let version_info = self.versions.iter().find(|v| v.version == version);
        let picture = version_info.map_or("", |v| v.picture.as_str());
        let name = file_name(&self.title(), format, picture);
        let home = std::env::home_dir();
        let downloads = home.as_ref().map(|home| home.join("Downloads"));
        let dir = (downloads.filter(|dir| dir.is_dir()))
            .or(home)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        let (artifact_id, store) = (self.id.clone(), self.store.downgrade());
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(to))) = picked.await else {
                return;
            };
            let request = Request::SaveArtifact {
                artifact_id,
                version,
                format,
                to: to.to_string_lossy().into_owned(),
            };
            if let Some(store) = store.upgrade() {
                cx.update(|cx| ask(&store, request, cx));
            }
        })
        .detach();
    }
}

fn format_name(format: ArtifactFormat) -> &'static str {
    match format {
        ArtifactFormat::Html => "HTML",
        ArtifactFormat::Folder => "Folder",
        ArtifactFormat::Markdown => "Markdown",
        ArtifactFormat::Mermaid => "Mermaid",
        ArtifactFormat::Svg => "SVG",
        ArtifactFormat::Image => "Picture",
        ArtifactFormat::Pdf => "PDF",
        ArtifactFormat::Png => "PNG",
    }
}

/// What a file of it is called at first. No agent's title makes it a path, a hidden file, or one that Windows won't have. (As
/// `aere_artifacts::export` has it, which would bring the engine's store along.) `picture`: how one is saved as it was made, as the engine says.
fn file_name(title: &str, format: ArtifactFormat, picture: &str) -> String {
    let ending = match format {
        ArtifactFormat::Html => ".html",
        ArtifactFormat::Markdown => ".md",
        ArtifactFormat::Mermaid => ".mmd",
        ArtifactFormat::Svg => ".svg",
        ArtifactFormat::Pdf => ".pdf",
        ArtifactFormat::Png => ".png",
        ArtifactFormat::Image => [".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp"]
            .into_iter()
            .find(|ending| ending[1..] == *picture)
            .unwrap_or(""),
        ArtifactFormat::Folder => "",
    };
    // (A name that ends in ".exe" would make a program of it.)
    let has_no_ending = ending.is_empty();
    let plain = |c: char| {
        let is_plain = !c.is_control()
            && !crate::command_text::is_hidden(c)
            && !"/\\:*?\"<>|".contains(c)
            && !(has_no_ending && c == '.');
        if is_plain { c } else { ' ' }
    };
    let name: String = title.chars().map(plain).take(80).collect();
    let words = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = words.trim_matches(['.', ' ']);
    let base = name.split('.').next().unwrap_or(name).trim_end();
    if !name.chars().any(char::is_alphanumeric) {
        format!("Artifact{ending}")
    } else if is_device(base) {
        format!("{base}_{}{ending}", &name[base.len()..])
    } else {
        format!("{name}{ending}")
    }
}

/// Windows opens a device when a file is called that, whatever comes after a dot.
fn is_device(base: &str) -> bool {
    let base = base.to_ascii_uppercase();
    let numbered = |start: &str| {
        (base.strip_prefix(start))
            .is_some_and(|rest| rest.chars().count() == 1 && "0123456789¹²³".contains(rest))
    };
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str())
        || numbered("COM")
        || numbered("LPT")
}

const LINK_CHARACTERS: usize = 2_000;
/// No name of a site or address of a mailbox is longer. One that says it is only pushes its end out of sight.
const HOST_CHARACTERS: usize = 253;

/// A link that may be opened, as the person reads it and as it opens.
#[derive(Debug)]
pub(super) struct Link {
    /// Whose page it is, as a browser asks for it: letters that look like others are spelled out. Or whom a mail is to.
    host: String,
    whole: String,
    id: RequestId,
}

impl Link {
    fn new(target: &str) -> Option<Self> {
        let target = target.trim();
        let is_odd = |c: char| c.is_whitespace() || c.is_control();
        if target.len() > LINK_CHARACTERS || target.contains(is_odd) {
            return None;
        }
        let url = url::Url::parse(target).ok()?;
        let whole = url.to_string();
        let id = RequestId(format!("link {whole}"));
        if url.scheme() == "mailto" {
            let host = url.path().to_owned();
            let is_sound = !host.is_empty() && host.len() <= HOST_CHARACTERS;
            return is_sound.then_some(Self { host, whole, id });
        }
        // "https://bank.example@other.example" goes to the other.
        let has_name = !url.username().is_empty() || url.password().is_some();
        if !matches!(url.scheme(), "https" | "http") || has_name {
            return None;
        }
        let host = url.host_str()?.to_owned();
        (host.len() <= HOST_CHARACTERS).then_some(Self { host, whole, id })
    }
}

impl ArtifactView {
    fn versions_menu(
        &self,
        view: WeakEntity<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let (versions, shown) = (self.versions.clone(), self.version());
        move |mut menu, _, _| {
            for version in &versions {
                let when = crate::settings::web::ago(version.at_ms);
                let by = crate::command_text::words_on_a_line(&version.by, NOTE_CHARACTERS);
                let mut words = format!("v{} · {by} · {when}", version.version);
                if !version.note.is_empty() {
                    let note = crate::command_text::words_on_a_line(&version.note, NOTE_CHARACTERS);
                    words = format!("{words} · {note}");
                }
                let (view, number) = (view.clone(), version.version);
                let item = PopupMenuItem::new(words).checked(shown == Some(number));
                menu = menu.item(item.on_click(move |_, _, cx| {
                    _ = view.update(cx, |view, cx| view.pick(number, cx));
                }));
            }
            menu.scrollable(true)
        }
    }

    fn more_menu(
        &self,
        view: WeakEntity<Self>,
        can_save: bool,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let version = self.version();
        let shown = (self.versions.iter()).find(|there| Some(there.version) == version);
        let formats = shown.filter(|_| can_save).map(|v| v.formats.clone());
        let formats = formats.unwrap_or_default();
        move |menu, _, _| {
            let act = |words: String,
                       icon: IconName,
                       act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                let view = view.clone();
                PopupMenuItem::new(words)
                    .icon(icon)
                    .on_click(move |_, window, cx| {
                        _ = view.update(cx, |view, cx| act(view, window, cx));
                    })
            };
            let mut menu = menu
                .item(act(
                    "Rename".into(),
                    IconName::Pencil,
                    |view, window, cx| view.rename(window, cx),
                ))
                .item(act("Make a Copy".into(), IconName::Copy, |view, _, cx| {
                    if let Some(version) = view.version() {
                        let artifact_id = view.id.clone();
                        let request = Request::DuplicateArtifact {
                            artifact_id,
                            version,
                        };
                        ask(&view.store, request, cx);
                    }
                }));
            if !formats.is_empty() {
                menu = menu.separator();
            }
            for format in &formats {
                let (view, format) = (view.clone(), *format);
                let item = PopupMenuItem::new(format!("Save as {}…", format_name(format)))
                    .icon(IconName::Download)
                    .on_click(move |_, _, cx| {
                        _ = view.update(cx, |view, cx| view.save(format, cx));
                    });
                menu = menu.item(item);
            }
            menu.separator()
                .item(act("Delete".into(), IconName::Trash, |view, _, cx| {
                    let artifact_id = view.id.clone();
                    ask(&view.store, Request::DeleteArtifact { artifact_id }, cx);
                }))
        }
    }

    fn head(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let named = |name: &'static str, button: Button| {
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(move || name.into());
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = name;
            button.cursor_pointer().ghost().small()
        };
        let title = match &self.renaming {
            Some((input, _)) => div()
                .flex_1()
                .min_w_0()
                .child(Input::new(input).small())
                .into_any_element(),
            None => div()
                .id("artifact-title")
                .flex_1()
                .min_w_0()
                .truncate()
                .child(self.title())
                .on_click(
                    cx.listener(|this, event: &gpui_kit::ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            this.rename(window, cx);
                        }
                    }),
                )
                .into_any_element(),
        };
        let view = cx.weak_entity();
        let versions = self.version().map(|version| {
            named("versions", Button::new("artifact-versions"))
                .label(format!("v{version}"))
                .dropdown_menu(self.versions_menu(view.clone()))
        });
        // The engine writes it on its own computer.
        let can_save = !self.store.read(cx).is_elsewhere();
        h_flex()
            .h(px(44.))
            .flex_none()
            .px(px(12.))
            .gap(px(4.))
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .child(title)
            .children(versions)
            .child(
                named("comment", Button::new("artifact-comment"))
                    .icon(IconName::MessageSquarePlus)
                    .selected(self.comments.is_on)
                    .tooltip("Comment")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_comments(window, cx))),
            )
            .child(
                named("more", Button::new("artifact-more"))
                    .icon(IconName::Ellipsis)
                    .dropdown_menu_with_anchor(
                        gpui_kit::Anchor::TopRight,
                        self.more_menu(view, can_save),
                    ),
            )
    }

    /// A line over the page: which version it is, when that isn't plain.
    fn line(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let latest = self.artifact.as_ref()?.version;
        let (words, press) = match (&self.updated, self.picked) {
            (Some(_), _) => (format!("Updated to v{latest}"), SHOW_BEFORE),
            (None, Some(picked)) => (format!("v{picked} of {latest}"), MAKE_LATEST),
            (None, None) => return None,
        };
        let button = Button::new(press);
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "version press".into());
        let line = h_flex()
            .flex_none()
            .h(px(36.))
            .px(px(12.))
            .gap_2()
            .items_center()
            .text_sm()
            .text_color(p.muted_foreground)
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w_0().truncate().child(words))
            .child(
                button
                    .cursor_pointer()
                    .label(press)
                    .ghost()
                    .small()
                    .on_click(
                        cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                            // (The second press of two is for the button that was there.)
                            if event.click_count() < 2 {
                                this.press(press, cx);
                            }
                        }),
                    ),
            );
        Some(line)
    }

    /// The page's agent wrote where the link goes, so the person reads it first.
    fn link_card(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Link { host, whole, id } = self.link.as_ref()?;
        let guard = crate::just_came::guard(&self.store, id, cx);
        let (store, id, link) = (self.store.clone(), id.clone(), whole.clone());
        let open = Button::new(SharedString::from(format!("open-{link}")));
        #[cfg(all(test, feature = "test-support"))]
        let open = open.debug_selector(|| "open link".into());
        let shown = crate::command_text::shown(whole);
        let card = v_flex()
            .relative()
            .flex_none()
            .p(px(12.))
            .gap_2()
            .border_t_1()
            .border_color(p.border)
            .child(guard)
            // Whose page it is, on lines of its own: nothing before or after it can push it out of sight.
            .child(div().child(crate::command_text::shown(host)))
            .child(
                div()
                    .id("link-address")
                    .max_h(px(90.))
                    .overflow_y_scroll()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(shown),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("leave-link")
                            .cursor_pointer()
                            .label("Cancel")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.link = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        open.cursor_pointer()
                            .label("Open")
                            .primary()
                            .small()
                            .on_click(cx.listener(move |this, event, _, cx| {
                                if crate::just_came::ignores(&store, &id, event, cx) {
                                    return;
                                }
                                this.link = None;
                                crate::file_links::open_outside(&link, cx);
                                cx.notify();
                            })),
                    ),
            );
        Some(card)
    }

    fn deleted(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let words = match &self.artifact {
            Some(_) => format!("{} was deleted", self.title()),
            None => "It was deleted".into(),
        };
        let back = Button::new("artifact-back");
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "put back".into());
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .px(px(20.))
            .text_color(p.muted_foreground)
            .child(div().text_center().child(words))
            .children(self.undo.as_ref().map(|_| {
                back.cursor_pointer()
                    .label("Undo")
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let artifact_id = this.id.clone();
                        this.change(Request::RestoreArtifact { artifact_id }, cx, |_| {});
                    }))
            }))
    }

    fn heard(&mut self, comments: Vec<ArtifactComment>, cx: &mut Context<Self>) {
        self.comments.all = comments;
        self.ask_for_pins(cx);
    }
}

impl Render for ArtifactView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let place = v_flex().key_context(super::KEY_CONTEXT);
        let place = place.size_full().bg(p.background);
        if self.is_deleted {
            return place.child(self.deleted(&p, cx));
        }
        if let Some(problem) = &self.problem {
            let problem = div().text_sm().text_color(p.danger).child(problem.clone());
            return place.px(px(20.)).py(px(14.)).child(problem);
        }
        self.follow(window, cx);
        if self.artifact.is_none() {
            return place;
        }
        let under = self.next.as_ref().map(|next| {
            // As large as it will be, and out of sight until it has something to show.
            div().absolute().size_full().child(next.page.clone())
        });
        let shown = self.page().cloned();
        // (Nothing gets through to the one under it.)
        let shown = shown.map(|page| div().absolute().size_full().occlude().child(page));
        let stage = div();
        #[cfg(all(test, feature = "test-support"))]
        let stage = stage.debug_selector(|| "artifact page".into());
        place
            .child(self.head(&p, cx))
            .children(self.line(&p, cx))
            .child(
                stage
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .track_focus(&self.focus)
                    .claims_press()
                    .children(under)
                    .children(shown)
                    .children(self.comment_layer(&p, cx)),
            )
            .children(self.link_card(&p, cx))
            .children(self.tray(&p, window, cx))
    }
}

/// What a chat says of one that was made or changed. A press opens it beside the chat.
pub(crate) fn chat_card(
    card: ArtifactCard,
    item: &Item,
    store: &Entity<AppStore>,
    p: &Palette,
) -> AnyElement {
    let kind = card.kind.as_deref().and_then(|kind| {
        let kind = serde_json::Value::from(kind);
        serde_json::from_value::<ArtifactKind>(kind).ok()
    });
    let by = card.is_from_thread.then_some(card.by.as_str());
    let version = (card.version > 1).then(|| format!("v{}", card.version));
    let under = [
        by.map(|by| crate::command_text::words_on_a_line(by, 40)),
        kind.map(|kind| kind_name(kind).to_owned()),
        version,
        (!card.note.is_empty())
            .then(|| crate::command_text::words_on_a_line(&card.note, NOTE_CHARACTERS)),
    ];
    let under = under.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let id = card.artifact.map(|id| uuid::Uuid::from(id).to_string());
    let store = store.clone();
    let line = h_flex().id(SharedString::from(format!("artifact-card-{}", item.id)));
    #[cfg(all(test, feature = "test-support"))]
    let line = line.debug_selector(|| "artifact card".into());
    line.max_w(px(420.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(12.))
        .items_center()
        .rounded(px(10.))
        .bg(p.muted)
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .child(Icon::new(kind.map_or(IconName::Layers, kind_icon)).size(px(20.)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(crate::command_text::words_on_a_line(
                    &card.title,
                    TITLE_CHARACTERS,
                )))
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(under),
                ),
        )
        .on_click(move |_, _, cx| {
            if let Some(id) = &id {
                let artifact_id = ArtifactId(id.clone());
                store.update(cx, |_, cx| {
                    cx.emit(StoreEvent::OpenArtifact { artifact_id })
                });
            }
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_makes_a_plain_file_name() {
        let name = |title| file_name(title, ArtifactFormat::Html, "");
        assert_eq!(name("Pricing page"), "Pricing page.html");
        assert_eq!(name("../../.bashrc"), "bashrc.html");
        assert_eq!(name("a/b\\c:\nd"), "a b c d.html");
        assert_eq!(name(" .. "), "Artifact.html");
        assert_eq!(name("con"), "con_.html");
        assert_eq!(name("nul.tar"), "nul_.tar.html");
        assert_eq!(name("gpj\u{202e}.exe"), "gpj .exe.html");
        assert_eq!(file_name("Site", ArtifactFormat::Folder, ""), "Site");
        let picture = |title, ending| file_name(title, ArtifactFormat::Image, ending);
        assert_eq!(picture("Logo", "webp"), "Logo.webp");
        assert_eq!(picture("run.exe", ""), "run exe");
        assert_eq!(picture("run", "exe"), "run");
    }

    #[test]
    fn only_a_web_address_opens_and_says_whose_it_is() {
        let host = |target: &str| Link::new(target).map(|link| link.host);
        assert_eq!(host(" https://a.example/x ").as_deref(), Some("a.example"));
        // (A letter of another alphabet.)
        let looks_alike = host("https://\u{430}pple.example/").unwrap();
        assert!(looks_alike.starts_with("xn--"), "{looks_alike}");
        for target in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "src/main.rs",
            "https://bank.example@other.example/",
            "https://a.example/a b",
            "https://a.example/\u{7}",
            &format!("https://a.example/{}", "x".repeat(LINK_CHARACTERS)),
            &format!("https://bank.example.{}b.example/", "a.".repeat(130)),
            "mailto:",
        ] {
            assert!(Link::new(target).is_none(), "{target}");
        }
        assert_eq!(
            host("mailto:a@b.example?subject=x").as_deref(),
            Some("a@b.example")
        );
        // What is shown is what opens.
        let link = Link::new("HTTPS://A.example\\@b.example").unwrap();
        assert_eq!(
            (link.host.as_str(), link.whole.as_str()),
            ("a.example", "https://a.example/@b.example")
        );
    }
}
