// Changed for Aere Agents.
//! Looks a picture over before it is decoded, and decodes it within limits.
//!
//! Pictures come from agents, repositories, documents and other computers. A
//! decoder allocates by what a file says about itself, so that is read first.
//! What is decoded is made smaller at once if it is larger than can be drawn.
//! An SVG isn't a picture but a program for drawing one: `aere-reader` runs it.

use std::io::{Cursor, Read as _};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, bail, ensure};
use image::{AnimationDecoder as _, DynamicImage, Frame, ImageDecoder as _, RgbaImage};

/// The most pixels a picture's file may have. Phones take pictures of 108
/// million.
const MAX_PIXELS: u64 = 120_000_000;
/// The most memory a still picture's decoder may fill (16 bits a channel, or
/// floats, take more than four bytes a pixel).
const MAX_DECODED: u64 = 800_000_000;
/// The widest and highest a picture is drawn: some graphics cards take no more.
const MAX_SIDE: u32 = 8192;
/// The most pixels all the frames of one animation have together, 256 MB. A
/// longer one is made smaller, then loses frames in between.
const MAX_ANIMATION_PIXELS: u64 = 64_000_000;
/// How small a long animation's frames are made at most.
const SMALL_FRAME: u64 = 300_000;
/// The most pixels unpacked for one animation. It ends there.
const MAX_UNPACKED: u64 = 2_000_000_000;
/// The biggest picture file that is read.
pub const MAX_PICTURE_BYTES: u64 = 100 * 1024 * 1024;
/// The biggest SVG that is drawn.
pub const MAX_SVG_BYTES: usize = 16 * 1024 * 1024;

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

/// Look at what `bytes` say about themselves. Gives about how many pixels they
/// decode to, all frames together (for an SVG, as many as `most`), when one
/// picture may have `most`. An error says why the picture can't be shown.
pub fn check(kind: PictureKind, bytes: &[u8], most: u64) -> anyhow::Result<u64> {
    ensure!(
        bytes.len() as u64 <= MAX_PICTURE_BYTES,
        "the picture's file is too large"
    );
    if kind == PictureKind::Svg {
        ensure!(bytes.len() <= MAX_SVG_BYTES, "the SVG is too large to show");
        return Ok(most);
    }
    if let Some(animation) = animation(kind, bytes)? {
        let plan = Plan::of(&animation, most);
        let frames = (animation.frames as u64).div_ceil(plan.every as u64);
        return Ok(u64::from(plan.width) * u64::from(plan.height) * frames);
    }
    let (width, height) = still(kind, bytes)?.dimensions();
    let (width, height) = fitting(width, height, most);
    Ok(u64::from(width) * u64::from(height))
}

/// Decode a picture, [`check`]ed on the way: one frame, or those of an
/// animation. None has more than about `most` pixels.
pub fn decode(kind: PictureKind, bytes: &[u8], most: u64) -> anyhow::Result<Vec<Frame>> {
    ensure!(
        bytes.len() as u64 <= MAX_PICTURE_BYTES,
        "the picture's file is too large"
    );
    if kind == PictureKind::Svg {
        bail!("an SVG is drawn, not decoded");
    }
    if let Some(animation) = animation(kind, bytes)? {
        let plan = Plan::of(&animation, most);
        let frames = match kind {
            PictureKind::Gif => {
                image::codecs::gif::GifDecoder::new(Cursor::new(animation.bytes))?.into_frames()
            }
            _ => {
                let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))?;
                // Else what one frame leaves behind stays under the next.
                decoder.set_background_color(image::Rgba([0; 4]))?;
                decoder.into_frames()
            }
        };
        let frames = plan.follow(frames);
        ensure!(!frames.is_empty(), "no frame can be read");
        return Ok(frames);
    }
    let mut decoder = still(kind, bytes)?;
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    let (width, height) = fitting(picture.width(), picture.height(), most);
    if (width, height) != (picture.width(), picture.height()) {
        picture = picture.thumbnail_exact(width, height);
    }
    picture.apply_orientation(orientation);
    Ok(vec![Frame::new(picture.into_rgba8())])
}

/// Whether decoding takes so much memory that one at a time is enough.
pub fn is_large(kind: PictureKind, bytes: &[u8]) -> bool {
    kind != PictureKind::Svg
        && still(kind, bytes).is_ok_and(|picture| picture.total_bytes() > 100_000_000)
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

/// The size a picture is kept in.
fn fitting(width: u32, height: u32, most: u64) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let side = f64::from(MAX_SIDE);
    let scale = (side / w)
        .min(side / h)
        .min((most as f64 / (w * h)).sqrt())
        .min(1.);
    let scaled = |side: f64| ((side * scale).round() as u32).max(1);
    (scaled(w), scaled(h))
}

/// The decoder of a picture that stands still, once its header is fine.
fn still(kind: PictureKind, bytes: &[u8]) -> anyhow::Result<impl image::ImageDecoder> {
    let format = match kind {
        PictureKind::Png => image::ImageFormat::Png,
        PictureKind::Jpeg => image::ImageFormat::Jpeg,
        PictureKind::Gif => image::ImageFormat::Gif,
        PictureKind::Webp => image::ImageFormat::WebP,
        PictureKind::Bmp => image::ImageFormat::Bmp,
        PictureKind::Tiff => image::ImageFormat::Tiff,
        PictureKind::Ico => image::ImageFormat::Ico,
        PictureKind::Svg => bail!("an SVG is drawn, not decoded"),
    };
    let decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .context("reading the picture's header")?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    ensure!(pixels > 0, "the picture is empty");
    ensure!(
        pixels <= MAX_PIXELS && decoder.total_bytes() <= MAX_DECODED,
        "the picture is too large to show ({width} × {height})"
    );
    Ok(decoder)
}

/// What an animation's file says about itself.
struct Animation<'a> {
    width: u32,
    height: u32,
    frames: usize,
    /// A GIF: what was looked at. The rest is not for the decoder.
    bytes: &'a [u8],
}

fn animation(kind: PictureKind, bytes: &[u8]) -> anyhow::Result<Option<Animation<'_>>> {
    let animation = match kind {
        PictureKind::Gif => gif(bytes)?,
        PictureKind::Webp => match webp(bytes) {
            Some(animation) => animation,
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    let pixels = u64::from(animation.width) * u64::from(animation.height);
    ensure!(pixels > 0 && animation.frames > 0, "the picture is empty");
    ensure!(
        pixels <= MAX_ANIMATION_PIXELS,
        "the picture is too large to show ({} × {})",
        animation.width,
        animation.height
    );
    Ok(Some(animation))
}

/// How an animation is made to fit.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    width: u32,
    height: u32,
    /// Of so many frames one is kept, for as long as all of them.
    every: usize,
    /// So many are unpacked.
    unpacked: usize,
}

impl Plan {
    fn of(animation: &Animation<'_>, most: u64) -> Self {
        let pixels = u64::from(animation.width) * u64::from(animation.height);
        let unpacked = usize::try_from(MAX_UNPACKED / pixels)
            .unwrap_or(usize::MAX)
            .min(animation.frames);
        let share = (MAX_ANIMATION_PIXELS / unpacked as u64).max(SMALL_FRAME);
        let (width, height) = fitting(animation.width, animation.height, most.min(share));
        let kept = u64::from(width) * u64::from(height) * unpacked as u64;
        Self {
            width,
            height,
            // A size is rounded to whole pixels: a little over is fine.
            every: kept.div_ceil(MAX_ANIMATION_PIXELS / 100 * 101) as usize,
            unpacked,
        }
    }

    /// The first frame that can't be read ends it: the decoder may answer with
    /// the same error for ever.
    fn follow(&self, frames: impl Iterator<Item = image::ImageResult<Frame>>) -> Vec<Frame> {
        let mut kept: Vec<(RgbaImage, Duration)> = Vec::new();
        let frames = frames.take(self.unpacked).map_while(Result::ok);
        for (number, frame) in frames.enumerate() {
            let delay = Duration::from(frame.delay());
            if number % self.every != 0
                && let Some((_, shown)) = kept.last_mut()
            {
                *shown += delay;
                continue;
            }
            let mut picture = frame.into_buffer();
            if picture.dimensions() != (self.width, self.height) {
                picture = image::imageops::thumbnail(&picture, self.width, self.height);
            }
            kept.push((picture, delay));
        }
        kept.into_iter()
            .map(|(picture, delay)| {
                let delay = image::Delay::from_saturating_duration(delay);
                Frame::from_parts(picture, 0, 0, delay)
            })
            .collect()
    }
}

/// Walks a GIF's blocks without unpacking any, up to the first one that is no
/// block. A frame that reaches out of the picture is refused.
fn gif(bytes: &[u8]) -> anyhow::Result<Animation<'_>> {
    let cut = "the GIF ends too early";
    let u16_at = |at: usize| -> Option<u32> {
        let pair = bytes.get(at..at + 2)?;
        Some(u32::from(u16::from_le_bytes([pair[0], pair[1]])))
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
    let (width, height) = (u16_at(6).context(cut)?, u16_at(8).context(cut)?);
    let mut frames = 0;
    let mut end = 13 + table(*bytes.get(10).context(cut)?);
    while let Some(kind) = bytes.get(end) {
        let next = match kind {
            0x21 => skip_chain(end + 2),
            0x2c => {
                let side = |at| u16_at(end + at).context(cut);
                let (right, bottom) = (side(1)? + side(5)?, side(3)? + side(7)?);
                ensure!(
                    right <= width && bottom <= height,
                    "a frame of the GIF is larger than the GIF"
                );
                frames += 1;
                // The colour table, one byte for the code size, then the data.
                bytes
                    .get(end + 9)
                    .and_then(|flags| skip_chain(end + 10 + table(*flags) + 1))
            }
            _ => break,
        };
        // A last frame that is cut off is drawn as far as it goes.
        end = next.unwrap_or(bytes.len());
    }
    Ok(Animation {
        width,
        height,
        frames,
        bytes: &bytes[..end.min(bytes.len())],
    })
}

/// `None` for a WebP that stands still.
fn webp(bytes: &[u8]) -> Option<Animation<'_>> {
    let u24_at = |at: usize| -> Option<u32> {
        let three = bytes.get(at..at + 3)?;
        Some(u32::from_le_bytes([three[0], three[1], three[2], 0]))
    };
    const MOVES: u8 = 2;
    if bytes.get(12..16)? != b"VP8X" || bytes.get(20)? & MOVES == 0 {
        return None;
    }
    let (width, height) = (u24_at(24)? + 1, u24_at(27)? + 1);
    let mut frames = 0;
    let mut at = 12;
    while let Some(head) = bytes.get(at..at + 8) {
        frames += usize::from(&head[..4] == b"ANMF");
        let length = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        at = at.saturating_add(8 + length + length % 2);
    }
    Some(Animation {
        width,
        height,
        frames,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOST: u64 = 16_000_000;

    fn written(picture: DynamicImage, format: image::ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// Where a GIF's frame lies, and its size.
    type Area = [u16; 4];

    /// A GIF of one-colour frames, a tenth of a second each. Its first frame
    /// starts at byte 19.
    fn gif_of(width: u16, height: u16, frames: &[Area]) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        out.extend(width.to_le_bytes());
        out.extend(height.to_le_bytes());
        out.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        for area in frames {
            out.extend([0x21, 0xf9, 4, 0, 10, 0, 0, 0]);
            out.push(0x2c);
            out.extend(area.iter().flat_map(|number| number.to_le_bytes()));
            out.extend([0, 2, 2, 0x44, 1, 0]);
        }
        out.push(0x3b);
        out
    }

    fn frames(width: u16, height: u16, frames: usize) -> Vec<u8> {
        gif_of(width, height, &vec![[0, 0, 1, 1]; frames])
    }

    /// A WebP that moves: each frame is a dot of one
    /// colour at `x`, on a picture 8 by 2, gone before the next.
    fn webp_of(dots: &[u32]) -> Vec<u8> {
        let mut dot = Cursor::new(Vec::new());
        image::codecs::webp::WebPEncoder::new_lossless(&mut dot)
            .encode(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let dot = &dot.into_inner()[12..];
        let chunk = |name: &[u8], inside: &[u8]| {
            let mut out = name.to_vec();
            out.extend((inside.len() as u32).to_le_bytes());
            out.extend(inside);
            out
        };
        let mut inside = b"WEBP".to_vec();
        // Has transparency and moves.
        inside.extend(chunk(b"VP8X", &[0x12, 0, 0, 0, 7, 0, 0, 1, 0, 0]));
        inside.extend(chunk(b"ANIM", &[0; 6]));
        for x in dots {
            let mut frame = Vec::new();
            for number in [x / 2, 0, 1, 1, 100] {
                frame.extend(&number.to_le_bytes()[..3]);
            }
            frame.push(1);
            frame.extend(dot);
            inside.extend(chunk(b"ANMF", &frame));
        }
        chunk(b"RIFF", &inside)
    }

    #[test]
    fn every_kind_is_decoded() {
        for (kind, format) in [
            (PictureKind::Png, image::ImageFormat::Png),
            (PictureKind::Bmp, image::ImageFormat::Bmp),
            (PictureKind::Ico, image::ImageFormat::Ico),
            (PictureKind::Tiff, image::ImageFormat::Tiff),
            (PictureKind::Webp, image::ImageFormat::WebP),
        ] {
            let bytes = written(DynamicImage::new_rgba8(30, 20), format);
            assert_eq!(check(kind, &bytes, MOST).unwrap(), 600, "{kind:?}");
            let frames = decode(kind, &bytes, MOST).unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].buffer().dimensions(), (30, 20));
        }
        let bytes = written(DynamicImage::new_rgb8(30, 20), image::ImageFormat::Jpeg);
        assert_eq!(decode(PictureKind::Jpeg, &bytes, MOST).unwrap().len(), 1);
        assert!(decode(PictureKind::Png, b"nothing", MOST).is_err());
        assert!(decode(PictureKind::Svg, b"<svg/>", MOST).is_err());
    }

    #[test]
    fn a_picture_that_says_it_is_huge_is_refused() {
        // A BMP has no checksum to get right.
        let with_side = |side: u32| {
            let mut bmp = written(DynamicImage::new_rgb8(4, 4), image::ImageFormat::Bmp);
            bmp[18..22].copy_from_slice(&side.to_le_bytes());
            bmp[22..26].copy_from_slice(&side.to_le_bytes());
            bmp
        };
        assert!(check(PictureKind::Bmp, &with_side(9_000), MOST).is_ok());
        assert!(is_large(PictureKind::Bmp, &with_side(9_000)));
        assert!(!is_large(PictureKind::Bmp, &with_side(4)));
        for side in [11_000, 30_000] {
            let err = check(PictureKind::Bmp, &with_side(side), MOST).unwrap_err();
            assert!(err.to_string().contains("too large to show"), "{err}");
        }
        // Few enough pixels, of eight bytes each.
        let mut tiff = written(DynamicImage::new_rgba16(4, 4), image::ImageFormat::Tiff);
        for (tag, side) in [(256u16, 11_000u32), (257, 10_000)] {
            let entry = [tag.to_le_bytes(), 4u16.to_le_bytes()].concat();
            let at = tiff.windows(4).position(|here| here == entry).unwrap();
            tiff[at + 8..at + 12].copy_from_slice(&side.to_le_bytes());
        }
        let err = check(PictureKind::Tiff, &tiff, MOST).unwrap_err();
        assert!(err.to_string().contains("too large to show"), "{err}");
        assert!(check(PictureKind::Svg, &vec![0; MAX_SVG_BYTES + 1], MOST).is_err());
    }

    #[test]
    fn a_photo_taken_sideways_stands_upright() {
        let mut photo = written(DynamicImage::new_rgb8(30, 20), image::ImageFormat::Jpeg);
        // One entry: turned a quarter to the right.
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend([0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        let length = u16::try_from(exif.len() + 2).unwrap().to_be_bytes();
        photo.splice(2..2, [&[0xff, 0xe1][..], &length, &exif].concat());
        let frames = decode(PictureKind::Jpeg, &photo, MOST).unwrap();
        assert_eq!(frames[0].buffer().dimensions(), (20, 30));
    }

    #[test]
    fn a_large_picture_is_made_smaller() {
        let wide = written(DynamicImage::new_luma8(9_000, 3), image::ImageFormat::Png);
        let frames = decode(PictureKind::Png, &wide, MOST).unwrap();
        assert_eq!(frames[0].buffer().dimensions(), (8192, 3));
        let square = written(DynamicImage::new_luma8(100, 100), image::ImageFormat::Png);
        assert_eq!(check(PictureKind::Png, &square, 2_500).unwrap(), 2_500);
        let frames = decode(PictureKind::Png, &square, 2_500).unwrap();
        assert_eq!(frames[0].buffer().dimensions(), (50, 50));
        assert_eq!(fitting(1, 1_000_000, MOST), (1, 8192));
    }

    #[test]
    fn a_long_animation_plays_to_its_end() {
        let plan = |width, height, frames| {
            let animation = Animation {
                width,
                height,
                frames,
                bytes: &[],
            };
            Plan::of(&animation, MOST)
        };
        let of = |width, height, every, unpacked| Plan {
            width,
            height,
            every,
            unpacked,
        };
        // As it is; smaller; smaller and with fewer frames; cut at last.
        assert_eq!(plan(1000, 1000, 64), of(1000, 1000, 1, 64));
        assert_eq!(plan(1920, 1080, 150), of(871, 490, 1, 150));
        assert_eq!(plan(1000, 1000, 1000), of(548, 548, 5, 1000));
        assert_eq!(plan(8000, 8000, 1000), of(1437, 1437, 1, 31));

        let bytes = frames(100, 100, 7);
        let plan = Plan {
            width: 50,
            height: 50,
            every: 3,
            unpacked: 7,
        };
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(&bytes)).unwrap();
        let kept = plan.follow(decoder.into_frames());
        let shown: Vec<_> = kept
            .iter()
            .map(|frame| Duration::from(frame.delay()).as_millis())
            .collect();
        assert_eq!(shown, [300, 300, 100]);
        assert_eq!(kept[0].buffer().dimensions(), (50, 50));
    }

    #[test]
    fn an_animations_frames_stay_inside_it() {
        assert_eq!(
            check(PictureKind::Gif, &frames(1000, 1000, 5), MOST).unwrap(),
            5_000_000
        );
        assert!(check(PictureKind::Gif, &frames(60_000, 60_000, 1), MOST).is_err());
        assert!(check(PictureKind::Gif, &frames(0, 0, 1), MOST).is_err());
        assert!(check(PictureKind::Gif, &frames(9, 9, 0), MOST).is_err());
        for (area, fine) in [
            ([0, 0, 9, 9], true),
            ([8, 8, 1, 1], true),
            ([0, 0, 10, 1], false),
            ([9, 0, 1, 1], false),
            ([0, 0, 65_535, 65_535], false),
        ] {
            let bytes = gif_of(9, 9, &[[0, 0, 1, 1], area]);
            assert_eq!(check(PictureKind::Gif, &bytes, MOST).is_ok(), fine);
            assert_eq!(decode(PictureKind::Gif, &bytes, MOST).is_ok(), fine);
        }
    }

    #[test]
    fn a_broken_animation_ends_at_its_first_broken_frame() {
        let whole = frames(10, 10, 3);
        for end in 0..whole.len() {
            let _ = decode(PictureKind::Gif, &whole[..end], MOST);
        }
        // Where the second frame starts: an unknown block, a code size that
        // can't be.
        for (at, byte) in [(42, 7), (60, 12)] {
            let mut bytes = whole.clone();
            bytes[at] = byte;
            let kept = decode(PictureKind::Gif, &bytes, MOST).unwrap();
            assert_eq!(kept.len(), 1, "{byte} at {at}");
        }
    }

    #[test]
    fn a_webp_that_moves_leaves_nothing_behind() {
        let bytes = webp_of(&[0, 2, 4]);
        assert_eq!(check(PictureKind::Webp, &bytes, MOST).unwrap(), 48);
        let shown: Vec<String> = decode(PictureKind::Webp, &bytes, MOST)
            .unwrap()
            .iter()
            .map(|frame| {
                let row = frame.buffer().rows().next().unwrap();
                row.map(|pixel| if pixel[3] == 0 { '.' } else { '#' })
                    .collect()
            })
            .collect();
        assert_eq!(shown, ["##......", "..##....", "....##.."]);
        for end in 0..bytes.len() {
            let _ = decode(PictureKind::Webp, &bytes[..end], MOST);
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
