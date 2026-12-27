//! Saving a version outside Aere. A PDF, or a PNG of anything but a PNG, is made from the view that shows it: that is the host's.

use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::Path;

use uuid::Uuid;

use crate::payload::{Kind, Payload, extension};
use crate::problem::Problem;
use crate::words::{has_visible, is_unseen};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    // The version's own files as they are.
    Html,
    Folder,
    Markdown,
    Mermaid,
    Svg,
    /// The picture as it was made.
    Image,
    // Made from the view (a PNG of an artifact that is a PNG is its own file).
    Pdf,
    Png,
}

impl Format {
    pub fn title(self) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Folder => "HTML Folder",
            Self::Markdown => "Markdown",
            Self::Mermaid => "Mermaid",
            Self::Svg => "SVG",
            Self::Image => "Original Image",
            Self::Pdf => "PDF",
            Self::Png => "PNG",
        }
    }

    /// "md". Empty for a folder.
    pub fn extension(self, entry: &str) -> String {
        match self {
            Self::Html => "html".into(),
            Self::Markdown => "md".into(),
            Self::Folder => String::new(),
            Self::Mermaid | Self::Svg | Self::Image => extension(entry),
            Self::Pdf => "pdf".into(),
            Self::Png => "png".into(),
        }
    }
}

/// How a version can be saved.
pub fn formats(kind: Kind, entry: &str, files: usize) -> Vec<Format> {
    let own = match kind {
        Kind::Page | Kind::Doc if files > 1 => Format::Folder,
        Kind::Page => Format::Html,
        Kind::Doc => Format::Markdown,
        Kind::Diagram if extension(entry) == "svg" => Format::Svg,
        Kind::Diagram => Format::Mermaid,
        Kind::Image if extension(entry) == "png" => return vec![Format::Png],
        Kind::Image => return vec![Format::Image, Format::Png],
    };
    vec![own, Format::Pdf, Format::Png]
}

/// What Copy puts on the clipboard.
pub fn copy_title(kind: Kind, entry: &str) -> &'static str {
    match kind {
        Kind::Page => "Copy HTML",
        Kind::Doc => "Copy Markdown",
        Kind::Diagram if extension(entry) == "svg" => "Copy SVG",
        Kind::Diagram => "Copy Mermaid",
        Kind::Image => "Copy Image",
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

/// The same for a folder.
pub fn folder_name(title: &str) -> String {
    safe(title, 255 - 16)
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
        format!("{name}_")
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

/// Writes a version's files into a new folder `to`: beside it first (in a folder named by `id`, a new one), then moved into place. Never over
/// something that is there, even if the person was asked about replacing it: the name that was suggested is the artifact's title, which an
/// agent picks, and a folder that is replaced is gone.
pub fn write_folder(payload: &Payload, to: &Path, id: Uuid) -> Result<(), Problem> {
    write_folder_as(payload, to, id, cfg!(windows))
}

fn write_folder_as(
    payload: &Payload,
    to: &Path,
    id: Uuid,
    on_windows: bool,
) -> Result<(), Problem> {
    if on_windows
        && let Some(name) = payload
            .files()
            .keys()
            .find(|name| !name.split('/').all(is_windows_name))
    {
        return Problem::refused(format!("Windows can’t save a file named “{name}”."));
    }
    refuse_existing(to)?;
    let failed =
        |error: io::Error| Problem::Failed(format!("Aere couldn’t save the folder: {error}."));
    let beside = to.with_file_name(format!(".aere-{id}"));
    fs::create_dir(&beside).map_err(failed)?;
    let written = write_files(payload, &beside)
        .map_err(failed)
        .and_then(|()| place(&beside, to));
    if written.is_err() {
        let _ = fs::remove_dir_all(&beside);
    }
    written
}

fn write_files(payload: &Payload, folder: &Path) -> io::Result<()> {
    for (name, data) in payload.files() {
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
    // Windows would put it in a file's place, so there its files are moved, into a folder that is certainly new.
    let moved = if cfg!(windows) {
        move_files(from, to)
    } else {
        fs::rename(from, to)
    };
    moved.map_err(|error| Problem::Failed(format!("Aere couldn’t save the folder: {error}.")))
}

fn move_files(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        fs::rename(entry.path(), to.join(entry.file_name()))?;
    }
    fs::remove_dir(from)
}

fn refuse_existing(to: &Path) -> Result<(), Problem> {
    let what = match fs::symlink_metadata(to) {
        Ok(found) if found.is_dir() => "a folder",
        Ok(_) => "something",
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(Problem::Failed(format!(
                "Aere couldn’t save the folder: {error}."
            )));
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
        use Format::{Folder, Html, Image, Markdown, Mermaid, Pdf, Png, Svg};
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
            (Kind::Image, "image.png", 1, vec![Png], "Copy Image"),
            (Kind::Image, "image.jpg", 1, vec![Image, Png], "Copy Image"),
        ] {
            assert_eq!(formats(kind, entry, files), expected);
            assert_eq!(copy_title(kind, entry), copied);
        }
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
            ("Aux.old", "Aux.old_.pdf"),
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
        assert_eq!(folder_name("a: b"), "a- b");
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
        assert!(move_files(&from, &to).is_err());
        #[cfg(unix)]
        assert!(fs::rename(&from, &to).is_err(), "the system itself refuses");
        assert_eq!(fs::read(to.join("theirs")).unwrap(), b"x");
    }

    #[test]
    fn files_are_moved_into_a_new_folder() {
        let all = tempfile::tempdir().unwrap();
        let (from, to) = (all.path().join("from"), all.path().join("to"));
        fs::create_dir_all(from.join("a")).unwrap();
        fs::write(from.join("a/b"), "x").unwrap();
        move_files(&from, &to).unwrap();
        assert_eq!(fs::read(to.join("a/b")).unwrap(), b"x");
        assert!(!from.exists());
    }

    #[test]
    fn windows_gets_only_names_it_can_store() {
        let all = tempfile::tempdir().unwrap();
        for name in [
            "a:b",
            "what?.png",
            "aux",
            "css/NUL.txt",
            "com1.js",
            "a.",
            "b ",
        ] {
            let problem =
                write_folder_as(&payload(&[name]), &all.path().join("site"), ID, true).unwrap_err();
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
