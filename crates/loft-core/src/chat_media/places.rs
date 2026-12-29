// Added for Aere Agents.
//! Which files a chat shows without a press: those in the chat's own folders, in temporary ones and where agents put the pictures they
//! make, and any that a finished step of the chat worked with. Nothing outside them is even looked at before the person says so.

use super::format::{self, Format};
use loft_protocol::{MediaFound, MediaKind};
use std::io::{Read as _, Seek as _};
use std::path::{Component, Path, PathBuf, Prefix};

pub(super) struct Places {
    /// What a path that isn't whole is from.
    pub base: PathBuf,
    pub folders: Vec<PathBuf>,
    /// Other people on this computer write there too.
    pub temporary: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

/// Where agents put the pictures they make.
pub(super) fn agents_folders(home: &Path) -> impl Iterator<Item = PathBuf> {
    [
        ".codex/generated_images",
        ".gemini/antigravity/brain",
        ".gemini/antigravity-cli/brain",
    ]
    .into_iter()
    .map(|folder| home.join(folder))
}

/// Without `.` and `..`, going by the words alone.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// Not the home folder, one it is in, or one of the person's own in it: all their files are in there.
fn is_the_persons(folder: &Path, home: &Path) -> bool {
    const OWN: [&str; 8] = [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Movies",
        "Videos",
        "Music",
        "Library",
    ];
    home.starts_with(folder)
        || folder.parent() == Some(home) && OWN.iter().any(|name| folder.ends_with(name))
}

/// The other computer that `path` is on. (Only Windows has such paths: it connects there with the person's sign-in as soon as somebody
/// looks.)
fn share(path: &Path) -> Option<Prefix<'_>> {
    let Some(Component::Prefix(start)) = path.components().next() else {
        return None;
    };
    let is_disk = matches!(start.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_));
    (!is_disk).then(|| start.kind())
}

/// Whether a link on the way to `path` leads to a place for which `is_far` holds. None is followed there.
pub(super) fn leads_far(path: &Path, is_far: impl Fn(&Path) -> bool) -> bool {
    const MOST_LINKS: usize = 40;
    let mut links = 0;
    let mut left: Vec<PathBuf> = path.components().map(|c| c.as_os_str().into()).collect();
    left.reverse();
    let mut here = PathBuf::new();
    while let Some(part) = left.pop() {
        if part.as_os_str() == ".." {
            here.pop();
            continue;
        }
        let next = here.join(&part);
        if is_far(&next) {
            return true;
        }
        let Ok(to) = std::fs::read_link(&next) else {
            here = next;
            continue;
        };
        links += 1;
        if links > MOST_LINKS || is_far(&to) {
            return true;
        }
        if to.is_absolute() {
            here = PathBuf::new();
        }
        left.extend(to.components().rev().map(|c| PathBuf::from(c.as_os_str())));
    }
    false
}

/// The ways `target` can be meant: agents write "My%20Folder" and "My Folder".
///
/// None of them is on another computer, unless the chat works there.
pub(super) fn spellings(target: &str, base: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let is_here = |path: &PathBuf| share(path).is_none_or(|there| share(base) == Some(there));
    let path = |text: &str| -> Option<PathBuf> {
        let path = match text.strip_prefix("~/") {
            Some(rest) => home?.join(rest),
            None => PathBuf::from(text),
        };
        if path.is_absolute() {
            return Some(plain(&path));
        }
        // ("mailto:x" is no file's name.)
        (!text.contains(':') && base.is_absolute()).then(|| plain(&base.join(path)))
    };
    if target
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
    {
        let url = url::Url::parse(target).ok();
        return url
            .and_then(|url| url.to_file_path().ok())
            .map(|path| plain(&path))
            .filter(is_here)
            .into_iter()
            .collect();
    }
    let mut all: Vec<PathBuf> = path(target).into_iter().collect();
    let read = crate::remote::percent_decode_path(target);
    if let Some(other) = read.as_deref().and_then(path)
        && !all.contains(&other)
    {
        all.push(other);
    }
    all.retain(is_here);
    all
}

impl Places {
    /// `target` as something to show. Links are followed first: the file itself has to be in one of the places.
    pub fn find(&self, target: &str, may: impl Fn(&Path) -> bool) -> MediaFound {
        let real = |folders: &[PathBuf]| -> Vec<PathBuf> {
            let real = folders.iter().map(loft_config::canonicalize);
            real.flatten().collect()
        };
        let folders = real(&self.folders);
        let home = self.home.as_ref().map(loft_config::canonicalize);
        let home = home.and_then(Result::ok);
        let is_fine = |folder: &PathBuf| home.as_deref().is_none_or(|h| !is_the_persons(folder, h));
        let folders: Vec<_> = folders.into_iter().filter(is_fine).collect();
        let temporary = real(&self.temporary);
        let is_in = |path: &Path, all: &[&[PathBuf]]| {
            let mut all = all.iter().flat_map(|all| all.iter());
            all.any(|folder| path != folder && path.starts_with(folder))
        };
        let own: Vec<_> = (self.folders.iter().filter(|f| {
            loft_config::canonicalize(f)
                .ok()
                .is_some_and(|f| folders.contains(&f))
        }))
        .cloned()
        .collect();
        let all = spellings(target, &self.base, self.home.as_deref());
        // Nothing that a press could bring.
        let mut is_gone = all.is_empty();
        let is_far =
            |path: &Path| share(path).is_some_and(|there| share(&self.base) != Some(there));
        for path in all {
            let is_allowed = may(&path);
            let all: [&[PathBuf]; 4] = [&own, &folders, &self.temporary, &temporary];
            if !is_allowed && !is_in(&path, &all) {
                continue;
            }
            let file = (!cfg!(windows) || !leads_far(&path, is_far))
                .then(|| loft_config::canonicalize(&path).ok());
            let Some(file) = file.flatten() else {
                is_gone = true;
                continue;
            };
            let is_temporary = is_in(&file, &[&temporary]);
            if !is_allowed && !is_temporary && !is_in(&file, &[&folders]) {
                continue;
            }
            let Ok(about) = std::fs::metadata(&file) else {
                is_gone = true;
                continue;
            };
            if !about.is_file() || (!is_allowed && is_temporary && !self.is_ours(&about)) {
                return MediaFound::Missing;
            }
            if !is_allowed && is_in_the_cloud(&about) {
                return MediaFound::Asks;
            }
            return found(&file);
        }
        if is_gone {
            MediaFound::Missing
        } else {
            MediaFound::Asks
        }
    }

    /// Whether it is the person's own, as their home folder is.
    #[cfg(unix)]
    fn is_ours(&self, about: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let home = self.home.as_ref().and_then(|h| std::fs::metadata(h).ok());
        home.is_none_or(|home| home.uid() == about.uid())
    }

    #[cfg(not(unix))]
    fn is_ours(&self, _: &std::fs::Metadata) -> bool {
        true
    }
}

/// Only in iCloud: reading it would bring it here.
#[cfg(target_os = "macos")]
fn is_in_the_cloud(about: &std::fs::Metadata) -> bool {
    const DATALESS: u32 = 0x4000_0000;
    std::os::macos::fs::MetadataExt::st_flags(about) & DATALESS != 0
}

#[cfg(not(target_os = "macos"))]
fn is_in_the_cloud(_: &std::fs::Metadata) -> bool {
    false
}

/// What `file` is: by the ending of its own name, not of the one the agent wrote (`film.mp4` can lead to a program), and by its first
/// bytes. It may be handed to the program that opens such files.
pub(super) fn found(file: &Path) -> MediaFound {
    let path = file.to_string_lossy().into_owned();
    let named = Format::of_name(&path).filter(|format| format.is_shown());
    let Some(kind) = named.map(Format::kind) else {
        return MediaFound::Other { path };
    };
    let Some((real, size, version)) = look_into(file) else {
        return MediaFound::Missing;
    };
    if kind == MediaKind::Picture {
        if size.is_none() {
            return MediaFound::Missing;
        }
    } else if real.is_none_or(|real| real.kind() == MediaKind::Picture) {
        // (Whether it is a sound or a video, both begin alike.)
        return MediaFound::Other { path };
    }
    MediaFound::File {
        path,
        kind,
        size,
        version,
    }
}

/// What a file's first bytes say it is, a picture's size, and which version of it this is.
type Seen = (Option<Format>, Option<(u32, u32)>, u64);

fn look_into(file: &Path) -> Option<Seen> {
    let mut open = std::fs::File::open(file).ok()?;
    let about = open.metadata().ok()?;
    let mut start = Vec::new();
    (&mut open).take(512).read_to_end(&mut start).ok()?;
    open.rewind().ok()?;
    let real = Format::of_bytes(&start);
    let is_picture = |real: &Format| real.kind() == MediaKind::Picture;
    let size = real
        .filter(is_picture)
        .filter(|_| about.len() <= MOST_READ)
        .and_then(|real| format::size_in(real, std::io::BufReader::new(open)));
    Some((real, size, version(&about)))
}

/// Another one once it was written again.
pub(super) fn version(about: &std::fs::Metadata) -> u64 {
    let written = about.modified().ok();
    let since = written.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    let at = since.map_or(0, |since| since.as_nanos() as u64);
    at ^ about.len().rotate_left(40)
}

/// A larger picture isn't opened.
const MOST_READ: u64 = 100 * 1024 * 1024;
