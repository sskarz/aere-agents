// Changed for Aere Agents.
//! A project's icon: one of twelve small drawings on a card in one of six
//! inks, stuck on a little crooked, or a picture the person chose, cut to
//! the same card.

use crate::pictures::SafeImage;
use crate::theme::Palette;
use gpui_kit::{
    AnyElement, App, Bounds, Hsla, ImageSource, IntoElement, ParentElement as _, Pixels,
    RenderImage, SharedString, Styled as _, StyledImage as _, TransformationMatrix, Window, canvas,
    div, img, px, rgb,
};
use loft_protocol::{Stamp, StampInk};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// How much of an archived project's icon is left.
const FADED: f32 = 0.55;
/// The most drawings and cut pictures kept, before those kept are made anew.
const MOST_KEPT: usize = 256;

type Drawing = Option<Arc<str>>;

thread_local! {
    static DRAWINGS: RefCell<HashMap<(SharedString, u32), Drawing>> = RefCell::new(HashMap::new());
    /// By the picture's number in GPUI, and how many pixels wide it is cut.
    static CUT: RefCell<HashMap<(usize, u32), Arc<RenderImage>>> = RefCell::new(HashMap::new());
}

pub(crate) fn ink(ink: StampInk, p: &Palette) -> Hsla {
    let (light, dark) = match ink {
        StampInk::Red => (0xc22626, 0xff6b6b),
        StampInk::Blue => (0x23439b, 0x7c9bea),
        StampInk::Moss => (0x2c5c3b, 0x7fbf8e),
        StampInk::Ochre => (0xb7791f, 0xf0b657),
        StampInk::Plum => (0x7a2e6b, 0xd38bc6),
        StampInk::Ink => return p.foreground,
    };
    rgb(if p.dark { dark } else { light }).into()
}

/// A drawing made once for each size, in one colour, over the whole of the
/// (`relative`) element it is in.
fn drawn(
    name: impl Into<SharedString>,
    size: f32,
    color: Hsla,
    draw: impl Fn(f32) -> Option<String> + 'static,
) -> AnyElement {
    let name = name.into();
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, cx| {
            let known = DRAWINGS.with(|all| {
                let mut all = all.borrow_mut();
                if all.len() > MOST_KEPT {
                    all.clear();
                }
                let key = (name.clone(), size.to_bits());
                let new = || draw(size).map(Arc::from);
                all.entry(key).or_insert_with(new).clone()
            });
            let Some(svg) = known else { return };
            let drawn = window.paint_svg(
                bounds,
                name.clone(),
                Some(svg.as_bytes()),
                TransformationMatrix::unit(),
                color,
                cx,
            );
            if let Err(err) = drawn {
                tracing::warn!("{name}: {err:#}");
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

fn square(size: f32) -> gpui_kit::Div {
    div().relative().flex_none().size(px(size))
}

pub(crate) fn stamp(stamp: Stamp, size: f32, p: &Palette) -> AnyElement {
    let color = ink(stamp.ink, p);
    let id = stamp.shape.id();
    let fill = color.opacity(if p.dark { 0.24 } else { 0.14 });
    let lines = move |size| aere_ink::stamp_lines(Some(id), size);
    square(size)
        .child(drawn("stamp/card", size, fill, aere_ink::stamp_card))
        .child(drawn(format!("stamp/{id}"), size, color, lines))
        .into_any_element()
}

/// A picture in its base64 letters, read once: a project's icon or a picked picture before the engine has it.
pub(crate) fn picture_from_base64(letters: &str) -> Option<SafeImage> {
    use base64::Engine as _;
    use std::hash::{Hash as _, Hasher as _};
    thread_local! {
        static READ: RefCell<HashMap<u64, Option<SafeImage>>> = RefCell::new(HashMap::new());
    }
    const MOST: usize = 600;
    // Looked for with each frame, so not all of up to 64 KB is read: what is in a picture is summed up near its end.
    let (bytes, mut hasher) = (letters.as_bytes(), std::hash::DefaultHasher::new());
    bytes.len().hash(&mut hasher);
    bytes[bytes.len().saturating_sub(256)..].hash(&mut hasher);
    let step = (bytes.len() / 256).max(1);
    bytes.iter().step_by(step).for_each(|b| b.hash(&mut hasher));
    READ.with_borrow_mut(|read| {
        if read.len() >= MOST {
            read.clear();
        }
        let read = read.entry(hasher.finish()).or_insert_with(|| {
            let bytes = base64::prelude::BASE64_STANDARD.decode(letters).ok()?;
            let format = match bytes.get(..4)? {
                [0x89, b'P', b'N', b'G'] => gpui_kit::ImageFormat::Png,
                [0xFF, 0xD8, ..] => gpui_kit::ImageFormat::Jpeg,
                b"RIFF" => gpui_kit::ImageFormat::Webp,
                b"GIF8" => gpui_kit::ImageFormat::Gif,
                _ => return None,
            };
            SafeImage::small(format, bytes)
        });
        read.clone()
    })
}

/// A picture, cut to a stamp's card.
pub(crate) fn picture(source: ImageSource, size: f32, p: &Palette) -> AnyElement {
    let cut = ImageSource::from(move |window: &mut Window, cx: &mut App| {
        let whole = match &source {
            ImageSource::Render(image) => Ok(image.clone()),
            ImageSource::Custom(load) => load(window, cx)?,
            _ => return None,
        };
        Some(whole.map(|image| cut(&image, size, window, cx)))
    });
    let edge = |size| aere_ink::stamp_lines(None, size);
    square(size)
        .child(
            img(cut)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(gpui_kit::ObjectFit::Fill),
        )
        .child(drawn("stamp/edge", size, p.foreground, edge))
        .into_any_element()
}

/// The picture as large as it is drawn, with what lies outside of the card
/// left out.
fn cut(image: &Arc<RenderImage>, size: f32, window: &mut Window, cx: &mut App) -> Arc<RenderImage> {
    let side = (size * window.scale_factor()).round().max(1.) as u32;
    let key = (image.id.0, side);
    if let Some(known) = CUT.with(|all| all.borrow().get(&key).cloned()) {
        return known;
    }
    let old = CUT.with(|all| {
        let mut all = all.borrow_mut();
        let is_full = all.len() > MOST_KEPT;
        is_full.then(|| std::mem::take(&mut *all))
    });
    for (_, image) in old.into_iter().flatten() {
        cx.drop_image(image, Some(window));
    }
    let (w, h) = (image.size(0).width.0 as u32, image.size(0).height.0 as u32);
    let pixels = image.as_bytes(0).unwrap_or_default();
    // (GPUI's pixels have blue first, and so has what comes out.)
    let new = image::Frame::new(cut_pixels(pixels, w, h, side));
    let new = Arc::new(RenderImage::new(vec![new]));
    CUT.with(|all| all.borrow_mut().insert(key, new.clone()));
    new
}

fn cut_pixels(pixels: &[u8], w: u32, h: u32, side: u32) -> image::RgbaImage {
    /// So many looks into the picture for each pixel, each way.
    const LOOKS: u32 = 4;
    let is_whole = w > 0 && h > 0 && pixels.len() as u64 == u64::from(w) * u64::from(h) * 4;
    let card = side as f32;
    // The picture fills the card: of the longer way its middle shows.
    let shown = w.min(h) as f32;
    let (left, top) = ((w as f32 - shown) / 2., (h as f32 - shown) / 2.);
    let look = |x: f32, y: f32| {
        let (u, v) = aere_ink::stamp_place(card, x, y);
        let on = |from: f32, at: f32, most: u32| {
            ((from + at.clamp(0., 1.) * shown) as u32).min(most - 1) as usize
        };
        let at = (on(top, v, h) * w as usize + on(left, u, w)) * 4;
        &pixels[at..at + 4]
    };
    image::RgbaImage::from_fn(side, side, |x, y| {
        let cover = aere_ink::stamp_cover(card, x as f32 + 0.5, y as f32 + 0.5);
        if cover <= 0. || !is_whole {
            return image::Rgba([0; 4]);
        }
        let mut sum = [0u32; 4];
        for n in 0..LOOKS * LOOKS {
            let part = |n: u32| (n as f32 + 0.5) / LOOKS as f32;
            let seen = look(x as f32 + part(n % LOOKS), y as f32 + part(n / LOOKS));
            let alpha = u32::from(seen[3]);
            for (sum, seen) in sum.iter_mut().zip(seen) {
                *sum += u32::from(*seen) * alpha;
            }
            // (The alpha itself isn't weighed.)
            sum[3] = sum[3] + alpha - alpha * alpha;
        }
        let of = |part: u32| part.checked_div(sum[3]).unwrap_or(0).min(255) as u8;
        let alpha = sum[3] as f32 / (LOOKS * LOOKS) as f32 * cover;
        image::Rgba([of(sum[0]), of(sum[1]), of(sum[2]), alpha.round() as u8])
    })
}

/// The project's icon, `size` points square.
pub fn badge(project: &loft_protocol::Project, size: f32, p: &Palette) -> AnyElement {
    let chosen = project.icon.as_ref();
    let icon = match chosen.and_then(|_| crate::host::project_icon(project)) {
        Some(source) => picture(source, size, p),
        None => stamp(project.stamp, size, p),
    };
    match project.is_archived {
        true => square(size).opacity(FADED).child(icon).into_any_element(),
        false => icon,
    }
}

/// The loop drawn round the one that is picked, over the whole of the
/// (`relative`) element it is in, `size` points square.
pub(crate) fn picked(size: f32, p: &Palette) -> AnyElement {
    let round = |size| aere_ink::picked_loop(size, size, 1.6, 10);
    drawn("stamp/picked", size, p.red, round)
}

/// One of the six inks, to pick.
pub(crate) fn dot(of: StampInk, size: f32, p: &Palette) -> AnyElement {
    div()
        .size(px(size))
        .rounded_full()
        .bg(ink(of, p))
        .into_any_element()
}

/// The largest side of a picture made for an icon, in pixels.
#[cfg(not(target_arch = "wasm32"))]
const SIDE: u32 = 128;
/// The largest file a picture is taken from.
#[cfg(not(target_arch = "wasm32"))]
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// The picture in a file, made small for an icon. It reads and decodes: not
/// for the main thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn from_file(path: std::path::PathBuf) -> anyhow::Result<loft_protocol::NewIcon> {
    use base64::Engine as _;
    anyhow::ensure!(
        std::fs::metadata(&path)?.len() <= MAX_FILE,
        "the picture's file is too large"
    );
    let png = crate::pictures::small_png(&path, SIDE).await?;
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    Ok(loft_protocol::NewIcon::Picture { data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_cut_to_the_card_and_fills_it() {
        // Twice as wide as high: green at both ends, red in the middle.
        let (w, h) = (80, 40);
        let wide = image::RgbaImage::from_fn(w, h, |x, _| match x {
            20..60 => image::Rgba([200, 0, 0, 255]),
            _ => image::Rgba([0, 200, 0, 255]),
        });
        let cut = cut_pixels(wide.as_raw(), w, h, 44);
        assert_eq!(cut.dimensions(), (44, 44));
        assert_eq!(cut.get_pixel(0, 0).0[3], 0);
        assert_eq!(cut.get_pixel(43, 43).0[3], 0);
        assert_eq!(cut.get_pixel(22, 22).0, [200, 0, 0, 255]);
        // What is cut off is the ends.
        assert!(cut.pixels().all(|p| p.0[3] < 250 || p.0[1] == 0));
    }

    #[test]
    fn half_clear_pixels_keep_their_colour() {
        let clear = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 128]));
        let cut = cut_pixels(clear.as_raw(), 8, 8, 20);
        assert_eq!(cut.get_pixel(10, 10).0, [10, 20, 30, 128]);
    }

    /// A project keeps the drawing's name, and there is a drawing of each.
    #[test]
    fn every_stamp_that_can_be_picked_can_be_drawn() {
        let picked = loft_protocol::StampShape::ALL.map(|shape| shape.id());
        assert_eq!(picked[..], aere_ink::SHAPES[..]);
    }

    #[test]
    fn what_is_no_picture_is_nothing() {
        for (pixels, w, h) in [(&[][..], 0, 0), (&[1, 2, 3][..], 4, 4), (&[][..], 5, 0)] {
            let cut = cut_pixels(pixels, w, h, 16);
            assert!(cut.pixels().all(|p| p.0 == [0; 4]));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_chosen_picture_is_made_small() {
        use base64::Engine as _;
        use futures::executor::block_on;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.png");
        image::RgbaImage::from_pixel(900, 300, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let loft_protocol::NewIcon::Picture { data } = block_on(from_file(path)).unwrap() else {
            panic!("no picture");
        };
        let png = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        let small = image::load_from_memory(&png).unwrap();
        assert_eq!((small.width(), small.height()), (128, 43));

        let words = dir.path().join("words.png");
        std::fs::write(&words, "not a picture").unwrap();
        assert!(block_on(from_file(words)).is_err());
        assert!(block_on(from_file(dir.path().join("gone.png"))).is_err());
    }
}
