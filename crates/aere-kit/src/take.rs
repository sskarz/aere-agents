//! Reading a skill's folder.
//!
//! Whoever made it may change it meanwhile. So nothing is read by its name alone: each folder and file is opened through the one it is in,
//! never through a link, and what was opened is what is checked.

use crate::{
    MAX_PLUGIN_BYTES, MAX_PLUGIN_FILES, MAX_SKILL_BYTES, MAX_SKILL_FILES, Refusal, no, shown,
};
use cap_fs_ext::{DirExt as _, FollowSymlinks, OpenOptionsFollowExt as _, OpenOptionsSyncExt as _};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata, OpenOptions};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Folder,
    File { runs: bool, bytes: Vec<u8> },
    Link(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// From the skill's folder, with `/`.
    pub path: String,
    pub kind: Kind,
}

/// How a folder is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum As {
    /// A folder of the person's: what isn't part of a skill is passed over.
    Skill,
    /// The same, to look whether it can be given: only the bytes of each SKILL.md.
    Look,
    /// A copy of ours: everything in it counts.
    Copy,
    /// A plugin's folder of the person's, which may hold more.
    Plugin,
}

impl As {
    /// How many files, and how many bytes.
    fn most(self) -> (usize, u64) {
        match self {
            Self::Skill | Self::Look => (MAX_SKILL_FILES, MAX_SKILL_BYTES),
            // (It was within one of the two when it was made.)
            Self::Copy | Self::Plugin => (MAX_PLUGIN_FILES, MAX_PLUGIN_BYTES),
        }
    }
}

/// Opens `folder` one step at a time, so that none on the way to it is a link. For one whose real path is known.
pub(crate) fn open_real(folder: &Path) -> io::Result<Dir> {
    let is_top = |part: &Component<'_>| matches!(part, Component::Prefix(_) | Component::RootDir);
    let top: PathBuf = folder.components().take_while(is_top).collect();
    let mut dir = Dir::open_ambient_dir(top, ambient_authority())?;
    for part in folder.components().skip_while(is_top) {
        dir = dir.open_dir_nofollow(part.as_os_str())?;
    }
    Ok(dir)
}

/// Opens `folder`, which is none if it is a link itself. (Aere's own folder may be behind one.)
pub(crate) fn open(folder: &Path) -> io::Result<Dir> {
    let (Some(above), Some(name)) = (folder.parent(), folder.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    Dir::open_ambient_dir(above, ambient_authority())?.open_dir_nofollow(name)
}

/// The folder `within` an open one.
fn down(dir: &Dir, within: &str) -> io::Result<Dir> {
    let mut dir = dir.try_clone()?;
    for part in within.split('/').filter(|part| !part.is_empty()) {
        dir = dir.open_dir_nofollow(part)?;
    }
    Ok(dir)
}

/// Everything in the open folder, in a fixed order. Refused: too much, a link to something outside it, where the copy would lead agents, and
/// a SKILL.md that is a program. `called`: the folder's name.
pub(crate) fn take(folder: &Dir, called: &str, reads: As) -> Result<Vec<Entry>, Refusal> {
    let called = shown(called);
    let mut entries = Vec::new();
    let (most_files, most_bytes) = reads.most();
    let mut left = most_bytes;
    let too_big = || {
        no(format!(
            "{called} is bigger than {} MB.",
            most_bytes / 1024 / 1024
        ))
    };
    let mut to_read = vec![String::new()];
    while let Some(within) = to_read.pop() {
        let dir = down(folder, &within)?;
        for entry in dir.entries()? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                return no(format!(
                    "{called} has a file in it whose name can’t be read."
                ));
            };
            if reads != As::Copy && (name == ".git" || name == ".DS_Store") {
                continue;
            }
            let path = if within.is_empty() {
                name.clone()
            } else {
                format!("{within}/{name}")
            };
            let not_a_file = || {
                no(format!(
                    "{called} has something in it that isn’t a file ({}).",
                    shown(&path)
                ))
            };
            let about = entry.file_type()?;
            let kind = if about.is_dir() {
                to_read.push(path.clone());
                Kind::Folder
            } else if about.is_symlink() {
                let to = dir.read_link_contents(&name)?;
                match to.to_str().filter(|to| cfg!(unix) && stays(to, &path)) {
                    Some(to) => Kind::Link(to.to_owned()),
                    None => {
                        return no(format!(
                            "{called} has a link to something outside it ({}).",
                            shown(&path)
                        ));
                    }
                }
            } else if about.is_file() {
                let mut how = OpenOptions::new();
                // (Not blocking: it may be a pipe by now, and nobody may ever write to that.)
                how.read(true).follow(FollowSymlinks::No).nonblock(true);
                let file = dir.open_with(&name, &how)?;
                let about = file.metadata()?;
                if !about.is_file() {
                    return not_a_file();
                }
                if about.len() > left {
                    return too_big();
                }
                let mut bytes = Vec::new();
                let mut size = about.len();
                if reads != As::Look || is_a_skill_s(&path) {
                    // It may have grown since.
                    size = file.take(left + 1).read_to_end(&mut bytes)? as u64;
                    if size > left {
                        return too_big();
                    }
                }
                left -= size;
                Kind::File {
                    runs: runs(&about),
                    bytes,
                }
            } else {
                return not_a_file();
            };
            entries.push(Entry { path, kind });
            if entries.len() > most_files {
                return no(format!("{called} has more than {most_files} files in it."));
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    if reads != As::Copy {
        tops(&entries)?;
    }
    Ok(entries)
}

/// (Agents look for skills in every folder of one too.)
pub(crate) fn is_a_skill_s(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    // As a disk does that takes `ſ` for `s`.
    name.to_uppercase().to_lowercase() == "skill.md"
}

/// Whether every SKILL.md is one to be read, not run.
pub(crate) fn tops(entries: &[Entry]) -> Result<(), Refusal> {
    for entry in entries.iter().filter(|entry| is_a_skill_s(&entry.path)) {
        match &entry.kind {
            Kind::File { bytes, .. } => only_text(&entry.path, bytes)?,
            // What it leads to could be anything in there.
            Kind::Link(_) => {
                return no(format!(
                    "{} is a link. Put the file itself there.",
                    shown(&entry.path)
                ));
            }
            Kind::Folder => {}
        }
    }
    Ok(())
}

/// The lines on top of a SKILL.md may name a language other than YAML, and some agents then run them while they only list their skills.
fn only_text(path: &str, bytes: &[u8]) -> Result<(), Refusal> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return no(format!("{} isn’t plain text.", shown(path)));
    };
    // Each agent passes over other characters before it.
    let odd = |c: char| c.is_whitespace() || crate::is_unseen(c);
    let Some(rest) = text.trim_start_matches(odd).strip_prefix("---") else {
        return Ok(());
    };
    let line = rest.split('\n').next().unwrap_or_default();
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.starts_with('-') || line.trim_matches([' ', '\t']).is_empty() {
        return Ok(());
    }
    no(format!(
        "The top of {} is a program, not text.",
        shown(path)
    ))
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

#[cfg(unix)]
fn runs(about: &Metadata) -> bool {
    use cap_std::fs::PermissionsExt as _;
    about.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn runs(_: &Metadata) -> bool {
    false
}
