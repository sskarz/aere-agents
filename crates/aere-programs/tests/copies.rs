//! Fetching an agent's program, with an npm of the test's own and programs
//! that are text files.

use aere_programs::{Body, Computer, Copies, Copy, Error, Job, Program, Source, Step, Version};
use base64::Engine as _;
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest as _, Sha512};
use std::cell::RefCell;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

const LINUX: Computer = Computer {
    system: "linux",
    processor: "x86_64",
    is_musl: false,
    is_old: false,
};
const SAID: &str = "package/claude";

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// One entry of a package as its header may say it, also what no honest one
/// does.
struct Entry<'a> {
    name: &'a [u8],
    kind: tar::EntryType,
    mode: u32,
    bytes: &'a [u8],
}

fn file<'a>(name: &'a str, bytes: &'a [u8]) -> Entry<'a> {
    Entry {
        name: name.as_bytes(),
        kind: tar::EntryType::Regular,
        mode: 0o755,
        bytes,
    }
}

fn package(entries: &[Entry]) -> Vec<u8> {
    let mut all = GzEncoder::new(Vec::new(), Compression::fast());
    for entry in entries {
        let mut header = tar::Header::new_ustar();
        header.as_old_mut().name[..entry.name.len()].copy_from_slice(entry.name);
        header.set_entry_type(entry.kind);
        header.set_mode(entry.mode);
        header.set_size(entry.bytes.len() as u64);
        header.set_cksum();
        io::Write::write_all(&mut all, header.as_bytes()).unwrap();
        io::Write::write_all(&mut all, entry.bytes).unwrap();
        let rest = entry.bytes.len().next_multiple_of(512) - entry.bytes.len();
        io::Write::write_all(&mut all, &vec![0; rest]).unwrap();
    }
    io::Write::write_all(&mut all, &[0; 1024]).unwrap();
    all.finish().unwrap()
}

/// Bytes that don't pack, so that a package of them can break off.
fn noise(length: usize) -> Vec<u8> {
    let mut state = 1u32;
    let step = |_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    (0..length).map(step).collect()
}

/// npm as the test has it.
struct Npm {
    latest: String,
    /// What it says instead of the file's own hash.
    sum: Option<String>,
    /// How long it says the file is, if not as long as it is.
    size: Option<u64>,
    package: Vec<u8>,
    /// After how many bytes the next downloads break off.
    breaks: RefCell<Vec<usize>>,
    /// Every address that was asked for, and from which byte.
    asked: RefCell<Vec<(String, u64)>>,
}

// Only one thread uses it.
struct Shared(Mutex<Npm>);

impl Shared {
    fn with(package: Vec<u8>) -> Self {
        Self(Mutex::new(Npm {
            latest: "2.1.358".into(),
            sum: None,
            size: None,
            package,
            breaks: RefCell::default(),
            asked: RefCell::default(),
        }))
    }

    fn set(&self, change: impl FnOnce(&mut Npm)) {
        change(&mut self.0.lock().unwrap());
    }

    /// From which byte each download was.
    fn from(&self) -> Vec<u64> {
        let npm = self.0.lock().unwrap();
        let asked = npm.asked.borrow();
        let files = asked
            .iter()
            .filter(|(address, _)| address.ends_with(".tgz"));
        files.map(|(_, from)| *from).collect()
    }
}

struct Breaks;

impl Read for Breaks {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("gone"))
    }
}

impl Source for Shared {
    fn text(&self, address: &str) -> Result<String, String> {
        let npm = self.0.lock().unwrap();
        npm.asked.borrow_mut().push((address.into(), 0));
        if address.ends_with("/dist-tags") {
            return Ok(format!(r#"{{"stable":"2.0.0","latest":"{}"}}"#, npm.latest));
        }
        let engine = base64::engine::general_purpose::STANDARD;
        let own = format!("sha512-{}", engine.encode(Sha512::digest(&npm.package)));
        let sum = npm.sum.clone().unwrap_or(own);
        Ok(format!(
            r#"{{"dist":{{"integrity":"{sum}","tarball":"https://elsewhere.example/x.tgz"}}}}"#
        ))
    }

    fn file(&self, address: &str, from: u64) -> Result<Body, String> {
        let npm = self.0.lock().unwrap();
        npm.asked.borrow_mut().push((address.into(), from));
        let size = npm.size.unwrap_or(npm.package.len() as u64);
        let rest = npm.package[from as usize..].to_vec();
        let mut breaks = npm.breaks.borrow_mut();
        let bytes: Box<dyn Read + Send> = match breaks.is_empty() {
            true => Box::new(Cursor::new(rest)),
            false => {
                let after = breaks.remove(0).min(rest.len());
                Box::new(Cursor::new(rest[..after].to_vec()).chain(Breaks))
            }
        };
        Ok(Body { from, size, bytes })
    }
}

struct Lab {
    dir: tempfile::TempDir,
    copies: Copies,
    stop: AtomicBool,
    /// Where it is stopped.
    stops_at: Option<Step>,
    starts: bool,
    heard: RefCell<Vec<Step>>,
    started: RefCell<Vec<PathBuf>>,
    /// The one that counted while each was started.
    counted: RefCell<Vec<Option<Version>>>,
}

impl Lab {
    fn new() -> Self {
        Self::of("claude")
    }

    fn of(agent: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = Program::of(agent, LINUX).unwrap();
        Self {
            copies: Copies::new(dir.path().join("claude"), program),
            dir,
            stop: AtomicBool::new(false),
            stops_at: None,
            starts: true,
            heard: RefCell::default(),
            started: RefCell::default(),
            counted: RefCell::default(),
        }
    }

    fn set_up(&self, npm: &Shared) -> Result<Copy, Error> {
        self.stop.store(false, Ordering::Relaxed);
        self.copies.set_up(&Job {
            source: npm,
            stop: &self.stop,
            heard: &|step| {
                self.heard.borrow_mut().push(step);
                if self.stops_at == Some(step) {
                    self.stop.store(true, Ordering::Relaxed);
                }
            },
            start: &|program| {
                self.started.borrow_mut().push(program.to_owned());
                let counts = self.copies.current();
                self.counted
                    .borrow_mut()
                    .push(counts.map(|copy| copy.version));
                match self.starts {
                    true => Ok(()),
                    false => Err("No.".into()),
                }
            },
        })
    }

    /// Everything in the folder, by name.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.dir.path().join("claude"));
        let mut names: Vec<_> = entries
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn honest() -> Vec<u8> {
    package(&[
        file(SAID, &noise(4_000)),
        file("package/more/rg", b"rg"),
        file("package/LICENSE.md", b"text"),
    ])
}

#[test]
fn a_version_is_three_numbers_and_nothing_else() {
    assert_eq!(version("2.1.358").to_string(), "2.1.358");
    assert!(version("2.1.10") > version("2.1.9"));
    for text in [
        "",
        "2.1",
        "2.1.3.4",
        "2.1.x",
        "2.1.3-beta",
        "../..",
        "2.1.+3",
        "02.1.3",
        "2.1.4294967296",
        " 2.1.3",
        "2.1.3\n",
    ] {
        assert_eq!(Version::parse(text), None, "{text:?}");
    }
}

/// The addresses, as npm had them on 27 December 2026.
#[test]
fn every_computer_gets_its_own_program() {
    let at = |agent, system, processor, is_musl, is_old| {
        let computer = Computer {
            system,
            processor,
            is_musl,
            is_old,
        };
        let program = Program::of(agent, computer).unwrap();
        let address = program.address(version("1.2.3"));
        let address = address.strip_prefix("https://registry.npmjs.org/").unwrap();
        let inside = program.inside().to_str().unwrap().replace('\\', "/");
        (address.to_owned(), inside)
    };
    let is = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(
        at("claude", "macos", "aarch64", false, false),
        is(
            "@anthropic-ai/claude-code-darwin-arm64/-/claude-code-darwin-arm64-1.2.3.tgz",
            "package/claude"
        )
    );
    assert_eq!(
        at("claude", "linux", "x86_64", true, true),
        is(
            "@anthropic-ai/claude-code-linux-x64-musl/-/claude-code-linux-x64-musl-1.2.3.tgz",
            "package/claude"
        )
    );
    assert_eq!(
        at("codex", "linux", "aarch64", false, false),
        is(
            "@openai/codex/-/codex-1.2.3-linux-arm64.tgz",
            "package/vendor/aarch64-unknown-linux-musl/bin/codex"
        )
    );
    assert_eq!(
        at("codex", "windows", "x86_64", false, false),
        is(
            "@openai/codex/-/codex-1.2.3-win32-x64.tgz",
            "package/vendor/x86_64-pc-windows-msvc/bin/codex.exe"
        )
    );
    assert_eq!(
        at("opencode", "windows", "x86_64", false, true),
        is(
            "@opencode/cli-windows-x64-baseline/-/cli-windows-x64-baseline-1.2.3.tgz",
            "package/bin/opencode.exe"
        )
    );
    assert_eq!(
        at("opencode", "linux", "x86_64", true, true),
        is(
            "@opencode/cli-linux-x64-baseline-musl/-/cli-linux-x64-baseline-musl-1.2.3.tgz",
            "package/bin/opencode"
        )
    );
    assert_eq!(
        at("copilot", "linux", "x86_64", true, false),
        is(
            "@github/copilot-linuxmusl-x64/-/copilot-linuxmusl-x64-1.2.3.tgz",
            "package/copilot"
        )
    );
    let codex = Program::of("codex", LINUX).unwrap();
    assert_eq!(
        codex.about(version("1.2.3")).unwrap(),
        "https://registry.npmjs.org/@openai/codex/1.2.3-linux-x64"
    );
    assert_eq!(Program::of("kiro", LINUX), None);
    for computer in [
        Computer {
            system: "freebsd",
            ..LINUX
        },
        Computer {
            processor: "riscv64",
            ..LINUX
        },
    ] {
        assert_eq!(Program::of("claude", computer), None);
    }
}

#[test]
fn one_is_fetched_checked_unpacked_started_once_and_then_there() {
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    assert_eq!(lab.copies.current(), None);
    let copy = lab.set_up(&npm).unwrap();
    assert_eq!(copy.version, version("2.1.358"));
    assert_eq!(fs::read(&copy.program).unwrap(), noise(4_000));
    assert_eq!(lab.copies.current().as_ref(), Some(&copy));
    assert_eq!(*lab.started.borrow(), [copy.program]);
    // An engine that ends then leaves none behind that nobody saw running.
    assert_eq!(*lab.counted.borrow(), [None], "only once it ran");
    assert_eq!(lab.names(), ["2.1.358"], "no download is left");
    let heard = lab.heard.borrow();
    assert!(matches!(heard[0], Step::Fetching { done: 0, .. }));
    assert_eq!(heard[heard.len() - 2..], [Step::Unpacking, Step::Starting]);
    // Only npm was asked, wherever it said the file was.
    let npm = npm.0.lock().unwrap();
    for (address, _) in npm.asked.borrow().iter() {
        assert!(
            address.starts_with("https://registry.npmjs.org/"),
            "{address}"
        );
    }
}

#[test]
#[cfg(unix)]
fn only_programs_run_and_none_as_someone_else() {
    use std::os::unix::fs::PermissionsExt as _;
    let npm = Shared::with(package(&[
        Entry {
            mode: 0o6777,
            ..file(SAID, b"x")
        },
        Entry {
            mode: 0o666,
            ..file("package/text", b"x")
        },
    ]));
    let copy = Lab::new();
    let program = copy.set_up(&npm).unwrap().program;
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    // What the system takes away by itself (umask) may be missing.
    assert_eq!(mode(&program) & 0o7100, 0o100);
    assert_eq!(mode(&program) & !0o755, 0, "nobody else changes it");
    assert_eq!(mode(&program.with_file_name("text")) & 0o7133, 0);
}

#[test]
fn a_file_npm_does_not_know_is_never_a_program() {
    let right = Shared::with(honest());
    let sum = |npm: &mut Npm, text: &str| npm.sum = Some(text.into());
    let engine = base64::engine::general_purpose::STANDARD;
    let other = format!("sha512-{}", engine.encode([7; 64]));
    for (which, says) in [
        ("another", &*other),
        ("an older kind", "sha1-2jmj7l5rSw0yVb/vlWAYkK/YBwk="),
        ("too short", "sha512-AAAA"),
        ("nothing", ""),
    ] {
        let lab = Lab::new();
        right.set(|npm| sum(npm, says));
        assert!(lab.set_up(&right).is_err(), "{which}");
        assert_eq!(lab.copies.current(), None, "{which}");
        assert!(lab.started.borrow().is_empty(), "{which}");
        assert!(lab.names().is_empty(), "{which}: {:?}", lab.names());
    }
}

#[test]
fn nothing_in_the_file_leaves_its_folder() {
    let program = || file(SAID, b"x");
    let named = |name: &'static [u8]| Entry { name, ..program() };
    let kind = |kind| Entry {
        kind,
        ..file("package/other", b"")
    };
    for (which, entry) in [
        ("up", named(b"package/../../out")),
        ("absolute", named(b"/tmp/out")),
        ("another folder", named(b"other/out")),
        ("backslash", named(b"package\\..\\out")),
        ("a drive", named(b"package/C:out")),
        ("a device", named(b"package/nul.txt")),
        ("no text", named(b"package/\xff")),
        ("a link", kind(tar::EntryType::Symlink)),
        ("a hard link", kind(tar::EntryType::Link)),
        ("a pipe", kind(tar::EntryType::Fifo)),
        ("a device file", kind(tar::EntryType::Char)),
        ("a long name", kind(tar::EntryType::GNULongName)),
        ("more about it", kind(tar::EntryType::XHeader)),
        ("the same twice", program()),
    ] {
        let (lab, npm) = (Lab::new(), Shared::with(package(&[program(), entry])));
        assert!(lab.set_up(&npm).is_err(), "{which}");
        assert!(lab.started.borrow().is_empty(), "{which}");
        assert!(lab.names().is_empty(), "{which}: {:?}", lab.names());
        let around = fs::read_dir(lab.dir.path()).unwrap().count();
        assert_eq!(around, 1, "{which}");
    }
}

#[test]
fn what_is_no_package_or_has_no_program_is_said_to_be_damaged() {
    for bytes in [
        b"no archive".to_vec(),
        honest()[..2_000].to_vec(),
        package(&[file("package/other", b"x")]),
    ] {
        let lab = Lab::new();
        let refused = lab.set_up(&Shared::with(bytes));
        assert!(matches!(refused, Err(Error::Damaged(_))), "{refused:?}");
        assert!(lab.names().is_empty());
    }
}

#[test]
fn a_download_that_breaks_off_goes_on_where_it_was() {
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    npm.set(|npm| *npm.breaks.get_mut() = vec![1_000, 500]);
    lab.set_up(&npm).unwrap();
    assert_eq!(npm.from(), [0, 1_000, 1_500]);

    // It got no further: that is for the next time.
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    npm.set(|npm| *npm.breaks.get_mut() = vec![1_000, 0]);
    assert!(matches!(lab.set_up(&npm), Err(Error::Unreachable(_))));
    assert_eq!(lab.copies.current(), None);
    lab.set_up(&npm).unwrap();
    assert_eq!(npm.from(), [0, 1_000, 1_000]);
}

#[test]
fn one_that_does_not_start_is_no_program() {
    let lab = Lab {
        starts: false,
        ..Lab::new()
    };
    let refused = lab.set_up(&Shared::with(honest()));
    assert!(
        matches!(refused, Err(Error::DoesNotStart(_))),
        "{refused:?}"
    );
    assert_eq!(lab.copies.current(), None);
    assert!(lab.names().is_empty());
}

#[test]
fn stopping_leaves_nothing_wherever_it_was() {
    let size = honest().len() as u64;
    for step in [
        Step::Fetching { done: 0, size },
        Step::Fetching { done: size, size },
        Step::Unpacking,
        Step::Starting,
    ] {
        let lab = Lab {
            stops_at: Some(step),
            ..Lab::new()
        };
        let done = lab.set_up(&Shared::with(honest()));
        assert!(matches!(done, Err(Error::Stopped)), "{step:?}: {done:?}");
        assert!(lab.names().is_empty(), "{step:?}: {:?}", lab.names());
    }
}

#[test]
fn one_that_is_here_is_fetched_again_only_if_it_no_longer_runs() {
    let (mut lab, npm) = (Lab::new(), Shared::with(honest()));
    lab.set_up(&npm).unwrap();
    lab.set_up(&npm).unwrap();
    assert_eq!(npm.from(), [0]);
    lab.starts = false;
    assert!(lab.set_up(&npm).is_err());
    assert_eq!(npm.from(), [0, 0]);
    assert_eq!(lab.copies.current(), None);
}

#[test]
fn a_newer_one_takes_over_and_the_old_one_goes_when_tidied() {
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    let old = lab.set_up(&npm).unwrap();
    npm.set(|npm| npm.latest = "2.1.1000".into());
    let new = lab.set_up(&npm).unwrap();
    assert_eq!(lab.copies.current().as_ref(), Some(&new));
    assert!(old.program.is_file(), "an agent may still run from it");
    lab.copies.tidy();
    assert_eq!(lab.names(), ["2.1.1000"]);
    assert_eq!(lab.copies.current(), Some(new));
}

/// npm took a version back, for whatever was in it: the one before counts
/// again, whether it is still here or fetched anew.
#[test]
fn one_that_npm_took_back_no_longer_counts() {
    for is_there in [true, false] {
        let (lab, npm) = (Lab::new(), Shared::with(honest()));
        if is_there {
            lab.set_up(&npm).unwrap();
        }
        npm.set(|npm| npm.latest = "2.1.1000".into());
        let bad = lab.set_up(&npm).unwrap();
        npm.set(|npm| npm.latest = "2.1.358".into());
        let good = lab.set_up(&npm).unwrap();
        assert_eq!(lab.copies.current().as_ref(), Some(&good));
        npm.set(|npm| npm.latest = "2.1.1001".into());
        let next = lab.set_up(&npm).unwrap();
        for before in [bad, good] {
            assert!(before.program.is_file(), "an agent may still run from it");
        }
        lab.copies.tidy();
        assert_eq!(lab.names(), ["2.1.1001"]);
        assert_eq!(lab.copies.current(), Some(next));
    }
}

/// Nobody's disk is filled: no agent is larger than a gigabyte.
#[test]
fn one_that_is_too_large_is_not_fetched() {
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    npm.set(|npm| npm.size = Some((1 << 30) + 1));
    let refused = lab.set_up(&npm);
    assert!(matches!(refused, Err(Error::Damaged(_))), "{refused:?}");
    assert!(lab.heard.borrow().is_empty(), "nothing of it was read");
    assert!(lab.names().is_empty());
}

/// Stopped while the one that is here is tried, it is still here.
#[test]
fn a_stop_takes_nothing_away() {
    let (mut lab, npm) = (Lab::new(), Shared::with(honest()));
    let copy = lab.set_up(&npm).unwrap();
    lab.stops_at = Some(Step::Starting);
    // What is stopped doesn't say that it runs.
    lab.starts = false;
    assert!(matches!(lab.set_up(&npm), Err(Error::Stopped)));
    assert_eq!(lab.copies.current(), Some(copy));
}

/// One that fails takes nothing away from the one that is there.
#[test]
fn an_update_that_fails_leaves_the_old_one() {
    let (mut lab, npm) = (Lab::new(), Shared::with(honest()));
    let old = lab.set_up(&npm).unwrap();
    npm.set(|npm| npm.latest = "2.1.1000".into());
    lab.starts = false;
    assert!(lab.set_up(&npm).is_err());
    assert_eq!(lab.copies.current(), Some(old));
    npm.set(|npm| npm.latest = "next".into());
    assert!(matches!(lab.set_up(&npm), Err(Error::Unreachable(_))));
}

#[test]
fn what_an_ended_engine_left_does_not_count() {
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    let copy = lab.set_up(&npm).unwrap();
    let dir = lab.dir.path().join("claude");
    fs::create_dir_all(dir.join("2.1.999/package")).unwrap();
    fs::write(dir.join("2.1.999").join(SAID), "half").unwrap();
    fs::write(dir.join("2.1.999.part"), "half").unwrap();
    assert_eq!(lab.copies.current().as_ref(), Some(&copy));
    lab.copies.tidy();
    assert_eq!(lab.names(), ["2.1.358"]);
}

#[test]
fn taken_away_nothing_is_left() {
    let (lab, npm) = (Lab::new(), Shared::with(honest()));
    lab.copies.remove().unwrap();
    lab.set_up(&npm).unwrap();
    lab.copies.remove().unwrap();
    assert_eq!(lab.copies.current(), None);
    assert!(!lab.dir.path().join("claude").exists());
}

/// Google's, whose hash is known before anybody asks.
#[test]
fn antigravity_comes_from_google_and_is_only_what_it_was_when_it_was_looked_at() {
    let at = |system, processor, is_musl| {
        let computer = Computer {
            system,
            processor,
            is_musl,
            is_old: false,
        };
        let program = Program::of("antigravity", computer)?;
        let address = program.address(version("1.5.32"));
        let inside = program.inside().to_str().unwrap().to_owned();
        assert_eq!(
            (program.versions(), program.about(version("1.5.32"))),
            (None, None)
        );
        Some((address, inside))
    };
    let google = "https://storage.googleapis.com/antigravity-public/antigravity-cli/";
    let is = |file: &str, inside: &str| {
        Some((
            format!("{google}1.5.32-6473668667244544/{file}"),
            inside.into(),
        ))
    };
    let mac = is("darwin-arm/cli_mac_arm64.tar.gz", "agy");
    assert_eq!(at("macos", "aarch64", false), mac);
    let windows = is("windows-x64/cli_windows_x64.exe", "agy.exe");
    assert_eq!(at("windows", "x86_64", false), windows);
    let linux = is("linux-x64/cli_linux_x64.tar.gz", "agy");
    assert_eq!(at("linux", "x86_64", false), linux);
    assert_eq!(at("linux", "x86_64", true), None, "it needs glibc");

    let lab = Lab::of("antigravity");
    let google = Shared::with(package(&[file("antigravity", b"another")]));
    let refused = lab.set_up(&google).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "It arrived damaged: it isn't the file Google has."
    );
    assert!(lab.started.borrow().is_empty());
    assert_eq!(lab.copies.current(), None);
    assert!(lab.names().is_empty(), "nothing of it stays");
    let google = google.0.lock().unwrap();
    let asked: Vec<_> = google
        .asked
        .borrow()
        .iter()
        .map(|(a, _)| a.clone())
        .collect();
    assert_eq!(asked, [linux.unwrap().0], "npm has nothing to do with it");
}
