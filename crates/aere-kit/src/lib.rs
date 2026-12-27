//! What a project has of its own for its agents: the person's instructions, folders beside its own, and skills. In the layout of today's
//! Aere (`ProjectKit` in sskarz/aere-browser), but one file for the lists:
//!
//! ```text
//! <kits>/<project>/instructions.md     the person's words for every chat of the project, as they wrote them
//!                 /kit.json            its folders, and the skills that are off
//!                 /skills/<skill>/     a copy of what the person picked, with its SKILL.md
//!                 /removed/<id>/       a skill that was removed, while that can be undone
//! <copies>/<project>/<what>-<layout>/  what an agent is given: read-only, and named after what is in it
//! ```
//!
//! Only the person changes any of it: whoever calls sees to that. Nothing here runs an agent or knows the time.
//!
//! An agent is never given the project's own files, or it could change what the project's other chats are taught. It gets a copy
//! ([`Copies`]), which is compared with its name each time a chat starts and made again when it isn't as it was made.

mod copies;
mod skills;
#[cfg(test)]
mod tests;

pub use copies::{Copies, Copy, Layout, Made};
pub use skills::{Removed, Skill};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

/// Longer ones cost every chat too much of what it can hold.
pub const MAX_INSTRUCTIONS: usize = 4_000;
pub const MAX_FOLDERS: usize = 20;
pub const MAX_SKILLS: usize = 20;
pub const MAX_SKILL_FILES: usize = 500;
pub const MAX_SKILL_BYTES: u64 = 20 * 1024 * 1024;

/// Why it can't be, in a sentence for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub String);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

impl From<io::Error> for Refusal {
    fn from(err: io::Error) -> Self {
        Self(format!("Aere couldn’t save or read it: {err}"))
    }
}

pub(crate) fn no<T>(why: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal(why.into()))
}

/// A folder the project's agents may work in beside its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub path: PathBuf,
    pub added_at_ms: i64,
}

/// `kit.json`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Lists {
    folders: Vec<Folder>,
    /// By the names of their folders.
    skills_off: Vec<String>,
}

/// The kits of all projects.
#[derive(Debug, Clone)]
pub struct Kits {
    folder: PathBuf,
    /// One change at a time. (The folder is one engine's.)
    lock: Arc<Mutex<()>>,
}

impl Kits {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            lock: Arc::default(),
        }
    }

    pub fn of(&self, project: Uuid) -> Kit {
        Kit {
            folder: self.folder.join(project.to_string()),
            lock: self.lock.clone(),
        }
    }
}

/// What one project has.
#[derive(Debug, Clone)]
pub struct Kit {
    folder: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl Kit {
    fn alone(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn make(&self) -> io::Result<()> {
        loft_config::private_dir(&self.folder)
    }

    fn lists(&self) -> Result<Lists, Refusal> {
        match read(&self.folder.join("kit.json"))? {
            // (Never written over when it can't be read: the person would lose the lists.)
            Some(text) => serde_json::from_str(&text)
                .or_else(|err| no(format!("The project’s list of folders is damaged: {err}"))),
            None => Ok(Lists::default()),
        }
    }

    fn save_lists(&self, lists: &Lists) -> Result<(), Refusal> {
        self.make()?;
        let text = serde_json::to_vec_pretty(lists).map_err(io::Error::other)?;
        Ok(loft_config::replace_private(
            &self.folder.join("kit.json"),
            &text,
        )?)
    }

    /// Empty when there are none.
    pub fn instructions(&self) -> Result<String, Refusal> {
        Ok(read(&self.folder.join("instructions.md"))?.unwrap_or_default())
    }

    /// Saves them as they are. Nothing but blanks is none. `over`: what the person was shown, so that nothing they didn't see goes.
    pub fn save_instructions(&self, text: &str, over: &str) -> Result<(), Refusal> {
        let extra = text.chars().count().saturating_sub(MAX_INSTRUCTIONS);
        if extra > 0 {
            let characters = if extra == 1 {
                "character"
            } else {
                "characters"
            };
            return no(format!(
                "That’s {extra} {characters} too many. Longer notes fit in a note or a skill."
            ));
        }
        if text.contains('\0') {
            return no("There is a hidden character in it. Paste it as plain text.");
        }
        let _alone = self.alone();
        if self.instructions()? != over {
            return no("They were changed in another window meanwhile.");
        }
        let file = self.folder.join("instructions.md");
        if text.trim().is_empty() {
            return match std::fs::remove_file(file) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.into()),
                _ => Ok(()),
            };
        }
        self.make()?;
        Ok(loft_config::replace_private(&file, text.as_bytes())?)
    }

    pub fn folders(&self) -> Result<Vec<Folder>, Refusal> {
        Ok(self.lists()?.folders)
    }

    /// `own`: the project's own folder, which needs no adding. `closed`: Aere's own, which no agent may read.
    pub fn add_folder(
        &self,
        picked: &Path,
        own: &Path,
        closed: Option<&Path>,
        now_ms: i64,
    ) -> Result<(), Refusal> {
        let is_there = picked.is_absolute() && picked.is_dir();
        let Some(path) = is_there
            .then(|| loft_config::canonicalize(picked).ok())
            .flatten()
        else {
            return no("That folder isn’t there.");
        };
        if path.to_str().is_none() {
            return no("Agents can’t read that folder’s name.");
        }
        let whole =
            |path: &Path| loft_config::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        if path == whole(own) {
            return no("That is the project’s own folder.");
        }
        if let Some(closed) = closed.map(whole)
            && (path.starts_with(&closed) || closed.starts_with(&path))
        {
            return no("Aere’s own files are in there. Pick a folder inside it.");
        }
        let _alone = self.alone();
        let mut lists = self.lists()?;
        if lists.folders.iter().any(|folder| folder.path == path) {
            return no("The project has that folder already.");
        }
        if lists.folders.len() >= MAX_FOLDERS {
            return no(format!(
                "A project can have {MAX_FOLDERS} folders beside its own."
            ));
        }
        lists.folders.push(Folder {
            path,
            added_at_ms: now_ms,
        });
        self.save_lists(&lists)
    }

    /// The folder itself stays where it is. Fine when it isn't in the list.
    pub fn remove_folder(&self, path: &Path) -> Result<(), Refusal> {
        let _alone = self.alone();
        let mut lists = self.lists()?;
        lists.folders.retain(|folder| folder.path != path);
        self.save_lists(&lists)
    }

    /// The project was removed.
    pub fn forget(&self) -> io::Result<()> {
        let _alone = self.alone();
        copies::erase(&self.folder)
    }
}

/// `None`: there is no such file.
fn read(file: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}
