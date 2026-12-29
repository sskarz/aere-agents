//! Unpacking a package of npm's, so that nothing in it leaves its folder.

use crate::Error;
use aere_fetch::{copy, is_plain, new_file};
use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The one folder everything in a package is in.
const WITHIN: &str = "package";

/// How much a package may bring.
pub struct Limits {
    pub files: usize,
    pub bytes: u64,
    /// How many folders deep.
    pub depth: usize,
}

/// Several times what the largest has: 45 files, half a gigabyte and 8
/// folders one in the other.
pub const LIMITS: Limits = Limits {
    files: 2_000,
    bytes: 3 << 30,
    depth: 24,
};

/// Unpack `file` into `folder`, which is new and empty. Only files and
/// folders: npm packs no links, and no names too long for the plain format.
pub fn unpack(file: File, folder: &Path, limits: &Limits, stop: &AtomicBool) -> Result<(), Error> {
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    let mut room = limits.bytes;
    // As they stand there: the library would read a long name whole, however
    // long it is.
    let entries = archive.entries().map_err(damaged)?.raw(true);
    for (number, entry) in entries.enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        let mut entry = entry.map_err(damaged)?;
        if number >= limits.files {
            return Err(Error::Damaged("too many files".into()));
        }
        // What is skipped is read too.
        if entry.size() > room {
            return Err(Error::Damaged("it unpacks to too much".into()));
        }
        let path = inside(&entry.path_bytes())?;
        if path.components().count() > limits.depth {
            return Err(Error::Damaged("too many folders".into()));
        }
        let to = folder.join(&path);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&to)?;
            continue;
        }
        if !kind.is_file() {
            return Err(Error::Damaged("something in it is no file".into()));
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        let mode = entry.header().mode().map_err(damaged)?;
        let mut out = new_file(&to, Some(mode))?;
        copy(&mut entry, &mut out, &mut room, stop)?;
        // Or a mark could outlast a power cut that this doesn't.
        out.sync_all()?;
    }
    Ok(())
}

/// Unpack `file`, which holds the program `name` and nothing else, to `to`.
pub fn one(
    file: File,
    name: &str,
    to: &Path,
    mut room: u64,
    stop: &AtomicBool,
) -> Result<(), Error> {
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    let mut entries = archive.entries().map_err(damaged)?.raw(true);
    let first = entries.next().ok_or_else(|| not_alone(name))?;
    let mut entry = first.map_err(damaged)?;
    let path = entry.path_bytes();
    let is_it = path.strip_prefix(b"./").unwrap_or(&path) == name.as_bytes();
    if !is_it || !entry.header().entry_type().is_file() {
        return Err(not_alone(name));
    }
    program(&mut entry, to, &mut room, stop)?;
    match entries.next() {
        None => Ok(()),
        Some(_) => Err(not_alone(name)),
    }
}

/// `file` is the program.
pub fn bare(mut file: File, to: &Path, mut room: u64, stop: &AtomicBool) -> Result<(), Error> {
    program(&mut file, to, &mut room, stop)
}

fn program(
    from: &mut impl std::io::Read,
    to: &Path,
    room: &mut u64,
    stop: &AtomicBool,
) -> Result<(), Error> {
    let mut out = new_file(to, Some(0o755))?;
    copy(from, &mut out, room, stop)?;
    out.sync_all()?;
    Ok(())
}

fn not_alone(name: &str) -> Error {
    Error::Damaged(format!("there is something else in it than {name}"))
}

fn damaged(_: std::io::Error) -> Error {
    Error::Damaged("it can't be unpacked".into())
}

/// The path an entry's name stands for: plain names, one below the other,
/// the first of them [`WITHIN`].
fn inside(name: &[u8]) -> Result<PathBuf, Error> {
    let bad = || Error::Damaged("a file in it has a name it may not have".into());
    let name = std::str::from_utf8(name).map_err(|_| bad())?;
    let name = name.strip_suffix('/').unwrap_or(name);
    if name.split('/').next() != Some(WITHIN) || !name.split('/').all(is_plain) {
        return Err(bad());
    }
    Ok(name.split('/').collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    #[test]
    fn a_program_that_comes_by_itself_is_put_down_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fs::write(&from, "12345").unwrap();
        let stop = AtomicBool::new(false);
        for (room, fits) in [(5, true), (4, false)] {
            let to = dir.path().join(format!("to{room}"));
            let done = bare(File::open(&from).unwrap(), &to, room, &stop);
            assert_eq!(done.is_ok(), fits);
            if fits {
                assert_eq!(fs::read(&to).unwrap(), b"12345");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let mode = fs::metadata(&to).unwrap().permissions().mode();
                    assert_eq!(mode & 0o700, 0o700);
                }
            }
        }
    }

    #[test]
    fn a_file_with_more_than_fits_is_refused() {
        let try_with = |limits: &Limits| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("a.tgz");
            let gz = GzEncoder::new(File::create(&path).unwrap(), Compression::fast());
            let mut tar = tar::Builder::new(gz);
            for name in ["package/a", "package/b/c"] {
                let mut header = tar::Header::new_ustar();
                header.set_size(5);
                header.set_mode(0o644);
                tar.append_data(&mut header, name, &b"12345"[..]).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
            let folder = dir.path().join("to");
            fs::create_dir(&folder).unwrap();
            unpack(
                File::open(path).unwrap(),
                &folder,
                limits,
                &AtomicBool::new(false),
            )
        };
        let just = || Limits {
            files: 2,
            bytes: 10,
            depth: 3,
        };
        try_with(&just()).unwrap();
        let mut each = [just(), just(), just()];
        each[0].files -= 1;
        each[1].bytes -= 1;
        each[2].depth -= 1;
        for (which, limits) in each.iter().enumerate() {
            let refused = try_with(limits);
            assert!(
                matches!(refused, Err(Error::Damaged(_))),
                "{which}: {refused:?}"
            );
        }
    }

    /// A program that is packed alone, as Google has Antigravity.
    #[test]
    fn one_program_is_unpacked_and_nothing_beside_it() {
        let unpacked = |entries: &[(&str, tar::EntryType)], room| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("a.tar.gz");
            let gz = GzEncoder::new(File::create(&path).unwrap(), Compression::fast());
            let mut tar = tar::Builder::new(gz);
            for (name, kind) in entries {
                let mut header = tar::Header::new_ustar();
                header.set_size(5);
                header.set_mode(0o644);
                header.set_entry_type(*kind);
                tar.append_data(&mut header, name, &b"12345"[..]).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
            let to = dir.path().join("agy");
            let file = File::open(path).unwrap();
            one(file, "antigravity", &to, room, &AtomicBool::new(false))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = fs::metadata(&to).unwrap().permissions().mode();
                assert_eq!(mode & 0o111, 0o111, "it can be started");
            }
            Ok::<_, Error>(fs::read(to).unwrap())
        };
        let file = tar::EntryType::Regular;
        assert_eq!(unpacked(&[("antigravity", file)], 5).unwrap(), b"12345");
        for (entries, room) in [
            (&[][..], 5),
            (&[("antigravity", file)], 4),
            (&[("another", file)], 5),
            (&[("antigravity", tar::EntryType::Symlink)], 5),
            (&[("antigravity", file), ("more", file)], 50),
        ] {
            let refused = unpacked(entries, room);
            assert!(matches!(refused, Err(Error::Damaged(_))), "{refused:?}");
        }
    }
}
