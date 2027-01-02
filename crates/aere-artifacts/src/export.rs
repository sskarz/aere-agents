//! Saving a version outside Aere. A PDF, or a PNG of anything but a PNG, is made from the view that shows it: that is the host's.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::Path;

use uuid::Uuid;

use crate::payload::{Kind, Payload, extension};
use crate::problem::Problem;
use crate::words::{has_visible, is_unseen};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    // The version's own files, what browsers run made safe ([`Payload::for_browsers`]).
    Html,
    Folder,
    Markdown,
    Mermaid,
    Svg,
    /// The picture as it was made.
    Image,
    /// The video as it was made.
    Video,
    // Made from the view (a PNG of an artifact that is a PNG is its own file).
    Pdf,
    Png,
    /// A design's, or slides': a folder with a PNG of each frame.
    Frames,
    /// Slides' ([`crate::power_point`]).
    PowerPoint,
    /// [`Format::Folder`] in one file.
    Zip,
}

impl Format {
    pub fn title(self, kind: Kind) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Folder => "HTML Folder",
            Self::Markdown => "Markdown",
            Self::Mermaid => "Mermaid",
            Self::Svg => "SVG",
            Self::Image => "Original Image",
            Self::Video => "Video",
            Self::Pdf => "PDF",
            Self::Png => "PNG",
            Self::Frames if kind == Kind::Slides => "PNG, All Slides",
            Self::Frames => "PNG, All Frames",
            Self::PowerPoint => "PowerPoint",
            Self::Zip => "ZIP",
        }
    }

    /// "md". Empty for a folder.
    pub fn extension(self, entry: &str) -> String {
        match self {
            Self::Html => "html".into(),
            Self::Markdown => "md".into(),
            Self::Folder | Self::Frames => String::new(),
            Self::Mermaid | Self::Svg | Self::Image | Self::Video => extension(entry),
            Self::Pdf => "pdf".into(),
            Self::Png => "png".into(),
            Self::Zip => "zip".into(),
            Self::PowerPoint => "pptx".into(),
        }
    }
}

/// How a version can be saved.
pub fn formats(kind: Kind, entry: &str, files: usize) -> Vec<Format> {
    let own = match kind {
        Kind::Slides => {
            return vec![
                Format::PowerPoint,
                Format::Pdf,
                Format::Png,
                Format::Frames,
                Format::Folder,
                Format::Zip,
            ];
        }
        Kind::Design => {
            return vec![
                Format::Png,
                Format::Frames,
                Format::Pdf,
                Format::Folder,
                Format::Zip,
            ];
        }
        Kind::Page | Kind::Doc if files > 1 => Format::Folder,
        Kind::Page => Format::Html,
        Kind::Doc => Format::Markdown,
        Kind::Diagram if extension(entry) == "svg" => Format::Svg,
        Kind::Diagram => Format::Mermaid,
        Kind::Image if extension(entry) == "png" => return vec![Format::Png],
        Kind::Image => return vec![Format::Image, Format::Png],
        Kind::Video => return vec![Format::Video],
    };
    vec![own, Format::Pdf, Format::Png]
}

/// What Copy puts on the clipboard.
pub fn copy_title(kind: Kind, entry: &str) -> &'static str {
    match kind {
        Kind::Page => "Copy HTML",
        Kind::Design | Kind::Slides => "Copy Picture",
        Kind::Doc => "Copy Markdown",
        Kind::Diagram if extension(entry) == "svg" => "Copy SVG",
        Kind::Diagram => "Copy Mermaid",
        Kind::Image => "Copy Image",
        Kind::Video => "Copy Video",
    }
}

/// "Pricing page.pdf": a title made safe as a file's name, on every system.
pub fn file_name(title: &str, extension: &str) -> String {
    let mut base = title.trim();
    // ("report.pdf" saved as a PDF stays "report.pdf".)
    let end = base.len().saturating_sub(extension.len() + 1);
    if let Some(tail) = base.get(end..)
        && tail
            .strip_prefix('.')
            .is_some_and(|tail| tail.eq_ignore_ascii_case(extension))
    {
        base = &base[..end];
    }
    format!("{}.{extension}", safe(base, 255 - 16 - extension.len()))
}

/// The same for a folder. It has no ending: on a Mac one that is called "x.app" is opened like a file.
pub fn folder_name(title: &str) -> String {
    let mut name = safe(title, 255 - 16);
    while let Some((at, _)) = name
        .match_indices('.')
        .find(|(at, _)| name[at + 1..].starts_with(char::is_alphabetic))
    {
        name.replace_range(at..=at, "-");
    }
    name
}

/// A name without what separates folders or doesn't show, never hidden, and at most `bytes` long (which leaves room for " (99)").
fn safe(name: &str, bytes: usize) -> String {
    let name: String = name
        .chars()
        .filter(|c| !is_unseen(*c))
        .map(|c| if "/\\:*?\"<>|".contains(c) { '-' } else { c })
        .collect();
    let is_edge = |c: char| c == '.' || c.is_whitespace();
    let name = name.trim_matches(is_edge);
    let name = name[..name.floor_char_boundary(bytes)].trim_end_matches(is_edge);
    if !has_visible(name) {
        return "Untitled".into();
    }
    if is_device(name) {
        // (Before the first dot: after it, the name would still be the device's.)
        let (base, rest) = name.split_at(name.find('.').unwrap_or(name.len()));
        format!("{base}_{rest}")
    } else {
        name.into()
    }
}

/// Windows opens a device when a file is called that, whatever comes after a dot.
fn is_device(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let numbered = |start: &str| {
        base.strip_prefix(start)
            .is_some_and(|rest| rest.chars().count() == 1 && "0123456789¹²³".contains(rest))
    };
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str())
        || numbered("COM")
        || numbered("LPT")
}

/// Whether Windows would make a file of this name (one part of a path) as it is, and no other.
fn is_windows_name(part: &str) -> bool {
    !part.contains([':', '*', '?', '"', '<', '>', '|'])
        && !part.ends_with(['.', ' '])
        && !is_device(part)
}

/// Writes a version's files into a new folder `to`, all or none: beside it first (in a folder named by `id`, a new one), then moved into
/// place. Never over something that is there, even if the person was asked about replacing it: the name that was suggested is the artifact's
/// title, which an agent picks, and a folder that is replaced is gone.
pub fn write_folder(payload: &Payload, to: &Path, id: Uuid) -> Result<(), Problem> {
    write_folder_as(payload.files(), to, id, cfg!(windows))
}

/// The same for files that are no version, each beside the others.
pub fn write_files(files: &BTreeMap<String, Vec<u8>>, to: &Path, id: Uuid) -> Result<(), Problem> {
    write_folder_as(files, to, id, cfg!(windows))
}

/// A version's files in the folder `name`, as one zip file.
pub fn zipped(payload: &Payload, name: &str) -> Result<Vec<u8>, Problem> {
    let made = || {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (file, data) in payload.files() {
            zip.start_file(format!("{name}/{file}"), options)?;
            zip.write_all(data)?;
        }
        Ok::<_, zip::result::ZipError>(zip.finish()?.into_inner())
    };
    made().map_err(|error| Problem::Failed(format!("Aere couldn’t pack it: {error}.")))
}

fn write_folder_as(
    files: &BTreeMap<String, Vec<u8>>,
    to: &Path,
    id: Uuid,
    on_windows: bool,
) -> Result<(), Problem> {
    if on_windows
        && let Some(name) = files
            .keys()
            .find(|name| !name.split('/').all(is_windows_name))
    {
        return Problem::refused(format!("Windows can’t save a file named “{name}”."));
    }
    refuse_existing(to)?;
    if on_windows {
        // Windows would move a folder into a file's place, and not at all while another program looks into it. So it is written where it
        // belongs, in a folder that is certainly new. (Only a computer that stops meanwhile leaves half of it.)
        return write_new(files, to).map_err(failed);
    }
    let beside = to.with_file_name(format!(".aere-{id}"));
    write_new(files, &beside).map_err(failed)?;
    let placed = place(&beside, to);
    if placed.is_err() {
        let _ = fs::remove_dir_all(&beside);
    }
    placed
}

fn failed(error: io::Error) -> Problem {
    Problem::Failed(format!("Aere couldn’t save the folder: {error}."))
}

/// Makes `folder` with the files in it. On an error nothing of them is left.
fn write_new(files: &BTreeMap<String, Vec<u8>>, folder: &Path) -> io::Result<()> {
    fs::create_dir(folder)?;
    let written = write_into(files, folder);
    if written.is_err() {
        let _ = fs::remove_dir_all(folder);
    }
    written
}

fn write_into(files: &BTreeMap<String, Vec<u8>>, folder: &Path) -> io::Result<()> {
    for (name, data) in files {
        let path = folder.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // (Two names that this disk takes for one are an error, not one file less.)
        fs::File::create_new(path)?.write_all(data)?;
    }
    Ok(())
}

/// Moves the finished folder to its name.
fn place(from: &Path, to: &Path) -> Result<(), Problem> {
    refuse_existing(to)?;
    // A folder is moved only onto nothing or an empty folder (never a file, a link or anything in a folder), whatever appeared meanwhile.
    fs::rename(from, to).map_err(failed)
}

fn refuse_existing(to: &Path) -> Result<(), Problem> {
    let what = match fs::symlink_metadata(to) {
        Ok(found) if found.is_dir() => "a folder",
        Ok(_) => "something",
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(failed(error));
        }
    };
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    Problem::refused(format!(
        "There’s already {what} named “{name}” there, and Aere won’t replace it. Pick another name."
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const ID: Uuid = Uuid::from_u128(7);

    fn payload(names: &[&str]) -> Payload {
        let mut files: BTreeMap<_, _> = names
            .iter()
            .map(|name| ((*name).to_owned(), name.as_bytes().to_vec()))
            .collect();
        files.insert("index.html".into(), b"page".to_vec());
        Payload::checked(Kind::Page, "index.html".into(), files).unwrap()
    }

    #[test]
    fn what_each_kind_can_be_saved_as() {
        use Format::{
            Folder, Frames, Html, Image, Markdown, Mermaid, Pdf, Png, PowerPoint, Svg, Video, Zip,
        };
        for (kind, entry, files, expected, copied) in [
            (
                Kind::Page,
                "index.html",
                1,
                vec![Html, Pdf, Png],
                "Copy HTML",
            ),
            (
                Kind::Page,
                "index.html",
                2,
                vec![Folder, Pdf, Png],
                "Copy HTML",
            ),
            (
                Kind::Doc,
                "doc.md",
                1,
                vec![Markdown, Pdf, Png],
                "Copy Markdown",
            ),
            (
                Kind::Doc,
                "doc.md",
                2,
                vec![Folder, Pdf, Png],
                "Copy Markdown",
            ),
            (
                Kind::Diagram,
                "diagram.mmd",
                1,
                vec![Mermaid, Pdf, Png],
                "Copy Mermaid",
            ),
            (
                Kind::Diagram,
                "diagram.svg",
                1,
                vec![Svg, Pdf, Png],
                "Copy SVG",
            ),
            (
                Kind::Slides,
                "design.json",
                4,
                vec![PowerPoint, Pdf, Png, Frames, Folder, Zip],
                "Copy Picture",
            ),
            (Kind::Image, "image.png", 1, vec![Png], "Copy Image"),
            (Kind::Image, "image.jpg", 1, vec![Image, Png], "Copy Image"),
            (Kind::Video, "video.mp4", 1, vec![Video], "Copy Video"),
            (Kind::Video, "video.mov", 1, vec![Video], "Copy Video"),
            (Kind::Video, "video.webm", 1, vec![Video], "Copy Video"),
        ] {
            assert_eq!(formats(kind, entry, files), expected);
            assert_eq!(copy_title(kind, entry), copied);
        }
        assert_eq!(PowerPoint.extension("design.json"), "pptx");
        assert_eq!(Video.title(Kind::Video), "Video");
        assert_eq!(
            ["video.mp4", "video.mov", "video.webm"].map(|entry| Video.extension(entry)),
            ["mp4", "mov", "webm"]
        );
        assert_eq!(
            [Mermaid, Svg, Image].map(|format| format.extension("a.webp")),
            ["webp", "webp", "webp"]
        );
        assert_eq!(
            (Folder.extension("x.y"), Markdown.extension("")),
            (String::new(), "md".into())
        );
    }

    #[test]
    fn a_title_becomes_a_safe_name() {
        for (title, name) in [
            ("Pricing page", "Pricing page.pdf"),
            ("report.PDF", "report.pdf"),
            ("../../etc/passwd", "-..-etc-passwd.pdf"),
            ("a/b\\c:d", "a-b-c-d.pdf"),
            (".hidden", "hidden.pdf"),
            ("invoice\u{202E}fdp.exe", "invoicefdp.exe.pdf"),
            ("a\nb", "ab.pdf"),
            ("", "Untitled.pdf"),
            (" . ", "Untitled.pdf"),
            (".pdf", "Untitled.pdf"),
            ("\u{200B}\u{301}", "Untitled.pdf"),
            ("con", "con_.pdf"),
            ("Aux.old", "Aux_.old.pdf"),
            ("COM1.notes", "COM1_.notes.pdf"),
            ("nul .x", "nul _.x.pdf"),
            ("ends. ", "ends.pdf"),
        ] {
            assert_eq!(file_name(title, "pdf"), name, "{title:?}");
        }
        for title in [
            "é".repeat(500),
            "x".repeat(500),
            format!("{}.", "a".repeat(300)),
        ] {
            assert!(file_name(&title, "html").len() <= 240 && folder_name(&title).len() <= 240);
        }
        for (title, name) in [
            ("a: b", "a- b"),
            ("Report 1.2", "Report 1.2"),
            ("Report.app", "Report-app"),
            ("a.b.Workflow", "a-b-Workflow"),
        ] {
            assert_eq!(folder_name(title), name);
        }
    }

    #[test]
    fn a_folder_is_written_whole() {
        let all = tempfile::tempdir().unwrap();
        let to = all.path().join("site");
        write_folder(&payload(&["css/a/b.css", "a.js"]), &to, ID).unwrap();
        assert_eq!(fs::read(to.join("css/a/b.css")).unwrap(), b"css/a/b.css");
        assert_eq!(fs::read(to.join("index.html")).unwrap(), b"page");
        assert_eq!(
            fs::read_dir(all.path()).unwrap().count(),
            1,
            "nothing is left beside it"
        );
    }

    #[test]
    fn a_zip_holds_the_folder() {
        use std::io::Read as _;
        let packed = zipped(&payload(&["css/a.css"]), "Shop").unwrap();
        let mut zip = zip::ZipArchive::new(io::Cursor::new(packed)).unwrap();
        let mut names: Vec<_> = (zip.file_names())
            .map(|name| name.unwrap().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["Shop/css/a.css", "Shop/index.html"]);
        let mut page = String::new();
        let mut file = zip.by_name("Shop/index.html").unwrap();
        file.read_to_string(&mut page).unwrap();
        assert_eq!(page, "page");
    }

    #[test]
    fn a_folder_never_replaces_anything() {
        let all = tempfile::tempdir().unwrap();
        let (folder, file) = (all.path().join("folder"), all.path().join("file"));
        fs::create_dir(&folder).unwrap();
        fs::write(&file, "mine").unwrap();
        for (to, what) in [
            (&folder, "a folder named “folder”"),
            (&file, "something named “file”"),
        ] {
            let problem = write_folder(&payload(&[]), to, ID).unwrap_err();
            assert!(
                matches!(&problem, Problem::Refused(words) if words.contains(what)),
                "{problem:?}"
            );
        }
        assert!(folder.read_dir().unwrap().next().is_none());
        assert_eq!(fs::read(&file).unwrap(), b"mine");
        #[cfg(unix)]
        {
            let link = all.path().join("link");
            std::os::unix::fs::symlink(all.path().join("nowhere"), &link).unwrap();
            assert!(
                write_folder(&payload(&[]), &link, ID)
                    .unwrap_err()
                    .words()
                    .contains("won’t replace it")
            );
            assert!(!all.path().join("nowhere").exists());
        }
        // What could not be written leaves nothing.
        assert!(matches!(
            write_folder(&payload(&[]), &all.path().join("no/such"), ID),
            Err(Problem::Failed(_))
        ));
    }

    #[test]
    fn what_appeared_at_the_last_moment_stays() {
        let all = tempfile::tempdir().unwrap();
        let (from, to) = (all.path().join("from"), all.path().join("to"));
        fs::create_dir(&from).unwrap();
        fs::create_dir(&to).unwrap();
        fs::write(to.join("theirs"), "x").unwrap();
        assert!(place(&from, &to).is_err());
        let empty = all.path().join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(place(&from, &empty).is_err());
        assert!(write_new(payload(&[]).files(), &to).is_err());
        #[cfg(unix)]
        assert!(fs::rename(&from, &to).is_err(), "the system itself refuses");
        assert_eq!(fs::read(to.join("theirs")).unwrap(), b"x");
    }

    #[test]
    fn what_fails_halfway_leaves_nothing() {
        for on_windows in [false, true] {
            let all = tempfile::tempdir().unwrap();
            // A file and a folder of one name, as on a disk that takes "A" and "a" for one.
            let problem = write_folder_as(
                payload(&["0", "a", "a/b"]).files(),
                &all.path().join("site"),
                ID,
                on_windows,
            );
            assert!(matches!(problem, Err(Problem::Failed(_))));
            assert!(all.path().read_dir().unwrap().next().is_none());
        }
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a"), "mine").unwrap();
        assert!(write_files(payload(&["a"]).files(), folder.path(), ID).is_err());
        assert_eq!(fs::read(folder.path().join("a")).unwrap(), b"mine");
    }

    #[test]
    fn a_folder_is_written_in_place_on_windows() {
        let all = tempfile::tempdir().unwrap();
        let to = all.path().join("site");
        write_folder_as(payload(&["css/b.css"]).files(), &to, ID, true).unwrap();
        assert_eq!(fs::read(to.join("css/b.css")).unwrap(), b"css/b.css");
        assert_eq!(all.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn windows_gets_only_names_it_can_store() {
        let all = tempfile::tempdir().unwrap();
        for name in [
            "a:b",
            "what?.png",
            "a*",
            "a\"b",
            "a<b",
            "a>b",
            "a|b",
            "LPT1",
            "com¹.txt",
            "conin$",
            "CONOUT$.x",
            "aux",
            "css/NUL.txt",
            "com1.js",
            "a.",
            "b ",
        ] {
            let problem =
                write_folder_as(payload(&[name]).files(), &all.path().join("site"), ID, true)
                    .unwrap_err();
            assert!(problem.words().contains(name), "{problem:?}");
        }
        assert!(
            ["console", "com", "com10", "a.b", "nul-1"]
                .into_iter()
                .all(is_windows_name)
        );
        assert!(all.path().read_dir().unwrap().next().is_none());
    }
}
