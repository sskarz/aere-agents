// Added for Aere Agents.
//! Which git is started.
//!
//! A Mac without Apple's developer tools has a `/usr/bin/git` all the same,
//! which only opens Apple's install window. Nobody asked for that, so it is
//! started only once the tools are there. Homebrew's needs none of them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Apple's, which may be none.
const APPLES: &str = "/usr/bin/git";
/// Homebrew's, which an app that wasn't started from a terminal doesn't find.
const HOMEBREWS: [&str; 2] = ["/opt/homebrew/bin/git", "/usr/local/bin/git"];
/// Said where git was to do something.
pub(crate) const NEEDS_TOOLS: &str =
    "This needs Apple's developer tools, which aren't on this Mac yet.";

/// git, where programs are looked for in `path` (as in `PATH`).
pub(crate) fn git(path: Option<&str>) -> Command {
    if !cfg!(target_os = "macos") {
        return Command::new("git");
    }
    program(path).map_or_else(none, Command::new)
}

/// The git to start, where programs are looked for in `path`.
pub fn program_in(path: &str) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return program(Some(path));
    }
    let git = format!("git{}", std::env::consts::EXE_SUFFIX);
    let mut all = std::env::split_paths(path).map(|dir| dir.join(&git));
    all.find(|git| git.is_file())
}

/// In git's place: says why, whatever git was to do, and fails as git does.
fn none() -> Command {
    let mut none = Command::new("/bin/sh");
    // (What git would have been told means nothing to it.)
    let says = format!("echo \"{NEEDS_TOOLS}\" >&2; exit 128");
    none.args(["-c", &says]);
    none
}

fn program(path: Option<&str>) -> Option<PathBuf> {
    let own = std::env::var("PATH").ok();
    let path = path.or(own.as_deref()).unwrap_or_default();
    first(path, &HOMEBREWS.map(Path::new), has_tools)
}

/// Whether this is a Mac whose only git is waiting for Apple's developer
/// tools.
pub fn needs_tools() -> bool {
    cfg!(target_os = "macos") && program(None).is_none()
}

/// The first in `path` that works, else one that an app doesn't have in its
/// `PATH`.
fn first(path: &str, homebrews: &[&Path], has_tools: impl Fn() -> bool) -> Option<PathBuf> {
    let theirs = std::env::split_paths(path).map(|dir| dir.join("git"));
    let others = homebrews.iter().copied().chain([Path::new(APPLES)]);
    let mut all = theirs.chain(others.map(Path::to_path_buf));
    all.find(|git| match git == Path::new(APPLES) {
        true => has_tools(),
        false => git.is_file(),
    })
}

/// Whether Apple's developer tools are there. Asked until they are: somebody
/// may install them just now.
fn has_tools() -> bool {
    static ARE_THERE: OnceLock<()> = OnceLock::new();
    if ARE_THERE.get().is_some() {
        return true;
    }
    let mut asks = Command::new("/usr/bin/xcode-select");
    asks.arg("-p").stdin(Stdio::null());
    asks.stdout(Stdio::null()).stderr(Stdio::null());
    let are_there = asks.status().is_ok_and(|said| said.success());
    if are_there {
        let _ = ARE_THERE.set(());
    }
    are_there
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apples_git_is_started_only_with_its_tools() {
        let dir = tempfile::tempdir().unwrap();
        let git = |name: &str| {
            let folder = dir.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            let git = folder.join("git");
            std::fs::write(&git, "").unwrap();
            git
        };
        let (own, homebrews) = (git("own"), git("brew"));
        let missing = dir.path().join("none/git");
        let path = |folders: &[&Path]| {
            let path = std::env::join_paths(folders).unwrap();
            path.into_string().unwrap()
        };
        let (apples, own_folder) = (Path::new("/usr/bin"), own.parent().unwrap());
        let of_apple = Some(PathBuf::from(APPLES));

        // None at all, and only the one that opens Apple's window.
        for path in [String::new(), path(&[apples])] {
            assert_eq!(first(&path, &[&missing], || false), None);
            assert_eq!(first(&path, &[&missing], || true), of_apple);
        }
        // The one that comes first is the person's, as long as it works.
        let both = path(&[apples, own_folder]);
        assert_eq!(first(&both, &[&homebrews], || true), of_apple);
        assert_eq!(first(&both, &[&homebrews], || false), Some(own.clone()));
        let never = || panic!("looks for the tools without a need");
        let own_first = path(&[own_folder, apples]);
        assert_eq!(first(&own_first, &[&homebrews], never), Some(own));
        // Homebrew's needs no tools.
        let brew = Some(homebrews.clone());
        assert_eq!(first(&path(&[apples]), &[&homebrews], || false), brew);
        assert_eq!(first("", &[&homebrews], never), brew);
    }

    /// No other place starts git by its name.
    #[test]
    fn nobody_starts_another_git() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut folders: Vec<_> = std::fs::read_dir(crates)
            .unwrap()
            .map(|it| it.unwrap().path().join("src"))
            .collect();
        let mut seen = 0;
        while let Some(folder) = folders.pop() {
            for it in std::fs::read_dir(folder).into_iter().flatten() {
                let path = it.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if name.contains("tests") || path == crates.join("loft-git/src/program.rs") {
                    continue;
                }
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if !name.ends_with(".rs") {
                    continue;
                }
                let all = std::fs::read_to_string(&path).unwrap();
                // (Tests come last.)
                let code = all.split("\nmod tests {").next().unwrap_or_default();
                for starts in ["new(\"git\"", "which(\"git\"", "run(\"git\""] {
                    assert!(!code.contains(starts), "{}: {starts}", path.display());
                }
                seen += 1;
            }
        }
        assert!(seen > 100, "{seen}");
    }

    /// Whatever it was to do, it says why it doesn't.
    #[cfg(unix)]
    #[test]
    fn without_a_git_it_says_what_is_missing() {
        let mut git = none();
        let why = crate::run(git.args(["-c", "a=b", "rev-parse", "--show-toplevel"]));
        let why = why.unwrap_err().to_string();
        assert!(why.contains("needs Apple's developer tools"), "{why}");
        assert!(!why.contains("echo"), "{why}");
    }
}
