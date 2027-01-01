// Changed for Aere Agents.
//! A workbench: where a thread works whose project has several folders. A folder of its own under the worktrees' with an entry for each of them:
//! a copy (a git worktree on a branch of its own), or a link to the folder itself. The agent starts in it, as it would in a terminal.
//!
//! Taking one away never follows a link and touches nothing outside it: links are unlinked, copies go with git's knowledge, and what else lies
//! there goes only when the person said so.

use crate::fetches::Remotes;
use crate::named_projects::is_there;
use crate::worktrees::{blocking, slug_or, worktree_start};
use crate::{Core, CoreResult};
use anyhow::Context as _;
use loft_git::{Versions, worktree as wt};
use loft_protocol::{
    ErrorBody, ErrorCode, PartCopy, Thread, ThreadWorkspace, WorkFolder, WorkbenchPart,
};
use sha2::{Digest as _, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The files an agent keeps its own settings in, in the folder it starts in: nobody's work.
const AGENTS_OWN: [&str; 3] = [".claude", ".codex", ".gemini"];
const SETTINGS: [&str; 3] = ["settings.json", "settings.local.json", ".DS_Store"];

/// `command` in the entry `name` of the workbench it is run in. (An entry's name needs no quotes. `cmd` takes one line only, and a shell's last
/// one may be a comment.)
pub(crate) fn in_entry(name: &str, command: &str) -> String {
    let (here, end) = if cfg!(windows) {
        (".\\", "")
    } else {
        ("./", "\n")
    };
    format!("cd {here}{name} && ({}{end})", command.trim())
}

/// How the entries of a workbench are filled.
pub(crate) enum Fill {
    /// From the branches the copies start from.
    New(Vec<WorkFolder>),
    /// As one was that is put away: on the same branches where they are still there.
    Again(Vec<WorkbenchPart>),
    /// As another one is right now.
    From {
        bench: PathBuf,
        parts: Vec<WorkbenchPart>,
        /// Keeps what git is told to remember of it.
        ref_prefix: String,
    },
}

pub(crate) struct Made {
    pub parts: Vec<WorkbenchPart>,
    /// What the projects in the copies want run first.
    pub setup: Option<String>,
    /// What the person should know.
    pub notes: Vec<String>,
}

/// What `folder` is called among the entries of a workbench: its own name if that is plain, never hidden, and each once whatever its capitals.
pub(crate) fn entry_name(folder: &str, used: &mut HashSet<String>) -> String {
    let own = loft_protocol::folder_name(folder);
    let is_plain = !own.is_empty()
        && (own.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let name = if is_plain {
        own.to_owned()
    } else {
        slug_or(own, "folder")
    };
    let name = name.trim_start_matches(['.', '-']).trim_end_matches('.');
    let name = if name.is_empty() { "folder" } else { name };
    let mut unique = name.to_owned();
    let mut n = 2;
    while !used.insert(unique.to_lowercase()) {
        unique = format!("{name}-{n}");
        n += 1;
    }
    unique
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

/// Windows lets only some accounts make links; a junction does the same for a folder of this computer.
#[cfg(windows)]
fn link(to: &Path, at: &Path) -> std::io::Result<()> {
    if std::os::windows::fs::symlink_dir(to, at).is_ok() {
        return Ok(());
    }
    use std::os::windows::process::CommandExt as _;
    let done = std::process::Command::new("cmd")
        .raw_arg(format!(
            "/D /C mklink /J \"{}\" \"{}\"",
            at.display(),
            to.display()
        ))
        .creation_flags(0x0800_0000)
        .output()?;
    if done.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("the link couldn't be made"))
    }
}

/// The same for a folder that was picked a while ago: only if it is still that one.
fn linked(folder: &str, at: &Path, notes: &mut Vec<String>) -> std::io::Result<()> {
    if is_there(folder) {
        return link(Path::new(folder), at);
    }
    notes.push(not_there(loft_protocol::folder_name(folder)));
    Ok(())
}

fn not_there(name: &str) -> String {
    format!("{name} isn't there any more, so this thread works without it.")
}

fn is_link(at: &Path) -> bool {
    std::fs::symlink_metadata(at).is_ok_and(|m| m.file_type().is_symlink())
}

/// Takes the link itself away, never what it leads to.
fn unlink(at: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        std::fs::remove_dir(at)
    } else {
        std::fs::remove_file(at)
    }
}

/// Whether there is nothing in this folder but an agent's settings.
fn is_agents_own(at: &Path) -> bool {
    let name = at.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !AGENTS_OWN.contains(&name) {
        return false;
    }
    let mut look = vec![at.to_owned()];
    while let Some(dir) = look.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return false;
        };
        for entry in entries {
            let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|k| (e, k))) else {
                return false;
            };
            if kind.is_dir() {
                look.push(entry.path());
            } else if kind.is_symlink()
                || !(entry.file_name().to_str()).is_some_and(|n| SETTINGS.contains(&n))
            {
                return false;
            }
        }
    }
    true
}

/// What lies in the workbench that Aere didn't put there and no agent keeps for itself.
pub(crate) fn loose_files(bench: &Path, parts: &[WorkbenchPart]) -> Vec<PathBuf> {
    find_loose(bench, parts).unwrap_or_default()
}

/// The same, or why that can't be told.
pub(crate) fn find_loose(bench: &Path, parts: &[WorkbenchPart]) -> std::io::Result<Vec<PathBuf>> {
    let entries: Vec<_> = std::fs::read_dir(bench)?.collect::<Result<_, _>>()?;
    let own = |path: &Path| {
        let name = path.file_name().and_then(|n| n.to_str());
        name == Some(".DS_Store")
            || (parts.iter())
                .any(|p| name == Some(p.name.as_str()) && (p.copy.is_some() || is_link(path)))
            || (!is_link(path) && is_agents_own(path))
    };
    let mut loose: Vec<PathBuf> = (entries.iter().map(|e| e.path()))
        .filter(|path| !own(path))
        .collect();
    loose.sort();
    Ok(loose)
}

/// What was put into a workbench beside the project's folders, with all that is in it.
#[derive(Default)]
pub(crate) struct Beside {
    pub files: u32,
    /// It was too much to look through.
    pub has_more: bool,
    /// git remembers where something in there is: it can't be moved like files.
    pub is_known_to_git: bool,
    /// Where each file is, its size and when it was written, in a way that only says whether they are the same later.
    pub mark: String,
}

/// So much of it is looked through.
const MAX_BESIDE: u32 = if cfg!(test) { 300 } else { 50_000 };

/// Whether the `.git` at `at` is one of a worktree, or of a repository that has
/// some: it knows only of those.
pub(crate) fn has_worktrees(at: &Path, is_dir: bool) -> bool {
    !is_dir || at.join("worktrees").exists()
}

/// (No link is followed.)
pub(crate) fn look_beside(bench: &Path, parts: &[WorkbenchPart]) -> std::io::Result<Beside> {
    let mut look = find_loose(bench, parts)?;
    // (Whatever order the system lists them in. The last one is looked at
    // first: .git comes before what there can be a lot of.)
    look.sort_unstable_by(|a, b| b.cmp(a));
    let mut found = Beside::default();
    let mut mark = Sha256::new();
    let mut seen = 0;
    while let Some(at) = look.pop() {
        seen += 1;
        if seen > MAX_BESIDE {
            found.has_more = true;
            break;
        }
        let is = at.symlink_metadata()?;
        let is_dir = is.is_dir();
        if at.file_name().is_some_and(|name| name == ".git") {
            let is_known = has_worktrees(&at, is_dir);
            found.is_known_to_git |= is_known;
            mark.update(format!("{:?} {is_known}\n", at.strip_prefix(bench)));
            // What git writes there anew with whatever it is told to keep.
            for its in ["HEAD", "logs/HEAD", "logs/refs/stash", "packed-refs"] {
                let its = at.join(its).symlink_metadata();
                let its = its.map(|its| (its.len(), its.modified().ok()));
                mark.update(format!("{:?}\n", its.ok()));
            }
            found.files += 1;
        } else if is_dir {
            let there = std::fs::read_dir(&at)?.map(|entry| Ok(entry?.path()));
            let mut there = there.collect::<std::io::Result<Vec<_>>>()?;
            there.sort_unstable_by(|a, b| b.cmp(a));
            look.append(&mut there);
        } else {
            found.files += 1;
            let its = at.strip_prefix(bench).unwrap_or(&at);
            mark.update(format!("{its:?} {} {:?}\n", is.len(), is.modified().ok()));
        }
    }
    found.mark = format!("{:x}", mark.finalize());
    Ok(found)
}

/// Whether the workbench itself is there still, and no link that somebody put in its place.
pub(crate) fn is_real(bench: &Path) -> bool {
    std::fs::symlink_metadata(bench).is_ok_and(|is| is.is_dir())
}

/// Takes the links to the project's folders out of a workbench, before anything else of it goes: nothing that comes after may lead out of here.
pub(crate) fn unlink_all(bench: &Path, parts: &[WorkbenchPart]) -> std::io::Result<()> {
    for part in parts.iter().filter(|p| p.copy.is_none()) {
        let at = bench.join(&part.name);
        if is_link(&at) {
            unlink(&at)?;
        }
    }
    Ok(())
}

/// Whether there is work in it that is nowhere else.
pub(crate) fn holds_work(bench: &Path, parts: &[WorkbenchPart]) -> bool {
    let copies = parts.iter().filter(|p| p.copy.is_some());
    let mut copies = copies.map(|p| bench.join(&p.name)).filter(|c| c.exists());
    copies.any(|copy| wt::is_dirty(&copy).unwrap_or(true)) || !loose_files(bench, parts).is_empty()
}

struct Maker<'a> {
    bench: &'a Path,
    prefix: &'a str,
    slug: &'a str,
    remotes: &'a Remotes,
    /// Agents are kept out of it: nothing of it is copied.
    private: Option<&'a Path>,
    /// The repositories whose copies are already made (or half made), each with its new branch: they are taken back if another can't be.
    made: Vec<(PathBuf, Option<String>)>,
}

impl Maker<'_> {
    fn copy(
        &mut self,
        name: &str,
        repo: &Path,
        start: &str,
        base: String,
        setups: &mut Vec<String>,
    ) -> anyhow::Result<PartCopy> {
        let branch = wt::unique_branch(repo, self.prefix, self.slug);
        let at = self.bench.join(name);
        self.made.push((repo.to_owned(), Some(branch.clone())));
        wt::add(repo, &at, &branch, start)?;
        let config = loft_config::ProjectConfig::load(repo);
        wt::copy_untracked(repo, &at, &config.worktree.copy, self.private);
        if let Some(setup) = config.worktree.setup.filter(|c| !c.trim().is_empty()) {
            setups.push(format!("{} && cd ..", in_entry(name, &setup)));
        }
        Ok(PartCopy {
            repo: repo.to_string_lossy().into_owned(),
            branch,
            base,
        })
    }

    /// Nothing stays: neither the folder, whatever git or a full disk left there, nor its branches.
    fn take_back(&mut self) {
        // The links first: nothing that comes after may lead out of here.
        let entries = std::fs::read_dir(self.bench).into_iter().flatten();
        for at in entries.flatten().map(|entry| entry.path()) {
            if is_link(&at)
                && let Err(err) = unlink(&at)
            {
                tracing::warn!(at = %at.display(), %err, "a link of a workbench stays");
                return;
            }
        }
        if let Err(err) = wt::set_aside(self.bench) {
            tracing::warn!("a workbench that couldn't be made stays: {err:#}");
        }
        for (repo, branch) in self.made.drain(..) {
            let _ = wt::prune(&repo);
            if let Some(branch) = branch.filter(|b| wt::has_branch(&repo, b)) {
                let _ = wt::delete_branch(&repo, &branch);
            }
        }
    }
}

/// The repository that a new workbench has a copy of for `folder`. Blocking.
pub(crate) fn repo_to_copy(folder: &WorkFolder) -> Option<PathBuf> {
    let path = Path::new(&folder.path);
    let has_copy = folder.own_copy
        && is_there(&folder.path)
        && loft_git::versions(path).is_ok_and(|has| has == Versions::Some);
    let repo = has_copy.then(|| loft_git::repo_root(path)).flatten()?;
    Some(loft_config::canonicalize(&repo).unwrap_or(repo))
}

/// Makes `bench` and what is in it, or nothing.
pub(crate) fn make(
    bench: &Path,
    fill: Fill,
    prefix: &str,
    slug: &str,
    remotes: &Remotes,
    private: Option<&Path>,
) -> anyhow::Result<Made> {
    if let Some(parent) = bench.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(bench)?;
    #[cfg(not(unix))]
    std::fs::create_dir(bench)?;
    let mut maker = Maker {
        bench,
        prefix,
        slug,
        remotes,
        private,
        made: Vec::new(),
    };
    let made = fill_it(&mut maker, fill);
    if made.is_err() {
        maker.take_back();
    }
    made
}

fn fill_it(maker: &mut Maker, fill: Fill) -> anyhow::Result<Made> {
    let (mut parts, mut setups, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    match fill {
        Fill::New(folders) => {
            let mut used = HashSet::new();
            for folder in folders {
                let own = folder.name().to_owned();
                // It was picked a while ago.
                if !is_there(&folder.path) {
                    notes.push(not_there(&own));
                    continue;
                }
                let name = entry_name(&folder.path, &mut used);
                let has = match folder.own_copy {
                    true => loft_git::versions(Path::new(&folder.path))
                        .with_context(|| format!("{own} can't be copied now"))?,
                    false => Versions::NoGit,
                };
                let copy = if has == Versions::Some {
                    // (The copy is of the whole git project the folder is in.)
                    let repo = loft_git::repo_root(Path::new(&folder.path))
                        .with_context(|| format!("{own} can't be copied now"))?;
                    let repo = loft_config::canonicalize(&repo).unwrap_or(repo);
                    let mut says = Vec::new();
                    let (start, base) = worktree_start(&repo, None, maker.remotes, &mut says)?;
                    notes.extend(says.iter().map(|text| format!("{own}: {text}")));
                    let copy = maker.copy(&name, &repo, &start, base, &mut setups)?;
                    if let Ok(inside) = Path::new(&folder.path).strip_prefix(&repo)
                        && !inside.as_os_str().is_empty()
                    {
                        let inside = inside.to_string_lossy().replace('\\', "/");
                        notes.push(format!(
                            "{own} is part of a bigger git project: the thread's copy holds all of it, with {own} at {name}/{inside}."
                        ));
                    }
                    Some(copy)
                } else {
                    if folder.own_copy {
                        notes.push(format!(
                            "{own} has no saved versions (git) to copy now, so this thread works right in it."
                        ));
                    }
                    link(Path::new(&folder.path), &maker.bench.join(&name))?;
                    None
                };
                parts.push(WorkbenchPart {
                    name,
                    folder: folder.path,
                    copy,
                });
            }
            if parts.is_empty() {
                anyhow::bail!("None of the project's folders are there any more");
            }
        }
        Fill::Again(before) => {
            for part in before {
                let at = maker.bench.join(&part.name);
                let copy = match &part.copy {
                    Some(copy) => {
                        if !is_there(&copy.repo) {
                            anyhow::bail!("{} isn't where it was ({})", part.name, copy.repo);
                        }
                        let repo = Path::new(&copy.repo);
                        wt::prune(repo)?;
                        if wt::has_branch(repo, &copy.branch) {
                            maker.made.push((repo.to_owned(), None));
                            wt::add_existing(repo, &at, &copy.branch)?;
                            Some(copy.clone())
                        } else {
                            // Its work is in the base, or it had none.
                            let wanted =
                                (copy.base != "HEAD").then(|| loft_protocol::WorktreeBase {
                                    branch: copy.base.clone(),
                                    remote: wt::base_remote(repo, &copy.base).filter(|r| {
                                        wt::rev_exists(repo, &wt::remote_ref(r, &copy.base))
                                    }),
                                });
                            let mut says = Vec::new();
                            let (start, base) =
                                worktree_start(repo, wanted, maker.remotes, &mut says)?;
                            notes.extend(says.iter().map(|text| format!("{}: {text}", part.name)));
                            Some(maker.copy(&part.name, repo, &start, base, &mut setups)?)
                        }
                    }
                    None => {
                        linked(&part.folder, &at, &mut notes)?;
                        None
                    }
                };
                parts.push(WorkbenchPart { copy, ..part });
            }
        }
        Fill::From {
            bench,
            parts: others,
            ref_prefix,
        } => {
            if !loose_files(&bench, &others).is_empty() {
                notes.push(
                    "Files that lay beside the project's folders stayed in the first chat's folder."
                        .to_owned(),
                );
            }
            for (n, part) in others.into_iter().enumerate() {
                let copy = match &part.copy {
                    Some(copy) => {
                        let repo = Path::new(&copy.repo);
                        // What nobody committed there comes along.
                        let commit = loft_git::checkpoint(
                            &bench.join(&part.name),
                            &format!("{ref_prefix}-{n}"),
                            "Aere Agents fork point",
                        )?;
                        Some(maker.copy(
                            &part.name,
                            repo,
                            &commit,
                            copy.base.clone(),
                            &mut setups,
                        )?)
                    }
                    None => {
                        linked(&part.folder, &maker.bench.join(&part.name), &mut notes)?;
                        None
                    }
                };
                parts.push(WorkbenchPart { copy, ..part });
            }
        }
    }
    Ok(Made {
        parts,
        setup: (!setups.is_empty()).then(|| setups.join(" && ")),
        notes,
    })
}

/// Takes a workbench away. Without `force` only if nothing is lost with it. `drop_branches`: those of its copies go too, once their work is
/// in the base.
pub(crate) fn remove(
    bench: &Path,
    parts: &[WorkbenchPart],
    force: bool,
    drop_branches: bool,
) -> anyhow::Result<()> {
    if !force && holds_work(bench, parts) {
        anyhow::bail!("The worktree has uncommitted changes");
    }
    let landed: Vec<bool> = (parts.iter())
        .map(|part| {
            part.copy.as_ref().is_some_and(|copy| {
                drop_branches
                    && wt::worktree_landed(
                        Path::new(&copy.repo),
                        &bench.join(&part.name),
                        &copy.branch,
                        &copy.base,
                        None,
                        None,
                    )
                    .unwrap_or(false)
            })
        })
        .collect();
    if bench.exists() {
        unlink_all(bench, parts)?;
        wt::set_aside(bench)?;
    }
    for (part, landed) in parts.iter().zip(landed) {
        let Some(copy) = &part.copy else { continue };
        let repo = Path::new(&copy.repo);
        // A repository that isn't there any more keeps nothing else from going.
        if let Err(err) = wt::prune(repo) {
            tracing::warn!(repo = %repo.display(), %err, "a copy's repository couldn't be told");
            continue;
        }
        if landed && wt::has_branch(repo, &copy.branch) {
            wt::delete_branch(repo, &copy.branch)?;
        }
    }
    Ok(())
}

impl Core {
    /// A place for a new workbench, and what its branches are called after.
    fn bench_at(&self, project: &str, slug: &str) -> PathBuf {
        let dir = self.opts().worktrees_dir.join(slug_or(project, "project"));
        let mut bench = dir.join(slug);
        let mut n = 2;
        while bench.exists() {
            bench = dir.join(format!("{slug}-{n}"));
            n += 1;
        }
        bench
    }

    async fn make_bench(
        &self,
        thread: &mut Thread,
        bench: PathBuf,
        fill: Fill,
        slug: String,
        remotes: Remotes,
    ) -> CoreResult<()> {
        let prefix = self.config().worktrees.branch_prefix.clone();
        let at = bench.clone();
        let private = self.private_dir();
        let _lets = self.filters_by_mode(thread).await;
        let make = move || make(&at, fill, &prefix, &slug, &remotes, private.as_deref());
        let made = blocking(make).await?;
        tracing::info!(path = %bench.display(), folders = made.parts.len(), "workbench made");
        let path = bench.to_string_lossy().into_owned();
        thread.cwd = path.clone();
        thread.workspace = ThreadWorkspace::Workbench {
            path,
            parts: made.parts,
        };
        self.with_store(|s| s.set_setup(&thread.id, made.setup.as_deref()))?;
        let mut notes = made.notes;
        if let Some((earlier, _)) = self.take_pending_note(&thread.id) {
            notes.insert(0, earlier);
        }
        self.say_at_start(&thread.id, (!notes.is_empty()).then(|| notes.join(" ")));
        Ok(())
    }

    /// The workbench of a thread that is about to start.
    pub(crate) async fn first_bench(
        &self,
        thread: &mut Thread,
        folders: Vec<WorkFolder>,
        slug: String,
        remotes: Remotes,
    ) -> CoreResult<()> {
        let project = self.project(&thread.project_id)?;
        let bench = self.bench_at(&project.name, &slug);
        self.make_bench(thread, bench, Fill::New(folders), slug, remotes)
            .await
    }

    /// The workbench of a thread that is brought back, where it was, so that the agent's session (kept per folder) carries on.
    pub(crate) async fn bench_again(
        &self,
        thread: &mut Thread,
        path: String,
        parts: Vec<WorkbenchPart>,
        remotes: Remotes,
    ) -> CoreResult<()> {
        let bench = PathBuf::from(path);
        let slug = (bench.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "thread".to_owned());
        self.make_bench(thread, bench, Fill::Again(parts), slug, remotes)
            .await
    }

    /// A workbench for `child` that holds what `parent`'s holds now.
    pub(crate) async fn fork_bench(
        &self,
        parent: &Thread,
        child: &loft_protocol::ThreadId,
    ) -> CoreResult<Option<(String, ThreadWorkspace)>> {
        let (path, parts) = match &parent.workspace {
            ThreadWorkspace::Workbench { path, parts } => (path, parts),
            // It has none yet: neither has the other.
            ThreadWorkspace::NewWorkbench { .. } => {
                return Ok(Some((parent.cwd.clone(), parent.workspace.clone())));
            }
            _ => return Ok(None),
        };
        if !Path::new(path).exists() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "this thread's folder isn't there any more",
            ));
        }
        let project = self.project(&parent.project_id)?;
        let stem = (Path::new(path).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "thread".to_owned());
        let slug = format!("{stem}-fork");
        let bench = self.bench_at(&project.name, &slug);
        let fill = Fill::From {
            bench: PathBuf::from(path),
            parts: parts.clone(),
            ref_prefix: format!("{}/{child}/fork", loft_git::REF_PREFIX),
        };
        let mut made = parent.clone();
        made.id = child.clone();
        // (It starts from what the other has: nothing is fetched.)
        self.make_bench(&mut made, bench, fill, slug, Remotes::default())
            .await?;
        Ok(Some((made.cwd, made.workspace)))
    }
}
