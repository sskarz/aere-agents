//! The copies agents are given: a set of skills laid out where the agent looks for them, or the instructions as a file.

use crate::Refusal;
use crate::take::{As, Entry, Kind, open, take};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

/// A copy no chat has used for this long goes. It is made again when one needs it.
pub(crate) const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// Where in a copy the skills are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// `.claude/skills`, for Claude Code.
    Claude,
    /// `.agents/skills`, which the others read.
    Agents,
}

impl Layout {
    fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Agents => "agents",
        }
    }

    fn folders(self) -> [&'static str; 2] {
        match self {
            Self::Claude => [".claude", "skills"],
            Self::Agents => [".agents", "skills"],
        }
    }

    fn skills(self, root: &Path) -> PathBuf {
        let [first, second] = self.folders();
        root.join(first).join(second)
    }
}

/// As long as a chat holds on to this, its copy stays.
#[derive(Debug, Clone)]
pub struct Held(#[allow(dead_code)] Arc<()>);

/// (Which copy it is of is said beside it.)
impl PartialEq for Held {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Held {}

/// What an agent is told of: the copy, for one that looks for skills in every folder it works in, and the folder in it that holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub root: PathBuf,
    pub skills: PathBuf,
    pub held: Held,
}

/// The copy, when there is anything to give, and the names of skills that couldn't be in it, with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Made {
    pub copy: Option<Copy>,
    pub left_out: Vec<(String, String)>,
}

/// The copies of one project: the chats that have each.
type OfOne = Arc<Mutex<HashMap<PathBuf, Weak<()>>>>;

/// The copies of all projects. Not in the engine's private folder, which agents can't read.
#[derive(Debug, Clone)]
pub struct Copies {
    folder: PathBuf,
    /// Chats of a project that start together would take each other's copy away while they make it.
    projects: Arc<Mutex<HashMap<Uuid, OfOne>>>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Copies {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            projects: Arc::default(),
        }
    }

    fn of(&self, project: Uuid) -> OfOne {
        lock(&self.projects).entry(project).or_default().clone()
    }

    fn home(&self, project: Uuid) -> io::Result<PathBuf> {
        loft_config::private_dir(&self.folder)?;
        let home = self.folder.join(project.to_string());
        loft_config::private_dir(&home)?;
        Ok(home)
    }

    /// The copy of the `skills` (a name and a folder each) for one layout, as it was made when it is there and nobody changed it.
    pub fn skills(
        &self,
        project: Uuid,
        skills: &[(String, PathBuf)],
        layout: Layout,
    ) -> Result<Made, Refusal> {
        // First of all: chats that start together don't all have it in memory.
        let of = self.of(project);
        let mut chats = lock(&of);
        let mut made = Made::default();
        let mut good = Set::new();
        for (name, folder) in skills {
            match read(folder, As::Skill) {
                Ok(entries) => good.push((name.clone(), entries)),
                Err(why) => made.left_out.push((name.clone(), why.0)),
            }
        }
        if good.is_empty() {
            return Ok(made);
        }
        let home = self.home(project)?;
        let root = home.join(format!("{}-{}", fingerprint(&mut good), layout.name()));
        if !is_whole(&root, layout) {
            let making = home.join(format!(".making-{}", Uuid::new_v4()));
            let into = layout.skills(&making);
            let copied: io::Result<()> = (|| {
                fs::create_dir_all(&into)?;
                for (name, entries) in &good {
                    write(entries, &into.join(name))?;
                }
                erase(&root)?;
                fs::rename(&making, &root)
            })();
            _ = erase(&making);
            copied?;
        }
        protect(&root, true)?;
        made.copy = Some(Copy {
            skills: layout.skills(&root),
            held: hold(&mut chats, &root)?,
            root,
        });
        Ok(made)
    }

    /// `text` in a read-only file, for an agent that reads the project's instructions from one.
    pub fn instructions(&self, project: Uuid, text: &str) -> Result<(PathBuf, Held), Refusal> {
        const NAME: &str = "instructions.md";
        let of = self.of(project);
        let mut chats = lock(&of);
        let home = self.home(project)?;
        let root = home.join(format!("{}-instructions", hex(Sha256::digest(text))));
        let file = root.join(NAME);
        let is_there = held(&root).is_some_and(|held| held == [NAME])
            && fs::symlink_metadata(&file).is_ok_and(|found| found.is_file())
            && fs::read(&file).is_ok_and(|bytes| bytes == text.as_bytes());
        if !is_there {
            erase(&root)?;
            fs::create_dir(&root)?;
            fs::write(&file, text)?;
        }
        protect(&root, true)?;
        Ok((file, hold(&mut chats, &root)?))
    }

    /// The project was removed.
    pub fn forget(&self, project: Uuid) -> io::Result<()> {
        let of = self.of(project);
        let mut chats = lock(&of);
        chats.clear();
        erase(&self.folder.join(project.to_string()))
    }

    /// Takes away what no chat of the project has now: something was taken out of it, and nobody is to read that any more.
    pub fn drop_unused(&self, project: Uuid) -> io::Result<()> {
        self.clear(project, |_| true)
    }

    /// Takes away what no chat has used for a while, in any project, and what was left half made.
    pub fn tidy(&self, now: SystemTime) -> io::Result<()> {
        let mut ended = Ok(());
        for home in inside(&self.folder)? {
            let project = home.file_name().and_then(|name| name.to_str());
            let Some(project) = project.and_then(|name| Uuid::parse_str(name).ok()) else {
                continue;
            };
            let is_old = |copy: &Path| {
                let at = |path: &Path| fs::symlink_metadata(path)?.modified();
                let last = at(&mark(copy)).or_else(|_| at(copy)).unwrap_or(now);
                now.duration_since(last).is_ok_and(|age| age > KEPT_FOR)
            };
            // One that can't go doesn't keep the others.
            ended = ended.and(self.clear(project, is_old));
        }
        ended
    }

    /// Takes away the copies no chat has now that are `over`.
    fn clear(&self, project: Uuid, over: impl Fn(&Path) -> bool) -> io::Result<()> {
        let of = self.of(project);
        let mut chats = lock(&of);
        chats.retain(|_, held| held.strong_count() > 0);
        let home = self.folder.join(project.to_string());
        let mut ended = Ok(());
        for copy in inside(&home)? {
            if chats.contains_key(&copy) {
                // Its time begins once no chat has it.
                ended = ended.and(used(&copy));
            } else if over(&copy) {
                ended = ended.and(erase(&copy));
                _ = fs::remove_file(mark(&copy));
            }
        }
        // (Refused while something is in it.)
        _ = fs::remove_dir(&home);
        ended
    }
}

/// Notes that a chat has the copy, for as long as it holds on to what it gets.
fn hold(chats: &mut HashMap<PathBuf, Weak<()>>, copy: &Path) -> io::Result<Held> {
    used(copy)?;
    let known = chats.get(copy).and_then(Weak::upgrade);
    let held = known.unwrap_or_default();
    chats.insert(copy.to_owned(), Arc::downgrade(&held));
    Ok(Held(held))
}

/// The folders in one.
pub(crate) fn inside(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let all = match fs::read_dir(folder) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        all => all?,
    };
    let mut folders = Vec::new();
    for entry in all {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            folders.push(entry.path());
        }
    }
    Ok(folders)
}

/// The file beside a copy whose time says when a chat last had it.
fn mark(copy: &Path) -> PathBuf {
    copy.with_extension("used")
}

fn used(copy: &Path) -> io::Result<()> {
    let mark = mark(copy);
    // Made anew, so that its time is now, and never through a link.
    _ = fs::remove_file(&mark);
    fs::File::options()
        .write(true)
        .create_new(true)
        .open(mark)?;
    Ok(())
}

fn hex(hash: impl AsRef<[u8]>) -> String {
    let mut out = String::new();
    for byte in &hash.as_ref()[..16] {
        _ = write!(out, "{byte:02x}");
    }
    out
}

/// A set of skills as it was read: a name, and all that is in its folder.
type Set = Vec<(String, Vec<Entry>)>;

/// Everything of the skill in `folder`, one of ours.
pub(crate) fn read(folder: &Path, reads: As) -> Result<Vec<Entry>, Refusal> {
    let called = folder.file_name().unwrap_or_default().to_string_lossy();
    take(&open(folder)?, &called, reads)
}

/// `to` must not be there yet.
pub(crate) fn write(entries: &[Entry], to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in entries {
        let place = to.join(&entry.path);
        match &entry.kind {
            // (Before what is in it: a folder's path is the beginning of theirs.)
            Kind::Folder => fs::create_dir(place)?,
            Kind::File { runs, bytes } => {
                fs::write(&place, bytes)?;
                set_mode(&place, if *runs { 0o700 } else { 0o600 })?;
            }
            Kind::Link(target) => link(target, &place)?,
        }
    }
    Ok(())
}

/// What tells one set of skills from another: every name, link and byte in them.
fn fingerprint(skills: &mut Set) -> String {
    let mut hash = Sha256::new();
    let mut add = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    skills.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, entries) in skills {
        add(name.as_bytes());
        add(entries.len().to_string().as_bytes());
        for entry in entries {
            add(entry.path.as_bytes());
            match &entry.kind {
                Kind::Folder => add(b"folder"),
                Kind::Link(to) => {
                    add(b"link");
                    add(to.as_bytes());
                }
                Kind::File { runs, bytes } => {
                    add(if *runs { b"program" } else { b"file" });
                    add(bytes);
                }
            }
        }
    }
    hex(hash.finalize())
}

/// The names of what is in a folder. `None`: it is none, a link to one, or can't be read.
fn held(folder: &Path) -> Option<Vec<String>> {
    if !fs::symlink_metadata(folder).ok()?.is_dir() {
        return None;
    }
    let names = fs::read_dir(folder).ok()?;
    let names = names.map(|entry| entry.ok()?.file_name().into_string().ok());
    names.collect()
}

/// Whether the copy is there and holds what its name says and nothing else: an agent also reads settings in its folder's `.claude`, so a
/// file put beside the skills is a change too.
fn is_whole(root: &Path, layout: Layout) -> bool {
    let mut folder = root.to_owned();
    for name in layout.folders() {
        if held(&folder).is_none_or(|held| held != [name]) {
            return false;
        }
        folder.push(name);
    }
    let Some(names) = held(&folder) else {
        return false;
    };
    let skill = |name: String| Some((name.clone(), read(&folder.join(name), As::Copy).ok()?));
    let Some(mut skills) = names.into_iter().map(skill).collect::<Option<Set>>() else {
        return false;
    };
    let found = format!("{}-{}", fingerprint(&mut skills), layout.name());
    root.file_name().and_then(|name| name.to_str()) == Some(&found)
}

/// Read-only, or writable again, all the way down. Links are left alone.
fn protect(root: &Path, is_read_only: bool) -> io::Result<()> {
    let about = fs::symlink_metadata(root)?;
    if about.is_symlink() {
        return Ok(());
    }
    let mode = if is_read_only { 0o400 } else { 0o600 };
    let mode = mode
        | if about.is_dir() || runs(&about) {
            0o100
        } else {
            0
        };
    // A folder that can't be opened can't be read: opened before, closed after.
    if !about.is_dir() {
        return set_mode(root, mode);
    }
    set_mode(root, 0o700)?;
    for entry in fs::read_dir(root)? {
        protect(&entry?.path(), is_read_only)?;
    }
    set_mode(root, mode)
}

/// Fine when there is nothing. What is read-only in it goes too.
pub(crate) fn erase(root: &Path) -> io::Result<()> {
    match fs::symlink_metadata(root) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
        Ok(about) if !about.is_dir() => return fs::remove_file(root),
        Ok(_) => {}
    }
    protect(root, false)?;
    fs::remove_dir_all(root)
}

#[cfg(unix)]
fn runs(about: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn runs(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
}

/// Windows knows only files that can't be written.
#[cfg(not(unix))]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    let mut rights = fs::symlink_metadata(path)?.permissions();
    if rights.readonly() == (mode & 0o200 == 0) || path.is_dir() {
        return Ok(());
    }
    rights.set_readonly(mode & 0o200 == 0);
    fs::set_permissions(path, rights)
}

#[cfg(unix)]
fn link(to: &str, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

/// (Never asked for: a skill with a link is refused there.)
#[cfg(not(unix))]
fn link(_: &str, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
