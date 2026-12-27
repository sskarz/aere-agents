//! The folders on this machine, for a device that picks one for a project.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use aere_wire::{Folder, Folders};

const MAX_RECENT: usize = 8;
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

/// Reads the disk, and a network folder may never answer: call it off the async threads.
pub(crate) fn look(path: Option<&str>, home: &Path, recent: &[PathBuf]) -> Folders {
    let place = path.map_or_else(|| home.to_owned(), |path| whole(path, home));
    let folder = |path: &Path| Folder {
        path: shown(path),
        name: if path == home {
            "Home".to_owned()
        } else {
            shown(path.file_name().map_or(path, Path::new))
        },
        is_git: path.join(".git").exists().then_some(true),
    };
    let mut look = Folders {
        path: Some(shown(&place)),
        parent: place.parent().map(shown),
        ..Folders::default()
    };
    if path.is_none() {
        let mut seen = BTreeSet::new();
        let recent = recent
            .iter()
            .filter(|path| path.is_dir() && seen.insert(path.as_path()));
        look.recent = Some(recent.take(MAX_RECENT).map(|path| folder(path)).collect());
    }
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
    look.folders = found.iter().map(|path| folder(path)).collect();
    look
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

/// `None`: done.
pub(crate) fn make(path: &str, home: &Path) -> Option<String> {
    let place = whole(path, home);
    let name = place.file_name().and_then(OsStr::to_str).unwrap_or("");
    if !place.parent().is_some_and(Path::is_dir) {
        return Some("The folder it goes into isn\u{2019}t there any more.".into());
    }
    if name.is_empty() || name.len() > 200 || name.starts_with('.') {
        return Some("A folder can\u{2019}t have that name.".into());
    }
    if place.symlink_metadata().is_ok() {
        return Some(format!("There is already something called {name}."));
    }
    let made = std::fs::create_dir(&place);
    made.err()
        .map(|_| format!("{name} couldn\u{2019}t be made there."))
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
        let used = [
            home.path().join("code/app"),
            home.path().join("gone"),
            home.path().join("code/app"),
        ];
        let look_at = look(None, home.path(), &used);
        assert_eq!(names(&look_at), ["A", "b", "code"]);
        let recent = look_at.recent.expect("those used last");
        assert_eq!(recent.len(), 1);
        assert_eq!(
            (recent[0].name.as_str(), recent[0].is_git),
            ("app", Some(true))
        );

        let inside = look(Some("~/code"), home.path(), &used);
        assert_eq!(names(&inside), ["app"]);
        assert_eq!(inside.recent, None);
        assert_eq!(inside.parent, Some(shown(home.path())));
        let gone = look(Some("nowhere"), home.path(), &[]);
        assert_eq!(
            gone.problem,
            Some(no_folder(&home.path().join("nowhere"), home.path()))
        );
    }

    #[test]
    fn a_long_list_is_cut_and_says_so() {
        let home = tempfile::tempdir().expect("a folder");
        for number in 0..=Folders::MAX {
            std::fs::create_dir(home.path().join(format!("{number}"))).expect("one more");
        }
        let look = look(None, home.path(), &[]);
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
        let make = |path: &str| make(path, home.path());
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
}
