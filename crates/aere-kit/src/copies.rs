//! The copies agents are given: a set of skills laid out where the agent looks for them, or the instructions as a file.

use crate::{MAX_SKILL_BYTES, MAX_SKILL_FILES, Refusal, no};
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

/// A copy no chat started with for this long goes. It is made again when one needs it.
pub(crate) const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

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

/// What an agent is told of: the copy, for one that looks for skills in every folder it works in, and the folder in it that holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub root: PathBuf,
    pub skills: PathBuf,
}

/// The copy, when there is anything to give, and the names of skills that couldn't be in it, with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Made {
    pub copy: Option<Copy>,
    pub left_out: Vec<(String, String)>,
}

/// The copies of all projects. Not in the engine's private folder, which agents can't read.
#[derive(Debug, Clone)]
pub struct Copies {
    folder: PathBuf,
    /// Chats that start together would take each other's copy away while they make it.
    lock: Arc<Mutex<()>>,
}

impl Copies {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            lock: Arc::default(),
        }
    }

    fn alone(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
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
        let mut made = Made::default();
        let mut good = Vec::new();
        for (name, folder) in skills {
            match check(folder, Limits::SKILL) {
                Ok(()) => good.push((name.as_str(), folder.as_path())),
                Err(why) => made.left_out.push((name.clone(), why.0)),
            }
        }
        if good.is_empty() {
            return Ok(made);
        }
        let _alone = self.alone();
        let home = self.home(project)?;
        let named = |what: String| home.join(format!("{what}-{}", layout.name()));
        let mut root = named(fingerprint(&good)?);
        if !is_whole(&root, layout) {
            let making = home.join(format!(".making-{}", Uuid::new_v4()));
            let into = layout.skills(&making);
            let copied: Result<(), Refusal> = (|| {
                fs::create_dir_all(&into)?;
                for (name, folder) in &good {
                    copy(folder, &into.join(name), Limits::SKILL)?;
                }
                // Named after what was copied: the person may have saved a file meanwhile.
                root = named(fingerprint(&held(&into)?)?);
                if !is_whole(&root, layout) {
                    erase(&root)?;
                    fs::rename(&making, &root)?;
                }
                Ok(())
            })();
            _ = erase(&making);
            copied?;
        }
        protect(&root, true)?;
        used(&root)?;
        made.copy = Some(Copy {
            skills: layout.skills(&root),
            root,
        });
        Ok(made)
    }

    /// `text` in a read-only file, for an agent that reads the project's instructions from one.
    pub fn instructions(&self, project: Uuid, text: &str) -> Result<PathBuf, Refusal> {
        let _alone = self.alone();
        let home = self.home(project)?;
        let root = home.join(format!("{}-instructions", hex(Sha256::digest(text))));
        let file = root.join("instructions.md");
        let is_there = fs::symlink_metadata(&file).is_ok_and(|found| found.is_file());
        if !is_there || fs::read(&file).ok().as_deref() != Some(text.as_bytes()) {
            erase(&root)?;
            fs::create_dir(&root)?;
            fs::write(&file, text)?;
        }
        protect(&root, true)?;
        used(&root)?;
        Ok(file)
    }

    /// The project was removed.
    pub fn forget(&self, project: Uuid) -> io::Result<()> {
        let _alone = self.alone();
        erase(&self.folder.join(project.to_string()))
    }

    /// Takes away what no chat started with for a while, and what was left half made.
    pub fn tidy(&self, now: SystemTime) -> io::Result<()> {
        let _alone = self.alone();
        for home in inside(&self.folder)? {
            for copy in inside(&home)? {
                let at = |path: &Path| fs::symlink_metadata(path)?.modified();
                let last = at(&mark(&copy)).or_else(|_| at(&copy)).unwrap_or(now);
                if now.duration_since(last).is_ok_and(|age| age > KEPT_FOR) {
                    erase(&copy)?;
                    _ = fs::remove_file(mark(&copy));
                }
            }
            // (Refused while something is in it.)
            _ = fs::remove_dir(&home);
        }
        Ok(())
    }
}

/// The folders in one.
fn inside(folder: &Path) -> io::Result<Vec<PathBuf>> {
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

/// The file beside a copy whose time says when a chat last started with it.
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

/// How much one may hold.
#[derive(Debug, Clone, std::marker::Copy)]
pub(crate) struct Limits {
    pub files: usize,
    pub bytes: u64,
}

impl Limits {
    pub const SKILL: Self = Self {
        files: MAX_SKILL_FILES,
        bytes: MAX_SKILL_BYTES,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Folder,
    File { runs: bool },
    Link(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// From the skill's folder, with `/`.
    pub path: String,
    pub kind: Kind,
}

/// Everything in `folder`, in a fixed order. Refused: too much, and a link to something outside it, where the copy would lead agents.
pub(crate) fn entries(folder: &Path, limits: Limits) -> Result<Vec<Entry>, Refusal> {
    let called = folder.file_name().unwrap_or_default().to_string_lossy();
    let mut entries = Vec::new();
    let mut bytes = 0;
    let mut to_read = vec![String::new()];
    while let Some(within) = to_read.pop() {
        for entry in fs::read_dir(folder.join(&within))? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                return no(format!(
                    "{called} has a file in it whose name can’t be read."
                ));
            };
            if name == ".git" || name == ".DS_Store" {
                continue;
            }
            let path = if within.is_empty() {
                name
            } else {
                format!("{within}/{name}")
            };
            let about = entry.metadata()?;
            let kind = if about.is_dir() {
                to_read.push(path.clone());
                Kind::Folder
            } else if about.is_file() {
                bytes += about.len();
                Kind::File { runs: runs(&about) }
            } else if about.is_symlink() {
                let to = fs::read_link(entry.path())?;
                match to.to_str().filter(|to| cfg!(unix) && stays(to, &path)) {
                    Some(to) => Kind::Link(to.to_owned()),
                    None => {
                        return no(format!(
                            "{called} has a link to something outside it ({path})."
                        ));
                    }
                }
            } else {
                return no(format!(
                    "{called} has something in it that isn’t a file ({path})."
                ));
            };
            entries.push(Entry { path, kind });
            if entries.len() > limits.files {
                return no(format!(
                    "{called} has more than {} files in it.",
                    limits.files
                ));
            }
            if bytes > limits.bytes {
                return no(format!(
                    "{called} is bigger than {} MB.",
                    limits.bytes / 1024 / 1024
                ));
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

/// Whether agents can be given what is in `folder`.
pub(crate) fn check(folder: &Path, limits: Limits) -> Result<(), Refusal> {
    for entry in entries(folder, limits)? {
        if entry.kind != Kind::Folder && is_a_skill_s(&entry.path) {
            only_text(&entry.path, &bytes(&folder.join(&entry.path), limits)?)?;
        }
    }
    Ok(())
}

/// (Agents look for skills in every folder of one too.)
fn is_a_skill_s(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.eq_ignore_ascii_case("SKILL.md")
}

/// The lines on top of a SKILL.md may name a language other than YAML, and some agents then run them while they only list their skills.
fn only_text(path: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let first = bytes.split(|b| matches!(b, b'\n' | b'\r')).next();
    match first.and_then(|line| line.strip_prefix(b"---")) {
        Some(language) if !language.trim_ascii().is_empty() => {
            no(format!("The top of {path} is a program, not text."))
        }
        _ => Ok(()),
    }
}

/// Whether a link at `path` in the skill ends inside it. Up first, then only down: a `..` after a name could go up from wherever another
/// link leads.
pub(crate) fn stays(to: &str, path: &str) -> bool {
    if to.starts_with('/') {
        return false;
    }
    let parts: Vec<&str> = to
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    let ups = parts.iter().take_while(|part| **part == "..").count();
    ups < path.split('/').count() && !parts[ups..].contains(&"..")
}

/// A file's bytes, unless it grew past what a skill may hold since it was measured.
fn bytes(file: &Path, limits: Limits) -> Result<Vec<u8>, Refusal> {
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take(limits.bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limits.bytes {
        return no("A file in it became too big.");
    }
    Ok(bytes)
}

/// `to` must not be there yet.
pub(crate) fn copy(from: &Path, to: &Path, limits: Limits) -> Result<(), Refusal> {
    let entries = entries(from, limits)?;
    fs::create_dir(to)?;
    for entry in entries {
        let place = to.join(&entry.path);
        match entry.kind {
            // (Before what is in it: a folder's path is the beginning of theirs.)
            Kind::Folder => fs::create_dir(place)?,
            Kind::File { runs } => {
                let bytes = bytes(&from.join(&entry.path), limits)?;
                if is_a_skill_s(&entry.path) {
                    only_text(&entry.path, &bytes)?;
                }
                fs::write(&place, bytes)?;
                set_mode(&place, if runs { 0o700 } else { 0o600 })?;
            }
            Kind::Link(target) => link(&target, &place)?,
        }
    }
    Ok(())
}

/// What tells one set of skills from another: every name, link and byte in them.
fn fingerprint<N: AsRef<str>, F: AsRef<Path>>(skills: &[(N, F)]) -> Result<String, Refusal> {
    let mut hash = Sha256::new();
    let mut add = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    let mut skills: Vec<_> = skills
        .iter()
        .map(|(name, folder)| (name.as_ref(), folder.as_ref()))
        .collect();
    skills.sort();
    for (name, folder) in skills {
        let entries = entries(folder, Limits::SKILL)?;
        add(name.as_bytes());
        add(entries.len().to_string().as_bytes());
        for entry in entries {
            add(entry.path.as_bytes());
            match entry.kind {
                Kind::Folder => add(b"folder"),
                Kind::Link(to) => {
                    add(b"link");
                    add(to.as_bytes());
                }
                Kind::File { runs } => {
                    add(if runs { b"program" } else { b"file" });
                    add(&bytes(&folder.join(&entry.path), Limits::SKILL)?);
                }
            }
        }
    }
    Ok(hex(hash.finalize()))
}

/// The skills a copy holds, as they are there.
fn held(folder: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut held = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        held.push((
            entry.file_name().to_string_lossy().into_owned(),
            entry.path(),
        ));
    }
    Ok(held)
}

/// Whether the copy is there and holds what its name says and nothing else: an agent also reads settings in its folder's `.claude`, so a
/// file put beside the skills is a change too.
fn is_whole(root: &Path, layout: Layout) -> bool {
    let is_folder = |path: &Path| fs::symlink_metadata(path).is_ok_and(|found| found.is_dir());
    let mut folder = root.to_owned();
    for name in layout.folders() {
        let only = is_folder(&folder)
            && held(&folder)
                .is_ok_and(|held| matches!(held.as_slice(), [(only, _)] if only == name));
        if !only {
            return false;
        }
        folder.push(name);
    }
    if !is_folder(&folder) {
        return false;
    }
    let Ok(held) = held(&folder) else {
        return false;
    };
    if !held.iter().all(|(_, skill)| is_folder(skill)) {
        return false;
    }
    let found = fingerprint(&held).map(|found| format!("{found}-{}", layout.name()));
    root.file_name().and_then(|name| name.to_str()) == found.ok().as_deref()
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
