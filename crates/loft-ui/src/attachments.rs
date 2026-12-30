// Changed for Aere Agents.
//! Composer attachments: from the clipboard (⌘V), dropped files or the
//! paperclip picker. Sent with the message; the daemon stores them. Images
//! reach the agent natively (Claude image blocks, Codex `localImage`); other
//! files (PDFs, documents, data) as paths it reads with its own tools.

use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, ClipboardEntry, ClipboardItem, ImageFormat, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, div, img, px,
};
use loft_protocol::Attachment;
use std::path::Path;
use std::sync::Arc;

/// Per-message limit (the daemon enforces the same).
pub const MAX_IMAGES: usize = 10;
/// The largest file.
const MAX_FILE: u64 = 50 * 1024 * 1024;
/// The largest one that is sent as bytes (the daemon takes no more). One on this computer goes by its path.
const MAX_BYTES: usize = 20 * 1024 * 1024;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) const ONLY_IMAGES: &str = "Only pictures go in with Images. Use Files for the others.";
pub(crate) const TOO_MANY: &str = "One message can carry up to 10 files.";

/// Taken back, but the box had no room for these.
pub(crate) fn left_out(names: &[String]) -> String {
    match names {
        [one] => format!(
            "{one} didn't fit back in the box (10 files at most): attach it again to send it."
        ),
        names => format!(
            "{} files didn't fit back in the box (10 at most): {}. Attach them again to send them.",
            names.len(),
            names.join(", ")
        ),
    }
}

fn too_big(name: &str, limit: u64) -> String {
    format!(
        "{name} is over {} MB, too big to attach.",
        limit / (1024 * 1024)
    )
}

fn unreadable(name: &str) -> String {
    format!("Aere couldn't read {name}.")
}

/// Result of reading dropped or picked files: attached items plus any
/// user-facing reasons files were skipped.
#[derive(Default)]
pub struct ReadAttachments {
    pub attached: Vec<PendingImage>,
    pub skipped: Vec<String>,
}

/// One toast message summarizing skipped files, if any.
pub fn skipped_message(skipped: &[String]) -> Option<String> {
    match skipped {
        [] => None,
        [one] => Some(one.clone()),
        [a, b] => Some(format!("{a} {b}")),
        [a, b, c] => Some(format!("{a} {b} {c}")),
        [a, b, rest @ ..] => Some(format!("{a} {b} (+{} more not attached)", rest.len())),
    }
}

/// An attachment waiting in the composer: an image (with its preview) or
/// any other file (either uploaded bytes or, on a local desktop session, a
/// path on disk).
#[derive(Clone)]
pub struct PendingImage {
    pub name: String,
    pub mime: &'static str,
    pub data: Arc<Vec<u8>>,
    pub size: u64,
    /// A non-image file already on this machine: sent by path so large files
    /// (e.g. screen recordings) don't need to be read into memory or copied.
    pub local_path: Option<std::path::PathBuf>,
    /// `None` for a file that isn't an image.
    pub preview: Option<crate::pictures::SafeImage>,
}

impl PendingImage {
    fn new(name: String, format: ImageFormat, data: Vec<u8>) -> Option<Self> {
        let mime = mime_for(format)?;
        if data.len() > MAX_BYTES {
            return None;
        }
        let data = Arc::new(data);
        Some(Self {
            name,
            mime,
            size: data.len() as u64,
            local_path: None,
            preview: crate::pictures::SafeImage::new(format, data.to_vec()),
            data,
        })
    }

    /// A file that isn't an image (a PDF, a document, data), uploaded as
    /// bytes: the agent gets its stored path.
    pub fn file(name: String, data: Vec<u8>) -> Option<Self> {
        if data.len() > MAX_BYTES {
            return None;
        }
        Some(Self {
            mime: file_mime(&name),
            name,
            size: data.len() as u64,
            data: Arc::new(data),
            local_path: None,
            preview: None,
        })
    }

    /// A local file referenced by path (never loaded into RAM).
    pub fn local_file(name: String, path: std::path::PathBuf, size: u64) -> Self {
        Self {
            mime: file_mime(&name),
            name,
            size,
            data: Arc::new(Vec::new()),
            local_path: Some(path),
            preview: None,
        }
    }

    /// An image if it is one, else a file.
    #[cfg(target_arch = "wasm32")]
    fn any(name: String, data: Vec<u8>) -> Option<Self> {
        match format_for_path(Path::new(&name)) {
            Some(format) => Self::new(name, format, data),
            None => Self::file(name, data),
        }
    }

    /// An attachment the daemon stored (a queued message's), read back.
    pub fn stored(name: String, path: &Path, data: Vec<u8>) -> Option<Self> {
        match format_for_path(path) {
            Some(format) => Self::new(name, format, data),
            None => Self::file(name, data),
        }
    }

    /// A PNG made by the app (e.g. a page screenshot).
    pub fn png(name: &str, data: Vec<u8>) -> Option<Self> {
        Self::new(name.to_owned(), ImageFormat::Png, data)
    }

    /// Build a `PendingImage` from a MIME type or file name (e.g. browser file upload).
    #[cfg(target_arch = "wasm32")]
    pub fn from_mime(name: String, mime: &str, data: Vec<u8>) -> Option<Self> {
        let format = match mime.to_ascii_lowercase().as_str() {
            "image/png" => ImageFormat::Png,
            "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
            "image/gif" => ImageFormat::Gif,
            "image/webp" => ImageFormat::Webp,
            _ => return Self::any(name, data),
        };
        Self::new(name, format, data)
    }

    pub fn to_attachment(&self) -> Attachment {
        if let Some(path) = &self.local_path {
            return Attachment {
                name: self.name.clone(),
                mime: self.mime.to_owned(),
                data: Default::default(),
                path: Some(path.to_string_lossy().into_owned()),
            };
        }
        Attachment {
            name: self.name.clone(),
            mime: self.mime.to_owned(),
            data: self.data.to_vec().into(),
            path: None,
        }
    }
}

fn mime_for(format: ImageFormat) -> Option<&'static str> {
    Some(match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::Webp => "image/webp",
        _ => return None,
    })
}

/// The MIME type sent for a file that isn't an image.
fn file_mime(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("ogg" | "opus") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("txt" | "md" | "csv" | "tsv" | "log" | "json" | "xml" | "html" | "yaml" | "yml") => {
            "text/plain"
        }
        _ => "application/octet-stream",
    }
}

pub(crate) fn format_for_path(path: &Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        _ => return None,
    })
}

/// Read dropped or picked files: images, and any other file. When `allow_local_paths` is true (a local desktop session),
/// files that aren't images, and images too large to send as bytes, are referenced by path: no memory copy. Blocking; run
/// off the UI thread. With no `room` left for one, the rest isn't looked at.
pub fn read_paths(
    paths: &[std::path::PathBuf],
    allow_local_paths: bool,
    room: usize,
) -> ReadAttachments {
    let mut out = ReadAttachments::default();
    for path in paths {
        if out.attached.len() >= room {
            out.skipped.push(TOO_MANY.to_owned());
            break;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        match read_path(path, &name, allow_local_paths) {
            Ok(file) => out.attached.push(file),
            Err(why) => {
                tracing::info!(?path, %why, "not attached");
                out.skipped.push(why);
            }
        }
    }
    out
}

fn read_path(path: &Path, name: &str, allow_local_paths: bool) -> Result<PendingImage, String> {
    let unreadable = |_| unreadable(name);
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    if !meta.is_file() {
        return Err(format!(
            "{name} is a folder or a special file; attach the files inside it instead."
        ));
    }
    let format = format_for_path(path);
    let by_path = allow_local_paths && (format.is_none() || meta.len() > MAX_BYTES as u64);
    let limit = if by_path { MAX_FILE } else { MAX_BYTES as u64 };
    if meta.len() > limit {
        return Err(too_big(name, limit));
    }
    if by_path {
        std::fs::File::open(path).map_err(unreadable)?;
        return Ok(PendingImage::local_file(
            name.to_owned(),
            path.to_owned(),
            meta.len(),
        ));
    }
    let data = std::fs::read(path).map_err(unreadable)?;
    // (It may have grown since.)
    match format {
        Some(format) => PendingImage::new(name.to_owned(), format, data),
        None => PendingImage::file(name.to_owned(), data),
    }
    .ok_or_else(|| too_big(name, MAX_BYTES as u64))
}

/// Images on the clipboard (screenshots, copied images), if any.
pub fn from_clipboard(item: &ClipboardItem) -> Vec<PendingImage> {
    item.entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) => {
                let format = image.format();
                let ext = match format {
                    ImageFormat::Jpeg => "jpg",
                    ImageFormat::Gif => "gif",
                    ImageFormat::Webp => "webp",
                    _ => "png",
                };
                PendingImage::new(format!("pasted.{ext}"), format, image.bytes().to_vec())
            }
            _ => None,
        })
        .collect()
}

/// "PNG · 240 KB".
fn detail(file: &PendingImage) -> String {
    let kind = (Path::new(&file.name).extension())
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map(str::to_uppercase)
        .unwrap_or_else(|| {
            let is_image = file.mime.starts_with("image/");
            if is_image { "Image" } else { "File" }.to_owned()
        });
    format!("{kind} · {}", aere_box::paste::size(file.size))
}

/// A name that is too long loses its middle: how it begins and what kind of file it is stay.
fn shortened(name: &str) -> String {
    const MOST: usize = 24;
    let letters: Vec<char> = name.chars().collect();
    if letters.len() <= MOST {
        return name.to_owned();
    }
    let (start, end) = (MOST / 2, MOST - MOST / 2 - 1);
    let mut out: String = letters[..start].iter().collect();
    out.push('…');
    out.extend(&letters[letters.len() - end..]);
    out
}

const CHIP: f32 = 40.;

/// The × on a chip.
pub(crate) fn remove_mark(
    id: impl Into<SharedString>,
    p: &Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .absolute()
        .top(px(-5.))
        .right(px(-5.))
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(p.foreground)
        .text_color(p.background)
        .cursor_pointer()
        .says("Remove")
        .child(Icon::new(IconName::X).size(px(9.)))
        .claims_press()
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .into_any_element()
}

/// What waits beside the message, as a soft box with an icon and two lines.
pub(crate) fn chip(
    id: impl Into<SharedString>,
    icon: IconName,
    title: String,
    detail: String,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let id: SharedString = id.into();
    h_flex()
        .debug_selector({
            let id = id.clone();
            move || id.to_string()
        })
        .id(id)
        .relative()
        .h(px(CHIP))
        .max_w(px(180.))
        .gap(px(7.))
        .items_center()
        .pl(px(9.))
        .pr(px(12.))
        .rounded(px(8.))
        .bg(p.muted)
        .child(
            Icon::new(icon)
                .size(px(16.))
                .flex_none()
                .text_color(p.muted_foreground),
        )
        .child(
            div()
                .min_w_0()
                .line_height(px(14.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(p.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(p.muted_foreground)
                        .child(detail),
                ),
        )
}

/// The files that go with the message, over its words, each removable.
pub fn strip(
    images: &[PendingImage],
    p: &Palette,
    on_remove: impl Fn(usize, &mut gpui_kit::Window, &mut gpui_kit::App) + Clone + 'static,
) -> Vec<AnyElement> {
    use gpui_kit::component::menu::ContextMenuExt as _;
    let mut chips = Vec::new();
    for (ix, image) in images.iter().enumerate() {
        let on_remove = on_remove.clone();
        let remove = remove_mark(format!("attachment-x-{ix}"), p, move |_, window, cx| {
            on_remove(ix, window, cx)
        });
        let name = image.name.clone();
        let tooltip = move |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
        };
        let id = format!("attachment-{ix}");
        let Some(preview) = image.preview.clone() else {
            let title = shortened(&image.name);
            let chip = chip(id, file_icon(&image.name), title, detail(image), p)
                .holds(image.name.clone())
                .tooltip(tooltip)
                .child(remove);
            chips.push(chip.into_any_element());
            continue;
        };
        let pic = crate::image_preview::Pic::Loaded {
            image: preview.clone(),
            name: image.name.clone(),
        };
        let open_pic = pic.clone();
        // (The × reaches over the picture's edge, so the picture has a box of its own.)
        let picture = div()
            .size_full()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(p.muted)
            .child(img(preview).size_full().object_fit(ObjectFit::Cover));
        chips.push(
            div()
                .id(SharedString::from(id))
                .relative()
                .h(px(CHIP))
                .w(px(54.))
                .cursor_pointer()
                .says(image.name.clone())
                .tooltip(tooltip)
                .on_click(move |_, window, cx| {
                    crate::image_preview::open(open_pic.clone(), window, cx)
                })
                .child(picture)
                .child(remove)
                .context_menu(crate::image_preview::menu(pic))
                .into_any_element(),
        );
    }
    chips
}

fn file_icon(name: &str) -> IconName {
    let mime = file_mime(name);
    if mime == "application/pdf" {
        IconName::FileText
    } else if mime.starts_with("video/") {
        IconName::Film
    } else if mime.starts_with("audio/") {
        IconName::FileMusic
    } else {
        IconName::File
    }
}

/// A file that isn't an image, as a tile: its icon and name.
pub fn file_tile<E: gpui_kit::ParentElement + gpui_kit::Styled>(
    tile: E,
    name: &str,
    p: &Palette,
) -> E {
    let icon = file_icon(name);
    tile.flex()
        .items_center()
        .gap_2()
        .pl_3()
        .pr_6()
        .max_w(px(220.))
        .bg(p.elevated)
        .child(Icon::new(icon).small().text_color(p.muted_foreground))
        .child(
            div()
                .min_w_0()
                .text_sm()
                .text_color(p.foreground)
                .truncate()
                .child(SharedString::from(name.to_owned())),
        )
}

/// Browser / phone PWA file picker via `<input type="file" multiple>`.
#[cfg(target_arch = "wasm32")]
pub async fn pick_images_web(photos_only: bool) -> ReadAttachments {
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::JsCast as _;
    use wasm_bindgen::closure::Closure;

    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return ReadAttachments::default();
    };
    let Ok(el) = doc.create_element("input") else {
        return ReadAttachments::default();
    };
    let Ok(input) = el.dyn_into::<web_sys::HtmlInputElement>() else {
        return ReadAttachments::default();
    };
    input.set_type("file");
    input.set_multiple(true);
    if photos_only {
        input.set_accept("image/png,image/jpeg,image/gif,image/webp");
    }

    let (tx, rx) = futures::channel::oneshot::channel::<Option<web_sys::FileList>>();
    let tx = Rc::new(RefCell::new(Some(tx)));

    let tx_change = tx.clone();
    let input_change = input.clone();
    let on_change = Closure::once(move |_ev: web_sys::Event| {
        if let Some(tx) = tx_change.borrow_mut().take() {
            let _ = tx.send(input_change.files());
        }
    });
    let tx_cancel = tx;
    let on_cancel = Closure::once(move |_ev: web_sys::Event| {
        if let Some(tx) = tx_cancel.borrow_mut().take() {
            let _ = tx.send(None);
        }
    });

    let _ = input.add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref());
    let _ = input.add_event_listener_with_callback("cancel", on_cancel.as_ref().unchecked_ref());
    input.click();

    let files = rx.await.ok().flatten();
    let _ = input.remove_event_listener_with_callback("change", on_change.as_ref().unchecked_ref());
    let _ = input.remove_event_listener_with_callback("cancel", on_cancel.as_ref().unchecked_ref());
    drop(on_change);
    drop(on_cancel);

    let Some(files) = files else {
        return ReadAttachments::default();
    };
    let mut out = ReadAttachments::default();
    let total = files.length();
    let len = total.min(MAX_IMAGES as u32);
    for i in 0..len {
        let Some(file) = files.get(i) else {
            continue;
        };
        let name = file.name();
        if file.size() > MAX_BYTES as f64 {
            out.skipped.push(too_big(&name, MAX_BYTES as u64));
            continue;
        }
        let Ok(buf) = wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await else {
            out.skipped.push(unreadable(&name));
            continue;
        };
        let bytes = js_sys::Uint8Array::new(&buf).to_vec();
        if let Some(img) = PendingImage::from_mime(name.clone(), &file.type_(), bytes) {
            out.attached.push(img);
        } else {
            out.skipped.push(too_big(&name, MAX_BYTES as u64));
        }
    }
    if total > MAX_IMAGES as u32 {
        out.skipped.push(TOO_MANY.to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_and_other_files_are_read_but_not_folders() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.PNG");
        image::RgbaImage::new(1, 1)
            .save_with_format(&png, image::ImageFormat::Png)
            .unwrap();
        let pdf = dir.path().join("Report.pdf");
        std::fs::write(&pdf, b"%PDF-1.7").unwrap();
        let txt = dir.path().join("notes.txt");
        std::fs::write(&txt, "hi").unwrap();
        let clip = dir.path().join("demo.mp4");
        std::fs::write(&clip, b"ftypmp42").unwrap();
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();

        let read = read_paths(&[png, pdf, txt, clip.clone(), folder], true, 10);
        let got: Vec<_> = read
            .attached
            .iter()
            .map(|a| {
                (
                    a.name.as_str(),
                    a.mime,
                    a.preview.is_some(),
                    a.local_path.is_some(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("shot.PNG", "image/png", true, false),
                ("Report.pdf", "application/pdf", false, true),
                ("notes.txt", "text/plain", false, true),
                ("demo.mp4", "video/mp4", false, true),
            ]
        );
        let att = read.attached[3].to_attachment();
        assert_eq!(att.path.as_deref(), Some(clip.to_string_lossy().as_ref()));
        assert!(att.data.0.is_empty());
        assert_eq!(read.skipped.len(), 1);
        assert_eq!(
            read.skipped[0],
            "folder is a folder or a special file; attach the files inside it instead."
        );
    }

    #[test]
    fn a_large_file_goes_by_its_path_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let of = |name: &str, megabytes: u64| {
            let path = dir.path().join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_len(megabytes * 1024 * 1024 + 1024).unwrap();
            path
        };
        let read =
            |path: &std::path::PathBuf, here| read_paths(std::slice::from_ref(path), here, 10);
        for name in ["Screen Recording.mov", "photo.png"] {
            let path = of(name, 20);
            let here = read(&path, true);
            assert!(here.skipped.is_empty());
            assert_eq!(here.attached[0].local_path.as_ref(), Some(&path));
            assert!(here.attached[0].data.is_empty());
            // Sent as bytes it is too much.
            let elsewhere = read(&path, false);
            assert!(elsewhere.attached.is_empty());
            assert_eq!(
                elsewhere.skipped,
                [format!("{name} is over 20 MB, too big to attach.")]
            );
        }
        let huge = read(&of("huge.mov", 50), true);
        assert!(huge.attached.is_empty());
        assert_eq!(huge.skipped, ["huge.mov is over 50 MB, too big to attach."]);
        let gone = read(&dir.path().join("gone.txt"), true);
        assert_eq!(gone.skipped, ["Aere couldn't read gone.txt."]);
    }

    #[test]
    fn no_more_than_there_is_room_for() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<_> = (0..4)
            .map(|n| {
                let path = dir.path().join(format!("{n}.txt"));
                std::fs::write(&path, "x").unwrap();
                path
            })
            .collect();
        let read = read_paths(&files, true, 2);
        assert_eq!(read.attached.len(), 2);
        assert_eq!(read.skipped, [TOO_MANY]);
        assert!(read_paths(&files, true, 4).skipped.is_empty());
    }

    #[test]
    fn a_chip_says_what_it_is() {
        let file = |name: &str, bytes: usize| {
            detail(&PendingImage::file(name.into(), vec![0; bytes]).unwrap())
        };
        assert_eq!(file("a.pdf", 240_000), "PDF · 240 KB");
        assert_eq!(file("LICENSE", 12), "File · 12 bytes");
        assert_eq!(shortened("short.png"), "short.png");
        let long = shortened("Screenshot 2026-12-29 at 05.45.12.png");
        assert_eq!(long, "Screenshot 2…5.45.12.png");
        assert_eq!(long.chars().count(), 24);
    }

    #[test]
    fn what_the_box_had_no_room_for_is_named() {
        assert_eq!(
            left_out(&["a.png".into()]),
            "a.png didn't fit back in the box (10 files at most): attach it again to send it."
        );
        assert_eq!(
            left_out(&["a.png".into(), "b.txt".into()]),
            "2 files didn't fit back in the box (10 at most): a.png, b.txt. Attach them again to send them."
        );
    }

    #[test]
    fn skipped_message_summarizes_reasons() {
        assert_eq!(skipped_message(&[]), None);
        assert_eq!(skipped_message(&["a".into()]), Some("a".into()));
        assert_eq!(
            skipped_message(&["a".into(), "b".into(), "c".into(), "d".into()]),
            Some("a b (+2 more not attached)".into())
        );
    }
}
