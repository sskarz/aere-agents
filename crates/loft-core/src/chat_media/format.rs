// Added for Aere Agents.
//! The pictures, videos and sounds a chat shows: by their names, by what a server calls them, and by their first bytes.

use loft_protocol::MediaKind;
use std::io::Read as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Png,
    Jpeg,
    Gif,
    Webp,
    Svg,
    Bmp,
    Ico,
    Tiff,
    /// Known, but nothing here can draw them.
    Heic,
    Avif,
    Mp4,
    Mov,
    Webm,
    Mp3,
    M4a,
    Wav,
    Aiff,
    Flac,
    Ogg,
}

use Format::*;

/// With the ending its files get.
const ALL: [(Format, &str); 19] = [
    (Png, "png"),
    (Jpeg, "jpg"),
    (Gif, "gif"),
    (Webp, "webp"),
    (Svg, "svg"),
    (Bmp, "bmp"),
    (Ico, "ico"),
    (Tiff, "tiff"),
    (Heic, "heic"),
    (Avif, "avif"),
    (Mp4, "mp4"),
    (Mov, "mov"),
    (Webm, "webm"),
    (Mp3, "mp3"),
    (M4a, "m4a"),
    (Wav, "wav"),
    (Aiff, "aiff"),
    (Flac, "flac"),
    (Ogg, "ogg"),
];

impl Format {
    pub fn kind(self) -> MediaKind {
        match self {
            Png | Jpeg | Gif | Webp | Svg | Bmp | Ico | Tiff | Heic | Avif => MediaKind::Picture,
            Mp4 | Mov | Webm => MediaKind::Video,
            Mp3 | M4a | Wav | Aiff | Flac | Ogg => MediaKind::Audio,
        }
    }

    /// Whether the app can show it at all.
    pub fn is_shown(self) -> bool {
        !matches!(self, Heic | Avif)
    }

    pub fn ending(self) -> &'static str {
        ALL.iter()
            .find(|(format, _)| *format == self)
            .map_or("", |(_, ending)| ending)
    }

    /// The endings that kept pictures have.
    pub fn picture_endings() -> impl Iterator<Item = (Self, &'static str)> {
        ALL.into_iter()
            .filter(|(format, _)| format.kind() == MediaKind::Picture && format.is_shown())
    }

    /// By the ending of a file's name.
    pub fn of_name(name: &str) -> Option<Self> {
        let name = name.rsplit(['/', '\\']).next()?;
        let (before, ending) = name.rsplit_once('.')?;
        if before.is_empty() {
            return None;
        }
        Some(match ending.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" | "jpe" | "jfif" => Jpeg,
            "heic" | "heif" => Heic,
            "tif" | "tiff" => Tiff,
            "m4v" | "mp4" => Mp4,
            "mov" | "qt" => Mov,
            "m4a" | "aac" | "m4b" => M4a,
            "aif" | "aiff" | "aifc" => Aiff,
            "ogg" | "oga" | "opus" => Ogg,
            "wav" | "wave" => Wav,
            "apng" => Png,
            other => return ALL.iter().find(|(_, own)| *own == other).map(|f| f.0),
        })
    }

    /// By what a server says it is.
    pub fn of_mime(mime: &str) -> Option<Self> {
        let plain = mime.split(';').next()?.trim().to_ascii_lowercase();
        Some(match plain.as_str() {
            "image/png" | "image/apng" | "image/x-png" => Png,
            "image/jpeg" | "image/jpg" | "image/pjpeg" => Jpeg,
            "image/gif" => Gif,
            "image/webp" => Webp,
            "image/svg+xml" => Svg,
            "image/bmp" | "image/x-ms-bmp" => Bmp,
            "image/ico" | "image/x-icon" | "image/vnd.microsoft.icon" => Ico,
            "image/tiff" => Tiff,
            "image/heic" | "image/heif" => Heic,
            "image/avif" => Avif,
            "video/mp4" | "video/x-m4v" => Mp4,
            "video/mov" | "video/quicktime" => Mov,
            "video/webm" | "audio/webm" => Webm,
            "audio/mpeg" | "audio/mp3" => Mp3,
            "audio/m4a" | "audio/mp4" | "audio/x-m4a" | "audio/aac" | "audio/aacp" => M4a,
            "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => Wav,
            "audio/aiff" | "audio/x-aiff" => Aiff,
            "audio/flac" | "audio/x-flac" => Flac,
            "audio/ogg" | "audio/opus" | "application/ogg" => Ogg,
            _ => return None,
        })
    }

    /// By a file's first bytes.
    pub fn of_bytes(bytes: &[u8]) -> Option<Self> {
        let head = &bytes[..bytes.len().min(512)];
        let has = |what: &[u8], at: usize| {
            head.get(at..at + what.len())
                .is_some_and(|here| here == what)
        };
        Some(match head {
            [0x89, b'P', b'N', b'G', ..] => Png,
            [0xff, 0xd8, 0xff, ..] => Jpeg,
            [b'G', b'I', b'F', b'8', ..] => Gif,
            _ if has(b"RIFF", 0) && has(b"WEBP", 8) => Webp,
            _ if has(b"RIFF", 0) && has(b"WAVE", 8) => Wav,
            [0x49, 0x49, 0x2a, 0, ..] | [0x4d, 0x4d, 0, 0x2a, ..] => Tiff,
            [b'B', b'M', ..] if has(&[0; 4], 6) => Bmp,
            [0, 0, 1, 0, count, 0, ..] if *count > 0 => Ico,
            _ if has(b"ftyp", 4) && head.len() >= 12 => match &head[8..12] {
                b"heic" | b"heix" | b"hevc" | b"heim" | b"heis" | b"mif1" | b"msf1" => Heic,
                b"avif" | b"avis" => Avif,
                b"qt  " => Mov,
                b"M4A " | b"M4B " => M4a,
                _ => Mp4,
            },
            // (Older ones begin with any of their parts.)
            _ if [b"moov", b"mdat", b"wide"].iter().any(|part| has(*part, 4)) => Mov,
            [0x1a, 0x45, 0xdf, 0xa3, ..] => Webm,
            [b'O', b'g', b'g', b'S', ..] => Ogg,
            [b'f', b'L', b'a', b'C', ..] => Flac,
            _ if has(b"FORM", 0) && has(b"AIF", 8) => Aiff,
            [b'I', b'D', b'3', ..] => Mp3,
            [0xff, second, ..] if second & 0xe6 == 0xe2 => Mp3,
            [0xff, second, ..] if second & 0xf6 == 0xf0 => M4a,
            _ => {
                let text = String::from_utf8_lossy(head).to_lowercase();
                let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
                let begins = ["<?xml", "<!--", "<!doctype svg"]
                    .iter()
                    .any(|start| text.starts_with(start));
                if !text.starts_with("<svg") && !(begins && text.contains("<svg")) {
                    return None;
                }
                Svg
            }
        })
    }
}

/// The most pixels a picture may say it has.
const MOST_PIXELS: u64 = 64_000_000;
/// The most bytes of a drawing.
pub(crate) const MOST_SVG_BYTES: usize = 2 * 1024 * 1024;

/// How wide and high a picture is, upright, from its first bytes. `None`: it is broken, or too large to be opened.
pub(crate) fn size(format: Format, bytes: &[u8]) -> Option<(u32, u32)> {
    size_in(format, std::io::Cursor::new(bytes))
}

/// The same, without all of a file in memory.
pub(crate) fn size_in(
    format: Format,
    mut file: impl std::io::BufRead + std::io::Seek,
) -> Option<(u32, u32)> {
    use image::ImageDecoder as _;
    let known = match format {
        Png => image::ImageFormat::Png,
        Jpeg => image::ImageFormat::Jpeg,
        Gif => image::ImageFormat::Gif,
        Webp => image::ImageFormat::WebP,
        Bmp => image::ImageFormat::Bmp,
        Ico => image::ImageFormat::Ico,
        Tiff => image::ImageFormat::Tiff,
        Svg => {
            let mut bytes = Vec::new();
            let mut start = file.take(MOST_SVG_BYTES as u64 + 1);
            start.read_to_end(&mut bytes).ok()?;
            return size_of_drawing(&bytes);
        }
        _ => return None,
    };
    let reader = image::ImageReader::with_format(&mut file, known);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MOST_PIXELS {
        return None;
    }
    use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
    let turned = matches!(
        decoder.orientation(),
        Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH)
    );
    Some(if turned {
        (height, width)
    } else {
        (width, height)
    })
}

/// What a drawing says about itself: its width and height, else its view box. (`aere-reader` looks at the rest when it draws it.)
fn size_of_drawing(bytes: &[u8]) -> Option<(u32, u32)> {
    use std::sync::LazyLock;
    static TAG: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?is)<svg\b([^>]*)>").expect("a pattern"));
    static SAID: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?is)(?:^|\s)(width|height|viewbox)\s*=\s*["']([^"']*)["']"#)
            .expect("a pattern")
    });
    if bytes.len() > MOST_SVG_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let tag = TAG.captures(text)?;
    let (mut width, mut height, mut room) = (None, None, None);
    for said in SAID.captures_iter(&tag[1]) {
        let value = said[2].trim();
        let length = || {
            let number = value.strip_suffix("px").unwrap_or(value).trim();
            number.parse::<f64>().ok()
        };
        match said[1].to_ascii_lowercase().as_str() {
            "width" => width = length(),
            "height" => height = length(),
            _ => {
                let numbers: Vec<f64> = value
                    .split([' ', ',', '\t', '\n'])
                    .filter_map(|number| number.parse().ok())
                    .collect();
                room = match numbers[..] {
                    [_, _, width, height] => Some((width, height)),
                    _ => None,
                };
            }
        }
    }
    let is_length = |length: &f64| (1. ..=16_384.).contains(length);
    let (width, height) = (width.filter(is_length), height.filter(is_length));
    let room = room.filter(|(width, height)| is_length(width) && is_length(height));
    let (width, height) = match (width, height, room) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some((w, h))) => (width, width / w * h),
        (None, Some(height), Some((w, h))) => (height / h * w, height),
        (None, None, Some(room)) => room,
        // As browsers have one that says nothing.
        _ => (300., 150.),
    };
    Some((width.max(1.) as u32, height.max(1.) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_by_name_by_word_and_by_first_bytes() {
        for (name, is) in [
            ("a/b.JPEG", Some(Jpeg)),
            ("c:\\x\\y.opus", Some(Ogg)),
            ("talk.m4v", Some(Mp4)),
            (".png", None),
            ("png", None),
            ("notes.txt", None),
            ("a.png/b", None),
        ] {
            assert_eq!(Format::of_name(name), is, "{name}");
        }
        assert_eq!(Format::of_mime("Image/SVG+xml; charset=utf-8"), Some(Svg));
        assert_eq!(Format::of_mime("text/html"), None);
        for (format, ending) in ALL {
            assert_eq!(Format::of_name(&format!("a.{ending}")), Some(format));
        }
        let bytes: [(&[u8], Option<Format>); 15] = [
            (b"\x89PNG\r\n", Some(Png)),
            (b"RIFF1234WEBPVP8 ", Some(Webp)),
            (b"RIFF1234WAVEfmt ", Some(Wav)),
            (b"\0\0\0\x20ftypavif", Some(Avif)),
            (b"\0\0\0\x20ftypisom", Some(Mp4)),
            (b"\0\0\0\x20ftypqt  ", Some(Mov)),
            (b"\0\0\0\x20fty", None),
            (b"\0\0\0\x08wide\0\0", Some(Mov)),
            (b"ID3\x04", Some(Mp3)),
            (b"\xff\xfb\x90", Some(Mp3)),
            (b" \n<svg xmlns=''>", Some(Svg)),
            (b"<?xml version='1.0'?><svg>", Some(Svg)),
            (b"<!doctype html><svg>", None),
            (b"<html>", None),
            (b"", None),
        ];
        for (bytes, is) in bytes {
            assert_eq!(Format::of_bytes(bytes), is, "{bytes:?}");
        }
    }

    pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(width, height)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_pictures_size_is_read_from_its_start() {
        assert_eq!(size(Png, &png(7, 3)), Some((7, 3)));
        assert_eq!(size(Jpeg, &png(7, 3)), None);
        assert_eq!(size(Png, b"\x89PNG broken"), None);
        // One that says it is huge isn't opened.
        let mut huge = png(1, 1);
        huge[16..24].copy_from_slice(&[0, 0, 0x40, 0, 0, 0, 0x40, 0]);
        assert_eq!(size(Png, &huge), None);
    }

    #[test]
    fn a_drawings_size_is_what_it_says() {
        for (tag, is) in [
            (r#"width="40px" height="20""#, (40, 20)),
            (r#"viewBox="0 0 24 12""#, (24, 12)),
            (r#"viewBox="0,0,24,12" width="48""#, (48, 24)),
            (r#"width="100%" height="100%" viewBox="0 0 9 8""#, (9, 8)),
            (
                r#"width="1e9" stroke-width="3" viewBox="0 0 -1 8""#,
                (300, 150),
            ),
            ("", (300, 150)),
        ] {
            let drawing = format!("<?xml version='1.0'?><svg {tag}><rect width='1'/></svg>");
            assert_eq!(size(Svg, drawing.as_bytes()), Some(is), "{tag}");
        }
        assert_eq!(size(Svg, b"<html>"), None);
        assert_eq!(size(Svg, &vec![b' '; MOST_SVG_BYTES + 1]), None);
    }
}
