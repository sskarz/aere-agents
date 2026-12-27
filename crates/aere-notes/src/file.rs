//! Files that a kill, a link or another program can't turn into something else.

use std::{
    ffi::OsStr,
    fs::{self, DirBuilder, File, FileType, OpenOptions, TryLockError},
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

/// Makes `path` in a folder that is there, for the person's account only. Also takes one that others could write to back from them.
pub(crate) fn make_folder(path: &Path) -> io::Result<()> {
    if folder_is_there(path)? {
        return keep_private(path);
    }
    step("make", path)?;
    private_folder().create(path)
}

pub(crate) fn keep_private(folder: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(folder)?.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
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
    let file = match again(|| options().read(true).open(path)) {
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

/// Like [`read`], for a file of Aere's own. A folder or a link in its place is cleared away: it would be in the way for ever.
pub(crate) fn read_own(path: &Path, limit: usize) -> io::Result<Option<Found>> {
    match fs::symlink_metadata(path) {
        Ok(found) if !found.is_file() => {
            clear(path)?;
            Ok(None)
        }
        _ => read(path, limit),
    }
}

/// Writes `path` whole or not at all: first beside it as `new.tmp` in `workshop`, a folder on the same disk where nobody else
/// writes meanwhile. Its name is safe from a power cut after [`remember`].
pub(crate) fn write(workshop: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = workshop.join("new.tmp");
    clear(&new)?;
    let mut file = options().write(true).create_new(true).open(&new)?;
    let half = bytes.len() / 2;
    file.write_all(&bytes[..half])?;
    step("write", path)?;
    file.write_all(&bytes[half..])?;
    sync(&file)?;
    drop(file);
    rename(&new, path)
}

/// Writes a file that isn't there yet, in a folder that nobody uses until it is whole.
pub(crate) fn write_aside(path: &Path, bytes: &[u8]) -> io::Result<()> {
    step("write", path)?;
    let mut file = options().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    sync(&file)
}

/// Fine when there is nothing.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    step("remove", path)?;
    match again(|| fs::remove_file(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes whatever is there.
pub(crate) fn clear(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => remove_folder(path),
        // On Windows a link to a folder goes like a folder.
        Ok(_) => remove(path).or_else(|error| {
            if cfg!(windows) {
                fs::remove_dir(path)
            } else {
                Err(error)
            }
        }),
        Err(_) => Ok(()),
    }
}

/// Fine when there is nothing. A link inside goes, not what it leads to.
pub(crate) fn remove_folder(path: &Path) -> io::Result<()> {
    if !folder_is_there(path)? {
        return Ok(());
    }
    step("remove", path)?;
    bring_up(path)?;
    fs::remove_dir_all(path)
}

/// Afterwards no folder in `path` is more than a few deep. The standard library goes into each with a file open and some of the
/// stack used, so one that somebody made thousands deep would end the program.
pub(crate) fn bring_up(path: &Path) -> io::Result<()> {
    // Few enough for the longest names: a Mac takes a path of 1,024 bytes.
    const DEEP: usize = 2;
    let mut brought_up = 0..;
    let mut folders = vec![(path.to_owned(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        // All of them before any is moved.
        let entries: Vec<_> = fs::read_dir(&folder)?.collect::<io::Result<_>>()?;
        for entry in entries {
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if depth < DEEP {
                folders.push((entry.path(), depth + 1));
                continue;
            }
            let free = brought_up
                .by_ref()
                .map(|number: u64| path.join(format!("deep-{number}")))
                .find(|place| fs::symlink_metadata(place).is_err());
            if let Some(place) = free {
                fs::rename(entry.path(), &place)?;
                folders.push((place, 1));
            }
        }
    }
    Ok(())
}

pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    step("rename", to)?;
    again(|| fs::rename(from, to))
}

/// On Windows a virus scanner or an indexer may hold a file for a moment.
fn again<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut tries = 0;
    loop {
        match work() {
            Err(error)
                if cfg!(windows)
                    && tries < 50
                    && matches!(
                        error.raw_os_error(),
                        Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
                    ) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
}

/// So that a power cut doesn't take new names in the folder back. Not every system can, and the files themselves are safe
/// without.
pub(crate) fn remember(folder: &Path) {
    #[cfg(unix)]
    if let Ok(folder) = File::open(folder) {
        let _ = sync(&folder);
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// The names right in a folder that are text, and what each is. A link is a link, wherever it leads.
pub(crate) fn list(folder: &Path) -> io::Result<Vec<(String, FileType)>> {
    if !folder_is_there(folder)? {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Some(name) = OsStr::to_str(&entry.file_name()) {
            names.push((name.to_owned(), entry.file_type()?));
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
    let mut waited = Duration::ZERO;
    let mut pause = Duration::from_millis(1);
    loop {
        if fs::symlink_metadata(path).is_ok_and(|found| !found.is_file()) {
            clear(path)?;
        }
        let file = options().write(true).create(true).open(path)?;
        match file.try_lock() {
            // Held, but somebody removed the file: the next one would hold another.
            Ok(()) if !is_still(path, &file)? => {}
            Ok(()) => return Ok(Some(Lock(file))),
            Err(TryLockError::Error(error)) => return Err(error),
            // Not `File::lock`, which waits for ever: any program that can read this file can hold its lock.
            Err(TryLockError::WouldBlock) => {
                if waited >= patience {
                    return Ok(None);
                }
                std::thread::sleep(pause);
                waited += pause;
                pause = (pause * 2).min(Duration::from_millis(50));
            }
        }
    }
}

/// Whether `file` is what is at `path` now.
pub(crate) fn is_still(path: &Path, file: &File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let held = file.metadata()?;
        Ok(fs::symlink_metadata(path)
            .is_ok_and(|now| (now.dev(), now.ino()) == (held.dev(), held.ino())))
    }
    // Windows doesn't give the name to another file while this one is open.
    #[cfg(not(unix))]
    {
        let _ = (path, file);
        Ok(true)
    }
}

/// Before each change on the disk. Tests can have it fail there, and see what was done (`failing`).
#[cfg(not(test))]
fn step(_: &'static str, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(test))]
fn sync(file: &File) -> io::Result<()> {
    file.sync_all()
}

#[cfg(test)]
use failing::{step, sync};

#[cfg(test)]
pub(crate) mod failing {
    use std::{
        cell::{Cell, RefCell},
        fs::File,
        io,
        path::Path,
    };

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Then {
        /// The program is gone: every change after it fails too.
        Dead,
        /// A disk that was full for a moment.
        Fine,
        /// One that stays full: nothing can be written, but moved and removed.
        Full,
    }

    thread_local! {
        static FAIL: Cell<Option<(usize, Then)>> = const { Cell::new(None) };
        static LOCKED: Cell<Option<&'static str>> = const { Cell::new(None) };
        static DONE: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    /// Runs `work`, which can make `steps` changes on the disk before one fails. Says too whether it came to that.
    pub(crate) fn after<T>(steps: usize, then: Then, work: impl FnOnce() -> T) -> (T, bool) {
        /// Also when `work` panics: the next test may run on this thread.
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL.set(None);
            }
        }
        let _reset = Reset;
        FAIL.set(Some((steps, then)));
        let done = work();
        let failed = !matches!(FAIL.get(), Some((left, _)) if left > 0);
        (done, failed)
    }

    /// What `work` does on the disk, in order.
    pub(crate) fn steps_of(work: impl FnOnce()) -> Vec<&'static str> {
        DONE.take();
        work();
        DONE.take()
    }

    /// While `work` runs, no file by this name can be replaced or removed.
    pub(crate) fn locked<T>(file: &'static str, work: impl FnOnce() -> T) -> T {
        LOCKED.set(Some(file));
        let done = work();
        LOCKED.set(None);
        done
    }

    pub(super) fn step(what: &'static str, path: &Path) -> io::Result<()> {
        if LOCKED.get().is_some_and(|file| path.ends_with(file)) && what != "write" {
            return Err(io::Error::other("the file is locked"));
        }
        match FAIL.get() {
            None => {}
            Some((0, Then::Full)) if what == "rename" || what == "remove" => {}
            Some((0, then)) => {
                if then == Then::Fine {
                    FAIL.set(None);
                }
                return Err(io::Error::other("the disk is gone"));
            }
            Some((left, then)) => FAIL.set(Some((left - 1, then))),
        }
        DONE.with_borrow_mut(|done| done.push(what));
        Ok(())
    }

    /// Only noted: thousands of them take minutes on a Mac. `tests/for_real.rs` does it for real.
    pub(super) fn sync(_: &File) -> io::Result<()> {
        DONE.with_borrow_mut(|done| done.push("sync"));
        Ok(())
    }
}
