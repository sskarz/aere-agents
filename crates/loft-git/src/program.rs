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
    let found = path.or(own.as_deref());
    let mut found = found.into_iter().flat_map(std::env::split_paths);
    let found = found.find_map(|dir| Some(dir.join("git")).filter(|git| git.is_file()));
    pick(found, &HOMEBREWS.map(Path::new), has_tools)
}

/// Whether this is a Mac whose only git is waiting for Apple's developer
/// tools.
pub fn needs_tools() -> bool {
    cfg!(target_os = "macos") && program(None).is_none()
}

fn pick(
    found: Option<PathBuf>,
    homebrews: &[&Path],
    has_tools: impl FnOnce() -> bool,
) -> Option<PathBuf> {
    match found {
        Some(git) if git != Path::new(APPLES) => Some(git),
        _ => {
            let homebrews = homebrews.iter().find(|git| git.is_file());
            let homebrews = homebrews.map(|git| git.to_path_buf());
            homebrews.or_else(|| has_tools().then(|| APPLES.into()))
        }
    }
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
        let homebrews = dir.path().join("git");
        let missing = dir.path().join("none");
        let apples = || Some(PathBuf::from(APPLES));
        let all = [missing.as_path(), homebrews.as_path()];
        let never = || panic!("looks for the tools without a need");

        // None at all, and only the one that opens Apple's window.
        for found in [None, apples()] {
            assert_eq!(pick(found.clone(), &all, || false), None);
            assert_eq!(pick(found, &all, || true), apples());
        }
        // Whichever the person has in their `PATH` is theirs.
        let own = Some(PathBuf::from("/opt/own/git"));
        assert_eq!(pick(own.clone(), &all, never), own);
        // Homebrew's needs no tools.
        std::fs::write(&homebrews, "").unwrap();
        assert_eq!(pick(apples(), &all, never), Some(homebrews.clone()));
        assert_eq!(pick(None, &all, never), Some(homebrews));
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
