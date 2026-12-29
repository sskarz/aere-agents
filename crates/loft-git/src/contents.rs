// Added for Aere Agents.
//! What is in a thread's worktree and nowhere else, as git tells it: looked
//! at before a thread or project is deleted, and again just before its
//! worktree goes. A check that failed or read too much means "can't tell",
//! and then nothing is removed.

use super::{git, run, worktree};
use anyhow::{Context as _, Result, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;

/// This much of a list of files is read (tens of thousands of changed files).
const MAX_LIST: usize = 8 << 20;
/// A repository with more files than fit in this isn't looked through (about
/// 300,000).
const MAX_INDEX: usize = 32 << 20;

/// Two are equal only if nothing in the worktree changed between them, the
/// contents of each uncommitted file included (`mark`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contents {
    /// Every check answered. Else there may be more in it than this says.
    pub is_known: bool,
    /// git said which files aren't committed (else `files` means nothing).
    pub is_listed: bool,
    /// Files with changes that aren't committed.
    pub files: usize,
    /// git listed more than is read: there are more than `files`.
    pub has_more: bool,
    /// It is a git repository of its own, or has one inside: commits and
    /// stashes in that aren't in the project's.
    pub is_own_repo: bool,
    /// On no branch, or in the middle of a merge or rebase: commits made in
    /// it may be on no branch of the project.
    pub is_off_branch: bool,
    /// What git said, with each uncommitted file's size and time of change.
    mark: Vec<u8>,
}

impl Contents {
    /// The number of files says all that would be gone with it. (Files that
    /// git ignores go with any worktree.)
    pub fn is_only_files(&self) -> bool {
        self.is_known && !self.has_more && !self.is_own_repo && !self.is_off_branch
    }

    /// Why it stays whatever the person says about its files, to go after
    /// "it". `None`: nothing but files is in it.
    pub fn kept_because(&self) -> Option<&'static str> {
        if !self.is_listed {
            Some("can't be read by git")
        } else if self.is_own_repo {
            Some("has a git project of its own in it")
        } else if self.is_off_branch {
            Some("isn't on a branch, or a merge or rebase in it isn't finished")
        } else if self.is_only_files() {
            None
        } else {
            Some("holds more than Aere can check")
        }
    }

    /// All that git said about it: of the same contents it is the same.
    pub fn said(&self) -> &[u8] {
        &self.mark
    }

    /// Looks into the worktree at `dir`. Slow in a large one: not for a
    /// thread that something waits on.
    pub fn of(dir: &Path) -> Self {
        let mut found = Self::default();
        // Without a `.git` of its own git answers for whatever repository is
        // around it (a home folder can be one).
        let Ok(own) = std::fs::symlink_metadata(dir.join(".git")) else {
            return found;
        };
        found.is_own_repo = own.is_dir();
        found.is_known = true;
        found.look_at_files(dir);
        found.look_inside(dir);
        found.look_at_commits(dir);
        found
    }

    fn look_at_files(&mut self, dir: &Path) {
        let mut status = git(dir);
        // (A new folder is one line in the normal listing.)
        status.args(["status", "--porcelain=v2", "-z", "--untracked-files=all"]);
        status.arg("--ignore-submodules=none");
        match read(&mut status, MAX_LIST) {
            Ok((text, has_more)) => {
                self.is_listed = true;
                self.has_more = has_more;
                let paths = changed(&text);
                self.files = paths.len();
                // git never looks into a repository inside this one: it lists
                // the folder.
                self.is_own_repo |= paths.iter().any(|path| path.ends_with(b"/"));
                // (A stash made elsewhere in the project is no change here.)
                let lines = text.split(|b| *b == 0).filter(|l| !l.starts_with(b"# "));
                for line in lines {
                    self.says(line);
                }
                for path in paths {
                    let stamp = stamp(&dir.join(native(path)));
                    self.says(stamp.as_bytes());
                }
            }
            Err(err) => {
                tracing::debug!(%err, "a worktree's files can't be listed");
                self.is_known = false;
            }
        }
        let mut ignored = git(dir);
        ignored.args(["ls-files", "-z", "--others", "--ignored"]);
        ignored.args(["--exclude-standard", "--directory", "--no-empty-directory"]);
        match read(&mut ignored, MAX_LIST) {
            Ok((text, _)) => self.says(&text),
            Err(_) => self.is_known = false,
        }
    }

    /// A repository inside that was committed is a pointer to one of its
    /// commits: git calls the worktree clean, and the commits themselves are
    /// only in there.
    fn look_inside(&mut self, dir: &Path) {
        let index = read(git(dir).args(["ls-files", "--stage", "-z"]), MAX_INDEX);
        let Ok((text, false)) = index else {
            self.is_known = false;
            return;
        };
        let entries = text.split(|b| *b == 0);
        for entry in entries.filter(|e| e.starts_with(b"160000 ")) {
            let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let folder = dir.join(native(&entry[tab + 1..]));
            if folder.join(".git").symlink_metadata().is_ok() {
                self.is_own_repo = true;
            } else if std::fs::read_dir(&folder).is_ok_and(|mut it| it.next().is_some()) {
                // git doesn't look at files there.
                self.is_known = false;
            }
            // (An empty folder: a submodule nobody fetched here.)
            self.says(entry);
        }
    }

    fn look_at_commits(&mut self, dir: &Path) {
        let branch = worktree::current_branch(dir);
        let head = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
        let head = run(git(dir).args(head)).ok();
        self.says(branch.as_deref().unwrap_or_default().as_bytes());
        self.says(head.as_deref().unwrap_or_default().as_bytes());
        let folder = |which: &str| -> Option<PathBuf> {
            let asked = ["rev-parse", "--path-format=absolute", which];
            let said = run(git(dir).args(asked)).ok()?;
            let folder = PathBuf::from(said.trim_end_matches(['\r', '\n']));
            folder.is_absolute().then_some(folder)
        };
        let (Some(_), Some(own), Some(shared)) =
            (head, folder("--git-dir"), folder("--git-common-dir"))
        else {
            self.is_off_branch = branch.is_none();
            self.is_known = false;
            return;
        };
        let unfinished = [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
        ];
        self.is_off_branch = branch.is_none() || unfinished.iter().any(|it| own.join(it).exists());
        // The repository's folder is inside: it goes with the worktree,
        // whatever the worktree's `.git` looks like.
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        match (real(&shared), real(dir)) {
            (Some(shared), Some(dir)) => self.is_own_repo |= shared.starts_with(dir),
            _ => self.is_known = false,
        }
        // Commits made in a submodule of a worktree are only in the
        // worktree's own git folder.
        if own.join("modules").exists() {
            self.is_known = false;
        }
    }

    fn says(&mut self, what: &[u8]) {
        self.mark.extend_from_slice(what);
        self.mark.push(0);
    }
}

/// The paths in `git status --porcelain=v2 -z`: every line names its path
/// last, after a fixed number of words.
fn changed(status: &[u8]) -> Vec<&[u8]> {
    let mut paths = Vec::new();
    let mut is_old_name = false;
    for line in status.split(|b| *b == 0) {
        // (A renamed file's old name comes by itself after it.)
        if std::mem::take(&mut is_old_name) {
            continue;
        }
        let words = match line.first() {
            // (About the repository, not a file: "# stash 2".)
            None | Some(b'#') => continue,
            Some(b'1') => 8,
            Some(b'2') => 9,
            Some(b'u') => 10,
            Some(_) => 1,
        };
        is_old_name = line[0] == b'2';
        paths.extend(line.splitn(words + 1, |b| *b == b' ').nth(words));
    }
    paths
}

#[cfg(unix)]
fn native(path: &[u8]) -> &Path {
    use std::os::unix::ffi::OsStrExt as _;
    Path::new(std::ffi::OsStr::from_bytes(path))
}

#[cfg(not(unix))]
fn native(path: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(path).into_owned())
}

/// The kind, size and time of change of a file. "-": it isn't there.
fn stamp(file: &Path) -> String {
    let Ok(is) = std::fs::symlink_metadata(file) else {
        return "-".to_owned();
    };
    #[cfg(unix)]
    let kind = std::os::unix::fs::MetadataExt::mode(&is);
    #[cfg(not(unix))]
    let kind = is.file_type();
    format!("{kind:?}:{}:{:?}", is.len(), is.modified().ok())
}

/// What git printed, up to `most` bytes, and whether there was more.
fn read(cmd: &mut Command, most: usize) -> Result<(Vec<u8>, bool)> {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("run git")?;
    let out = child.stdout.take().context("git's output")?;
    let mut text = Vec::new();
    let read = out.take(most as u64 + 1).read_to_end(&mut text);
    let has_more = text.len() > most;
    if has_more || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if has_more {
        text.truncate(most);
        // Not half a path.
        let whole = text.iter().rposition(|b| *b == 0).map_or(0, |at| at + 1);
        text.truncate(whole);
    } else {
        ensure!(status.success(), "git failed: {status}");
    }
    Ok((text, has_more))
}

/// Move the worktree at `from` of the repository `repo` to `to`, which isn't
/// there yet, and tell git where it is now.
pub fn move_worktree(repo: &Path, from: &Path, to: &Path) -> Result<()> {
    ensure!(is_worktree_of(repo, from), "not a worktree of the project");
    ensure!(to.symlink_metadata().is_err(), "something is there");
    std::fs::rename(from, to)?;
    if let Err(err) = run(git(repo).args(["worktree", "repair"]).arg(to)) {
        // The files are what counts, and they are there.
        tracing::warn!(%err, "git wasn't told where a kept worktree is");
    }
    Ok(())
}

/// Whether `repo` itself says that `dir` is one of its worktrees, and not its
/// main one.
pub fn is_worktree_of(repo: &Path, dir: &Path) -> bool {
    let Ok(dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    worktree::list(repo).is_ok_and(|all| {
        all.iter()
            .skip(1)
            .any(|one| std::fs::canonicalize(&one.path).is_ok_and(|path| path == dir))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A repository and a worktree of it on a branch.
    fn copy() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        crate::test_repo(&repo);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        run(git(&repo).args(["add", "."])).unwrap();
        run(git(&repo).args(["commit", "-qm", "first"])).unwrap();
        let copy = dir.path().join("copy");
        run(git(&repo)
            .args(["worktree", "add", "-q", "-b", "work"])
            .arg(&copy))
        .unwrap();
        (dir, repo, copy)
    }

    fn commit(dir: &Path, message: &str) {
        run(git(dir).args(["add", "."])).unwrap();
        run(git(dir).args(["commit", "-qm", message])).unwrap();
    }

    #[test]
    fn a_clean_worktree_holds_nothing_of_its_own() {
        let (_dir, _, copy) = copy();
        let found = Contents::of(&copy);
        assert_eq!(found.kept_because(), None);
        assert_eq!((found.files, found.is_only_files()), (0, true));
        assert_eq!(found, Contents::of(&copy));
    }

    #[test]
    fn every_file_that_isnt_committed_counts_whatever_its_name() {
        let (_dir, _, copy) = copy();
        fs::write(copy.join("a.txt"), "two\n").unwrap();
        fs::create_dir_all(copy.join("new folder/deep")).unwrap();
        fs::write(copy.join("new folder/x y.txt"), "x").unwrap();
        fs::write(copy.join("new folder/deep/z.txt"), "z").unwrap();
        // One that git ignores is no change.
        fs::write(copy.join("out.log"), "x").unwrap();
        let found = Contents::of(&copy);
        assert_eq!((found.files, found.is_only_files()), (3, true));
        // A renamed one is one.
        commit(&copy, "all");
        run(git(&copy).args(["mv", "a.txt", "b c.txt"])).unwrap();
        assert_eq!(Contents::of(&copy).files, 1);
    }

    #[test]
    fn a_change_after_it_was_looked_at_is_seen() {
        let (_dir, _, copy) = copy();
        fs::write(copy.join("a.txt"), "two\n").unwrap();
        let before = Contents::of(&copy);
        // Of another size: a clock that counts in whole seconds would miss it.
        fs::write(copy.join("a.txt"), "three\n").unwrap();
        let after = Contents::of(&copy);
        assert_eq!(before.files, after.files);
        assert_ne!(before, after);
        fs::write(copy.join("one.log"), "").unwrap();
        assert_ne!(after, Contents::of(&copy), "an ignored one too");
        commit(&copy, "a commit");
        let committed = Contents::of(&copy);
        fs::write(copy.join("a.txt"), "four\n").unwrap();
        commit(&copy, "another");
        assert_eq!(Contents::of(&copy).files, 0);
        assert_ne!(committed, Contents::of(&copy));
    }

    #[test]
    fn what_isnt_only_files_says_why_it_stays() {
        let (dir, _, copy) = copy();
        run(git(&copy).args(["checkout", "-q", "--detach"])).unwrap();
        let why = Contents::of(&copy).kept_because();
        assert!(why.unwrap().starts_with("isn't on a branch"));
        run(git(&copy).args(["checkout", "-q", "work"])).unwrap();
        assert_eq!(Contents::of(&copy).kept_because(), None);

        let inner = copy.join("inner");
        fs::create_dir(&inner).unwrap();
        crate::test_repo(&inner);
        fs::write(inner.join("x"), "x").unwrap();
        commit(&inner, "inside");
        let why = Some("has a git project of its own in it");
        assert_eq!(Contents::of(&copy).kept_because(), why);
        // Committed, git calls it clean.
        commit(&copy, "with the inner one");
        let found = Contents::of(&copy);
        assert_eq!((found.files, found.kept_because()), (0, why));

        // Not a worktree at all, inside of a repository or not.
        let plain = dir.path().join("repo/sub");
        fs::create_dir(&plain).unwrap();
        for place in [plain.as_path(), &dir.path().join("nowhere")] {
            let found = Contents::of(place);
            assert_eq!(found.kept_because(), Some("can't be read by git"));
            assert!(!found.is_only_files());
        }
    }

    #[test]
    fn an_unfinished_merge_stays() {
        let (_dir, repo, copy) = copy();
        for (place, text) in [(&repo, "main\n"), (&copy, "work\n")] {
            fs::write(place.join("a.txt"), text).unwrap();
            commit(place, "one side");
        }
        let main = worktree::current_branch(&repo).unwrap();
        run(git(&copy).args(["merge", "-q", &main])).unwrap_err();
        let found = Contents::of(&copy);
        assert_eq!((found.files, found.is_off_branch), (1, true));
    }

    #[test]
    fn a_list_that_is_too_long_ends_with_a_whole_path() {
        let (_dir, _, copy) = copy();
        for n in 0..20 {
            fs::write(copy.join(format!("file number {n}")), "").unwrap();
        }
        let mut status = git(&copy);
        status.args(["status", "--porcelain=v2", "-z", "--untracked-files=all"]);
        let (text, has_more) = read(&mut status, 50).unwrap();
        assert!(has_more);
        let paths = changed(&text);
        assert!(!paths.is_empty());
        assert!(paths.iter().all(|path| copy.join(native(path)).exists()));
    }

    #[test]
    fn a_moved_worktree_still_works() {
        let (dir, repo, copy) = copy();
        fs::write(copy.join("a.txt"), "changed\n").unwrap();
        let kept = dir.path().join("kept copy");
        move_worktree(&repo, &copy, &kept).unwrap();
        assert!(!copy.exists());
        worktree::prune(&repo).unwrap();
        assert!(is_worktree_of(&repo, &kept));
        let found = Contents::of(&kept);
        assert_eq!((found.files, found.is_only_files()), (1, true));

        // Nothing is moved over something, nor what isn't the project's.
        fs::create_dir(&copy).unwrap();
        assert!(move_worktree(&repo, &kept, &copy).is_err());
        assert!(move_worktree(&repo, &copy, &dir.path().join("x")).is_err());
        assert!(!is_worktree_of(&repo, &repo));
    }
}
