// Changed for Aere Agents: new here.
//! Pictures, videos and sounds in an answer. One picture stands alone, several stand in rows of one height. What isn't shown (it waits for
//! a press, it is gone, there is no connection) is a small line with its name. Each is looked for once it is about to be seen; the engine
//! says what may be shown (`Request::FindMedia`), and nothing here reads a file or asks the web by itself.

#[cfg(test)]
mod tests;
mod text;

pub(crate) use text::{Growing, fence_of, is_too_much, set_apart, to_copy};

use crate::image_preview::Pic;
use crate::reader::Says as _;
use crate::store::{AppStore, ThreadState, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::text::markdown_ast::Node;
use gpui_kit::component::text::{MarkdownNode, TextView};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Context, Entity, InteractiveElement as _,
    IntoElement as _, ObjectFit, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window, div, img, px,
};
use loft_protocol::{ItemBody, ItemId, MediaFound, MediaKind, Request, Response, ThreadId};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use web_time::Instant;

const GAP: f32 = 8.;
const RADIUS: f32 = 12.;
const LINE_HEIGHT: f32 = 44.;
/// The most of a picture that stands alone.
const ALONE: (f32, f32) = (520., 400.);
const SMALLEST: f32 = 28.;
/// Before its own size is known.
const PICTURE: (f32, f32) = (240., 180.);
const VIDEO: (f32, f32) = (480., 270.);
const COMES_IN: Duration = Duration::from_millis(250);
const NODE: &str = "aere-media";

/// One that an answer names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Named {
    /// As written: a web address, a `data:` one, or a file's path.
    pub target: SharedString,
    /// The agent's words for it.
    pub words: String,
    /// The address it links to (`[![words](picture)](address)`).
    pub link: Option<String>,
    /// What it is known by here: its address, or a short name for one that is a whole picture.
    pub key: SharedString,
}

fn is_data(target: &str) -> bool {
    let scheme = target.get(..5);
    scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

fn web_address(target: &str) -> Option<url::Url> {
    // (One that is a whole picture isn't read each time.)
    if is_data(target) {
        return None;
    }
    let url = url::Url::parse(target).ok()?;
    let is_web = matches!(url.scheme(), "https" | "http") && url.has_host();
    is_web.then_some(url)
}

impl Named {
    fn new(target: String, words: String, link: Option<String>) -> Self {
        let target = SharedString::from(target);
        let key = match is_data(&target) {
            true => {
                use std::hash::{Hash as _, Hasher as _};
                let mut hash = std::hash::DefaultHasher::new();
                target.hash(&mut hash);
                format!("data:{:x}-{}", hash.finish(), target.len()).into()
            }
            false => target.clone(),
        };
        Self {
            target,
            words,
            link,
            key,
        }
    }

    /// As far as its address tells. (A web address without an ending is most likely a picture.)
    fn kind(&self) -> MediaKind {
        if is_data(&self.target) {
            let about = self.target[5..].split([';', ',']).next();
            let about = about.unwrap_or_default().to_ascii_lowercase();
            return match about.split('/').next() {
                Some("video") => MediaKind::Video,
                Some("audio") => MediaKind::Audio,
                _ => MediaKind::Picture,
            };
        }
        let address = web_address(&self.target);
        let path = address.as_ref().map_or(&*self.target, |url| url.path());
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        let ending = name.rsplit_once('.').map(|(_, ending)| ending);
        match ending.unwrap_or_default().to_ascii_lowercase().as_str() {
            "mp4" | "m4v" | "mov" | "qt" | "webm" => MediaKind::Video,
            "mp3" | "m4a" | "aac" | "m4b" | "wav" | "wave" | "aif" | "aiff" | "aifc" | "flac"
            | "ogg" | "oga" | "opus" => MediaKind::Audio,
            _ => MediaKind::Picture,
        }
    }

    /// What the person reads for one that isn't shown.
    fn name(&self) -> String {
        if !self.words.is_empty() {
            return self.words.clone();
        }
        if is_data(&self.target) {
            return String::new();
        }
        let address = web_address(&self.target);
        let path = address.as_ref().map_or(&*self.target, |url| url.path());
        let name = path.trim_end_matches('/').rsplit(['/', '\\']).next();
        let name = name.unwrap_or_default();
        crate::file_links::percent_decode_path(name).unwrap_or_else(|| name.to_owned())
    }

    fn markdown(&self) -> String {
        if is_data(&self.target) {
            return self.words.clone();
        }
        let address = |to: &str| match to.contains([' ', '(', ')']) {
            true => format!("<{to}>"),
            false => to.to_owned(),
        };
        let picture = format!("![{}]({})", self.words, address(&self.target));
        match &self.link {
            Some(link) => format!("[{picture}]({})", address(link)),
            None => picture,
        }
    }
}

/// What is known of each one a chat names, by its key.
#[derive(Default)]
pub(crate) struct Shelf {
    looks: HashMap<SharedString, Look>,
    /// The addresses the person typed in this chat's message box.
    typed: HashSet<String>,
    /// Those that came into it another way: an agent can have written them.
    offered: HashSet<String>,
    /// The answers that are being written.
    pub growing: HashMap<ItemId, Growing>,
}

/// The addresses in what a person writes.
fn addresses(words: &str) -> impl Iterator<Item = String> {
    let around = |c: char| "()<>[]{}\"'`,.;:!?*\u{201c}\u{201d}".contains(c);
    let words = words.split_whitespace();
    words.filter_map(move |word| Some(web_address(word.trim_matches(around))?.into()))
}

/// `words` came into the message box of `thread` by a press instead of by typing: a quote, a proposed message, one that came back.
pub(crate) fn offered(
    store: &gpui_kit::Entity<AppStore>,
    thread: &ThreadId,
    words: &str,
    cx: &mut App,
) {
    if !words.contains("://") {
        return;
    }
    if let Some(thread) = store.read(cx).threads.get(thread).cloned() {
        thread.update(cx, |thread, _| {
            thread.media.offered.extend(addresses(words))
        });
    }
}

/// The person sends `words`, which they wrote in the message box of `thread` themselves: a picture at an address in them may load.
pub(crate) fn typed(store: &AppStore, thread: &ThreadId, words: &str, cx: &mut App) {
    if !words.contains("://") {
        return;
    }
    let Some(thread) = store.threads.get(thread).cloned() else {
        return;
    };
    thread.update(cx, |thread, cx| {
        // (An agent may have proposed the message.)
        let proposed = thread
            .model
            .as_ref()
            .and_then(|m| m.thread.suggestion.clone());
        let proposed: HashSet<_> = addresses(&proposed.unwrap_or_default()).collect();
        let offered = &thread.media.offered;
        let own = addresses(words).filter(|a| !proposed.contains(a) && !offered.contains(a));
        // (Or copied from what an agent wrote, here or in another chat.)
        let items = thread.model.as_ref().map_or(&[][..], |m| &m.items);
        let is_said = |address: &String| {
            items.iter().any(|item| match &item.body {
                ItemBody::AssistantMessage { text }
                | ItemBody::UserMessage {
                    text,
                    from: Some(_),
                    ..
                }
                | ItemBody::Card { words: text, .. } => text.contains(address.as_str()),
                _ => false,
            })
        };
        let own: Vec<_> = own.filter(|address| !is_said(address)).collect();
        thread.media.typed.extend(own);
        thread.media.may_have_changed();
        cx.notify();
    });
}

#[derive(Default, Clone)]
struct Look {
    found: Option<MediaFound>,
    is_looking: bool,
    /// Something happened that can have changed the answer; it stays as it is until there is another.
    is_stale: bool,
    /// The person pressed it: a line until it is found.
    was_line: bool,
    came: Option<Instant>,
}

impl Look {
    fn is_wanted(&self) -> bool {
        !self.is_looking && (self.found.is_none() || self.is_stale)
    }
}

impl Shelf {
    /// A step ended: what waits or wasn't there may be now, and a file can have been written again.
    pub(crate) fn may_have_changed(&mut self) {
        self.may_have_changed_beside("");
        for (key, look) in &mut self.looks {
            let is_file = || !is_data(key) && web_address(key).is_none();
            let is_there = matches!(
                look.found,
                Some(MediaFound::File { .. } | MediaFound::Other { .. })
            );
            look.is_stale |= is_there && is_file();
        }
    }

    /// The person allowed `allowed`, which can allow others too.
    fn may_have_changed_beside(&mut self, allowed: &str) {
        let others = self.looks.iter_mut().filter(|(one, _)| *one != allowed);
        for (key, look) in others {
            look.is_stale |= match look.found {
                Some(MediaFound::Asks) => true,
                Some(MediaFound::Missing) => !is_data(key) && web_address(key).is_none(),
                None => look.is_looking,
                _ => false,
            };
        }
    }
}

/// Looks for `named`, which the person pressed or which is about to be seen.
fn look(
    thread: &mut ThreadState,
    store: &Entity<AppStore>,
    named: Named,
    pressed: bool,
    cx: &mut Context<ThreadState>,
) {
    let Named { target, key, .. } = named;
    let typed = web_address(&target).is_some_and(|url| thread.media.typed.contains(url.as_str()));
    let look = thread.media.looks.entry(key.clone()).or_default();
    if look.is_looking || !(pressed || look.is_wanted()) {
        return;
    }
    look.is_looking = true;
    look.is_stale = false;
    if pressed {
        look.was_line = true;
        look.found = None;
        cx.notify();
    }
    let find = Request::FindMedia {
        thread_id: thread.id.clone(),
        target: target.to_string(),
        pressed,
        typed,
    };
    request_in(store, find, cx, move |thread, answer, cx| {
        let found = match answer {
            Ok(Response::Media { found }) => found,
            _ => MediaFound::Offline,
        };
        let Some(look) = thread.media.looks.get_mut(&key) else {
            return;
        };
        look.is_looking = false;
        let is_new = look.found.as_ref() != Some(&found);
        if is_new {
            if let MediaFound::File { path, version, .. } = &found {
                crate::pictures::is_version(Path::new(path), *version);
                // (One that was shown and is written again just changes.)
                let is_first = !matches!(look.found, Some(MediaFound::File { .. }));
                look.came = is_first.then(|| cx.background_executor().now());
            }
            look.found = Some(found);
        }
        let is_drawn_again = is_new || pressed || look.is_stale;
        if pressed {
            thread.media.may_have_changed_beside(&key);
        }
        if is_drawn_again {
            thread.media_changed_size(&target, cx);
            cx.notify();
        }
    });
}

/// The answer's pictures, where [`set_apart`] left their mark.
pub(crate) fn in_answers(view: TextView, chat: Option<ThreadId>) -> TextView {
    view.markdown_block_parser(|node, _| {
        let Node::Html(comment) = node else {
            return None;
        };
        let (before, all) = text::read(&comment.value)?;
        let join = |of: fn(&Named) -> String| {
            let all: Vec<_> = all.iter().map(of).collect();
            all.join(" ")
        };
        let (words, markdown) = (join(Named::name), join(Named::markdown));
        let node = MarkdownNode::new(NODE, (before, all));
        Some(node.text(words).markdown(markdown))
    })
    .markdown_block_renderer(NODE, move |node, window, cx| {
        match node.data::<(usize, Vec<Named>)>() {
            Some((before, all)) => tiles(all, *before, chat.as_ref(), window, cx),
            None => div().into_any_element(),
        }
    })
}

fn tiles(
    all: &[Named],
    before: usize,
    chat: Option<&ThreadId>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let store = crate::windows::store_of(window, cx);
    let thread = store.as_ref().zip(chat).and_then(|(store, chat)| {
        let thread = store.read(cx).threads.get(chat)?;
        Some(thread.clone())
    });
    let is_elsewhere = store.as_ref().is_some_and(|s| s.read(cx).is_elsewhere());
    let looks: Vec<Look> = all
        .iter()
        .map(|one| match &thread {
            Some(thread) => {
                let looks = &thread.read(cx).media.looks;
                looks.get(&one.key).cloned().unwrap_or_default()
            }
            // Nobody to ask, as in another machine's chat, which isn't among the store's.
            None => Look {
                found: Some(match web_address(&one.target) {
                    Some(url) => MediaFound::Link {
                        address: url.into(),
                    },
                    None => MediaFound::Missing,
                }),
                ..Look::default()
            },
        })
        .collect();
    if let Some((store, thread)) = store.as_ref().zip(thread.as_ref()) {
        let wanted: Vec<_> = all
            .iter()
            .zip(&looks)
            .filter(|(_, look)| look.is_wanted())
            .map(|(one, _)| one.clone())
            .collect();
        if !wanted.is_empty() {
            // (The chat is being drawn.)
            let (store, thread) = (store.clone(), thread.clone());
            cx.defer(move |cx| {
                thread.update(cx, |thread, cx| {
                    for named in wanted {
                        look(thread, &store, named, false, cx);
                    }
                });
            });
        }
    }
    let of = Tiles {
        p: Palette::of(cx),
        chat: chat.cloned(),
        thread,
        store,
        is_elsewhere,
        // The chat's column, as wide as it can be here.
        width: (f32::from(window.viewport_size().width) - 48.).max(40.),
    };
    let faces: Vec<Face> = all
        .iter()
        .zip(looks)
        .map(|(one, look)| of.face(one, look, window))
        .collect();
    let is_picture = |face: &&Face| matches!(face.shape, Shape::Picture(..));
    let is_alone = faces.iter().filter(is_picture).count() == 1;
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(GAP))
        .children(faces.into_iter().enumerate().map(|(n, face)| {
            // (Its place in the answer, which stays while more is written.)
            let id = SharedString::from(format!("media-{}", before + n));
            of.tile(id, face, is_alone, window, cx)
        }))
        .into_any_element()
}

/// How one stands: a picture of this size, or a line this wide.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Picture(f32, f32),
    Line(f32),
}

/// The size of a picture among others in a chat `width` wide.
fn size_among(own: (f32, f32), is_alone: bool, width: f32) -> (f32, f32) {
    let own = (own.0.max(1.), own.1.max(1.));
    if is_alone {
        let scale = (width.min(ALONE.0) / own.0).min(ALONE.1 / own.1).min(1.);
        let side = |own: f32| (own * scale).round().max(SMALLEST);
        return (side(own.0), side(own.1));
    }
    // (Cut at the sides rather than a sliver or a banner.)
    let row: f32 = if width < 420. { 130. } else { 180. };
    let height = row.min(own.1.max(SMALLEST));
    let wide = (own.0 / own.1 * height).round().max(height * 3. / 5.);
    (wide.min(360.).min(width), height)
}

/// How large the words around it are: 1 for the size they have at first.
fn words_scale(window: &Window) -> f32 {
    f32::from(window.rem_size()) / 14.
}

/// How wide a line is with `words` and the `host` beside them, both as wide as they are written.
fn line_width(words: f32, host: Option<f32>) -> f32 {
    let words = words.ceil() + 58.;
    match host {
        None => words.min(360.),
        Some(host) => {
            let own = host.ceil() + 14.;
            (words + own).min(360.).max(own + 58. + 60.)
        }
    }
}

/// One of them, as it is now.
struct Face {
    named: Named,
    look: Look,
    kind: MediaKind,
    name: String,
    /// Where it comes from, while nothing of it is here: a press asks there. In a place of its own, because the agent's words could say any
    /// site.
    host: Option<String>,
    cant_play: bool,
    shape: Shape,
}

type Press = Box<dyn Fn(&mut Window, &mut App)>;

struct Tiles {
    p: Palette,
    chat: Option<ThreadId>,
    thread: Option<Entity<ThreadState>>,
    store: Option<Entity<AppStore>>,
    is_elsewhere: bool,
    width: f32,
}

impl Tiles {
    fn face(&self, named: &Named, look: Look, window: &Window) -> Face {
        let kind = match &look.found {
            Some(MediaFound::File { kind, .. } | MediaFound::Web { kind, .. }) => *kind,
            _ => named.kind(),
        };
        let cant_play = match &look.found {
            Some(MediaFound::File { path, .. }) if kind != MediaKind::Picture => {
                !crate::video::plays(Path::new(path)) || (self.is_elsewhere && !crate::host::IS_WEB)
            }
            // (Only a file plays here.)
            Some(MediaFound::Web { .. }) => true,
            _ => false,
        };
        let is_here = matches!(&look.found, Some(MediaFound::File { .. }) if !cant_play);
        // (Where a press goes, as in `press`.)
        let link = named
            .link
            .as_deref()
            .filter(|_| look.found != Some(MediaFound::Asks));
        let host = link
            .and_then(web_address)
            .or_else(|| web_address(&named.target))
            .filter(|_| look.found.is_some() && !is_here)
            .and_then(|url| url.host_str().map(str::to_owned));
        let words = named.name();
        // (On one line, and no longer than one can be.)
        let words: String = words
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect();
        let name = if words.is_empty() {
            match kind {
                MediaKind::Picture => "Picture",
                MediaKind::Video => "Video",
                MediaKind::Audio => "Sound",
            }
            .to_owned()
        } else {
            words
        };
        let is_line = match &look.found {
            None => kind == MediaKind::Audio || look.was_line,
            Some(MediaFound::File { .. }) => cant_play || kind == MediaKind::Audio,
            Some(_) => true,
        };
        let shape = match (&look.found, is_line) {
            (_, true) => {
                let wide = |words: &str, size: f32| {
                    let run = window.text_style().to_run(words.len());
                    let words = SharedString::from(words.to_owned());
                    let line = (window.text_system()).shape_line(words, px(size), &[run], None);
                    f32::from(line.width)
                };
                // (All of it at the size of the words.)
                let scale = words_scale(window);
                let host = host.as_deref().map(|host| wide(host, 12. * scale) / scale);
                let words = wide(&name, 13. * scale) / scale;
                Shape::Line(line_width(words, host) * scale)
            }
            (
                Some(MediaFound::File {
                    size: Some(size), ..
                }),
                _,
            ) => Shape::Picture(size.0 as f32, size.1 as f32),
            _ if kind == MediaKind::Video => Shape::Picture(VIDEO.0, VIDEO.1),
            _ => Shape::Picture(PICTURE.0, PICTURE.1),
        };
        Face {
            named: named.clone(),
            look,
            kind,
            name,
            host,
            cant_play,
            shape,
        }
    }

    fn tile(
        &self,
        id: SharedString,
        face: Face,
        is_alone: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        if let Some(MediaFound::File { path, .. }) = &face.look.found
            && face.kind != MediaKind::Picture
            && !face.cant_play
        {
            let player = crate::video::player(id.clone(), path.into(), window, cx);
            let wide = match face.kind {
                MediaKind::Audio => 360.,
                _ => VIDEO.0,
            };
            return div()
                .w(px(wide))
                .max_w_full()
                .child(player)
                .into_any_element();
        }
        let p = &self.p;
        let press = self.press(&face);
        let tip = {
            let asks = face.look.found == Some(MediaFound::Asks);
            let link = face.named.link.as_deref().filter(|_| !asks);
            let place = link.and_then(web_address);
            let place = place.and_then(|url| url.host_str().map(str::to_owned));
            let name = Some(face.named.name()).filter(|name| !name.is_empty());
            let all = [name, place.or(face.host.clone())];
            let all: Vec<_> = all.into_iter().flatten().collect();
            all.join("\n")
        };
        let menu = self.menu(&face);
        let came = face
            .look
            .came
            .map(|came| cx.background_executor().now().duration_since(came));
        let comes_in = came.filter(|since| *since < COMES_IN && !cx.reduce_motion());
        let frame = div()
            .id(id.clone())
            .flex_none()
            .max_w_full()
            .rounded(px(RADIUS))
            .overflow_hidden()
            .debug_selector({
                let shape = match face.shape {
                    Shape::Picture(..) => "picture",
                    Shape::Line(_) => "line",
                };
                let target = face.named.target.clone();
                move || format!("media {shape} {target}")
            })
            .when_some(press, |d, press| {
                d.cursor_pointer()
                    .says(match tip.is_empty() {
                        true => "Picture".to_owned(),
                        false => tip.replace('\n', ", "),
                    })
                    .on_click(move |_, window, cx| press(window, cx))
            })
            .when(!tip.is_empty(), |d| {
                let tip = tip.clone();
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            });
        let frame = match face.shape {
            Shape::Line(wide) => frame
                .w(px(wide.max(120.)))
                .h(px(LINE_HEIGHT * words_scale(window).max(1.)))
                .bg(p.muted)
                .child(self.line(&face)),
            Shape::Picture(wide, high) => {
                let (wide, high) = size_among((wide, high), is_alone, self.width);
                let frame = frame.w(px(wide)).aspect_ratio(wide / high);
                match self.picture(&face) {
                    // (A see-through drawing is nearly always made for a white page.)
                    Some(picture) => frame
                        .when(p.dark && may_be_see_through(&face), |d| {
                            d.bg(gpui_kit::hsla(0., 0., 0.95, 1.))
                        })
                        .child(picture),
                    None => frame.bg(p.muted),
                }
            }
        };
        let frame = match menu {
            Some(menu) => frame.context_menu(menu).into_any_element(),
            None => frame.into_any_element(),
        };
        let Some(since) = comes_in else {
            return frame;
        };
        let left = COMES_IN.saturating_sub(since);
        let from = since.as_secs_f32() / COMES_IN.as_secs_f32();
        div()
            .flex_none()
            .max_w_full()
            .child(frame)
            .with_animation(
                SharedString::from(format!("{id}-comes")),
                Animation::new(left),
                move |d, along| d.opacity(from + (1. - from) * along),
            )
            .into_any_element()
    }

    fn pic(&self, face: &Face) -> Option<Pic> {
        let Some(MediaFound::File { path, .. }) = &face.look.found else {
            return None;
        };
        let path = PathBuf::from(path);
        let ending = path.extension().unwrap_or_default().to_string_lossy();
        let plain = face.name.replace(['/', '\\', ':'], " ");
        let plain: String = plain.chars().take(80).collect();
        let plain = plain.trim_matches(['.', ' ']);
        let plain = if plain.is_empty() { "Picture" } else { plain };
        let ends = format!(".{}", ending.to_lowercase());
        let name = match plain.to_lowercase().ends_with(&ends) {
            true => plain.to_owned(),
            false => format!("{plain}.{ending}"),
        };
        Some(Pic::File {
            path,
            name,
            thread: self.chat.clone(),
        })
    }

    fn picture(&self, face: &Face) -> Option<AnyElement> {
        let Some(MediaFound::File { path, .. }) = &face.look.found else {
            return None;
        };
        let source = crate::host::image_or_blank(Path::new(path), self.chat.as_ref());
        let picture = img(source)
            .size_full()
            .rounded(px(RADIUS))
            .object_fit(ObjectFit::Cover)
            .with_fallback({
                // Its start was fine, the rest isn't.
                let (name, colour) = (face.name.clone(), self.p.muted_foreground);
                move || {
                    div()
                        .p(px(12.))
                        .truncate()
                        .text_size(gpui_kit::rems(13. / 14.))
                        .text_color(colour)
                        .child(name.clone())
                        .into_any_element()
                }
            });
        Some(picture.into_any_element())
    }

    /// The glyph, its words, and where it comes from.
    fn line(&self, face: &Face) -> AnyElement {
        let p = &self.p;
        let is_web = web_address(&face.named.target).is_some();
        let glyph = match &face.look.found {
            Some(MediaFound::Offline) => IconName::RefreshCw,
            Some(MediaFound::Link { .. }) => IconName::ExternalLink,
            Some(MediaFound::Missing) if is_web => IconName::ExternalLink,
            Some(MediaFound::Missing) => IconName::Image,
            _ if face.cant_play => IconName::ExternalLink,
            _ if face.kind == MediaKind::Picture => IconName::Image,
            _ => IconName::Play,
        };
        // (Without a thread nobody looked.)
        let is_gone = face.look.found == Some(MediaFound::Missing) && self.thread.is_some();
        div()
            // Without one the pointer wouldn't colour the words.
            .id("words")
            .size_full()
            .flex()
            .items_center()
            .pl(px(14.))
            .pr(px(12.))
            .text_color(p.muted_foreground)
            .when(self.press(face).is_some(), |d| {
                d.hover(|d| d.text_color(p.foreground))
            })
            .child(Icon::new(glyph).with_size(px(18.)).flex_none())
            .child(
                div()
                    .ml(px(10.))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(gpui_kit::rems(13. / 14.))
                    .when(is_gone, |d| d.line_through())
                    .child(face.name.clone()),
            )
            .children(face.host.clone().map(|host| {
                div()
                    .ml(px(14.))
                    .max_w(px(self.width - 100.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    // (Its end counts most.)
                    .text_ellipsis_start()
                    .text_size(gpui_kit::rems(12. / 14.))
                    .text_color(p.muted_foreground)
                    .child(host)
            }))
            .into_any_element()
    }

    /// What a press does, if anything.
    fn press(&self, face: &Face) -> Option<Press> {
        let outside = |address: &str| -> Option<Press> {
            let address = address.to_owned();
            Some(Box::new(move |_, cx| {
                crate::file_links::open_outside(&address, cx)
            }))
        };
        let again = || -> Option<Press> {
            let (thread, store) = self.thread.clone().zip(self.store.clone())?;
            let named = face.named.clone();
            Some(Box::new(move |_, cx| {
                let named = named.clone();
                thread.update(cx, |thread, cx| look(thread, &store, named, true, cx));
            }))
        };
        let found = face.look.found.as_ref();
        let link = face.named.link.as_deref().and_then(web_address);
        if let Some(link) = link.filter(|_| found != Some(&MediaFound::Asks)) {
            return outside(link.as_str());
        }
        match found? {
            MediaFound::Asks | MediaFound::Offline => again(),
            MediaFound::Missing => match web_address(&face.named.target) {
                Some(address) => outside(address.as_str()),
                None => again(),
            },
            MediaFound::Link { address } | MediaFound::Web { address, .. } => outside(address),
            MediaFound::Other { path } => self.show_file(path),
            // What it plays with here.
            MediaFound::File { path, .. } if face.kind != MediaKind::Picture => {
                let path = PathBuf::from(path);
                (!self.is_elsewhere)
                    .then(|| -> Press { Box::new(move |_, cx| cx.open_with_system(&path)) })
            }
            MediaFound::File { .. } => {
                let pic = self.pic(face)?;
                Some(Box::new(move |window, cx| {
                    crate::image_preview::open(pic.clone(), window, cx)
                }))
            }
        }
    }

    /// Where the file is, on this computer; nothing of another's can be shown here.
    fn show_file(&self, path: &str) -> Option<Press> {
        let path = PathBuf::from(path);
        (!self.is_elsewhere).then(|| -> Press { Box::new(move |_, cx| cx.reveal_path(&path)) })
    }

    fn menu(
        &self,
        face: &Face,
    ) -> Option<impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static>
    {
        // (Both read the file, which has to be on this computer.)
        let pic = self.pic(face).filter(|_| !self.is_elsewhere);
        let address = web_address(&face.named.target).map(String::from);
        // Not one that is kept for the chat.
        let own = match &face.look.found {
            Some(MediaFound::File { path, .. }) if address.is_none() && !self.is_elsewhere => {
                (!is_data(&face.named.target)).then_some(PathBuf::from(path))
            }
            _ => None,
        };
        let copied = pic.clone().filter(|_| face.kind == MediaKind::Picture);
        (pic.is_some() || address.is_some()).then_some(
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let copy = copied.clone().map(|pic| {
                    PopupMenuItem::new("Copy")
                        .icon(IconName::Copy)
                        .on_click(move |_, _, cx| crate::image_preview::copy(&pic, cx))
                });
                let save = pic.clone().map(|pic| {
                    PopupMenuItem::new("Save As…")
                        .icon(IconName::Download)
                        .on_click(move |_, _, cx| crate::image_preview::save_as(pic.clone(), cx))
                });
                let open = address.clone().map(|address| {
                    PopupMenuItem::new("Open in Browser")
                        .icon(IconName::ExternalLink)
                        .on_click(move |_, _, cx| crate::file_links::open_outside(&address, cx))
                });
                let show = own.clone().map(|path| {
                    let name = match crate::host::is_mac() {
                        true => "Show in Finder",
                        false => "Show in Folder",
                    };
                    PopupMenuItem::new(name)
                        .icon(IconName::FolderOpen)
                        .on_click(move |_, _, cx| cx.reveal_path(&path))
                });
                [copy, save, open, show]
                    .into_iter()
                    .flatten()
                    .fold(menu, PopupMenu::item)
            },
        )
    }
}

/// (One that isn't covers what is under it.)
fn may_be_see_through(face: &Face) -> bool {
    let Some(MediaFound::File { path, .. }) = &face.look.found else {
        return false;
    };
    let ending = Path::new(path).extension().unwrap_or_default();
    !["jpg", "jpeg"].contains(&ending.to_string_lossy().to_lowercase().as_str())
}

/// Whether what `body` says is what the chat's agent did, so that what it names may be there now.
pub(crate) fn may_bring_files(body: &ItemBody) -> bool {
    matches!(body, ItemBody::ToolCall { .. })
}
