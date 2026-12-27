//! A project's own skills: folders with a SKILL.md that only its chats load, whichever agent runs them.

use crate::copies::{self, Limits, erase};
use crate::{Kit, MAX_SKILLS, Refusal, no, read};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// A skill as its files are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Its folder's name.
    pub id: String,
    /// What its SKILL.md calls it, and when agents should use it.
    pub name: String,
    pub description: String,
    pub is_on: bool,
    /// Why agents can't be given it.
    pub problem: Option<String>,
    pub folder: PathBuf,
}

/// One that was removed, to be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed(pub String);

impl Kit {
    pub(crate) fn skills_folder(&self) -> PathBuf {
        self.folder.join("skills")
    }

    /// By name.
    pub fn skills(&self) -> Result<Vec<Skill>, Refusal> {
        let off = self.lists()?.skills_off;
        let folder = self.skills_folder();
        let mut skills = Vec::new();
        for id in names(&folder)? {
            let folder = folder.join(&id);
            let front = front(&folder)?;
            let problem = match &front {
                Some(front) => front.problem(),
                None => Some("Its SKILL.md is gone.".into()),
            };
            let problem = problem.or_else(|| {
                let found = copies::check(&folder, Limits::SKILL);
                found.err().map(|why| why.0)
            });
            let front = front.unwrap_or_default();
            skills.push(Skill {
                is_on: !off.contains(&id),
                name: front.name.unwrap_or_else(|| id.clone()),
                description: front.description.unwrap_or_default(),
                id,
                problem,
                folder,
            });
        }
        skills.sort_by_key(|skill| skill.name.to_lowercase());
        Ok(skills)
    }

    /// Copies the skill in the folder `picked`, which stays as it is. Its id here.
    pub fn add_skill(&self, picked: &Path) -> Result<String, Refusal> {
        let picked = fs::canonicalize(picked).or_else(|_| no("That folder isn’t there."))?;
        let called = picked.file_name().unwrap_or_default().to_string_lossy();
        let Some(front) = front(&picked)? else {
            return no(format!(
                "{called} has no SKILL.md. Pick the folder that has one."
            ));
        };
        if let Some(problem) = front.problem() {
            return no(problem);
        }
        let name = front.name.unwrap_or_default();
        let id = dashed(&name);
        if id == "aere" || id.starts_with("aere-") {
            return no(format!(
                "“{name}” is one of Aere’s own skills. Give yours another name."
            ));
        }
        let folder = self.skills_folder();
        self.make()?;
        loft_config::private_dir(&folder)?;
        // Outside the lock: it may be large, and nobody else knows of it.
        let making = folder.join(format!(".adding-{}", Uuid::new_v4()));
        copies::check(&picked, Limits::SKILL)?;
        let made = copies::copy(&picked, &making, Limits::SKILL).and_then(|()| {
            let _alone = self.alone();
            let now = names(&folder)?;
            if now.contains(&id) {
                return no(format!("This project already has a skill called {name}."));
            }
            if now.len() >= MAX_SKILLS {
                return no(format!(
                    "A project can have {MAX_SKILLS} skills of its own."
                ));
            }
            // One of that name may have been turned off, and then removed.
            let mut lists = self.lists()?;
            if lists.skills_off.contains(&id) {
                lists.skills_off.retain(|off| *off != id);
                self.save_lists(&lists)?;
            }
            Ok(fs::rename(&making, folder.join(&id))?)
        });
        if made.is_err() {
            _ = erase(&making);
        }
        made.map(|()| id)
    }

    pub fn turn_skill(&self, id: &str, is_on: bool) -> Result<(), Refusal> {
        let _alone = self.alone();
        self.has_skill(id)?;
        let mut lists = self.lists()?;
        lists.skills_off.retain(|off| off != id);
        if !is_on {
            lists.skills_off.push(id.to_owned());
        }
        self.save_lists(&lists)
    }

    /// The person may have changed its files here, so it can be put back until something else is removed.
    pub fn remove_skill(&self, id: &str) -> Result<Removed, Refusal> {
        let _alone = self.alone();
        self.has_skill(id)?;
        let removed = self.folder.join("removed");
        erase(&removed)?;
        loft_config::private_dir(&removed)?;
        fs::rename(self.skills_folder().join(id), removed.join(id))?;
        Ok(Removed(id.to_owned()))
    }

    pub fn put_back(&self, Removed(id): &Removed) -> Result<(), Refusal> {
        let _alone = self.alone();
        let removed = self.folder.join("removed");
        if !names(&removed)?.contains(id) {
            return no("That skill isn’t there any more.");
        }
        let now = names(&self.skills_folder())?;
        if now.contains(id) || now.len() >= MAX_SKILLS {
            return no("Another skill took its place.");
        }
        Ok(fs::rename(removed.join(id), self.skills_folder().join(id))?)
    }

    /// (No name leads out of the folder: it is one of those in it.)
    fn has_skill(&self, id: &str) -> Result<(), Refusal> {
        if names(&self.skills_folder())?.iter().any(|name| name == id) {
            return Ok(());
        }
        no("That skill isn’t there any more.")
    }
}

/// The folders in `folder`, but for hidden ones and links.
fn names(folder: &Path) -> io::Result<Vec<String>> {
    let all = match fs::read_dir(folder) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        all => all?,
    };
    let mut names = Vec::new();
    for entry in all {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Ok(name) = entry.file_name().into_string()
            && !name.starts_with('.')
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// A name in small letters, digits and dashes.
fn dashed(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() == 64 {
            break;
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "skill" } else { out }.to_owned()
}

/// The lines on top of a SKILL.md.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Front {
    pub name: Option<String>,
    pub description: Option<String>,
}

impl Front {
    /// Agents choose a skill by these two: one without either is never used, or not loaded at all.
    fn problem(&self) -> Option<String> {
        let missing = match (&self.name, &self.description) {
            (Some(_), Some(_)) => return None,
            (Some(_), None) => "a description",
            (None, Some(_)) => "a name",
            (None, None) => "a name and a description",
        };
        Some(format!("Its SKILL.md needs {missing} at the top."))
    }
}

/// `None`: the folder has no SKILL.md.
fn front(folder: &Path) -> Result<Option<Front>, Refusal> {
    const MAX: u64 = 1024 * 1024;
    let file = folder.join("SKILL.md");
    match fs::metadata(&file) {
        Ok(found) if found.is_file() && found.len() <= MAX => {}
        Ok(_) => return Ok(Some(Front::default())),
        Err(_) => return Ok(None),
    }
    match read(&file) {
        Ok(text) => Ok(text.map(|text| read_front(&text))),
        // (Not text.)
        Err(err) if err.kind() == io::ErrorKind::InvalidData => Ok(Some(Front::default())),
        Err(err) => Err(err.into()),
    }
}

/// As much YAML as these lines have: plain, quoted, folded and literal text.
pub(crate) fn read_front(text: &str) -> Front {
    let mut front = Front::default();
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    if lines.next().is_none_or(|line| line.trim_end() != "---") {
        return front;
    }
    while let Some(line) = lines.next() {
        if line.trim_end() == "---" {
            return front;
        }
        let Some((key, value)) = line
            .split_once(':')
            .filter(|_| !line.starts_with([' ', '\t', '#']))
        else {
            continue;
        };
        // What goes on in the lines below, further in.
        let mut more = Vec::new();
        while let Some(next) =
            lines.next_if(|next| next.starts_with([' ', '\t']) || next.trim().is_empty())
        {
            more.push(next.trim());
        }
        let value = value.trim();
        let is_block = value.starts_with(['>', '|']);
        let first = if is_block { "" } else { value };
        let whole = std::iter::once(first)
            .chain(more)
            .filter(|line| !line.is_empty());
        let whole = whole.collect::<Vec<_>>().join(" ");
        let whole = if is_block { whole } else { unquoted(&whole) };
        let whole = Some(whole.trim().to_owned()).filter(|whole| !whole.is_empty());
        match key.trim() {
            "name" => front.name = whole,
            "description" => front.description = whole,
            _ => {}
        }
    }
    // It never ended, so it was none.
    Front::default()
}

fn unquoted(text: &str) -> String {
    let inner = |quote: char| text.strip_prefix(quote)?.strip_suffix(quote);
    match (inner('"'), inner('\'')) {
        (Some(text), _) => text.replace("\\\"", "\"").replace("\\\\", "\\"),
        (_, Some(text)) => text.replace("''", "'"),
        _ => match text.find(" #") {
            Some(end) => text[..end].to_owned(),
            None => text.to_owned(),
        },
    }
}
