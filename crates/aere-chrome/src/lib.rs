//! A Chrome of Aere's own, for a computer that has none.
//!
//! Google publishes each Chrome release a second time as "Chrome for
//! Testing": the same browser as a zip file, which needs no installer and no
//! administrator, and which never updates itself. [`Copies`] fetches it into
//! a folder of Aere's, and does what an installer and an updater would.
//!
//! - **Nothing starts by itself here.** Whoever uses this crate says when,
//!   and hands in the way to the network ([`Source`]) and the clock.
//! - **What vouches for the file** is an encrypted connection to Google's own
//!   two hosts. Google publishes no checksum for it, and signs neither the
//!   Mac's nor the Windows one. The addresses are made here, of a version
//!   that is four numbers and nothing else ([`Version`]); nothing a server
//!   answers becomes an address or a path.
//! - **Half of one never counts.** A copy is in use only once a mark stands
//!   beside it, which is written last: after it arrived whole, was unpacked,
//!   and started once.

mod here;
mod unpack;

pub use here::{Refusal, refused, why};

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

/// Where Google says which version is the newest stable one.
pub const NEWEST: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/LATEST_RELEASE_STABLE";
/// Where the versions themselves are.
const FILES: &str = "https://storage.googleapis.com/chrome-for-testing-public";
/// The person is told where it came from.
pub const FROM: &str = "Google";

/// Well above what it is (about 0.2 GB), well below what fills a disk.
const LARGEST: u64 = 1 << 30;
/// Google names no older one any more. An answer that does is wrong, and an
/// old Chrome has holes everybody knows. To be raised now and then.
const OLDEST: Version = Version([158, 0, 0, 0]);
/// How often a download that got further is taken up again.
const TRIES: u32 = 8;
const BROKE_OFF: &str = "the connection broke off";
/// Whether there is something newer is looked up once a day.
const LOOK_EVERY: u64 = 24 * 60 * 60;

const READY: &str = "ready";
const LOOKED: &str = "looked";
/// Names newer versions that didn't start here, each as often as it was tried.
const UNFIT: &str = "unfit";
/// What the browser may write to while it is tried.
const TRIAL: &str = "trial";
const PART: &str = "part";

/// A version of Chrome: four numbers, as in `159.0.8154.112`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version([u32; 4]);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let mut version = [0; 4];
        for number in &mut version {
            let part = parts.next()?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *number = part.parse().ok()?;
        }
        parts.next().is_none().then_some(Self(version))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

/// A kind of computer Google has a Chrome for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    name: &'static str,
    /// The browser, in the folder the zip file unpacks to.
    program: &'static str,
}

const MAC: &str = "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";

impl Platform {
    /// By the names Rust has for systems and processors.
    pub fn of(system: &str, processor: &str) -> Option<Self> {
        let (name, program) = match (system, processor) {
            ("linux", "x86_64") => ("linux64", "chrome"),
            ("linux", "aarch64") => ("linux-arm64", "chrome"),
            ("macos", "x86_64") => ("mac-x64", MAC),
            ("macos", "aarch64") => ("mac-arm64", MAC),
            // There is none for ARM: Windows translates this one there.
            ("windows", "x86_64" | "aarch64") => ("win64", "chrome.exe"),
            _ => return None,
        };
        Some(Self { name, program })
    }

    pub fn here() -> Option<Self> {
        Self::of(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Where Google has `version` for it.
    pub fn address(&self, version: Version) -> String {
        let name = self.name;
        format!("{FILES}/{version}/{name}/chrome-{name}.zip")
    }

    /// The one folder everything in the zip file is in.
    fn folder(&self) -> String {
        format!("chrome-{}", self.name)
    }
}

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

/// The newest stable version.
pub fn newest(source: &dyn Source) -> Result<Version, Error> {
    let said = source.text(NEWEST).map_err(Error::Unreachable)?;
    Version::parse(said.trim())
        .filter(|version| *version >= OLDEST)
        .ok_or_else(|| Error::Unreachable("Google named no version".into()))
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
    #[error("Chrome couldn't be downloaded: {0}.")]
    Unreachable(String),
    #[error("Chrome arrived damaged: {0}.")]
    Damaged(String),
    #[error("{0}")]
    DoesNotStart(String),
    #[error("There isn't enough room on the disk for Chrome (about 1 GB while it is set up).")]
    NoRoom,
    #[error("Chrome couldn't be saved: {0}.")]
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

/// What setting one up needs from outside.
pub struct Job<'a> {
    pub source: &'a dyn Source,
    /// Set from another thread to stop.
    pub stop: &'a AtomicBool,
    /// Hears how far it is.
    pub heard: &'a dyn Fn(Step),
    /// Starts the program once and says why it doesn't run. The folder is
    /// for what it writes; it isn't there yet, and is deleted afterwards.
    pub start: &'a dyn Fn(&Path, &Path) -> Result<(), String>,
}

/// A copy that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub version: Version,
    pub program: PathBuf,
}

/// The folder with Aere's Chrome: one folder for each version, usually one.
pub struct Copies {
    dir: PathBuf,
    platform: Platform,
    /// Held while the folder is changed.
    changing: Mutex<()>,
}

impl Copies {
    pub fn new(dir: impl Into<PathBuf>, platform: Platform) -> Self {
        Self {
            dir: dir.into(),
            platform,
            changing: Mutex::default(),
        }
    }

    fn changing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn folder(&self, version: Version) -> PathBuf {
        self.dir.join(version.to_string())
    }

    fn program(&self, version: Version) -> PathBuf {
        let folder = self.folder(version).join(self.platform.folder());
        folder.join(self.platform.program)
    }

    /// The versions with a folder here, ready or not.
    fn versions(&self) -> Vec<Version> {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| Version::parse(entry.file_name().to_str()?))
            .collect()
    }

    fn ready(&self, version: Version) -> Option<Copy> {
        let program = self.program(version);
        (self.folder(version).join(READY).is_file() && program.is_file())
            .then_some(Copy { version, program })
    }

    /// The copy to use: the newest that is ready.
    pub fn current(&self) -> Option<Copy> {
        let mut versions = self.versions();
        versions.sort_unstable();
        versions.into_iter().rev().find_map(|v| self.ready(v))
    }

    /// Whether `program` is in this folder.
    pub fn holds(&self, program: &Path) -> bool {
        program.starts_with(&self.dir)
    }

    /// Fetch `version`, unpack it, start it once, and only then count it as
    /// here. One that is here already is only started, and fetched again if
    /// it doesn't run. A download that breaks off goes on where it was the
    /// next time.
    pub fn set_up(&self, version: Version, job: &Job) -> Result<Copy, Error> {
        let _alone = self.changing();
        self.place(version, job)
    }

    /// [`Self::set_up`] for a version that is newer than the one here, and
    /// that didn't fail to start here twice. Where there is none (it may
    /// just have been taken away) nothing is fetched.
    pub fn update(&self, version: Version, job: &Job) -> Result<Option<Copy>, Error> {
        let _alone = self.changing();
        let here = self.current().ok_or(Error::Stopped)?;
        // Once may have been the computer's bad day.
        let mut unfit = fs::read_to_string(self.dir.join(UNFIT)).unwrap_or_default();
        let name = version.to_string();
        if here.version >= version || unfit.lines().filter(|v| *v == name).count() > 1 {
            return Ok(None);
        }
        let done = self.place(version, job);
        if matches!(done, Err(Error::DoesNotStart(_))) {
            unfit.push_str(&format!("{name}\n"));
            let _ = fs::write(self.dir.join(UNFIT), unfit);
        }
        done.map(Some)
    }

    fn place(&self, version: Version, job: &Job) -> Result<Copy, Error> {
        if let Some(copy) = self.ready(version) {
            (job.heard)(Step::Starting);
            if self.starts(&copy.program, job).is_ok() {
                return Ok(copy);
            }
            if job.stop.load(Ordering::Relaxed) {
                return Err(Error::Stopped);
            }
        }
        fs::create_dir_all(&self.dir)?;
        self.clear_unfinished(version)?;
        let part = self.dir.join(format!("{version}.{PART}"));
        let done = self.fetch(version, &part, job).and_then(|()| {
            let folder = self.folder(version);
            let done = self.put_in_place(version, &part, job);
            if done.is_err() {
                let _ = delete(&folder);
            }
            done
        });
        // Kept only if the rest of it can still come.
        if !matches!(done, Err(Error::Unreachable(_))) {
            let _ = fs::remove_file(&part);
        }
        done
    }

    fn starts(&self, program: &Path, job: &Job) -> Result<(), String> {
        let writes_to = self.dir.join(TRIAL);
        let _ = fs::remove_dir_all(&writes_to);
        let done = (job.start)(program, &writes_to);
        // Should its last helper still write there: the next time.
        let _ = fs::remove_dir_all(&writes_to);
        done
    }

    /// Delete what earlier tries left, and the folder `version` goes in.
    fn clear_unfinished(&self, version: Version) -> io::Result<()> {
        for other in self.versions() {
            if other == version {
                delete(&self.folder(other))?;
            } else if self.ready(other).is_none() {
                // In nobody's way.
                let _ = delete(&self.folder(other));
            }
        }
        let keep = self.dir.join(format!("{version}.{PART}"));
        for part in self.parts() {
            if part != keep {
                let _ = fs::remove_file(part);
            }
        }
        Ok(())
    }

    fn fetch(&self, version: Version, part: &Path, job: &Job) -> Result<(), Error> {
        let address = self.platform.address(version);
        let mut tries = 0;
        loop {
            let before = length(part);
            match fetch_on(&address, part, job) {
                // It got further, so it may get to the end.
                Err(Error::Unreachable(_)) if tries < TRIES && length(part) > before => tries += 1,
                done => return done,
            }
        }
    }

    fn put_in_place(&self, version: Version, part: &Path, job: &Job) -> Result<Copy, Error> {
        (job.heard)(Step::Unpacking);
        let folder = self.folder(version);
        fs::create_dir(&folder)?;
        unpack::unpack(
            File::open(part)?,
            &folder,
            &self.platform.folder(),
            &unpack::CHROME,
            job.stop,
        )?;
        let program = self.program(version);
        if !program.is_file() {
            return Err(Error::Damaged("there is no browser in it".into()));
        }
        if job.stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        (job.heard)(Step::Starting);
        let started = self.starts(&program, job);
        // Stopped meanwhile: the person doesn't want it any more.
        if job.stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        started.map_err(Error::DoesNotStart)?;
        // On the disk only after all the rest is (`unpack`).
        File::create(folder.join(READY))?.sync_all()?;
        // That took a moment.
        if job.stop.load(Ordering::Relaxed) {
            return Err(Error::Stopped);
        }
        Ok(Copy { version, program })
    }

    /// Delete what an engine that ended left half done.
    pub fn clear(&self) {
        let _alone = self.changing();
        for version in self.versions() {
            if self.ready(version).is_none() {
                let _ = delete(&self.folder(version));
            }
        }
        for part in self.parts() {
            let _ = fs::remove_file(part);
        }
        let _ = fs::remove_dir_all(self.dir.join(TRIAL));
    }

    /// Downloads that aren't whole.
    fn parts(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        entries
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == PART))
            .collect()
    }

    /// Delete every version but the current one and those `used` programs
    /// are of. Not while one is being set up.
    pub fn tidy(&self, used: &[PathBuf]) {
        let _alone = match self.changing.try_lock() {
            Ok(alone) => alone,
            Err(TryLockError::Poisoned(alone)) => alone.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let Some(current) = self.current() else {
            return;
        };
        for version in self.versions() {
            let folder = self.folder(version);
            if version != current.version && !used.iter().any(|p| p.starts_with(&folder)) {
                // On Windows one that just ended may still be held: next time.
                let _ = delete(&folder);
            }
        }
    }

    /// Delete all of it. Nothing may run from here any more.
    pub fn remove(&self) -> io::Result<()> {
        let _alone = self.changing();
        // First what makes them count, should the rest not go.
        for version in self.versions() {
            gone(fs::remove_file(self.folder(version).join(READY)))?;
        }
        gone(fs::remove_dir_all(&self.dir))
    }

    /// Whether it is time to look for a newer version. `now`: seconds since
    /// 1970.
    pub fn look_due(&self, now: u64) -> bool {
        let looked = fs::read_to_string(self.dir.join(LOOKED))
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok());
        // One from later than now is of a clock that was wrong.
        !looked.is_some_and(|looked| looked <= now && now - looked < LOOK_EVERY)
    }

    /// It was looked up now, and what there was is here.
    pub fn looked(&self, now: u64) {
        let _ = fs::write(self.dir.join(LOOKED), now.to_string());
    }
}

/// Fetch what is missing of `part`.
fn fetch_on(address: &str, part: &Path, job: &Job) -> Result<(), Error> {
    let stopped = || job.stop.load(Ordering::Relaxed);
    if stopped() {
        return Err(Error::Stopped);
    }
    let have = length(part);
    let mut body = job.source.file(address, have).map_err(Error::Unreachable)?;
    if body.size == 0 || body.size > LARGEST {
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
        (job.heard)(Step::Fetching {
            done,
            size: body.size,
        });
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

fn length(file: &Path) -> u64 {
    fs::metadata(file).map_or(0, |m| m.len())
}

/// Delete a version's folder, what makes it count first.
fn delete(folder: &Path) -> io::Result<()> {
    gone(fs::remove_file(folder.join(READY)))?;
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
fn gone(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}
