//! A project's own skills: folders with a SKILL.md that only its chats load, whichever agent runs them.

use crate::copies::{self, erase};
use crate::take::{As, Entry, Kind, open_real, take};
use crate::{HALF_MADE, Kit, MAX_SKILLS, Refusal, is_closed, is_unseen, line, no, shown};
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

/// A skill that is only a text.
#[derive(Debug, Clone, Copy)]
pub struct Written<'a> {
    /// In small letters, digits and dashes.
    pub name: &'a str,
    /// When agents use it, in a line.
    pub description: &'a str,
    pub text: &'a str,
}

impl Written<'_> {
    /// Its SKILL.md. Its head is only ever these two lines: some agents take from there what they may do unasked.
    pub fn file(&self) -> String {
        let line = |text: &str| {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut text = text.replace('\\', "/").replace('"', "'");
            // Claude Code takes these for the end of the head, in the middle of a line too.
            while text.contains("---") {
                text = text.replace("---", "--");
            }
            text
        };
        format!(
            "---\nname: {}\ndescription: \"{}\"\n---\n\n{}\n",
            dashed(self.name),
            line(self.description),
            self.text.trim_matches('\n')
        )
    }
}

impl Kit {
    pub(crate) fn skills_folder(&self) -> PathBuf {
        self.folder.join("skills")
    }

    /// By name. One that can't be read says so, and leaves the others.
    pub fn skills(&self) -> Result<Vec<Skill>, Refusal> {
        let off = self.lists()?.skills_off;
        let folder = self.skills_folder();
        let mut skills = Vec::new();
        for id in names(&folder)? {
            let folder = folder.join(&id);
            let (front, problem) = match copies::read(&folder, As::Look) {
                Ok(entries) => match front(&entries) {
                    Some(front) => {
                        let problem = front.problem();
                        (front, problem)
                    }
                    None => (Front::default(), Some("Its SKILL.md is gone.".into())),
                },
                Err(why) => (Front::default(), Some(why.0)),
            };
            skills.push(Skill {
                is_on: !off.contains(&id),
                name: front.name_or(&id),
                description: front.about(),
                id,
                problem,
                folder,
            });
        }
        skills.sort_by_key(|skill| skill.name.to_lowercase());
        Ok(skills)
    }

    /// Copies the skill in the folder `picked`, which stays as it is. Its id here. `closed`: Aere's own folder that no agent may read.
    pub fn add_skill(&self, picked: &Path, closed: Option<&Path>) -> Result<String, Refusal> {
        let isnt_there = |_| Refusal("That folder isn’t there.".into());
        let picked = loft_config::canonicalize(picked).map_err(isnt_there)?;
        if is_closed(&picked, closed) {
            return no("Aere’s own files are in there. Pick a folder inside it.");
        }
        let called = picked.file_name().unwrap_or_default().to_string_lossy();
        let entries = take(&open_real(&picked).map_err(isnt_there)?, &called, As::Skill)?;
        let Some(front) = front(&entries) else {
            return no(format!(
                "{} has no SKILL.md. Pick the folder that has one.",
                shown(&called)
            ));
        };
        if let Some(problem) = front.problem() {
            return no(problem);
        }
        self.keep(&entries, front.name.unwrap_or_default())
    }

    /// Adds a skill that is this and nothing else. Its id here.
    pub fn write_skill(&self, skill: &Written) -> Result<String, Refusal> {
        let file = Entry {
            path: "SKILL.md".into(),
            kind: Kind::File {
                runs: false,
                bytes: skill.file().into_bytes(),
            },
        };
        self.keep(&[file], skill.name.to_owned())
    }

    /// Whether the skill `id` is still what [`Self::write_skill`] made of it. `None`: it isn't there.
    pub fn is_as_written(&self, id: &str, skill: &Written) -> Result<Option<bool>, Refusal> {
        if !names(&self.skills_folder())?.iter().any(|name| name == id) {
            return Ok(None);
        }
        let entries = copies::read(&self.skills_folder().join(id), As::Skill)?;
        let is_it = |entry: &Entry| {
            let Kind::File { bytes, .. } = &entry.kind else {
                return false;
            };
            entry.path == "SKILL.md" && *bytes == skill.file().as_bytes()
        };
        Ok(Some(matches!(&entries[..], [only] if is_it(only))))
    }

    fn keep(&self, entries: &[Entry], name: String) -> Result<String, Refusal> {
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
        let making = folder.join(format!("{HALF_MADE}{}", Uuid::new_v4()));
        let made = copies::write(entries, &making).map_err(Refusal::from);
        let made = made.and_then(|()| {
            let _alone = self.alone();
            let now = names(&folder)?;
            let same = |skill: &Skill| skill.name.to_lowercase() == name.to_lowercase();
            if self.skills()?.iter().any(same) {
                return no(format!("This project already has a skill called {name}."));
            }
            if now.len() >= MAX_SKILLS {
                return no(format!(
                    "A project can have {MAX_SKILLS} skills of its own."
                ));
            }
            // Other names can come to the same letters, as all in Japanese do.
            let id = std::iter::once(id.clone())
                .chain((2..).map(|n| format!("{id}-{n}")))
                .find(|id| !now.contains(id))
                .unwrap_or_default();
            // One of that name may have been turned off, and then removed.
            let mut lists = self.lists()?;
            if lists.skills_off.contains(&id) {
                lists.skills_off.retain(|off| *off != id);
                self.save_lists(&lists)?;
            }
            fs::rename(&making, folder.join(&id))?;
            Ok(id)
        });
        if made.is_err() {
            _ = erase(&making);
        }
        made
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

    /// The person may have changed its files here, so it can be put back until something else is removed, for a day.
    pub fn remove_skill(&self, id: &str) -> Result<Removed, Refusal> {
        let _alone = self.alone();
        self.has_skill(id)?;
        let removed = self.folder.join("removed");
        erase(&removed)?;
        loft_config::private_dir(&removed)?;
        // (The folder it is put in has its time from this.)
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

/// Whether it is a skill that was being added.
pub(crate) fn is_half_made(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| name.starts_with(HALF_MADE))
}

/// The folders in `folder`, but for hidden ones and links.
pub(crate) fn names(folder: &Path) -> io::Result<Vec<String>> {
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
pub(crate) fn dashed(name: &str) -> String {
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

const MAX_NAME: usize = 100;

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
            (Some(name), Some(_)) if name.chars().any(is_unseen) => {
                return Some("Its name has a hidden character in it.".into());
            }
            (Some(name), Some(_)) if name.chars().count() > MAX_NAME => {
                return Some(format!("Its name is longer than {MAX_NAME} characters."));
            }
            (Some(_), Some(_)) => return None,
            (Some(_), None) => "a description",
            (None, Some(_)) => "a name",
            (None, None) => "a name and a description",
        };
        Some(format!("Its SKILL.md needs {missing} at the top."))
    }

    fn name_or(&self, id: &str) -> String {
        shown(self.name.as_deref().unwrap_or(id))
    }

    /// What is shown of the description.
    fn about(&self) -> String {
        const MOST: usize = 1_000;
        let about = self.description.as_deref().unwrap_or_default();
        let mut seen: String = about
            .chars()
            .filter(|c| !is_unseen(*c))
            .take(MOST)
            .collect();
        if about.chars().nth(MOST).is_some() {
            seen.push('…');
        }
        seen
    }
}

/// `None`: the folder has no SKILL.md.
fn front(entries: &[Entry]) -> Option<Front> {
    let file = entries.iter().find(|entry| entry.path == "SKILL.md")?;
    let Kind::File { bytes, .. } = &file.kind else {
        return None;
    };
    // (It is text, or it wouldn't have been taken.)
    std::str::from_utf8(bytes).ok().map(read_front)
}

/// What the Markdown file of a skill, a command or a helper agent says above its text: its name, and what it is for. In words that can be
/// shown.
pub fn about(file: &Path) -> (Option<String>, Option<String>) {
    let front = read_front(&start_of(file));
    let shown = |text: Option<String>| {
        let text = line(&text?, MAX_ABOUT);
        (!text.is_empty()).then_some(text)
    };
    (shown(front.name), shown(front.description))
}

/// The first words of a file. Nothing of what is none.
pub fn start_of(file: &Path) -> String {
    use std::io::Read as _;
    // (Not a pipe, which would be waited for.)
    if !fs::metadata(file).is_ok_and(|about| about.is_file()) {
        return String::new();
    }
    let mut start = Vec::new();
    let read = fs::File::open(file).map(|file| file.take(16 << 10).read_to_end(&mut start));
    match read {
        Ok(Ok(_)) => String::from_utf8_lossy(&start).into_owned(),
        _ => String::new(),
    }
}

/// Copies the skill in the folder `picked` into `skills`, a folder that an agent looks for them in. Where it is then. `closed`: Aere's own
/// folder that no agent may read.
pub fn copy_skill(picked: &Path, skills: &Path, closed: Option<&Path>) -> Result<PathBuf, Refusal> {
    let isnt_there = |_| Refusal("That folder isn’t there.".into());
    let picked = loft_config::canonicalize(picked).map_err(isnt_there)?;
    if is_closed(&picked, closed) {
        return no("Aere’s own files are in there. Pick a folder inside it.");
    }
    let name = picked.file_name().unwrap_or_default();
    let called = shown(&name.to_string_lossy());
    let entries = take(&open_real(&picked).map_err(isnt_there)?, &called, As::Skill)?;
    if front(&entries).is_none() {
        return no(format!(
            "{called} has no SKILL.md, so it isn’t a skill. Pick the folder that holds SKILL.md."
        ));
    }
    fs::create_dir_all(skills)?;
    let skills = loft_config::canonicalize(skills)?;
    if picked.parent() == Some(&skills) {
        return no(format!("{called} is already in that skills folder."));
    }
    let to = skills.join(name);
    if to.symlink_metadata().is_ok() {
        return no(format!("There’s already a skill called {called} there."));
    }
    // (Whole or not at all: an agent may look just now. It doesn't look at one with a dot.)
    let making = skills.join(format!("{HALF_MADE}{}", Uuid::new_v4()));
    let made = copies::write(&entries, &making).and_then(|()| fs::rename(&making, &to));
    if let Err(err) = made {
        _ = erase(&making);
        return Err(err.into());
    }
    Ok(to)
}

/// Of what a file says of itself.
const MAX_ABOUT: usize = 1000;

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
