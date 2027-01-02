// Changed for Aere Agents.
//! Per-thread worktrees (ADR-0008, PLAN §5.2): created on a new
//! `aere/<slug>` branch, removed on archive, squash-merged back.

use super::ours::{self, git, git_asked, git_env, git_files};
use super::run;
use anyhow::{Context as _, Result, bail};
use std::path::Path;

/// Refuses a branch, remote or commit name that git would take for
/// something else: an option, a refspec, a range, a folder or an address.
/// Such names come from requests and from other people's repositories, and
/// git's own rules for a ref's name rule all of them out.
pub fn plain(names: &[&str]) -> Result<()> {
    for name in names {
        let fits = !name.starts_with('-')
            && !name.contains("..")
            && !name.contains("@{")
            && !name.contains(|c: char| c.is_control() || " ~^:?*[\\".contains(c))
            && name
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.'));
        if !fits {
            bail!("`{}` is not a name git can use", name.escape_debug());
        }
    }
    Ok(())
}

/// The checked-out branch, or `None` when HEAD is detached / unborn.
pub fn current_branch(dir: &Path) -> Option<String> {
    // Not `--short`: with a tag of that name it says `heads/main`.
    let head = run(git(dir).args(["symbolic-ref", "-q", "HEAD"])).ok()?;
    Some(head.trim().strip_prefix("refs/heads/")?.to_owned())
}

fn ref_exists(dir: &Path, full: &str) -> bool {
    run(git(dir).args(["show-ref", "--verify", "-q", full])).is_ok()
}

fn branch_exists(dir: &Path, branch: &str) -> bool {
    ref_exists(dir, &format!("refs/heads/{branch}"))
}

/// The full name of `remote`'s `branch`, as last fetched.
pub fn remote_ref(remote: &str, branch: &str) -> String {
    format!("refs/remotes/{remote}/{branch}")
}

/// What git is told for a branch (`main`, `origin/main`): its full name,
/// which no tag or other branch shares. A full name, `HEAD` and a commit's
/// id stay as they are.
pub(crate) fn full(repo: &Path, rev: &str) -> Result<String> {
    plain(&[rev])?;
    let id = matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit());
    if !id && rev != "HEAD" && !rev.starts_with("refs/") {
        for place in ["heads", "remotes"] {
            let full = format!("refs/{place}/{rev}");
            if ref_exists(repo, &full) {
                return Ok(full);
            }
        }
    }
    Ok(rev.to_owned())
}

fn remotes(repo: &Path) -> Vec<String> {
    run(git(repo).arg("remote"))
        .map(|out| out.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// A short, branch-safe slug from free text ("Add a greet() fn!" →
/// "add-a-greet-fn"), at most `max` bytes, cut at a word boundary.
pub fn slugify(text: &str, max: usize) -> String {
    let mut slug = String::new();
    for word in text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let word = word.to_ascii_lowercase();
        let extra = if slug.is_empty() { 0 } else { 1 };
        if slug.len() + extra + word.len() > max {
            if slug.is_empty() {
                slug.push_str(&word[..max.min(word.len())]);
            }
            break;
        }
        if extra == 1 {
            slug.push('-');
        }
        slug.push_str(&word);
    }
    slug
}

/// Remotes that have `branch`, as last fetched (`origin/<branch>` …).
fn remotes_with(repo: &Path, branch: &str) -> Vec<String> {
    let mut remotes = remotes(repo);
    remotes.retain(|r| ref_exists(repo, &remote_ref(r, branch)));
    remotes
}

/// `prefix/<slug>`, suffixed `-2`, `-3`, … if the branch already exists,
/// here or on a remote (pushing a new branch over an old one there would be
/// refused).
pub fn unique_branch(repo: &Path, prefix: &str, slug: &str) -> String {
    let slug = if slug.is_empty() { "thread" } else { slug };
    let mut branch = format!("{prefix}/{slug}");
    let mut n = 2;
    while branch_exists(repo, &branch) || !remotes_with(repo, &branch).is_empty() {
        branch = format!("{prefix}/{slug}-{n}");
        n += 1;
    }
    branch
}

/// `git worktree add -b <branch> <path> <base>`. Without the repository's
/// filters, as long as they may not run: see [`crate::fill_in`].
pub fn add(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    plain(&[branch])?;
    let base = full(repo, base)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // `--no-track`: a branch started from `origin/main` must not push there.
    make(repo, path, &["--no-track", "-b", branch], &base)
}

fn make(repo: &Path, path: &Path, how: &[&str], from: &str) -> Result<()> {
    let mut cmd = git(repo);
    cmd.args(["worktree", "add", "-q", "--no-checkout"])
        .args(how)
        .arg(path)
        .arg(from);
    run(&mut cmd)?;
    ours::check_out(path).inspect_err(|_| {
        let mut cmd = git(repo);
        cmd.args(["worktree", "remove", "--force"]).arg(path);
        if let Err(err) = run(&mut cmd) {
            tracing::warn!(dir = %path.display(), "half a worktree stays: {err:#}");
        }
    })
}

/// A repository's branches, for choosing a worktree's starting point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchList {
    /// Local branch names, most recently committed first.
    pub local: Vec<String>,
    /// `(remote, branch)` remote-tracking branches, most recent first.
    pub remote: Vec<(String, String)>,
    /// The repository's main branch (see [`default_branch`]).
    pub default: Option<String>,
    pub current: Option<String>,
}

pub fn branches(repo: &Path) -> Result<BranchList> {
    let out = run(git(repo).args([
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname)",
        "refs/heads",
        "refs/remotes",
    ]))?;
    let mut list = BranchList::default();
    for line in out.lines() {
        if let Some(name) = line.strip_prefix("refs/heads/") {
            list.local.push(name.to_owned());
        } else if let Some(rest) = line.strip_prefix("refs/remotes/")
            && let Some((remote, name)) = rest.split_once('/')
            && name != "HEAD"
        {
            list.remote.push((remote.to_owned(), name.to_owned()));
        }
    }
    list.current = current_branch(repo);
    list.default = default_branch_with(repo, &list.local, list.current.as_deref());
    Ok(list)
}

/// The main branch: what `origin/HEAD` points at, else a local `main` or
/// `master`, else `init.defaultBranch`, else the checked-out branch.
pub fn default_branch(repo: &Path) -> Option<String> {
    let trimmed = |s: String| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    if let Some(head) = run(git(repo).args(["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"]))
        .ok()
        .and_then(trimmed)
        && let Some(name) = head.strip_prefix("refs/remotes/origin/")
    {
        return Some(name.to_owned());
    }
    for name in ["main", "master"] {
        if branch_exists(repo, name) {
            return Some(name.to_owned());
        }
    }
    run(git(repo).args(["config", "init.defaultBranch"]))
        .ok()
        .and_then(trimmed)
        .filter(|b| branch_exists(repo, b))
        .or_else(|| current_branch(repo))
}

fn default_branch_with(repo: &Path, local: &[String], current: Option<&str>) -> Option<String> {
    let trimmed = |s: String| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    if let Some(head) = run(git(repo).args(["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"]))
        .ok()
        .and_then(trimmed)
        && let Some(name) = head.strip_prefix("refs/remotes/origin/")
    {
        return Some(name.to_owned());
    }
    let has_local = |name: &str| local.iter().any(|b| b == name);
    for name in ["main", "master"] {
        if has_local(name) {
            return Some(name.to_owned());
        }
    }
    run(git(repo).args(["config", "init.defaultBranch"]))
        .ok()
        .and_then(trimmed)
        .filter(|b| has_local(b))
        .or_else(|| current.map(str::to_owned))
}

/// A fetch failed, and git didn't connect as the repository's own settings say.
#[derive(Debug)]
pub struct NotAsSet;

impl std::fmt::Display for NotAsSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("git went without the repository's own settings for connecting")
    }
}

/// `git fetch <remote> <branch>`, so a worktree starts from what the remote
/// has now. `env` is the login environment (credentials, SSH agent). Has
/// [`NotAsSet`] in its error if that may be why.
pub fn fetch(
    repo: &Path,
    remote: &str,
    branch: &str,
    env: &std::collections::HashMap<String, String>,
) -> Result<()> {
    plain(&[remote, branch])?;
    if !ours::has_address(repo, remote) {
        bail!("this repository has no remote named `{remote}`");
    }
    let mut cmd = git_env(repo, env);
    cmd.args([
        "fetch",
        "-q",
        "--no-tags",
        "--no-recurse-submodules",
        remote,
    ])
    .arg(format!("refs/heads/{branch}"));
    let done = run(&mut cmd).map(drop);
    done.map_err(|err| {
        // (Git's words about an address that only a program of its own knows.)
        let is_refused = err.to_string().contains("' not allowed");
        match is_refused || ours::connects_otherwise(repo, env) {
            true => err.context(NotAsSet),
            false => err,
        }
    })
}

/// Whether `rev` names a commit (`main`, `origin/main`, a sha).
pub fn rev_exists(repo: &Path, rev: &str) -> bool {
    tip(repo, rev).is_ok()
}

/// `git worktree add <path> <branch>` for an existing branch (unarchive).
pub fn add_existing(repo: &Path, path: &Path, branch: &str) -> Result<()> {
    plain(&[branch])?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    make(repo, path, &[], branch)
}

/// Whether the folder `dir` of a checkout is really in it: not above it or
/// elsewhere, by its name or by a link on the way.
fn dir_inside(checkout: &Path, dir: &str) -> bool {
    use std::path::Component;
    Path::new(dir)
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && checkout
            .canonicalize()
            .and_then(|root| Ok(checkout.join(dir).canonicalize()?.starts_with(root)))
            .unwrap_or(false)
}

/// Copy untracked files matching `patterns` (paths relative to the repo,
/// `*`/`?` in the last component) from the main checkout into a new
/// worktree — the secrets and local config git doesn't carry. Nothing that
/// is in `closed`, whatever leads there.
pub fn copy_untracked(
    from: &Path,
    to: &Path,
    patterns: &[String],
    closed: Option<&Path>,
) -> Vec<String> {
    let closed = closed.and_then(|c| c.canonicalize().ok());
    let mut copied = Vec::new();
    for pattern in patterns {
        let (dir, name) = match pattern.rsplit_once('/') {
            Some((dir, name)) => (dir, name),
            None => ("", pattern.as_str()),
        };
        if !dir_inside(from, dir) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(from.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            let rel = if dir.is_empty() {
                file.clone()
            } else {
                format!("{dir}/{file}")
            };
            // `symlink_metadata`: a link there that leads nowhere yet counts.
            let is_closed = closed.as_ref().is_some_and(|closed| {
                (entry.path().canonicalize()).map_or(true, |real| real.starts_with(closed))
            });
            if !is_file
                || is_closed
                || !wildcard(name, &file)
                || to.join(&rel).symlink_metadata().is_ok()
            {
                continue;
            }
            // Looked at before the folders are made: one may be a link.
            let there = Path::new(dir)
                .ancestors()
                .find(|p| to.join(p).symlink_metadata().is_ok());
            if !there.is_some_and(|p| dir_inside(to, &p.to_string_lossy())) {
                continue;
            }
            let _ = std::fs::create_dir_all(to.join(dir));
            if std::fs::copy(entry.path(), to.join(&rel)).is_ok() {
                copied.push(rel);
            }
        }
    }
    copied.sort();
    copied.dedup();
    copied
}

/// Top-level `.env*` files (the default `copy` list).
pub fn copy_env_files(from: &Path, to: &Path) -> Vec<String> {
    copy_untracked(from, to, &[".env*".to_owned()], None)
}

/// `*` and `?` glob match on one path component (O(N) iterative, zero allocations).
fn wildcard(pattern: &str, name: &str) -> bool {
    let (mut p, mut n) = (pattern, name);
    let mut star: Option<(&str, &str)> = None;
    loop {
        match (p.chars().next(), n.chars().next()) {
            (Some('*'), _) => {
                p = &p[1..];
                star = Some((p, n));
            }
            (Some('?'), Some(nc)) => {
                p = &p[1..];
                n = &n[nc.len_utf8()..];
            }
            (Some(pc), Some(nc)) if pc == nc => {
                p = &p[pc.len_utf8()..];
                n = &n[nc.len_utf8()..];
            }
            (None, None) => return true,
            _ => {
                let Some((sp, sn)) = star else {
                    return false;
                };
                let Some(nc) = sn.chars().next() else {
                    return false;
                };
                let next_n = &sn[nc.len_utf8()..];
                star = Some((sp, next_n));
                p = sp;
                n = next_n;
            }
        }
    }
}

/// Tracked changes or untracked (non-ignored) files present.
pub fn is_dirty(dir: &Path) -> Result<bool> {
    let out = run(git_files(dir, None).args([
        "status",
        "--porcelain",
        "-z",
        "--untracked-files=normal",
    ]))?;
    Ok(!out.is_empty())
}

/// More of git's list isn't read.
const MAX_STATUS: usize = 4 << 20;

/// The files [`is_dirty`] is about, as git names them. A git that takes longer
/// than `patience` is ended.
pub fn uncommitted(dir: &Path, patience: std::time::Duration) -> Result<Vec<String>> {
    changed(dir, "--untracked-files=normal", patience)
}

fn changed(dir: &Path, untracked: &str, patience: std::time::Duration) -> Result<Vec<String>> {
    let status = ["status", "--porcelain", "-z", untracked];
    let until = std::time::Instant::now() + patience;
    let (out, _) = crate::contents::read(git_files(dir, None).args(status), MAX_STATUS, until)?;
    let out = String::from_utf8_lossy(&out);
    let mut files = Vec::new();
    let mut entries = out.split('\0');
    while let Some(entry) = entries.next() {
        let Some((state, file)) = entry.split_at_checked(3) else {
            continue;
        };
        // A renamed or copied file is followed by its earlier name.
        if state.contains(['R', 'C']) {
            entries.next();
        }
        files.push(file.to_owned());
    }
    Ok(files)
}

/// What `git worktree remove [--force] <path>` does, without waiting for
/// the files to go; the branch is kept. Without `force`, a worktree with
/// changes or untracked files is refused, as git refuses it.
///
/// A worktree can hold gigabytes of build output, and deleting them takes
/// minutes while callers hold the lock that new worktrees wait on. So the
/// folder is renamed aside (instant, same folder), git forgets the
/// worktree, and the files are deleted on a thread of their own. Folders
/// left aside by a process that stopped first are deleted by
/// [`sweep_aside`]. When the rename can't be done (a file held open on
/// Windows), git removes it the usual way.
pub fn remove(repo: &Path, path: &Path, force: bool) -> Result<()> {
    remove_beside(repo, path, path, force)
}

/// The same for a worktree in the folder `holder`: it waits beside that one to
/// be deleted, so that nobody finds it in there.
pub fn remove_beside(repo: &Path, path: &Path, holder: &Path, force: bool) -> Result<()> {
    if !force && path.exists() && is_dirty(path)? {
        bail!(
            "{} has changes or untracked files; commit or remove them first",
            path.display()
        );
    }
    match aside_of(holder) {
        Some(aside) if std::fs::rename(path, &aside).is_ok() => {
            // It is gone: a repository that can't be told (its disk isn't
            // there) finds out by itself.
            if let Err(err) = prune(repo) {
                tracing::warn!(repo = %repo.display(), "a removed worktree's repository: {err:#}");
            }
            delete_in_background(aside);
            Ok(())
        }
        _ => {
            let mut cmd = git(repo);
            // (Looked at above: git would look again, with what the worktree's
            // own settings say.)
            cmd.args(["worktree", "remove", "--force"]);
            run(cmd.arg(path.to_string_lossy().as_ref()))?;
            Ok(())
        }
    }
}

fn aside_of(path: &Path) -> Option<std::path::PathBuf> {
    path.parent().zip(path.file_name()).map(|(parent, name)| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        parent.join(format!(
            ".{}{ASIDE}{}-{nanos}",
            name.to_string_lossy(),
            std::process::id()
        ))
    })
}

/// A folder that holds worktrees goes, as [`remove`] takes one away. The
/// caller prunes their repositories afterwards.
pub fn set_aside(path: &Path) -> Result<()> {
    match aside_of(path) {
        Some(aside) if std::fs::rename(path, &aside).is_ok() => delete_in_background(aside),
        _ => std::fs::remove_dir_all(path)
            .with_context(|| format!("couldn't remove {}", path.display()))?,
    }
    Ok(())
}

/// Marks a worktree folder set aside by [`remove`], waiting to be deleted.
const ASIDE: &str = ".removing-";

fn delete_in_background(dir: std::path::PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("worktree-delete".into())
        .spawn(move || {
            if let Err(err) = std::fs::remove_dir_all(&dir) {
                tracing::warn!(dir = %dir.display(), "couldn't delete a removed worktree: {err}");
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("couldn't start deleting a removed worktree: {err}");
    }
}

/// Delete worktree folders [`remove`] set aside that weren't deleted yet
/// (the process stopped first), in the folders under `worktrees_dir` (one
/// per project), in the background.
pub fn sweep_aside(worktrees_dir: &Path) {
    let Ok(projects) = std::fs::read_dir(worktrees_dir) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(entries) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') && name.contains(ASIDE) {
                delete_in_background(entry.path());
            }
        }
    }
}

pub fn prune(repo: &Path) -> Result<()> {
    run(git(repo).args(["worktree", "prune"]))?;
    Ok(())
}

/// The commit a branch (or any rev) points at.
pub fn tip(repo: &Path, rev: &str) -> Result<String> {
    let commit = format!("{}^{{commit}}", full(repo, rev)?);
    Ok(
        run(git(repo).args(["rev-parse", "--verify", "-q", &commit]))?
            .trim()
            .to_owned(),
    )
}

/// Whether a local branch of that name exists.
pub fn has_branch(repo: &Path, branch: &str) -> bool {
    branch_exists(repo, branch)
}

/// `git branch -D`: callers check first that its work is kept elsewhere
/// ([`landed`]). A squash-merged branch is never "merged" to git, so `-d`
/// would refuse it.
pub fn delete_branch(repo: &Path, branch: &str) -> Result<()> {
    plain(&[branch])?;
    run(git(repo).args(["branch", "-D", branch]))?;
    Ok(())
}

/// Bring a deleted branch back at `commit`.
pub fn restore_branch(repo: &Path, branch: &str, commit: &str) -> Result<()> {
    plain(&[branch, commit])?;
    run(git(repo).args(["branch", branch, commit]))?;
    Ok(())
}

/// Where `branch` was when it was made: the oldest entry of its reflog
/// (`None` without one).
fn created_at(repo: &Path, branch: &str) -> Option<String> {
    let out = run(git(repo).args([
        "reflog",
        "show",
        "--format=%H",
        &format!("refs/heads/{branch}"),
        "--",
    ]))
    .ok()?;
    out.lines()
        .rfind(|l| !l.is_empty())
        .map(|l| l.trim().to_owned())
}

/// Whether everything `branch` adds is already in `into` (a rev such as
/// `main` or `origin/main`) and it did add something: merging it would
/// change no file. True after a squash merge, a rebase merge or a
/// cherry-pick, which `git branch --merged` doesn't see, and after a
/// fast-forward or merge commit. A branch that never moved from where it
/// was made (no work yet) is not counted.
pub fn landed(repo: &Path, branch: &str, into: &str) -> Result<bool> {
    if ahead(repo, branch, into)? == 0 {
        // All of it is in `into`: landed if there was something.
        let tip = tip(repo, branch)?;
        return Ok(created_at(repo, branch).is_some_and(|start| start != tip));
    }
    let into = full(repo, into)?;
    let (tree, conflicts) = merge_tree(git(repo), &into, &full(repo, branch)?)?;
    if !conflicts.is_empty() {
        return Ok(false);
    }
    let into_tree = run(git(repo).args(["rev-parse", &format!("{into}^{{tree}}")]))?;
    Ok(tree == into_tree.trim())
}

/// The remote `base` comes from: the one configured for it, else `origin`.
pub fn base_remote(repo: &Path, base: &str) -> Option<String> {
    let remotes = remotes(repo);
    // It can also be an address, or `.` for this repository.
    let configured = run(git(repo).args(["config", &format!("branch.{base}.remote")]))
        .ok()
        .map(|r| r.trim().to_owned())
        .filter(|r| remotes.contains(r));
    configured.or_else(|| remotes.into_iter().find(|r| r == "origin"))
}

/// The full names `base` can be met at: the remote's copy (fetched first with
/// `fetch_env`; offline, the last fetched copy), then the local branch.
pub fn base_revs(
    repo: &Path,
    base: &str,
    fetch_env: Option<&std::collections::HashMap<String, String>>,
) -> Vec<String> {
    let mut revs = Vec::new();
    if let Some(remote) = base_remote(repo, base) {
        if let Some(env) = fetch_env
            && let Err(err) = fetch(repo, &remote, base, env)
        {
            tracing::debug!("fetch {remote}/{base}: {err:#}");
        }
        let rev = remote_ref(&remote, base);
        if ref_exists(repo, &rev) {
            revs.push(rev);
        }
    }
    if branch_exists(repo, base) {
        revs.push(format!("refs/heads/{base}"));
    }
    revs
}

/// Whether `branch`'s work is in `base` ([`landed`] in the remote's copy or
/// the local one), or went in with a merged pull request whose head
/// (`merged_head`) is where the branch is now.
pub fn branch_landed(
    repo: &Path,
    branch: &str,
    base: &str,
    merged_head: Option<&str>,
    fetch_env: Option<&std::collections::HashMap<String, String>>,
) -> Result<bool> {
    if let Some(head) = merged_head
        && tip(repo, branch).is_ok_and(|t| t == head)
    {
        return Ok(true);
    }
    for into in base_revs(repo, base, fetch_env) {
        if landed(repo, branch, &into)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a thread's worktree can go without losing anything: it has
/// nothing uncommitted and its branch's work is in `base`
/// ([`branch_landed`]).
pub fn worktree_landed(
    repo: &Path,
    worktree: &Path,
    branch: &str,
    base: &str,
    merged_head: Option<&str>,
    fetch_env: Option<&std::collections::HashMap<String, String>>,
) -> Result<bool> {
    if !worktree.exists() || is_dirty(worktree)? {
        return Ok(false);
    }
    // The folder must still be on that branch.
    if current_branch(worktree).as_deref() != Some(branch) {
        return Ok(false);
    }
    branch_landed(repo, branch, base, merged_head, fetch_env)
}

/// The remote that has `branch` exactly as it is here, if any: everything
/// on the local branch was pushed.
pub fn pushed_to(repo: &Path, branch: &str) -> Option<String> {
    let local = tip(repo, branch).ok()?;
    remotes_with(repo, branch)
        .into_iter()
        .find(|r| tip(repo, &remote_ref(r, branch)).is_ok_and(|t| t == local))
}

/// A `git push` in `dir` that signs in like [`commit_and_push`] does.
fn push_command(
    dir: &Path,
    env: &std::collections::HashMap<String, String>,
    gh: Option<&Path>,
) -> std::process::Command {
    let mut cmd = git_asked(dir, env);
    if let Some(gh) = gh {
        let quoted = gh.to_string_lossy().replace('\'', "'\\''");
        cmd.args(["-c", "credential.helper="])
            .arg("-c")
            .arg(format!("credential.helper=!'{quoted}' auth git-credential"));
    }
    cmd.arg("push");
    cmd
}

/// `git push <remote> --delete <branch>`. Already gone there counts as done.
pub fn delete_remote_branch(
    repo: &Path,
    remote: &str,
    branch: &str,
    env: &std::collections::HashMap<String, String>,
    gh: Option<&Path>,
) -> Result<()> {
    plain(&[remote, branch])?;
    let mut cmd = push_command(repo, env, gh);
    cmd.args(["-q", remote, "--delete"])
        .arg(format!("refs/heads/{branch}"));
    match run(&mut cmd) {
        Ok(_) => Ok(()),
        Err(err) if err.to_string().contains("remote ref does not exist") => {
            // Our copy of it is stale; drop it.
            let _ = run(git(repo).args([
                "update-ref",
                "-d",
                &format!("refs/remotes/{remote}/{branch}"),
            ]));
            Ok(())
        }
        Err(err) => Err(err),
    }
}

/// A worktree of the repository (`git worktree list`), the main checkout
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: std::path::PathBuf,
    /// The branch checked out there; `None` when detached.
    pub branch: Option<String>,
}

pub fn list(repo: &Path) -> Result<Vec<WorktreeEntry>> {
    let out = run(git(repo).args(["worktree", "list", "--porcelain"]))?;
    let mut list = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in out.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            list.extend(current.take());
            current = Some(WorktreeEntry {
                path: path.into(),
                branch: None,
            });
        } else if let Some(name) = line.strip_prefix("branch refs/heads/")
            && let Some(entry) = current.as_mut()
        {
            entry.branch = Some(name.to_owned());
        }
    }
    list.extend(current);
    Ok(list)
}

/// Local branches under `prefix/`.
pub fn branches_under(repo: &Path, prefix: &str) -> Result<Vec<String>> {
    let out = run(git(repo).args([
        "for-each-ref",
        "--format=%(refname)",
        &format!("refs/heads/{prefix}/"),
    ]))?;
    Ok(out
        .lines()
        .filter_map(|l| l.strip_prefix("refs/heads/"))
        .map(str::to_owned)
        .collect())
}

/// How many commits `branch` has that `into` doesn't.
pub fn ahead(repo: &Path, branch: &str, into: &str) -> Result<u32> {
    let range = format!("{}..{}", full(repo, into)?, full(repo, branch)?);
    Ok(run(git(repo).args(["rev-list", "--count", &range, "--"]))?
        .trim()
        .parse()
        .unwrap_or(0))
}

/// The tree a merge of `branch` into `base` would produce, and the files
/// that would conflict.
fn merge_tree(
    mut git: std::process::Command,
    base: &str,
    branch: &str,
) -> Result<(String, Vec<String>)> {
    git.args(["merge-tree", "--write-tree", "--name-only", base, branch]);
    let out = crate::limit::output(&mut git, None)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut lines = stdout.lines();
    let tree = lines.next().unwrap_or_default().to_owned();
    match out.status.code() {
        Some(0) => Ok((tree, Vec::new())),
        // Conflicts: tree id, then conflicted paths, then a blank line.
        Some(1) => Ok((
            tree,
            lines
                .take_while(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
        )),
        _ => bail!(
            "git merge-tree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// Commit pending work on the worktree's branch (if any), then push it to
/// the base branch's remote (default `origin`) with upstream tracking.
/// `env` is the user's login environment (credential helpers, SSH agent).
/// With `gh`, HTTPS pushes sign in through the GitHub CLI, as `gh pr create`
/// does, instead of a credential helper that may have nothing stored.
/// Fails before pushing when the branch changes no files beyond `base`.
/// Returns the remote name.
pub fn commit_and_push(
    worktree: &Path,
    branch: &str,
    base: &str,
    message: &str,
    env: &std::collections::HashMap<String, String>,
    gh: Option<&Path>,
) -> Result<String> {
    plain(&[branch, base])?;
    commit_rest(worktree, message, env)?;
    let (from, to) = (full(worktree, base)?, full(worktree, branch)?);
    let fork_point = run(git(worktree).args(["merge-base", &from, &to]))?;
    let mut changes = git(worktree);
    changes.args(["diff", "--quiet", "--no-ext-diff", "--no-textconv"]);
    changes.args([fork_point.trim(), &to, "--"]);
    if crate::limit::output(&mut changes, None)?.status.success() {
        bail!("nothing to open a pull request for: `{branch}` changes no files on `{base}`");
    }
    let remote = base_remote(worktree, base)
        .or_else(|| remotes(worktree).into_iter().next())
        .ok_or_else(|| anyhow::anyhow!("this repository has no remote to push to"))?;
    let mut cmd = push_command(worktree, env, gh);
    cmd.args(["-q", "-u", &remote]);
    cmd.arg(format!("{to}:refs/heads/{branch}"));
    run(&mut cmd)?;
    Ok(remote)
}

/// Commits what isn't yet in the worktree of a thread, as part of what the
/// person asked for.
fn commit_rest(
    worktree: &Path,
    message: &str,
    env: &std::collections::HashMap<String, String>,
) -> Result<()> {
    if is_dirty(worktree)? {
        ours::add_all(worktree, env)?;
        run(git_asked(worktree, env).args(["commit", "-q", "--no-verify", "-m", message]))?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    pub commit: String,
    pub files: usize,
}

/// What [`squash_merge`] would bring in now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeLook {
    pub commits: u32,
    /// Files nobody committed, which it commits first.
    pub uncommitted: usize,
    /// The commits change no file on the base.
    pub is_there_already: bool,
    /// Files in which both changed the same.
    pub conflicts: Vec<String>,
}

impl MergeLook {
    pub fn is_nothing(&self) -> bool {
        self.uncommitted == 0 && (self.commits == 0 || self.is_there_already)
    }
}

/// Changes nothing. `for_now`: to be merged now. Then it fails where
/// [`squash_merge`] does before it looks at the branch, and counts each file
/// in a new folder. What isn't committed yet may still conflict.
pub fn look_at_merge(
    repo: &Path,
    worktree: &Path,
    branch: &str,
    base: &str,
    for_now: bool,
    patience: std::time::Duration,
) -> Result<MergeLook> {
    plain(&[branch, base])?;
    let mut untracked = "--untracked-files=normal";
    if for_now {
        is_checked_out(repo, base)?;
        // (What isn't committed would go into another branch.)
        is_checked_out(worktree, branch)?;
        untracked = "--untracked-files=all";
    }
    let mut look = MergeLook {
        commits: ahead(repo, branch, base)?,
        uncommitted: changed(worktree, untracked, patience)?.len(),
        ..MergeLook::default()
    };
    if look.commits > 0 {
        let from = full(repo, base)?;
        let (tree, conflicts) = merge_tree(git(repo), &from, &full(repo, branch)?)?;
        let base_tree = run(git(repo).args(["rev-parse", &format!("{from}^{{tree}}")]))?;
        look.is_there_already = conflicts.is_empty() && tree == base_tree.trim();
        look.conflicts = conflicts;
    }
    Ok(look)
}

fn is_checked_out(repo: &Path, base: &str) -> Result<()> {
    if current_branch(repo).as_deref() != Some(base) {
        bail!("check out `{base}` in {} first", repo.display());
    }
    Ok(())
}

/// Squash-merge a worktree thread's branch into `base` in the main checkout
/// (PLAN §5.2 "merge back"). Uncommitted work in the worktree is committed
/// to the branch first. Fails without changing anything if `base` isn't
/// checked out in `repo` or the merge would conflict.
pub fn squash_merge(
    repo: &Path,
    worktree: &Path,
    branch: &str,
    base: &str,
    message: &str,
) -> Result<MergeOutcome> {
    plain(&[branch, base])?;
    is_checked_out(repo, base)?;
    // (The person's settings are found in the engine's own environment too.)
    let env = Default::default();
    commit_rest(worktree, message, &env)?;
    if ahead(repo, branch, base)? == 0 {
        bail!("nothing to merge: `{branch}` has no changes beyond `{base}`");
    }
    let (from, to) = (full(repo, base)?, full(repo, branch)?);
    let (tree, conflicts) = merge_tree(git_asked(repo, &env), &from, &to)?;
    if !conflicts.is_empty() {
        bail!(
            "merging `{branch}` into `{base}` would conflict in: {}",
            conflicts.join(", ")
        );
    }
    // Commits ahead can still change nothing: an empty checkpoint, or work
    // already on `base` by another route.
    let base_tree = run(git(repo).args(["rev-parse", &format!("{from}^{{tree}}")]))?;
    if tree == base_tree.trim() {
        bail!("nothing to merge: `{branch}` changes no files on `{base}`");
    }
    let changes = run(git(repo).args(["diff", "--name-only", "-z", &from, &tree, "--"]))?;
    let changes: Vec<&str> = changes.split_terminator('\0').collect();
    // (The diff names them from there.)
    let root = crate::repo_root(repo).context("not a repository any more")?;
    ours::can_write(&root, &changes, Some(&to))?;
    run(git_asked(repo, &env).args(["merge", "--squash", "--ff", "-q", &to]))?;
    if let Err(err) = run(git_asked(repo, &env).args(["commit", "-q", "-m", message])) {
        // Leave the main checkout as it was.
        let _ = run(git_asked(repo, &env).args(["reset", "-q", "--merge"]));
        return Err(err);
    }
    let commit = run(git(repo).args(["rev-parse", "HEAD"]))?
        .trim()
        .to_owned();
    let files = run(git(repo).args(["diff", "--name-only", "HEAD~1", "HEAD", "--"]))?
        .lines()
        .filter(|l| !l.is_empty())
        .count();
    Ok(MergeOutcome { commit, files })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit_all(d: &Path, msg: &str) {
        run(git(d).args(["add", "-A"])).unwrap();
        run(git(d).args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            msg,
        ]))
        .unwrap();
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        crate::test_repo(d);
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        std::fs::write(d.join(".gitignore"), ".env*\n").unwrap();
        commit_all(d, "init");
        dir
    }

    /// Wait until `path` is gone (deleted in the background).
    fn gone(path: &Path) -> bool {
        for _ in 0..500 {
            if !path.exists() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    fn set_aside_in(parent: &Path) -> Vec<String> {
        std::fs::read_dir(parent)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(ASIDE))
            .collect()
    }

    /// Every way in from outside: a name is a name, or it is refused before
    /// git sees it.
    #[test]
    fn only_names_reach_git() {
        for good in [
            "main",
            "aere/fix-2",
            "origin/main",
            "HEAD",
            "v1.0",
            "a@b",
            "ä",
        ] {
            plain(&[good]).unwrap();
        }
        let dir = repo();
        let root = dir.path();
        let env = std::env::vars().collect();
        let wt = root.join("wt");
        for bad in [
            "", "-x", "--all", "a..b", "a:b", "+a:b", "a b", "a\nb", "@{-1}", "a^", "/tmp", "../x",
            "a//b", "a/", "*", "HEAD~0", "a?", "[a]", "a\\b", ".a/b",
        ] {
            assert!(plain(&["main", bad]).is_err(), "{bad:?}");
            let refused = |result: Result<()>| {
                let err = result.expect_err(bad).to_string();
                assert!(err.contains("not a name git can use"), "{bad:?}: {err}");
            };
            assert!(!rev_exists(root, bad), "{bad:?}");
            refused(add(root, &wt, "aere/x", bad));
            refused(add(root, &wt, bad, "main"));
            refused(add_existing(root, &wt, bad));
            refused(fetch(root, bad, "main", &env));
            refused(fetch(root, "origin", bad, &env));
            refused(tip(root, bad).map(drop));
            refused(delete_branch(root, bad));
            refused(restore_branch(root, bad, "main"));
            refused(restore_branch(root, "x", bad));
            refused(landed(root, "main", bad).map(drop));
            refused(landed(root, bad, "main").map(drop));
            refused(ahead(root, bad, "main").map(drop));
            refused(delete_remote_branch(root, "origin", bad, &env, None));
            refused(delete_remote_branch(root, bad, "main", &env, None));
            refused(commit_and_push(root, "main", bad, "m", &env, None).map(drop));
            refused(commit_and_push(root, bad, "main", "m", &env, None).map(drop));
            refused(squash_merge(root, root, bad, "main", "m").map(drop));
            refused(squash_merge(root, root, "main", bad, "m").map(drop));
        }
        assert!(!wt.exists());
        assert_eq!(branches(root).unwrap().local, ["main"]);
    }

    /// Also when a tag has the same name.
    #[test]
    fn a_branch_is_meant_by_its_name() {
        let dir = repo();
        let root = dir.path();
        let parent = tempfile::tempdir().unwrap();
        let wt = parent.path().join("wt");
        let branch = "aere/x";
        add(root, &wt, branch, "main").unwrap();
        std::fs::write(wt.join("first"), "").unwrap();
        commit_all(&wt, "first");
        run(git(&wt).args(["tag", branch])).unwrap();
        run(git(&wt).args(["reset", "-q", "--hard", "HEAD~1"])).unwrap();
        std::fs::write(wt.join("second"), "").unwrap();
        commit_all(&wt, "second");
        run(git(&wt).args(["tag", "main"])).unwrap();

        assert_eq!(ahead(root, branch, "main").unwrap(), 1);
        assert!(!landed(root, branch, "main").unwrap());
        let head = run(git(&wt).args(["rev-parse", "HEAD"])).unwrap();
        assert_eq!(tip(root, branch).unwrap(), head.trim());
        let other = parent.path().join("other");
        add(root, &other, "aere/y", "main").unwrap();
        assert!(!other.join("second").exists(), "started from the tag");

        squash_merge(root, &wt, branch, "main", "Merge").unwrap();
        assert!(root.join("second").exists() && !root.join("first").exists());

        // Nor `HEAD`, nor the remote's copy.
        run(git(root).args(["update-ref", "refs/heads/HEAD", branch])).unwrap();
        let main = run(git(root).args(["rev-parse", "refs/heads/main"])).unwrap();
        assert_eq!(tip(root, "HEAD").unwrap(), main.trim());
        run(git(root).args(["update-ref", "refs/remotes/origin/main", "main~1"])).unwrap();
        run(git(root).args(["remote", "add", "origin", "/nowhere"])).unwrap();
        run(git(root).args(["branch", "origin/main", "refs/heads/main"])).unwrap();
        let revs = base_revs(root, "main", None);
        assert_eq!(revs, ["refs/remotes/origin/main", "refs/heads/main"]);
        assert!(!landed(root, branch, &revs[0]).unwrap());

        // Nor a branch for the commit whose id it has as a name.
        run(git(root).args(["update-ref", "-d", "refs/heads/HEAD"])).unwrap();
        run(git(root).args(["branch", head.trim(), "refs/heads/main"])).unwrap();
        assert_eq!(tip(root, head.trim()).unwrap(), head.trim());
    }

    /// A base branch can follow an address or this repository itself, and a
    /// folder passes for a remote: only the remotes by name are used.
    #[test]
    fn only_remotes_are_fetched_from_and_pushed_to() {
        let dir = repo();
        let root = dir.path();
        let parent = tempfile::tempdir().unwrap();
        let env = std::env::vars().collect();
        let bare = |path: &Path| {
            run(git(parent.path())
                .args(["init", "-q", "--bare", "-b", "main"])
                .arg(path))
            .unwrap();
        };
        bare(&root.join("nested"));
        let err = fetch(root, "nested", "main", &env).unwrap_err();
        assert!(err.to_string().contains("no remote named"), "{err}");

        let (origin, elsewhere) = (parent.path().join("origin"), parent.path().join("other"));
        bare(&origin);
        bare(&elsewhere);
        run(git(root).args(["remote", "add", "origin"]).arg(&origin)).unwrap();
        std::fs::remove_dir_all(root.join("nested")).unwrap();
        for (n, follows) in [&*elsewhere.to_string_lossy(), "."].iter().enumerate() {
            run(git(root).args(["config", "branch.main.remote", follows])).unwrap();
            let branch = format!("aere/{n}");
            let wt = parent.path().join(format!("wt{n}"));
            add(root, &wt, &branch, "main").unwrap();
            std::fs::write(wt.join("new"), "").unwrap();
            commit_all(&wt, "work");
            for name in [&branch, "main"] {
                run(git(&wt).args(["tag", "-f", name])).unwrap();
            }
            let to = commit_and_push(&wt, &branch, "main", "New", &env, None).unwrap();
            assert_eq!(to, "origin");
            assert!(branch_exists(&origin, &branch) && !branch_exists(&elsewhere, &branch));
        }
    }

    #[test]
    fn copies_come_from_the_checkout_and_stay_in_the_worktree() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "s").unwrap();
        let from = outside.path().join("from");
        let to = outside.path().join("to");
        std::fs::create_dir_all(from.join("conf")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("conf/local"), "l").unwrap();
        let copy = |patterns: &[&str]| {
            let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
            copy_untracked(&from, &to, &patterns, None)
        };
        let absolute = format!("{}/*", outside.path().display());
        assert!(copy(&["../*", "conf/../../*", &absolute]).is_empty());
        assert_eq!(copy(&["conf/*"]), ["conf/local"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // Read through a link that leaves the checkout.
            symlink(outside.path(), from.join("link")).unwrap();
            assert!(copy(&["link/*"]).is_empty());
            // Written through one in the new worktree, as a folder or a file.
            std::fs::create_dir(from.join("dir")).unwrap();
            std::fs::write(from.join("dir/new"), "n").unwrap();
            std::fs::write(from.join("dangling"), "n").unwrap();
            symlink(outside.path(), to.join("dir")).unwrap();
            symlink(outside.path().join("new"), to.join("dangling")).unwrap();
            std::fs::create_dir(from.join("dir/deep")).unwrap();
            std::fs::write(from.join("dir/deep/new"), "n").unwrap();
            assert!(copy(&["dir/*", "dir/deep/*", "dangling"]).is_empty());
            assert!(!outside.path().join("new").exists());
            assert!(!outside.path().join("deep").exists());
        }
    }

    #[test]
    fn remove_frees_the_folder_at_once_and_deletes_it_behind() {
        let dir = repo();
        let root = dir.path();
        let parent = tempfile::tempdir().unwrap();
        let wt = parent.path().join("wt");
        add(root, &wt, "aere/x", "main").unwrap();
        // Ignored build output, as a Rust worktree's `target` would be.
        std::fs::write(root.join(".gitignore"), ".env*\ntarget/\n").unwrap();
        commit_all(root, "ignore target");
        run(git(&wt).args(["merge", "-q", "main"])).unwrap();
        for i in 0..200 {
            let d = wt.join("target").join(format!("d{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("out.o"), [0u8; 4096]).unwrap();
        }

        remove(root, &wt, false).unwrap();
        // The folder is free right away: git forgot the worktree, the
        // branch can go, and a new worktree can be made at the same place.
        assert!(!wt.exists());
        let listed = run(git(root).args(["worktree", "list", "--porcelain"])).unwrap();
        assert!(!listed.contains("aere/x"), "{listed}");
        add(root, &wt, "aere/y", "main").unwrap();
        delete_branch(root, "aere/x").unwrap();
        // The old files go behind.
        let aside = set_aside_in(parent.path());
        assert!(aside.iter().all(|n| n.starts_with(".wt")), "{aside:?}");
        for name in aside {
            assert!(
                gone(&parent.path().join(name)),
                "the set-aside folder stayed"
            );
        }
    }

    #[test]
    fn remove_goes_on_without_the_repository() {
        let dir = repo();
        let parent = tempfile::tempdir().unwrap();
        let wt = parent.path().join("wt");
        add(dir.path(), &wt, "aere/x", "main").unwrap();
        drop(dir);
        let nowhere = parent.path().join("nowhere");
        remove(&nowhere, &wt, true).unwrap();
        assert!(!wt.exists());
        for name in set_aside_in(parent.path()) {
            assert!(gone(&parent.path().join(name)), "its files stayed");
        }
    }

    #[test]
    fn nothing_is_copied_out_of_a_closed_folder() {
        let from = tempfile::tempdir().unwrap();
        let (from, to) = (from.path(), tempfile::tempdir().unwrap());
        let closed = from.join("home/private");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::write(closed.join("app.key"), "k").unwrap();
        std::fs::write(from.join("home/open.key"), "o").unwrap();
        let patterns = ["home/private/*", "home/*", "way/*"].map(str::to_owned);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&closed, from.join("way")).unwrap();
        let copied = copy_untracked(from, to.path(), &patterns, Some(&closed));
        assert_eq!(copied, ["home/open.key"]);
    }

    #[test]
    fn remove_refuses_changes_unless_forced() {
        let dir = repo();
        let root = dir.path();
        let parent = tempfile::tempdir().unwrap();
        let wt = parent.path().join("wt");
        add(root, &wt, "aere/x", "main").unwrap();
        std::fs::write(wt.join("new.txt"), "not committed\n").unwrap();
        assert!(remove(root, &wt, false).is_err());
        assert!(wt.join("new.txt").exists(), "nothing was lost");
        remove(root, &wt, true).unwrap();
        assert!(!wt.exists());
    }

    #[test]
    fn folders_left_aside_are_swept() {
        let worktrees = tempfile::tempdir().unwrap();
        let project = worktrees.path().join("proj");
        let left = project.join(format!(".wt{ASIDE}1-2"));
        let kept = project.join("wt");
        std::fs::create_dir_all(left.join("target")).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        sweep_aside(worktrees.path());
        assert!(gone(&left));
        assert!(kept.exists(), "a real worktree is never swept");
    }

    fn as_typed(dir: &Path) -> std::process::Command {
        ours::git_asked(dir, &Default::default())
    }

    #[test]
    fn worktree_from_a_fetched_remote_branch() {
        // `upstream` has a commit the local `main` hasn't seen.
        let dir = repo();
        let root = dir.path();
        let remote = tempfile::tempdir().unwrap();
        run(git(remote.path()).args(["init", "-q", "--bare", "-b", "main"])).unwrap();
        let url = remote.path().to_string_lossy().into_owned();
        run(git(root).args(["remote", "add", "origin", &url])).unwrap();
        run(as_typed(root).args(["push", "-q", "origin", "main"])).unwrap();
        run(as_typed(root).args(["push", "-q", "origin", "main:refs/tags/main"])).unwrap();
        let other = tempfile::tempdir().unwrap();
        run(git(other.path()).args(["clone", "-q", &url, "."])).unwrap();
        std::fs::write(other.path().join("remote.txt"), "new\n").unwrap();
        commit_all(other.path(), "remote work");
        run(as_typed(other.path()).args(["push", "-q", "origin", "HEAD:refs/heads/main"])).unwrap();
        run(git(root).args(["branch", "-q", "local-only"])).unwrap();

        let env = std::env::vars().collect();
        // A folder that the repository names: only after a yes.
        let err = fetch(root, "origin", "main", &env).unwrap_err();
        assert!(err.is::<NotAsSet>(), "{err:#}");
        let _lets = ours::programs(root).unwrap()[0].let_run();
        fetch(root, "origin", "main", &env).unwrap();
        // Without an address git finds one elsewhere, or takes the name for it.
        #[cfg(unix)]
        {
            std::fs::create_dir_all(root.join(".git/remotes")).unwrap();
            std::fs::write(root.join(".git/remotes/old"), format!("URL: {url}\n")).unwrap();
            std::os::unix::fs::symlink(&url, root.join("link")).unwrap();
            for name in ["old", "link"] {
                let key = format!("remote.{name}.fetch");
                run(git(root).args(["config", &key, "+refs/heads/*:refs/x/*"])).unwrap();
                run(as_typed(root).args(["fetch", "-q", name, "main"])).unwrap();
                let err = fetch(root, name, "main", &env).unwrap_err();
                assert!(err.to_string().contains("no remote named"), "{err:#}");
            }
            std::fs::remove_dir_all(root.join(".git/remotes")).unwrap();
            std::fs::remove_file(root.join("link")).unwrap();
        }
        let list = branches(root).unwrap();
        assert_eq!(list.default.as_deref(), Some("main"));
        assert_eq!(list.current.as_deref(), Some("main"));
        assert!(list.local.contains(&"local-only".to_owned()));
        assert!(
            list.remote
                .contains(&("origin".to_owned(), "main".to_owned()))
        );
        assert!(rev_exists(root, "origin/main"));
        assert!(!rev_exists(root, "origin/nope"));

        let wt_parent = tempfile::tempdir().unwrap();
        let wt = wt_parent.path().join("wt");
        add(root, &wt, "aere/x", "origin/main").unwrap();
        assert!(
            wt.join("remote.txt").exists(),
            "started from the fetched commit"
        );
        // No upstream: pushing must not target origin/main.
        assert!(run(git(&wt).args(["rev-parse", "--abbrev-ref", "@{upstream}"])).is_err());
    }

    #[test]
    fn commit_and_push_to_bare_remote() {
        let dir = repo();
        let root = dir.path();
        let remote = tempfile::tempdir().unwrap();
        run(git(remote.path()).args(["init", "-q", "--bare", "-b", "main"])).unwrap();
        let url = remote.path().to_string_lossy().into_owned();
        run(git(root).args(["remote", "add", "origin", &url])).unwrap();
        let wt_parent = tempfile::tempdir().unwrap();
        let wt = wt_parent.path().join("wt");
        add(root, &wt, "aere/pr", "main").unwrap();
        std::fs::write(wt.join("new.txt"), "x\n").unwrap();
        let env = std::env::vars().collect();
        assert_eq!(
            commit_and_push(&wt, "aere/pr", "main", "Add new", &env, None).unwrap(),
            "origin"
        );
        let log = run(git(remote.path()).args(["log", "--format=%s", "aere/pr", "-1"])).unwrap();
        assert_eq!(log.trim(), "Add new");
        assert!(!is_dirty(&wt).unwrap());

        // A branch with only empty commits is refused before anything is pushed.
        add(root, &wt_parent.path().join("wt2"), "aere/empty", "main").unwrap();
        let wt2 = wt_parent.path().join("wt2");
        run(git(&wt2).args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "checkpoint",
        ]))
        .unwrap();
        let err = commit_and_push(&wt2, "aere/empty", "main", "x", &env, None).unwrap_err();
        assert!(err.to_string().contains("changes no files"), "{err}");
        assert!(
            run(git(remote.path()).args(["rev-parse", "--verify", "-q", "aere/empty"])).is_err()
        );
    }

    #[test]
    fn copies_matching_untracked_files() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        std::fs::write(from.path().join(".env"), "A=1").unwrap();
        std::fs::write(from.path().join(".env.local"), "B=2").unwrap();
        std::fs::write(from.path().join("README.md"), "x").unwrap();
        std::fs::create_dir_all(from.path().join("config")).unwrap();
        std::fs::write(from.path().join("config/db.local.json"), "{}").unwrap();
        std::fs::write(from.path().join("config/db.json"), "{}").unwrap();
        let copied = copy_untracked(
            from.path(),
            to.path(),
            &[
                ".env*".into(),
                "config/*.local.json".into(),
                "../etc/*".into(),
            ],
            None,
        );
        assert_eq!(copied, vec![".env", ".env.local", "config/db.local.json"]);
        assert!(wildcard("a?c*", "abcdef") && !wildcard("*.json", "x.jsonl"));
    }

    #[test]
    fn slugs() {
        assert_eq!(
            slugify("Add a greet() function!", 40),
            "add-a-greet-function"
        );
        assert_eq!(slugify("  Fix: the BUG in parser.rs  ", 12), "fix-the-bug");
        assert_eq!(slugify("日本語", 20), "");
        assert_eq!(slugify("supercalifragilistic", 5), "super");
    }

    #[test]
    fn landed_work_and_cleanup_helpers() {
        let dir = repo();
        let root = dir.path();
        let wt_parent = tempfile::tempdir().unwrap();
        let wt = wt_parent.path().join("wt");
        let branch = "aere/greet";
        add(root, &wt, branch, "main").unwrap();
        assert!(!landed(root, branch, "main").unwrap(), "nothing of its own");

        // Fast-forwarded into main: all of it is there.
        let ff = "aere/ff";
        let ff_wt = wt_parent.path().join("ff");
        add(root, &ff_wt, ff, "main").unwrap();
        std::fs::write(ff_wt.join("ff.txt"), "ff\n").unwrap();
        commit_all(&ff_wt, "ff work");
        assert!(!landed(root, ff, "main").unwrap());
        run(git(root).args(["merge", "-q", "--ff-only", ff])).unwrap();
        assert!(landed(root, ff, "main").unwrap(), "fast-forwarded");
        remove(root, &ff_wt, false).unwrap();
        delete_branch(root, ff).unwrap();

        std::fs::write(wt.join("b.txt"), "new\n").unwrap();
        commit_all(&wt, "work");
        assert!(!landed(root, branch, "main").unwrap(), "not in main yet");
        squash_merge(root, &wt, branch, "main", "Greet").unwrap();
        assert!(landed(root, branch, "main").unwrap(), "squash-merged");

        // More work after the merge isn't in main.
        std::fs::write(wt.join("b.txt"), "newer\n").unwrap();
        commit_all(&wt, "more");
        assert!(!landed(root, branch, "main").unwrap());
        run(git(&wt).args(["reset", "-q", "--hard", "HEAD~1"])).unwrap();
        assert!(landed(root, branch, "main").unwrap());

        // Main moving on elsewhere keeps it landed; main rewriting the same
        // lines again makes it uncertain, so not landed.
        std::fs::write(root.join("c.txt"), "other\n").unwrap();
        commit_all(root, "other work");
        assert!(landed(root, branch, "main").unwrap());
        std::fs::write(root.join("b.txt"), "rewritten\n").unwrap();
        commit_all(root, "rewrite b");
        assert!(!landed(root, branch, "main").unwrap());

        // Pushed exactly as it is, or not.
        let remote = tempfile::tempdir().unwrap();
        run(git(remote.path()).args(["init", "-q", "--bare"])).unwrap();
        run(git(root).args(["remote", "add", "origin", &remote.path().to_string_lossy()])).unwrap();
        assert_eq!(pushed_to(root, branch), None);
        run(as_typed(root).args(["push", "-q", "origin", branch])).unwrap();
        assert_eq!(pushed_to(root, branch).as_deref(), Some("origin"));
        assert_eq!(unique_branch(root, "aere", "greet"), "aere/greet-2");
        std::fs::write(wt.join("d.txt"), "d\n").unwrap();
        commit_all(&wt, "unpushed");
        assert_eq!(pushed_to(root, branch), None);

        // Listing, removing, deleting and restoring.
        let entries = list(root).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].branch.as_deref(), Some(branch));
        assert_eq!(branches_under(root, "aere").unwrap(), vec![branch]);
        let tip_before = tip(root, branch).unwrap();
        remove(root, &wt, false).unwrap();
        delete_branch(root, branch).unwrap();
        assert!(!has_branch(root, branch));
        // Gone here but still on the remote: a new branch takes another name.
        assert_eq!(unique_branch(root, "aere", "greet"), "aere/greet-2");
        restore_branch(root, branch, &tip_before).unwrap();
        assert_eq!(tip(root, branch).unwrap(), tip_before);
        delete_remote_branch(root, "origin", branch, &Default::default(), None).unwrap();
        assert!(remotes_with(root, branch).is_empty());
        // Already gone there is fine.
        run(as_typed(root).args(["fetch", "-q", "origin"])).unwrap();
        delete_remote_branch(root, "origin", branch, &Default::default(), None).unwrap();
    }

    #[test]
    fn worktree_lifecycle_and_squash_merge() {
        let dir = repo();
        let root = dir.path();
        std::fs::write(root.join(".env.local"), "SECRET=1\n").unwrap();
        let wt_parent = tempfile::tempdir().unwrap();
        let wt = wt_parent.path().join("wt");

        let branch = unique_branch(root, "aere", "greet");
        assert_eq!(branch, "aere/greet");
        add(root, &wt, &branch, "main").unwrap();
        assert_eq!(current_branch(&wt).as_deref(), Some("aere/greet"));
        assert_eq!(unique_branch(root, "aere", "greet"), "aere/greet-2");
        assert_eq!(copy_env_files(root, &wt), vec![".env.local".to_owned()]);
        assert!(!is_dirty(&wt).unwrap(), ".env is ignored");

        // Agent work in the worktree (left uncommitted) merges back squashed.
        std::fs::write(wt.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(wt.join("b.txt"), "new\n").unwrap();
        assert!(is_dirty(&wt).unwrap());
        let look = || {
            look_at_merge(
                root,
                &wt,
                &branch,
                "main",
                true,
                std::time::Duration::from_secs(60),
            )
            .unwrap()
        };
        assert_eq!((look().commits, look().uncommitted), (0, 2));
        assert!(!look().is_nothing());
        // Not now, but there is something.
        let looks = |for_now: bool| {
            let patience = std::time::Duration::from_secs(60);
            look_at_merge(root, &wt, &branch, "main", for_now, patience)
        };
        run(git(root).args(["checkout", "-q", "-b", "other"])).unwrap();
        assert!(looks(true).is_err());
        assert!(!looks(false).unwrap().is_nothing());
        run(git(root).args(["checkout", "-q", "main"])).unwrap();
        run(git(&wt).args(["checkout", "-q", "-b", "elsewhere"])).unwrap();
        assert!(looks(true).is_err());
        run(git(&wt).args(["checkout", "-q", &branch])).unwrap();
        let out = squash_merge(root, &wt, &branch, "main", "Greet").unwrap();
        assert_eq!(out.files, 2);
        assert_eq!(
            std::fs::read_to_string(root.join("b.txt")).unwrap(),
            "new\n"
        );
        let log = run(git(root).args(["log", "--format=%s", "-1"])).unwrap();
        assert_eq!(log.trim(), "Greet");
        assert!(squash_merge(root, &wt, &branch, "main", "again").is_err());
        // (The commit it was merged from is still the branch's own, or the very
        // same one when both were made in one second.)
        assert!(look().is_nothing() && (look().commits == 0 || look().is_there_already));

        // Commits that change nothing beyond `main` are refused by name.
        run(git(&wt).args(["merge", "-q", "main"])).unwrap();
        run(git(&wt).args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "checkpoint",
        ]))
        .unwrap();
        let err = squash_merge(root, &wt, &branch, "main", "empty").unwrap_err();
        assert!(err.to_string().contains("changes no files"), "{err}");

        // A conflicting change is refused without touching the checkout.
        std::fs::write(wt.join("a.txt"), "worktree\n").unwrap();
        std::fs::write(root.join("a.txt"), "main\n").unwrap();
        commit_all(root, "main edit");
        let err = squash_merge(root, &wt, &branch, "main", "c").unwrap_err();
        assert!(err.to_string().contains("a.txt"), "{err}");
        assert_eq!(look().conflicts, ["a.txt"]);
        assert!(!is_dirty(root).unwrap() || !root.join("b.txt").exists());

        // Dirty worktrees need force to remove.
        std::fs::write(wt.join("scratch.txt"), "x").unwrap();
        assert!(remove(root, &wt, false).is_err());
        remove(root, &wt, true).unwrap();
        assert!(!wt.exists());
        prune(root).unwrap();
        assert!(branch_exists(root, &branch), "branch is kept");
    }
}
