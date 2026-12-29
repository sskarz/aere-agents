// Added for Aere Agents.
//! Which files a chat shows without a press: those in the chat's own folders, in temporary ones and where agents put the pictures they
//! make, and any that a finished step of the chat worked with. Nothing outside them is even looked at before the person says so.

use super::format::{self, Format};
use loft_protocol::{MediaFound, MediaKind};
use std::path::{Component, Path, PathBuf};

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

/// The ways `target` can be meant: agents write "My%20Folder" and "My Folder".
pub(super) fn spellings(target: &str, base: &Path, home: Option<&Path>) -> Vec<PathBuf> {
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
        let mut is_gone = false;
        for path in spellings(target, &self.base, self.home.as_deref()) {
            let is_allowed = may(&path);
            let all: [&[PathBuf]; 4] = [&own, &folders, &self.temporary, &temporary];
            if !is_allowed && !is_in(&path, &all) {
                continue;
            }
            let Ok(file) = loft_config::canonicalize(&path) else {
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
            if !is_allowed && is_far(&about) {
                return MediaFound::Asks;
            }
            return found(&file, &path);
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
fn is_far(about: &std::fs::Metadata) -> bool {
    const DATALESS: u32 = 0x4000_0000;
    std::os::macos::fs::MetadataExt::st_flags(about) & DATALESS != 0
}

#[cfg(not(target_os = "macos"))]
fn is_far(_: &std::fs::Metadata) -> bool {
    false
}

/// What `file` is, which the agent wrote as `named`.
pub(super) fn found(file: &Path, named: &Path) -> MediaFound {
    use std::io::Read as _;
    let path = file.to_string_lossy().into_owned();
    let of_name = |path: &Path| Format::of_name(&path.to_string_lossy());
    let format = match of_name(file).or_else(|| of_name(named)) {
        Some(format) if format.is_shown() => format,
        _ => return MediaFound::Other { path },
    };
    let mut size = None;
    if format.kind() == MediaKind::Picture {
        // (Its first bytes say what it really is, and how large.)
        let mut bytes = Vec::new();
        let read =
            std::fs::File::open(file).and_then(|open| open.take(MOST_READ).read_to_end(&mut bytes));
        let real = Format::of_bytes(&bytes).filter(|real| real.kind() == MediaKind::Picture);
        size = read
            .ok()
            .and(real)
            .and_then(|real| format::size(real, &bytes));
        if size.is_none() {
            return MediaFound::Missing;
        }
    }
    MediaFound::File {
        path,
        kind: format.kind(),
        size,
    }
}

/// More of a picture's file isn't read.
const MOST_READ: u64 = 100 * 1024 * 1024;
