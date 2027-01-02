//! The picture of a plugin, small, as it stands beside its name in a list.

use anyhow::Context as _;
use base64::Engine as _;
use image::{ImageDecoder as _, RgbaImage};
use loft_docs::pictures;

use crate::Drawing;

/// The most pixels one may have in its file.
const MAX_PIXELS: u64 = 4_096 * 4_096;
/// The most decoded bytes a single icon PNG may expand to (16-bit RGBA etc.).
const MAX_DECODED: u64 = 800_000_000;

/// Whether [`tile`] reads `picture` itself: it is a PNG. Anything else is drawn as an SVG.
pub fn is_unpacked_here(picture: &[u8]) -> bool {
    picture.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// A PNG or an SVG as a square of `side` pixels: all of it, in the middle, and nothing round it. `draw` draws an SVG, see
/// [`crate::draw`]. Not for a window's own thread.
pub async fn tile(
    bytes: Vec<u8>,
    side: u32,
    draw: impl AsyncFnOnce(Vec<u8>) -> anyhow::Result<Drawing>,
) -> anyhow::Result<RgbaImage> {
    let picture = if is_unpacked_here(&bytes) {
        // (All of it is unpacked before it is made small; reuse the single decoder.)
        anyhow::ensure!(
            bytes.len() as u64 <= pictures::MAX_PICTURE_BYTES,
            "the picture's file is too large"
        );
        let mut decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(&bytes))?;
        let (width, height) = decoder.dimensions();
        let pixels = u64::from(width) * u64::from(height);
        anyhow::ensure!(pixels > 0, "the picture is empty");
        anyhow::ensure!(
            pixels <= MAX_PIXELS && decoder.total_bytes() <= MAX_DECODED,
            "the picture is too large"
        );
        let orientation = decoder.orientation()?;
        let mut picture = image::DynamicImage::from_decoder(decoder)?;
        picture.apply_orientation(orientation);
        let small = picture.resize(side, side, image::imageops::FilterType::Triangle);
        small.into_rgba8()
    } else {
        // (Inside another, which says how large it is drawn: two pixels for each of its own.)
        let inside = base64::engine::general_purpose::STANDARD.encode(bytes);
        let half = f64::from(side) / 2.;
        let framed = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{half}" height="{half}"><image width="{half}" height="{half}" href="data:image/svg+xml;base64,{inside}"/></svg>"#
        );
        let drawn = draw(framed.into_bytes()).await?;
        RgbaImage::from_raw(drawn.width, drawn.height, drawn.rgba)
            .context("the drawing is incomplete")?
    };
    anyhow::ensure!(
        picture.pixels().any(|pixel| pixel[3] > 0),
        "nothing can be seen in it"
    );
    if picture.dimensions() == (side, side) {
        return Ok(picture);
    }
    let mut tile = RgbaImage::new(side, side);
    let middle = |length: u32| i64::from(side.saturating_sub(length) / 2);
    let (x, y) = (middle(picture.width()), middle(picture.height()));
    image::imageops::replace(&mut tile, &picture, x, y);
    Ok(tile)
}

/// Whether a [`tile`] has a ground of its own out to its edges: the middle of each of them can be seen.
pub fn fills(tile: &RgbaImage) -> bool {
    let side = tile.width();
    let (middle, near, far) = (side / 2, 2, side.saturating_sub(3));
    [(middle, near), (middle, far), (near, middle), (far, middle)]
        .iter()
        .all(|(x, y)| {
            tile.get_pixel_checked(*x, *y)
                .is_some_and(|pixel| pixel[3] > 240)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: u32 = 104;

    fn small(bytes: &[u8]) -> anyhow::Result<RgbaImage> {
        let drawing = tile(bytes.to_vec(), SIDE, async |svg| crate::svg::draw(&svg));
        futures::executor::block_on(drawing)
    }

    #[test]
    fn a_picture_of_any_size_is_as_large_as_its_tile() {
        let of = |width: u32, height: u32, inside: &str| {
            let start = r#"<svg xmlns="http://www.w3.org/2000/svg""#;
            small(format!(r#"{start} width="{width}" height="{height}">{inside}</svg>"#).as_bytes())
                .unwrap()
        };
        let ground = r#"<rect width="100%" height="100%" fill="red"/>"#;
        for side in [8, 24, 3_000] {
            let picture = of(side, side, ground);
            assert_eq!(picture.dimensions(), (SIDE, SIDE));
            assert!(fills(&picture), "{side}");
        }
        // One that is wider than high stands in the middle.
        let wide = of(200, 100, ground);
        assert!(!fills(&wide));
        assert_eq!(wide.get_pixel(SIDE / 2, 2)[3], 0);
        assert_eq!(wide.get_pixel(SIDE / 2, SIDE / 2).0, [255, 0, 0, 255]);

        let mut png = Vec::new();
        let blue = image::RgbaImage::from_pixel(10, 5, image::Rgba([0, 0, 255, 255]));
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        blue.write_with_encoder(encoder).unwrap();
        let picture = small(&png).unwrap();
        assert_eq!(picture.get_pixel(SIDE / 2, SIDE / 2).0, [0, 0, 255, 255]);
        assert_eq!(picture.get_pixel(SIDE / 2, 2)[3], 0);
    }

    #[test]
    fn a_huge_picture_is_not_unpacked() {
        let mut png = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        let huge = image::GrayImage::from_pixel(4_100, 4_100, image::Luma([200]));
        huge.write_with_encoder(encoder).unwrap();
        let why = small(&png).unwrap_err().to_string();
        assert_eq!(why, "the picture is too large");
    }

    #[test]
    fn what_shows_nothing_is_no_picture() {
        for bytes in [
            &br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#[..],
            b"<svg",
            b"\x89PNG\r\n\x1a\nno",
        ] {
            assert!(small(bytes).is_err());
        }
    }
}
