//! Files that a kill, a link or another program can't turn into something else.

use std::{
    ffi::OsStr,
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, SystemTime},
};

/// Whether the folder is there. A link in its place is an error, wherever it leads.
pub(crate) fn folder_is_there(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other(
            "something that isn't a folder is in the folder's place",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Makes `path` in a folder that is there, for the person's account only.
pub(crate) fn make_folder(path: &Path) -> io::Result<()> {
    if folder_is_there(path)? {
        return Ok(());
    }
    step()?;
    private_folder().create(path)
}

pub(crate) fn private_folder() -> DirBuilder {
    #[allow(unused_mut)]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// Never follows a link and never waits on a pipe.
fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

pub(crate) struct Found {
    pub bytes: Vec<u8>,
    /// Of the whole file. More than `bytes` holds: it was longer than the limit, and `bytes` is empty.
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// `None`: there is no such file. A link or anything else that isn't a plain file is an error.
pub(crate) fn read(path: &Path, limit: usize) -> io::Result<Option<Found>> {
    let file = match options().read(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let about = file.metadata()?;
    if !about.is_file() {
        return Err(io::Error::other("it isn't a plain file"));
    }
    let mut bytes = Vec::new();
    // One more than allowed: a file may have grown since it was measured.
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    let mut size = about.len();
    if bytes.len() > limit {
        size = size.max(bytes.len() as u64);
        bytes = Vec::new();
    } else {
        size = bytes.len() as u64;
    }
    Ok(Some(Found {
        bytes,
        size,
        modified: about.modified().ok(),
    }))
}

/// Writes `path` whole or not at all: first beside it as `new.tmp` in `workshop`, a folder on the same disk where nobody else
/// writes meanwhile.
pub(crate) fn write(workshop: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = workshop.join("new.tmp");
    remove(&new)?;
    let mut file = options().write(true).create_new(true).open(&new)?;
    let half = bytes.len() / 2;
    file.write_all(&bytes[..half])?;
    step()?;
    file.write_all(&bytes[half..])?;
    file.sync_all()?;
    drop(file);
    step()?;
    rename(&new, path)?;
    remember(path);
    Ok(())
}

/// Writes a file that isn't there yet, in a folder that nobody uses until it is whole.
pub(crate) fn write_aside(path: &Path, bytes: &[u8]) -> io::Result<()> {
    step()?;
    options()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)
}

/// Fine when there is nothing.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    step()?;
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        Err(_) => Ok(()),
        Ok(()) => {
            remember(path);
            Ok(())
        }
    }
}

/// Fine when there is nothing. A link inside goes, not what it leads to.
pub(crate) fn remove_folder(path: &Path) -> io::Result<()> {
    if !folder_is_there(path)? {
        return Ok(());
    }
    step()?;
    fs::remove_dir_all(path)
}

pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            // On Windows a virus scanner or an indexer may hold a new file for a moment.
            Err(error)
                if cfg!(windows)
                    && error.kind() == io::ErrorKind::PermissionDenied
                    && tries < 50 =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
}

/// So that a power cut doesn't take the new name back. Not every system can, and the file itself is safe without.
fn remember(path: &Path) {
    #[cfg(unix)]
    if let Some(folder) = path.parent()
        && let Ok(folder) = File::open(folder)
    {
        let _ = folder.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The names right in a folder that are text, and whether each is a plain file (a link isn't).
pub(crate) fn list(folder: &Path) -> io::Result<Vec<(String, bool)>> {
    if !folder_is_there(folder)? {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Some(name) = OsStr::to_str(&entry.file_name()) {
            names.push((name.to_owned(), entry.file_type()?.is_file()));
        }
    }
    Ok(names)
}

/// Held until it is dropped, or this program ends.
pub(crate) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing would do it too, but on Windows not at once.
        let _ = self.0.unlock();
    }
}

/// `None`: somebody else still held it after `patience`.
pub(crate) fn lock(path: &Path, patience: Duration) -> io::Result<Option<Lock>> {
    let file = options().write(true).create(true).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the lock isn't a plain file"));
    }
    let mut waited = Duration::ZERO;
    let mut pause = Duration::from_millis(1);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(Lock(file))),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) if waited >= patience => return Ok(None),
            // Not `File::lock`, which waits for ever: any program that can read this file can hold its lock.
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(pause);
                waited += pause;
                pause = (pause * 2).min(Duration::from_millis(50));
            }
        }
    }
}

/// Before each change on the disk. Tests can have it fail there (`failing`).
#[cfg(not(test))]
fn step() -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
use failing::step;

#[cfg(test)]
pub(crate) mod failing {
    use std::{cell::Cell, io};

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Then {
        /// The program is gone: every change after it fails too.
        Dead,
        /// A disk that was full for a moment.
        Fine,
    }

    thread_local! {
        static FAIL: Cell<Option<(usize, Then)>> = const { Cell::new(None) };
    }

    /// Runs `work`, which can make `steps` changes on the disk before one fails. Says too whether it came to that.
    pub(crate) fn after<T>(steps: usize, then: Then, work: impl FnOnce() -> T) -> (T, bool) {
        FAIL.set(Some((steps, then)));
        let done = work();
        let failed = !matches!(FAIL.take(), Some((left, _)) if left > 0);
        (done, failed)
    }

    pub(super) fn step() -> io::Result<()> {
        match FAIL.get() {
            None => Ok(()),
            Some((0, then)) => {
                if then == Then::Fine {
                    FAIL.set(None);
                }
                Err(io::Error::other("the disk is gone"))
            }
            Some((left, then)) => {
                FAIL.set(Some((left - 1, then)));
                Ok(())
            }
        }
    }
}
