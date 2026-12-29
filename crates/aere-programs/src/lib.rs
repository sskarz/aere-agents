//! An agent's own program, for a computer that doesn't have it.
//!
//! Claude Code, Codex, OpenCode and Copilot are each on npm as one finished
//! program for every kind of computer, and Google has Antigravity as one.
//! [`Copies`] fetches that one into a folder of Aere's. It needs no Node and
//! no npm, no administrator, and it changes nothing outside its folder. No
//! script out of a package is run.
//!
//! - **Nothing starts by itself here.** Whoever uses this crate says when,
//!   and hands in the way to the network ([`Source`]).
//! - **What vouches for the file** is an encrypted connection to npm's own
//!   registry, and the hash that npm says the file has; for Antigravity, a
//!   hash that stands in this crate. The addresses are made here, of a
//!   version that is three numbers and nothing else ([`Version`]); nothing a
//!   server answers becomes an address or a path.
//! - **Half of one never counts.** A copy is in use only once a mark stands
//!   beside it, which is written last: after it arrived whole, was unpacked,
//!   and started once.

mod known;
mod unpack;

pub use aere_fetch::{Body, Source};
pub use known::{Computer, Program};

use aere_fetch::{Fetch, delete_folder, gone};
use base64::Engine as _;
use known::Kind;
use sha2::{Sha256, Sha512};
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Several times the largest there is (190 MB).
const LARGEST: u64 = 1 << 30;

const READY: &str = "ready";
const PART: &str = "part";

/// A version of an agent: three numbers, as in `2.1.358`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version([u32; 3]);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let mut version = [0; 3];
        for number in &mut version {
            let part = parts.next()?;
            let is_one = part.bytes().all(|b| b.is_ascii_digit())
                && !part.is_empty()
                && (part == "0" || !part.starts_with('0'));
            *number = is_one.then(|| part.parse().ok())??;
        }
        parts.next().is_none().then_some(Self(version))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a}.{b}.{c}")
    }
}

/// How far a copy is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Fetching {
        done: u64,
        size: u64,
    },
    Unpacking,
    /// It is started once, to see that it runs here.
    Starting,
}

/// Why there is no copy. In words for the person.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("It was stopped.")]
    Stopped,
    #[error("It couldn't be downloaded: {0}.")]
    Unreachable(String),
    #[error("It arrived damaged: {0}.")]
    Damaged(String),
    #[error("It doesn't run on this computer. {0}")]
    DoesNotStart(String),
    #[error("There isn't enough room on the disk (about 1 GB while it is set up).")]
    NoRoom,
    #[error("It couldn't be saved: {0}.")]
    Disk(io::Error),
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::NoRoom,
            _ => Self::Disk(err),
        }
    }
}

impl From<aere_fetch::Error> for Error {
    fn from(err: aere_fetch::Error) -> Self {
        match err {
            aere_fetch::Error::Stopped => Self::Stopped,
            aere_fetch::Error::Unreachable(why) => Self::Unreachable(why),
            aere_fetch::Error::Damaged(why) => Self::Damaged(why),
            aere_fetch::Error::Disk(err) => err.into(),
        }
    }
}

/// What setting one up needs from outside.
pub struct Job<'a> {
    pub source: &'a dyn Source,
    /// Set from another thread to stop.
    pub stop: &'a AtomicBool,
    /// Hears how far it is.
    pub heard: &'a dyn Fn(Step),
    /// Starts the program once and says why it doesn't run.
    pub start: &'a dyn Fn(&Path) -> Result<(), String>,
}

/// A copy that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub version: Version,
    pub program: PathBuf,
}

/// The folder with one agent's program: one folder for each version, usually
/// one.
pub struct Copies {
    dir: PathBuf,
    program: Program,
    /// Held while the folder is changed.
    changing: Mutex<()>,
}

impl Copies {
    pub fn new(dir: impl Into<PathBuf>, program: Program) -> Self {
        Self {
            dir: dir.into(),
            program,
            changing: Mutex::default(),
        }
    }

    fn changing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn folder(&self, version: Version) -> PathBuf {
        self.dir.join(version.to_string())
    }

    /// The versions with a folder here, ready or not, the newest first.
    fn versions(&self) -> Vec<Version> {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut versions: Vec<_> = entries
            .filter_map(|entry| Version::parse(entry.file_name().to_str()?))
            .collect();
        versions.sort_unstable_by(|a, b| b.cmp(a));
        versions
    }

    fn ready(&self, version: Version) -> Option<Copy> {
        let folder = self.folder(version);
        let program = folder.join(self.program.inside());
        (folder.join(READY).is_file() && program.is_file()).then_some(Copy { version, program })
    }

    /// The copy to use: the newest that is ready.
    pub fn current(&self) -> Option<Copy> {
        self.versions().into_iter().find_map(|v| self.ready(v))
    }

    /// Fetch the newest version, unpack it, start it once, and only then
    /// count it as here. One that is here already is only started, and
    /// fetched again if it doesn't run. A download that breaks off goes on
    /// where it was the next time.
    pub fn set_up(&self, job: &Job) -> Result<Copy, Error> {
        let _alone = self.changing();
        let version = self.program.newest(job.source)?;
        if let Some(copy) = self.ready(version) {
            (job.heard)(Step::Starting);
            let started = (job.start)(&copy.program);
            stopped(job)?;
            if started.is_ok() {
                self.leave_newer(version)?;
                return Ok(copy);
            }
        }
        let sum = self.program.sum(version, job.source)?;
        stopped(job)?;
        fs::create_dir_all(&self.dir)?;
        let part = self.dir.join(format!("{version}.{PART}"));
        self.clear_parts(Some(&part));
        self.delete(version)?;
        let done = Fetch {
            source: job.source,
            address: &self.program.address(version),
            largest: LARGEST,
            stop: job.stop,
            heard: &|done, size| (job.heard)(Step::Fetching { done, size }),
        }
        .to(&part)
        .map_err(Error::from)
        .and_then(|()| {
            (job.heard)(Step::Unpacking);
            check(&part, &sum, self.program.whose(), job)?;
            let done = self.put_in_place(version, &part, job);
            if done.is_err() {
                let _ = self.delete(version);
            }
            done
        });
        // Kept only if the rest of it can still come.
        if !matches!(done, Err(Error::Unreachable(_))) {
            let _ = fs::remove_file(&part);
        }
        let copy = done?;
        self.leave_newer(version)?;
        Ok(copy)
    }

    /// npm took back what came after `version`: it no longer counts. An
    /// agent may still run from it, so the rest goes with [`Self::tidy`].
    fn leave_newer(&self, version: Version) -> io::Result<()> {
        let mut newer = self.versions().into_iter().filter(|v| *v > version);
        newer.try_for_each(|v| gone(fs::remove_file(self.folder(v).join(READY))))
    }

    fn put_in_place(&self, version: Version, part: &Path, job: &Job) -> Result<Copy, Error> {
        let folder = self.folder(version);
        fs::create_dir(&folder)?;
        let program = folder.join(self.program.inside());
        let file = File::open(part)?;
        match self.program.kind() {
            Kind::Package => unpack::unpack(file, &folder, &unpack::LIMITS, job.stop)?,
            Kind::One { name } => {
                unpack::one(file, name, &program, unpack::LIMITS.bytes, job.stop)?
            }
            Kind::Bare => unpack::bare(file, &program, unpack::LIMITS.bytes, job.stop)?,
        }
        if !program.is_file() {
            return Err(Error::Damaged("the program isn't in it".into()));
        }
        stopped(job)?;
        (job.heard)(Step::Starting);
        let started = (job.start)(&program);
        // Stopped meanwhile: the person doesn't want it any more.
        stopped(job)?;
        started.map_err(Error::DoesNotStart)?;
        // On the disk only after all the rest is (`unpack`).
        File::create(folder.join(READY))?.sync_all()?;
        Ok(Copy { version, program })
    }

    /// Delete a version's folder, what makes it count first.
    fn delete(&self, version: Version) -> io::Result<()> {
        let folder = self.folder(version);
        gone(fs::remove_file(folder.join(READY)))?;
        delete_folder(&folder)
    }

    /// Delete what earlier downloads left, but `keep`.
    fn clear_parts(&self, keep: Option<&Path>) {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        for path in entries.map(|entry| entry.path()) {
            if path.extension().is_some_and(|e| e == PART) && Some(&*path) != keep {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Delete what an engine that ended left half done, and every version
    /// but the current one. Only while nothing runs from here: an agent that
    /// is at work starts its own program again now and then.
    pub fn tidy(&self) {
        let _alone = self.changing();
        self.clear_parts(None);
        for version in self.versions() {
            if self.ready(version).is_none() {
                let _ = self.delete(version);
            }
        }
        for old in self.versions().into_iter().skip(1) {
            let _ = self.delete(old);
        }
    }

    /// Delete all of it.
    pub fn remove(&self) -> io::Result<()> {
        let _alone = self.changing();
        // First what makes them count, should the rest not go.
        for version in self.versions() {
            gone(fs::remove_file(self.folder(version).join(READY)))?;
        }
        delete_folder(&self.dir)
    }
}

fn stopped(job: &Job) -> Result<(), Error> {
    match job.stop.load(Ordering::Relaxed) {
        true => Err(Error::Stopped),
        false => Ok(()),
    }
}

/// The hash a file has to have.
pub(crate) enum Sum {
    /// Its SHA-512, as npm says it.
    Said([u8; 64]),
    /// Its SHA-256 in hexadecimal, as it stands in this crate.
    Known(&'static str),
}

/// Whether `file` is the one that was meant.
fn check(file: &Path, sum: &Sum, whose: &str, job: &Job) -> Result<(), Error> {
    let is_it = match sum {
        Sum::Said(sum) => hash::<Sha512>(file, job)?[..] == sum[..],
        Sum::Known(sum) => {
            let is = hash::<Sha256>(file, job)?;
            is.iter().map(|b| format!("{b:02x}")).collect::<String>() == **sum
        }
    };
    match is_it {
        true => Ok(()),
        false => Err(Error::Damaged(format!("it isn't the file {whose} has"))),
    }
}

fn hash<H: sha2::Digest>(file: &Path, job: &Job) -> Result<Vec<u8>, Error> {
    let mut file = File::open(file)?;
    let mut is = H::new();
    let mut some = vec![0; 256 * 1024];
    loop {
        stopped(job)?;
        match file.read(&mut some)? {
            0 => return Ok(is.finalize().to_vec()),
            read => is.update(&some[..read]),
        }
    }
}

/// The bytes of npm's `sha512-…`.
fn sum_of(integrity: &str) -> Option<[u8; 64]> {
    let sum = integrity.strip_prefix("sha512-")?;
    let engine = base64::engine::general_purpose::STANDARD;
    engine.decode(sum).ok()?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nowhere;

    impl Source for Nowhere {
        fn text(&self, _: &str) -> Result<String, String> {
            Err("nobody is asked".into())
        }

        fn file(&self, _: &str, _: u64) -> Result<Body, String> {
            Err("nobody is asked".into())
        }
    }

    #[test]
    fn a_file_is_the_one_whose_hash_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agy");
        let job = Job {
            source: &Nowhere,
            stop: &AtomicBool::new(false),
            heard: &|_| {},
            start: &|_| Ok(()),
        };
        let sum = Sum::Known("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        for (says, is_it) in [("abc", true), ("abd", false)] {
            fs::write(&file, says).unwrap();
            assert_eq!(check(&file, &sum, "Google", &job).is_ok(), is_it);
        }
    }
}
