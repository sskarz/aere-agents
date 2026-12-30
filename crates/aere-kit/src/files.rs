//! A plugin's files, held in memory from the moment they are unpacked until they are written into the project.
//!
//! Nobody wrote them for us: names are looked at before anything is made of them, links become copies of what they lead to, and there is
//! only so much of it. Two names that a Mac's disk takes for one are refused, or what is shown here could be another file than the one an
//! agent reads there.

use crate::take::{As, Entry, Kind, open_real, stays, take};
use crate::{MAX_PLUGIN_BYTES, MAX_PLUGIN_FILES, Refusal, is_unseen, no, shown};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use unicode_normalization::UnicodeNormalization as _;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Whether it may be started.
    pub runs: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Files {
    /// By the names on the way to each, with `/` between them.
    files: BTreeMap<String, File>,
    /// How each file and folder is written, by what a disk that knows no capitals makes of it.
    names: HashMap<String, String>,
    /// To be followed once all are there.
    links: Vec<(String, String)>,
    /// The links that lead to nothing here.
    lost: BTreeSet<String>,
    bytes: u64,
}

pub fn too_big<T>() -> Result<T, Refusal> {
    no(format!(
        "It’s too big for a project (more than {MAX_PLUGIN_FILES} files or {} MB).",
        MAX_PLUGIN_BYTES / 1024 / 1024
    ))
}

/// (A Mac also takes the two ways of writing an "é" for one.)
pub fn folded(path: &str) -> String {
    let same: String = path.nfc().collect();
    same.to_uppercase().to_lowercase().nfc().collect()
}

/// How many folders may be in each other, and how long all of their names may be. (Every one on the way to a file is remembered.)
const MAX_DEPTH: usize = 40;
const MAX_NAME: usize = 1000;
/// How long a chain of links may be.
const MAX_LINKED: usize = 40;

/// "a/b/" as its names. Refused: one that could lead elsewhere, here or on another system.
pub fn parts(path: &str) -> Result<Vec<&str>, Refusal> {
    let names = path.split('/').filter(|name| !matches!(*name, "" | "."));
    let names: Vec<&str> = names.collect();
    let is_odd = |name: &&str| {
        *name == ".."
            || name.contains('\\')
            || name.chars().any(is_unseen)
            || cfg!(windows) && !aere_fetch::is_plain(name)
    };
    let is_long = names.len() > MAX_DEPTH || path.len() > MAX_NAME;
    if path.starts_with('/') || is_long || names.iter().any(is_odd) {
        return no("The plugin has a file with a name Aere can’t use.");
    }
    Ok(names)
}

/// What no agent has a use for.
fn is_left_out(names: &[&str]) -> bool {
    let is_it = |name: Option<&&str>, one: &str| name.is_some_and(|name| folded(name) == one);
    names.iter().any(|name| folded(name) == ".git")
        || is_it(names.first(), "__macosx")
        || is_it(names.last(), ".ds_store")
}

impl Files {
    /// Whether a file of `size` more bytes has room.
    pub fn has_room(&self, size: u64) -> bool {
        self.files.len() + self.links.len() < MAX_PLUGIN_FILES
            && self.bytes.saturating_add(size) <= MAX_PLUGIN_BYTES
    }

    /// Whether a file there would be kept.
    pub fn takes(path: &str) -> Result<bool, Refusal> {
        let names = parts(path)?;
        Ok(!names.is_empty() && !is_left_out(&names))
    }

    pub fn add(&mut self, path: &str, file: File) -> Result<(), Refusal> {
        let names = parts(path)?;
        if names.is_empty() || is_left_out(&names) {
            return Ok(());
        }
        if !self.has_room(file.bytes.len() as u64) {
            return too_big();
        }
        let twice = || no("The plugin has two files that a Mac would take for one.");
        for count in 1..=names.len() {
            let way = names[..count].join("/");
            // (Something can't be a file and a folder.)
            let is_file = count == names.len();
            if !is_file && self.files.contains_key(&way) || is_file && self.is_folder(&way) {
                return twice();
            }
            let known = self
                .names
                .entry(folded(&way))
                .or_insert_with(|| way.clone());
            if *known != way {
                return twice();
            }
        }
        self.bytes += file.bytes.len() as u64;
        if self.files.insert(names.join("/"), file).is_some() {
            return twice();
        }
        Ok(())
    }

    /// A link at `path` to `to`, as it is written there.
    pub fn add_link(&mut self, path: &str, to: String) -> Result<(), Refusal> {
        let names = parts(path)?;
        if names.is_empty() || is_left_out(&names) {
            return Ok(());
        }
        if !self.has_room(0) {
            return too_big();
        }
        self.links.push((names.join("/"), to));
        Ok(())
    }

    /// Puts what each link leads to in its place. One that leads out of the plugin, to nothing, or in a circle is left out.
    pub fn follow(&mut self) -> Result<(), Refusal> {
        // (A link to a link: again, as long as that changes something.)
        for _ in 0..MAX_LINKED {
            let links = std::mem::take(&mut self.links);
            let (before, mut left) = (links.len(), Vec::new());
            let waiting: BTreeSet<String> = links.iter().map(|link| link.0.clone()).collect();
            for (path, to) in links {
                if !stays(&to, &path) {
                    self.lost.insert(path);
                    continue;
                }
                let above = path.rsplit_once('/').map_or("", |(above, _)| above);
                let Some(target) = aere_servers::recipe::within(&to, above) else {
                    self.lost.insert(path);
                    continue;
                };
                // (A folder that has the link in it would never end.)
                if target == path || is_below(&path, &target) {
                    self.lost.insert(path);
                    continue;
                }
                let is_in = |one: &String| {
                    one == &target || is_below(one, &target) || is_below(&target, one)
                };
                if waiting.iter().any(is_in) {
                    left.push((path, to));
                    continue;
                }
                let mut found: Vec<(String, File)> = Vec::new();
                let mut size = 0;
                for (one, file) in &self.files {
                    let rest = match one.strip_prefix(target.as_str()) {
                        Some("") => "",
                        Some(rest) if rest.starts_with('/') => rest,
                        _ => continue,
                    };
                    size += file.bytes.len() as u64;
                    if !self.has_room(size) || self.files.len() + found.len() >= MAX_PLUGIN_FILES {
                        return too_big();
                    }
                    found.push((format!("{path}{rest}"), file.clone()));
                }
                if found.is_empty() {
                    self.lost.insert(path);
                }
                for (path, file) in found {
                    self.add(&path, file)?;
                }
            }
            let is_done = left.is_empty() || left.len() == before;
            self.links = left;
            if is_done {
                break;
            }
        }
        let links = std::mem::take(&mut self.links).into_iter();
        self.lost.extend(links.map(|(path, _)| path));
        Ok(())
    }

    /// What is in a folder on this computer, which stays as it is.
    pub fn of_folder(folder: &Path) -> Result<Self, Refusal> {
        let gone = |_| Refusal("Its files are gone.".into());
        let folder = loft_config::canonicalize(folder).map_err(gone)?;
        let called = folder.file_name().unwrap_or_default().to_string_lossy();
        let entries = take(&open_real(&folder).map_err(gone)?, &called, As::Plugin)?;
        let mut files = Self::default();
        for Entry { path, kind } in entries {
            match kind {
                Kind::Folder => {}
                Kind::File { runs, bytes } => files.add(&path, File { runs, bytes })?,
                Kind::Link(to) => files.add_link(&path, to)?,
            }
        }
        files.follow()?;
        Ok(files)
    }

    /// Writes them into a new folder, for an agent that installs one.
    pub fn write_to(&self, folder: &Path) -> Result<(), Refusal> {
        Ok(crate::copies::write(&self.entries(""), folder)?)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Names and files, in order.
    pub fn all(&self) -> impl Iterator<Item = (&str, &File)> {
        self.files.iter().map(|(path, file)| (path.as_str(), file))
    }

    /// The file at `path`, as a disk that knows no capitals would find it.
    pub fn get(&self, path: &str) -> Option<&File> {
        self.files.get(self.names.get(&folded(path))?)
    }

    /// How the file or folder that such a disk finds at `path` is written.
    pub fn written(&self, path: &str) -> Option<&str> {
        let name = self.names.get(&folded(path))?;
        // (A name stays known when its file is taken.)
        let is_there = self.files.contains_key(name) || self.is_folder(name);
        is_there.then_some(name)
    }

    /// The links that aren't here, as what they lead to isn't.
    pub fn lost(&self) -> impl Iterator<Item = &str> {
        self.lost.iter().map(String::as_str)
    }

    /// Whether an agent may find a file at `path` that isn't here: one of those nobody has a use for, one with a name Aere
    /// can't use, or one behind a link that leads out.
    pub fn is_left_out(&self, path: &str) -> bool {
        let is_kept = |names: Vec<&str>| !is_left_out(&names);
        let way = folded(path);
        let mut lost = self.lost.iter().map(|lost| folded(lost));
        !parts(path).is_ok_and(is_kept) || lost.any(|lost| lost == way || is_below(&way, &lost))
    }

    pub fn is_folder(&self, path: &str) -> bool {
        path.is_empty() || self.below(path).next().is_some()
    }

    /// Every file in the folder `path` and in those in it, with what follows the folder's name.
    pub fn below(&self, path: &str) -> impl Iterator<Item = (&str, &File)> {
        let way = match self.names.get(&folded(path)) {
            Some(way) => format!("{way}/"),
            None if path.is_empty() => String::new(),
            // (No file has this in its name.)
            None => "\0".into(),
        };
        let from = self.files.range(way.clone()..);
        from.map_while(move |(path, file)| Some((path.strip_prefix(way.as_str())?, file)))
    }

    /// The names of what is right in the folder `path`, without hidden ones.
    pub fn names_in(&self, path: &str) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for (rest, _) in self.below(path) {
            let name = rest.split('/').next().unwrap_or(rest);
            if !name.starts_with('.') && names.last() != Some(&name) {
                names.push(name);
            }
        }
        names
    }

    /// Puts `bytes` in the place of what is at `path`, or there.
    pub fn put(&mut self, path: &str, bytes: Vec<u8>) -> Result<(), Refusal> {
        let old = self.take(path);
        let runs = old.is_some_and(|old| old.runs);
        let path = self
            .names
            .get(&folded(path))
            .cloned()
            .unwrap_or(path.to_owned());
        self.add(&path, File { runs, bytes })
    }

    pub fn take(&mut self, path: &str) -> Option<File> {
        let file = self.files.remove(self.names.get(&folded(path))?)?;
        self.bytes -= file.bytes.len() as u64;
        Some(file)
    }

    pub fn take_folder(&mut self, path: &str) {
        let all: Vec<String> = self
            .below(path)
            .map(|(rest, _)| format!("{path}/{rest}"))
            .collect();
        all.iter().for_each(|path| drop(self.take(path)));
    }

    /// As they are written to a disk: each folder before what is in it.
    pub(crate) fn entries(&self, below: &str) -> Vec<Entry> {
        let mut entries: BTreeMap<String, Kind> = BTreeMap::new();
        for (path, file) in self.below(below) {
            for (at, _) in path.match_indices('/') {
                entries.entry(path[..at].to_owned()).or_insert(Kind::Folder);
            }
            let (runs, bytes) = (file.runs, file.bytes.clone());
            entries.insert(path.to_owned(), Kind::File { runs, bytes });
        }
        let entries = entries.into_iter();
        entries.map(|(path, kind)| Entry { path, kind }).collect()
    }
}

/// Whether `path` is in the folder `above`.
pub(crate) fn is_below(path: &str, above: &str) -> bool {
    above.is_empty()
        || path
            .strip_prefix(above)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// For a sentence.
pub(crate) fn named(path: &str) -> String {
    shown(path)
}
