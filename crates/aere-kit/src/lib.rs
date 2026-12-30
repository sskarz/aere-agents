//! What a project has of its own for its agents: the person's instructions, skills, and tools. In the layout of today's
//! Aere (`ProjectKit` in sskarz/aere-browser), but one file for the lists:
//!
//! ```text
//! <kits>/<project>/instructions.md     the person's words for every chat of the project, as they wrote them
//!                 /kit.json            the skills that are off
//!                 /shared.json         what agents have for every chat, and the project's go without (shared.rs)
//!                 /tools.json          its own MCP servers, and beside it their keys (tools.rs)
//!                 /skills/<skill>/     a copy of what the person picked, with its SKILL.md
//!                 /plugins.json, /plugins/<id>/   what they added from a marketplace (plugins.rs)
//!                 /changes.json        whether its agents may change any of it, and what they did (changes.rs)
//!                 /removed/<id>/       a skill that was removed, for a day
//! <copies>/<project>/<what>-<layout>/  what an agent is given: read-only, and named after what is in it
//! ```
//!
//! Only the person changes any of it, or an agent with their yes: whoever calls sees to that. Nothing here runs an agent or knows the time.
//!
//! An agent is never given the project's own files, or it could change what the project's other chats are taught. It gets a copy
//! ([`Copies`]), which is compared with its name each time a chat starts and made again when it isn't as it was made.

mod changes;
mod contents;
mod copies;
mod files;
mod plugins;
#[cfg(test)]
mod plugins_tests;
mod shared;
mod skills;
mod take;
#[cfg(test)]
mod tests;
mod tools;

pub use changes::{Changes, MAX_CHANGES};
pub use contents::{Contents, Hook, MANIFESTS, PluginServer, PluginSkill, When, Wish, line};
pub use copies::{Copies, Copy, Held, Layout, Made, Place};
pub use files::{File, Files, folded, parts, too_big};
pub use plugins::{
    CODEX_REPO, Changed, Fetched, MAX_PLUGINS, Market, Offer, Plugin, PluginOut, Source,
};
pub use shared::ByAgent;
pub use skills::{Removed, Skill, Written, about, copy_skill, start_of};
pub use tools::{Draft, Found, Keys, Origin, PartOf, SignIn, TakenOut, Tool};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

/// Longer ones cost every chat too much of what it can hold.
pub const MAX_INSTRUCTIONS: usize = 4_000;
pub const MAX_SKILLS: usize = 20;
pub const MAX_SKILL_FILES: usize = 500;
pub const MAX_SKILL_BYTES: u64 = 20 * 1024 * 1024;
pub const MAX_PLUGIN_FILES: usize = 2_000;
pub const MAX_PLUGIN_BYTES: u64 = 50 * 1024 * 1024;

/// What the name of something begins with that is being added, or on its way out.
const HALF_MADE: &str = ".adding-";

/// What was removed goes for good after this long.
const UNDO_FOR: Duration = Duration::from_secs(24 * 60 * 60);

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

/// `name` as an id: in small letters, digits and dashes. `None`: there is none of those in it.
pub fn dashed_name(name: &str) -> Option<String> {
    name.contains(|c: char| c.is_ascii_alphanumeric())
        .then(|| skills::dashed(name))
}

/// What can't be seen, or turns the text around it.
pub(crate) use aere_servers::words::is_unseen;

/// A name out of somebody's files, in a sentence: a "?" for what can't be seen, and no longer than a line.
pub(crate) fn shown(name: &str) -> String {
    const MOST: usize = 120;
    let seen = |c| if is_unseen(c) { '?' } else { c };
    let mut out: String = name.chars().take(MOST).map(seen).collect();
    if name.chars().nth(MOST).is_some() {
        out.push('…');
    }
    out
}

/// Its real path, or as it is when there is nothing.
fn whole(path: &Path) -> PathBuf {
    loft_config::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// Whether `path` is in Aere's own folder, or around it.
fn is_closed(path: &Path, closed: Option<&Path>) -> bool {
    let closed = closed.map(whole);
    closed.is_some_and(|closed| path.starts_with(&closed) || closed.starts_with(path))
}

/// `kit.json`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Lists {
    /// By the names of their folders.
    skills_off: Vec<String>,
}

/// The kits of all projects.
#[derive(Debug, Clone)]
pub struct Kits {
    folder: PathBuf,
    /// One change at a time. (The folder is one engine's.)
    lock: Arc<Mutex<()>>,
    taken: Arc<tools::Taken>,
    taken_plugins: Arc<plugins::Taken>,
}

impl Kits {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            lock: Arc::default(),
            taken: Arc::default(),
            taken_plugins: Arc::default(),
        }
    }

    pub fn of(&self, project: Uuid) -> Kit {
        Kit {
            folder: self.folder.join(project.to_string()),
            lock: self.lock.clone(),
            taken: self.taken.clone(),
            taken_plugins: self.taken_plugins.clone(),
        }
    }

    /// The names, by their agents, of what moved into any project: it can go back. So can one that was taken out there and can be put back.
    pub fn moved_in(&self) -> Result<ByAgent, Refusal> {
        let mut all = ByAgent::new();
        let mut notes = |origin: Origin| {
            for agent in origin.agents {
                all.entry(agent).or_default().insert(origin.name.clone());
            }
        };
        for folder in copies::inside(&self.folder)? {
            let kit = Kit {
                folder,
                lock: self.lock.clone(),
                taken: self.taken.clone(),
                taken_plugins: self.taken_plugins.clone(),
            };
            let tools = kit.tools()?.into_iter();
            tools.filter_map(|tool| tool.origin).for_each(&mut notes);
        }
        self.taken.origins().into_iter().for_each(notes);
        Ok(all)
    }

    /// Takes away what was removed a while ago, and what an engine that stopped left half made.
    pub fn tidy(&self, now: SystemTime) -> io::Result<()> {
        let _alone = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let is_over = |path: &Path| {
            let since = std::fs::symlink_metadata(path).and_then(|about| about.modified());
            since.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > UNDO_FOR))
        };
        // (A plugin's files are as old as they were in the project. How long they wait isn't this one's to say.)
        let waiting = self.taken_plugins.files();
        let mut ended = Ok(());
        for kit in copies::inside(&self.folder)? {
            let mut over = vec![kit.join("removed")];
            for of in ["skills", "plugins"] {
                let all = copies::inside(&kit.join(of)).unwrap_or_default();
                over.extend(all.into_iter().filter(|path| skills::is_half_made(path)));
            }
            over.retain(|path| is_over(path) && !waiting.contains(path));
            for path in over {
                // One that can't go doesn't keep the others.
                ended = ended.and(copies::erase(&path));
            }
        }
        ended
    }
}

/// What one project has.
#[derive(Debug, Clone)]
pub struct Kit {
    folder: PathBuf,
    lock: Arc<Mutex<()>>,
    taken: Arc<tools::Taken>,
    taken_plugins: Arc<plugins::Taken>,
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
                .or_else(|err| no(format!("The project’s list of skills is damaged: {err}"))),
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

    /// Why the text can't be a project's instructions.
    pub fn check_instructions(text: &str) -> Result<(), Refusal> {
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
        Ok(())
    }

    /// Saves them as they are. Nothing but blanks is none. `over`: what the person was shown, so that nothing they didn't see goes.
    pub fn save_instructions(&self, text: &str, over: &str) -> Result<(), Refusal> {
        Self::check_instructions(text)?;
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

    /// The project was removed.
    pub fn forget(&self) -> io::Result<()> {
        let _alone = self.alone();
        self.forget_taken();
        self.forget_taken_plugins();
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
