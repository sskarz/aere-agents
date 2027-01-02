// Changed for Aere Agents.
//! Pictures from agents, repositories, documents and other computers, looked
//! over and bounded ([`loft_docs::pictures`]) before and while they are
//! decoded; SVGs are drawn by [`aere_reader`]. Everything that shows such a
//! picture holds a [`SafeImage`] or gets it from [`file`]; only the app's own
//! pictures go to GPUI as they are.

use base64::Engine as _;
use gpui_kit::{
    App, Asset, Image, ImageCacheError, ImageFormat, ImageSource, RenderImage, SvgRenderer, Window,
};
use loft_docs::pictures::PictureKind;
use std::collections::HashMap;
use std::sync::Arc;
use web_time::{Duration, Instant};

/// The most pixels one picture is kept with: 64 MB.
const MAX_PIXELS: u64 = 16_000_000;
/// A small one, which is drawn beside many others.
const MAX_PIXELS_OF_SMALL: u64 = 1_000_000;
const MAX_BYTES_OF_SMALL: usize = 1024 * 1024;
/// One in a document, which is never shown larger than the panel.
const MAX_PIXELS_IN_DOCUMENT: u64 = 4_000_000;
/// The most pixels the pictures of one document may decode to together. The
/// ones past it are left out.
const MAX_DOCUMENT_PIXELS: u64 = 500_000_000;
/// The most memory decoded pictures take, in bytes, before the ones not drawn
/// for longest are let go (128 MiB; on-screen pictures stay regardless).
const MAX_KEPT: usize = 128 * 1024 * 1024;
/// What was drawn so lately is on screen.
const ON_SCREEN: Duration = Duration::from_secs(5);

/// A picture that was looked over. Draw it with `img(picture)`: it is decoded
/// off the main thread, and animations play.
#[derive(Clone)]
pub struct SafeImage {
    image: Arc<Image>,
    kind: PictureKind,
    most: u64,
}

impl SafeImage {
    /// `None` if the picture can't be shown.
    pub fn new(format: ImageFormat, bytes: Vec<u8>) -> Option<Self> {
        match check(format, bytes, MAX_PIXELS) {
            Ok((image, _)) => Some(image),
            Err(err) => {
                tracing::warn!("a picture isn't shown: {err:#}");
                None
            }
        }
    }

    /// One of many small ones.
    pub fn small(format: ImageFormat, bytes: Vec<u8>) -> Option<Self> {
        let is_small = bytes.len() <= MAX_BYTES_OF_SMALL;
        let small = is_small.then(|| check(format, bytes, MAX_PIXELS_OF_SMALL))?;
        small.ok().map(|(image, _)| image)
    }

    pub fn bytes(&self) -> &[u8] {
        self.image.bytes()
    }

    /// To put on the clipboard.
    pub fn image(&self) -> &Image {
        &self.image
    }
}

impl From<SafeImage> for ImageSource {
    fn from(picture: SafeImage) -> Self {
        let source = Source {
            id: picture.image.id(),
            picture,
        };
        ImageSource::Custom(Arc::new(move |window, cx| {
            shown::<Decoded>(&source, window, cx)
        }))
    }
}

/// The pictures of one document, by name.
pub fn of_document<'a>(
    pictures: impl Iterator<Item = (&'a str, ImageFormat, &'a [u8])>,
) -> HashMap<String, SafeImage> {
    let mut left = MAX_DOCUMENT_PIXELS;
    pictures
        .filter_map(|(name, format, bytes)| {
            let (image, pixels) = check(format, bytes.to_vec(), MAX_PIXELS_IN_DOCUMENT).ok()?;
            left = left.checked_sub(pixels)?;
            Some((name.to_owned(), image))
        })
        .collect()
}

fn kind(format: ImageFormat) -> Option<PictureKind> {
    Some(match format {
        ImageFormat::Png => PictureKind::Png,
        ImageFormat::Jpeg => PictureKind::Jpeg,
        ImageFormat::Webp => PictureKind::Webp,
        ImageFormat::Gif => PictureKind::Gif,
        ImageFormat::Svg => PictureKind::Svg,
        ImageFormat::Bmp => PictureKind::Bmp,
        ImageFormat::Tiff => PictureKind::Tiff,
        ImageFormat::Ico => PictureKind::Ico,
        ImageFormat::Pnm => return None,
    })
}

/// The picture, and how many pixels it decodes to.
fn check(format: ImageFormat, bytes: Vec<u8>, most: u64) -> anyhow::Result<(SafeImage, u64)> {
    let Some(kind) = kind(format) else {
        anyhow::bail!("this kind of picture isn't shown");
    };
    let pixels = loft_docs::pictures::check(kind, &bytes, most)?;
    let image = Arc::new(Image::from_bytes(format, bytes));
    Ok((SafeImage { image, kind, most }, pixels))
}

/// Frames in red, green, blue, alpha, for GPUI, which has blue first.
pub fn rendered(mut frames: Vec<image::Frame>) -> Arc<RenderImage> {
    for frame in &mut frames {
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    Arc::new(RenderImage::new(frames))
}

async fn decode(picture: &SafeImage, svg: SvgRenderer) -> anyhow::Result<Arc<RenderImage>> {
    /// Held by whoever decodes a large picture: they take turns.
    static LARGE: futures::lock::Mutex<()> = futures::lock::Mutex::new(());

    let bytes = picture.bytes();
    if picture.kind == PictureKind::Svg {
        return sharp(aere_reader::draw(bytes.to_vec()).await?, svg);
    }
    let _turn = if loft_docs::pictures::is_large(picture.kind, bytes) {
        Some(LARGE.lock().await)
    } else {
        None
    };
    Ok(rendered(loft_docs::pictures::decode(
        picture.kind,
        bytes,
        picture.most,
    )?))
}

/// A drawing with two pixels for each of its own has to say so, or it is shown
/// twice as large. Only GPUI's SVG renderer can say it, so it gets the finished
/// drawing as an SVG that is nothing but this picture.
fn sharp(drawing: aere_reader::Drawing, svg: SvgRenderer) -> anyhow::Result<Arc<RenderImage>> {
    let (width, height, sharpness) = (drawing.width, drawing.height, drawing.sharpness);
    let pixels = image::RgbaImage::from_raw(width, height, drawing.rgba)
        .ok_or_else(|| anyhow::anyhow!("the drawing is incomplete"))?;
    if sharpness != 2 {
        return Ok(rendered(vec![image::Frame::new(pixels)]));
    }
    let mut png = Vec::new();
    pixels.write_with_encoder(image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    ))?;
    let png = base64::engine::general_purpose::STANDARD.encode(png);
    let (w, h) = (f64::from(width) / 2., f64::from(height) / 2.);
    let wrapped = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><image width="{w}" height="{h}" preserveAspectRatio="none" image-rendering="optimizeSpeed" href="data:image/png;base64,{png}"/></svg>"#
    );
    Ok(svg.render_single_frame(wrapped.as_bytes(), 1.)?)
}

type Decoding = Result<Arc<RenderImage>, ImageCacheError>;

fn logged(picture: anyhow::Result<Arc<RenderImage>>) -> Decoding {
    picture.map_err(|err| {
        tracing::warn!("a picture isn't shown: {err:#}");
        err.into()
    })
}

/// What a picture is known by while it is decoded and kept.
#[derive(Clone)]
struct Source {
    id: u64,
    picture: SafeImage,
}

impl std::hash::Hash for Source {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.id, self.picture.most).hash(state);
    }
}

enum Decoded {}

impl Asset for Decoded {
    type Source = Source;
    type Output = Decoding;

    fn load(source: Source, cx: &mut App) -> impl Future<Output = Decoding> + Send + 'static {
        let svg = cx.svg_renderer();
        async move { logged(decode(&source.picture, svg).await) }
    }
}

const MAX_VERSIONS: usize = 2048;

/// Bounded per-path file version table: keeps every path currently decoded in
/// [`Kept`] pinned so a live picture never aliases back to version `0`, and
/// evicts only the least-recently-used inactive path once over [`MAX_VERSIONS`].
#[derive(Default)]
struct VersionTable {
    entries: HashMap<std::path::PathBuf, (u64, u64)>,
    active: HashMap<std::path::PathBuf, usize>,
    tick: u64,
}

impl VersionTable {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn set(&mut self, path: &std::path::Path, version: u64) -> Option<std::path::PathBuf> {
        let now = self.next_tick();
        if let Some(entry) = self.entries.get_mut(path) {
            *entry = (version, now);
            return None;
        }
        if version == 0 {
            return None;
        }
        let evicted = if self.entries.len() >= MAX_VERSIONS {
            self.evict_one_inactive()
        } else {
            None
        };
        self.entries.insert(path.to_path_buf(), (version, now));
        evicted
    }

    fn get(&mut self, path: &std::path::Path) -> u64 {
        if let Some((ver, used)) = self.entries.get_mut(path) {
            let ver = *ver;
            self.tick = self.tick.wrapping_add(1);
            *used = self.tick;
            ver
        } else {
            0
        }
    }

    fn mark_active(&mut self, path: std::path::PathBuf) {
        *self.active.entry(path).or_insert(0) += 1;
    }

    fn unmark_active(&mut self, path: &std::path::Path) -> Vec<std::path::PathBuf> {
        if let Some(count) = self.active.get_mut(path) {
            if *count <= 1 {
                self.active.remove(path);
            } else {
                *count -= 1;
            }
        }
        let mut evicted = Vec::new();
        while self.entries.len() > MAX_VERSIONS {
            let Some(old) = self.evict_one_inactive() else {
                break;
            };
            evicted.push(old);
        }
        evicted
    }

    fn evict_one_inactive(&mut self) -> Option<std::path::PathBuf> {
        let victim = self
            .entries
            .iter()
            .filter(|(p, _)| !self.active.contains_key(*p))
            .min_by_key(|(_, (_, used))| *used)
            .map(|(p, _)| p.clone())?;
        self.entries.remove(&victim);
        Some(victim)
    }
}

thread_local! {
    static VERSIONS: std::cell::RefCell<VersionTable> = Default::default();
}

#[cfg(not(target_arch = "wasm32"))]
fn forget_evicted_path(path: &std::path::Path) {
    crate::items::forget_image_ratio(path);
}

#[cfg(target_arch = "wasm32")]
fn forget_evicted_path(_: &std::path::Path) {}

fn unmark_active_path(path: &std::path::Path) {
    let evicted = VERSIONS.with_borrow_mut(|all| all.unmark_active(path));
    for old in evicted {
        forget_evicted_path(&old);
    }
}

trait TrackedSource {
    fn tracked_path(&self) -> Option<std::path::PathBuf> {
        None
    }
}

impl TrackedSource for Source {}

#[cfg(not(target_arch = "wasm32"))]
impl TrackedSource for (u64, std::path::PathBuf) {
    fn tracked_path(&self) -> Option<std::path::PathBuf> {
        Some(self.1.clone())
    }
}

/// The file at `path` is this version of it: one that was written again is
/// read again.
pub(crate) fn is_version(path: &std::path::Path, version: u64) {
    if let Some(evicted) = VERSIONS.with_borrow_mut(|all| all.set(path, version)) {
        forget_evicted_path(&evicted);
    }
}

pub(crate) fn version(path: &std::path::Path) -> u64 {
    VERSIONS.with_borrow_mut(|all| all.get(path))
}

/// The picture file at `path` on this computer, read and decoded off the main
/// thread.
#[cfg(not(target_arch = "wasm32"))]
pub fn file(path: std::path::PathBuf) -> ImageSource {
    let path = (version(&path), path);
    ImageSource::Custom(Arc::new(move |window, cx| {
        shown::<DecodedFile>(&path, window, cx)
    }))
}

#[cfg(not(target_arch = "wasm32"))]
enum DecodedFile {}

#[cfg(not(target_arch = "wasm32"))]
impl Asset for DecodedFile {
    type Source = (u64, std::path::PathBuf);
    type Output = Decoding;

    fn load(
        (_, path): (u64, std::path::PathBuf),
        cx: &mut App,
    ) -> impl Future<Output = Decoding> + Send + 'static {
        let svg = cx.svg_renderer();
        async move {
            logged(
                async {
                    let bytes = loft_docs::pictures::read(&path)?;
                    let Some(format) = crate::host::image_format(&path, &bytes) else {
                        anyhow::bail!("not a picture");
                    };
                    let (picture, _) = check(format, bytes, MAX_PIXELS)?;
                    decode(&picture, svg).await
                }
                .await,
            )
        }
    }
}

/// The first frame of the picture in this file as a PNG, at most `side` pixels
/// a side. It reads and decodes: not for the main thread.
#[cfg(not(target_arch = "wasm32"))]
pub async fn small_png(path: &std::path::Path, side: u32) -> anyhow::Result<Vec<u8>> {
    let bytes = loft_docs::pictures::read(path)?;
    let kind = crate::host::image_format(path, &bytes).and_then(kind);
    let kind = kind.ok_or_else(|| anyhow::anyhow!("not a picture"))?;
    loft_docs::pictures::check(kind, &bytes, MAX_PIXELS)?;
    let pixels = if kind == PictureKind::Svg {
        let drawing = aere_reader::draw(bytes).await?;
        image::RgbaImage::from_raw(drawing.width, drawing.height, drawing.rgba)
    } else {
        let frames = loft_docs::pictures::decode(kind, &bytes, MAX_PIXELS)?;
        frames.into_iter().next().map(image::Frame::into_buffer)
    };
    let pixels = pixels.ok_or_else(|| anyhow::anyhow!("the picture is empty"))?;
    let small = if pixels.width().max(pixels.height()) > side {
        image::DynamicImage::from(pixels).thumbnail(side, side)
    } else {
        pixels.into()
    };
    let mut png = std::io::Cursor::new(Vec::new());
    small.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

/// The pictures that are decoded, by GPUI's number for them.
#[derive(Default)]
struct Kept {
    pictures: HashMap<usize, KeptPicture>,
    bytes: usize,
}

impl gpui_kit::Global for Kept {}

struct KeptPicture {
    image: Arc<RenderImage>,
    bytes: usize,
    drawn: Instant,
    /// Take it out of GPUI's own keeping, which never lets go of one.
    forget: Box<dyn Fn(&mut App)>,
}

impl Kept {
    /// The pictures to let go so that the rest takes at most `most` bytes.
    fn too_much(&mut self, most: usize, now: Instant) -> Vec<KeptPicture> {
        let mut old: Vec<(Instant, usize)> = self
            .pictures
            .iter()
            .filter(|(_, picture)| now.duration_since(picture.drawn) > ON_SCREEN)
            .map(|(id, picture)| (picture.drawn, *id))
            .collect();
        old.sort_unstable();
        let mut gone = Vec::new();
        for (_, id) in old {
            if self.bytes <= most {
                break;
            }
            if let Some(picture) = self.pictures.remove(&id) {
                self.bytes -= picture.bytes;
                gone.push(picture);
            }
        }
        gone
    }
}

/// A picture to draw now, once it is decoded.
fn shown<A: Asset<Output = Decoding>>(
    source: &A::Source,
    window: &mut Window,
    cx: &mut App,
) -> Option<Decoding>
where
    A::Source: TrackedSource,
{
    let picture = window.use_asset::<A>(source, cx)?;
    let Ok(image) = &picture else {
        return Some(picture);
    };
    let now = Instant::now();
    let kept = cx.default_global::<Kept>();
    if let Some(known) = kept.pictures.get_mut(&image.id.0) {
        known.drawn = now;
        return Some(picture);
    }
    let bytes = (0..image.frame_count())
        .filter_map(|frame| Some(image.as_bytes(frame)?.len()))
        .sum();
    let source = source.clone();
    let tracked = source.tracked_path();
    if let Some(path) = tracked.clone() {
        VERSIONS.with_borrow_mut(|all| all.mark_active(path));
    }
    kept.bytes += bytes;
    kept.pictures.insert(
        image.id.0,
        KeptPicture {
            image: image.clone(),
            bytes,
            drawn: now,
            forget: Box::new(move |cx| {
                cx.remove_asset::<A>(&source);
                if let Some(path) = &tracked {
                    unmark_active_path(path);
                }
            }),
        },
    );
    let gone = kept.too_much(MAX_KEPT, now);
    if !gone.is_empty() {
        // One of them may stand in a window that wasn't drawn for a while.
        cx.defer(|cx| cx.refresh_windows());
    }
    for old in gone {
        (old.forget)(cx);
        cx.drop_image(old.image, Some(window));
    }
    Some(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_keeps_the_pictures_that_can_be_shown() {
        let small = {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(3, 3)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            png.into_inner()
        };
        let svg = b"<svg/>";
        let names: Vec<String> = (0..200).map(|n| n.to_string()).collect();
        let mut pictures = vec![("small", ImageFormat::Png, small.as_slice())];
        pictures.extend(
            names
                .iter()
                .map(|name| (name.as_str(), ImageFormat::Svg, svg.as_slice())),
        );
        pictures.push(("broken", ImageFormat::Png, b"no picture"));
        pictures.push(("last", ImageFormat::Png, small.as_slice()));
        let kept = of_document(pictures.into_iter());
        // An SVG counts as four million pixels. The small one takes the room
        // of one of them.
        assert_eq!(kept.len(), 126);
        assert!(kept.contains_key("small") && kept.contains_key("last"));
        assert!(!kept.contains_key("broken"));
    }

    #[test]
    fn a_drawing_is_shown_in_its_own_size() {
        let svg = || SvgRenderer::new(Arc::new(()));
        let colours = [[255, 0, 0, 255], [0, 0, 255, 255]];
        let drawing = |sharpness| aere_reader::Drawing {
            width: 6,
            height: 2,
            sharpness,
            rgba: colours.concat().repeat(6),
        };
        for sharpness in [1, 2] {
            let image = sharp(drawing(sharpness), svg()).unwrap();
            assert_eq!(image.size(0).width.0, 6);
            let pixels = image.as_bytes(0).unwrap();
            // Blue first.
            assert_eq!(pixels[..8], [0, 0, 255, 255, 255, 0, 0, 255]);
            assert_eq!(pixels, &pixels[..8].repeat(6)[..]);
        }
    }

    #[test]
    fn the_pictures_not_drawn_for_longest_are_let_go() {
        let now = Instant::now() + Duration::from_secs(100);
        let mut kept = Kept::default();
        for (id, seconds) in [(1, 60), (2, 90), (3, 1), (4, 30)] {
            kept.bytes += 10;
            kept.pictures.insert(
                id,
                KeptPicture {
                    image: Arc::new(RenderImage::new(Vec::new())),
                    bytes: 10,
                    drawn: now - Duration::from_secs(seconds),
                    forget: Box::new(|_| {}),
                },
            );
        }
        assert!(kept.too_much(40, now).is_empty());
        assert_eq!(kept.too_much(25, now).len(), 2);
        assert!(kept.pictures.contains_key(&3) && kept.pictures.contains_key(&4));
        // What is on screen stays.
        assert_eq!(kept.too_much(0, now).len(), 1);
        assert_eq!((kept.bytes, kept.pictures.len()), (10, 1));
    }

    #[test]
    fn version_table_bounds_memory_without_evicting_active_or_hot_paths() {
        let mut table = VersionTable::default();
        let zero = std::path::PathBuf::from("/tmp/zero.png");
        assert!(table.set(&zero, 0).is_none());
        assert!(table.entries.is_empty());

        let active = std::path::PathBuf::from("/tmp/active.png");
        table.set(&active, 42);
        table.mark_active(active.clone());

        let hot = std::path::PathBuf::from("/tmp/hot.png");
        table.set(&hot, 7);

        let cold = std::path::PathBuf::from("/tmp/cold.png");
        table.set(&cold, 3);

        for i in 0..MAX_VERSIONS {
            // Keep `hot` touched as a visible picture would be on paint.
            assert_eq!(table.get(&hot), 7);
            let p = std::path::PathBuf::from(format!("/tmp/other-{i}.png"));
            let _ = table.set(&p, (i as u64) + 1);
        }
        assert!(table.entries.len() <= MAX_VERSIONS);
        // Active decoded path and hot visible path stay intact; cold path was evicted.
        assert_eq!(table.get(&active), 42);
        assert_eq!(table.get(&hot), 7);
        assert_eq!(table.get(&cold), 0);
        // Unmarking active cleans up cleanly.
        assert!(table.unmark_active(&active).is_empty());
        assert!(!table.active.contains_key(&active));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nothing_on_another_computer_is_opened_by_itself() {
        let path = |raw| crate::items::local_image_path(raw, "/w");
        assert!(path("https://example.com/a.png").is_none());
        assert!(path("sub/a.png").is_some());
        #[cfg(windows)]
        for raw in [
            r"\\computer\share\a.png",
            "//computer/share/a.png",
            r"file://\\computer\share\a.png",
            r"\\?\UNC\computer\share\a.png",
            r"\\.\pipe\a.png",
        ] {
            assert!(path(raw).is_none(), "{raw}");
            let there = crate::items::local_image_path("a.png", r"\\computer\share\w");
            assert!(there.is_some());
        }
    }
}
