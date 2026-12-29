//! The folders on this machine, for a device that picks one for a project.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use aere_wire::{Folder, Folders};

pub(crate) const MAX_RECENT: usize = 8;
/// Programs' and libraries' own folders, which a Mac shows as one thing.
const PACKAGES: [&str; 8] = [
    "app",
    "bundle",
    "framework",
    "photoslibrary",
    "musiclibrary",
    "tvlibrary",
    "xcodeproj",
    "xcworkspace",
];

pub(crate) const NOT_OFFERED: &str = "Pick that folder on that machine itself.";

/// Reads the disk, and a network folder may never answer: call it off the async threads. A phone sees only what it is offered.
pub(crate) fn look(path: Option<&str>, home: &Path, recent: &[PathBuf], is_phone: bool) -> Folders {
    let place = path.map_or_else(|| home.to_owned(), |path| whole(path, home));
    let may_see = |place: &Path| {
        let is_one = |path: &str| offered(path, home, recent).is_some();
        !is_phone || place == home || place.to_str().is_some_and(is_one)
    };
    let mut look = Folders {
        path: Some(shown(&place)),
        ..Folders::default()
    };
    if is_on_the_network(&place) || !may_see(&place) {
        look.problem = Some(NOT_OFFERED.into());
        return look;
    }
    look.parent = place.parent().filter(|it| may_see(it)).map(shown);
    if !place.is_dir() {
        look.problem = Some(no_folder(&place, home));
        return look;
    }
    let Ok(inside) = std::fs::read_dir(&place) else {
        let place = short(&place, home);
        look.problem = Some(format!("{place} can\u{2019}t be looked into there."));
        return look;
    };
    let mut found: Vec<PathBuf> = inside
        .flatten()
        .filter(|entry| {
            // A path that isn't text can't travel, so it couldn't be picked.
            let name = entry.file_name();
            name.to_str().is_some() && !is_kept_back(&name)
        })
        .map(|entry| entry.path())
        .filter(|path| !(place == home && is_library(path)))
        .filter(|path| path.is_dir())
        .collect();
    found.sort_by_cached_key(|path| shown(path).to_lowercase());
    look.is_cut = (found.len() > Folders::MAX).then_some(true);
    found.truncate(Folders::MAX);
    look.folders = found.iter().map(|path| folder(path, home)).collect();
    look
}

fn folder(path: &Path, home: &Path) -> Folder {
    Folder {
        path: shown(path),
        name: if path == home {
            "Home".to_owned()
        } else {
            shown(path.file_name().map_or(path, Path::new))
        },
        is_git: path.join(".git").exists().then_some(true),
    }
}

/// One that a project is in, if it is still there. Reads the disk too.
pub(crate) fn used(path: &Path, home: &Path) -> Option<Folder> {
    path.is_dir().then(|| folder(path, home))
}

/// On Windows another computer's (`\\\\computer\share`): to look there tells that computer who asks.
fn is_on_the_network(path: &Path) -> bool {
    use std::path::Prefix;
    let Some(Component::Prefix(first)) = path.components().next() else {
        return false;
    };
    !matches!(first.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
}

/// The folder where `path` really is, when it is one that a phone is shown: used here before, or in the home folder and nobody's own.
/// What is done then is done with this one, so that a link changed meanwhile leads nowhere else.
pub(crate) fn offered(path: &str, home: &Path, recent: &[PathBuf]) -> Option<PathBuf> {
    if path.trim().is_empty() {
        return None;
    }
    let place = whole(path, home);
    if recent.contains(&place) {
        return Some(place);
    }
    if is_on_the_network(&place) {
        return None;
    }
    let there = std::fs::canonicalize(&place).ok()?;
    let inside = there
        .strip_prefix(std::fs::canonicalize(home).ok()?)
        .ok()?
        .to_owned();
    let names: Vec<_> = inside.iter().collect();
    let is_library = names
        .first()
        .is_none_or(|first| is_library(Path::new(first)));
    (!is_library && !names.iter().any(|name| is_kept_back(name))).then(|| plain(there))
}

/// Without the `\\?\` that Windows puts in front, which programs don't understand.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// `None`: done. A phone makes one only in the folders it is offered there, and none that it wouldn't be.
pub(crate) fn make(path: &str, home: &Path, is_phone: bool) -> Option<String> {
    let mut place = whole(path, home);
    if is_phone {
        let (Some(within), Some(name)) = (place.parent(), place.file_name()) else {
            return Some(NOT_OFFERED.into());
        };
        // Where that really is.
        let within = if within == home {
            Some(home.to_owned())
        } else {
            within.to_str().and_then(|it| offered(it, home, &[]))
        };
        let Some(within) = within else {
            return Some(NOT_OFFERED.into());
        };
        let is_library = within == home && is_library(&place);
        let is_line = name
            .to_str()
            .is_some_and(|name| !name.contains(char::is_control));
        if is_library || is_kept_back(name) || !is_line {
            return Some("A folder can\u{2019}t have that name.".into());
        }
        place = within.join(name);
    }
    if is_on_the_network(&place) {
        return Some(NOT_OFFERED.into());
    }
    let name = place.file_name().and_then(OsStr::to_str).unwrap_or("");
    if !place.parent().is_some_and(Path::is_dir) {
        return Some("The folder it goes into isn\u{2019}t there any more.".into());
    }
    let is_other = cfg!(windows) && is_another_on_windows(name);
    if name.is_empty() || name.len() > 200 || name.starts_with('.') || is_other {
        return Some("A folder can\u{2019}t have that name.".into());
    }
    if place.symlink_metadata().is_ok() {
        return Some(format!("There is already something called {name}."));
    }
    let made = std::fs::create_dir(&place);
    made.err()
        .map(|_| format!("{name} couldn\u{2019}t be made there."))
}

/// Windows makes something else of it: it drops dots and spaces at the end, and what is after a colon isn't part of a folder's name.
fn is_another_on_windows(name: &str) -> bool {
    name.ends_with(['.', ' ']) || name.contains(':')
}

/// The folder that somebody at another machine typed.
pub(crate) fn typed(
    path: &str,
    home: &Path,
    recent: &[PathBuf],
    is_phone: bool,
) -> Option<PathBuf> {
    if is_phone {
        return offered(path, home, recent);
    }
    Some(whole(path, home)).filter(|place| recent.contains(place) || !is_on_the_network(place))
}

/// "~/code" and "code" are in the home folder.
pub(crate) fn whole(typed: &str, home: &Path) -> PathBuf {
    let typed = typed.trim();
    let path = match typed.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
        _ => home.join(typed),
    };
    let mut whole = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                whole.pop();
            }
            part => whole.push(part),
        }
    }
    whole
}

pub(crate) fn no_folder(path: &Path, home: &Path) -> String {
    format!("There is no folder {} there.", short(path, home))
}

/// "~/code/app".
pub(crate) fn short(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => shown(&Path::new("~").join(rest)),
        Err(_) => shown(path),
    }
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn is_kept_back(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let ending = name
        .rsplit_once('.')
        .map(|(_, ending)| ending.to_lowercase());
    name.starts_with('.') || ending.is_some_and(|ending| PACKAGES.contains(&ending.as_str()))
}

fn is_library(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase());
    matches!(name.as_deref(), Some("library" | "appdata"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("a folder");
        for name in [
            "code/app/.git",
            "Library/Mail",
            ".ssh",
            "Paint.app",
            "b",
            "A",
        ] {
            std::fs::create_dir_all(home.path().join(name)).expect("a folder in it");
        }
        std::fs::write(home.path().join("a file"), "").expect("a file");
        home
    }

    fn names(look: &Folders) -> Vec<&str> {
        look.folders.iter().map(|one| one.name.as_str()).collect()
    }

    #[test]
    fn only_folders_of_the_persons_own_are_shown() {
        let home = home();
        let there = [home.path().join("code/app")];
        let app = used(&there[0], home.path()).expect("it is there");
        assert_eq!((app.name.as_str(), app.is_git), ("app", Some(true)));
        assert_eq!(used(&home.path().join("gone"), home.path()), None);
        for is_phone in [false, true] {
            let look = |path| look(path, home.path(), &there, is_phone);
            assert_eq!(names(&look(None)), ["A", "b", "code"]);
            let inside = look(Some("~/code"));
            assert_eq!(names(&inside), ["app"]);
            assert_eq!(inside.parent, Some(shown(home.path())));
        }
        let gone = look(Some("nowhere"), home.path(), &[], false);
        assert_eq!(
            gone.problem,
            Some(no_folder(&home.path().join("nowhere"), home.path()))
        );
    }

    #[test]
    fn a_phone_looks_only_where_it_is_offered_something() {
        let home = home();
        let elsewhere = tempfile::tempdir().expect("a folder");
        std::fs::create_dir(elsewhere.path().join("in it")).expect("a folder");
        let used = [elsewhere.path().to_owned()];
        let above = shown(home.path().parent().expect("one above"));
        let inside = shown(&elsewhere.path().join("in it"));
        for path in ["/", "~/..", "~/.ssh", "~/Library", &above, &inside] {
            let look = look(Some(path), home.path(), &used, true);
            assert_eq!(look.problem.as_deref(), Some(NOT_OFFERED), "{path}");
            assert_eq!((look.folders.len(), look.parent), (0, None), "{path}");
        }
        let own = look(None, home.path(), &used, true);
        assert_eq!((own.parent, own.problem), (None, None));
        let there = look(Some(&shown(&used[0])), home.path(), &used, true);
        assert_eq!(names(&there), ["in it"]);
        assert_eq!(there.parent, None);
        // Another machine sees all that its person sees here.
        let there = look(Some(&above), home.path(), &[], false);
        assert_eq!(there.problem, None);
    }

    #[cfg(windows)]
    #[test]
    fn another_computers_folder_isnt_looked_at() {
        let home = home();
        for path in [r"\\192.0.2.7\share", r"\\?\UNC\192.0.2.7\share"] {
            for is_phone in [false, true] {
                let look = look(Some(path), home.path(), &[], is_phone);
                assert_eq!(look.problem.as_deref(), Some(NOT_OFFERED), "{path}");
                assert_eq!(typed(path, home.path(), &[], is_phone), None, "{path}");
                let made = make(path, home.path(), is_phone);
                assert_eq!(made.as_deref(), Some(NOT_OFFERED));
            }
        }
    }

    #[test]
    fn a_long_list_is_cut_and_says_so() {
        let home = tempfile::tempdir().expect("a folder");
        for number in 0..=Folders::MAX {
            std::fs::create_dir(home.path().join(format!("{number}"))).expect("one more");
        }
        let look = look(None, home.path(), &[], false);
        assert_eq!(
            (look.folders.len(), look.is_cut),
            (Folders::MAX, Some(true))
        );
    }

    #[test]
    fn a_phone_is_offered_what_it_is_shown() {
        let home = home();
        let elsewhere = tempfile::tempdir().expect("a folder");
        let used = [elsewhere.path().to_owned()];
        let is = |path: &str| offered(path, home.path(), &used).is_some();
        assert!(is("~/code/app") && is("b") && is(elsewhere.path().to_str().expect("text")));
        for path in [
            "",
            " ",
            "~",
            ".",
            "~/.ssh",
            "~/Library/Mail",
            "~/Paint.app",
            "~/gone",
            "/",
            "..",
            "~/b/..",
        ] {
            assert!(!is(path), "{path:?}");
        }
        let other = elsewhere.path().join("in it");
        std::fs::create_dir(&other).expect("a folder");
        assert!(!is(other.to_str().expect("text")));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_what_it_leads_to() {
        let home = home();
        let link = |to: &Path, name: &str| {
            std::os::unix::fs::symlink(to, home.path().join(name)).expect("a link");
        };
        let elsewhere = tempfile::tempdir().expect("a folder");
        link(elsewhere.path(), "out");
        link(&home.path().join(".ssh"), "keys");
        link(&home.path().join("code/app"), "app");
        let real = |path: &str| offered(path, home.path(), &[]);
        assert_eq!((real("~/out"), real("~/keys")), (None, None));
        let app = std::fs::canonicalize(home.path().join("code/app")).expect("it is there");
        assert_eq!(real("~/app"), Some(app));
    }

    #[test]
    fn a_new_folder_goes_into_one_that_is_there() {
        let home = home();
        let make = |path: &str| make(path, home.path(), false);
        assert_eq!(make("~/code/new"), None);
        assert!(home.path().join("code/new").is_dir());
        assert_eq!(
            make("~/code/new"),
            Some("There is already something called new.".into())
        );
        assert!(make("~/gone/new").is_some_and(|why| why.starts_with("The folder it goes into")));
        assert!(make("~/.new").is_some_and(|why| why.starts_with("A folder can")));
        assert!(make(&"x".repeat(201)).is_some_and(|why| why.starts_with("A folder can")));
    }

    #[test]
    fn windows_makes_no_folder_by_another_name() {
        for name in ["Library.", "Library ", "a:b"] {
            assert!(is_another_on_windows(name), "{name}");
        }
        assert!(!is_another_on_windows("My app 1.2"));
    }

    #[test]
    fn a_phone_makes_folders_only_in_those_it_is_offered() {
        let home = home();
        let elsewhere = tempfile::tempdir().expect("a folder");
        let make = |path: &str| make(path, home.path(), true);
        for path in ["~/new", "~/code/new", "~/code/app/new", "b/new"] {
            assert_eq!(make(path), None, "{path}");
            assert!(home.path().join(path.trim_start_matches("~/")).is_dir());
        }
        let out = elsewhere.path().join("new");
        for path in [
            "",
            "~",
            "/",
            "~/.ssh/new",
            "~/Library/new",
            "~/Library/Mail/new",
            "~/Paint.app/new",
            "~/gone/new",
            "~/code/../.ssh/new",
            "~/../new",
            out.to_str().expect("text"),
        ] {
            assert_eq!(make(path).as_deref(), Some(NOT_OFFERED), "{path:?}");
        }
        assert!(!out.exists() && !home.path().join(".ssh/new").exists());
        for path in [
            "~/.new",
            "~/code/New.app",
            "~/AppData",
            "~/a\nb",
            "~/a\u{7}b",
        ] {
            let why = make(path).expect("no such name");
            assert!(why.starts_with("A folder can"), "{path:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_phones_folder_is_made_where_a_link_leads_to() {
        let home = home();
        let elsewhere = tempfile::tempdir().expect("a folder");
        let link = |to: &Path, name: &str| {
            std::os::unix::fs::symlink(to, home.path().join(name)).expect("a link");
        };
        link(elsewhere.path(), "out");
        link(&home.path().join(".ssh"), "keys");
        link(&home.path().join("code"), "work");
        for path in ["~/out/new", "~/keys/new"] {
            let made = make(path, home.path(), true);
            assert_eq!(made.as_deref(), Some(NOT_OFFERED), "{path}");
        }
        assert!(!elsewhere.path().join("new").exists());
        assert_eq!(make("~/work/new", home.path(), true), None);
        assert!(home.path().join("code/new").is_dir());
    }
}
