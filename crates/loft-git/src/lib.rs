// Changed for Aere Agents.
//! Git through the `git` CLI (ADR-0008): checkpoints captured into hidden
//! refs without touching the user's index or branches, and diffs between
//! them. All functions are blocking; call them from `spawn_blocking`.

use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub mod contents;
mod limit;
pub use limit::TookTooLong;
mod ours;
mod program;
pub mod worktree;

pub use ours::{Driver, Lets, fill_in, for_another, has_filtered_files, let_run, programs};
use ours::{git, git_asked, git_files, git_index, git_paths, git_paths_files};
pub use program::{needs_tools, program_in};

pub const REF_PREFIX: &str = "refs/aere-agents/checkpoints";

/// The empty tree object, used as the base when a repo has no commits.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

fn run(cmd: &mut Command) -> Result<String> {
    let out = limit::output(cmd, None)?;
    checked(cmd, out)
}

/// What git printed, or why it failed.
fn checked(cmd: &Command, out: std::process::Output) -> Result<String> {
    if !out.status.success() {
        // Some failures (`commit` with nothing to commit) explain on stdout.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let why = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        // (Without the settings that `ours.rs` tells every one of them.)
        let mut args: Vec<_> = cmd.get_args().collect();
        while args.first().is_some_and(|arg| *arg == "-c") {
            args.drain(..args.len().min(2));
        }
        bail!("git {args:?} failed: {why}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// [`run`] with `input` on git's stdin.
fn run_with_input(cmd: &mut Command, input: &[u8]) -> Result<String> {
    let out = limit::output(cmd, Some(input))?;
    checked(cmd, out)
}

/// Whether git could have something of `dir`. Without a `.git` there is nothing
/// to ask it, which may not be installed.
fn may_have_git(dir: &Path) -> bool {
    let has = |dir: &Path| (dir.ancestors()).any(|d| d.join(".git").symlink_metadata().is_ok());
    // (Behind a link git looks where that leads.)
    has(dir) || dir.canonicalize().is_ok_and(|real| has(&real))
}

/// Root of the work tree containing `dir`, if it is inside a git repo.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    if !may_have_git(dir) {
        return None;
    }
    let out = run(git(dir).args(["rev-parse", "--show-toplevel"])).ok()?;
    let root = out.trim();
    (!root.is_empty()).then(|| PathBuf::from(root))
}

/// What git has of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Versions {
    /// It is in no git project.
    NoGit,
    /// It is, and nothing was ever committed there.
    Nothing,
    /// There is something that a worktree could start from.
    Some,
}

/// What git has of `dir`. An error says that git couldn't tell (a drive that
/// answers badly, a folder that belongs to somebody else): that is neither.
pub fn versions(dir: &Path) -> Result<Versions> {
    if !may_have_git(dir) {
        return Ok(Versions::NoGit);
    }
    match run(git(dir).args(["rev-parse", "--show-toplevel"])) {
        Ok(_) => {}
        Err(err) => {
            let why = err.to_string();
            let is_none = why.contains("not a git repository") || why.contains("in a work tree");
            return if is_none {
                Ok(Versions::NoGit)
            } else {
                Err(err)
            };
        }
    }
    if head(dir).is_some() {
        return Ok(Versions::Some);
    }
    let any = run(git(dir).args(["rev-list", "--all", "-n", "1"]))?;
    Ok(match any.trim() {
        "" => Versions::Nothing,
        _ => Versions::Some,
    })
}

/// Whether there is something that a worktree could start from.
pub fn has_commits(dir: &Path) -> bool {
    head(dir).is_some()
}

fn head(dir: &Path) -> Option<String> {
    run(git(dir).args(["rev-parse", "--verify", "-q", "HEAD"]))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Write the current work tree (tracked + untracked, honoring .gitignore)
/// as a tree object via a temporary index. Returns the tree id.
///
/// Files with a filter that may not run are left out: in the tree they are as
/// in `HEAD`.
pub fn snapshot_tree(dir: &Path) -> Result<String> {
    Ok(snapshot(dir)?.tree)
}

struct Snapshot {
    tree: String,
    /// What it was made on.
    head: Option<String>,
    /// The filters whose files are left out.
    without: Vec<String>,
}

/// Our own index from the last snapshot, in the git directory (each work
/// tree has its own). Only ever a way to read fewer files: deleting it
/// costs one slower snapshot.
const KEPT_INDEX: &str = "aere-agents-index";

/// See [`snapshot_tree`].
///
/// The tree is always `HEAD`'s with everything under `dir` added to it.
/// What that takes is the difference: an index made from `HEAD` alone knows
/// nothing about the files on disk, so git has to read and hash every
/// tracked file to find the ones that changed (seconds in a large
/// repository, before and after every turn and for every look at the
/// changes). An index that has seen the files before only needs their sizes
/// and times. So the index of the last snapshot is kept, and the first one
/// starts from the checkout's own.
fn snapshot(dir: &Path) -> Result<Snapshot> {
    let tmp = own_index(dir)?;
    let git_dir = tmp.parent().context("where git keeps it")?.to_owned();
    let kept = git_dir.join(KEPT_INDEX);
    let head = head(dir);
    // Taken before any file is looked at: see `keep_index`.
    let started = clock_of(&tmp);

    // An index that knows the files: ours from last time (taken, not
    // copied, so two snapshots at once never share one), else the
    // checkout's. Not without commits: there is no tree to start from.
    let known = head.is_some()
        && started.is_some()
        && (std::fs::rename(&kept, &tmp).is_ok() || copy_checkout_index(dir, &git_dir, &tmp));
    let mut tree = if known {
        index_tree(dir, &tmp, Seed::Known)
    } else {
        Err(anyhow::anyhow!("no index to start from"))
    };
    if tree.is_err() {
        // The first time, without commits, or whatever was wrong with the
        // index we had: from `HEAD` alone, as slow as it is sure.
        let _ = std::fs::remove_file(&tmp);
        let seed = if head.is_some() {
            Seed::Head
        } else {
            Seed::Empty
        };
        tree = index_tree(dir, &tmp, seed);
    }
    match (&tree, started) {
        // (One that was told to pass files by isn't for the next time.)
        (Ok((_, without)), Some(started)) if head.is_some() && without.is_empty() => {
            keep_index(&tmp, &kept, started);
        }
        _ => {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    let (tree, without) = tree?;
    Ok(Snapshot {
        tree,
        head,
        without,
    })
}

/// Where an index of our own can be, for a moment.
fn own_index(dir: &Path) -> Result<PathBuf> {
    let git_dir = PathBuf::from(run(git(dir).args(["rev-parse", "--absolute-git-dir"]))?.trim());
    // Snapshots run side by side (a checkpoint, a look at the changes), and
    // the clock alone doesn't tell two of them apart.
    static TAKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(git_dir.join(format!("aere-agents-index-{}-{at}-{n}", std::process::id())))
}

/// What the temporary index holds before the work tree is added to it.
enum Seed {
    /// An index that has seen the work tree: made into `HEAD`'s tree, but
    /// keeping what it knows of the files `HEAD` has unchanged.
    Known,
    /// `HEAD`'s tree, knowing nothing of the files.
    Head,
    /// Nothing (a repository without commits).
    Empty,
}

/// The tree, and the filters whose files are in it as in `HEAD`, if there are
/// any.
fn index_tree(dir: &Path, index: &Path, seed: Seed) -> Result<(String, Vec<String>)> {
    let git = || git_index(dir, index);
    match seed {
        // `-m` with one tree: the index becomes that tree, and an entry
        // that already had the tree's content keeps what it knows of the
        // file. `-i`: the index is not the work tree's, don't compare.
        Seed::Known => run(git().args(["read-tree", "-i", "-m", "HEAD"]))?,
        Seed::Head => run(git().args(["read-tree", "HEAD"]))?,
        Seed::Empty => String::new(),
    };
    let mut add = git_files(dir, Some(index));
    add.args(["add", "-A", "--", "."]);
    let left_out = ours::left_out(&add);
    let mut without = std::collections::BTreeSet::new();
    let mut theirs = || -> Result<Vec<Vec<u8>>> {
        if left_out.is_empty() {
            return Ok(Vec::new());
        }
        let files = limit::output(git().args(["ls-files", "-z"]), Some(b""))?.stdout;
        let found = ours::with_filter(git, &files, &left_out)?;
        without.extend(found.values().cloned());
        Ok(found.into_keys().collect())
    };
    let update = |how: &str, paths: &[Vec<u8>]| {
        if paths.is_empty() {
            return Ok(String::new());
        }
        let mut cmd = git();
        cmd.args(["update-index", how, "-z", "--stdin"]);
        run_with_input(&mut cmd, &paths.join(&0))
    };
    let before = theirs()?;
    update("--assume-unchanged", &before)?;
    run(&mut add)?;
    let before: std::collections::HashSet<_> = before.into_iter().collect();
    let mut new = theirs()?;
    new.retain(|path| !before.contains(path));
    update("--force-remove", &new)?;
    let tree = run(git().arg("write-tree"))?.trim().to_owned();
    Ok((tree, without.into_iter().collect()))
}

/// Start `tmp` as a copy of the checkout's own index, if every entry in it
/// is an ordinary one. Files the user told git to assume unchanged or to
/// skip, and conflicts, are left to the slow way: `git add` would pass the
/// first two by.
fn copy_checkout_index(dir: &Path, git_dir: &Path, tmp: &Path) -> bool {
    let index = git_dir.join("index");
    // Git decides which entries to double-check from the index file's own
    // time (see `keep_index`): the copy has to carry the original's.
    let copied = (|| -> std::io::Result<()> {
        let is = std::fs::symlink_metadata(&index)?;
        if !is.is_file() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let written = is.modified()?;
        std::fs::copy(&index, tmp)?;
        std::fs::File::options()
            .write(true)
            .open(tmp)?
            .set_modified(written)
    })();
    let ordinary = copied.is_ok()
        && run(git(dir).env("GIT_INDEX_FILE", tmp).args(["ls-files", "-v"]))
            .is_ok_and(|entries| entries.lines().all(|entry| entry.starts_with("H ")));
    if !ordinary {
        let _ = std::fs::remove_file(tmp);
    }
    ordinary
}

/// The time by the clock that stamps files where `near` is (on a network
/// volume, not necessarily ours).
fn clock_of(near: &Path) -> Option<std::time::SystemTime> {
    let mut probe = near.as_os_str().to_owned();
    probe.push(".clock");
    let probe = PathBuf::from(probe);
    let time = std::fs::File::create(&probe)
        .and_then(|f| f.metadata())
        .and_then(|m| m.modified());
    let _ = std::fs::remove_file(&probe);
    time.ok()
}

/// Keep `tmp` as the index the next snapshot starts from.
///
/// Git believes an index about a file whose size and times are as the index
/// recorded them, unless the file's time is not before the index's own: such
/// a file may have changed after it was read, within the same tick of the
/// clock, and git reads it again. The index is written when the snapshot
/// ends, so a file changed while the snapshot ran (an agent is at work)
/// would slip through. Dated to before the snapshot began (with room for
/// coarse file times), every file touched since is read again next time.
fn keep_index(tmp: &Path, kept: &Path, started: std::time::SystemTime) {
    let dated = (|| -> std::io::Result<()> {
        let before = started
            .checked_sub(std::time::Duration::from_secs(2))
            .unwrap_or(started);
        std::fs::File::options()
            .write(true)
            .open(tmp)?
            .set_modified(before)?;
        std::fs::rename(tmp, kept)
    })();
    if dated.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
}

/// Capture a checkpoint commit of the work tree under `ref_name`
/// (e.g. `refs/aere-agents/checkpoints/<thread>/<n>`). Returns the commit id.
pub fn checkpoint(dir: &Path, ref_name: &str, message: &str) -> Result<String> {
    let Snapshot {
        tree,
        head,
        without,
    } = snapshot(dir)?;
    let mut message = message.to_owned();
    if !without.is_empty() {
        message.push('\n');
        for name in &without {
            message.push_str(&format!("\n{WITHOUT}{name}"));
        }
    }
    let mut cmd = git(dir);
    cmd.args(["commit-tree", &tree, "-m", &message])
        .env("GIT_AUTHOR_NAME", "Aere Agents")
        .env("GIT_AUTHOR_EMAIL", "checkpoints@aere-agents.local")
        .env("GIT_COMMITTER_NAME", "Aere Agents")
        .env("GIT_COMMITTER_EMAIL", "checkpoints@aere-agents.local");
    if let Some(parent) = &head {
        cmd.args(["-p", parent]);
    }
    let commit = run(&mut cmd)?.trim().to_owned();
    run(git(dir).args(["update-ref", ref_name, &commit]))?;
    Ok(commit)
}

/// In a checkpoint's message: a filter whose files it doesn't have as they were.
const WITHOUT: &str = "Without-filter: ";

/// Make the work tree under `dir` match `commit` again (revert to a
/// checkpoint): files added since are removed, changed or deleted ones are
/// restored. The index and `HEAD` are untouched. Returns the paths changed.
///
/// Files with a filter that may not run, or might not when the checkpoint was
/// made, stay as they are.
///
/// Files are brought back before any is removed: if git can't bring them
/// back, nothing was removed. Stopped half-way, doing it again finishes it.
pub fn restore_worktree(dir: &Path, commit: &str) -> Result<Vec<String>> {
    let Snapshot {
        tree: now,
        mut without,
        ..
    } = snapshot(dir)?;
    let message = run(git(dir).args(["cat-file", "commit", commit]))?;
    let then = message.lines().filter_map(|l| l.strip_prefix(WITHOUT));
    without.extend(then.map(str::to_owned));
    let mut write = git_paths_files(dir);
    without.extend(ours::left_out(&write));
    let out = run(git(dir).args([
        "diff",
        "--no-renames",
        "--relative",
        "--name-status",
        "-z",
        commit,
        &now,
    ]))?;
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    let mut removed = Vec::new();
    let mut restore = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        match status {
            // Added since the checkpoint: delete it.
            "A" => removed.push(path.to_owned()),
            _ => restore.push(path.to_owned()),
        }
    }
    if !without.is_empty() {
        let all: Vec<&str> = (removed.iter().chain(&restore))
            .map(String::as_str)
            .collect();
        let alone = ours::LeftAlone::find(dir, commit, &all, &without)?;
        for paths in [&mut removed, &mut restore] {
            paths.retain(|path| !alone.has(path));
        }
    }
    // A new file named like one to bring back but for its case: on most Macs
    // and on Windows both are one file, so it goes first.
    let back: std::collections::HashSet<String> =
        restore.iter().map(|p: &String| p.to_lowercase()).collect();
    let (first, last): (Vec<_>, Vec<_>) = removed
        .iter()
        .partition(|path| back.contains(&path.to_lowercase()));
    for path in first {
        remove_added(dir, path);
    }
    if !restore.is_empty() {
        // On stdin: a turn can change more files than a command line holds.
        run_with_input(
            write
                .args(["restore", "--worktree", "--source", commit])
                .args(["--pathspec-from-file=-", "--pathspec-file-nul"]),
            restore.join("\0").as_bytes(),
        )?;
    }
    // Not through a link that was brought back in the place of the agent's
    // folder: it leads to files that aren't the agent's.
    let last: Vec<_> = last
        .into_iter()
        .filter(|path| !through_link(dir, path))
        .collect();
    // The person's own file, perhaps, that git only saw because the agent
    // changed the ignore rules. Those are back once the added ones are gone.
    // (Not found: rules that ignored their own file, which no checkpoint has.)
    let (rules, last): (Vec<_>, Vec<_>) = last
        .into_iter()
        .partition(|path| Path::new(path).file_name() == Some(".gitignore".as_ref()));
    for path in rules {
        remove_added(dir, path);
    }
    let ignored = ignored(dir, &last)?;
    for path in &last {
        if !ignored.contains(*path) {
            remove_added(dir, path);
        }
    }
    let mut changed = removed;
    changed.retain(|path| !ignored.contains(path));
    changed.extend(restore);
    changed.sort();
    Ok(changed)
}

/// Those of `paths` that the ignore rules name.
fn ignored(dir: &Path, paths: &[&String]) -> Result<std::collections::HashSet<String>> {
    if paths.is_empty() {
        return Ok(Default::default());
    }
    // `./`: this command knows no literal paths, and a name can begin like a
    // pattern.
    let names: Vec<String> = paths.iter().map(|p| format!("./{p}")).collect();
    let mut cmd = git(dir);
    cmd.args(["check-ignore", "--no-index", "-z", "--stdin"]);
    let out = limit::output(&mut cmd, Some(names.join("\0").as_bytes()))?;
    // 1: none of them.
    if out.status.code() == Some(1) {
        return Ok(Default::default());
    }
    let out = checked(&cmd, out)?;
    Ok(out
        .split_terminator('\0')
        .filter_map(|path| path.strip_prefix("./"))
        .map(str::to_owned)
        .collect())
}

/// Whether one of the folders `path` names below `dir` is a link.
fn through_link(dir: &Path, path: impl AsRef<Path>) -> bool {
    let mut folders = path.as_ref().ancestors().skip(1);
    folders.any(|folder| folder != Path::new("") && dir.join(folder).is_symlink())
}

/// Remove a file the agent added, and the folders it left empty.
fn remove_added(dir: &Path, path: &str) {
    let file = dir.join(path);
    if std::fs::remove_file(&file).is_ok() {
        let mut parent = file.parent();
        while let Some(p) = parent {
            if p == dir || std::fs::remove_dir(p).is_err() {
                break;
            }
            parent = p.parent();
        }
    }
}

/// Delete all checkpoint refs under `prefix` (e.g. when a thread is deleted).
/// Whether the folder `inside` the repository is in `commit`.
pub fn has_folder(dir: &Path, commit: &str, inside: &Path) -> bool {
    if inside.as_os_str().is_empty() {
        return true;
    }
    let Some(inside) = inside.to_str() else {
        return false;
    };
    // (Git's own way to write it, also on Windows.)
    let inside = inside.replace(std::path::MAIN_SEPARATOR, "/");
    let what = format!("{commit}:{inside}");
    run(git(dir).args(["cat-file", "-t", &what])).is_ok_and(|is| is.trim() == "tree")
}

/// Keeps `commit` under `name` too.
pub fn keep_as(dir: &Path, name: &str, commit: &str) -> Result<()> {
    run(git(dir).args(["update-ref", name, commit])).map(drop)
}

pub fn delete_refs(dir: &Path, prefix: &str) -> Result<()> {
    let refs = run(git(dir).args(["for-each-ref", "--format=%(refname)", prefix]))?;
    let mut input = Vec::new();
    for r in refs.lines().filter(|l| !l.is_empty()) {
        input.extend_from_slice(b"delete ");
        input.extend_from_slice(r.as_bytes());
        input.extend_from_slice(b"\0\0");
    }
    if !input.is_empty() {
        run_with_input(git(dir).args(["update-ref", "--stdin", "-z"]), &input)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStat {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Diff {
    pub patch: String,
    pub files: Vec<FileStat>,
}

/// How we ask for diffs: as they are, whatever programs the repository
/// names for showing them.
const DIFF: [&str; 8] = [
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "-M",
    "--relative",
];

fn diff_patch(dir: &Path, from: &str, to: &str) -> Result<String> {
    run(git(dir).args(DIFF).args([from, to, "--"]))
}

/// Diff between two tree-ish ids (commits or trees).
pub fn diff(dir: &Path, from: &str, to: &str) -> Result<Diff> {
    // Side by side: each compares the two trees from scratch.
    let (patch, files) = std::thread::scope(|scope| {
        let patch = scope.spawn(|| diff_patch(dir, from, to));
        let files = diff_stat(dir, from, to);
        (patch.join(), files)
    });
    let patch =
        patch.map_err(|_| anyhow::anyhow!("git diff: the thread running it panicked"))??;
    Ok(Diff {
        patch,
        files: files?,
    })
}

/// Per-file line counts between two tree-ish ids (no patch text).
pub fn diff_stat(dir: &Path, from: &str, to: &str) -> Result<Vec<FileStat>> {
    let numstat = run(git(dir)
        .args(DIFF)
        .args(["--numstat", "-z", from, to, "--"]))?;
    Ok(parse_numstat(&numstat))
}

/// What a turn changed between its two checkpoints, leaving out files that
/// only came in with commits it didn't make (a `git pull` or rebase while
/// it ran). `with_patch: false` skips the patch text.
pub fn turn_diff(dir: &Path, from: &str, to: &str, with_patch: bool) -> Result<Diff> {
    let all = diff_stat(dir, from, to)?;
    if all.is_empty() {
        return Ok(Diff::default());
    }
    // If this can't be worked out, show everything rather than nothing.
    let authored = authored_paths(dir, from, to).unwrap_or_else(|err| {
        tracing::debug!(%err, "authored paths");
        None
    });
    let Some(authored) = authored else {
        let patch = if with_patch {
            diff_patch(dir, from, to)?
        } else {
            String::new()
        };
        return Ok(Diff { patch, files: all });
    };
    let files: Vec<FileStat> = all
        .into_iter()
        .filter(|f| authored.contains(&f.path))
        .collect();
    let mut patch = String::new();
    if with_patch {
        // Only the kept files' patches, a batch of paths at a time.
        for batch in files.chunks(200) {
            let mut cmd = git_paths(dir);
            cmd.args(DIFF)
                .args([from, to, "--"])
                .args(batch.iter().map(|f| &f.path));
            patch.push_str(&run(&mut cmd)?);
        }
    }
    Ok(Diff { patch, files })
}

/// The paths a turn could have written, when `HEAD` moved between its
/// checkpoints (whose parent is the `HEAD` they were taken on); `None` when
/// it didn't, as then every change is the turn's. They are the files
/// uncommitted when it started or ended, those of commits made while it ran
/// and those of commits it dropped; a merge counts only for what it changed
/// beyond a clean merge (conflict fixes).
pub fn authored_paths(
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<Option<std::collections::HashSet<String>>> {
    let heads = run(git(dir).args([
        "log",
        "--no-walk=unsorted",
        "--format=%P %ct",
        &format!("{from}^{{commit}}"),
        &format!("{to}^{{commit}}"),
    ]))?;
    let mut lines = heads.lines();
    let (Some(first), Some(last)) = (lines.next(), lines.next()) else {
        return Ok(None);
    };
    let mut first = first.split(' ');
    let (start_head, started) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let end_head = last.split(' ').next().unwrap_or("");
    if start_head.is_empty() || end_head.is_empty() || start_head == end_head {
        return Ok(None);
    }
    let list = |args: &[&str]| -> Result<Vec<String>> {
        let out = run(git(dir)
            .args(["-c", "log.showSignature=false"])
            .args(args)
            .args([
                "--relative",
                "--name-only",
                "-z",
                "--no-renames",
                "--no-ext-diff",
            ]))?;
        Ok(out
            .split(['\0', '\n'])
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect())
    };
    let since = format!("--since=@{started}");
    let back = format!("{end_head}..{start_head}");
    let forward = format!("{start_head}..{end_head}");
    let queries: [&[&str]; 4] = [
        &["diff", start_head, from],
        &["diff", end_head, to],
        &["log", "--format=", "--diff-merges=remerge", &back],
        &[
            "log",
            "--format=",
            "--diff-merges=remerge",
            &since,
            &forward,
        ],
    ];
    let results: Vec<Result<Vec<String>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = queries
            .into_iter()
            .map(|args| scope.spawn(move || list(args)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .map_err(|_| anyhow::anyhow!("git authored_paths: worker thread panicked"))?
            })
            .collect()
    });
    let mut paths = std::collections::HashSet::new();
    for found in results {
        paths.extend(found?);
    }
    Ok(Some(paths))
}

/// Uncommitted work-tree changes (including untracked files) vs `HEAD`.
pub fn diff_working_tree(dir: &Path) -> Result<Diff> {
    let tree = snapshot_tree(dir)?;
    let base = head(dir).unwrap_or_else(|| EMPTY_TREE.to_owned());
    diff(dir, &base, &tree)
}

/// Diff from a commit to the current work tree.
pub fn diff_to_working_tree(dir: &Path, from: &str) -> Result<Diff> {
    let tree = snapshot_tree(dir)?;
    diff(dir, from, &tree)
}

/// Where the checkout left the remote: the merge base of `HEAD` with its
/// upstream (else `origin/<default branch>`), and that branch's name.
/// Uses the remote-tracking refs as last fetched.
pub fn origin_base(dir: &Path) -> Option<(String, String)> {
    let trimmed = |s: String| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    let upstream = run(git(dir).args([
        "rev-parse",
        "--abbrev-ref",
        "--symbolic-full-name",
        "@{upstream}",
    ]))
    .ok()
    .and_then(trimmed)
    .or_else(|| {
        let name = format!("origin/{}", worktree::default_branch(dir)?);
        run(git(dir).args([
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/{name}"),
        ]))
        .ok()?;
        Some(name)
    })?;
    let there = worktree::full(dir, &upstream).ok()?;
    let base = run(git(dir).args(["merge-base", "HEAD", &there]))
        .ok()
        .and_then(trimmed)?;
    Some((base, upstream))
}

/// Most of one file's changes a patch carries (1 MiB): a generated page, a
/// data dump or a vendored build past it is listed, not shown.
const MAX_FILE_PATCH: usize = 1024 * 1024;
/// Most patch text in one diff (8 MiB).
const MAX_PATCH: usize = 8 * 1024 * 1024;

/// `patch` without the changes of files too large to show (over 1 MiB, or
/// past 8 MiB in all), and those files' paths. Their headers stay, so they
/// are still listed (as an empty file's addition is).
pub fn bound_patch(patch: String) -> (String, Vec<String>) {
    if patch.len() <= MAX_FILE_PATCH {
        return (patch, Vec::new());
    }
    let sections = file_patches(&patch);
    if patch.len() <= MAX_PATCH && !sections.iter().any(|f| f.len() > MAX_FILE_PATCH) {
        return (patch, Vec::new());
    }
    let mut out = String::with_capacity(MAX_PATCH.min(patch.len()));
    let mut omitted = Vec::new();
    for file in sections {
        if file.len() <= MAX_FILE_PATCH && out.len() + file.len() <= MAX_PATCH {
            out.push_str(file);
            continue;
        }
        let mut path = None;
        for line in file.split_inclusive('\n') {
            let bare = line.trim_end_matches(['\n', '\r']);
            // Where the changes start: the `---`/`+++` pair, a hunk, or a
            // binary marker.
            if bare.starts_with("--- ")
                || bare.starts_with("@@")
                || bare.starts_with("Binary files ")
                || bare == "GIT binary patch"
            {
                break;
            }
            if path.is_none()
                && let Some(rest) = bare.strip_prefix("diff --git ")
            {
                path = rest.rsplit_once(" b/").map(|(_, b)| b.to_owned());
            }
            out.push_str(line);
        }
        omitted.push(path.unwrap_or_else(|| "(a file)".to_owned()));
    }
    (out, omitted)
}

/// The per-file sections of a patch (`diff --git …` to the next one).
fn file_patches(patch: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = patch
        .match_indices("diff --git ")
        .map(|(i, _)| i)
        .filter(|&i| i == 0 || patch.as_bytes()[i - 1] == b'\n')
        .collect();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    let ends = starts.iter().skip(1).copied().chain([patch.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| &patch[start..end])
        .filter(|section| !section.is_empty())
        .collect()
}

/// `--numstat -z`: `added TAB removed TAB path NUL`, and for a renamed file
/// an empty path followed by `old NUL new NUL`.
fn parse_numstat(text: &str) -> Vec<FileStat> {
    let mut fields = text.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            break;
        };
        let path = if path.is_empty() {
            fields.nth(1).unwrap_or_default()
        } else {
            path
        };
        files.push(FileStat {
            path: path.to_owned(),
            added: added.parse().unwrap_or(0),
            removed: removed.parse().unwrap_or(0),
            binary: added == "-" && removed == "-",
        });
    }
    files
}

/// An empty repository for a test.
#[cfg(test)]
fn test_repo(dir: &Path) {
    run(git(dir).args(["init", "-q", "-b", "main"])).unwrap();
    for (key, value) in [("user.name", "t"), ("user.email", "t@t")] {
        run(git(dir).args(["config", key, value])).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        test_repo(d);
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        run(git(d).args(["add", "."])).unwrap();
        run(git(d).args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ]))
        .unwrap();
        dir
    }

    #[test]
    fn a_folder_has_versions_or_none_or_git_cant_tell() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(versions(d).unwrap(), Versions::NoGit);
        // Git passes over a folder of that name with nothing in it.
        std::fs::create_dir(d.join(".git")).unwrap();
        assert_eq!(versions(d).unwrap(), Versions::NoGit);
        test_repo(d);
        assert_eq!(versions(d).unwrap(), Versions::Nothing);
        assert_eq!(versions(&d.join(".git")).unwrap(), Versions::NoGit);
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let commit = ["commit", "--allow-empty", "-qm", "init"];
        run(git(d).args(who).args(commit)).unwrap();
        assert_eq!(versions(d).unwrap(), Versions::Some);
        // On a branch without any, there are those of the others.
        run(git(d).args(["checkout", "-q", "--orphan", "new"])).unwrap();
        assert_eq!(versions(d).unwrap(), Versions::Some);
        let inside = d.join("a/b");
        std::fs::create_dir_all(&inside).unwrap();
        assert_eq!(versions(&inside).unwrap(), Versions::Some);
        let broken = tempfile::tempdir().unwrap();
        std::fs::write(broken.path().join(".git"), "no git file").unwrap();
        assert!(versions(broken.path()).is_err());
    }

    #[test]
    fn a_file_too_large_to_show_is_listed_not_sent() {
        let dir = repo();
        let d = dir.path();
        std::fs::write(d.join("a.txt"), "one\nTWO\n").unwrap();
        // A generated page: 2 MiB of text, untracked.
        let line = "<p>".to_owned() + &"x".repeat(1020) + "</p>\n";
        std::fs::write(d.join("big page.htm"), line.repeat(2048)).unwrap();
        std::fs::write(d.join("z.txt"), "last\n").unwrap();
        let whole = diff_working_tree(d).unwrap();
        assert!(whole.patch.len() > 2 * 1024 * 1024);

        let (patch, omitted) = bound_patch(whole.patch.clone());
        assert_eq!(omitted, ["big page.htm"]);
        assert!(patch.len() < 4096, "{} bytes left", patch.len());
        // The others are whole; the big one keeps its header only.
        assert!(patch.contains("+TWO\n") && patch.contains("+last\n"));
        assert!(patch.contains("diff --git a/big page.htm b/big page.htm\nnew file mode"));
        assert!(!patch.contains("<p>") && !patch.contains("+++ b/big page.htm"));

        // Nothing to cut: the patch comes back as it was.
        std::fs::remove_file(d.join("big page.htm")).unwrap();
        let small = diff_working_tree(d).unwrap().patch;
        assert_eq!(bound_patch(small.clone()), (small, vec![]));
    }

    #[test]
    fn origin_base_counts_what_is_not_pushed() {
        let dir = repo();
        let d = dir.path();
        assert_eq!(origin_base(d), None, "no remote yet");
        let branch = head_branch(d);
        let pushed = head(d).unwrap();
        // As if fetched: origin has the first commit, with no upstream set.
        run(git(d).args([
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &pushed,
        ]))
        .unwrap();
        std::fs::write(d.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        commit_all(d, "local", None);
        std::fs::write(d.join("b.txt"), "new\n").unwrap();
        let (base, name) = origin_base(d).unwrap();
        assert_eq!(
            (base.as_str(), name.clone()),
            (pushed.as_str(), format!("origin/{branch}"))
        );
        let diff = diff_to_working_tree(d, &base).unwrap();
        let mut paths: Vec<_> = diff.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            ["a.txt", "b.txt"],
            "the unpushed commit and the uncommitted file"
        );
        // Also with a tag of that name.
        run(git(d).args(["tag", &name, "HEAD"])).unwrap();
        assert_eq!(origin_base(d).unwrap().0, pushed);
        run(git(d).args(["tag", "-d", &name])).unwrap();
        // An upstream wins over origin's default branch.
        run(git(d).args(["update-ref", "refs/remotes/origin/feature", &pushed])).unwrap();
        run(git(d).args(["remote", "add", "origin", "/nonexistent"])).unwrap();
        run(git(d).args(["branch", "-u", "origin/feature"])).unwrap();
        assert_eq!(origin_base(d).unwrap().1, "origin/feature");
    }

    fn head_branch(d: &Path) -> String {
        run(git(d).args(["branch", "--show-current"]))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn commit_all(d: &Path, message: &str, date: Option<&str>) {
        run(git(d).args(["add", "-A"])).unwrap();
        let mut cmd = git(d);
        cmd.args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            message,
        ]);
        if let Some(date) = date {
            cmd.env("GIT_COMMITTER_DATE", date)
                .env("GIT_AUTHOR_DATE", date);
        }
        run(&mut cmd).unwrap();
    }

    #[test]
    fn a_pull_during_a_turn_is_not_the_turns_work() {
        let dir = repo();
        let d = dir.path();
        // Upstream work made before the turn, on another branch.
        run(git(d).args(["checkout", "-qb", "upstream"])).unwrap();
        std::fs::write(d.join("pulled.txt"), "from upstream\n").unwrap();
        commit_all(d, "upstream", Some("2020-01-01T00:00:00Z"));
        run(git(d).args(["checkout", "-q", "-"])).unwrap();

        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        // The agent edits a file, commits another, and pulls.
        std::fs::write(d.join("committed.txt"), "agent\n").unwrap();
        commit_all(d, "agent", None);
        run(git(d).args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "merge",
            "-q",
            "--no-edit",
            "upstream",
        ]))
        .unwrap();
        std::fs::write(d.join("a.txt"), "edited\n").unwrap();
        let after = checkpoint(d, "refs/aere-agents/checkpoints/t/1-after", "after").unwrap();

        let all: Vec<_> = diff_stat(d, &before, &after)
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(all, vec!["a.txt", "committed.txt", "pulled.txt"]);
        let turn = turn_diff(d, &before, &after, true).unwrap();
        let kept: Vec<_> = turn.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(kept, vec!["a.txt", "committed.txt"]);
        assert!(turn.patch.contains("+edited") && !turn.patch.contains("pulled"));

        // HEAD didn't move: everything is the turn's.
        let later = checkpoint(d, "refs/aere-agents/checkpoints/t/2-before", "before").unwrap();
        std::fs::write(d.join("pulled.txt"), "changed by the agent\n").unwrap();
        let end = checkpoint(d, "refs/aere-agents/checkpoints/t/2-after", "after").unwrap();
        assert_eq!(authored_paths(d, &later, &end).unwrap(), None);
        assert_eq!(turn_diff(d, &later, &end, false).unwrap().files.len(), 1);
    }

    #[test]
    fn restore_worktree_to_checkpoint() {
        let dir = repo();
        let d = dir.path();
        std::fs::write(d.join("keep.txt"), "user's untracked file\n").unwrap();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        // The agent edits, deletes and creates files.
        std::fs::write(d.join("a.txt"), "changed\n").unwrap();
        std::fs::remove_file(d.join("keep.txt")).unwrap();
        std::fs::create_dir_all(d.join("src/new")).unwrap();
        std::fs::write(d.join("src/new/mod.rs"), "x").unwrap();
        let index_before = run(git(d).args(["diff", "--cached", "--name-only"])).unwrap();
        let changed = restore_worktree(d, &before).unwrap();
        assert_eq!(changed, vec!["a.txt", "keep.txt", "src/new/mod.rs"]);
        assert_eq!(
            std::fs::read_to_string(d.join("a.txt")).unwrap(),
            "one\ntwo\n"
        );
        assert_eq!(
            std::fs::read_to_string(d.join("keep.txt")).unwrap(),
            "user's untracked file\n"
        );
        assert!(!d.join("src").exists(), "empty dirs removed");
        assert_eq!(
            run(git(d).args(["diff", "--cached", "--name-only"])).unwrap(),
            index_before
        );
        assert!(
            restore_worktree(d, &before).unwrap().is_empty(),
            "idempotent"
        );
    }

    /// A file at a name in the way, and a folder at a file's.
    #[test]
    fn restoring_changes_files_into_folders_and_back() {
        let dir = repo();
        let d = dir.path();
        std::fs::create_dir(d.join("was-folder")).unwrap();
        std::fs::write(d.join("was-folder/x"), "x").unwrap();
        std::fs::write(d.join("was-file"), "f").unwrap();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        std::fs::remove_dir_all(d.join("was-folder")).unwrap();
        std::fs::write(d.join("was-folder"), "now a file").unwrap();
        std::fs::remove_file(d.join("was-file")).unwrap();
        std::fs::create_dir(d.join("was-file")).unwrap();
        std::fs::write(d.join("was-file/y"), "y").unwrap();
        restore_worktree(d, &before).unwrap();
        assert_eq!(std::fs::read(d.join("was-folder/x")).unwrap(), b"x");
        assert_eq!(std::fs::read(d.join("was-file")).unwrap(), b"f");
        assert!(restore_worktree(d, &before).unwrap().is_empty());
    }

    /// (On every system: an empty setting isn't one that is missing.)
    #[test]
    fn a_repositorys_own_programs_are_set_to_nothing() {
        let dir = repo();
        let d = dir.path();
        for (key, value) in [
            ("filter.its.clean", "exit 1"),
            ("filter.its.required", "true"),
            ("credential.helper", "!exit 1"),
        ] {
            run(git(d).args(["config", key, value])).unwrap();
        }
        std::fs::write(d.join(".gitattributes"), "a.txt filter=its\n").unwrap();
        std::fs::write(d.join("a.txt"), "changed\n").unwrap();
        let names = |files: Vec<FileStat>| files.into_iter().map(|f| f.path).collect::<Vec<_>>();
        let changed = diff_working_tree(d).unwrap();
        assert_eq!(names(changed.files), [".gitattributes"]);
        let set = |key: &str| run(git(d).args(["config", "--get", key])).unwrap();
        assert_eq!(set("credential.helper").trim(), "");
        let _lets = programs(d).unwrap()[0].let_run();
        assert!(diff_working_tree(d).is_err(), "it fails, as it says");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_into_a_repository_is_in_it() {
        let (dir, links) = (repo(), tempfile::tempdir().unwrap());
        let inside = dir.path().join("src");
        std::fs::create_dir(&inside).unwrap();
        let link = links.path().join("link");
        std::os::unix::fs::symlink(&inside, &link).unwrap();
        assert!(repo_root(links.path()).is_none());
        for folder in [&inside, &link] {
            let root = repo_root(folder).unwrap();
            assert_eq!(root.canonicalize().ok(), dir.path().canonicalize().ok());
        }
    }

    /// The agent made a folder where the checkpoint has a link. Brought back,
    /// the link leads to files that were never the agent's.
    #[cfg(unix)]
    #[test]
    fn restoring_a_link_leaves_what_it_leads_to() {
        use std::os::unix::fs::symlink;
        let dir = repo();
        let d = dir.path();
        let outside = tempfile::tempdir().unwrap();
        for folder in [outside.path().to_path_buf(), d.join("src")] {
            std::fs::create_dir_all(folder.join("sub")).unwrap();
            std::fs::write(folder.join("sub/mine"), "mine").unwrap();
        }
        symlink(outside.path(), d.join("out")).unwrap();
        symlink("src", d.join("in")).unwrap();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        for link in ["out", "in"] {
            std::fs::remove_file(d.join(link)).unwrap();
            std::fs::create_dir_all(d.join(link).join("sub")).unwrap();
            std::fs::write(d.join(link).join("sub/mine"), "the agent's").unwrap();
        }
        restore_worktree(d, &before).unwrap();
        assert!(d.join("out").is_symlink() && d.join("in").is_symlink());
        for folder in [outside.path().to_path_buf(), d.join("src")] {
            assert_eq!(std::fs::read(folder.join("sub/mine")).unwrap(), b"mine");
        }
    }

    /// A file only the ignore rules kept out of the checkpoint isn't new.
    #[test]
    fn restoring_the_ignore_rules_keeps_what_they_name() {
        let dir = repo();
        let d = dir.path();
        std::fs::write(d.join(".gitignore"), "/.env\n").unwrap();
        std::fs::write(d.join(".env"), "KEY=1\n").unwrap();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        std::fs::write(d.join(".gitignore"), "").unwrap();
        std::fs::write(d.join("new.txt"), "").unwrap();
        let changed = restore_worktree(d, &before).unwrap();
        assert_eq!(changed, [".gitignore", "new.txt"]);
        assert!(d.join(".env").exists());
        assert!(!d.join("new.txt").exists());

        // Or by rules of its own, over those there are.
        std::fs::create_dir(d.join("sub")).unwrap();
        std::fs::write(d.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(d.join("sub/.env"), "KEY=2\n").unwrap();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/2-before", "before").unwrap();
        std::fs::write(d.join("sub/.gitignore"), "!.env\n").unwrap();
        let mut added = vec!["sub/.gitignore"];
        if cfg!(unix) {
            // Patterns to git, but only names.
            added.extend([":!x", ":/y"]);
            for name in &added[1..] {
                std::fs::create_dir_all(d.join(name).parent().unwrap()).unwrap();
                std::fs::write(d.join(name), "").unwrap();
            }
            added.sort();
        }
        assert_eq!(restore_worktree(d, &before).unwrap(), added);
        assert!(d.join("sub/.env").exists());
        assert!(added.iter().all(|name| !d.join(name).exists()));
    }

    /// Checkpoints, undoing and showing changes run nothing that the
    /// repository names.
    #[cfg(unix)]
    #[test]
    fn looking_at_a_repository_runs_none_of_its_programs() {
        let dir = repo();
        let d = dir.path();
        let ran = d.join(".git/ran");
        // Written by another process: one that a test beside this starts at
        // the same moment would have the file open, and it couldn't be run.
        let mut write = Command::new("/bin/sh");
        write.current_dir(d.join(".git")).args([
            "-ec",
            "printf '#!/bin/sh\\necho \"$0\" >> \"%s\"\\n' \"$PWD/ran\" > program
             chmod +x program
             mkdir -p hooks
             for hook in post-checkout post-index-change reference-transaction
             do cp program hooks/$hook; done",
        ]);
        run(&mut write).unwrap();
        let program = d.join(".git/program");
        let program = program.to_str().unwrap();
        for key in ["core.fsmonitor", "diff.x.textconv", "diff.external"] {
            run(git(d).args(["config", key, program])).unwrap();
        }
        std::fs::write(d.join(".gitattributes"), "*.txt diff=x\n").unwrap();
        // Ours is what keeps them from running: git alone does.
        let mut plain = Command::new("git");
        ours::only_the_repositorys_settings(&mut plain);
        run(plain.current_dir(d).args(["add", "-A"])).unwrap();
        assert!(ran.exists());
        std::fs::remove_file(&ran).unwrap();

        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1", "before").unwrap();
        std::fs::write(d.join("a.txt"), "changed\n").unwrap();
        let after = checkpoint(d, "refs/aere-agents/checkpoints/t/2", "after").unwrap();
        diff_working_tree(d).unwrap();
        turn_diff(d, &before, &after, true).unwrap();
        restore_worktree(d, &before).unwrap();
        delete_refs(d, "refs/aere-agents/checkpoints/t").unwrap();
        assert!(!ran.exists(), "{:?}", std::fs::read_to_string(&ran));
    }

    /// The list of changed files says each one's own name, or the wrong file
    /// is shown, or none.
    #[test]
    fn changed_files_are_listed_by_their_own_names() {
        let dir = repo();
        let d = dir.path();
        std::fs::create_dir(d.join("src")).unwrap();
        std::fs::write(d.join("src/old.txt"), "a\nb\nc\nd\n").unwrap();
        commit_all(d, "files", None);
        std::fs::rename(d.join("src/old.txt"), d.join("src/new.txt")).unwrap();
        let mut names = vec!["src/new.txt", "ä.sh"];
        if cfg!(unix) {
            names.extend(["x => a.txt", "{b => c}", "tab\there"]);
        }
        for name in &names[1..] {
            std::fs::write(d.join(name), "1\n").unwrap();
        }
        names.sort();
        let files = diff_working_tree(d).unwrap().files;
        let mut listed: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        listed.sort();
        assert_eq!(listed, names);
        let count = |name| {
            let f = files.iter().find(|f| f.path == name).unwrap();
            (f.added, f.removed, f.binary)
        };
        assert_eq!(count("src/new.txt"), (0, 0, false));
        assert_eq!(count("ä.sh"), (1, 0, false));

        // Also when something was committed during the turn.
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1", "before").unwrap();
        std::fs::write(d.join("other"), "").unwrap();
        run(git(d).args(["add", "other"])).unwrap();
        run(git(d).args(["commit", "-qm", "other"])).unwrap();
        std::fs::write(d.join("ä.sh"), "2\n").unwrap();
        let after = checkpoint(d, "refs/aere-agents/checkpoints/t/2", "after").unwrap();
        let turn = turn_diff(d, &before, &after, true).unwrap();
        let listed: Vec<_> = turn.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(listed, ["other", "ä.sh"]);
        assert!(turn.patch.contains("+++ b/ä.sh\n"), "{}", turn.patch);
    }

    /// The agent renamed a file only by its case. Where that is the same
    /// file, the old one must not be brought back and then removed.
    #[test]
    fn restoring_a_name_of_another_case_keeps_the_file() {
        let dir = repo();
        let d = dir.path();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        std::fs::rename(d.join("a.txt"), d.join("A.txt")).unwrap();
        // Git keeps the old name on such a disk unless it is told.
        run(git(d).args(["rm", "-q", "--cached", "a.txt"])).unwrap();
        commit_all(d, "renamed", None);
        restore_worktree(d, &before).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.join("a.txt")).unwrap(),
            "one\ntwo\n"
        );
        let names: Vec<_> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n != ".git")
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    /// Git can't bring the old file back (its content is gone from the
    /// repository): the agent's files are all still there.
    #[test]
    fn a_restore_that_fails_removes_nothing() {
        let dir = repo();
        let d = dir.path();
        std::fs::write(d.join("old.txt"), "only in the checkpoint\n").unwrap();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        let blob = run(git(d).args(["rev-parse", &format!("{before}:old.txt")])).unwrap();
        let (folder, rest) = blob.trim().split_at(2);
        let object = git_dir(d).join("objects").join(folder).join(rest);
        std::fs::write(d.join("old.txt"), "changed\n").unwrap();
        std::fs::write(d.join("new.txt"), "the agent's\n").unwrap();
        // Objects are read-only, which Windows takes for the file's removal.
        std::fs::rename(&object, d.join(".git/taken-away")).unwrap();
        assert!(restore_worktree(d, &before).is_err());
        assert!(d.join("new.txt").exists());
    }

    #[test]
    fn more_files_than_a_command_line_holds_are_restored() {
        let dir = repo();
        let d = dir.path();
        // Over 2 MiB of names, more than Linux takes. A Mac takes 1 MiB (and
        // paths of 1 KiB), Windows 32 KiB (and no long paths).
        let (folder, count) = if cfg!(windows) {
            (d.join("n".repeat(150)), 300)
        } else {
            let deep = "n".repeat(240);
            (d.join(&deep).join(&deep).join(&deep), 3_000)
        };
        std::fs::create_dir_all(&folder).unwrap();
        let name = |i: usize| folder.join(format!("file-{i}"));
        for i in 0..count {
            std::fs::write(name(i), "").unwrap();
        }
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1-before", "before").unwrap();
        for i in 0..count {
            std::fs::remove_file(name(i)).unwrap();
        }
        assert_eq!(restore_worktree(d, &before).unwrap().len(), count);
        assert!((0..count).all(|i| name(i).exists()));
    }

    #[test]
    fn checkpoints_and_diffs_without_touching_index() {
        let dir = repo();
        let d = dir.path();
        let before = checkpoint(d, "refs/aere-agents/checkpoints/t/1", "before").unwrap();
        std::fs::write(d.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::write(d.join("new.txt"), "hello\n").unwrap();
        std::fs::write(d.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(d.join("ignored.log"), "x\n").unwrap();
        let after = checkpoint(d, "refs/aere-agents/checkpoints/t/2", "after").unwrap();

        let diff = diff(d, &before, &after).unwrap();
        let paths: Vec<_> = diff.files.iter().map(|f| f.path.as_str()).collect();
        assert!(
            paths.contains(&"a.txt") && paths.contains(&"new.txt"),
            "{paths:?}"
        );
        assert!(!paths.contains(&"ignored.log"));
        let a = diff.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!((a.added, a.removed), (2, 1));
        assert!(diff.patch.contains("+TWO"));

        // The user's index is untouched: nothing staged.
        let staged = run(git(d).args(["diff", "--cached", "--name-only"])).unwrap();
        assert!(staged.trim().is_empty(), "{staged}");

        let wt = diff_working_tree(d).unwrap();
        assert_eq!(wt.files.len(), 3); // a.txt, new.txt, .gitignore

        delete_refs(d, "refs/aere-agents/checkpoints/t").unwrap();
        let left = run(git(d).args(["for-each-ref", REF_PREFIX])).unwrap();
        assert!(left.trim().is_empty());
    }

    /// The tree a snapshot has to come to: from `HEAD` alone, with every
    /// file read (how all snapshots were once made).
    fn slow_tree(d: &Path) -> String {
        let index = git_dir(d).join("slow-index");
        let tree = index_tree(d, &index, Seed::Head).unwrap();
        std::fs::remove_file(&index).unwrap();
        tree.0
    }

    fn git_dir(d: &Path) -> PathBuf {
        PathBuf::from(
            run(git(d).args(["rev-parse", "--absolute-git-dir"]))
                .unwrap()
                .trim(),
        )
    }

    #[test]
    fn a_snapshot_from_a_kept_index_is_the_tree_of_one_that_reads_every_file() {
        let dir = repo();
        let d = dir.path();
        std::fs::write(d.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(d.join("untracked.txt"), "new\n").unwrap();
        std::fs::write(d.join("ignored.log"), "x\n").unwrap();

        // The first starts from the checkout's index, the rest from ours.
        let kept = git_dir(d).join(KEPT_INDEX);
        assert!(!kept.exists());
        assert_eq!(snapshot_tree(d).unwrap(), slow_tree(d));
        assert!(kept.exists(), "kept for the next snapshot");
        assert_eq!(snapshot_tree(d).unwrap(), slow_tree(d));

        // An edit, a new file in a new folder, a deletion.
        std::fs::write(d.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::create_dir_all(d.join("src/deep")).unwrap();
        std::fs::write(d.join("src/deep/mod.rs"), "x").unwrap();
        std::fs::remove_file(d.join("untracked.txt")).unwrap();
        let edited = snapshot_tree(d).unwrap();
        assert_eq!(edited, slow_tree(d));

        // `HEAD` moves (the kept index was made on the old one), with work
        // on top of it.
        commit_all(d, "more", None);
        assert_eq!(snapshot_tree(d).unwrap(), edited, "committed, not changed");
        std::fs::write(d.join("src/deep/mod.rs"), "y").unwrap();
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        assert_eq!(snapshot_tree(d).unwrap(), slow_tree(d));

        // And back to an older commit, with what that leaves staged.
        run(git(d).args(["checkout", "-q", "HEAD~1", "--", "."])).unwrap();
        run(git(d).args(["reset", "-q", "--soft", "HEAD~1"])).unwrap();
        let staged = || run(git(d).args(["diff", "--cached", "--raw"])).unwrap();
        let staged_before = staged();
        assert!(!staged_before.is_empty());
        assert_eq!(snapshot_tree(d).unwrap(), slow_tree(d));
        // The user's own index was read, never written.
        assert_eq!(staged(), staged_before);
        // Nothing of ours is left behind but the kept index.
        let ours: Vec<String> = std::fs::read_dir(git_dir(d))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("aere-agents-index"))
            .collect();
        assert_eq!(ours, [KEPT_INDEX]);
    }

    #[test]
    fn a_kept_index_is_dated_before_its_snapshot_began() {
        let dir = repo();
        let d = dir.path();
        let before = std::time::SystemTime::now();
        snapshot_tree(d).unwrap();
        let dated = std::fs::metadata(git_dir(d).join(KEPT_INDEX))
            .unwrap()
            .modified()
            .unwrap();
        assert!(dated < before, "{dated:?} is not before {before:?}");
    }

    /// What an index can't see by a file's size and times: a change that
    /// leaves both as they were (in life: a second write within the same
    /// tick of the clock as the one the index saw).
    #[test]
    fn a_change_that_keeps_size_and_time_is_still_seen() {
        let dir = repo();
        let d = dir.path();
        // Without this git would notice by the inode's change time, which
        // can't be put back.
        run(git(d).args(["config", "core.trustctime", "false"])).unwrap();
        let file = d.join("a.txt");
        let set_time = |to: std::time::SystemTime| {
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(to)
                .unwrap();
        };
        let touched = std::time::SystemTime::now();
        set_time(touched);
        let first = snapshot_tree(d).unwrap();
        let second = snapshot_tree(d).unwrap();
        assert_eq!(first, second);
        if touched
            .elapsed()
            .is_ok_and(|waited| waited.as_millis() > 1500)
        {
            // The machine stalled: the file is no longer "just written" as
            // the snapshots saw it, and the rest would test nothing.
            return;
        }
        std::fs::write(&file, "ONE\ntwo\n").unwrap();
        set_time(touched);
        let third = snapshot_tree(d).unwrap();
        assert_ne!(third, second, "the rewrite was missed");
        assert_eq!(third, slow_tree(d));
    }

    #[test]
    fn a_file_git_was_told_to_assume_unchanged_is_still_captured() {
        let dir = repo();
        let d = dir.path();
        run(git(d).args(["update-index", "--assume-unchanged", "a.txt"])).unwrap();
        std::fs::write(d.join("a.txt"), "changed all the same\n").unwrap();
        // Twice: from the checkout's index (which says to pass the file
        // by), then from what the first left.
        for _ in 0..2 {
            let wt = diff_working_tree(d).unwrap();
            assert_eq!(wt.files.len(), 1, "{:?}", wt.files);
            assert!(wt.patch.contains("+changed all the same"));
        }
    }

    #[test]
    fn snapshots_at_the_same_time_each_get_the_tree() {
        let dir = repo();
        let d = dir.path();
        for i in 0..40 {
            std::fs::write(d.join(format!("f{i}.txt")), format!("{i}\n")).unwrap();
        }
        let expected = snapshot_tree(d).unwrap();
        let trees: Vec<String> = std::thread::scope(|scope| {
            let running: Vec<_> = (0..6)
                .map(|_| scope.spawn(|| snapshot_tree(d).unwrap()))
                .collect();
            running.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(trees.iter().all(|t| *t == expected), "{trees:?}");
    }

    #[test]
    fn a_linked_work_tree_keeps_an_index_of_its_own() {
        let dir = repo();
        let d = dir.path();
        let linked = tempfile::tempdir().unwrap();
        let w = linked.path().join("w");
        run(git(d).args(["worktree", "add", "-q", "--detach"]).arg(&w)).unwrap();
        std::fs::write(w.join("a.txt"), "theirs\n").unwrap();
        std::fs::write(w.join("new.txt"), "n\n").unwrap();
        let main = snapshot_tree(d).unwrap();
        let theirs = snapshot_tree(&w).unwrap();
        assert_ne!(main, theirs);
        assert_eq!(theirs, slow_tree(&w));
        std::fs::write(w.join("new.txt"), "m\n").unwrap();
        assert_eq!(snapshot_tree(&w).unwrap(), slow_tree(&w));
        assert!(git_dir(&w).join(KEPT_INDEX).exists());
        assert_ne!(git_dir(&w), git_dir(d));
    }

    #[test]
    fn works_in_repo_without_commits_and_detects_non_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert!(repo_root(dir.path()).is_none());
        test_repo(dir.path());
        std::fs::write(dir.path().join("x"), "1\n").unwrap();
        let wt = diff_working_tree(dir.path()).unwrap();
        assert_eq!(wt.files.len(), 1);
        assert!(repo_root(dir.path()).is_some());
    }
}

/// A new, empty repository at `dir` (created) on branch `main`.
pub fn init_repo(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    run(git(dir).args(["init", "--quiet", "--initial-branch=main"]))?;
    Ok(())
}

/// A README naming the project and, when git knows who's committing, a
/// first commit. Returns whether it committed.
pub fn first_commit(
    dir: &Path,
    name: &str,
    env: &std::collections::HashMap<String, String>,
) -> Result<bool> {
    std::fs::write(dir.join("README.md"), format!("# {name}\n"))
        .with_context(|| format!("write README in {}", dir.display()))?;
    let who = |key: &str| {
        let mut c = git_asked(dir, env);
        c.args(["config", key]);
        run(&mut c).map(|v| !v.trim().is_empty()).unwrap_or(false)
    };
    if !who("user.name") || !who("user.email") {
        return Ok(false);
    }
    ours::add_all(dir, env)?;
    run(git_asked(dir, env).args(["commit", "--quiet", "-m", "Initial commit"]))?;
    Ok(true)
}

/// A private GitHub repository named `name` for the repo at `dir`, added
/// as `origin` (and pushed when it has commits), through `gh`.
pub fn publish_github(
    dir: &Path,
    name: &str,
    push: bool,
    env: &std::collections::HashMap<String, String>,
) -> Result<()> {
    if !which("gh", env) {
        bail!("the GitHub CLI (gh) isn't installed");
    }
    let mut cmd = Command::new("gh");
    cmd.args(["repo", "create", name, "--private", "--source", "."])
        .args(["--remote", "origin"]);
    if push {
        cmd.arg("--push");
    }
    cmd.current_dir(dir)
        .envs(env)
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null());
    let out = cmd.output().context("run gh")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// The GitHub account `gh` is signed in to, if any.
pub fn github_login(env: &std::collections::HashMap<String, String>) -> Option<String> {
    if !which("gh", env) {
        return None;
    }
    let out = Command::new("gh")
        .args(["api", "user", "--jq", ".login"])
        .envs(env)
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let login = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !login.is_empty()).then_some(login)
}

/// Clone `url` into `dest` (which must not exist yet). `env` is the login
/// environment (credentials, SSH agent); GitHub `owner/repo` goes through
/// `gh` when it's installed (private repos), else plain https.
pub fn clone_repo(
    source: &CloneSource,
    dest: &Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<()> {
    if dest.exists() {
        bail!("{} already exists", dest.display());
    }
    if needs_tools() {
        bail!("{}", crate::program::NEEDS_TOOLS);
    }
    let parent = dest.parent().context("no parent folder")?;
    std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let git = || program::git(env.get("PATH").map(String::as_str));
    let mut cmd = match source {
        CloneSource::GitHub(repo) if which("gh", env) => {
            let mut c = Command::new("gh");
            c.args(["repo", "clone", repo]).arg(dest);
            c
        }
        CloneSource::GitHub(repo) => {
            let mut c = git();
            c.args([
                "clone",
                "--quiet",
                "--",
                &format!("https://github.com/{repo}.git"),
            ])
            .arg(dest);
            c
        }
        CloneSource::Url(url) => {
            let mut c = git();
            // `--`: a URL is never read as an option (`--upload-pack=…`).
            c.args(["clone", "--quiet", "--", url]).arg(dest);
            c
        }
    };
    cmd.current_dir(parent)
        .envs(env)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    let out = cmd.output().context("run clone")?;
    if !out.status.success() {
        bail!(
            "clone failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Where to clone from.
pub enum CloneSource {
    Url(String),
    /// `owner/repo`.
    GitHub(String),
}

impl CloneSource {
    /// The folder name a clone gets: the repo's name.
    pub fn name(&self) -> String {
        let s = match self {
            CloneSource::Url(u) | CloneSource::GitHub(u) => u.trim_end_matches('/'),
        };
        let last = s.rsplit(['/', ':']).next().unwrap_or(s);
        last.strip_suffix(".git").unwrap_or(last).to_owned()
    }
}

fn which(bin: &str, env: &std::collections::HashMap<String, String>) -> bool {
    let path = env
        .get("PATH")
        .cloned()
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    std::env::split_paths(&path).any(|d| d.join(bin).is_file())
}

/// Stage a single path (added, modified, or deleted) into the git index.
pub fn stage_file(dir: &Path, rel_path: &str) -> Result<()> {
    // (What is in a folder has filters of its own.)
    let list = [
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    let paths = run(git_paths(dir).args(list).args(["--", rel_path]))?;
    let paths: Vec<&str> = paths.split_terminator('\0').collect();
    ours::can_write(dir, &paths, None)?;
    run(git_paths_files(dir).args(["add", "--", rel_path]))?;
    Ok(())
}

/// Unstage a single path from the git index without modifying the working tree.
pub fn unstage_file(dir: &Path, rel_path: &str) -> Result<()> {
    if head(dir).is_some() {
        run(git_paths(dir).args(["reset", "-q", "HEAD", "--", rel_path]))?;
    } else {
        run(git_paths(dir).args(["rm", "--cached", "-q", "--ignore-unmatch", "--", rel_path]))?;
    }
    Ok(())
}

/// Discard working-tree and staged changes for a single path under `dir`:
/// restores tracked files to `HEAD` and removes newly added / untracked
/// files.
pub fn discard_file(dir: &Path, rel_path: &str) -> Result<()> {
    use std::path::Component;
    let path = Path::new(rel_path);
    let below = path.components().all(|c| matches!(c, Component::Normal(_)));
    if !below || rel_path.is_empty() || in_git_dir(path) {
        bail!("`{rel_path}` is not a file of the project");
    }
    let in_head = head(dir).is_some()
        && run(git_paths(dir).args(["ls-tree", "--name-only", "HEAD", "--", rel_path]))
            .is_ok_and(|out| !out.trim().is_empty());
    if in_head {
        let mut write = git_paths(dir);
        let without = ours::left_out(&write);
        if !without.is_empty() {
            let list = ["ls-tree", "-r", "-z", "--name-only", "HEAD", "--", rel_path];
            let paths = run(git_paths(dir).args(list))?;
            let paths: Vec<&str> = paths.split_terminator('\0').chain([rel_path]).collect();
            ours::LeftAlone::find(dir, "HEAD", &paths, &without)?.allows(&paths)?;
        }
        run(write.args(["checkout", "HEAD", "--", rel_path]))?;
        return Ok(());
    }
    // Staged new file or purely untracked file.
    let full = dir.join(rel_path);
    if let Ok(meta) = std::fs::symlink_metadata(&full) {
        // Where it really is; for a link where the link is, not its target.
        let real = if meta.file_type().is_symlink() {
            full.parent().unwrap_or(dir).canonicalize()
        } else {
            full.canonicalize()
        }
        .with_context(|| format!("find {rel_path}"))?;
        let inside = dir
            .canonicalize()
            .is_ok_and(|dir| real.strip_prefix(dir).is_ok_and(|rel| !in_git_dir(rel)));
        if !inside {
            bail!("path resolves outside repository");
        }
        let _ = run(git_paths(dir).args(["rm", "-f", "--ignore-unmatch", "--", rel_path]));
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&full),
            Ok(_) => std::fs::remove_file(&full),
            // `git rm` did it.
            Err(_) => Ok(()),
        }
        .with_context(|| format!("remove untracked {rel_path}"))?;
    } else {
        let _ = run(git_paths(dir).args(["rm", "-f", "--ignore-unmatch", "--", rel_path]));
    }
    Ok(())
}

/// Whether this path in a work tree is git's own folder or in it.
fn in_git_dir(rel: &Path) -> bool {
    rel.components()
        .any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
}

/// Apply a unified diff patch against the index (`cached`) or working tree,
/// optionally reversed (`reverse`) for hunk-level staging or discarding. Its
/// paths are relative to `dir`, as in the diffs from here.
pub fn apply_patch(dir: &Path, patch: &str, cached: bool, reverse: bool) -> Result<()> {
    let prefix = run(git(dir).args(["rev-parse", "--show-prefix"]))?;
    let root =
        repo_root(dir).with_context(|| format!("{} is not in a git repository", dir.display()))?;
    let prefix = prefix.trim_end_matches('\n');
    let apply = |how: &[&str]| {
        let mut cmd = git_paths(&root);
        cmd.args(["apply", "--unidiff-zero", "--whitespace=nowarn"])
            .args(how);
        if reverse {
            cmd.arg("-R");
        }
        if !prefix.is_empty() {
            cmd.arg(format!("--directory={prefix}"));
        }
        run_with_input(cmd.arg("-"), patch.as_bytes())
    };
    // `--numstat` alone changes nothing.
    let files = parse_numstat(&apply(&["--numstat", "-z"])?);
    let files: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    ours::can_write(&root, &files, None)?;
    apply(if cached { &["--cached"] } else { &[] })?;
    Ok(())
}

#[cfg(test)]
mod source_tests {
    use super::CloneSource;

    #[test]
    fn a_url_is_never_taken_for_an_option() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let url = format!("--upload-pack=touch {}", marker.display());
        let source = CloneSource::Url(url);
        let err = super::clone_repo(&source, &dir.path().join("x"), &Default::default())
            .unwrap_err()
            .to_string();
        assert!(!marker.exists());
        // git looked for a repository by that name.
        assert!(err.contains("clone failed"), "{err}");
        assert!(!err.contains("unknown option"), "{err}");
    }

    #[test]
    fn clone_folders_are_named_after_the_repo() {
        assert_eq!(
            CloneSource::Url("https://github.com/a/b.git".into()).name(),
            "b"
        );
        assert_eq!(
            CloneSource::Url("git@github.com:a/tool.git".into()).name(),
            "tool"
        );
        assert_eq!(
            CloneSource::Url("https://x.org/repo/".into()).name(),
            "repo"
        );
        assert_eq!(
            CloneSource::GitHub("zed-industries/zed".into()).name(),
            "zed"
        );
    }

    #[test]
    fn stage_unstage_and_discard_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        super::test_repo(p);

        std::fs::write(p.join("tracked.txt"), "v1\n").unwrap();
        super::stage_file(p, "tracked.txt").unwrap();
        super::run(super::git(p).args(["commit", "-q", "-m", "init"])).unwrap();

        // Modify tracked file, stage, unstage, then discard.
        std::fs::write(p.join("tracked.txt"), "v2\n").unwrap();
        super::stage_file(p, "tracked.txt").unwrap();
        let staged = super::run(super::git(p).args(["diff", "--cached", "--name-only"])).unwrap();
        assert_eq!(staged.trim(), "tracked.txt");

        super::unstage_file(p, "tracked.txt").unwrap();
        let staged = super::run(super::git(p).args(["diff", "--cached", "--name-only"])).unwrap();
        assert!(staged.trim().is_empty());
        assert_eq!(
            std::fs::read_to_string(p.join("tracked.txt")).unwrap(),
            "v2\n"
        );

        super::discard_file(p, "tracked.txt").unwrap();
        assert_eq!(
            std::fs::read_to_string(p.join("tracked.txt")).unwrap(),
            "v1\n"
        );

        // Untracked file discard deletes it cleanly.
        std::fs::write(p.join("untracked.txt"), "temp\n").unwrap();
        super::discard_file(p, "untracked.txt").unwrap();
        assert!(!p.join("untracked.txt").exists());
    }

    /// Windows has no file of such a name.
    #[cfg(unix)]
    #[test]
    fn a_file_named_like_a_pattern_is_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        super::test_repo(p);
        let git = |args: &[&str]| super::run(super::git(p).args(args)).unwrap();
        let write = |name: &str, text: &str| std::fs::write(p.join(name), text).unwrap();
        let read = |name: &str| std::fs::read_to_string(p.join(name)).unwrap();
        let staged = || git(&["diff", "--cached", "--name-only"]);
        // `[0-9].txt` also means `1.txt` to git, and sorts after it.
        let odd = "[0-9].txt";

        // Without a commit yet.
        write("1.txt", "v1\n");
        write(odd, "v1\n");
        super::stage_file(p, odd).unwrap();
        assert_eq!(staged().trim(), odd);
        super::stage_file(p, "1.txt").unwrap();
        super::unstage_file(p, odd).unwrap();
        assert_eq!(git(&["ls-files"]).trim(), "1.txt");
        super::discard_file(p, odd).unwrap();
        assert!(!p.join(odd).exists() && p.join("1.txt").exists());

        // Both committed, both changed.
        write(odd, "v1\n");
        git(&["add", "-A"]);
        git(&["commit", "-qm", "init"]);
        write("1.txt", "v2\n");
        write(odd, "v2\n");
        git(&["add", "-A"]);
        super::unstage_file(p, odd).unwrap();
        assert_eq!(staged().trim(), "1.txt");
        super::discard_file(p, odd).unwrap();
        assert_eq!((read("1.txt"), read(odd)), ("v2\n".into(), "v1\n".into()));

        // Undone and shown with a commit in between: `:!1.txt` would be all
        // files but that one.
        if cfg!(unix) {
            let not = ":!1.txt";
            write(not, "v1\n");
            write("2.txt", "v1\n");
            let before = super::checkpoint(p, "refs/aere-agents/checkpoints/t/1", "b").unwrap();
            git(&["commit", "-qm", "moved", "--allow-empty"]);
            write(not, "v2\n");
            write("1.txt", "v3\n");
            let after = super::checkpoint(p, "refs/aere-agents/checkpoints/t/2", "a").unwrap();
            let turn = super::turn_diff(p, &before, &after, true).unwrap();
            assert_eq!(turn.files.len(), 2);
            assert!(turn.patch.contains("+v3") && turn.patch.contains(not));
            super::restore_worktree(p, &before).unwrap();
            assert_eq!((read("1.txt"), read(not)), ("v2\n".into(), "v1\n".into()));
        }
    }

    /// A project can be a folder inside a repository: its paths start there.
    #[test]
    fn files_are_those_of_the_folder_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        super::test_repo(top);
        let sub = top.join("sub");
        std::fs::create_dir(&sub).unwrap();
        for folder in [top, &sub] {
            std::fs::write(folder.join("old.txt"), "v1\n").unwrap();
        }
        super::run(super::git(top).args(["add", "-A"])).unwrap();
        super::run(super::git(top).args(["commit", "-qm", "init"])).unwrap();
        for folder in [top, &sub] {
            std::fs::write(folder.join("old.txt"), "v2\n").unwrap();
            std::fs::write(folder.join("new.txt"), "new\n").unwrap();
        }
        let staged = || {
            super::run(super::git(top).args(["diff", "--cached", "--name-only"]))
                .unwrap()
                .trim()
                .to_owned()
        };
        super::stage_file(&sub, "new.txt").unwrap();
        assert_eq!(staged(), "sub/new.txt");
        super::unstage_file(&sub, "new.txt").unwrap();
        assert_eq!(staged(), "");
        // A hunk as the diff of that folder gives it.
        let patch = "--- a/old.txt\n+++ b/old.txt\n@@ -1 +1 @@\n-v1\n+v2\n";
        super::apply_patch(&sub, patch, true, false).unwrap();
        assert_eq!(staged(), "sub/old.txt");
        super::discard_file(&sub, "new.txt").unwrap();
        super::discard_file(&sub, "old.txt").unwrap();
        assert!(!sub.join("new.txt").exists() && top.join("new.txt").exists());
        assert_eq!(std::fs::read(sub.join("old.txt")).unwrap(), b"v1\n");
        assert_eq!(std::fs::read(top.join("old.txt")).unwrap(), b"v2\n");

        // Never the folder itself, above it, or git's own.
        for not in ["", ".", "./", ".git", ".git/config", "sub/../.git", "../x"] {
            super::discard_file(top, not).expect_err(not);
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(".git", top.join("link")).unwrap();
            super::discard_file(top, "link/config").unwrap_err();
        }
        assert!(top.join(".git/config").exists() && top.join("new.txt").exists());
        assert_eq!(std::fs::read(top.join("old.txt")).unwrap(), b"v2\n");
    }

    #[test]
    fn apply_patch_stages_and_discards_single_hunk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        super::test_repo(p);

        let orig = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n";
        std::fs::write(p.join("f.txt"), orig).unwrap();
        super::stage_file(p, "f.txt").unwrap();
        super::run(super::git(p).args(["commit", "-q", "-m", "init"])).unwrap();

        let edited = "L1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nL10\n";
        std::fs::write(p.join("f.txt"), edited).unwrap();

        // Stage only the first hunk.
        let hunk1 = concat!(
            "diff --git a/f.txt b/f.txt\n",
            "--- a/f.txt\n",
            "+++ b/f.txt\n",
            "@@ -1,2 +1,2 @@\n",
            "-l1\n",
            "+L1\n",
            " l2\n",
        );
        super::apply_patch(p, hunk1, true, false).unwrap();
        let cached = super::run(super::git(p).args(["diff", "--cached"])).unwrap();
        assert!(cached.contains("+L1"));
        assert!(!cached.contains("+L10"));

        // Discard only the second hunk in working tree.
        let hunk2 = concat!(
            "diff --git a/f.txt b/f.txt\n",
            "--- a/f.txt\n",
            "+++ b/f.txt\n",
            "@@ -9,2 +9,2 @@\n",
            " l9\n",
            "-l10\n",
            "+L10\n",
        );
        super::apply_patch(p, hunk2, false, true).unwrap();
        let now = std::fs::read_to_string(p.join("f.txt")).unwrap();
        assert!(now.starts_with("L1\n"));
        assert!(now.ends_with("l10\n"));
    }
}
