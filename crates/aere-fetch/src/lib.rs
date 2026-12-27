//! Fetching a program into a folder of Aere's own.
//!
//! What `aere-chrome` (a browser) and `aere-programs` (the agents' own
//! programs) have in common: a download that goes on where it broke off
//! ([`Fetch`]), and files out of an archive that can't leave their folder
//! ([`is_plain`], [`new_file`], [`copy`]). Whoever uses it says when, brings
//! the way to the network ([`Source`]) and checks what came.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often a download that got further is taken up again.
const TRIES: u32 = 8;
const BROKE_OFF: &str = "the connection broke off";

/// The way to the network.
pub trait Source: Send + Sync {
    /// What `address` answers, if it is short.
    fn text(&self, address: &str) -> Result<String, String>;
    /// The file at `address`, from its byte number `from` on if the server
    /// can do that, else from its start.
    fn file(&self, address: &str, from: u64) -> Result<Body, String>;
}

/// A file on its way.
pub struct Body {
    /// Which byte of the file `bytes` begins with.
    pub from: u64,
    /// How long the whole file is.
    pub size: u64,
    pub bytes: Box<dyn Read + Send>,
}

/// Why it isn't here. In words for the person.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("it was stopped")]
    Stopped,
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    Damaged(String),
    #[error("{0}")]
    Disk(#[from] io::Error),
}

/// One file to be fetched.
pub struct Fetch<'a> {
    pub source: &'a dyn Source,
    pub address: &'a str,
    /// More than this it never is.
    pub largest: u64,
    /// Set from another thread to stop.
    pub stop: &'a AtomicBool,
    /// Hears how many bytes are here, and of how many.
    pub heard: &'a dyn Fn(u64, u64),
}

impl Fetch<'_> {
    /// Fetch what is missing of `part`. It is taken up again as long as it
    /// gets further.
    pub fn to(&self, part: &Path) -> Result<(), Error> {
        let mut tries = 0;
        loop {
            let before = length(part);
            match self.go_on(part) {
                // It got further, so it may get to the end.
                Err(Error::Unreachable(_)) if tries < TRIES && length(part) > before => tries += 1,
                done => return done,
            }
        }
    }

    fn go_on(&self, part: &Path) -> Result<(), Error> {
        let stopped = || self.stop.load(Ordering::Relaxed);
        if stopped() {
            return Err(Error::Stopped);
        }
        let have = length(part);
        let mut body = self
            .source
            .file(self.address, have)
            .map_err(Error::Unreachable)?;
        if body.size == 0 || body.size > self.largest {
            return Err(Error::Damaged(format!("{} bytes long", body.size)));
        }
        if (body.from != have || have > body.size) && body.from != 0 {
            return Err(Error::Damaged("it began in the wrong place".into()));
        }
        let mut file = if body.from == 0 {
            // Emptied by opening it: Windows lets nobody shorten a file that is
            // open for adding to only.
            File::create(part)?
        } else {
            OpenOptions::new().append(true).open(part)?
        };
        let mut done = body.from;
        let mut some = vec![0; 256 * 1024];
        loop {
            (self.heard)(done, body.size);
            if stopped() {
                return Err(Error::Stopped);
            }
            let read = match body.bytes.read(&mut some) {
                Ok(read) => read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                // All of it came before.
                Err(_) if done == body.size => break,
                Err(_) => return Err(Error::Unreachable(BROKE_OFF.into())),
            };
            if read == 0 {
                break;
            }
            done += read as u64;
            if done > body.size {
                return Err(Error::Damaged("it was too long".into()));
            }
            file.write_all(&some[..read])?;
        }
        if done < body.size {
            return Err(Error::Unreachable(BROKE_OFF.into()));
        }
        Ok(())
    }
}

fn length(file: &Path) -> u64 {
    fs::metadata(file).map_or(0, |m| m.len())
}

/// Delete a folder with a program in it.
pub fn delete_folder(folder: &Path) -> io::Result<()> {
    // Windows deletes no program that runs, and the last helpers of one that
    // was tried end a moment after it.
    let mut tries_left = if cfg!(windows) { 30 } else { 0 };
    loop {
        match gone(fs::remove_dir_all(folder)) {
            Err(_) if tries_left > 0 => tries_left -= 1,
            done => return done,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// That it wasn't there is as good.
pub fn gone(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// A name that is one step down on every system: Windows also reads `\` and
/// `:`, drops dots and spaces at the end, and has names that are devices.
pub fn is_plain(part: &str) -> bool {
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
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
pub fn new_file(path: &Path, mode: Option<u32>) -> io::Result<File> {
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
pub fn copy(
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

fn damaged(_: io::Error) -> Error {
    Error::Damaged("it can't be unpacked".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not only between two files: a program's largest takes a while.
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

    /// A server with `says.0` as where its answer begins, `says.1` as how
    /// long the file is, and this to read.
    struct Server<R>((u64, u64), std::sync::Mutex<Option<R>>);

    impl<R: Read + Send + 'static> Source for Server<R> {
        fn text(&self, _: &str) -> Result<String, String> {
            unreachable!()
        }

        fn file(&self, _: &str, _: u64) -> Result<Body, String> {
            let bytes = Box::new(self.1.lock().unwrap().take().unwrap());
            let (from, size) = self.0;
            Ok(Body { from, size, bytes })
        }
    }

    fn fetch<R: Read + Send + 'static>(
        says: (u64, u64),
        bytes: R,
        stop: &AtomicBool,
        part: &Path,
    ) -> Result<(), Error> {
        let source = &Server(says, std::sync::Mutex::new(Some(bytes)));
        let (address, largest, heard) = ("", 10, &|_, _| {});
        Fetch {
            source,
            address,
            largest,
            stop,
            heard,
        }
        .to(part)
    }

    /// What is here stays as it was, and nothing more is read.
    #[test]
    fn an_answer_that_does_not_fit_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("part");
        // (3 bytes of it are here.)
        for (says, bytes) in [
            ((2, 5), &b"cde"[..]),
            ((4, 5), b"e"),
            ((3, 0), b""),
            ((3, 11), b"defghijk"),
            ((3, 2), b""),
        ] {
            fs::write(&part, "abc").unwrap();
            let done = fetch(says, bytes, &AtomicBool::new(false), &part);
            assert!(matches!(done, Err(Error::Damaged(_))), "{says:?}: {done:?}");
            assert_eq!(fs::read(&part).unwrap(), b"abc", "{says:?}");
        }
        let done = fetch((3, 5), &b"de"[..], &AtomicBool::new(false), &part);
        done.unwrap();
        assert_eq!(fs::read(&part).unwrap(), b"abcde");
    }

    /// Or a download that nobody wants any more goes on to its end.
    #[test]
    fn a_download_stops_in_the_middle() {
        /// The person stops it while its first byte arrives.
        struct Slow(std::sync::Arc<AtomicBool>);
        impl Read for Slow {
            fn read(&mut self, some: &mut [u8]) -> io::Result<usize> {
                assert!(!self.0.swap(true, Ordering::Relaxed), "read on");
                some[0] = 0;
                Ok(1)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let bytes = Slow(stop.clone());
        let done = fetch((0, 10), bytes, &stop, &dir.path().join("part"));
        assert!(matches!(done, Err(Error::Stopped)), "{done:?}");
    }

    #[test]
    fn a_name_is_one_step_down_on_every_system() {
        for name in ["claude", "a b.txt", ".hidden", "console", "com10"] {
            assert!(is_plain(name), "{name}");
        }
        for name in [
            "", ".", "..", "a/b\\c", "c:", "a.", "a ", "NUL", "com1.txt", "a\0b", "a\nb",
        ] {
            assert!(!is_plain(name), "{name:?}");
        }
    }
}
