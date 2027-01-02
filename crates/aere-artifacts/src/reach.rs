//! Reading the file or folder an agent names.
//!
//! The agent's own programs may swap a file, or a folder above it, at any moment. So nothing is read by its name alone: a folder the agent
//! may use is opened once, what is in it is opened through that handle, and the checks are made on what was opened.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf, Prefix};

use cap_fs_ext::{
    DirExt as _, FollowSymlinks, MetadataExt as _, OpenOptionsFollowExt as _,
    OpenOptionsSyncExt as _,
};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};

use crate::design::DESIGN_FILE;
use crate::limits;
use crate::payload::{
    Kind, Payload, extension, file_limit, file_limit_for, image_type, is_safe_name,
    over_file_limit, over_file_limit_for,
};
use crate::problem::Problem;
use crate::video::video_type;
use crate::words::shown_name;

/// Never part of an artifact, whatever is in them. Names that begin with a dot aren't either.
const SKIPPED: &str = "node_modules";

/// Where a chat's agent may read from.
#[derive(Clone, Copy, Debug)]
pub struct Reach<'a> {
    /// What a relative path starts from: the chat's working folder.
    pub base: Option<&'a Path>,
    /// What "~" stands for.
    pub home: Option<&'a Path>,
    /// The folders it may read in. The first is the one a refusal names.
    pub roots: &'a [Folder],
    /// Never read from, though it is in one of `roots`: Aere's own folder, in a project that is the person's whole home folder.
    pub closed: Option<&'a Folder>,
}

/// A folder that a chat's agent may read in. Made when the person chooses it, before the agent runs: where it really is, is settled then. A
/// link that the agent puts in its place later, or in that of a folder above it, is not followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder(PathBuf);

impl Folder {
    pub fn chosen(path: &Path) -> Result<Self, Problem> {
        let settled = loft_config::canonicalize(path).and_then(|place| {
            let folder = Self(place);
            folder.open()?;
            Ok(folder)
        });
        match settled {
            Ok(folder) => Ok(folder),
            Err(error) => Err(Problem::Failed(format!(
                "Aere can’t use the folder {}: {error}.",
                path.display()
            ))),
        }
    }

    /// Where it really is.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Goes there one folder at a time, so that none on the way is a link. (On a Mac and on Windows the person has to be able to read each.)
    fn open(&self) -> io::Result<Dir> {
        let is_top =
            |part: &Component<'_>| matches!(part, Component::Prefix(_) | Component::RootDir);
        let top: PathBuf = self.0.components().take_while(is_top).collect();
        let mut dir = Dir::open_ambient_dir(top, ambient_authority())?;
        for part in self.0.components().skip_while(is_top) {
            dir = dir.open_dir_nofollow(part.as_os_str())?;
        }
        Ok(dir)
    }
}

/// One of the roots, open.
struct Root<'a> {
    place: &'a Path,
    dir: Dir,
}

/// A file of a folder that is about to be read.
struct Found {
    name: String,
    /// Where it really is, if it is a link in that folder.
    link: Option<PathBuf>,
    limit: usize,
}

struct Walk {
    seen: usize,
    bytes: u64,
    found: Vec<Found>,
}

impl<'a> Reach<'a> {
    /// The file or folder at `path`, as a version of a `kind`.
    pub fn read(&self, path: &str, kind: Kind) -> Result<Payload, Problem> {
        self.read_with(path, kind, &mut || {})
    }

    /// `between` runs after each check and before what was checked is read: tests swap files there.
    fn read_with(
        &self,
        path: &str,
        kind: Kind,
        between: &mut dyn FnMut(),
    ) -> Result<Payload, Problem> {
        if path.len() > limits::PATH_BYTES {
            return Problem::refused("path is too long.");
        }
        if path.contains('\0') {
            return Problem::refused(format!("Nothing at {}.", shown_name(path)));
        }
        let given = self.absolute(path)?;
        if !self.is_on_a_disk(&given) {
            return Err(self.outside());
        }
        let place = match loft_config::canonicalize(&given) {
            Ok(place) => place,
            Err(_) => {
                // Whether something is there is only said of its own folders. (Not of a path that goes out and comes back.)
                let mut missing = given.as_path();
                let above = given.ancestors().skip(1).find_map(|above| {
                    let place = loft_config::canonicalize(above).ok();
                    if place.is_none() {
                        missing = above;
                    }
                    place
                });
                // (A link to nothing is no different from one that leads out.)
                let is_link = missing.symlink_metadata().is_ok();
                return Err(match above {
                    Some(above) if !is_link && self.root_of(&above).is_some() => {
                        Problem::Refused(format!("Nothing at {}.", shown_name(path)))
                    }
                    Some(_) | None => self.outside(),
                });
            }
        };
        let root = self.open_root(&place)?;
        let inside = place.strip_prefix(root.place).map_err(|_| self.outside())?;
        let name = place.file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        between();
        if inside.as_os_str().is_empty() {
            return self.folder(&root.dir, &place, kind, between);
        }
        let is_folder = root
            .dir
            .symlink_metadata(inside)
            .map_err(|error| couldnt_read(&name, &error))?
            .is_dir();
        between();
        if is_folder {
            let dir = down(&root.dir, inside).map_err(|error| couldnt_read(&name, &error))?;
            return self.folder(&dir, &place, kind, between);
        }
        file(&root.dir, inside, &name, kind)
    }

    fn absolute(&self, path: &str) -> Result<PathBuf, Problem> {
        if let Some(rest) = path.strip_prefix('~')
            && let Some(home) = self.home
            && (rest.is_empty() || rest.starts_with(std::path::is_separator))
        {
            return Ok(home.join(rest.trim_start_matches(std::path::is_separator)));
        }
        let given = Path::new(path);
        if given.is_absolute() {
            return Ok(given.to_owned());
        }
        match self.base {
            Some(base) => Ok(base.join(given)),
            None => Problem::refused("path must be absolute (this chat has no working folder)."),
        }
    }

    /// Windows only: a path on another machine or a device ("\\host\share", "\\.\pipe") is not even looked at, unless a root is there.
    /// Looking already says to that machine who the person is.
    fn is_on_a_disk(&self, path: &Path) -> bool {
        // (A share's folder is written "\\\\host\\share" or "\\\\?\\UNC\\host\\share".)
        let share = |path: &Path| match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::UNC(host, share) | Prefix::VerbatimUNC(host, share) => {
                    Some([host, share].map(std::ffi::OsStr::to_ascii_lowercase))
                }
                _ => None,
            },
            _ => None,
        };
        match path.components().next() {
            Some(Component::Prefix(found))
                if !matches!(found.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
            {
                self.roots
                    .iter()
                    .any(|root| share(path).is_some() && share(root.path()) == share(path))
            }
            _ => true,
        }
    }

    fn outside(&self) -> Problem {
        let shown = self
            .roots
            .first()
            .map(|root| format!(" ({})", root.path().display()))
            .unwrap_or_default();
        Problem::Refused(format!("path is outside your working folder{shown}."))
    }

    fn is_closed(&self, place: &Path) -> bool {
        self.closed
            .is_some_and(|closed| place.starts_with(closed.path()))
    }

    /// The root that `place` (its links followed) is in.
    fn root_of(&self, place: &Path) -> Option<&'a Folder> {
        self.roots
            .iter()
            .filter(|_| !self.is_closed(place))
            .find(|root| place.starts_with(root.path()))
    }

    fn open_root(&self, place: &Path) -> Result<Root<'a>, Problem> {
        let root = self.root_of(place).ok_or_else(|| self.outside())?;
        let dir = root
            .open()
            .map_err(|error| couldnt_read("your working folder", &error))?;
        Ok(Root {
            place: root.path(),
            dir,
        })
    }

    fn folder_files(
        &self,
        dir: &Dir,
        place: &Path,
        required: Option<&str>,
        between: &mut dyn FnMut(),
    ) -> Result<BTreeMap<String, Vec<u8>>, Problem> {
        // First everything is counted, so that a folder that is too big is refused before any of it is read.
        let mut walk = Walk {
            seen: 0,
            bytes: 0,
            found: Vec::new(),
        };
        self.walk(dir, place, "", 0, &mut walk)?;
        if let Some(entry) = required
            && !walk.found.iter().any(|found| found.name == entry)
        {
            return Problem::refused(format!("No {entry} in that folder."));
        }
        between();
        let mut files = BTreeMap::new();
        let mut left = limits::VERSION_BYTES;
        for found in walk.found {
            let data = match &found.link {
                None => bytes(dir, Path::new(&found.name), &found.name, found.limit, None)?,
                Some(target) => {
                    let root = self.open_root(target)?;
                    let inside = target
                        .strip_prefix(root.place)
                        .map_err(|_| self.outside())?;
                    bytes(&root.dir, inside, &found.name, found.limit, None)?
                }
            };
            left = left.checked_sub(data.len()).ok_or_else(folder_too_big)?;
            files.insert(found.name, data);
        }
        Ok(files)
    }

    fn folder(
        &self,
        dir: &Dir,
        place: &Path,
        kind: Kind,
        between: &mut dyn FnMut(),
    ) -> Result<Payload, Problem> {
        let entry = match kind {
            Kind::Page => "index.html",
            Kind::Design | Kind::Slides => DESIGN_FILE,
            Kind::Doc => "doc.md",
            Kind::Diagram | Kind::Image | Kind::Video => {
                return Problem::refused(format!(
                    "A {} is one file: pass its path, not a folder.",
                    kind.name()
                ));
            }
        };
        let required = (!kind.is_design()).then_some(entry);
        let files = self.folder_files(dir, place, required, between)?;
        if kind.is_design() {
            return Payload::design(files, kind, false);
        }
        Payload::checked(kind, entry.to_owned(), files)
    }

    /// The file or folder at `path`, laid over `base` (files it doesn't name are kept).
    pub fn overlay(&self, path: &str, base: &Payload) -> Result<Payload, Problem> {
        if path.len() > limits::PATH_BYTES {
            return Problem::refused("path is too long.");
        }
        if path.contains('\0') {
            return Problem::refused(format!("Nothing at {}.", shown_name(path)));
        }
        let given = self.absolute(path)?;
        if !self.is_on_a_disk(&given) {
            return Err(self.outside());
        }
        let place = match loft_config::canonicalize(&given) {
            Ok(place) => place,
            Err(_) => {
                let mut missing = given.as_path();
                let above = given.ancestors().skip(1).find_map(|above| {
                    let place = loft_config::canonicalize(above).ok();
                    if place.is_none() {
                        missing = above;
                    }
                    place
                });
                let is_link = missing.symlink_metadata().is_ok();
                return Err(match above {
                    Some(above) if !is_link && self.root_of(&above).is_some() => {
                        Problem::Refused(format!("Nothing at {}.", shown_name(path)))
                    }
                    Some(_) | None => self.outside(),
                });
            }
        };
        let root = self.open_root(&place)?;
        let inside = place.strip_prefix(root.place).map_err(|_| self.outside())?;
        let name = place.file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        if inside.as_os_str().is_empty() {
            let files = self.folder_files(&root.dir, &place, None, &mut || {})?;
            return Payload::overlay_folder(base, &files);
        }
        let is_folder = root
            .dir
            .symlink_metadata(inside)
            .map_err(|error| couldnt_read(&name, &error))?
            .is_dir();
        if is_folder {
            let dir = down(&root.dir, inside).map_err(|error| couldnt_read(&name, &error))?;
            let files = self.folder_files(&dir, &place, None, &mut || {})?;
            return Payload::overlay_folder(base, &files);
        }
        let incoming = self.read(path, base.kind())?;
        Payload::overlay_payload(base, &incoming)
    }

    fn walk(
        &self,
        dir: &Dir,
        place: &Path,
        above: &str,
        depth: usize,
        walk: &mut Walk,
    ) -> Result<(), Problem> {
        let failed = |error: io::Error| {
            couldnt_read(
                if above.is_empty() {
                    "that folder"
                } else {
                    above
                },
                &error,
            )
        };
        for entry in dir.entries().map_err(failed)? {
            let entry = entry.map_err(failed)?;
            walk.seen += 1;
            if walk.seen > limits::FOLDER_ENTRIES {
                return Problem::refused(format!(
                    "There are more than {} things in that folder. Make one with only the artifact's files.",
                    limits::FOLDER_ENTRIES
                ));
            }
            let file_name = entry.file_name();
            let lossy = file_name.to_string_lossy();
            if lossy.starts_with('.') || lossy == SKIPPED {
                continue;
            }
            let name = if above.is_empty() {
                lossy.into_owned()
            } else {
                format!("{above}/{lossy}")
            };
            if file_name.to_str().is_none() || !is_safe_name(&name) {
                return Problem::refused(format!(
                    "{} isn't a name Aere can store.",
                    shown_name(&name)
                ));
            }
            let is = entry.file_type().map_err(failed)?;
            if is.is_dir() {
                if self.is_closed(&place.join(&file_name)) {
                    continue;
                }
                if depth == limits::FOLDER_DEPTH {
                    return Problem::refused(format!(
                        "{} is too many folders deep.",
                        shown_name(&name)
                    ));
                }
                let inner = dir
                    .open_dir_nofollow(&file_name)
                    .map_err(|error| couldnt_read(&name, &error))?;
                self.walk(&inner, &place.join(&file_name), &name, depth + 1, walk)?;
                continue;
            }
            // A link in the folder may lead to a file, and only to one inside a folder the agent may use.
            let (link, size) = if is.is_symlink() {
                let target = loft_config::canonicalize(place.join(&file_name))
                    .ok()
                    .filter(|target| self.root_of(target).is_some());
                // (Which of the two isn't said: it would tell what there is outside.)
                let Some(target) = target else {
                    return Problem::refused(format!(
                        "{} is a link to nothing, or to a place outside your working folder.",
                        shown_name(&name)
                    ));
                };
                let root = self.open_root(&target)?;
                let inside = target
                    .strip_prefix(root.place)
                    .map_err(|_| self.outside())?;
                let facts = root
                    .dir
                    .symlink_metadata(inside)
                    .map_err(|error| couldnt_read(&name, &error))?;
                (Some(target), facts.is_file().then(|| facts.len()))
            } else {
                let facts = entry
                    .metadata()
                    .map_err(|error| couldnt_read(&name, &error))?;
                (None, is.is_file().then(|| facts.len()))
            };
            let Some(size) = size else {
                return Err(not_a_file(&name));
            };
            let limit = file_limit(&name);
            if size > limit as u64 {
                return Problem::refused(over_file_limit(&name));
            }
            walk.bytes += size;
            walk.found.push(Found { name, link, limit });
            if walk.found.len() > limits::FILES_PER_VERSION {
                return Problem::refused(format!(
                    "That folder has more than {} files, the limit for one version.",
                    limits::FILES_PER_VERSION
                ));
            }
            if walk.bytes > limits::VERSION_BYTES as u64 {
                return Err(folder_too_big());
            }
        }
        Ok(())
    }
}

fn file(root: &Dir, inside: &Path, name: &str, kind: Kind) -> Result<Payload, Problem> {
    let extension = extension(name);
    let data = |words: &str, allowed: &[&str]| {
        if !allowed.is_empty() && !allowed.contains(&extension.as_str()) {
            return Problem::refused(words);
        }
        bytes(root, inside, name, file_limit_for(kind, name), Some(kind))
    };
    match kind {
        Kind::Page => {
            let data = data(
                "A page needs an .html file, or a folder with index.html.",
                &["html", "htm"],
            )?;
            Payload::single(kind, "index.html", data)
        }
        Kind::Design | Kind::Slides => {
            let needs = match kind {
                Kind::Slides => {
                    "Slides need an .html file (one slide), or a folder with a page for each and a design.json."
                }
                _ => {
                    "A design needs an .html file (one frame), or a folder with the pages and a design.json."
                }
            };
            Payload::one_page(data(needs, &["html", "htm"])?, kind)
        }
        Kind::Doc => {
            let data = data(
                "A doc needs a Markdown (.md) file, or a folder with doc.md.",
                &["md", "markdown", "txt"],
            )?;
            Payload::single(kind, "doc.md", data)
        }
        Kind::Diagram => {
            let data = data(
                "A diagram needs a Mermaid (.mmd) or .svg file.",
                &["svg", "mmd", "mermaid"],
            )?;
            Payload::single(
                kind,
                if extension == "svg" {
                    "diagram.svg"
                } else {
                    "diagram.mmd"
                },
                data,
            )
        }
        Kind::Image => {
            let data = data("", &[])?;
            match image_type(&data) {
                Some(found) => Payload::single(kind, &format!("image.{found}"), data),
                None => Problem::refused("An image must be a PNG, JPEG, WebP or GIF file."),
            }
        }
        Kind::Video => {
            let data = data("", &[])?;
            match video_type(&data) {
                Some(found) => Payload::single(kind, &format!("video.{found}"), data),
                None => Problem::refused("A video must be an MP4, MOV or WebM file."),
            }
        }
    }
}

/// The folder `inside` the open folder `dir`, gone to one folder at a time, so that none on the way is a link: one that was put there since it
/// was checked could lead to [`Reach::closed`].
fn down(dir: &Dir, inside: &Path) -> io::Result<Dir> {
    let mut dir = dir.try_clone()?;
    for part in inside.components() {
        dir = dir.open_dir_nofollow(part.as_os_str())?;
    }
    Ok(dir)
}

/// Whether something on the way to `inside`, or that itself, is a link now.
fn has_link(root: &Dir, inside: &Path) -> bool {
    inside.ancestors().any(|part| {
        !part.as_os_str().is_empty()
            && root
                .symlink_metadata(part)
                .is_ok_and(|facts| facts.is_symlink())
    })
}

/// All of the file `inside` the open folder `root`: a plain file, not a link, nowhere else, and at most `limit` bytes.
fn bytes(
    root: &Dir,
    inside: &Path,
    name: &str,
    limit: usize,
    kind: Option<Kind>,
) -> Result<Vec<u8>, Problem> {
    let too_big = || match kind {
        Some(kind) => over_file_limit_for(kind, name),
        None => over_file_limit(name),
    };
    let mut options = OpenOptions::new();
    // (Not blocking: opening a pipe that nobody writes to would wait for ever.)
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    let opened = inside
        .file_name()
        .ok_or_else(|| ErrorKind::InvalidInput.into())
        .and_then(|last| {
            down(root, inside.parent().unwrap_or(Path::new("")))?.open_with(last, &options)
        });
    let opened = match opened {
        Ok(opened) => opened,
        Err(_) if has_link(root, inside) => {
            return Problem::refused(format!(
                "{} changed while Aere read it. Try again.",
                shown_name(name)
            ));
        }
        Err(error) => return Err(couldnt_read(name, &error)),
    };
    let facts = opened
        .metadata()
        .map_err(|error| couldnt_read(name, &error))?;
    if !facts.is_file() {
        return Err(not_a_file(name));
    }
    // A second name for a file from elsewhere is a plain file inside the folder too.
    if facts.nlink() > 1 {
        return Problem::refused(format!(
            "{} isn't a plain file: it is a hard link, so it may belong to another folder. Make a copy of it and use that.",
            shown_name(name)
        ));
    }
    if facts.len() > limit as u64 {
        return Problem::refused(too_big());
    }
    let mut data = Vec::new();
    // (It may grow meanwhile, or be one that has no end.)
    opened
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|error| couldnt_read(name, &error))?;
    if data.len() > limit {
        return Problem::refused(too_big());
    }
    Ok(data)
}

fn folder_too_big() -> Problem {
    Problem::Refused("That folder is over 25 MB, the limit for one version.".into())
}

fn not_a_file(name: &str) -> Problem {
    Problem::Refused(format!("{} isn't a regular file.", shown_name(name)))
}

fn couldnt_read(name: &str, error: &io::Error) -> Problem {
    let name = shown_name(name);
    // The open folder's own refusal to be left has no number of the system's.
    if error.kind() == io::ErrorKind::PermissionDenied && error.raw_os_error().is_none() {
        return Problem::Refused(format!("{name} is outside your working folder."));
    }
    let why = match error.kind() {
        io::ErrorKind::NotFound => "it isn't there any more".to_owned(),
        io::ErrorKind::PermissionDenied => "it isn't allowed".to_owned(),
        _ => error.to_string(),
    };
    Problem::Refused(format!("Aere couldn't read {name}: {why}."))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct Scratch {
        _all: tempfile::TempDir,
        work: PathBuf,
        /// Beside the working folder: nothing of it may be read.
        out: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let all = tempfile::tempdir().unwrap();
            let place = loft_config::canonicalize(all.path()).unwrap();
            let (work, out) = (place.join("work"), place.join("out"));
            fs::create_dir(&work).unwrap();
            fs::create_dir(&out).unwrap();
            fs::write(out.join("secret.html"), "secret").unwrap();
            Self {
                _all: all,
                work,
                out,
            }
        }

        fn put(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
            let path = self.work.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, data).unwrap();
            path
        }

        fn read(&self, path: &str, kind: Kind) -> Result<Payload, Problem> {
            self.read_with(path, kind, &mut || {})
        }

        fn read_with(
            &self,
            path: &str,
            kind: Kind,
            between: &mut dyn FnMut(),
        ) -> Result<Payload, Problem> {
            let roots = [Folder::chosen(&self.work).unwrap()];
            Reach {
                base: Some(&self.work),
                home: Some(&self.out),
                roots: &roots,
                closed: None,
            }
            .read_with(path, kind, between)
        }

        fn refusal(&self, path: &str, kind: Kind) -> String {
            refusal(self.read(path, kind))
        }
    }

    fn refusal(result: Result<Payload, Problem>) -> String {
        match result {
            Err(Problem::Refused(words)) => words,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[cfg(unix)]
    fn link(target: impl AsRef<Path>, at: impl AsRef<Path>) {
        std::os::unix::fs::symlink(target, at).unwrap();
    }

    #[test]
    fn a_file_is_read_by_its_kind() {
        let s = Scratch::new();
        for (name, kind, entry) in [
            ("a.html", Kind::Page, "index.html"),
            ("a.HTM", Kind::Page, "index.html"),
            ("a.md", Kind::Doc, "doc.md"),
            ("a.txt", Kind::Doc, "doc.md"),
            ("a.svg", Kind::Diagram, "diagram.svg"),
            ("a.mermaid", Kind::Diagram, "diagram.mmd"),
        ] {
            let path = s.put(name, "x");
            for asked in [name, path.to_str().unwrap(), &format!("./{name}")] {
                let payload = s.read(asked, kind).unwrap();
                assert_eq!(
                    (payload.entry(), &payload.files()[entry][..]),
                    (entry, &b"x"[..])
                );
            }
        }
        s.put("photo.txt", b"\x89PNG....");
        assert_eq!(
            s.read("photo.txt", Kind::Image).unwrap().entry(),
            "image.png",
            "what its bytes say, not its name"
        );
        s.put("photo.png", "<script>");
        assert!(
            s.refusal("photo.png", Kind::Image)
                .contains("must be a PNG")
        );
        assert!(s.refusal("a.md", Kind::Page).contains("needs an .html"));
        assert!(s.refusal("a.html", Kind::Doc).contains("needs a Markdown"));
        assert!(
            s.refusal("a.html", Kind::Diagram)
                .contains("needs a Mermaid")
        );
    }

    #[test]
    fn a_path_stays_inside_the_roots() {
        let s = Scratch::new();
        s.put("in/a.html", "x");
        let secret = s.out.join("secret.html");
        let shown = format!(
            "path is outside your working folder ({}).",
            s.work.display()
        );
        for path in [
            "../out/secret.html",
            "in/../../out/secret.html",
            secret.to_str().unwrap(),
            "~/secret.html",
            "..",
            "~",
        ] {
            assert_eq!(s.refusal(path, Kind::Page), shown, "{path}");
        }
        // Whether something is there is not said either.
        assert_eq!(s.refusal("../out/nothing.html", Kind::Page), shown);
        assert_eq!(
            s.refusal("in/nothing.html", Kind::Page),
            "Nothing at in/nothing.html."
        );
        assert_eq!(
            s.refusal("no/such/folder", Kind::Page),
            "Nothing at no/such/folder."
        );
        assert_eq!(s.refusal("a\0b", Kind::Page), "Nothing at a?b.");
        assert_eq!(
            s.refusal(&"a".repeat(limits::PATH_BYTES + 1), Kind::Page),
            "path is too long."
        );
        // A folder whose name begins like the root's is not inside it.
        let beside = s.work.with_file_name("work2");
        fs::create_dir(&beside).unwrap();
        fs::write(beside.join("a.html"), "x").unwrap();
        assert_eq!(s.refusal("../work2/a.html", Kind::Page), shown);
        assert!(s.read("in/../in/a.html", Kind::Page).is_ok());
    }

    #[test]
    fn without_a_working_folder_a_path_has_to_be_whole() {
        let s = Scratch::new();
        let path = s.put("a.html", "x");
        let roots = [Folder::chosen(&s.work).unwrap()];
        let reach = Reach {
            base: None,
            home: None,
            roots: &roots,
            closed: None,
        };
        assert!(refusal(reach.read("a.html", Kind::Page)).contains("must be absolute"));
        assert!(refusal(reach.read("~/a.html", Kind::Page)).contains("must be absolute"));
        assert!(reach.read(path.to_str().unwrap(), Kind::Page).is_ok());
        let nowhere = Reach {
            base: Some(&s.work),
            home: None,
            roots: &[],
            closed: None,
        };
        assert_eq!(
            refusal(nowhere.read("a.html", Kind::Page)),
            "path is outside your working folder."
        );
    }

    #[test]
    fn a_folder_is_read_whole_but_for_what_never_belongs() {
        let s = Scratch::new();
        for name in [
            "site/index.html",
            "site/css/a/b.css",
            "site/.env",
            "site/.git/config",
            "site/node_modules/x/y.js",
            "site/css/.DS_Store",
        ] {
            s.put(name, name);
        }
        let payload = s.read("site", Kind::Page).unwrap();
        assert_eq!(
            payload.files().keys().collect::<Vec<_>>(),
            ["css/a/b.css", "index.html"]
        );
        assert_eq!(payload.files()["css/a/b.css"], b"site/css/a/b.css");
        assert_eq!(s.refusal("site", Kind::Doc), "No doc.md in that folder.");
        assert_eq!(s.refusal(".", Kind::Page), "No index.html in that folder.");
        assert!(s.refusal("site", Kind::Image).contains("one file"));
        s.put("index.html", "the root itself");
        s.put("site/doc.md", "x");
        assert!(s.read(".", Kind::Page).is_ok());
        assert!(s.read("site", Kind::Doc).is_ok());
    }

    #[test]
    fn a_folder_is_held_to_its_limits() {
        let s = Scratch::new();
        s.put("many/index.html", "");
        for n in 0..limits::FILES_PER_VERSION {
            s.put(&format!("many/{n}.txt"), "");
        }
        assert!(
            s.refusal("many", Kind::Page)
                .contains("more than 200 files")
        );
        fs::remove_file(s.work.join("many/0.txt")).unwrap();
        assert_eq!(s.read("many", Kind::Page).unwrap().files().len(), 200);

        // (Files with nothing on the disk behind their size.)
        let sized = |name: &str, size: usize| {
            s.put(name, "");
            fs::File::options()
                .write(true)
                .open(s.work.join(name))
                .unwrap()
                .set_len(size as u64)
                .unwrap();
        };
        s.put("big/index.html", "");
        sized("big/a.bin", limits::FILE_BYTES);
        assert!(s.read("big", Kind::Page).is_ok());
        sized("big/b.bin", limits::VERSION_BYTES - limits::FILE_BYTES + 1);
        assert_eq!(
            s.refusal("big", Kind::Page),
            "That folder is over 25 MB, the limit for one version."
        );
        sized("big/a.bin", limits::FILE_BYTES + 1);
        fs::remove_file(s.work.join("big/b.bin")).unwrap();
        assert!(
            s.refusal("big", Kind::Page)
                .starts_with("a.bin is over the limit")
        );
        sized("drawing.svg", limits::SVG_BYTES + 1);
        assert!(s.refusal("drawing.svg", Kind::Diagram).contains("SVG 2 MB"));
        sized("huge.md", limits::FILE_BYTES + 1);
        assert!(s.refusal("huge.md", Kind::Doc).contains("over the limit"));

        let deep = |folders: usize| format!("deep{folders}{}", "/d".repeat(folders));
        for (folders, fits) in [
            (limits::FOLDER_DEPTH, true),
            (limits::FOLDER_DEPTH + 1, false),
        ] {
            s.put(&format!("{}/a.txt", deep(folders)), "");
            s.put(&format!("deep{folders}/index.html"), "");
            assert_eq!(
                s.read(&format!("deep{folders}"), Kind::Page).is_ok(),
                fits,
                "{folders}"
            );
        }
    }

    #[test]
    fn a_folder_with_endless_things_that_are_skipped_is_refused() {
        let s = Scratch::new();
        s.put("index.html", "");
        s.put(".one", "");
        s.put("node_modules/x", "");
        let roots = [Folder::chosen(&s.work).unwrap()];
        let reach = Reach {
            base: None,
            home: None,
            roots: &roots,
            closed: None,
        };
        let after = |seen: usize| {
            let mut walk = Walk {
                seen,
                bytes: 0,
                found: Vec::new(),
            };
            reach.walk(&roots[0].open().unwrap(), &s.work, "", 0, &mut walk)
        };
        assert!(after(limits::FOLDER_ENTRIES - 3).is_ok());
        let problem = after(limits::FOLDER_ENTRIES - 2).unwrap_err();
        assert!(problem.words().contains("more than 10000 things"));
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_does_not_show_is_refused() {
        let s = Scratch::new();
        s.put("site/index.html", "x");
        s.put("site/a\nSaved a9.txt", "x");
        assert_eq!(
            s.refusal("site", Kind::Page),
            "a?Saved a9.txt isn't a name Aere can store."
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_no_text_is_refused() {
        use std::os::unix::ffi::OsStrExt as _;
        let s = Scratch::new();
        s.put("site/index.html", "x");
        fs::write(
            s.work
                .join("site")
                .join(std::ffi::OsStr::from_bytes(b"a\xFF")),
            "x",
        )
        .unwrap();
        assert!(s.refusal("site", Kind::Page).contains("isn't a name"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_leads_only_to_a_file_inside() {
        let s = Scratch::new();
        s.put("site/index.html", "x");
        let inside = s.put("shared/logo.txt", "logo");
        link(&inside, s.work.join("site/logo.txt"));
        link("../shared/logo.txt", s.work.join("site/again.txt"));
        let payload = s.read("site", Kind::Page).unwrap();
        assert_eq!(payload.files()["logo.txt"], b"logo");
        assert_eq!(payload.files()["again.txt"], b"logo");

        link(s.out.join("secret.html"), s.work.join("out.html"));
        assert!(
            s.refusal("out.html", Kind::Page)
                .starts_with("path is outside")
        );
        link(&s.out, s.work.join("way"));
        assert!(
            s.refusal("way/secret.html", Kind::Page)
                .starts_with("path is outside")
        );
        assert!(s.refusal("way", Kind::Page).starts_with("path is outside"));

        link(s.out.join("secret.html"), s.work.join("site/secret.html"));
        assert_eq!(
            s.refusal("site", Kind::Page),
            "secret.html is a link to nothing, or to a place outside your working folder."
        );
        fs::remove_file(s.work.join("site/secret.html")).unwrap();
        link(s.work.join("nothing"), s.work.join("site/gone"));
        assert!(
            s.refusal("site", Kind::Page)
                .starts_with("gone is a link to nothing, or")
        );
        fs::remove_file(s.work.join("site/gone")).unwrap();
        link("loop", s.work.join("site/loop"));
        assert!(
            s.refusal("site", Kind::Page)
                .starts_with("loop is a link to nothing, or")
        );
        fs::remove_file(s.work.join("site/loop")).unwrap();
        link(s.work.join("shared"), s.work.join("site/shared"));
        assert_eq!(
            s.refusal("site", Kind::Page),
            "shared isn't a regular file.",
            "a linked folder could hold itself"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_root_may_be_a_link_itself() {
        let s = Scratch::new();
        s.put("a.html", "x");
        let other = s.work.with_file_name("by-another-name");
        link(&s.work, &other);
        let roots = [Folder::chosen(&other).unwrap()];
        assert_eq!(roots[0].path(), s.work);
        let reach = Reach {
            base: Some(&other),
            home: None,
            roots: &roots,
            closed: None,
        };
        assert!(reach.read("a.html", Kind::Page).is_ok());
        assert!(
            reach
                .read(s.work.join("a.html").to_str().unwrap(), Kind::Page)
                .is_ok()
        );
    }

    #[test]
    fn a_second_name_for_a_file_is_refused() {
        let s = Scratch::new();
        fs::hard_link(s.out.join("secret.html"), s.work.join("mine.html")).unwrap();
        assert!(s.refusal("mine.html", Kind::Page).contains("hard link"));
        s.put("site/index.html", "x");
        fs::hard_link(s.out.join("secret.html"), s.work.join("site/a.html")).unwrap();
        assert!(
            s.refusal("site", Kind::Page)
                .contains("a.html isn't a plain file")
        );
    }

    /// A project that is the person's home folder has Aere's own in it.
    #[test]
    fn a_closed_folder_inside_a_root_is_not_read_from() {
        let s = Scratch::new();
        s.put("aere/private/index.html", "secret");
        s.put("aere/private/in/index.html", "secret");
        s.put("aere/index.html", "mine");
        s.put("index.html", "mine");
        let roots = [Folder::chosen(&s.work).unwrap()];
        let closed = Folder::chosen(&s.work.join("aere/private")).unwrap();
        let read = |path: &str, between: &mut dyn FnMut()| {
            Reach {
                base: Some(roots[0].path()),
                home: None,
                roots: &roots,
                closed: Some(&closed),
            }
            .read_with(path, Kind::Page, between)
        };
        let secret = s.out.join("secret.html");
        let outside = refusal(read(secret.to_str().unwrap(), &mut || {}));
        for path in [
            "aere/private",
            "aere/private/index.html",
            "aere/private/in/index.html",
            "aere/private/nothing.html",
            "aere/private/../private/index.html",
        ] {
            assert_eq!(refusal(read(path, &mut || {})), outside, "{path}");
        }
        // It is left out of a folder around it.
        let all = read("aere", &mut || {}).unwrap();
        assert_eq!(all.files().keys().collect::<Vec<_>>(), ["index.html"]);
        #[cfg(unix)]
        {
            link(s.work.join("aere/private"), s.work.join("way"));
            assert_eq!(refusal(read("way/index.html", &mut || {})), outside);
            fs::remove_file(s.work.join("way")).unwrap();
            // A link that comes once the path was looked at.
            for (path, moments) in [("way/in/index.html", 1..=2), ("way/in", 1..=3)] {
                for moment in moments {
                    let was = s.work.join(format!("was{moment}{}", path.len()));
                    s.put("way/in/index.html", "mine");
                    let mut at = 0;
                    let said = read(path, &mut || {
                        at += 1;
                        if at == moment {
                            fs::rename(s.work.join("way"), &was).unwrap();
                            link(s.work.join("aere/private"), s.work.join("way"));
                        }
                    });
                    assert!(at >= moment, "{path} has no moment {moment}");
                    // (An open folder goes on being the one it was.)
                    if let Ok(read) = said {
                        assert_eq!(read.files()["index.html"], b"mine", "{path} at {moment}");
                    }
                    fs::remove_file(s.work.join("way")).unwrap();
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_is_no_file_is_refused_without_waiting_for_it() {
        // On a thread of its own: if it waited, it would wait for ever.
        let (done, is_done) = std::sync::mpsc::channel();
        let reading = std::thread::spawn(move || {
            what_is_no_file();
            let _ = done.send(());
        });
        let waited = is_done.recv_timeout(std::time::Duration::from_secs(60));
        assert_ne!(waited, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        reading.join().unwrap();
    }

    #[cfg(unix)]
    fn what_is_no_file() {
        let s = Scratch::new();
        s.put("site/index.html", "x");
        for at in ["pipe.html", "site/pipe"] {
            let made = std::process::Command::new("mkfifo")
                .arg(s.work.join(at))
                .status()
                .unwrap();
            assert!(made.success());
        }
        assert_eq!(
            s.refusal("pipe.html", Kind::Page),
            "pipe.html isn't a regular file."
        );
        assert_eq!(s.refusal("site", Kind::Page), "pipe isn't a regular file.");
        // /dev/zero never ends.
        let roots = [Folder::chosen(Path::new("/dev")).unwrap()];
        let reach = Reach {
            base: None,
            home: None,
            roots: &roots,
            closed: None,
        };
        assert_eq!(
            refusal(reach.read("/dev/zero", Kind::Image)),
            "zero isn't a regular file."
        );
    }

    #[cfg(unix)]
    #[test]
    fn what_is_swapped_between_the_check_and_the_read_is_not_followed() {
        // The file itself, at each moment there is.
        for moment in 1..=2 {
            let s = Scratch::new();
            let path = s.put("a.html", "mine");
            let mut at = 0;
            let result = s.read_with("a.html", Kind::Page, &mut || {
                at += 1;
                if at == moment {
                    fs::remove_file(&path).unwrap();
                    link(s.out.join("secret.html"), &path);
                }
            });
            assert_eq!(
                refusal(result),
                "a.html changed while Aere read it. Try again.",
                "at {moment}"
            );
        }
        // A folder above it.
        for (moment, words) in [
            (1, "secret.html is outside your working folder."),
            (2, "secret.html changed while Aere read it. Try again."),
        ] {
            let s = Scratch::new();
            s.put("in/secret.html", "mine");
            let mut at = 0;
            let result = s.read_with("in/secret.html", Kind::Page, &mut || {
                at += 1;
                if at == moment {
                    fs::rename(s.work.join("in"), s.work.join("was")).unwrap();
                    link(&s.out, s.work.join("in"));
                }
            });
            assert_eq!(refusal(result), words, "at {moment}");
        }
        // The folder that is handed over, a folder in it, a file in it, and what a link in it leads to.
        for (moment, swapped) in (1..=3).flat_map(|moment| {
            ["site", "site/css", "site/css/secret.html", "shared"].map(|name| (moment, name))
        }) {
            let s = Scratch::new();
            s.put("site/index.html", "mine");
            s.put("site/css/secret.html", "mine");
            s.put("shared/secret.html", "mine");
            link(
                s.work.join("shared/secret.html"),
                s.work.join("site/linked.html"),
            );
            let mut at = 0;
            let result = s.read_with("site", Kind::Page, &mut || {
                at += 1;
                if at == moment {
                    fs::rename(s.work.join(swapped), s.work.join("was")).unwrap();
                    let to = if swapped.ends_with("html") {
                        s.out.join("secret.html")
                    } else {
                        s.out.clone()
                    };
                    link(to, s.work.join(swapped));
                }
            });
            assert!(at >= moment);
            // Read whole as it was, or refused: never what is outside.
            if let Ok(payload) = result {
                assert!(
                    payload.files().values().all(|data| data == b"mine"),
                    "{swapped} at {moment}"
                );
                assert_eq!(payload.files().len(), 3);
            }
        }
    }

    #[test]
    fn what_grows_past_the_limit_meanwhile_is_refused() {
        let s = Scratch::new();
        let path = s.put("a.md", "x");
        let result = s.read_with("a.md", Kind::Doc, &mut || {
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(limits::FILE_BYTES as u64 + 1)
                .unwrap();
        });
        assert!(refusal(result).contains("over the limit"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_that_says_it_is_empty_and_never_ends_is_cut_off() {
        // One that has a size of 0 and more to read than that.
        let dir = Dir::open_ambient_dir("/proc/self", ambient_authority()).unwrap();
        assert!(
            !bytes(&dir, Path::new("status"), "status", 1 << 20, None)
                .unwrap()
                .is_empty()
        );
        assert!(
            matches!(bytes(&dir, Path::new("status"), "status", 10, None), Err(Problem::Refused(words)) if words.contains("over the limit"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_path_on_another_machine_is_not_looked_at() {
        let s = Scratch::new();
        for path in [
            r"\\aere.invalid\share\a.html",
            r"\\.\pipe\a.html",
            r"\\?\UNC\aere.invalid\share\a.html",
        ] {
            assert!(
                s.refusal(path, Kind::Page).starts_with("path is outside"),
                "{path}"
            );
            let reach = |roots| Reach {
                base: None,
                home: None,
                roots,
                closed: None,
            };
            let local = [Folder(s.work.clone())];
            assert!(!reach(&local).is_on_a_disk(Path::new(path)));
            assert!(reach(&local).is_on_a_disk(&s.work));
        }
        // Unless the person chose a folder there, however either is written.
        let (short, long) = (r"\\Host\share\a", r"\\?\UNC\host\Share\a");
        for (root, path) in [(short, long), (long, short), (long, long)] {
            let reach = |root: &str| {
                Reach {
                    base: None,
                    home: None,
                    roots: &[Folder(root.into())],
                    closed: None,
                }
                .is_on_a_disk(Path::new(path))
            };
            assert!(reach(root));
            assert!(!reach(r"\\host\other\a") && !reach(r"C:\a"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_became_a_link_later_leads_nowhere() {
        let s = Scratch::new();
        s.put("tree/in/index.html", "mine");
        s.put("site/index.html", "mine");
        let roots = ["", "tree", "tree/in"].map(|name| Folder::chosen(&s.work.join(name)).unwrap());
        let reach = |roots| Reach {
            base: Some(&s.work),
            home: None,
            roots,
            closed: None,
        };
        assert!(reach(&roots).read("tree", Kind::Page).is_err());
        assert!(reach(&roots).read("tree/in", Kind::Page).is_ok());
        fs::rename(s.work.join("tree"), s.work.join("was")).unwrap();
        link(&s.out, s.work.join("tree"));
        link(s.out.join("secret.html"), s.work.join("site/a.html"));
        fs::create_dir(s.out.join("in")).unwrap();
        fs::write(s.out.join("in/index.html"), "secret").unwrap();
        for path in ["site", "tree/secret.html", "tree/in", "tree"] {
            for roots in [&roots[..], &roots[1..]] {
                assert!(reach(roots).read(path, Kind::Page).is_err(), "{path}");
            }
        }
        assert!(roots[1].open().is_err() && roots[2].open().is_err());
        assert!(Folder::chosen(&s.work.join("nothing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn whether_something_is_outside_is_not_said() {
        let s = Scratch::new();
        link(s.out.join("secret.html"), s.work.join("a.html"));
        link(s.out.join("nothing.html"), s.work.join("b.html"));
        link(s.out.join("nothing"), s.work.join("c"));
        let words = s.refusal("a.html", Kind::Page);
        assert!(words.starts_with("path is outside"));
        assert_eq!(s.refusal("b.html", Kind::Page), words);
        assert_eq!(s.refusal("c/x.html", Kind::Page), words);
    }

    #[test]
    fn only_the_persons_own_home_has_a_short_name() {
        let s = Scratch::new();
        s.put("~name/a.html", "x");
        s.put("~", "x");
        assert!(s.read("~name/a.html", Kind::Page).is_ok());
        assert!(s.refusal("~", Kind::Page).starts_with("path is outside"));
        let roots = [Folder::chosen(&s.out).unwrap()];
        let reach = Reach {
            base: None,
            home: Some(&s.out),
            roots: &roots,
            closed: None,
        };
        assert!(reach.read("~/secret.html", Kind::Page).is_ok());
    }

    #[test]
    fn why_a_file_could_not_be_read() {
        use io::{Error, ErrorKind};
        let own = Error::new(ErrorKind::PermissionDenied, "escape");
        assert!(couldnt_read("a", &own).words().contains("outside"));
        let code = if cfg!(windows) { 5 } else { 13 };
        let systems = Error::from_raw_os_error(code);
        assert_eq!(
            couldnt_read("a", &systems).words(),
            "Aere couldn't read a: it isn't allowed."
        );
        let gone = Error::from(ErrorKind::NotFound);
        assert!(
            couldnt_read("a", &gone)
                .words()
                .contains("isn't there any more")
        );
    }

    #[test]
    fn videos_are_validated_by_magic_bytes_and_confined() {
        use crate::video::test_fixtures::{ebml_with_doctype, isobmff, mov, mp4, webm};
        let s = Scratch::new();
        let mp4_bytes = mp4();
        let mov_bytes = mov();
        let webm_bytes = webm();
        s.put("clip.mp4", &mp4_bytes);
        s.put("demo.mov", &mov_bytes);
        s.put("walk.webm", &webm_bytes);
        assert_eq!(
            s.read("clip.mp4", Kind::Video).unwrap().entry(),
            "video.mp4"
        );
        assert_eq!(
            s.read("demo.mov", Kind::Video).unwrap().entry(),
            "video.mov"
        );
        assert_eq!(
            s.read("walk.webm", Kind::Video).unwrap().entry(),
            "video.webm"
        );
        // Fake text, audio-only/image-only ISO BMFF, MKV, truncated EBML, and folders are refused.
        s.put("fake.mp4", b"not a video");
        assert!(
            s.refusal("fake.mp4", Kind::Video)
                .contains("MP4, MOV or WebM")
        );
        s.put("audio.mp4", isobmff(b"isom", Some(b"soun")));
        assert!(
            s.refusal("audio.mp4", Kind::Video)
                .contains("MP4, MOV or WebM")
        );
        s.put("photo.mp4", isobmff(b"heic", Some(b"vide")));
        assert!(
            s.refusal("photo.mp4", Kind::Video)
                .contains("MP4, MOV or WebM")
        );
        s.put("movie.webm", ebml_with_doctype(b"matroska"));
        assert!(
            s.refusal("movie.webm", Kind::Video)
                .contains("MP4, MOV or WebM")
        );
        s.put("short.webm", b"\x1A\x45\xDF\xA3\x9F\x42\x82\x84webm");
        assert!(
            s.refusal("short.webm", Kind::Video)
                .contains("MP4, MOV or WebM")
        );
        s.put("dir/clip.mp4", &mp4_bytes);
        assert!(s.refusal("dir", Kind::Video).contains("not a folder"));
        assert!(
            s.refusal("../out/secret.html", Kind::Video)
                .starts_with("path is outside")
        );
    }

    #[test]
    fn text_that_is_not_utf_8_is_refused_with_the_way_out() {
        let s = Scratch::new();
        for (name, kind) in [
            ("a.md", Kind::Doc),
            ("a.html", Kind::Page),
            ("a.svg", Kind::Diagram),
        ] {
            s.put(name, b"\xFF\xFEa\0");
            assert!(
                s.refusal(name, kind)
                    .ends_with("is UTF-16 text. Save it as UTF-8.")
            );
        }
    }
}
