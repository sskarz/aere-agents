// Changed for Aere Agents: new here.
//! One artifact beside the chat: a page of the daemon's browser, over it what it is called, its versions and what can be done
//! with it, under it the person's comments (`project/comments.rs`). What only a design has is in `project/design.rs`.
//!
//! Its name, what is said of its versions and where its links go are an agent's words: shown as text, and a link opens only once the person
//! has read where it goes.

use super::artifacts::title;
use super::comments::Comments;
use super::design::{Hand, is_typed_in};
use super::naming::{NameField, Named};
use super::{Asking, went_away};
use crate::buttons::{self, Fits as _, Tip as _};
use crate::command_text::words_on_a_line;
use crate::panel::page::{ArtifactShown, PageEvent, PageView};
use crate::pictures::SafeImage;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::settings::web::ago;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use crate::workspace::projects::SHOW_IN;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, ImageFormat,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div, px,
};
use loft_protocol::{
    ArtifactComment, ArtifactFormat, ArtifactId, ArtifactInfo, ArtifactKind, ArtifactVersion,
    ErrorBody, ErrorCode, Request, RequestId, Response,
};
use std::path::Path;
use std::time::Duration;

/// So long it says that there is a new version.
const SAYS_UPDATED: Duration = Duration::from_secs(8);
/// So long the engine can take a deletion back.
const UNDO: Duration = Duration::from_secs(28);
const SHOW_BEFORE: &str = "Show the One Before";
const MAKE_LATEST: &str = "Make It the Latest";
const NOTE_CHARACTERS: usize = 80;
/// Who made a version that the person made, as the engine has it.
const THE_PERSON: &str = "you";

/// A version, as it is on the screen or about to be.
struct Shown {
    what: ArtifactShown,
    page: Entity<PageView>,
    _subs: [Subscription; 2],
}

pub(crate) struct ArtifactView {
    pub(super) store: Entity<AppStore>,
    pub(super) id: ArtifactId,
    pub(super) artifact: Option<ArtifactInfo>,
    pub(super) versions: Vec<ArtifactVersion>,
    asking: Asking,
    was_connected: bool,
    /// What the page of the latest version said went wrong.
    errors: Vec<String>,
    /// As wide as the page is laid out, if not as wide as there is room.
    pub(super) width: Option<u32>,
    problem: Option<SharedString>,
    is_deleted: bool,
    /// It was deleted just now, and the engine can still take that back.
    undo: Option<Task<()>>,
    /// `None`: the latest, whichever that is.
    pub(super) picked: Option<u32>,
    shown: Option<Shown>,
    /// Another version is being made ready. The one before stands until it is there.
    next: Option<Shown>,
    /// Local video playback state for `Kind::Video` artifacts.
    pub(super) video: super::video_artifact::VideoSlot,
    /// There was a new version, and this is the one before it.
    updated: Option<(u32, Task<()>)>,
    /// Where a link goes that the person pressed.
    pub(super) link: Option<Link>,
    pub(super) renaming: Option<(Entity<NameField>, Subscription)>,
    pub(super) comments: Comments,
    /// What the person does on a design's canvas.
    pub(super) hand: Hand,
    /// Has the keys while the person comments, and the page doesn't.
    pub(super) focus: FocusHandle,
    _subs: [Subscription; 3],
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
            cx.on_release(|this, cx| this.release_video(cx)),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            id,
            artifact: None,
            versions: Vec::new(),
            asking: Asking::default(),
            errors: Vec::new(),
            width: None,
            problem: None,
            is_deleted: false,
            undo: None,
            picked: None,
            shown: None,
            next: None,
            video: super::video_artifact::VideoSlot::default(),
            updated: None,
            link: None,
            renaming: None,
            comments: Comments::default(),
            hand: Hand::default(),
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
                page_errors,
                ..
            }) => {
                self.errors = page_errors;
                self.is_deleted = false;
                self.undo = None;
                self.problem = None;
                self.is_newer(&artifact, &versions, cx);
                self.artifact = Some(artifact);
                self.versions = versions;
                self.heard(comments, cx);
                self.ask_frames(cx);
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
                self.release_video(cx);
            }
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    fn is_newer(
        &mut self,
        new: &ArtifactInfo,
        versions: &[ArtifactVersion],
        cx: &mut Context<Self>,
    ) {
        let Some(old) = self.artifact.as_ref().map(|old| old.version) else {
            return;
        };
        // (What the person draws themself isn't news to them.)
        let is_theirs = is_typed_in(new.kind)
            && (versions.iter()).any(|of| of.version == new.version && of.by == THE_PERSON);
        if is_theirs && old < new.version {
            self.updated = None;
        }
        if self.picked.is_none() && old < new.version && !is_theirs {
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
    pub fn rests(&mut self, cx: &mut Context<Self>) {
        self.shown = None;
        self.next = None;
        self.link = None;
        self.release_video(cx);
        self.hand.zoom_pct = 100;
        self.leaves_canvas();
        if self.hand.playing.take().is_some() {
            self.width = None;
        }
    }

    /// Something was changed, and the answer has it as it is now.
    pub(super) fn change(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &Response, &mut Context<Self>) + 'static,
    ) {
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| match answer {
            Ok(answer) => {
                then(this, &answer, cx);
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
        let latest = self.artifact.as_ref().map(|artifact| artifact.version);
        if self.is_video() {
            return self.picked.or(latest);
        }
        self.shown.as_ref()?.what.version.or(latest)
    }

    /// The canvas of a design (or a document) as it is now is on the screen: only there it can be changed.
    pub(super) fn is_live(&self) -> bool {
        (self.shown.as_ref()).is_some_and(|shown| shown.what.version.is_none())
    }

    pub(super) fn is_changing(&self) -> bool {
        self.next.is_some()
    }

    fn pick(&mut self, version: u32, cx: &mut Context<Self>) {
        let is_latest =
            (self.artifact.as_ref()).is_some_and(|artifact| artifact.version == version);
        let picked = (!is_latest).then_some(version);
        self.updated = None;
        cx.notify();
        if std::mem::replace(&mut self.picked, picked) != picked && self.is_typed_in() {
            // (What is played goes on, as that version has it.)
            self.leaves_canvas();
        }
    }

    /// The line over the page has one press, and what it does changes.
    fn press(&mut self, button: &'static str, cx: &mut Context<Self>) {
        match (button, &self.updated, self.picked) {
            (SHOW_BEFORE, Some((before, _)), _) => self.pick(*before, cx),
            (MAKE_LATEST, None, Some(version)) => {
                self.make_latest(version, cx);
            }
            _ => {}
        }
    }

    fn make_latest(&mut self, version: u32, cx: &mut Context<Self>) {
        let was = self.artifact.as_ref().map(|artifact| artifact.version);
        let request = Request::MakeArtifactLatest {
            artifact_id: self.id.clone(),
            version,
        };
        self.change(request, cx, move |this, answer, cx| {
            this.picked.take_if(|picked| *picked == version);
            let Response::Artifact { artifact, .. } = answer else {
                return;
            };
            let now = artifact.version;
            this.says(
                match Some(now) == was {
                    true => format!("v{now} is already the same as v{version}."),
                    false => format!("v{version} is the latest again, as v{now}."),
                },
                cx,
            );
        });
    }

    /// A notice, for a moment.
    pub(super) fn says(&self, message: String, cx: &mut Context<Self>) {
        self.store.update(cx, |_, cx| {
            cx.emit(StoreEvent::Notify {
                message,
                error: false,
            });
        });
    }

    pub(super) fn fails(&self, message: String, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.fail(message, cx));
    }

    /// The one on the screen gets into the clipboard.
    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.version() else {
            return;
        };
        let request = Request::CopyArtifact {
            artifact_id: self.id.clone(),
            version,
            frame: self.frame(),
        };
        let store = self.store.clone();
        let name = self.frame_name().unwrap_or_else(|| self.title());
        request_in(&store, request, cx, move |this, answer, cx| {
            let item = match answer {
                Ok(Response::ArtifactCopy {
                    text: Some(text), ..
                }) => ClipboardItem::new_string(text),
                Ok(Response::ArtifactCopy { png: Some(png), .. }) => {
                    let Some(picture) = SafeImage::new(ImageFormat::Png, png.0) else {
                        return this.fails("That picture can’t be copied.".into(), cx);
                    };
                    ClipboardItem::new_image(picture.image())
                }
                Ok(_) => return,
                Err(err) if err.code == ErrorCode::NotFound => {
                    return this.fails("That version’s file is missing.".into(), cx);
                }
                Err(err) => return this.fails(err.message, cx),
            };
            cx.write_to_clipboard(item);
            this.says(format!("Copied {name}."), cx);
        });
    }

    /// A new one with what is on the screen as its first version, which opens.
    fn duplicate(&mut self, cx: &mut Context<Self>) {
        let (Some(version), Some(artifact)) = (self.version(), &self.artifact) else {
            return;
        };
        let was = artifact.handle.clone();
        let request = Request::DuplicateArtifact {
            artifact_id: self.id.clone(),
            version,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| match answer {
            Ok(Response::Artifact { artifact, .. }) => {
                this.says(format!("Made {}, a copy of {was}.", artifact.handle), cx);
                let artifact_id = artifact.id;
                (this.store).update(cx, |_, cx| {
                    cx.emit(StoreEvent::OpenArtifact { artifact_id })
                });
            }
            Ok(_) => {}
            Err(err) => this.fails(err.message, cx),
        });
    }

    /// What stands there is what should, or is on its way.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(artifact) = &self.artifact else {
            return;
        };
        if artifact.kind == ArtifactKind::Video {
            self.shown = None;
            self.next = None;
            self.follow_video(cx);
            return;
        }
        // The canvas of a design as it is now follows by itself, and so does a document.
        let is_canvas = self.is_typed_in() && self.hand.playing.is_none();
        let version = self.picked.unwrap_or(artifact.version);
        let wanted = ArtifactShown {
            version: (!is_canvas || self.picked.is_some()).then_some(version),
            play: self.hand.playing.clone(),
        };
        // (Its links lead from frame to frame, on the same page.)
        let is_it = |there: &Shown| {
            let what = &there.what;
            what.version == wanted.version && what.play.is_some() == wanted.play.is_some()
        };
        if self.shown.as_ref().is_some_and(is_it) {
            self.next = None;
            return;
        }
        if !(self.next.as_ref()).is_some_and(|next| next.what == wanted) {
            let (store, id) = (self.store.clone(), self.id.clone());
            let is_wide = is_canvas && self.is_design();
            let width = self.width.filter(|_| !is_wide);
            let what = wanted.clone();
            let page = cx.new(|cx| {
                let mut page = PageView::for_artifact(store, id, wanted, window, cx);
                page.set_width(width, cx);
                page
            });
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
                    PageEvent::Canvas(said) if this.page() == Some(&page) => {
                        this.hears(said.clone(), cx);
                    }
                    PageEvent::Escape if this.page() == Some(&page) => {
                        this.stops_playing(cx);
                    }
                    _ => {}
                }),
                // It may also say why it can't be shown, or report a new zoom factor.
                cx.observe(&page, |this, page, cx| {
                    let is_next = this.next.as_ref().is_some_and(|next| next.page == page);
                    if is_next && page.read(cx).is_settled() {
                        cx.notify();
                    } else if this.page() == Some(&page) {
                        let pct = super::design::zoom_percent(page.read(cx).zoom());
                        if pct != this.hand.zoom_pct {
                            this.hand.zoom_pct = pct;
                            cx.notify();
                        }
                    }
                }),
            ];
            self.next = Some(Shown {
                what,
                page,
                _subs: subs,
            });
        }
        let is_there = |next: &Shown| next.page.read(cx).is_settled();
        if self.shown.is_none() || self.next.as_ref().is_some_and(is_there) {
            self.shown = self.next.take();
            self.hand.zoom_pct = self.shown.as_ref().map_or(100, |shown| {
                super::design::zoom_percent(shown.page.read(cx).zoom())
            });
            self.link = None;
            self.leaves_canvas();
            self.turned(cx);
            self.finds_out(cx);
        }
    }

    fn drawn(&mut self, page: &Entity<PageView>, cx: &mut Context<Self>) {
        if self.page() == Some(page) {
            self.look_for_pins_soon(cx);
        }
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| NameField::new(self.title(), 14., window, cx));
        let sub = cx.subscribe(&field, |this, _, Named(name), cx| {
            if this.renaming.take().is_none() {
                return;
            }
            if let Some(title) = name.clone() {
                let artifact_id = this.id.clone();
                let request = Request::RenameArtifact { artifact_id, title };
                this.change(request, cx, |_, _, _| {});
            }
            cx.notify();
        });
        self.renaming = Some((field, sub));
        cx.notify();
    }

    /// It is left with a name half typed: that is as good as Return.
    pub fn keeps_name(&mut self, cx: &mut Context<Self>) {
        if let Some((field, _)) = &self.renaming {
            field.clone().update(cx, |field, cx| field.end(true, cx));
        }
    }

    /// What a file of the version on the screen is called.
    fn file_name(&self, format: ArtifactFormat) -> String {
        let version = self.version();
        let version = self.versions.iter().find(|v| Some(v.version) == version);
        let original = match format {
            ArtifactFormat::Video => version.map_or("", |v| v.video.as_str()),
            _ => version.map_or("", |v| v.picture.as_str()),
        };
        let mut title = self.title();
        if format == ArtifactFormat::Png
            && let Some(frame) = self.frame_name()
        {
            title = format!("{title} {frame}");
        }
        file_name(&title, format, original)
    }

    /// The person says where to, and the engine writes it there.
    fn save(&self, format: ArtifactFormat, cx: &mut Context<Self>) {
        let Some(version) = self.version() else {
            return;
        };
        let (name, frame) = (self.file_name(format), self.frame());
        let home = std::env::home_dir();
        let downloads = home.as_ref().map(|home| home.join("Downloads"));
        let dir = (downloads.filter(|dir| dir.is_dir()))
            .or(home)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        let (store, artifact_id) = (self.store.clone(), self.id.clone());
        // (It is saved also when this view is gone by the time the person has said where.)
        store.update(cx, |_, cx| {
            cx.spawn(async move |store, cx| {
                if let Ok(Ok(Some(to))) = picked.await {
                    _ = store.update(cx, |store, cx| {
                        write_file(store, artifact_id, (version, frame), format, &to, cx);
                    });
                }
            })
            .detach();
        });
    }

    /// The engine keeps it in its own store, so what the person finds there is a copy that it makes.
    fn show_in_folder(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.version() else {
            return;
        };
        let request = Request::PlaceArtifact {
            artifact_id: self.id.clone(),
            version,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| match answer {
            Ok(Response::Text { text }) => cx.reveal_path(Path::new(&text)),
            Ok(_) => {}
            Err(err) => this.fails(err.message, cx),
        });
    }
}

/// The engine writes it there, and a notice says so.
fn write_file(
    store: &mut AppStore,
    artifact_id: ArtifactId,
    (version, frame): (u32, Option<String>),
    format: ArtifactFormat,
    to: &Path,
    cx: &mut Context<AppStore>,
) {
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let message = format!("Saved {}.", crate::command_text::shown(&name));
    let request = Request::SaveArtifact {
        artifact_id,
        version,
        format,
        to: to.to_string_lossy().into_owned(),
        frame,
    };
    store.request_result(request, cx, |store, answer, cx| match answer {
        Ok(_) => cx.emit(StoreEvent::Notify {
            message,
            error: false,
        }),
        Err(err) => store.fail(err.message, cx),
    });
}

/// "v3 · t1 · Shorter heading · 12m"
fn version_words(version: &ArtifactVersion) -> String {
    let mut words = vec![
        format!("v{}", version.version),
        words_on_a_line(&version.by, NOTE_CHARACTERS),
        words_on_a_line(&version.note, NOTE_CHARACTERS),
        ago(version.at_ms),
    ];
    words.retain(|word| !word.is_empty());
    words.join(" · ")
}

fn format_name(format: ArtifactFormat, kind: Option<ArtifactKind>) -> &'static str {
    match format {
        ArtifactFormat::Html => "HTML",
        ArtifactFormat::Folder => "HTML Folder",
        ArtifactFormat::Markdown => "Markdown",
        ArtifactFormat::Mermaid => "Mermaid",
        ArtifactFormat::Svg => "SVG",
        ArtifactFormat::Image => "Original Image",
        ArtifactFormat::Video => "Video",
        ArtifactFormat::Pdf => "PDF",
        ArtifactFormat::Png => "PNG",
        ArtifactFormat::Frames if kind == Some(ArtifactKind::Slides) => "PNG, All Slides",
        ArtifactFormat::Frames => "PNG, All Frames",
        ArtifactFormat::PowerPoint => "PowerPoint",
        ArtifactFormat::Zip => "ZIP",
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
        ArtifactFormat::Zip => ".zip",
        ArtifactFormat::PowerPoint => ".pptx",
        ArtifactFormat::Image => [".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp"]
            .into_iter()
            .find(|ending| ending[1..] == *picture)
            .unwrap_or(""),
        ArtifactFormat::Video => [".mp4", ".mov", ".webm"]
            .into_iter()
            .find(|ending| ending[1..] == *picture)
            .unwrap_or(".mp4"),
        ArtifactFormat::Folder | ArtifactFormat::Frames => "",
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

/// The widths a page can be laid out at.
pub(super) const WIDTHS: [(&str, u32); 3] = [("Desktop", 1_280), ("Tablet", 820), ("Phone", 390)];
/// Where a page is that wide by itself, none is picked.
const WIDEST: f32 = 1_280.;
/// So wide, a button says in words what it does.
const HAS_WORDS: f32 = 560.;
/// So many of a page's errors are in the menu.
const ERRORS: usize = 20;

fn copy_words(kind: ArtifactKind, formats: &[ArtifactFormat]) -> &'static str {
    match kind {
        ArtifactKind::Page => "Copy HTML",
        ArtifactKind::Design | ArtifactKind::Slides => "Copy Picture",
        ArtifactKind::Doc => "Copy Markdown",
        ArtifactKind::Diagram if formats.contains(&ArtifactFormat::Svg) => "Copy SVG",
        ArtifactKind::Diagram => "Copy Mermaid",
        ArtifactKind::Image => "Copy Image",
        ArtifactKind::Video => "Copy Video",
    }
}

/// Does something to the view it belongs to.
pub(super) fn acts(
    view: &WeakEntity<ArtifactView>,
    words: impl Into<SharedString>,
    act: impl Fn(&mut ArtifactView, &mut Window, &mut Context<ArtifactView>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(words).on_click(move |_, window, cx| {
        _ = view.update(cx, |view, cx| act(view, window, cx));
    })
}

impl ArtifactView {
    pub(super) fn versions_menu(
        &self,
        view: WeakEntity<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let (versions, shown) = (self.versions.clone(), self.version());
        let latest = self.artifact.as_ref().map(|artifact| artifact.version);
        move |mut menu, _, _| {
            for version in &versions {
                let number = version.version;
                let words = version_words(version);
                let item = acts(&view, words, move |view, _, cx| view.pick(number, cx));
                menu = menu.item(item.checked(shown == Some(number)));
            }
            let Some(shown) = shown.filter(|_| versions.len() > 1) else {
                return menu.scrollable(true);
            };
            let make = match latest == Some(shown) {
                true => PopupMenuItem::new("This Is the Latest").disabled(true),
                false => acts(
                    &view,
                    format!("Make v{shown} the Latest"),
                    move |view, _, cx| view.make_latest(shown, cx),
                ),
            };
            menu.separator().item(make).scrollable(true)
        }
    }

    fn width_menu(
        &self,
        view: WeakEntity<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let now = self.width;
        move |menu, _, _| {
            let item = |words: String, width: Option<u32>| {
                acts(&view, words, move |view, _, cx| view.set_width(width, cx))
                    .checked(now == width)
            };
            let mut menu = menu.item(item("Fit".into(), None));
            for (name, width) in WIDTHS {
                menu = menu.item(item(format!("{name} · {width}"), Some(width)));
            }
            menu
        }
    }

    /// The formats of the version on the screen.
    fn formats(&self) -> Vec<ArtifactFormat> {
        let version = self.version();
        let shown = (self.versions.iter()).find(|there| Some(there.version) == version);
        shown.map(|shown| shown.formats.clone()).unwrap_or_default()
    }

    pub(super) fn share_menu(
        &self,
        view: WeakEntity<Self>,
        // The engine writes it on its own computer.
        can_save: bool,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let (formats, kind) = (self.formats(), self.kind());
        move |mut menu, _, _| {
            let mut has_copy = false;
            if let Some(kind) = kind
                && kind != ArtifactKind::Video
            {
                let copy = acts(&view, copy_words(kind, &formats), |view, _, cx| {
                    view.copy(cx);
                });
                menu = menu.item(copy.icon(IconName::Copy));
                has_copy = true;
            }
            if !can_save || formats.is_empty() {
                return menu;
            }
            if has_copy {
                menu = menu.separator();
            }
            for format in formats.iter().copied() {
                let words = format!("Save as {}…", format_name(format, kind));
                let save = acts(&view, words, move |view, _, cx| view.save(format, cx));
                menu = menu.item(save.icon(IconName::Download));
            }
            let show = acts(&view, SHOW_IN, |view, _, cx| view.show_in_folder(cx));
            menu.separator().item(show.icon(IconName::Folder))
        }
    }

    pub(super) fn more_menu(
        &self,
        view: WeakEntity<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let errors = self.shown_errors();
        move |menu, window, cx| {
            let duplicate = acts(&view, "Duplicate", |view, _, cx| view.duplicate(cx));
            let rename = acts(&view, "Rename…", |view, window, cx| {
                view.rename(window, cx)
            });
            let delete = acts(&view, "Delete Artifact", |view, _, cx| {
                let (store, id, title) = (view.store.clone(), view.id.clone(), view.title());
                cx.defer(move |cx| super::made::delete(&store, id, title, cx));
            });
            let mut menu = menu.item(duplicate.icon(IconName::Copy));
            if !errors.is_empty() {
                let words = format!("Page Errors ({})", errors.len());
                let errors = errors.clone();
                menu = menu.submenu(words, window, cx, move |mut list, _, _| {
                    for error in errors.iter().take(ERRORS) {
                        let line = crate::command_text::words_on_a_line(error, 120);
                        list = list.item(PopupMenuItem::new(line).disabled(true));
                    }
                    let all: Vec<_> = (errors.iter())
                        .map(|error| crate::command_text::shown(error))
                        .collect();
                    let all = all.join("\n");
                    let copy = PopupMenuItem::new("Copy Errors").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(all.clone()));
                    });
                    list.separator().item(copy)
                });
            }
            menu.separator()
                .item(rename.icon(IconName::Pencil))
                .separator()
                .item(delete.icon(IconName::Trash))
        }
    }

    /// What the page said went wrong. Of an older version nobody kept it.
    fn shown_errors(&self) -> Vec<String> {
        match self.picked {
            None => self.errors.clone(),
            Some(_) => Vec::new(),
        }
    }

    /// "by t1 · 12m"
    fn caption(&self) -> Option<String> {
        let artifact = self.artifact.as_ref()?;
        let version = self.version().unwrap_or(artifact.version);
        let version = self.versions.iter().find(|of| of.version == version)?;
        let by = words_on_a_line(&version.by, 40);
        Some(format!("by {by} · {}", ago(version.at_ms)))
    }

    fn head(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.is_design()
            && self.is_live()
            && self.hand.playing.is_none()
            && self.hand.presenting.is_none()
            && self.picked.is_none()
        {
            return self.design_top_bar(p, cx);
        }
        let named = |name: &'static str, button: Button| {
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(move || name.into());
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = name;
            button.small()
        };
        let title = match &self.renaming {
            Some((field, _)) => div()
                .flex_1()
                .min_w_0()
                .child(field.clone())
                .into_any_element(),
            None => {
                let title = div()
                    .id("artifact-title")
                    .truncate()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .heads(self.title(), 1)
                    .child(self.title())
                    .on_click(
                        cx.listener(|this, event: &gpui_kit::ClickEvent, window, cx| {
                            if event.click_count() == 2 {
                                this.rename(window, cx);
                            }
                        }),
                    );
                let caption = self.caption().map(|words| {
                    crate::reader::line("artifact-caption", words)
                        .truncate()
                        .text_size(px(11.5))
                        .line_height(px(14.))
                        .text_color(p.muted_foreground)
                });
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(title)
                    .children(caption)
                    .into_any_element()
            }
        };
        let view = cx.weak_entity();
        let versions = self.version().map(|version| {
            named("versions", buttons::pop_up("artifact-versions").low())
                .label(format!("v{version}"))
                .dropdown_menu(self.versions_menu(view.clone()))
        });
        let room = self.room(cx);
        let widths = self.has_widths(cx).then(|| {
            let name = WIDTHS.iter().find(|(_, width)| Some(*width) == self.width);
            named("page width", buttons::pop_up("artifact-width").low())
                .accessibility_label("Page width")
                .label(name.map_or("Fit", |(name, _)| name))
                .dropdown_menu(self.width_menu(view.clone()))
        });
        let can_save = !self.store.read(cx).is_elsewhere();
        let has_words = room.is_some_and(|room| room >= HAS_WORDS);
        let is_design = self.is_design();
        let play = is_design.then(|| self.play_button(cx));
        let has_tool = self.comments.is_on;
        let comment = match has_words {
            true => buttons::bare("artifact-comment").low().label("Comment"),
            false => buttons::glyph("artifact-comment").tip("Comment"),
        };
        let share = buttons::glyph("artifact-share")
            .accessibility_label("Share")
            .icon(IconName::Share);
        let whole = (!self.store.read(cx).artifacts_open).then(|| {
            named("full page", buttons::glyph("artifact-full-page"))
                .icon(IconName::ArrowUpRight)
                .tip(super::made::FULL_PAGE)
                .on_click(cx.listener(|this, _, _, cx| {
                    let artifact_id = Some(this.id.clone());
                    let store = this.store.clone();
                    cx.defer(move |cx| {
                        store.update(cx, |_, cx| {
                            cx.emit(StoreEvent::OpenArtifactPage { artifact_id });
                        });
                    });
                }))
        });
        // Designs, slides, and docs use the floating bottom palette (`a21` Option C).
        let show_top_comment = !is_design && self.kind() != Some(ArtifactKind::Doc);
        h_flex()
            .h(px(48.))
            .flex_none()
            .px(px(12.))
            .gap(px(4.))
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .child(title)
            .children(versions)
            .children(widths)
            .children(show_top_comment.then(|| {
                named("comment", comment)
                    .icon(IconName::MessageSquarePlus)
                    .selected(has_tool)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_comments(window, cx)))
            }))
            .children(play.map(|play| play.small()))
            .child(named("share", share).dropdown_menu_with_anchor(
                gpui_kit::Anchor::TopRight,
                self.share_menu(view.clone(), can_save),
            ))
            .children(whole)
            .child(
                named("more", buttons::glyph("artifact-more"))
                    .accessibility_label("More")
                    .icon(IconName::Ellipsis)
                    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, self.more_menu(view)),
            )
            .into_any_element()
    }

    /// How wide the page is drawn, once it was.
    fn room(&self, cx: &App) -> Option<f32> {
        self.page()?.read(cx).drawn_width()
    }

    /// Only a page has them, and only where it isn't as wide by itself. And a design's frame while it is played.
    fn has_widths(&self, cx: &App) -> bool {
        if self.hand.playing.is_some() {
            return true;
        }
        self.kind() == Some(ArtifactKind::Page) && self.room(cx).is_some_and(|room| room < WIDEST)
    }

    pub(super) fn set_width(&mut self, width: Option<u32>, cx: &mut Context<Self>) {
        self.width = width;
        let is_design = self.is_design();
        let all = [&self.shown, &self.next].into_iter().flatten();
        // (A canvas has all the room there is.)
        for shown in all.filter(|shown| !is_design || shown.what.play.is_some()) {
            shown.page.update(cx, |page, cx| page.set_width(width, cx));
        }
        cx.notify();
    }

    /// "Updated to v4 by t1 · “Tighter hero”"
    fn updated_words(&self, latest: u32) -> String {
        let mut words = format!("Updated to v{latest}");
        if let Some(version) = self.versions.iter().find(|of| of.version == latest) {
            words += &format!(" by {}", words_on_a_line(&version.by, 40));
            let note = words_on_a_line(&version.note, NOTE_CHARACTERS);
            if !note.is_empty() {
                words += &format!(" · “{note}”");
            }
        }
        words
    }

    /// A line over the page: which version it is, when that isn't plain.
    fn line(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let latest = self.artifact.as_ref()?.version;
        let (words, press) = match (&self.updated, self.picked) {
            (Some(_), _) => (self.updated_words(latest), SHOW_BEFORE),
            (None, Some(picked)) => (format!("v{picked} of {latest}"), MAKE_LATEST),
            (None, None) => return None,
        };
        let button = buttons::soft(press).on_row();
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
            .child(button.label(press).on_click(cx.listener(
                move |this, event: &gpui_kit::ClickEvent, _, cx| {
                    // (The second press of two is for the button that was there.)
                    if event.click_count() < 2 {
                        this.press(press, cx);
                    }
                },
            )));
        Some(line)
    }

    /// The page's agent wrote where the link goes, so the person reads it first.
    fn link_card(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Link { host, whole, id } = self.link.as_ref()?;
        let guard = crate::just_came::guard(&self.store, id, cx);
        let (store, id, link) = (self.store.clone(), id.clone(), whole.clone());
        let open = buttons::main(SharedString::from(format!("open-{link}"))).on_row();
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
            .child(crate::reader::line(
                "link-host",
                crate::command_text::shown(host),
            ))
            .child(
                div()
                    .id("link-address")
                    .reads(shown.clone())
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
                    .child(crate::reader::press::answers(
                        buttons::soft("leave-link")
                            .on_row()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.link = None;
                                cx.notify();
                            })),
                    ))
                    .child(crate::reader::press::answers(open.label("Open").on_click(
                        cx.listener(move |this, event, _, cx| {
                            if crate::just_came::ignores(&store, &id, event, cx) {
                                return;
                            }
                            this.link = None;
                            crate::file_links::open_outside(&link, cx);
                            cx.notify();
                        }),
                    ))),
            );
        Some(card)
    }

    fn deleted(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let words = match &self.artifact {
            Some(_) => format!("{} was deleted", self.title()),
            None => "It was deleted".into(),
        };
        let back = buttons::soft("artifact-back").on_row();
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
                back.label("Undo").on_click(cx.listener(|this, _, _, cx| {
                    let artifact_id = this.id.clone();
                    this.change(Request::RestoreArtifact { artifact_id }, cx, |_, _, _| {});
                }))
            }))
    }

    fn heard(&mut self, comments: Vec<ArtifactComment>, cx: &mut Context<Self>) {
        self.comments.all = comments;
        // (A design's stand on its canvas.)
        if !self.is_design() {
            self.ask_for_pins(cx);
        }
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
        self.hand.window = Some(window.window_handle());
        let is_playing = self.hand.playing.is_some();
        if self.width.is_some() && !is_playing && self.room(cx).is_some_and(|room| room >= WIDEST) {
            self.set_width(None, cx);
        }
        if self.artifact.is_none() {
            return place;
        }
        let is_video = self.is_video();
        let video_body = is_video.then(|| self.video_stage(&p, window, cx));
        let under = (!is_video).then(|| {
            self.next.as_ref().map(|next| {
                // As large as it will be, and out of sight until it has something to show.
                div().absolute().size_full().child(next.page.clone())
            })
        });
        let shown = (!is_video).then(|| {
            self.page()
                .cloned()
                // (Nothing gets through to the one under it.)
                .map(|page| div().absolute().size_full().occlude().child(page))
        });
        let stage = div();
        #[cfg(all(test, feature = "test-support"))]
        let stage = stage.debug_selector(|| "artifact page".into());
        place
            .child(self.head(&p, cx))
            .children(self.page_tabs(&p, cx))
            .children(self.line(&p, cx))
            .child(
                stage
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .track_focus(&self.focus)
                    .claims_press()
                    .children(video_body)
                    .children(under.flatten())
                    .children(shown.flatten())
                    .children(
                        (!self.is_design() && !is_video)
                            .then(|| self.comment_layer(&p, cx))
                            .flatten(),
                    )
                    .children(self.floating_mode_palette(&p, cx)),
            )
            .children(self.link_card(&p, cx))
            .children(self.hand.presenting.as_ref().map(super::present::over))
            .children(
                (!self.is_design())
                    .then(|| self.tray(&p, window, cx))
                    .flatten(),
            )
    }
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
        let video = |title, ending| file_name(title, ArtifactFormat::Video, ending);
        assert_eq!(video("Demo", "mp4"), "Demo.mp4");
        assert_eq!(video("Demo", "mov"), "Demo.mov");
        assert_eq!(video("Demo", "webm"), "Demo.webm");
        assert_eq!(video("Demo", ""), "Demo.mp4");
        assert_eq!(video("Demo", "exe"), "Demo.mp4");
        assert_eq!(
            format_name(ArtifactFormat::Video, Some(ArtifactKind::Video)),
            "Video"
        );
        assert_eq!(
            super::super::artifacts::kind_name(ArtifactKind::Video),
            "Video"
        );
        assert_eq!(
            super::super::artifacts::kind_icon(ArtifactKind::Video),
            IconName::Film
        );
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
