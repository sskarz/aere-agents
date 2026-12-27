//! Unpacking Chrome's zip file, so that nothing in it leaves its folder.

use crate::Error;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Several times what Chrome has (about 700 files, half a gigabyte).
const MOST_FILES: usize = 20_000;
const MOST_BYTES: u64 = 3 << 30;
const LONGEST_LINK: u64 = 1024;

/// Unpack `file` into `folder`, which is new and empty. All of it has to be
/// in the one folder `within`.
pub fn unpack(file: File, folder: &Path, within: &str, stop: &AtomicBool) -> Result<(), Error> {
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(damaged)?;
    if archive.len() > MOST_FILES {
        return Err(Error::Damaged("too many files".into()));
    }
    let mut room = MOST_BYTES;
    // Made last: nothing is written through one.
    let mut links = Vec::new();
    for number in 0..archive.len() {
        let mut entry = archive.by_index(number).map_err(damaged)?;
        let path = inside(entry.name_raw(), within)?;
        let to = folder.join(&path);
        if entry.is_dir() {
            fs::create_dir_all(&to)?;
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        if entry.is_symlink() {
            let mut target = Vec::new();
            (&mut entry).take(LONGEST_LINK).read_to_end(&mut target)?;
            links.push((path, target));
            continue;
        }
        let mut out = new_file(&to, entry.unix_mode())?;
        copy(&mut entry, &mut out, &mut room, stop)?;
    }
    drop(archive);
    make_links(folder, within, links)
}

fn damaged(err: impl std::fmt::Display) -> Error {
    Error::Damaged(err.to_string())
}

/// The path an entry's name stands for: plain names, one below the other,
/// the first of them `within`.
fn inside(name: &[u8], within: &str) -> Result<PathBuf, Error> {
    let bad = || Error::Damaged("a file in it has a name it may not have".into());
    let name = std::str::from_utf8(name).map_err(|_| bad())?;
    let name = name.strip_suffix('/').unwrap_or(name);
    let mut parts = name.split('/');
    if parts.next() != Some(within) || !name.split('/').all(is_plain) {
        return Err(bad());
    }
    Ok(name.split('/').collect())
}

/// A name that is one step down on every system: Windows also reads `\` and
/// `:`, and drops dots and spaces at the end.
fn is_plain(part: &str) -> bool {
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.contains(['\\', ':'])
        && !part.contains(char::is_control)
}

/// A file that wasn't there. The person's alone to change; run by whoever
/// could run it in the zip file.
fn new_file(path: &Path, mode: Option<u32>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let runs = mode.is_some_and(|mode| mode & 0o111 != 0);
        options.mode(if runs { 0o755 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

/// All of `from`, whose checksum is looked at on the way.
fn copy(
    from: &mut impl Read,
    to: &mut File,
    room: &mut u64,
    stop: &AtomicBool,
) -> Result<(), Error> {
    let mut some = vec![0; 256 * 1024];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let read = match from.read(&mut some) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(damaged(err)),
        };
        *room = room
            .checked_sub(read as u64)
            .ok_or_else(|| Error::Damaged("it unpacks to too much".into()))?;
        to.write_all(&some[..read])?;
    }
}

/// The Mac's Chrome has a few links from one of its folders to another. Each
/// has to end in `within`, also by way of the others.
fn make_links(folder: &Path, within: &str, links: Vec<(PathBuf, Vec<u8>)>) -> Result<(), Error> {
    let bad = || Error::Damaged("a link in it leads out of it".into());
    let mut made = HashSet::new();
    for (path, target) in &links {
        let target = std::str::from_utf8(target).map_err(|_| bad())?;
        // Down only: such a link can't lead out, whatever the others do.
        let down = Path::new(target)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        if !down || !target.split('/').all(is_plain) || !made.insert(path) {
            return Err(bad());
        }
        link(target, &folder.join(path))?;
    }
    // And there is something at the end of each.
    let root = fs::canonicalize(folder.join(within))?;
    for (path, _) in &links {
        let ends = fs::canonicalize(folder.join(path)).map_err(|_| bad())?;
        if !ends.starts_with(&root) {
            return Err(bad());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link(target: &str, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

/// Google's Chrome for Windows has none.
#[cfg(not(unix))]
fn link(_: &str, _: &Path) -> io::Result<()> {
    Err(io::Error::other("a link in a zip file for Windows"))
}
