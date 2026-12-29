// Added for Aere Agents.
//! What is in a thread's worktree and nowhere else, as git tells it: looked
//! at before a thread or project is deleted, and again just before its
//! worktree goes. A check that failed or read too much means "can't tell",
//! and then nothing is removed.

use super::{git, run};
use anyhow::{Context as _, Result, bail, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// This much of a list of files is read (tens of thousands of changed files).
const MAX_LIST: usize = 8 << 20;
/// A repository with more files than fit in this isn't looked through (about
/// 300,000).
const MAX_INDEX: usize = 32 << 20;
/// git gets this long for one worktree. It waits for ever for a file that
/// somebody made a pipe (`mkfifo .gitignore`).
const PATIENCE: Duration = Duration::from_secs(20);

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
        if self.is_own_repo {
            Some("has a git project of its own in it")
        } else if !self.is_listed {
            Some("can't be read by git")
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

    /// Looks into the worktree `dir` of the repository `repo`. Slow in a
    /// large one: not for a thread that something waits on.
    pub fn of(repo: &Path, dir: &Path) -> Self {
        Self::within(PATIENCE, repo, dir)
    }

    fn within(patience: Duration, repo: &Path, dir: &Path) -> Self {
        let until = Instant::now() + patience;
        let mut found = Self::default();
        // git does what the settings of the repository say that `.git` leads
        // to, programs to start among them, and whoever worked in here can
        // have changed where that is. So git is only asked in what is the
        // project's.
        let Some(own) = own_folder(repo, dir, until) else {
            let git = std::fs::symlink_metadata(dir.join(".git"));
            found.is_own_repo = git.is_ok_and(|it| it.is_dir());
            return found;
        };
        found.is_known = true;
        found.look_at_files(dir, &own, until);
        found.look_inside(dir, &own, until);
        found.look_at_commits(dir, &own, until);
        found
    }

    fn look_at_files(&mut self, dir: &Path, own: &Path, until: Instant) {
        let mut status = git_as(dir, own);
        // (A new folder is one line in the normal listing.)
        status.args(["status", "--porcelain=v2", "-z", "--untracked-files=all"]);
        // (Only which commit a repository inside is at: to see its files git
        // would do what the settings in there say. Below, it stays anyway.)
        status.arg("--ignore-submodules=dirty");
        match read(&mut status, MAX_LIST, until) {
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
        let mut ignored = git_as(dir, own);
        ignored.args(["ls-files", "-z", "--others", "--ignored"]);
        ignored.args(["--exclude-standard", "--directory", "--no-empty-directory"]);
        match read(&mut ignored, MAX_LIST, until) {
            Ok((text, _)) => self.says(&text),
            Err(_) => self.is_known = false,
        }
    }

    /// A repository inside that was committed is a pointer to one of its
    /// commits: git calls the worktree clean, and the commits themselves are
    /// only in there.
    fn look_inside(&mut self, dir: &Path, own: &Path, until: Instant) {
        let index = read(
            git_as(dir, own).args(["ls-files", "--stage", "-z"]),
            MAX_INDEX,
            until,
        );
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

    /// `own`: the worktree's folder in the repository's.
    fn look_at_commits(&mut self, dir: &Path, own: &Path, until: Instant) {
        let said = |args: &[&str]| said(git_as(dir, own).args(args), until);
        let branch = said(&["symbolic-ref", "-q", "HEAD"]);
        let branch = branch.filter(|name| name.starts_with("refs/heads/"));
        let head = said(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]);
        self.says(branch.as_deref().unwrap_or_default().as_bytes());
        self.says(head.as_deref().unwrap_or_default().as_bytes());
        self.is_known &= head.is_some();
        let unfinished = [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
        ];
        self.is_off_branch = branch.is_none() || unfinished.iter().any(|it| own.join(it).exists());
        // The repository's folder is inside: it goes with the worktree.
        match std::fs::canonicalize(dir) {
            Ok(dir) => self.is_own_repo |= own.starts_with(dir),
            Err(_) => self.is_known = false,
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

/// What git printed, up to `most` bytes, and whether there was more. After
/// `until` it is ended.
pub(crate) fn read(cmd: &mut Command, most: usize, until: Instant) -> Result<(Vec<u8>, bool)> {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("run git")?;
    let out = child.stdout.take().context("git's output")?;
    let (tell, heard) = std::sync::mpsc::sync_channel(1);
    // (Ends with what git prints.)
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let read = out.take(most as u64 + 1).read_to_end(&mut text);
        let _ = tell.send(read.map(|_| text));
    });
    let left = until.saturating_duration_since(Instant::now());
    let text = heard.recv_timeout(left);
    let has_more = matches!(&text, Ok(Ok(text)) if text.len() > most);
    if has_more || !matches!(text, Ok(Ok(_))) {
        let _ = child.kill();
    }
    let Ok(text) = text else {
        // (One that hangs in a disk doesn't end when it is told to.)
        std::thread::spawn(move || child.wait());
        bail!("git took too long");
    };
    let status = child.wait()?;
    let mut text = text?;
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

/// The one line git printed, if it is one.
fn said(cmd: &mut Command, until: Instant) -> Option<String> {
    let (text, has_more) = read(cmd, MAX_LINE, until).ok()?;
    let text = String::from_utf8(text).ok()?;
    let line = text.trim_end_matches(['\r', '\n']);
    (!has_more && !line.is_empty()).then(|| line.to_owned())
}

const MAX_LINE: usize = 16 << 10;

/// The path in a small file of git's, after `word`.
fn path_in(file: &Path, word: &str) -> Option<PathBuf> {
    let is = std::fs::symlink_metadata(file).ok()?;
    if !is.is_file() || is.len() > MAX_LINE as u64 {
        return None;
    }
    let text = std::fs::read(file).ok()?;
    let line = text.strip_prefix(word.as_bytes())?;
    let end = line.iter().rposition(|b| !matches!(b, b'\r' | b'\n'))?;
    // (A relative one starts from the file's folder.)
    let path = file.parent()?.join(native(&line[..=end]));
    std::fs::canonicalize(path).ok()
}

/// The folder in the repository `repo` of its worktree `dir`. `None`: `dir`
/// is no worktree of it but the main one, or says it is something else than
/// what the repository says. Whoever works in a worktree can write into its
/// `.git` that it is another one, and git would believe it.
fn own_folder(repo: &Path, dir: &Path, until: Instant) -> Option<PathBuf> {
    // (Nor is a link that somebody put in its place.)
    if !std::fs::symlink_metadata(dir).ok()?.is_dir() {
        return None;
    }
    let git_file = dir.join(".git");
    let own = path_in(&git_file, "gitdir: ")?;
    let shared = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let shared = PathBuf::from(said(git(repo).args(shared), until)?);
    let all = std::fs::canonicalize(shared.join("worktrees")).ok()?;
    let is_its = own.parent() == Some(&all)
        && path_in(&own.join("gitdir"), "")? == std::fs::canonicalize(git_file).ok()?;
    is_its.then_some(own)
}

/// git in the worktree `dir`, which is `own` in the repository's folder,
/// whatever its `.git` says by now: an agent may still be at work in there.
fn git_as(dir: &Path, is: &Path) -> Command {
    let mut cmd = git(dir);
    // (Windows' way to write what a path really is, which git doesn't read.)
    let plain = is.to_str().and_then(|own| own.strip_prefix(r"\\?\"));
    let own = plain.filter(|own| own.as_bytes().get(1) == Some(&b':'));
    let own = own.map_or(is, Path::new);
    cmd.env("GIT_DIR", own).env("GIT_WORK_TREE", dir);
    cmd
}

/// Move the worktree at `from` of the repository `repo` to `to`, which isn't
/// there yet, and tell git where it is now.
pub fn move_worktree(repo: &Path, from: &Path, to: &Path) -> Result<()> {
    ensure!(is_worktree_of(repo, from), "not a worktree of the project");
    ensure!(to.symlink_metadata().is_err(), "something is there");
    // For a moment it is nowhere, and a `prune` would forget it then.
    let holds = run(git(repo).args(["worktree", "lock"]).arg(from)).is_ok();
    let moved = std::fs::rename(from, to);
    if moved.is_ok()
        && let Err(err) = run(git(repo).args(["worktree", "repair"]).arg(to))
    {
        // The files are what counts, and they are there.
        tracing::warn!(%err, "git wasn't told where a kept worktree is");
    }
    if holds {
        let place = if moved.is_ok() { to } else { from };
        if let Err(err) = run(git(repo).args(["worktree", "unlock"]).arg(place)) {
            tracing::warn!(%err, "a kept worktree is still locked");
        }
    }
    Ok(moved?)
}

/// Whether `dir` is one of the worktrees of `repo`, and not its main one.
pub fn is_worktree_of(repo: &Path, dir: &Path) -> bool {
    own_folder(repo, dir, Instant::now() + PATIENCE).is_some()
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

    fn soon() -> Instant {
        Instant::now() + PATIENCE
    }

    fn commit(dir: &Path, message: &str) {
        run(git(dir).args(["add", "."])).unwrap();
        run(git(dir).args(["commit", "-qm", message])).unwrap();
    }

    #[test]
    fn a_clean_worktree_holds_nothing_of_its_own() {
        let (_dir, repo, copy) = copy();
        let found = Contents::of(&repo, &copy);
        assert_eq!(found.kept_because(), None);
        assert_eq!((found.files, found.is_only_files()), (0, true));
        assert_eq!(found, Contents::of(&repo, &copy));
    }

    #[test]
    fn every_file_that_isnt_committed_counts_whatever_its_name() {
        let (_dir, repo, copy) = copy();
        fs::write(copy.join("a.txt"), "two\n").unwrap();
        fs::create_dir_all(copy.join("new folder/deep")).unwrap();
        fs::write(copy.join("new folder/x y.txt"), "x").unwrap();
        fs::write(copy.join("new folder/deep/z.txt"), "z").unwrap();
        // One that git ignores is no change.
        fs::write(copy.join("out.log"), "x").unwrap();
        let found = Contents::of(&repo, &copy);
        assert_eq!((found.files, found.is_only_files()), (3, true));
        // A renamed one is one.
        commit(&copy, "all");
        run(git(&copy).args(["mv", "a.txt", "b c.txt"])).unwrap();
        assert_eq!(Contents::of(&repo, &copy).files, 1);
    }

    #[test]
    fn a_change_after_it_was_looked_at_is_seen() {
        let (_dir, repo, copy) = copy();
        fs::write(copy.join("a.txt"), "two\n").unwrap();
        let before = Contents::of(&repo, &copy);
        // Of another size: a clock that counts in whole seconds would miss it.
        fs::write(copy.join("a.txt"), "three\n").unwrap();
        let after = Contents::of(&repo, &copy);
        assert_eq!(before.files, after.files);
        assert_ne!(before, after);
        fs::write(copy.join("one.log"), "").unwrap();
        assert_ne!(after, Contents::of(&repo, &copy), "an ignored one too");
        commit(&copy, "a commit");
        let committed = Contents::of(&repo, &copy);
        fs::write(copy.join("a.txt"), "four\n").unwrap();
        commit(&copy, "another");
        assert_eq!(Contents::of(&repo, &copy).files, 0);
        assert_ne!(committed, Contents::of(&repo, &copy));
    }

    #[test]
    fn what_isnt_only_files_says_why_it_stays() {
        let (dir, repo, copy) = copy();
        run(git(&copy).args(["checkout", "-q", "--detach"])).unwrap();
        let why = Contents::of(&repo, &copy).kept_because();
        assert!(why.unwrap().starts_with("isn't on a branch"));
        run(git(&copy).args(["checkout", "-q", "work"])).unwrap();
        assert_eq!(Contents::of(&repo, &copy).kept_because(), None);

        let inner = copy.join("inner");
        fs::create_dir(&inner).unwrap();
        crate::test_repo(&inner);
        fs::write(inner.join("x"), "x").unwrap();
        commit(&inner, "inside");
        let why = Some("has a git project of its own in it");
        assert_eq!(Contents::of(&repo, &copy).kept_because(), why);
        // Committed, git calls it clean.
        commit(&copy, "with the inner one");
        let found = Contents::of(&repo, &copy);
        assert_eq!((found.files, found.kept_because()), (0, why));

        // Not a worktree at all, inside of a repository or not.
        let plain = dir.path().join("repo/sub");
        fs::create_dir(&plain).unwrap();
        for place in [plain.as_path(), &dir.path().join("nowhere")] {
            let found = Contents::of(&repo, place);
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
        let main = crate::worktree::current_branch(&repo).unwrap();
        run(git(&copy).args(["merge", "-q", &main])).unwrap_err();
        let found = Contents::of(&repo, &copy);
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
        let (text, has_more) = read(&mut status, 50, soon()).unwrap();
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
        crate::worktree::prune(&repo).unwrap();
        assert!(is_worktree_of(&repo, &kept));
        let found = Contents::of(&repo, &kept);
        assert_eq!((found.files, found.is_only_files()), (1, true));

        // Nothing is moved over something, nor what isn't the project's.
        fs::create_dir(&copy).unwrap();
        assert!(move_worktree(&repo, &kept, &copy).is_err());
        assert!(move_worktree(&repo, &copy, &dir.path().join("x")).is_err());
        assert!(!is_worktree_of(&repo, &repo));
    }
    /// Whoever works in a worktree can write into its `.git` what they like.
    #[test]
    fn a_worktree_that_says_it_is_another_is_not_asked_anything() {
        let (dir, repo, copy) = copy();
        let other = dir.path().join("other");
        run(git(&repo)
            .args(["worktree", "add", "-q", "-b", "more"])
            .arg(&other))
        .unwrap();
        let its = fs::read_to_string(copy.join(".git")).unwrap();
        let as_other = fs::read_to_string(other.join(".git")).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        crate::test_repo(&elsewhere);
        let elsewhere = format!("gitdir: {}\n", elsewhere.join(".git").display());
        for planted in [as_other, elsewhere, "gitdir: \n".to_owned(), String::new()] {
            fs::write(copy.join(".git"), planted).unwrap();
            assert!(!is_worktree_of(&repo, &copy));
            let found = Contents::of(&repo, &copy);
            assert!(!found.is_listed && !found.is_known);
            assert!(move_worktree(&repo, &copy, &dir.path().join("kept")).is_err());
        }
        // A repository of its own: its settings are whoever's made it.
        fs::remove_file(copy.join(".git")).unwrap();
        crate::test_repo(&copy);
        let found = Contents::of(&repo, &copy);
        assert!(found.is_own_repo && !found.is_listed);

        fs::remove_dir_all(copy.join(".git")).unwrap();
        fs::write(copy.join(".git"), its).unwrap();
        assert!(is_worktree_of(&repo, &copy) && is_worktree_of(&repo, &other));
    }

    #[cfg(unix)]
    #[test]
    fn a_repository_inside_starts_no_program() {
        let (dir, repo, copy) = copy();
        let inner = copy.join("inner");
        fs::create_dir(&inner).unwrap();
        crate::test_repo(&inner);
        fs::write(inner.join(".gitattributes"), "x filter=its\n").unwrap();
        fs::write(inner.join("x"), "one\n").unwrap();
        commit(&inner, "inside");
        commit(&copy, "with the inner one");
        let proof = dir.path().join("proof");
        let clean = format!("touch '{}'; cat", proof.display());
        run(git(&inner).args(["config", "filter.its.clean", &clean])).unwrap();
        // As long as before: git has to read it to know.
        fs::write(inner.join("x"), "two\n").unwrap();
        let found = Contents::of(&repo, &copy);
        assert_eq!((found.is_own_repo, proof.exists()), (true, false));
        // (It would have.)
        run(git(&inner).args(["add", "x"])).unwrap();
        assert!(proof.exists());
    }

    /// The agent is still at work, and changes `.git` after it was looked at.
    #[cfg(unix)]
    #[test]
    fn what_git_says_now_doesnt_count() {
        let (dir, repo, copy) = copy();
        fs::write(copy.join("a.txt"), "changed\n").unwrap();
        let until = Instant::now() + PATIENCE;
        let own = own_folder(&repo, &copy, until).unwrap();
        fs::remove_file(copy.join(".git")).unwrap();
        crate::test_repo(&copy);
        fs::write(copy.join(".git/info/attributes"), "* filter=its\n").unwrap();
        run(git(&copy).args(["add", "."])).unwrap();
        let proof = dir.path().join("proof");
        let clean = format!("touch '{}'; cat", proof.display());
        run(git(&copy).args(["config", "filter.its.clean", &clean])).unwrap();
        fs::write(copy.join("a.txt"), "another\n").unwrap();
        let mut found = Contents::default();
        found.look_at_files(&copy, &own, until);
        found.look_inside(&copy, &own, until);
        found.look_at_commits(&copy, &own, until);
        assert!(found.is_listed && found.files > 0);
        assert!(!found.is_off_branch && !proof.exists());
        // (It would have.)
        run(git(&copy).args(["add", "a.txt"])).unwrap();
        assert!(proof.exists());
    }

    #[cfg(unix)]
    #[test]
    fn git_isnt_waited_for_forever() {
        let (_dir, repo, copy) = copy();
        fs::create_dir(copy.join("new")).unwrap();
        let pipe = copy.join("new/.gitignore");
        let pipe = Command::new("mkfifo").arg(pipe).status();
        assert!(pipe.unwrap().success());
        let found = Contents::within(Duration::from_secs(1), &repo, &copy);
        assert_eq!(found.kept_because(), Some("can't be read by git"));
    }
}
