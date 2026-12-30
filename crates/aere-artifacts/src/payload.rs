use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use crate::design::{BYTES, DESIGN_FILE, Design, Files, WIDE, is_page, width_of};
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
    /// Markdown.
    Doc,
    /// Mermaid or SVG.
    Diagram,
    /// PNG, JPEG, WebP or GIF.
    Image,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Page,
        Self::Design,
        Self::Doc,
        Self::Diagram,
        Self::Image,
    ];

    /// "page"
    pub fn name(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Design => "design",
            Self::Doc => "doc",
            Self::Diagram => "diagram",
            Self::Image => "image",
        }
    }

    /// The person changes it right where it is shown: a design on its canvas, a document by typing in it.
    pub fn is_typed_in(self) -> bool {
        matches!(self, Self::Design | Self::Doc)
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
            Kind::Design if content.trim_start().starts_with('<') => {
                return Self::one_page(content.as_bytes().to_vec());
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
        };
        Self::single(kind, entry, content.as_bytes().to_vec())
    }

    /// A design with one frame.
    pub(crate) fn one_page(page: Vec<u8>) -> Result<Self, Problem> {
        let mut payload = Self::design(Design::of_page(page), false)?;
        payload.is_one_page = true;
        Ok(payload)
    }

    /// A design as it is stored: its `design.json` as the canvas writes it (what can't be drawn is left out), every frame with its page.
    /// Pages that came without a `design.json` are its frames, side by side. `may_wait`: a frame's page may come later (an agent draws them
    /// one by one).
    pub(crate) fn design(mut files: Files, may_wait: bool) -> Result<Self, Problem> {
        let is_given = files.contains_key(DESIGN_FILE);
        let mut design = Design::of(&files);
        if !is_given {
            design.add_pages(&files);
        }
        if design.frames.is_empty() {
            return Problem::refused(if is_given {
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
        Self::checked(Kind::Design, DESIGN_FILE.to_owned(), files)
    }

    /// A design as the person left it on its canvas: also without a frame.
    pub(crate) fn drawn(files: Files) -> Result<Self, Problem> {
        Self::checked(Kind::Design, DESIGN_FILE.to_owned(), files)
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
            if data.len() > file_limit(name) {
                return Problem::refused(over_file_limit(name));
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
        if kind != Kind::Image && files.get(&entry).is_some_and(|data| is_wide(data)) {
            return Problem::refused(format!(
                "{} is UTF-16 text. Save it as UTF-8.",
                shown_name(&entry)
            ));
        }
        if kind == Kind::Design {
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
        let payload = Self {
            kind,
            entry,
            files,
            is_one_page: false,
        };
        if payload.bytes() > limits::VERSION_BYTES {
            return Problem::refused("Over 25 MB, the limit for one version.");
        }
        if !payload.files.contains_key(&payload.entry) {
            return Problem::refused(format!("{} is missing.", shown_name(&payload.entry)));
        }
        Ok(payload)
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) fn is_one_page(&self) -> bool {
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
        if self.kind == Kind::Design {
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
    pub(crate) fn with_frame(mut self, file: Option<&str>, new: &Self) -> Result<Self, Problem> {
        let mut pages = new.files.iter().filter(|(name, _)| is_page(name));
        let (Some((_, page)), None) = (pages.next(), pages.next()) else {
            return Problem::refused(
                "file is for one page: give content, or path to one .html file.",
            );
        };
        let mut design = Design::of(&self.files);
        let first = design.frames.first().map(|frame| frame.file.clone());
        let Some(file) = file.map(str::to_owned).or(first) else {
            return Problem::refused("The design has no frame yet. Say with file what to call it.");
        };
        if !design.frames.iter().any(|frame| frame.file == file) {
            let width = width_of(page).or(design.frames.last().map(|frame| frame.width));
            if !design.add(&file, width.unwrap_or(WIDE)) {
                return Problem::refused("The design has no room for another frame.");
            }
        }
        self.files.insert(DESIGN_FILE.to_owned(), design.write());
        self.files.insert(file, page.clone());
        Self::design(self.files, true)
    }

    /// The same files, one of them with other bytes.
    pub(crate) fn with(mut self, name: &str, data: Vec<u8>) -> Result<Self, Problem> {
        self.files.insert(name.to_owned(), data);
        if self.kind == Kind::Design {
            return Self::design(self.files, true);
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

pub(crate) fn over_file_limit(name: &str) -> String {
    format!(
        "{} is over the limit for one file (20 MB, SVG 2 MB).",
        shown_name(name)
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(result: Result<Payload, Problem>) -> String {
        match result {
            Err(Problem::Refused(words)) => words,
            other => panic!("not refused: {other:?}"),
        }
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
    fn the_longest_names_and_heads() {
        assert!(is_safe_name(&"a".repeat(limits::NAME_BYTES)));
        assert!(!is_safe_name(&"a".repeat(limits::NAME_BYTES + 1)));
        let head = |gap: usize| format!("<?xml{}<svg/>", " ".repeat(gap));
        assert!(looks_like_svg(&head(500)));
        assert!(!looks_like_svg(&head(600)));
    }
}
