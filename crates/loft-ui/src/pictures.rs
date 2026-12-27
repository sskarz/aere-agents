//! Pictures from agents, repositories, documents and other computers, looked
//! over and bounded ([`loft_docs::pictures`]) before and while they are
//! decoded. Everything that shows such a picture holds a [`SafeImage`] or gets
//! it from [`file`]; only the app's own pictures go to GPUI as they are.

use gpui_kit::{
    App, Asset, Image, ImageCacheError, ImageFormat, ImageSource, RenderImage, SvgRenderer,
};
use loft_docs::pictures::PictureKind;
use std::collections::HashMap;
use std::sync::Arc;

/// The most pixels the pictures of one document may decode to together (2 GB).
/// The ones past it are left out.
const MAX_DOCUMENT_PIXELS: u64 = 500_000_000;

/// A picture that was looked over. Draw it with `img(picture)`: it is decoded
/// off the main thread, and animations play.
#[derive(Clone)]
pub struct SafeImage(Arc<Image>);

impl SafeImage {
    /// `None` if the picture can't be shown.
    pub fn new(format: ImageFormat, bytes: Vec<u8>) -> Option<Self> {
        match check(format, bytes) {
            Ok((image, _)) => Some(image),
            Err(err) => {
                tracing::warn!("a picture isn't shown: {err:#}");
                None
            }
        }
    }

    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }

    /// To put on the clipboard.
    pub fn image(&self) -> &Image {
        &self.0
    }
}

impl From<SafeImage> for ImageSource {
    fn from(picture: SafeImage) -> Self {
        ImageSource::Custom(Arc::new(move |window, cx| {
            window.use_asset::<Decoded>(&picture.0, cx)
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
            let (image, pixels) = check(format, bytes.to_vec()).ok()?;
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
fn check(format: ImageFormat, bytes: Vec<u8>) -> anyhow::Result<(SafeImage, u64)> {
    let Some(kind) = kind(format) else {
        anyhow::bail!("this kind of picture isn't shown");
    };
    let checked = loft_docs::pictures::check(kind, bytes)?;
    let image = Image::from_bytes(format, checked.bytes);
    Ok((SafeImage(Arc::new(image)), checked.pixels))
}

fn decode(image: &Image, svg: SvgRenderer) -> anyhow::Result<Arc<RenderImage>> {
    let frames =
        kind(image.format()).and_then(|kind| loft_docs::pictures::frames(kind, image.bytes()));
    let Some(mut frames) = frames else {
        return image.to_image_data(svg);
    };
    anyhow::ensure!(!frames.is_empty(), "no frame can be read");
    // GPUI draws BGRA.
    for frame in &mut frames {
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    Ok(Arc::new(RenderImage::new(frames)))
}

type Decoding = Result<Arc<RenderImage>, ImageCacheError>;

fn logged(picture: anyhow::Result<Arc<RenderImage>>) -> Decoding {
    picture.map_err(|err| {
        tracing::warn!("a picture isn't shown: {err:#}");
        err.into()
    })
}

enum Decoded {}

impl Asset for Decoded {
    type Source = Arc<Image>;
    type Output = Decoding;

    fn load(image: Arc<Image>, cx: &mut App) -> impl Future<Output = Decoding> + Send + 'static {
        let svg = cx.svg_renderer();
        async move { logged(decode(&image, svg)) }
    }
}

/// The picture file at `path` on this computer, read and decoded off the main
/// thread.
#[cfg(not(target_arch = "wasm32"))]
pub fn file(path: std::path::PathBuf) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        window.use_asset::<DecodedFile>(&path, cx)
    }))
}

#[cfg(not(target_arch = "wasm32"))]
enum DecodedFile {}

#[cfg(not(target_arch = "wasm32"))]
impl Asset for DecodedFile {
    type Source = std::path::PathBuf;
    type Output = Decoding;

    fn load(
        path: std::path::PathBuf,
        cx: &mut App,
    ) -> impl Future<Output = Decoding> + Send + 'static {
        let svg = cx.svg_renderer();
        async move {
            logged((|| {
                let bytes = loft_docs::pictures::read(&path)?;
                let Some(format) = crate::host::image_format(&path, &bytes) else {
                    anyhow::bail!("not a picture");
                };
                decode(&check(format, bytes)?.0.0, svg)
            })())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_keeps_the_pictures_that_can_be_shown() {
        let svg = |side: u32| format!(r#"<svg width="{side}" height="{side}"/>"#).into_bytes();
        let (small, large) = (svg(10), svg(8_000));
        let names: Vec<String> = (0..10).map(|n| n.to_string()).collect();
        let mut pictures = vec![("small", ImageFormat::Svg, small.as_slice())];
        pictures.extend(
            names
                .iter()
                .map(|name| (name.as_str(), ImageFormat::Svg, large.as_slice())),
        );
        pictures.push(("broken", ImageFormat::Png, b"no picture"));
        pictures.push(("last", ImageFormat::Svg, small.as_slice()));
        let kept = of_document(pictures.into_iter());
        // Seven of 64 million pixels fit, and the small ones.
        assert_eq!(kept.len(), 9);
        assert!(kept.contains_key("small") && kept.contains_key("last"));
        assert!(!kept.contains_key("broken"));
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
