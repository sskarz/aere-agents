//! The folders of this computer with some words in their name, for the search in a new chat's folder menu.
//!
//! A Mac's own index (Spotlight) knows them already: it is asked, and nothing is walked through, so macOS has nothing to ask the person about.
//! Elsewhere the home folder is looked through, the nearest folders first, for a moment only. Beside what is found stand the folders Aere has
//! worked in, which an index can leave out.

use crate::{Core, CoreResult};
use loft_protocol::{FoundFolder, Response, ThreadStatus};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// So many are offered.
const MAX_FOUND: usize = 6;
/// A short word can be in thousands of names.
const MAX_SEEN: usize = 2_000;
/// So much of the home folder is looked through at most.
#[cfg(not(target_os = "macos"))]
const MAX_WALKED: usize = 30_000;
const MAX_WAIT: Duration = Duration::from_millis(700);
/// A disk can hang for ever: who asked is told that nothing was found.
const MAX_HUNG: Duration = Duration::from_secs(5);
/// One search at a time, also when the one before hangs.
static SEARCHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// What programs keep for themselves.
const THEIR_OWN: [&str; 12] = [
    "Library",
    "node_modules",
    "DerivedData",
    "Pods",
    "venv",
    "__pycache__",
    "build",
    "dist",
    // The same on Linux and Windows.
    "AppData",
    "target",
    "snap",
    "$RECYCLE.BIN",
];

/// Without capitals and accents: "Café" is found by "cafe".
fn plain(text: &str) -> String {
    use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};
    (text.nfd().filter(|c| !is_combining_mark(*c)))
        .flat_map(char::to_lowercase)
        .collect()
}

fn name_of(path: &Path) -> String {
    plain(&path.file_name().unwrap_or_default().to_string_lossy())
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".app") || THEIR_OWN.contains(&name)
}

/// In the home folder, and not what programs keep for themselves.
fn is_theirs(path: &Path, home: &Path) -> bool {
    path.strip_prefix(home).is_ok_and(|rest| {
        let mut parts = rest.components();
        rest.components().next().is_some()
            && !parts.any(|part| is_hidden(&part.as_os_str().to_string_lossy()))
    })
}

/// The likeliest first: the nearest folder with exactly that name, then the least deep down, where a name that starts with the words counts as
/// one folder deeper than the name itself, and one that only has them as two.
fn best(paths: Vec<PathBuf>, words: &str) -> Vec<PathBuf> {
    let mut ranked: Vec<(usize, usize, String, PathBuf)> = (paths.into_iter())
        .filter_map(|path| {
            let name = name_of(&path);
            let distance = match name.find(words)? {
                0 if name == words => 0,
                0 => 1,
                _ => 2,
            };
            let deep = path.components().count() + distance;
            Some((deep, distance, plain(&path.to_string_lossy()), path))
        })
        .collect();
    ranked.sort();
    // (Typing more can't bring an exact name back: it always has a place.)
    if let Some(exact) = ranked.iter().position(|(_, distance, ..)| *distance == 0) {
        ranked[..=exact].rotate_right(1);
    }
    let mut seen = HashSet::new();
    (ranked.into_iter().map(|(.., path)| path))
        .filter(|path| seen.insert(path.clone()))
        .take(MAX_FOUND)
        .collect()
}

/// Of `folders` and the folders they are in: those with `words` in their name that are still there. Nothing in them is read.
fn known(folders: &[PathBuf], words: &str, home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for folder in folders.iter().filter(|f| f.starts_with(home)) {
        // (One worked in may be called "build".)
        let above = folder.ancestors().skip(1);
        let above = above
            .take_while(|f| *f != home)
            .filter(|f| is_theirs(f, home));
        for path in std::iter::once(folder.as_path()).chain(above) {
            if path != home
                && seen.insert(path.to_owned())
                && name_of(path).contains(words)
                && path.is_dir()
            {
                found.push(path.to_owned());
            }
        }
    }
    found
}

/// Folders in `home` with `words` in their name, a level at a time. Links aren't followed.
#[cfg(not(target_os = "macos"))]
fn elsewhere(words: &str, home: &Path, until: Instant) -> Vec<PathBuf> {
    let mut level = vec![home.to_owned()];
    let (mut found, mut walked) = (Vec::new(), 0);
    while !level.is_empty() {
        let mut deeper = Vec::new();
        for dir in level {
            if walked >= MAX_WALKED {
                return found;
            }
            walked += 1;
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                // (One folder can hold a million.)
                if found.len() >= MAX_SEEN || Instant::now() >= until {
                    return found;
                }
                let name = entry.file_name();
                if !entry.file_type().is_ok_and(|kind| kind.is_dir())
                    || is_hidden(&name.to_string_lossy())
                {
                    continue;
                }
                let path = entry.path();
                if plain(&name.to_string_lossy()).contains(words) {
                    found.push(path.clone());
                }
                deeper.push(path);
            }
        }
        level = deeper;
    }
    found
}

#[cfg(target_os = "macos")]
fn elsewhere(words: &str, home: &Path, until: Instant) -> Vec<PathBuf> {
    spotlight::folders(words, home, until)
}

/// Spotlight's own C interface (CoreServices, Metadata), asked once and to its end.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod spotlight {
    use super::MAX_SEEN;
    use std::ffi::{CStr, c_char, c_void};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::{Path, PathBuf};
    use std::ptr::null;
    use std::time::Instant;

    type Ref = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    const SYNCHRONOUS: usize = 1;

    #[repr(C)]
    struct ArrayCallBacks {
        version: isize,
        functions: [*const c_void; 4],
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        static kMDItemPath: Ref;
        fn MDQueryCreate(allocator: Ref, query: Ref, values: Ref, sorting: Ref) -> *mut c_void;
        fn MDQuerySetSearchScope(query: *mut c_void, scopes: Ref, options: u32);
        fn MDQuerySetMaxCount(query: *mut c_void, size: isize);
        fn MDQueryExecute(query: *mut c_void, options: usize) -> u8;
        fn MDQueryGetResultCount(query: *mut c_void) -> isize;
        fn MDQueryGetResultAtIndex(query: *mut c_void, at: isize) -> Ref;
        fn MDItemCopyAttribute(item: Ref, name: Ref) -> Ref;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeArrayCallBacks: ArrayCallBacks;
        fn CFStringCreateWithBytes(
            allocator: Ref,
            bytes: *const u8,
            count: isize,
            encoding: u32,
            is_external: u8,
        ) -> Ref;
        fn CFStringGetFileSystemRepresentation(text: Ref, into: *mut c_char, size: isize) -> u8;
        fn CFArrayCreate(
            allocator: Ref,
            values: *const Ref,
            count: isize,
            callbacks: *const ArrayCallBacks,
        ) -> Ref;
        fn CFRelease(what: Ref);
    }

    /// Released once, when it goes.
    struct Owned(Ref);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: made by a function that hands its caller the only claim on it, and given up here alone.
                unsafe { CFRelease(self.0) }
            }
        }
    }

    fn string(text: &[u8]) -> Owned {
        // SAFETY: the bytes are read while the call lasts, exactly as many as there are. What isn't UTF-8 gives null.
        Owned(unsafe {
            CFStringCreateWithBytes(null(), text.as_ptr(), text.len() as isize, UTF8, 0)
        })
    }

    /// `words` can't end the quotes they stand in, nor stand for others.
    pub(super) fn question(words: &str) -> String {
        let mut quoted = String::with_capacity(words.len() + 8);
        for c in words.chars().filter(|c| !c.is_control()) {
            if matches!(c, '\\' | '"' | '\'' | '*' | '?') {
                quoted.push('\\');
            }
            quoted.push(c);
        }
        format!("kMDItemContentType == \"public.folder\" && kMDItemFSName == \"*{quoted}*\"cd")
    }

    pub(super) fn folders(words: &str, home: &Path, until: Instant) -> Vec<PathBuf> {
        let question = string(question(words).as_bytes());
        let home = string(home.as_os_str().as_bytes());
        if question.0.is_null() || home.0.is_null() {
            return Vec::new();
        }
        // SAFETY: everything handed over lives until the end of this block; the query is checked for null before it is used, and only by this
        // thread. An item belongs to the query and isn't released; a path that was copied is, once.
        unsafe {
            let query = MDQueryCreate(null(), question.0, null(), null());
            if query.is_null() {
                return Vec::new();
            }
            let _query = Owned(query);
            let scopes = Owned(CFArrayCreate(null(), &home.0, 1, &kCFTypeArrayCallBacks));
            if scopes.0.is_null() {
                return Vec::new();
            }
            MDQuerySetSearchScope(query, scopes.0, 0);
            MDQuerySetMaxCount(query, MAX_SEEN as isize);
            if MDQueryExecute(query, SYNCHRONOUS) == 0 {
                return Vec::new();
            }
            let mut found = Vec::new();
            for at in 0..MDQueryGetResultCount(query).min(MAX_SEEN as isize) {
                if Instant::now() >= until {
                    break;
                }
                let item = MDQueryGetResultAtIndex(query, at);
                if item.is_null() {
                    continue;
                }
                let path = Owned(MDItemCopyAttribute(item, kMDItemPath));
                if path.0.is_null() {
                    continue;
                }
                let mut bytes = [0 as c_char; 4096];
                if CFStringGetFileSystemRepresentation(path.0, bytes.as_mut_ptr(), 4096) == 0 {
                    continue;
                }
                let bytes = CStr::from_ptr(bytes.as_ptr()).to_bytes();
                found.push(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
            }
            found
        }
    }
}

fn find(name: &str, home: &Path, worked_in: &[PathBuf], wait: Duration) -> Vec<PathBuf> {
    let words = plain(name.trim());
    // (One letter is too little to go by.)
    if words.chars().count() < 2 || words.len() > 200 {
        return Vec::new();
    }
    let mut paths = known(worked_in, &words, home);
    let others = elsewhere(&words, home, Instant::now() + wait);
    paths.extend(others.into_iter().filter(|path| is_theirs(path, home)));
    best(paths, &words)
}

impl Core {
    /// `Request::FindFolders`.
    pub(crate) async fn find_folders(&self, name: String) -> CoreResult<Response> {
        let nothing = Response::Folders {
            folders: Vec::new(),
        };
        let env = self.env_async().await;
        let home = env.get("HOME").or_else(|| env.get("USERPROFILE"));
        let Some(home) = home.filter(|home| !home.is_empty()).map(PathBuf::from) else {
            return Ok(nothing);
        };
        let (projects, threads) = self.with_store(|s| Ok((s.projects()?, s.threads()?)))?;
        let mut worked_in: Vec<PathBuf> = (projects.iter())
            .flat_map(|p| p.folders.iter().map(|f| PathBuf::from(&f.path)))
            .collect();
        let live = threads
            .iter()
            .filter(|t| t.status != ThreadStatus::Archived);
        worked_in.extend(live.filter_map(|t| t.folder.as_ref().map(PathBuf::from)));
        worked_in.sort();
        worked_in.dedup();
        let search = async {
            let turn = SEARCHING.lock().await;
            crate::worktrees::blocking(move || {
                let _turn = turn;
                let home = loft_config::canonicalize(&home).unwrap_or(home);
                Ok(find(&name, &home, &worked_in, MAX_WAIT)
                    .into_iter()
                    .map(|path| FoundFolder {
                        // Git isn't started in folders nobody picked.
                        is_git: false,
                        needs_tools: false,
                        changed_at_ms: None,
                        path: path.to_string_lossy().into_owned(),
                    })
                    .collect())
            })
            .await
        };
        match tokio::time::timeout(MAX_HUNG, search).await {
            Ok(folders) => Ok(Response::Folders { folders: folders? }),
            Err(_) => Ok(nothing),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(found: Vec<PathBuf>, home: &Path) -> Vec<String> {
        (found.iter())
            .map(|p| {
                p.strip_prefix(home)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect()
    }

    #[test]
    fn the_nearest_folder_with_the_name_comes_first() {
        let home = Path::new("/home/x");
        let paths = |all: &[&str]| all.iter().map(|p| home.join(p)).collect::<Vec<_>>();
        let all = paths(&[
            "a/b/c/aere",
            "aere-worktrees",
            "code/my-aere",
            "code/aere-browser",
            "a/b/c/d/aere",
            "a/b/c/e/aere",
            "a/b/c/f/aere",
            "a/b/c/g/aere",
        ]);
        assert_eq!(
            names(best(all, "aere"), home),
            [
                // The exact name has a place, then by how deep they are.
                "a/b/c/aere",
                "aere-worktrees",
                "code/aere-browser",
                "code/my-aere",
                "a/b/c/d/aere",
                "a/b/c/e/aere",
            ]
        );
        assert!(best(paths(&["code/other"]), "aere").is_empty());
    }

    #[test]
    fn what_programs_keep_is_left_out() {
        let home = Path::new("/home/x");
        for (path, is) in [
            ("/home/x/code/app", true),
            ("/home/x", false),
            ("/home/y/app", false),
            ("/home/x/.config/app", false),
            ("/home/x/code/node_modules/app", false),
            ("/home/x/Library/app", false),
            ("/home/x/Things.app/app", false),
        ] {
            assert_eq!(is_theirs(Path::new(path), home), is, "{path}");
        }
    }

    #[test]
    fn folders_worked_in_are_known() {
        let dir = tempfile::tempdir().unwrap();
        let home = loft_config::canonicalize(dir.path()).unwrap();
        let build = home.join("Café/site/build");
        std::fs::create_dir_all(&build).unwrap();
        let worked_in = [build, home.join("Café/gone-site")];
        let found = |words| names(known(&worked_in, words, &home), &home);
        assert_eq!(found("cafe"), ["Café"]);
        assert_eq!(found("site"), ["Café/site"], "what is gone isn't offered");
        assert_eq!(found("build"), ["Café/site/build"], "it was worked in");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_home_is_looked_through() {
        let dir = tempfile::tempdir().unwrap();
        let home = loft_config::canonicalize(dir.path()).unwrap();
        for path in [
            "Work/Aere Site",
            "aere/node_modules/aere-x",
            ".aere",
            "b/c/d/AERE",
        ] {
            std::fs::create_dir_all(home.join(path)).unwrap();
        }
        std::fs::write(home.join("aere.txt"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("Work"), home.join("aere-link")).unwrap();
        let find = |name| names(find(name, &home, &[], Duration::from_secs(60)), &home);
        assert_eq!(find(" Aere "), ["aere", "Work/Aere Site", "b/c/d/AERE"]);
        assert!(find("a").is_empty(), "one letter is too little");
        assert!(find("nowhere").is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn words_stay_in_their_quotes() {
        assert_eq!(
            spotlight::question("a\"*b\\\n"),
            "kMDItemContentType == \"public.folder\" && kMDItemFSName == \"*a\\\"\\*b\\\\*\"cd"
        );
    }
}
