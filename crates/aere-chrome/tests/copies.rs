//! Setting up, updating and taking away, with a Google of the test's own:
//! every rule of `src/lib.rs`, and what must never count as a browser.

use aere_chrome::{
    Body, Copies, Copy, Error, Job, NEWEST, Platform, Source, Step, Version, newest,
};
use std::cell::{Cell, RefCell};
use std::io::{self, Cursor, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use zip::write::SimpleFileOptions;

const LINUX: &str = "chrome-linux64";
const OLD: &str = "159.0.8154.112";
const NEW: &str = "160.0.1.2";

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn linux() -> Platform {
    Platform::of("linux", "x86_64").unwrap()
}

/// A zip file with these entries: a name ending in `/` is a folder, one with
/// `->` a link.
fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let plain = SimpleFileOptions::default().unix_permissions(0o644);
    for (name, bytes) in entries {
        if let Some((from, to)) = name.split_once("->") {
            zip.add_symlink(from, to, plain).unwrap();
        } else if let Some(name) = name.strip_suffix('/') {
            zip.add_directory(name, plain).unwrap();
        } else {
            let runs = name.ends_with("/chrome");
            // Setuid as well: that is nothing a download may bring.
            let mode = if runs { 0o4755 } else { 0o644 };
            zip.start_file(*name, plain.unix_permissions(mode)).unwrap();
            zip.write_all(bytes).unwrap();
        }
    }
    zip.finish().unwrap().into_inner()
}

/// Bytes no zip file makes smaller.
fn noise(length: usize) -> Vec<u8> {
    let mut x = 1u32;
    let next = |_| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 24) as u8
    };
    (0..length).map(next).collect()
}

fn chrome() -> Vec<u8> {
    let noise = noise(600_000);
    zip(&[
        ("chrome-linux64/", b""),
        ("chrome-linux64/chrome", b"the browser"),
        ("chrome-linux64/locales/en-US.pak", b"words"),
        ("chrome-linux64/resources.pak", &noise),
    ])
}

/// What a server does with one request for the file.
#[derive(Clone, Copy)]
enum Answer {
    All,
    /// It ends after so many bytes, as if that were all, or with an error.
    Ends(usize),
    Breaks(usize),
    /// It doesn't know how to begin in the middle.
    FromTheStart,
    /// It says the file begins there.
    From(u64),
    /// It says the file is that long.
    Long(u64),
    Refuses,
}

struct Google {
    newest: String,
    file: Vec<u8>,
    answers: Mutex<Vec<Answer>>,
    /// What was asked for, and from which byte on.
    asked: Mutex<Vec<(String, u64)>>,
}

impl Google {
    fn with(file: Vec<u8>, answers: &[Answer]) -> Self {
        Self {
            newest: format!("{OLD}\n"),
            file,
            answers: Mutex::new(answers.iter().rev().copied().collect()),
            asked: Mutex::default(),
        }
    }

    fn from(&self) -> Vec<u64> {
        self.asked.lock().unwrap().iter().map(|a| a.1).collect()
    }
}

struct Breaks;

impl Read for Breaks {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::ConnectionReset.into())
    }
}

impl Source for Google {
    fn text(&self, address: &str) -> Result<String, String> {
        assert_eq!(address, NEWEST);
        Ok(self.newest.clone())
    }

    fn file(&self, address: &str, from: u64) -> Result<Body, String> {
        self.asked.lock().unwrap().push((address.to_owned(), from));
        // After what the test says, all goes well.
        let answer = self.answers.lock().unwrap().pop().unwrap_or(Answer::All);
        let size = self.file.len() as u64;
        let rest = |from: u64| self.file[(from as usize).min(self.file.len())..].to_vec();
        let whole = |bytes: Vec<u8>| Box::new(Cursor::new(bytes)) as Box<dyn Read + Send>;
        let (from, size, bytes) = match answer {
            Answer::All => (from, size, whole(rest(from))),
            Answer::Ends(after) => (from, size, whole(rest(from)[..after].to_vec())),
            Answer::Breaks(after) => {
                let some = Cursor::new(rest(from)[..after].to_vec());
                (from, size, Box::new(some.chain(Breaks)) as _)
            }
            Answer::FromTheStart => (0, size, whole(rest(0))),
            Answer::From(said) => (said, size, whole(rest(from))),
            Answer::Long(said) => (from, said, whole(rest(from))),
            Answer::Refuses => return Err("no such file".into()),
        };
        Ok(Body { from, size, bytes })
    }
}

/// Whether to stop at a step.
type At = fn(Step) -> bool;

/// A computer with its folder for Chrome.
struct Computer {
    dir: tempfile::TempDir,
    copies: Copies,
    stop: AtomicBool,
    steps: RefCell<Vec<Step>>,
    /// What starting the browser says, and how often it was started.
    runs: RefCell<Result<(), String>>,
    started: Cell<usize>,
    stop_at: Cell<Option<At>>,
}

impl Computer {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            copies: Copies::new(dir.path().join("chrome"), linux()),
            dir,
            stop: AtomicBool::new(false),
            steps: RefCell::default(),
            runs: RefCell::new(Ok(())),
            started: Cell::new(0),
            stop_at: Cell::new(None),
        }
    }

    fn set_up(&self, which: &str, google: &Google) -> Result<Copy, Error> {
        self.copies.set_up(
            version(which),
            &Job {
                source: google,
                stop: &self.stop,
                heard: &|step| {
                    // While it isn't done it doesn't count.
                    if self.steps.borrow().is_empty() {
                        assert!(!self.path(which).join("ready").exists() || self.is_there(which));
                    }
                    self.steps.borrow_mut().push(step);
                    if self.stop_at.get().is_some_and(|at| at(step)) {
                        self.stop.store(true, Ordering::Relaxed);
                    }
                },
                start: &|program| {
                    self.started.set(self.started.get() + 1);
                    assert_eq!(std::fs::read(program).unwrap(), b"the browser");
                    self.runs.borrow().clone()
                },
            },
        )
    }

    fn path(&self, below: &str) -> PathBuf {
        self.dir.path().join("chrome").join(below)
    }

    fn is_there(&self, which: &str) -> bool {
        let current = self.copies.current();
        current.is_some_and(|c| c.version == version(which))
    }

    /// What is in the folder.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.path(""))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

#[test]
fn a_version_is_four_numbers_and_nothing_else() {
    assert_eq!(version(OLD).to_string(), OLD);
    assert!(version("159.0.8154.99") < version(OLD));
    assert!(version(OLD) < version(NEW));
    for bad in [
        "",
        "159",
        "159.0.8154",
        "159.0.8154.112.1",
        "159.0.8154.",
        "159.0.8154.+1",
        "159.0.8154.-1",
        "159.0.8154.1a",
        "../../../etc",
        "1.2.3.4/../../x",
        "1.2.3.99999999999",
        "<html>",
    ] {
        assert_eq!(Version::parse(bad), None, "{bad}");
    }
}

#[test]
fn every_computer_gets_googles_file_for_it() {
    let address = |system, processor| {
        let platform = Platform::of(system, processor)?;
        Some(platform.address(version(OLD)))
    };
    let at = |name: &str| {
        Some(format!(
            "https://storage.googleapis.com/chrome-for-testing-public/{OLD}/{name}/chrome-{name}.zip"
        ))
    };
    assert_eq!(address("linux", "x86_64"), at("linux64"));
    assert_eq!(address("linux", "aarch64"), at("linux-arm64"));
    assert_eq!(address("macos", "x86_64"), at("mac-x64"));
    assert_eq!(address("macos", "aarch64"), at("mac-arm64"));
    assert_eq!(address("windows", "x86_64"), at("win64"));
    assert_eq!(address("windows", "aarch64"), at("win64"));
    assert_eq!(address("linux", "riscv64"), None);
    assert_eq!(address("freebsd", "x86_64"), None);
}

#[test]
fn what_is_newest_is_read_or_refused() {
    let mut google = Google::with(Vec::new(), &[]);
    assert_eq!(newest(&google).unwrap(), version(OLD));
    google.newest = "<html>Not found</html>".into();
    assert!(matches!(newest(&google), Err(Error::Unreachable(_))));
}

#[test]
fn one_is_fetched_unpacked_started_once_and_then_there() {
    let computer = Computer::new();
    assert_eq!(computer.copies.current(), None);
    let google = Google::with(chrome(), &[]);
    let copy = computer.set_up(OLD, &google).unwrap();
    assert_eq!(computer.copies.current(), Some(copy.clone()));
    assert_eq!(copy.program, computer.path(OLD).join(LINUX).join("chrome"));
    assert!(computer.copies.holds(&copy.program));
    assert!(!computer.copies.holds(Path::new("/usr/bin/google-chrome")));
    assert_eq!(computer.started.get(), 1);
    let words = computer.path(OLD).join(LINUX).join("locales/en-US.pak");
    assert_eq!(std::fs::read(words).unwrap(), b"words");
    // Nothing else is left.
    assert_eq!(computer.names(), [OLD]);
    let steps = computer.steps.borrow();
    let size = google.file.len() as u64;
    assert_eq!(steps[0], Step::Fetching { done: 0, size });
    assert!(steps.contains(&Step::Fetching { done: size, size }));
    assert_eq!(steps[steps.len() - 2..], [Step::Unpacking, Step::Starting]);
    let asked = google.asked.lock().unwrap();
    assert_eq!(*asked, [(linux().address(version(OLD)), 0)]);
}

#[cfg(unix)]
#[test]
fn only_programs_run_and_none_as_someone_else() {
    use std::os::unix::fs::PermissionsExt as _;
    let computer = Computer::new();
    computer.set_up(OLD, &Google::with(chrome(), &[])).unwrap();
    let mode = |name: &str| {
        let file = computer.path(OLD).join(LINUX).join(name);
        std::fs::metadata(file).unwrap().permissions().mode() & 0o7777
    };
    // What the system takes away by itself (umask) may be missing.
    assert_eq!(mode("chrome") & !0o755, 0);
    assert_eq!(mode("chrome") & 0o100, 0o100);
    assert_eq!(mode("resources.pak") & !0o644, 0);
}

#[test]
fn a_download_that_breaks_off_goes_on_where_it_was() {
    let computer = Computer::new();
    let google = Google::with(
        chrome(),
        &[Answer::Breaks(1000), Answer::Ends(2000), Answer::All],
    );
    computer.set_up(OLD, &google).unwrap();
    assert_eq!(google.from(), [0, 1000, 3000]);
}

#[test]
fn a_download_that_gets_no_further_stops_and_goes_on_the_next_time() {
    let computer = Computer::new();
    let google = Google::with(chrome(), &[Answer::Breaks(1000), Answer::Breaks(0)]);
    let failed = computer.set_up(OLD, &google);
    assert!(matches!(failed, Err(Error::Unreachable(_))), "{failed:?}");
    assert_eq!(computer.copies.current(), None);
    assert_eq!(computer.names(), [format!("{OLD}.part")]);
    // The next time, which can be after the engine was started again.
    let copies = Copies::new(computer.path(""), linux());
    assert_eq!(copies.current(), None);
    computer.set_up(OLD, &google).unwrap();
    assert_eq!(google.from(), [0, 1000, 1000]);
    // What is left of one version is no beginning of another.
    let computer = Computer::new();
    let google = Google::with(chrome(), &[Answer::Breaks(1000), Answer::Breaks(0)]);
    computer.set_up(OLD, &google).unwrap_err();
    computer.set_up(NEW, &google).unwrap();
    assert_eq!(google.from(), [0, 1000, 0]);
    assert_eq!(computer.names(), [NEW]);
}

#[test]
fn a_server_that_begins_elsewhere_is_heeded() {
    let computer = Computer::new();
    let google = Google::with(chrome(), &[Answer::Breaks(1000), Answer::FromTheStart]);
    computer.set_up(OLD, &google).unwrap();
    assert_eq!(google.from(), [0, 1000]);
    let computer = Computer::new();
    let google = Google::with(chrome(), &[Answer::Breaks(1000), Answer::From(1500)]);
    let failed = computer.set_up(OLD, &google);
    assert!(matches!(failed, Err(Error::Damaged(_))), "{failed:?}");
}

#[test]
fn what_arrives_wrong_is_never_a_browser() {
    let whole = chrome();
    // One byte of the big file's middle.
    let mut flipped = whole.clone();
    flipped[300_000] ^= 1;
    let cut = whole[..whole.len() - 10].to_vec();
    let too_much = vec![Answer::Long(whole.len() as u64 - 1)];
    let cases: Vec<(&str, Vec<u8>, Vec<Answer>)> = vec![
        ("another byte", flipped, vec![]),
        ("an end missing", cut, vec![]),
        ("not a zip file", b"<html>Sorry</html>".to_vec(), vec![]),
        ("nothing", Vec::new(), vec![]),
        ("longer than said", whole.clone(), too_much),
        ("far too long", whole.clone(), vec![Answer::Long(u64::MAX)]),
        (
            "no browser in it",
            zip(&[("chrome-linux64/a", b"")]),
            vec![],
        ),
    ];
    for (what, file, answers) in cases {
        let computer = Computer::new();
        let failed = computer.set_up(OLD, &Google::with(file, &answers));
        assert!(
            matches!(failed, Err(Error::Damaged(_))),
            "{what}: {failed:?}"
        );
        assert_eq!(computer.copies.current(), None, "{what}");
        assert_eq!(computer.started.get(), 0, "{what}");
        // Not taken for the beginning of a good one either.
        assert!(
            computer.names().is_empty(),
            "{what}: {:?}",
            computer.names()
        );
        computer
            .set_up(OLD, &Google::with(whole.clone(), &[]))
            .unwrap();
    }
    let computer = Computer::new();
    let failed = computer.set_up(OLD, &Google::with(whole, &[Answer::Refuses]));
    assert_eq!(
        failed.unwrap_err().to_string(),
        "Chrome couldn't be downloaded: no such file"
    );
}

/// Each of these is refused, and nothing is written beside the folder.
#[test]
fn nothing_in_the_file_leaves_its_folder() {
    let long = format!("chrome-linux64/l->{}", "a/".repeat(600));
    for name in [
        "../evil",
        "chrome-linux64/../../evil",
        "chrome-linux64/../evil",
        "chrome-linux64/./evil",
        "chrome-linux64//evil",
        "/evil",
        "/chrome-linux64/evil",
        "evil",
        "chrome-linux64",
        "chrome-linux64-evil/x",
        "chrome-linux64/..\\..\\evil",
        "C:\\evil",
        "chrome-linux64/C:evil",
        "chrome-linux64/a:stream",
        "chrome-linux64/.. ",
        "chrome-linux64/...",
        "chrome-linux64/a\0b",
        "chrome-linux64/a\nb",
        // Links: up, away, to nothing, in a circle.
        "chrome-linux64/l->..",
        "chrome-linux64/l->../../..",
        "chrome-linux64/l->a/../../..",
        "chrome-linux64/l->/etc",
        "chrome-linux64/l->",
        "chrome-linux64/l->nothing",
        "chrome-linux64/l->l",
        &long,
        // Over what is there already.
        "chrome-linux64/chrome/x",
    ] {
        let computer = Computer::new();
        let beside = computer.dir.path().join("mine");
        std::fs::write(&beside, "mine").unwrap();
        let file = zip(&[
            ("chrome-linux64/chrome", b"the browser"),
            ("chrome-linux64/resources.pak", b"more"),
            (name, b"evil"),
        ]);
        let failed = computer.set_up(OLD, &Google::with(file, &[]));
        assert!(
            matches!(failed, Err(Error::Damaged(_) | Error::Disk(_))),
            "{name}: {failed:?}"
        );
        assert_eq!(computer.copies.current(), None, "{name}");
        assert_eq!(computer.started.get(), 0, "{name}");
        let beside = std::fs::read_dir(computer.dir.path()).unwrap().count();
        assert_eq!(beside, 2, "{name}");
        assert!(
            computer.names().is_empty(),
            "{name}: {:?}",
            computer.names()
        );
    }
}

/// A file whose place a link was put in is not written through it.
#[cfg(unix)]
#[test]
fn nothing_is_written_through_a_link() {
    let computer = Computer::new();
    let file = zip(&[
        ("chrome-linux64/chrome", b"the browser"),
        ("chrome-linux64/a/x", b""),
        ("chrome-linux64/l->a", b""),
        ("chrome-linux64/l/evil", b"evil"),
    ]);
    computer.set_up(OLD, &Google::with(file, &[])).unwrap_err();
    assert_eq!(computer.copies.current(), None);
}

/// As in the Mac's Chrome: links next to each other, one by way of another.
#[cfg(unix)]
#[test]
fn the_macs_links_are_made() {
    let mac = Platform::of("macos", "aarch64").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let copies = Copies::new(dir.path(), mac);
    const APP: &str = "chrome-mac-arm64/Google Chrome for Testing.app/Contents";
    let program = format!("{APP}/MacOS/Google Chrome for Testing");
    let parts = format!("{APP}/Frameworks/F.framework");
    let file = zip(&[
        (
            &format!("{parts}/Resources->Versions/Current/Resources"),
            b"",
        ),
        (&format!("{parts}/Versions/Current->159.0.8154.112"), b""),
        (
            &format!("{parts}/Versions/159.0.8154.112/Resources/a.pak"),
            b"a",
        ),
        (&program, b"the browser"),
    ]);
    let google = Google::with(file, &[]);
    let copy = copies
        .set_up(
            version(OLD),
            &Job {
                source: &google,
                stop: &AtomicBool::new(false),
                heard: &|_| {},
                start: &|_| Ok(()),
            },
        )
        .unwrap();
    assert_eq!(copy.program, dir.path().join(OLD).join(&program));
    let through = dir.path().join(OLD).join(&parts).join("Resources/a.pak");
    assert_eq!(std::fs::read(through).unwrap(), b"a");
}

#[test]
fn one_that_does_not_start_is_no_browser() {
    let computer = Computer::new();
    *computer.runs.borrow_mut() = Err("This system lacks libnss3.so.".into());
    let failed = computer.set_up(OLD, &Google::with(chrome(), &[]));
    assert_eq!(
        failed.unwrap_err().to_string(),
        "This system lacks libnss3.so."
    );
    assert_eq!(computer.copies.current(), None);
    assert!(computer.names().is_empty());
}

#[test]
fn stopping_leaves_nothing_wherever_it_was() {
    for at in [
        (|_| true) as At,
        |step| matches!(step, Step::Fetching { done, .. } if done > 0),
        |step| step == Step::Unpacking,
        |step| step == Step::Starting,
    ] {
        let computer = Computer::new();
        computer.stop_at.set(Some(at));
        let stopped = computer.set_up(OLD, &Google::with(chrome(), &[]));
        assert!(matches!(stopped, Err(Error::Stopped)), "{stopped:?}");
        assert_eq!(computer.copies.current(), None);
        assert!(computer.names().is_empty(), "{:?}", computer.names());
        // And it can be set up after all.
        computer.stop_at.set(None);
        computer.stop.store(false, Ordering::Relaxed);
        computer.set_up(OLD, &Google::with(chrome(), &[])).unwrap();
    }
}

/// An engine that ended in the middle: what it left isn't a browser, and is
/// in nobody's way.
#[test]
fn what_an_ended_engine_left_does_not_count() {
    let computer = Computer::new();
    computer.set_up(OLD, &Google::with(chrome(), &[])).unwrap();
    // A newer one, all of it there but never started: no mark.
    let half = computer.path(NEW).join(LINUX);
    std::fs::create_dir_all(&half).unwrap();
    std::fs::write(half.join("chrome"), "the bro").unwrap();
    std::fs::write(computer.path("158.0.0.1.part"), "PK").unwrap();
    assert!(computer.is_there(OLD));
    computer.set_up(NEW, &Google::with(chrome(), &[])).unwrap();
    assert!(computer.is_there(NEW));
    // A mark without a browser is none either.
    std::fs::remove_dir_all(&half).unwrap();
    assert!(computer.is_there(OLD));
}

#[test]
fn one_that_is_here_is_fetched_again_only_if_it_no_longer_runs() {
    let computer = Computer::new();
    let google = Google::with(chrome(), &[]);
    computer.set_up(OLD, &google).unwrap();
    computer.set_up(OLD, &google).unwrap();
    assert_eq!(google.from(), [0]);
    // Broken since: the first start fails, that of the new one doesn't.
    let starts = Cell::new(0);
    let job = Job {
        source: &google,
        stop: &AtomicBool::new(false),
        heard: &|_| {},
        start: &|_| {
            starts.set(starts.get() + 1);
            if starts.get() == 1 {
                Err("no".into())
            } else {
                Ok(())
            }
        },
    };
    computer.copies.set_up(version(OLD), &job).unwrap();
    assert_eq!(google.from(), [0, 0]);
    assert!(computer.is_there(OLD));
}

#[test]
fn an_update_takes_over_and_the_old_one_goes_when_nobody_uses_it() {
    let computer = Computer::new();
    let google = Google::with(chrome(), &[]);
    let old = computer.set_up(OLD, &google).unwrap();
    let new = computer.set_up(NEW, &google).unwrap();
    assert_eq!(computer.copies.current(), Some(new.clone()));
    // A browser of it still runs.
    computer
        .copies
        .tidy(&[old.program.clone(), new.program.clone()]);
    assert!(old.program.exists());
    computer.copies.tidy(std::slice::from_ref(&new.program));
    assert_eq!(computer.names(), [NEW]);
    // One that fails to arrive takes nothing away.
    let broken = Google::with(b"no".to_vec(), &[]);
    computer.set_up("161.0.0.0", &broken).unwrap_err();
    assert_eq!(computer.copies.current(), Some(new));
}

#[test]
fn taken_away_nothing_is_left() {
    let computer = Computer::new();
    computer.copies.remove().unwrap();
    computer.set_up(OLD, &Google::with(chrome(), &[])).unwrap();
    computer.copies.looked(5);
    computer.copies.remove().unwrap();
    assert_eq!(computer.copies.current(), None);
    assert!(!computer.path("").exists());
}

#[test]
fn a_newer_one_is_looked_for_once_a_day() {
    const DAY: u64 = 86_400;
    let computer = Computer::new();
    computer.set_up(OLD, &Google::with(chrome(), &[])).unwrap();
    let due = |now| computer.copies.look_due(now);
    assert!(due(1000 * DAY));
    computer.copies.looked(1000 * DAY);
    assert!(!due(1000 * DAY));
    assert!(!due(1001 * DAY - 1));
    assert!(due(1001 * DAY));
    // The clock was wrong then.
    assert!(due(999 * DAY));
    std::fs::write(computer.path("looked"), "soon").unwrap();
    assert!(due(1000 * DAY));
}
