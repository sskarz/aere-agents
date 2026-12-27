//! Unpacking Chrome's zip file, so that nothing in it leaves its folder.

use crate::Error;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek as _, SeekFrom, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// How much a zip file may bring.
pub struct Limits {
    pub files: u16,
    pub bytes: u64,
    /// How many folders deep.
    pub depth: usize,
    /// How long what a link says may be.
    pub link: u64,
}

/// Several times what Chrome has: up to 700 files, half a gigabyte and 12
/// folders one in the other.
pub const CHROME: Limits = Limits {
    files: 20_000,
    bytes: 3 << 30,
    depth: 32,
    link: 1024,
};

/// Unpack `file` into `folder`, which is new and empty. All of it has to be
/// in the one folder `within`.
pub fn unpack(
    mut file: File,
    folder: &Path,
    within: &str,
    limits: &Limits,
    stop: &AtomicBool,
) -> Result<(), Error> {
    count(&mut file, limits)?;
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(damaged)?;
    let mut room = limits.bytes;
    // Made last: nothing is written through one.
    let mut links = Vec::new();
    for number in 0..archive.len() {
        let mut entry = archive.by_index(number).map_err(damaged)?;
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let path = inside(entry.name_raw(), within)?;
        if path.components().count() > limits.depth {
            return Err(Error::Damaged("too many folders".into()));
        }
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
            let mut says = (&mut entry).take(limits.link + 1);
            says.read_to_end(&mut target).map_err(damaged)?;
            if target.len() as u64 > limits.link {
                return Err(Error::Damaged("a link in it is too long".into()));
            }
            links.push((path, target));
            continue;
        }
        let mut out = new_file(&to, entry.unix_mode())?;
        copy(&mut entry, &mut out, &mut room, stop)?;
        // Or a mark could outlast a power cut that this doesn't.
        out.sync_all()?;
    }
    drop(archive);
    make_links(folder, within, links)
}

fn damaged(_: impl std::error::Error) -> Error {
    Error::Damaged("it can't be unpacked".into())
}

/// How many files there are, by the record a zip file ends with: the library
/// makes room for as many as that says before it can be asked.
fn count(file: &mut File, limits: &Limits) -> Result<(), Error> {
    const RECORD: usize = 22;
    /// What the list says of a file, at most: more than any name has.
    const EACH: u32 = 1024;
    let mut end = [0; RECORD];
    let mut list = [0; 4];
    let at = file
        .seek(SeekFrom::End(-(RECORD as i64)))
        .map_err(damaged)?;
    file.read_exact(&mut end)?;
    let short = |at: usize| u16::from_le_bytes([end[at], end[at + 1]]);
    let long = |at: usize| u32::from_le_bytes([end[at], end[at + 1], end[at + 2], end[at + 3]]);
    // Where the list of the files begins.
    file.seek(SeekFrom::Start(long(16).into()))?;
    file.read_exact(&mut list).map_err(damaged)?;
    file.rewind()?;
    // Google's has no comment after it, is in one part, and its list ends
    // where this begins. Then the library goes by this record too, and not
    // by another one before it.
    let whole = end.starts_with(b"PK\x05\x06")
        && list == *b"PK\x01\x02"
        && [4, 6, 20].map(short) == [0; 3]
        && short(8) == short(10)
        && u64::from(long(16)) + u64::from(long(12)) == at;
    if !whole {
        return Err(Error::Damaged("it isn't whole".into()));
    }
    if short(10) > limits.files || long(12) > u32::from(limits.files) * EACH {
        return Err(Error::Damaged("too many files".into()));
    }
    Ok(())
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
/// `:`, drops dots and spaces at the end, and has names that are devices.
fn is_plain(part: &str) -> bool {
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        && !part.contains(char::is_control)
        && !is_device(part)
}

/// `NUL`, `com1.txt` and the like.
fn is_device(name: &str) -> bool {
    let name = name.split('.').next().unwrap_or_default();
    let name = name.trim_end().to_ascii_uppercase();
    let numbered = |kind: &str| {
        let number = name.strip_prefix(kind);
        number.is_some_and(|n| {
            let mut n = n.chars();
            matches!(
                (n.next(), n.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    };
    let named = ["CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$"];
    named.contains(&name.as_str()) || numbered("COM") || numbered("LPT")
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

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    /// Unpack a zip file with two files, one folder below the first, and a
    /// link.
    fn try_with(limits: &Limits) -> Result<(), Error> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        let plain = SimpleFileOptions::default();
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("w/a", plain).unwrap();
        zip.write_all(b"12345").unwrap();
        zip.start_file("w/b/c", plain).unwrap();
        zip.write_all(b"12345").unwrap();
        if cfg!(unix) {
            zip.add_symlink("w/l", "b/c", plain).unwrap();
        }
        zip.finish().unwrap();
        let folder = dir.path().join("to");
        fs::create_dir(&folder).unwrap();
        let stop = AtomicBool::new(false);
        unpack(File::open(path).unwrap(), &folder, "w", limits, &stop)
    }

    #[test]
    fn a_file_with_more_than_fits_is_refused() {
        let just = || Limits {
            files: if cfg!(unix) { 3 } else { 2 },
            bytes: 10,
            depth: 3,
            link: 3,
        };
        try_with(&just()).unwrap();
        let mut each = vec![just(), just(), just()];
        each[0].files -= 1;
        each[1].bytes -= 1;
        each[2].depth -= 1;
        if cfg!(unix) {
            each.push(Limits { link: 2, ..just() });
        }
        for (which, limits) in each.iter().enumerate() {
            let refused = try_with(limits);
            assert!(
                matches!(refused, Err(Error::Damaged(_))),
                "{which}: {refused:?}"
            );
        }
    }

    /// Not only between two files: Chrome's largest takes a while.
    #[test]
    fn it_stops_in_the_middle_of_a_file() {
        struct Endless<'a>(&'a AtomicBool);
        impl Read for Endless<'_> {
            fn read(&mut self, some: &mut [u8]) -> io::Result<usize> {
                self.0.store(true, Ordering::Relaxed);
                Ok(some.len())
            }
        }
        let stop = AtomicBool::new(false);
        let mut to = tempfile::tempfile().unwrap();
        let done = copy(&mut Endless(&stop), &mut to, &mut (1 << 22), &stop);
        assert!(matches!(done, Err(Error::Stopped)), "{done:?}");
    }

    /// The library is never asked about a file that says it has millions.
    #[test]
    fn what_a_file_says_it_has_is_looked_at_first() {
        /// The numbers of the record, and the length of the list before it.
        struct Says {
            parts: [u16; 2],
            files: [u16; 2],
            list: u32,
            from: u32,
            comment: u16,
            really: usize,
        }
        let fine = || Says {
            parts: [0; 2],
            files: [700; 2],
            list: 50,
            from: 7,
            comment: 0,
            really: 50,
        };
        let counted = |says: Says| {
            let mut all = b"before.PK\x01\x02".to_vec();
            all.resize(7 + says.really, 0);
            all.extend(b"PK\x05\x06");
            for number in says.parts.into_iter().chain(says.files) {
                all.extend(number.to_le_bytes());
            }
            all.extend(says.list.to_le_bytes());
            all.extend(says.from.to_le_bytes());
            all.extend(says.comment.to_le_bytes());
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(&all).unwrap();
            count(&mut file, &CHROME)
        };
        counted(fine()).unwrap();
        let long = 30_000_000;
        for (what, says) in [
            (
                "many",
                Says {
                    files: [20_001; 2],
                    ..fine()
                },
            ),
            (
                "two counts",
                Says {
                    files: [1, 700],
                    ..fine()
                },
            ),
            (
                "parts",
                Says {
                    parts: [0, 1],
                    ..fine()
                },
            ),
            (
                "a long list",
                Says {
                    list: long,
                    really: long as usize,
                    ..fine()
                },
            ),
            ("another list", Says { from: 8, ..fine() }),
            ("a gap", Says { list: 49, ..fine() }),
            (
                "far away",
                Says {
                    from: u32::MAX,
                    ..fine()
                },
            ),
            (
                "a comment",
                Says {
                    comment: 1,
                    ..fine()
                },
            ),
        ] {
            assert!(counted(says).is_err(), "{what}");
        }
        let mut short = tempfile::tempfile().unwrap();
        short.write_all(b"PK").unwrap();
        assert!(count(&mut short, &CHROME).is_err());
    }
}
