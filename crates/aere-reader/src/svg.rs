//! Draws an SVG that can come from anyone.
//!
//! An SVG is closer to a program than to a picture: a few hundred bytes can name each other in a circle or ask for a canvas a thousand
//! times. So it is drawn where documents are read. It gets nothing that isn't in it: links to files and to the web lead nowhere.

use std::sync::{Arc, LazyLock};

use anyhow::Context as _;
use loft_docs::pictures::{self, PictureKind};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, fontdb};
use serde::{Deserialize, Serialize};

/// The widest and highest drawn: some graphics cards take no more.
const MAX_SIDE: f32 = 8192.;
/// The most pixels drawn: 64 MB.
const MAX_PIXELS: f32 = 16_000_000.;
/// Drawn at twice its size, for sharp screens, if that takes at most so many pixels.
const MAX_SHARP: f32 = 8_000_000.;

/// A drawn SVG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Drawing {
    /// In pixels.
    pub width: u32,
    pub height: u32,
    /// How many of them stand for one of the SVG's own: 2, or 1 for a large one.
    pub sharpness: u32,
    /// Four bytes a pixel: red, green, blue, alpha.
    #[serde(with = "serde_bytes")]
    pub rgba: Vec<u8>,
}

pub(crate) fn draw(svg: &[u8]) -> anyhow::Result<Drawing> {
    draw_with(svg, &options())
}

/// Draw an SVG that is no larger than it looks, and neither is one inside it.
pub(crate) fn draw_plain(svg: &[u8]) -> anyhow::Result<Drawing> {
    anyhow::ensure!(is_plain(svg), "this SVG isn't drawn in a browser");
    let mut options = options();
    let resolve = usvg::ImageHrefResolver::default_data_resolver();
    options.image_href_resolver.resolve_data = Box::new(move |mime, data, options| {
        is_plain(&data)
            .then(|| resolve(mime, data, options))
            .flatten()
            .filter(is_small)
    });
    draw_with(svg, &options)
}

/// Not compressed, and without entities: one can stand for a lot of text.
fn is_plain(svg: &[u8]) -> bool {
    !svg.starts_with(&[0x1f, 0x8b]) && !svg.windows(8).any(|text| text == b"<!ENTITY")
}

/// Whether a picture in an SVG is no larger than one drawn from it.
fn is_small(picture: &usvg::ImageKind) -> bool {
    let (kind, bytes) = match picture {
        usvg::ImageKind::PNG(bytes) => (PictureKind::Png, bytes),
        usvg::ImageKind::JPEG(bytes) => (PictureKind::Jpeg, bytes),
        usvg::ImageKind::GIF(bytes) => (PictureKind::Gif, bytes),
        usvg::ImageKind::WEBP(bytes) => (PictureKind::Webp, bytes),
        usvg::ImageKind::SVG(_) => return true,
    };
    pictures::check(kind, bytes, u64::MAX).is_ok_and(|pixels| pixels <= MAX_PIXELS as u64)
}

fn draw_with(svg: &[u8], options: &usvg::Options) -> anyhow::Result<Drawing> {
    let tree = usvg::Tree::from_data(svg, options).context("the SVG can't be read")?;
    let (width, height) = (tree.size().width(), tree.size().height());
    let sharpness = if width * height * 4. <= MAX_SHARP && width.max(height) * 2. <= MAX_SIDE {
        2
    } else {
        1
    };
    let scale = (sharpness as f32)
        .min(MAX_SIDE / width)
        .min(MAX_SIDE / height)
        .min((MAX_PIXELS / (width * height)).sqrt());
    let side = |length: f32| ((length * scale).round() as u32).max(1);
    let mut pixels = Pixmap::new(side(width), side(height)).context("the SVG has no size")?;
    let scale = Transform::from_scale(
        pixels.width() as f32 / width,
        pixels.height() as f32 / height,
    );
    resvg::render(&tree, scale, &mut pixels.as_mut());
    let (width, height) = (pixels.width(), pixels.height());
    let mut rgba = pixels.take();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        // The colours come multiplied by how much is seen of them.
        // Opaque (255) and fully transparent (0) pixels need no division.
        let alpha = pixel[3];
        if alpha == 0 || alpha == 255 {
            continue;
        }
        let alpha = u32::from(alpha);
        for colour in &mut pixel[..3] {
            *colour = ((u32::from(*colour) * 255 + alpha / 2) / alpha).min(255) as u8;
        }
    }
    Ok(Drawing {
        width,
        height,
        sharpness,
        rgba,
    })
}

fn options() -> usvg::Options<'static> {
    let select_font = usvg::FontResolver::default_font_selector();
    let select_fallback = usvg::FontResolver::default_fallback_selector();
    usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..Default::default()
        },
        font_resolver: usvg::FontResolver {
            // The fonts are looked for when there is text.
            select_font: Box::new(move |font, fonts| {
                if fonts.is_empty() {
                    *fonts = FONTS.clone();
                }
                select_font(font, fonts).or_else(|| any_font(fonts))
            }),
            select_fallback: Box::new(move |character, tried, fonts| {
                emoji_font(character, tried, fonts)
                    .or_else(|| select_fallback(character, tried, fonts))
            }),
        },
        ..Default::default()
    }
}

static FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

/// For a font that isn't there, such as `system-ui`.
fn any_font(fonts: &fontdb::Database) -> Option<fontdb::ID> {
    let plain = fontdb::Query {
        families: &[fontdb::Family::SansSerif],
        ..Default::default()
    };
    fonts
        .query(&plain)
        .or_else(|| fonts.faces().next().map(|face| face.id))
}

/// The font with coloured emoji, before any other that has a plain one.
fn emoji_font(
    character: char,
    tried: &[fontdb::ID],
    fonts: &fontdb::Database,
) -> Option<fontdb::ID> {
    if character < '\u{1f000}' {
        return None;
    }
    let families = ["Apple Color Emoji", "Segoe UI Emoji", "Noto Color Emoji"];
    let emoji = fontdb::Query {
        families: &families.map(fontdb::Family::Name),
        ..Default::default()
    };
    fonts.query(&emoji).filter(|font| !tried.contains(font))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(attributes: &str, inside: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {attributes}>{inside}</svg>"#)
    }

    fn size(attributes: &str) -> (u32, u32, u32) {
        let drawing = draw(svg(attributes, "").as_bytes()).unwrap();
        assert_eq!(
            drawing.rgba.len(),
            (drawing.width * drawing.height * 4) as usize
        );
        (drawing.width, drawing.height, drawing.sharpness)
    }

    #[test]
    fn it_is_drawn_sharp_and_no_larger_than_needed() {
        assert_eq!(size(r#"width="20" height="10""#), (40, 20, 2));
        assert_eq!(size(r#"viewBox="0 0 0.1 0.1""#), (1, 1, 2));
        assert_eq!(size(r#"width="2000" height="1500""#), (2000, 1500, 1));
        assert_eq!(size(r#"width="5000" height="2""#), (5000, 2, 1));
        assert_eq!(size(r#"width="1e9" height="1e9""#), (4000, 4000, 1));
        assert_eq!(size(r#"width="1e9" height="1""#), (8192, 1, 1));
    }

    #[test]
    fn colours_come_as_red_green_blue_alpha() {
        let half = r##"<rect width="9" height="9" fill="#ff8000" opacity="0.5"/>"##;
        let drawing = draw(svg(r#"width="1" height="1""#, half).as_bytes()).unwrap();
        let [red, green, blue, alpha] = drawing.rgba[..4] else {
            panic!("no pixel");
        };
        assert!((254..=255).contains(&red) && (127..=129).contains(&green) && blue == 0);
        assert!((127..=128).contains(&alpha));
    }

    #[test]
    fn nothing_outside_the_svg_is_read() {
        let folder = std::env::temp_dir().join(format!("aere-reader-svg-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let red = |inside: &str| {
            let drawing = draw(svg(r#"width="4" height="4""#, inside).as_bytes()).unwrap();
            drawing.rgba.starts_with(&[255, 0, 0, 255])
        };
        let square = r#"<rect width="4" height="4" fill="red"/>"#;
        let picture = svg(r#"width="4" height="4""#, square);
        let file = folder.join("red.svg");
        std::fs::write(&file, &picture).unwrap();
        let path = file.display();
        let encoded = picture.replace('<', "%3C").replace('"', "%22");
        let inner = svg("", &format!("<image href='{path}'/>"))
            .replace('<', "%3C")
            .replace('"', "%22");
        assert!(red(square));
        assert!(red(&format!(
            r#"<image href="data:image/svg+xml,{encoded}"/>"#
        )));
        assert!(!red(&format!(r#"<image href="{path}"/>"#)));
        assert!(!red(&format!(r#"<image href="file://{path}"/>"#)));
        assert!(!red(&format!(
            r#"<image href="data:image/svg+xml,{inner}"/>"#
        )));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_browser_draws_plain_ones_only() {
        let red = r#"<rect width="4" height="4" fill="red"/>"#;
        let size = r#"width="4" height="4""#;
        let with_entity = format!(
            "<!DOCTYPE svg [<!ENTITY x 'red'>]>{}",
            svg(size, &red.replace("red", "&x;"))
        );
        let is_red = |drawing: &Drawing| drawing.rgba.starts_with(&[255, 0, 0, 255]);
        assert!(is_red(&draw(with_entity.as_bytes()).unwrap()));
        assert!(draw_plain(with_entity.as_bytes()).is_err());
        assert!(draw_plain(&[0x1f, 0x8b, 8, 0]).is_err());
        let around = |inner: &str| {
            let link: String = inner.bytes().map(|b| format!("%{b:02X}")).collect();
            svg(
                size,
                &format!(r#"<image href="data:image/svg+xml,{link}"/>"#),
            )
        };
        assert!(is_red(
            &draw_plain(around(&svg(size, red)).as_bytes()).unwrap()
        ));
        let hidden = around(&with_entity);
        assert!(is_red(&draw(hidden.as_bytes()).unwrap()));
        assert!(!is_red(&draw_plain(hidden.as_bytes()).unwrap()));

        // A picture in it, and one that is mostly its size.
        let picture = |side: u32| {
            let mut red = Pixmap::new(side, side).unwrap();
            red.fill(resvg::tiny_skia::Color::from_rgba8(255, 0, 0, 255));
            let png = red.encode_png().unwrap();
            let link: String = png.iter().map(|byte| format!("%{byte:02X}")).collect();
            let link = format!("data:image/png,{link}");
            let image = format!(r#"<image width="4" height="4" href="{link}"/>"#);
            draw_plain(svg(size, &image).as_bytes()).unwrap()
        };
        assert!(is_red(&picture(20)));
        assert!(!is_red(&picture(4_100)));
    }

    #[test]
    fn what_is_no_svg_is_an_error() {
        for bytes in [&b"nothing"[..], b"<html/>", &[0xff, 0xfe]] {
            assert!(draw(bytes).is_err());
        }
    }
}
