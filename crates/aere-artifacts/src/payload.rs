use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use crate::design::{BYTES, DESIGN_FILE, Design, Files, WIDE, is_page, width_of};
use crate::diagnostics::Diagnostics;
use crate::limits;
use crate::problem::Problem;
use crate::serve::{dialled, for_browsers};
use crate::words::{is_unseen, shown_name};

/// What an artifact is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// HTML, shown as it was made.
    Page,
    /// Frames on a canvas, each a page of HTML ([`Design`]).
    Design,
    /// A design whose frames are shown one after another.
    Slides,
    /// Markdown.
    Doc,
    /// Mermaid or SVG.
    Diagram,
    /// PNG, JPEG, WebP or GIF.
    Image,
    /// MP4, MOV or WebM.
    Video,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Page,
        Self::Design,
        Self::Slides,
        Self::Doc,
        Self::Diagram,
        Self::Image,
        Self::Video,
    ];

    /// "page"
    pub fn name(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Design => "design",
            Self::Slides => "slides",
            Self::Doc => "doc",
            Self::Diagram => "diagram",
            Self::Image => "image",
            Self::Video => "video",
        }
    }

    /// Frames that stand on a canvas.
    pub fn is_design(self) -> bool {
        matches!(self, Self::Design | Self::Slides)
    }

    /// The person changes it right where it is shown: a design on its canvas, a document by typing in it.
    pub fn is_typed_in(self) -> bool {
        self.is_design() || self == Self::Doc
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// The files of one version, checked: there is no other way to make one.
#[derive(Clone, PartialEq, Eq)]
pub struct Payload {
    kind: Kind,
    entry: String,
    files: Files,
    /// A design made of one page that was handed over alone. In a design that is there it is one frame, not all of it.
    is_one_page: bool,
    /// A design's pages that nobody gave a width: the agent is told how wide they are.
    widthless: Vec<String>,
    /// Save-time factual checks.
    diagnostics: Diagnostics,
}

/// Says how much there is, not what.
impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Payload({}, {} files, {} bytes)",
            self.kind.name(),
            self.files.len(),
            self.bytes()
        )
    }
}

impl Payload {
    /// The text an agent gave as `content`.
    pub fn from_content(content: &str, kind: Kind) -> Result<Self, Problem> {
        if content.len() > limits::CONTENT_BYTES {
            return Problem::refused(
                "content is longer than the 2 MB limit; save it to a file and pass path instead.",
            );
        }
        let entry = match kind {
            Kind::Page => "index.html",
            Kind::Design | Kind::Slides if content.trim_start().starts_with('<') => {
                return Self::one_page(content.as_bytes().to_vec(), kind);
            }
            Kind::Slides => {
                return Problem::refused(
                    "The content of slides is one slide's HTML page. For several pass path: a folder with a page for each and a design.json.",
                );
            }
            Kind::Design => {
                return Problem::refused(
                    "A design's content is one frame's HTML page. For several frames pass path: a folder with the pages and a design.json.",
                );
            }
            Kind::Doc => "doc.md",
            Kind::Diagram if looks_like_svg(content) => "diagram.svg",
            Kind::Diagram => "diagram.mmd",
            Kind::Image => {
                return Problem::refused(
                    "An image needs path (a PNG, JPEG, WebP or GIF file), not content.",
                );
            }
            Kind::Video => {
                return Problem::refused(
                    "A video needs path (an MP4, MOV or WebM file), not content.",
                );
            }
        };
        Self::single(kind, entry, content.as_bytes().to_vec())
    }

    /// A design with one frame, or slides with one.
    pub(crate) fn one_page(page: Vec<u8>, kind: Kind) -> Result<Self, Problem> {
        let mut files = Design::of_page(page, kind == Kind::Slides);
        let mut payload = Self::design(files.clone(), kind, false)?;
        payload.is_one_page = true;
        if kind == Kind::Design {
            files.remove(DESIGN_FILE);
            payload.widthless = Design::handed_over(&files).1;
        }
        Ok(payload)
    }

    /// A design as it is stored: its `design.json` as the canvas writes it (what can't be drawn is left out), every frame with its page.
    /// Pages that came without a `design.json` are its frames, side by side. `may_wait`: a frame's page may come later (an agent draws them
    /// one by one). Whether they are slides is the artifact's `kind`, whatever the file says.
    pub(crate) fn design(mut files: Files, kind: Kind, may_wait: bool) -> Result<Self, Problem> {
        let dropped_keys = files
            .get(DESIGN_FILE)
            .map_or_else(Vec::new, |data| Design::dropped_keys(data));
        let is_given = files.contains_key(DESIGN_FILE);
        let is_slides = kind == Kind::Slides;
        let (mut design, mut widthless) = Design::handed_over(&files);
        if is_slides || design.is_slides {
            design = Design::of_kind(&files, is_slides);
            if !is_given {
                design.add_pages(&files);
            }
        }
        if is_slides || may_wait {
            widthless.clear();
        }
        if design.frames.is_empty() {
            return Problem::refused(if is_given && is_slides {
                "design.json has no slides Aere can read. It needs {\"frames\": [{\"name\": \"Start\", \"file\": \"start.html\"}]}, in their order."
            } else if is_slides {
                "No page in that folder: slides need one .html file for each slide."
            } else if is_given {
                "design.json has no frames Aere can read. It needs {\"frames\": [{\"name\": \"Page\", \"file\": \"page.html\", \"width\": 1280, \"x\": 0, \"y\": 0}]}."
            } else {
                "No page in that folder: a design needs one .html file for each frame."
            });
        }
        if let Some(gone) = design.missing(&files).filter(|_| !may_wait) {
            return Problem::refused(format!(
                "design.json names {}, which isn't in the folder.",
                shown_name(gone)
            ));
        }
        files.insert(DESIGN_FILE.to_owned(), design.write());
        let mut payload = Self::checked(kind, DESIGN_FILE.to_owned(), files)?;
        payload.widthless = widthless;
        payload.diagnostics.dropped_keys = dropped_keys;
        Ok(payload)
    }

    /// A design as the person left it on its canvas: also without a frame.
    pub(crate) fn drawn(mut files: Files, kind: Kind) -> Result<Self, Problem> {
        let dropped_keys = files
            .get(DESIGN_FILE)
            .map_or_else(Vec::new, |data| Design::dropped_keys(data));
        // (One that is too large reads as an empty design: it is refused, not written over.)
        if (files.get(DESIGN_FILE)).is_none_or(|design| design.len() <= BYTES) {
            let design = Design::waiting(&files, kind == Kind::Slides);
            files.insert(DESIGN_FILE.to_owned(), design.write());
        }
        let mut payload = Self::checked(kind, DESIGN_FILE.to_owned(), files)?;
        payload.diagnostics.dropped_keys = dropped_keys;
        Ok(payload)
    }

    pub(crate) fn single(kind: Kind, entry: &str, data: Vec<u8>) -> Result<Self, Problem> {
        Self::checked(
            kind,
            entry.to_owned(),
            BTreeMap::from([(entry.to_owned(), data)]),
        )
    }

    /// `files` held to every limit of one version.
    pub(crate) fn checked(
        kind: Kind,
        entry: String,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<Self, Problem> {
        if files.len() > limits::FILES_PER_VERSION {
            return Problem::refused(format!(
                "More than {} files, the limit for one version.",
                limits::FILES_PER_VERSION
            ));
        }
        for (name, data) in &files {
            if !is_safe_name(name) {
                return Problem::refused(format!(
                    "{} isn't a name Aere can store.",
                    shown_name(name)
                ));
            }
            if data.len() > file_limit_for(kind, name) {
                return Problem::refused(over_file_limit_for(kind, name));
            }
        }
        if matches!(kind, Kind::Doc | Kind::Diagram)
            && files
                .get(&entry)
                .is_some_and(|data| data.len() > limits::TEXT_BYTES)
        {
            return Problem::refused(format!(
                "{} is over 2 MB, the limit for a {}'s text.",
                shown_name(&entry),
                kind.name()
            ));
        }
        // (PowerShell writes it with ">". A page in it would be shown as its text.)
        if !matches!(kind, Kind::Image | Kind::Video)
            && files.get(&entry).is_some_and(|data| is_wide(data))
        {
            return Problem::refused(format!(
                "{} is UTF-16 text. Save it as UTF-8.",
                shown_name(&entry)
            ));
        }
        if kind.is_design() {
            // (One that isn't read any more would lose all that is on the canvas.)
            if files.get(&entry).is_some_and(|data| data.len() > BYTES) {
                return Problem::refused("design.json is over 4 MB, the limit for it.");
            }
            let wide = (files.iter()).find(|(name, data)| is_page(name) && is_wide(data));
            if let Some((name, _)) = wide {
                return Problem::refused(format!(
                    "{} is UTF-16 text. Save it as UTF-8.",
                    shown_name(name)
                ));
            }
        }
        let diagnostics = Diagnostics::of(
            kind,
            &files,
            kind.is_design()
                .then(|| Design::of_kind(&files, kind == Kind::Slides))
                .as_ref(),
            Vec::new(),
        );
        let payload = Self {
            kind,
            entry,
            files,
            is_one_page: false,
            widthless: Vec::new(),
            diagnostics,
        };
        if payload.bytes() > version_limit(kind) {
            return Problem::refused(if kind == Kind::Video {
                "Over 50 MB, the limit for one video version."
            } else {
                "Over 25 MB, the limit for one version."
            });
        }
        if !payload.files.contains_key(&payload.entry) {
            return Problem::refused(format!("{} is missing.", shown_name(&payload.entry)));
        }
        Ok(payload)
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The pages of a design, as an agent handed it over, for which neither `design.json` nor their viewport gives a width.
    pub fn widthless(&self) -> &[String] {
        &self.widthless
    }

    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    /// Set widthless frames from a partial save (used by the core after awaiting width).
    pub fn set_widthless(&mut self, widthless: Vec<String>) {
        self.widthless = widthless;
    }

    pub fn is_one_page(&self) -> bool {
        self.is_one_page
    }

    /// The file that is the artifact: "index.html", "design.json", "doc.md", "diagram.mmd", "diagram.svg", "image.png".
    pub fn entry(&self) -> &str {
        &self.entry
    }

    /// Each file's name with its folders ("img/one.png"), and its bytes.
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    pub fn bytes(&self) -> usize {
        self.files.values().map(Vec::len).sum()
    }

    /// As it is saved outside Aere: what a browser runs is held back there too, as far as a file can say so. Another file that it may take for a
    /// page ("feed.xml") becomes a text ("feed.xml.txt").
    ///
    /// Of a design, its pages with the dials as they stand, and what they show: `design.json` is only Aere's.
    pub fn for_browsers(mut self) -> Self {
        if self.kind.is_design() {
            let design = Design::of(&self.files);
            self.files.remove(DESIGN_FILE);
            let dials = design.dialled_html();
            for (_, page) in self.files.iter_mut().filter(|(name, _)| is_page(name)) {
                *page = dialled(page, &dials);
            }
        }
        let mut as_text = Vec::new();
        for (name, data) in &mut self.files {
            match for_browsers(name, data) {
                Some(Cow::Owned(held)) => *data = held,
                Some(Cow::Borrowed(_)) => {}
                None => as_text.push(name.clone()),
            }
        }
        for name in as_text {
            let data = self.files.remove(&name).unwrap_or_default();
            let mut name = name + ".txt";
            // (Also not a folder's, nor one that a Mac takes for the same.)
            let is_in = |of: &str, name: &str| {
                (of.get(..name.len())).is_some_and(|start| start.eq_ignore_ascii_case(name))
                    && matches!(of.as_bytes().get(name.len()), None | Some(b'/'))
            };
            while self.files.keys().any(|of| is_in(of, &name)) {
                name += ".txt";
            }
            self.files.insert(name, data);
        }
        self
    }

    /// The design `self` with the one page of `new` as `file` (`None`: as its only frame). The other frames, and where all of them stand, stay.
    pub fn with_frame(mut self, file: Option<&str>, new: &Self) -> Result<Self, Problem> {
        let mut pages = new.files.iter().filter(|(name, _)| is_page(name));
        let (Some((_, page)), None) = (pages.next(), pages.next()) else {
            return Problem::refused(
                "file is for one page: give content, or path to one .html file.",
            );
        };
        let is_slides = self.kind == Kind::Slides;
        let mut design = Design::waiting(&self.files, is_slides);
        let first = design.frames.first().map(|frame| frame.file.clone());
        let Some(file) = file.map(str::to_owned).or(first) else {
            let what = if is_slides { "slide" } else { "frame" };
            return Problem::refused(format!(
                "There is no {what} yet. Say with file what to call it."
            ));
        };
        if !design.frames.iter().any(|frame| frame.file == file) {
            let width = width_of(page).or(design.last_width());
            if !design.add(&file, width.unwrap_or(WIDE)) {
                let what = if is_slides { "slide" } else { "frame" };
                return Problem::refused(format!("There is no room for another {what}."));
            }
        }
        self.files.insert(DESIGN_FILE.to_owned(), design.write());
        self.files.insert(file, page.clone());
        Self::design(self.files, self.kind, true)
    }

    /// A single file (or content) handed over on top of a base: keeps the base's other files.
    pub fn overlay_payload(base: &Self, incoming: &Self) -> Result<Self, Problem> {
        let kind = base.kind;
        if incoming.kind() != kind {
            return Problem::refused(format!(
                "These are {} files, and a {} needs {}.",
                incoming.kind().name(),
                kind.name(),
                kind.name()
            ));
        }
        let mut merged = base.files.clone();
        match kind {
            Kind::Image => {
                merged.retain(|name, _| !name.starts_with("image."));
                merged.extend(incoming.files.clone());
                Self::checked(kind, incoming.entry().to_owned(), merged)
            }
            Kind::Video => {
                merged.retain(|name, _| !name.starts_with("video."));
                merged.extend(incoming.files.clone());
                Self::checked(kind, incoming.entry().to_owned(), merged)
            }
            Kind::Diagram => {
                for name in ["diagram.mmd", "diagram.svg"] {
                    if incoming.entry() != name {
                        merged.remove(name);
                    }
                }
                merged.extend(incoming.files.clone());
                Self::checked(kind, incoming.entry().to_owned(), merged)
            }
            Kind::Page | Kind::Doc => {
                merged.extend(incoming.files.clone());
                Self::checked(kind, incoming.entry().to_owned(), merged)
            }
            Kind::Design | Kind::Slides => {
                if incoming.is_one_page() {
                    let design = Design::waiting(&base.files, kind == Kind::Slides);
                    let Some(only) = design.frames.first().map(|frame| frame.file.clone()) else {
                        return Problem::refused("The base design has no frame to overlay.");
                    };
                    if design.frames.len() != 1 {
                        return Problem::refused(format!(
                            "The base design has {} {}. Pass path, or edit it with edit_artifact/update_artifact and file.",
                            design.frames.len(),
                            if kind == Kind::Slides {
                                "slides"
                            } else {
                                "frames"
                            }
                        ));
                    }
                    let page = incoming
                        .files
                        .iter()
                        .find(|(name, _)| name.as_str() != DESIGN_FILE && is_page(name.as_str()))
                        .map(|(_, data)| data.clone());
                    let Some(page) = page else {
                        return Problem::refused("That file has no HTML page to overlay.");
                    };
                    merged.insert(only, page);
                } else {
                    merged.extend(incoming.files.clone());
                }
                Self::design(merged, kind, true)
            }
        }
    }

    /// A folder handed over on top of a base: only the files in the folder are replaced or added.
    pub(crate) fn overlay_folder(base: &Self, incoming: &Files) -> Result<Self, Problem> {
        let kind = base.kind;
        if matches!(kind, Kind::Image | Kind::Video | Kind::Diagram) {
            return Problem::refused(format!(
                "A {} is one file: pass the file's path, not a folder.",
                kind.name()
            ));
        }
        let mut merged = base.files.clone();
        merged.extend(incoming.clone());
        if kind.is_design() {
            Self::design(merged, kind, true)
        } else {
            Self::checked(kind, base.entry.to_owned(), merged)
        }
    }

    /// The same files, one of them with other bytes.
    pub fn with(mut self, name: &str, data: Vec<u8>) -> Result<Self, Problem> {
        self.files.insert(name.to_owned(), data);
        if self.kind.is_design() {
            return Self::design(self.files, self.kind, true);
        }
        Self::checked(self.kind, self.entry, self.files)
    }
}

pub(crate) fn extension(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or(name);
    last.rsplit_once('.')
        .map_or(String::new(), |(_, extension)| {
            extension.to_ascii_lowercase()
        })
}

pub(crate) fn file_limit(name: &str) -> usize {
    if extension(name) == "svg" {
        limits::SVG_BYTES
    } else {
        limits::FILE_BYTES
    }
}

pub(crate) fn file_limit_for(kind: Kind, name: &str) -> usize {
    if kind == Kind::Video {
        limits::VIDEO_BYTES
    } else {
        file_limit(name)
    }
}

pub(crate) fn version_limit(kind: Kind) -> usize {
    if kind == Kind::Video {
        limits::VIDEO_BYTES
    } else {
        limits::VERSION_BYTES
    }
}

pub(crate) fn over_file_limit(name: &str) -> String {
    format!(
        "{} is over the limit for one file (20 MB, SVG 2 MB).",
        shown_name(name)
    )
}

pub(crate) fn over_file_limit_for(kind: Kind, name: &str) -> String {
    if kind == Kind::Video {
        format!("{} is over the 50 MB limit for a video.", shown_name(name))
    } else {
        over_file_limit(name)
    }
}

/// A file's name with its folders, as Aere stores and serves it: never a way up or out, nothing that doesn't show, and no part that begins
/// with a dot (those names are Aere's own).
pub fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= limits::NAME_BYTES
        && !name.contains('\\')
        && !name.chars().any(is_unseen)
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}

fn looks_like_svg(text: &str) -> bool {
    let head: String = text
        .trim_start()
        .chars()
        .take(512)
        .collect::<String>()
        .to_ascii_lowercase();
    head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))
}

/// Begins with the mark of UTF-16 or UTF-32.
pub(crate) fn is_wide(data: &[u8]) -> bool {
    matches!(
        data,
        [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..] | [0, 0, 0xFE, 0xFF, ..]
    )
}

/// What a picture is by its first bytes, whatever its name says: "png", "jpg", "gif" or "webp".
pub(crate) fn image_type(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("webp"),
        _ => None,
    }
}

/// What a video is by its first bytes: "mp4", "mov" or "webm".
/// Rejects non-video ISO BMFF containers (HEIC, AVIF, M4A) and Matroska (.mkv).
pub(crate) fn video_type(data: &[u8], ext: &str) -> Option<&'static str> {
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        let size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        if size < 12 {
            return None;
        }
        let brand = &data[8..12];
        if brand == b"qt  " {
            return Some("mov");
        }
        let is_mp4_video = matches!(
            brand,
            b"isom"
                | b"iso2"
                | b"iso3"
                | b"iso4"
                | b"iso5"
                | b"iso6"
                | b"mp41"
                | b"mp42"
                | b"avc1"
                | b"M4V "
                | b"M4VP"
                | b"dash"
                | b"MSNV"
                | b"3gp4"
                | b"3gp5"
                | b"3gp6"
                | b"3gp7"
                | b"3g2a"
        );
        if is_mp4_video {
            return Some(if ext == "mov" { "mov" } else { "mp4" });
        }
        return None;
    }
    if data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        let head = &data[..data.len().min(64)];
        let has_webm = head.windows(4).any(|window| window == b"webm");
        let has_mkv = head.windows(8).any(|window| window == b"matroska");
        if has_webm || (ext == "webm" && !has_mkv) {
            return Some("webm");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Drawn;

    fn refusal(result: Result<Payload, Problem>) -> String {
        match result {
            Err(Problem::Refused(words)) => words,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_design_that_grew_too_large_is_refused_and_not_emptied() {
        for kind in [Kind::Design, Kind::Slides] {
            let line = format!("{{\"frames\": [], \"notes\": \"{}\"}}", "a".repeat(BYTES));
            let files = Files::from([(DESIGN_FILE.to_owned(), line.into_bytes())]);
            assert!(Payload::drawn(files, kind).is_err());
        }
    }

    /// (As `testTheAgentHearsWhichFramesNobodyGaveAWidth` in aere-browser.)
    #[test]
    fn a_frame_that_nobody_gave_a_width_is_known() {
        const PLAIN: &str = "<style>body { width: 375px }</style><h1>Pay</h1>";
        let made = |frames: Option<&str>| {
            let cart = r#"<meta name="viewport" content="width=390"><h1>Cart</h1>"#;
            let mut files = Files::from([
                ("cart.html".to_owned(), cart.into()),
                ("pay.html".to_owned(), PLAIN.into()),
            ]);
            if let Some(frames) = frames {
                let design = format!(r#"{{"frames":[{frames}]}}"#);
                files.insert(DESIGN_FILE.to_owned(), design.into_bytes());
            }
            Payload::design(files, Kind::Design, false).unwrap()
        };
        let stand = |payload: &Payload| {
            let frames = Design::read(&payload.files()[DESIGN_FILE]).frames;
            Vec::from_iter(frames.iter().map(|frame| (frame.x, frame.width)))
        };
        assert_eq!(made(None).widthless(), ["pay.html"]);
        // What `design.json` leaves out, the page's viewport says, and the next one stands beside it.
        let listed = made(Some(
            r#"{"file":"cart.html"},{"file":"pay.html","width":"375"}"#,
        ));
        assert_eq!(stand(&listed), [(0., 390.), (486., 1_280.)]);
        assert_eq!(listed.widthless(), ["pay.html"]);
        let given = made(Some(
            r#"{"file":"cart.html","width":800},{"file":"pay.html","width":375}"#,
        ));
        assert_eq!(stand(&given), [(0., 800.), (896., 375.)]);
        assert!(given.widthless().is_empty());
        let twice = made(Some(
            r#"{"file":"pay.html"},{"file":"pay.html","width":375}"#,
        ));
        assert_eq!(twice.widthless(), ["pay.html"]);
        let content = |kind| Payload::from_content(PLAIN, kind).unwrap();
        assert_eq!(content(Kind::Design).widthless(), ["page.html"]);
        assert!(content(Kind::Slides).widthless().is_empty());
        assert!(content(Kind::Page).widthless().is_empty());
    }

    /// (As `testAFrameWithoutAPageWaitsForItsWidth` in aere-browser.)
    #[test]
    fn a_frame_listed_before_its_page_is_as_wide_as_the_page_says() {
        const PHONE: &str = r#"<meta name="viewport" content="width=390"><h1>Pay</h1>"#;
        let widths = |payload: &Payload| {
            let frames = Design::read(&payload.files()[DESIGN_FILE]).frames;
            Vec::from_iter(frames.iter().map(|frame| frame.width))
        };
        let page = |text| Payload::from_content(text, Kind::Design).unwrap();
        let listed = r#"{"frames":[{"file":"page.html","width":800},{"file":"pay.html"},{"file":"wide.html","width":1280}]}"#;
        let waits = page(PHONE).with(DESIGN_FILE, listed.into()).unwrap();
        assert_eq!(widths(&waits), [800., 1_280., 1_280.]);
        // It waits on while another page comes, which is as wide as the last one that has a width.
        let first = r#"{"frames":[{"file":"page.html","width":800},{"file":"pay.html"}]}"#;
        let first = page(PHONE).with(DESIGN_FILE, first.into()).unwrap();
        let more = first
            .with_frame(Some("home.html"), &page("<p>Home</p>"))
            .unwrap();
        assert_eq!(widths(&more), [800., 1_280., 800.]);
        let more = waits
            .with_frame(Some("home.html"), &page("<p>Home</p>"))
            .unwrap();
        let all = more.with_frame(Some("pay.html"), &page(PHONE)).unwrap();
        // A width that was given stays, whatever the page says.
        let all = all.with_frame(Some("wide.html"), &page(PHONE)).unwrap();
        assert_eq!(widths(&all), [800., 390., 1_280., 1_280.]);
    }

    /// (As `testFramesBesideOneThatWaitsStandClear` in aere-browser.)
    #[test]
    fn frames_beside_one_that_waits_stand_clear() {
        let places = |payload: &Payload| {
            let frames = Design::read(&payload.files()[DESIGN_FILE]).frames;
            Vec::from_iter(frames.iter().map(|frame| frame.x))
        };
        let page = |width: u32| {
            let page = format!(r#"<meta name="viewport" content="width={width}">"#);
            Payload::from_content(&page, Kind::Design).unwrap()
        };
        let came = |to: &Payload, width| {
            places(
                &to.clone()
                    .with_frame(Some("pay.html"), &page(width))
                    .unwrap(),
            )
        };
        let listed =
            r#"{"frames":[{"file":"pay.html"},{"file":"done.html"},{"file":"far.html","x":9000}]}"#;
        let stored = page(1).with(DESIGN_FILE, listed.into()).unwrap();
        assert_eq!(came(&stored, 1_920), [0., 2_016., 9_000.]);
        assert_eq!(came(&stored, 390), [0., 486., 9_000.]);
        // The person does something else on the canvas, which writes all it shows: they still wait.
        let base = &stored.files()[DESIGN_FILE];
        let shown = String::from_utf8(Design::read(base).write()).unwrap();
        let change = |shown: String| {
            let drawn = Drawn {
                design: shown.into_bytes(),
                files: BTreeMap::new(),
            };
            let files = Design::applying(&drawn, Some(base), stored.files().clone());
            Payload::drawn(files, Kind::Design).unwrap()
        };
        let note = r#"  ], "notes": [{"id":"note","text":"Hello"}]"#;
        let noted = change(shown.replacen("  ]", note, 1));
        assert_eq!(Design::read(&noted.files()[DESIGN_FILE]).notes.len(), 1);
        assert_eq!(came(&noted, 390), [0., 486., 9_000.]);
        // They draw on it: the line keeps to what it was drawn on.
        let line = r#"  ], "lines": [{"id":"line","points":[1400,0,1500,90]}]"#;
        let drawn_on = change(shown.replacen("  ]", line, 1));
        assert_eq!(came(&drawn_on, 390), [0., 1_376., 9_000.]);
        // They pick a size for the one that waits, as wide as it is shown: that is its width now.
        let sized = shown.replacen("\"y\":0", "\"y\":0,\"height\":800", 1);
        assert_eq!(came(&change(sized), 390), [0., 1_376., 9_000.]);
        // They move the one that waits: the other stays where they see it.
        let moved = change(shown.replacen("\"x\":0", "\"x\":3000", 1));
        assert_eq!(places(&moved), [3_000., 1_376., 9_000.]);
        assert_eq!(came(&moved, 390), [3_000., 1_376., 9_000.]);
    }

    #[test]
    fn slides_stand_in_the_order_of_their_names_and_are_always_slides() {
        let page = b"<h1>One</h1>".to_vec();
        let settled = |kind, files: &[(&str, &[u8])]| {
            let files = files
                .iter()
                .map(|(name, data)| ((*name).to_owned(), data.to_vec()));
            let payload = Payload::design(files.collect(), kind, false).unwrap();
            let design = Design::read(&payload.files()[DESIGN_FILE]);
            assert_eq!(design.is_slides, kind == Kind::Slides);
            design
        };
        let names = |design: &Design| {
            let names = design.frames.iter().map(|frame| frame.file.clone());
            names.collect::<Vec<_>>()
        };
        let plain = ["slide-10.html", "slide-2.html", "slide-1.html"].map(|name| (name, &*page));
        let plain = settled(Kind::Slides, &plain);
        assert_eq!(
            names(&plain),
            ["slide-1.html", "slide-2.html", "slide-10.html"]
        );
        // An agent that wrote it like a design, with places and sizes, still made slides.
        let given = br#"{"frames":[{"file":"b.html","width":390,"x":900},{"file":"a.html"}],"notes":[{"x":1,"y":1,"text":"Hi"}]}"#;
        let pages = [
            ("a.html", &*page),
            ("b.html", &*page),
            (DESIGN_FILE, &given[..]),
        ];
        let given = settled(Kind::Slides, &pages);
        assert_eq!(names(&given), ["b.html", "a.html"]);
        for frame in &given.frames {
            assert_eq!((frame.width, frame.height), (1_280., Some(720.)));
        }
        assert!(given.notes.is_empty());
        // And a design isn't slides, whatever its file says.
        let not = br#"{"slides":true,"frames":[{"file":"a.html"}]}"#;
        settled(Kind::Design, &[("a.html", &*page), (DESIGN_FILE, &not[..])]);

        let one = Payload::from_content("<h1>One</h1>", Kind::Slides).unwrap();
        let files: Vec<_> = one.files().keys().map(String::as_str).collect();
        assert_eq!(files, [DESIGN_FILE, "slide-1.html"]);
    }

    #[test]
    fn a_saved_file_never_takes_anothers_place() {
        let files = [
            "index.html",
            "a.xml",
            "a.xml.txt",
            "img/a.xml",
            "b.xml",
            "B.xml.txt/c.js",
        ];
        let files = files.map(|name| (name.to_owned(), format!("<{name}/>").into_bytes()));
        let saved = Payload::checked(Kind::Page, "index.html".into(), files.into()).unwrap();
        let saved = saved.for_browsers();
        let said = |name: &str| String::from_utf8(saved.files()[name].clone()).unwrap();
        assert_eq!(said("a.xml.txt"), "<a.xml.txt/>");
        assert_eq!(said("a.xml.txt.txt"), "<a.xml/>");
        assert_eq!(said("img/a.xml.txt"), "<img/a.xml/>");
        assert!(said("index.html").ends_with("<index.html/>"));
        assert_eq!(said("b.xml.txt.txt"), "<b.xml/>");
        assert_eq!(saved.files().len(), 6);
    }

    #[test]
    fn content_picks_the_kinds_entry() {
        for (text, kind, entry) in [
            ("<p>", Kind::Page, "index.html"),
            ("# a", Kind::Doc, "doc.md"),
            ("graph TD", Kind::Diagram, "diagram.mmd"),
            ("\n <SVG/>", Kind::Diagram, "diagram.svg"),
            (
                "<?xml version='1.0'?><!-- a --><svg/>",
                Kind::Diagram,
                "diagram.svg",
            ),
            ("<?xml version='1.0'?><html/>", Kind::Diagram, "diagram.mmd"),
        ] {
            let payload = Payload::from_content(text, kind).unwrap();
            assert_eq!((payload.entry(), payload.kind()), (entry, kind));
            assert_eq!(payload.files()[entry], text.as_bytes());
        }
        assert!(refusal(Payload::from_content("x", Kind::Image)).contains("not content"));
    }

    #[test]
    fn content_is_held_to_its_bytes() {
        assert!(Payload::from_content(&"a".repeat(limits::CONTENT_BYTES), Kind::Doc).is_ok());
        let words = refusal(Payload::from_content(
            &"é".repeat(limits::CONTENT_BYTES / 2 + 1),
            Kind::Doc,
        ));
        assert!(words.contains("2 MB"), "{words}");
    }

    #[test]
    fn a_version_is_held_to_its_limits() {
        let files = |names: Vec<(String, usize)>| {
            let mut files: BTreeMap<_, _> = names
                .into_iter()
                .map(|(name, size)| (name, vec![0; size]))
                .collect();
            files.insert("index.html".into(), vec![]);
            Payload::checked(Kind::Page, "index.html".into(), files)
        };
        let many = |count: usize| (0..count).map(|n| (format!("f{n}"), 1)).collect::<Vec<_>>();
        assert!(files(many(limits::FILES_PER_VERSION - 1)).is_ok());
        assert!(refusal(files(many(limits::FILES_PER_VERSION))).contains("200 files"));
        assert!(files(vec![("a.bin".into(), limits::FILE_BYTES)]).is_ok());
        assert!(refusal(files(vec![("a.bin".into(), limits::FILE_BYTES + 1)])).contains("a.bin"));
        assert!(files(vec![("a.SVG".into(), limits::SVG_BYTES)]).is_ok());
        assert!(refusal(files(vec![("a.SVG".into(), limits::SVG_BYTES + 1)])).contains("SVG 2 MB"));
        let half = limits::VERSION_BYTES / 2;
        assert!(files(vec![("a".into(), half), ("b".into(), half)]).is_ok());
        assert!(refusal(files(vec![("a".into(), half), ("b".into(), half + 1)])).contains("25 MB"));
        assert!(refusal(files(vec![("a\nb".into(), 1)])).starts_with("a?b isn't a name"));
        assert!(
            refusal(Payload::checked(
                Kind::Page,
                "index.html".into(),
                BTreeMap::new()
            ))
            .contains("missing")
        );
    }

    #[test]
    fn a_name_never_leads_out() {
        for good in [
            "index.html",
            "a/b/c.png",
            "ünï.txt",
            "a b.css",
            "a..b",
            "x.",
        ] {
            assert!(is_safe_name(good), "{good}");
        }
        let long = "a".repeat(limits::NAME_BYTES + 1);
        for bad in [
            "",
            "/a",
            "a/",
            "a//b",
            ".",
            "..",
            "a/../b",
            "a/./b",
            "../a",
            ".git/x",
            ".aere-view.html",
            "a/.b",
            "a\\b",
            "..\\a",
            "a\nb",
            "a\0b",
            "a\u{202E}b",
            "a\u{2028}b",
            &long,
        ] {
            assert!(!is_safe_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_picture_is_what_its_bytes_say() {
        assert_eq!(image_type(b"\x89PNG\r\n"), Some("png"));
        assert_eq!(image_type(b"\xFF\xD8\xFF\xE0"), Some("jpg"));
        assert_eq!(image_type(b"GIF89a"), Some("gif"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        for other in [
            &b""[..],
            b"\x89PN",
            b"RIFF\0\0\0\0WAVE",
            b"RIFF",
            b"<svg",
            b"\xFF\xD8",
        ] {
            assert_eq!(image_type(other), None);
        }
    }

    #[test]
    fn its_debug_words_hold_nothing_of_it() {
        let payload = Payload::from_content("a secret", Kind::Doc).unwrap();
        assert_eq!(format!("{payload:?}"), "Payload(doc, 1 files, 8 bytes)");
    }

    #[test]
    fn a_file_that_is_changed_is_held_to_the_limits_too() {
        let files = BTreeMap::from([
            ("index.html".to_owned(), vec![]),
            ("a.svg".to_owned(), vec![]),
            ("b".to_owned(), vec![0; limits::FILE_BYTES]),
        ]);
        let page = Payload::checked(Kind::Page, "index.html".into(), files).unwrap();
        let drawing = |bytes: usize| page.clone().with("a.svg", vec![b'x'; bytes]);
        assert!(drawing(limits::SVG_BYTES).is_ok());
        assert!(refusal(drawing(limits::SVG_BYTES + 1)).contains("a.svg is over the limit"));
        let left = limits::VERSION_BYTES - limits::FILE_BYTES;
        assert!(page.clone().with("index.html", vec![b'x'; left]).is_ok());
        assert!(refusal(page.with("index.html", vec![b'x'; left + 1])).contains("Over 25 MB"));
    }

    #[test]
    fn what_aere_draws_has_a_smaller_limit() {
        let text = |kind, bytes| Payload::single(kind, "a", vec![b'x'; bytes]);
        for kind in [Kind::Doc, Kind::Diagram] {
            assert!(text(kind, limits::TEXT_BYTES).is_ok());
            assert!(refusal(text(kind, limits::TEXT_BYTES + 1)).contains("is over 2 MB"));
        }
        assert!(text(Kind::Page, limits::TEXT_BYTES + 1).is_ok());
    }

    #[test]
    fn a_video_is_what_its_bytes_say() {
        let ftyp = |brand: &[u8; 4]| {
            let mut data = vec![0, 0, 0, 16, b'f', b't', b'y', b'p'];
            data.extend_from_slice(brand);
            data.extend_from_slice(&[0, 0, 0, 0]);
            data
        };
        assert_eq!(video_type(&ftyp(b"isom"), "mp4"), Some("mp4"));
        assert_eq!(video_type(&ftyp(b"mp42"), "mp4"), Some("mp4"));
        assert_eq!(video_type(&ftyp(b"avc1"), ""), Some("mp4"));
        assert_eq!(video_type(&ftyp(b"qt  "), "mov"), Some("mov"));
        assert_eq!(video_type(&ftyp(b"qt  "), "mp4"), Some("mov"));
        assert_eq!(video_type(&ftyp(b"isom"), "mov"), Some("mov"));
        let webm = b"\x1A\x45\xDF\xA3\x9F\x42\x82\x84webm";
        assert_eq!(video_type(webm, "webm"), Some("webm"));
        assert_eq!(video_type(webm, ""), Some("webm"));
        assert_eq!(
            video_type(b"\x1A\x45\xDF\xA3\x01\x02", "webm"),
            Some("webm")
        );
        // Non-video containers and malformed headers are refused.
        for (other, ext) in [
            (&b""[..], "mp4"),
            (&b"\x89PNG\r\n"[..], "mp4"),
            (&b"<html></html>"[..], "mp4"),
            (&b"\x00\x00\x00\x08ftypisom"[..], "mp4"),
            (&b"\x00\x00\x00\x10ftypis"[..], "mp4"),
            (&b"\x1A\x45\xDF\xA3\x42\x82\x88matroska"[..], "webm"),
            (&b"\x1A\x45\xDF\xA3\x01\x02"[..], "mkv"),
        ] {
            assert_eq!(video_type(other, ext), None, "{ext}");
        }
        for bad_brand in [b"heic", b"avif", b"M4A ", b"jp2 "] {
            assert_eq!(video_type(&ftyp(bad_brand), "mp4"), None);
        }
    }

    #[test]
    fn video_payload_rules_and_limits() {
        assert!(refusal(Payload::from_content("x", Kind::Video)).contains("not content"));
        let mp4 = Payload::single(Kind::Video, "video.mp4", vec![0; 16]).unwrap();
        let mov = Payload::single(Kind::Video, "video.mov", vec![1; 16]).unwrap();
        let overlaid = Payload::overlay_payload(&mp4, &mov).unwrap();
        assert_eq!(overlaid.entry(), "video.mov");
        assert_eq!(overlaid.files().len(), 1);
        assert!(refusal(Payload::overlay_folder(&mp4, mov.files())).contains("not a folder"));
        // Video allows >25 MB (up to 50 MB) and refuses >50 MB.
        let big = Payload::single(Kind::Video, "video.mp4", vec![0; limits::VERSION_BYTES + 1]);
        assert!(big.is_ok());
        let too_big = Payload::single(Kind::Video, "video.mp4", vec![0; limits::VIDEO_BYTES + 1]);
        assert!(refusal(too_big).contains("50 MB"));
    }

    #[test]
    fn the_longest_names_and_heads() {
        assert!(is_safe_name(&"a".repeat(limits::NAME_BYTES)));
        assert!(!is_safe_name(&"a".repeat(limits::NAME_BYTES + 1)));
        let head = |gap: usize| format!("<?xml{}<svg/>", " ".repeat(gap));
        assert!(looks_like_svg(&head(500)));
        assert!(!looks_like_svg(&head(600)));
    }
}
