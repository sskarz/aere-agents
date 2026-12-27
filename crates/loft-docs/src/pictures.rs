//! Looks a picture over before anything decodes it.
//!
//! Pictures come from agents, repositories, documents and other computers. The
//! decoders behind the window allocate by what a file says about itself, and
//! the one for SVG follows the links in it. So the size a picture would take is
//! worked out from its headers first, and an SVG keeps only what it brings with
//! it. Nothing is decoded here: what comes back is the file, sometimes changed,
//! ready for the usual decoder.

use std::io::{Cursor, Read as _};
use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, ensure};
use image::{AnimationDecoder as _, ImageDecoder as _};

/// The most pixels one picture may have. The biggest phone cameras stay below
/// it by a little, and 100 million take 400 MB decoded.
pub const MAX_PIXELS: u64 = 100_000_000;
/// The most memory a still picture's decoder may fill (16 bits a channel, or
/// floats, take more than four bytes a pixel).
const MAX_DECODED: u64 = 800_000_000;
/// The most pixels all the frames of one animation may have together. Frames
/// past it are left out: 256 MB decoded.
pub const MAX_ANIMATION_PIXELS: u64 = 64_000_000;
/// The most frames kept of one animation.
const MAX_FRAMES: usize = 4_000;
/// The biggest picture file that is read.
pub const MAX_PICTURE_BYTES: u64 = 100 * 1024 * 1024;
/// The biggest SVG that is read, and the most elements in one.
const MAX_SVG_BYTES: usize = 16 * 1024 * 1024;
const MAX_SVG_NODES: u32 = 500_000;
/// GPUI draws an SVG at most this many pixels wide and high.
const SVG_SIDE: f64 = 8192.;
/// Each level of an SVG may need a canvas of its own.
const MAX_SVG_CANVASES: u64 = 512_000_000;
/// SVGs inside SVGs, so deep.
const MAX_SVG_INSIDE: usize = 3;

/// A picture's format, as far as decoding it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    Tiff,
    Ico,
    Svg,
}

/// A picture that was looked over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub bytes: Vec<u8>,
    /// About how many pixels it decodes to, all frames together.
    pub pixels: u64,
}

/// Look `bytes` over. An error says why the picture can't be shown.
pub fn check(kind: PictureKind, bytes: Vec<u8>) -> anyhow::Result<Checked> {
    ensure!(
        bytes.len() as u64 <= MAX_PICTURE_BYTES,
        "the picture's file is too large"
    );
    let still = |format| still_pixels(format, &bytes);
    let pixels = match kind {
        PictureKind::Png => still(image::ImageFormat::Png)?,
        PictureKind::Jpeg => still(image::ImageFormat::Jpeg)?,
        PictureKind::Webp => still(image::ImageFormat::WebP)?,
        PictureKind::Bmp => still(image::ImageFormat::Bmp)?,
        PictureKind::Tiff => still(image::ImageFormat::Tiff)?,
        PictureKind::Ico => still(image::ImageFormat::Ico)?,
        PictureKind::Gif => gif_pixels(&bytes)?,
        PictureKind::Svg => {
            let text = String::from_utf8(bytes).context("the SVG isn't text")?;
            let (text, pixels) = svg(text, 0)?;
            return Ok(Checked {
                bytes: text.into_bytes(),
                pixels,
            });
        }
    };
    Ok(Checked { bytes, pixels })
}

/// Read the picture file at `path`: an ordinary file, and not a huge one.
pub fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    // Asked before opening: opening a pipe waits for its other end.
    ensure!(
        std::fs::metadata(path)?.is_file(),
        "not an ordinary file: {}",
        path.display()
    );
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_PICTURE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_PICTURE_BYTES,
        "the picture's file is too large"
    );
    Ok(bytes)
}

/// The pixels of a picture that stands still, by the decoder that will draw it.
fn still_pixels(format: image::ImageFormat, bytes: &[u8]) -> anyhow::Result<u64> {
    let decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .context("reading the picture's header")?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    ensure!(
        pixels <= MAX_PIXELS && decoder.total_bytes() <= MAX_DECODED,
        "the picture is too large to show ({width} × {height})"
    );
    Ok(pixels)
}

/// The frames of an animated GIF or WebP, as many as fit, in RGBA. `None` for
/// a picture that stands still. The first frame that can't be read ends it: the
/// decoder may answer with the same error for ever.
pub fn frames(kind: PictureKind, bytes: &[u8]) -> Option<Vec<image::Frame>> {
    let bytes = Cursor::new(bytes);
    let frames = match kind {
        PictureKind::Gif => image::codecs::gif::GifDecoder::new(bytes)
            .ok()?
            .into_frames(),
        PictureKind::Webp => {
            let decoder = image::codecs::webp::WebPDecoder::new(bytes).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder.into_frames()
        }
        _ => return None,
    };
    Some(frames_that_fit(frames, MAX_ANIMATION_PIXELS, MAX_FRAMES))
}

fn frames_that_fit(
    frames: impl Iterator<Item = image::ImageResult<image::Frame>>,
    most_pixels: u64,
    most_frames: usize,
) -> Vec<image::Frame> {
    let mut left = most_pixels;
    let mut kept = Vec::new();
    for frame in frames.take(most_frames) {
        let Ok(frame) = frame else { break };
        let (width, height) = frame.buffer().dimensions();
        match left.checked_sub(u64::from(width) * u64::from(height)) {
            Some(rest) => left = rest,
            // One is always shown.
            None if kept.is_empty() => left = 0,
            None => break,
        }
        kept.push(frame);
    }
    kept
}

/// About how many pixels a GIF's frames take together, as many as fit: walks
/// its blocks without unpacking any. Every frame is kept in memory as large as
/// the whole picture.
fn gif_pixels(bytes: &[u8]) -> anyhow::Result<u64> {
    let cut = "the GIF ends too early";
    let u16_at = |at: usize| -> Option<u64> {
        let pair = bytes.get(at..at + 2)?;
        Some(u64::from(u16::from_le_bytes([pair[0], pair[1]])))
    };
    // The bytes a colour table takes, from the flags that announce it.
    let table = |flags: u8| match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 7) + 1),
    };
    // Past a chain of sub-blocks, each led by its length, ended by a 0.
    let skip_chain = |mut at: usize| -> Option<usize> {
        loop {
            let len = usize::from(*bytes.get(at)?);
            at += 1 + len;
            if len == 0 {
                return Some(at);
            }
        }
    };
    ensure!(bytes.starts_with(b"GIF8"), "not a GIF");
    let canvas = u16_at(6).context(cut)? * u16_at(8).context(cut)?;
    ensure!(
        canvas <= MAX_ANIMATION_PIXELS,
        "the GIF is too large to show"
    );
    let mut at = Some(13 + table(*bytes.get(10).context(cut)?));
    let mut pixels = canvas;
    let mut frames = 0;
    while pixels < MAX_ANIMATION_PIXELS
        && let Some(here) = at
    {
        at = match bytes.get(here) {
            Some(0x21) => skip_chain(here + 2),
            Some(0x2c) => {
                frames += 1;
                pixels = pixels.max(canvas * frames);
                // The colour table, one byte for the code size, then the data.
                bytes
                    .get(here + 9)
                    .and_then(|flags| skip_chain(here + 10 + table(*flags) + 1))
            }
            _ => None,
        };
    }
    Ok(pixels.min(MAX_ANIMATION_PIXELS))
}

/// Take out of an SVG what points outside it. Gives the text and the pixels it
/// is drawn with.
fn svg(text: String, inside: usize) -> anyhow::Result<(String, u64)> {
    ensure!(text.len() <= MAX_SVG_BYTES, "the SVG is too large to show");
    let (links, pixels) = look_at_svg(&text, inside)?;
    if links.is_empty() {
        return Ok((text, pixels));
    }
    let mut kept = text;
    for link in links.into_iter().rev() {
        kept.replace_range(link, "");
    }
    // Read again: only a text in which nothing is left goes on.
    let (links, pixels) = look_at_svg(&kept, inside)?;
    ensure!(links.is_empty(), "the SVG points outside itself");
    Ok((kept, pixels))
}

/// Where the links are, as bytes of `text` in order, that lead out of the SVG
/// or to a picture in it that can't be shown, and the pixels it is drawn with.
/// Refuses one that would need too much for the canvases of its levels.
fn look_at_svg(text: &str, inside: usize) -> anyhow::Result<(Vec<Range<usize>>, u64)> {
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: MAX_SVG_NODES,
            ..Default::default()
        },
    )
    .context("the SVG can't be read")?;

    let mut links = Vec::new();
    // How deep each node is, by its number; a parent comes before its children.
    let mut depths: Vec<u64> = Vec::new();
    for node in doc.descendants() {
        let above = node
            .parent()
            .map_or(0, |parent| depths[parent.id().get_usize()]);
        depths.resize(node.id().get_usize(), 0);
        depths.push(above + 1);
        links.extend(
            node.attributes()
                .filter(|attribute| {
                    attribute.name() == "href"
                        && !attribute.value().is_empty()
                        && !link_stays(attribute.value(), inside)
                })
                .map(|attribute| attribute.range_value()),
        );
    }
    // An entity used twice names the same bytes twice.
    links.sort_by_key(|link| (link.start, link.end));
    links.dedup();
    ensure!(
        links.windows(2).all(|pair| pair[0].end <= pair[1].start),
        "the SVG can't be read"
    );

    let (width, height) = svg_size(doc.root_element());
    let scale = (SVG_SIDE / width).min(SVG_SIDE / height).min(1.);
    let pixels = (width * scale).ceil().max(1.) * (height * scale).ceil().max(1.);
    let pixels = pixels as u64;
    let levels = depths.iter().copied().max().unwrap_or(1);
    ensure!(
        pixels * levels <= MAX_SVG_CANVASES,
        "the SVG is too large to show"
    );
    Ok((links, pixels))
}

/// Whether a link leads to something the SVG brings with it.
fn link_stays(link: &str, inside: usize) -> bool {
    if let Some(id) = link.strip_prefix('#') {
        // Some readers take what isn't an element's name for a file's.
        return !id.is_empty() && !id.contains(['/', '\\', ':']);
    }
    let Ok(url) = data_url::DataUrl::process(link) else {
        return false;
    };
    let Ok((bytes, _)) = url.decode_to_vec() else {
        return false;
    };
    let kind = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => PictureKind::Png,
        [0xff, 0xd8, 0xff, ..] => PictureKind::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => PictureKind::Gif,
        [b'R', b'I', b'F', b'F', ..] => PictureKind::Webp,
        _ => {
            // An SVG in an SVG has to be fine as it is.
            return inside < MAX_SVG_INSIDE
                && String::from_utf8(bytes).is_ok_and(|text| {
                    svg(text.clone(), inside + 1).is_ok_and(|(kept, _)| kept == text)
                });
        }
    };
    check(kind, bytes).is_ok()
}

/// An SVG's size in pixels: its width and height, else its view box's. What
/// can't be made out counts as the largest there is.
fn svg_size(root: roxmltree::Node<'_, '_>) -> (f64, f64) {
    let view: Vec<f64> = root
        .attribute("viewBox")
        .unwrap_or_default()
        .split([' ', ',', '\t', '\n', '\r'])
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect();
    let view = match view[..] {
        [_, _, w, h] if w > 0. && h > 0. && w.is_finite() && h.is_finite() => Some((w, h)),
        _ => None,
    };
    let side = |name: &str, view: Option<f64>| -> f64 {
        let given = root.attribute(name).map(str::trim);
        let length = match given {
            None => view,
            Some(text) => match text.strip_suffix('%') {
                Some(part) => part
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .map(|part| view.unwrap_or(100.) * part / 100.),
                None => pixels_of(text),
            },
        };
        // An SVG that says nothing at all is drawn 100 by 100.
        let length = length.unwrap_or(if given.is_none() { 100. } else { SVG_SIDE });
        if length.is_finite() && length > 0. {
            length
        } else {
            SVG_SIDE
        }
    };
    (
        side("width", view.map(|(w, _)| w)),
        side("height", view.map(|(_, h)| h)),
    )
}

/// A length such as `12`, `3.5cm` or `2em` in pixels.
fn pixels_of(length: &str) -> Option<f64> {
    let unit = length.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    // `1e3` has an exponent, `1em` a unit.
    let (number, scale) = match unit {
        "" => (length, 1.),
        "px" => (length.strip_suffix("px")?, 1.),
        "pt" => (length.strip_suffix("pt")?, 4. / 3.),
        "pc" => (length.strip_suffix("pc")?, 16.),
        "mm" => (length.strip_suffix("mm")?, 96. / 25.4),
        "cm" => (length.strip_suffix("cm")?, 96. / 2.54),
        "in" => (length.strip_suffix("in")?, 96.),
        "em" | "ex" => (&length[..length.len() - 2], 16.),
        _ => (length, 1.),
    };
    Some(number.trim().parse::<f64>().ok()? * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(width, height)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// A header with another width and height written into it.
    fn with_u32s(mut bytes: Vec<u8>, at: usize, sides: [[u8; 4]; 2]) -> Vec<u8> {
        bytes[at..at + 4].copy_from_slice(&sides[0]);
        bytes[at + 4..at + 8].copy_from_slice(&sides[1]);
        bytes
    }

    fn base64(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for three in bytes.chunks(3) {
            let mut word = [0; 4];
            word[1..=three.len()].copy_from_slice(three);
            let word = u32::from_be_bytes(word);
            for digit in 0..4 {
                if digit > three.len() {
                    out.push('=');
                } else {
                    out.push(DIGITS[(word >> (18 - 6 * digit)) as usize & 63] as char);
                }
            }
        }
        out
    }

    /// A GIF of `frames` one-colour frames.
    fn gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        out.extend(width.to_le_bytes());
        out.extend(height.to_le_bytes());
        out.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        for _ in 0..frames {
            out.extend([0x21, 0xf9, 4, 0, 1, 0, 0, 0]);
            out.push(0x2c);
            out.extend([0; 4]);
            out.extend(1u16.to_le_bytes());
            out.extend(1u16.to_le_bytes());
            out.extend([0, 2, 2, 0x44, 1, 0]);
        }
        out.push(0x3b);
        out
    }

    fn svg_text(svg: &str) -> anyhow::Result<String> {
        check(PictureKind::Svg, svg.as_bytes().to_vec())
            .map(|checked| String::from_utf8(checked.bytes).unwrap())
    }

    #[test]
    fn an_ordinary_picture_comes_back_as_it_was() {
        let bytes = png(30, 20);
        let checked = check(PictureKind::Png, bytes.clone()).unwrap();
        assert_eq!(checked, Checked { bytes, pixels: 600 });
        for (kind, format) in [
            (PictureKind::Bmp, image::ImageFormat::Bmp),
            (PictureKind::Ico, image::ImageFormat::Ico),
            (PictureKind::Tiff, image::ImageFormat::Tiff),
            (PictureKind::Webp, image::ImageFormat::WebP),
        ] {
            let mut out = Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(30, 20)
                .write_to(&mut out, format)
                .unwrap();
            assert_eq!(
                check(kind, out.into_inner()).unwrap().pixels,
                600,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_picture_that_says_it_is_huge_is_refused() {
        // A BMP has no checksum to get right.
        let bmp = {
            let mut out = Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(4, 4)
                .write_to(&mut out, image::ImageFormat::Bmp)
                .unwrap();
            out.into_inner()
        };
        let side = |side: u32| [side.to_le_bytes(), side.to_le_bytes()];
        assert!(check(PictureKind::Bmp, with_u32s(bmp.clone(), 18, side(9_000))).is_ok());
        assert!(check(PictureKind::Bmp, with_u32s(bmp, 18, side(30_000))).is_err());
    }

    #[test]
    fn an_animation_keeps_the_frames_that_fit() {
        let pixels = |bytes| check(PictureKind::Gif, bytes).unwrap().pixels;
        assert_eq!(pixels(gif(1000, 1000, 5)), 5_000_000);
        assert_eq!(pixels(gif(1000, 1000, 500)), MAX_ANIMATION_PIXELS);
        assert!(check(PictureKind::Gif, gif(60_000, 60_000, 1)).is_err());

        let few = frames(PictureKind::Gif, &gif(100, 100, 5)).unwrap();
        assert_eq!(few.len(), 5);
        assert_eq!(few[4].buffer().dimensions(), (100, 100));

        let kept = |most_pixels, most_frames| {
            let whole = gif(100, 100, 5);
            let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(whole)).unwrap();
            frames_that_fit(decoder.into_frames(), most_pixels, most_frames).len()
        };
        assert_eq!(kept(50_000, 10), 5);
        assert_eq!(kept(49_999, 10), 4);
        assert_eq!(kept(1, 10), 1);
        assert_eq!(kept(50_000, 3), 3);
    }

    #[test]
    fn a_broken_animation_ends_at_its_first_broken_frame() {
        let whole = gif(10, 10, 3);
        for end in 0..whole.len() {
            let _ = check(PictureKind::Gif, whole[..end].to_vec());
            let _ = frames(PictureKind::Gif, &whole[..end]);
        }
        // Where the second frame starts: an unknown block, an unknown note, a
        // code size that can't be.
        for (at, byte) in [(42, 7), (43, 7), (60, 12)] {
            let mut bytes = whole.clone();
            bytes[at] = byte;
            let kept = frames(PictureKind::Gif, &bytes).unwrap();
            assert_eq!(kept.len(), 1, "{byte} at {at}");
        }
    }

    #[test]
    fn an_svg_keeps_what_it_brings_with_it() {
        let png = base64(&png(3, 3));
        let inner = base64(br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#);
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="10">
            <defs><g id="a"/><filter id="f"><feImage href="#a"/></filter></defs><use xlink:href="#a"/>
            <image href="data:image/png;base64,{png}"/><image href="data:image/svg+xml;base64,{inner}"/></svg>"##
        );
        assert_eq!(svg_text(&svg).unwrap(), svg);
        let checked = check(PictureKind::Svg, svg.into_bytes()).unwrap();
        assert_eq!(checked.pixels, 200);
    }

    #[test]
    fn links_out_of_an_svg_are_emptied() {
        for link in [
            "/tmp/a.png",
            "a.png",
            "../a.png",
            "file:///tmp/a.png",
            "https://example.com/a.png",
            r"\\computer\share\a.png",
            "#",
            "#/../a.png",
            r"#\..\a.png",
            "&#x2f;tmp/a.png",
            "data:image/png;base64,AAAA",
        ] {
            for name in ["href", "xlink:href"] {
                let with = |link: &str| {
                    format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image {name}="{link}"/></svg>"#
                    )
                };
                assert_eq!(svg_text(&with(link)).unwrap(), with(""), "{link}");
            }
        }
    }

    #[test]
    fn links_made_of_entities_are_emptied_or_the_svg_refused() {
        for (entity, body) in [
            ("/tmp/a.png", r#"<image href="&e;"/>"#),
            ("<image href='/tmp/a.png'/>", "&e;&e;"),
            ("a.png", r#"<image href="/tmp/&e;"/><image href="&e;"/>"#),
        ] {
            let svg = format!(
                r#"<!DOCTYPE svg [<!ENTITY e "{entity}">]><svg xmlns="http://www.w3.org/2000/svg">{body}</svg>"#
            );
            if let Ok(kept) = svg_text(&svg) {
                let doc = roxmltree::Document::parse_with_options(
                    &kept,
                    roxmltree::ParsingOptions {
                        allow_dtd: true,
                        ..Default::default()
                    },
                )
                .unwrap();
                for node in doc.descendants() {
                    assert_eq!(node.attribute("href").unwrap_or_default(), "", "{kept}");
                }
            }
        }
    }

    #[test]
    fn an_svg_that_needs_too_much_is_refused() {
        let nested = |side: &str, levels: usize| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}">{}{}</svg>"#,
                "<g>".repeat(levels),
                "</g>".repeat(levels)
            )
        };
        assert!(svg_text(&nested("1000", 200)).is_ok());
        assert!(svg_text(&nested("1e9", 2)).is_ok());
        assert!(svg_text(&nested("1e9", 20)).is_err());
        assert!(svg_text(&nested("999cm", 20)).is_err());
        assert!(svg_text(&nested("a lot", 20)).is_err());
        // Packed ones aren't text.
        assert!(check(PictureKind::Svg, vec![0x1f, 0x8b, 8, 0]).is_err());
    }

    #[test]
    fn sizes_are_read_as_they_are_drawn() {
        for (attributes, size) in [
            (r#"width="20" height="10px""#, (20., 10.)),
            (r#"viewBox="0 0 30,40""#, (30., 40.)),
            (r#"viewBox="0 0 30 40" width="50%""#, (15., 40.)),
            (r#"width="1in" height="2em""#, (96., 32.)),
            ("", (100., 100.)),
            (r#"width="-4" height="NaN""#, (SVG_SIDE, SVG_SIDE)),
        ] {
            let text = format!("<svg {attributes}/>");
            let doc = roxmltree::Document::parse(&text).unwrap();
            assert_eq!(svg_size(doc.root_element()), size, "{attributes}");
        }
    }

    #[test]
    fn only_ordinary_files_are_read() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(read(&file).unwrap(), b"abc");
        assert!(read(folder.path()).is_err());
        assert!(read(&folder.path().join("none.png")).is_err());
        #[cfg(unix)]
        assert!(read(Path::new("/dev/zero")).is_err());
    }
}
