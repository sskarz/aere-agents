//! One folder of notes, for whoever holds the lock: reading it, and changing it as a whole.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};

use crate::{
    INDEX, KEPT_HISTORIES, KEPT_VERSIONS, MAX_FILE_BYTES, MAX_FILES, Version,
    checks::{is_file_name, is_same_subject},
    file,
    meta::{Author, Meta, VERSION, after, made_up_last, time_of, written},
    refusal::Refusal,
    text::{Front, says_rule},
};

/// Room for all that agents can write, old and new, many times over.
pub(crate) const MAX_PENDING_BYTES: usize = 32 * 1024 * 1024;
const MAX_META_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Folder(pub PathBuf);

/// The Markdown files of a folder.
pub(crate) struct Listing {
    /// Plain files, the index among them.
    pub files: Vec<String>,
    /// Links and folders that are called like one.
    others: Vec<String>,
}

const MAX_FILE_NAME_BYTES: usize = 1_024;

impl Listing {
    pub fn of<'a>(files: impl Iterator<Item = &'a String>) -> Self {
        Self {
            files: files.cloned().collect(),
            others: Vec::new(),
        }
    }

    /// The file that `name` means, in its own spelling: some systems don't tell `A.md` from `a.md`.
    pub fn find(&self, name: &str) -> Option<&str> {
        // Longer than any file's name.
        if name.len() > MAX_FILE_NAME_BYTES {
            return None;
        }
        let small = name.to_lowercase();
        let same = |file: &&String| file.to_lowercase() == small;
        let exact = self.files.iter().find(|file| *file == name);
        exact
            .or_else(|| self.files.iter().find(same))
            .map(String::as_str)
    }

    /// Whether `name` can't be used for a new file.
    pub fn is_taken(&self, name: &str) -> bool {
        let small = name.to_lowercase();
        let mut all = self.files.iter().chain(&self.others);
        all.any(|file| file.to_lowercase() == small)
    }

    pub fn notes(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .map(String::as_str)
            .filter(|file| !file.eq_ignore_ascii_case(INDEX))
    }
}

/// A file as it is on the disk.
pub(crate) struct Looked {
    /// Why it can't be read, for one that is too long or isn't text.
    pub text: Result<String, Refusal>,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
}

/// What becomes of one file. A text is `None` where there is no file.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Change {
    pub file: String,
    /// What the new text was worked out from. Another one, and the change isn't made.
    pub was: Option<String>,
    pub now: Option<String>,
}

impl Change {
    pub fn new(file: &str, was: Option<&str>, now: Option<&str>) -> Self {
        Self {
            file: file.to_owned(),
            was: was.map(str::to_owned),
            now: now.map(str::to_owned),
        }
    }
}

/// A save on its way, written down before its first change, with all it takes to make it and to take it back.
#[derive(Serialize, Deserialize)]
struct Pending {
    changes: Vec<Change>,
    meta: Meta,
    old_meta: Meta,
}

impl Pending {
    /// The save of the old texts.
    fn back(self) -> Self {
        let back = |Change { file, was, now }| Change {
            file,
            was: now,
            now: was,
        };
        Self {
            changes: self.changes.into_iter().map(back).collect(),
            meta: self.old_meta,
            old_meta: self.meta,
        }
    }

    /// `None`: nothing that this crate writes.
    fn read(bytes: &[u8]) -> Option<Self> {
        let pending: Self = serde_json::from_slice(bytes).ok()?;
        let is_ours = pending.changes.len() <= 2 * MAX_FILES
            && pending.changes.iter().all(|change| {
                let fits = |text: &Option<String>| {
                    text.as_ref()
                        .is_none_or(|text| text.len() <= MAX_FILE_BYTES)
                };
                is_file_name(&change.file) && fits(&change.was) && fits(&change.now)
            });
        is_ours.then_some(pending)
    }
}

impl Folder {
    fn own(&self) -> PathBuf {
        self.0.join(".aere")
    }

    fn pending(&self) -> PathBuf {
        self.own().join("pending.json")
    }

    /// The same, when it couldn't be made and is to be taken back.
    fn pending_back(&self) -> PathBuf {
        self.own().join("back.json")
    }

    fn history(&self, file: &str) -> PathBuf {
        self.own().join("history").join(file)
    }

    pub fn list(&self) -> Result<Listing, Refusal> {
        let mut listing = Listing {
            files: Vec::new(),
            others: Vec::new(),
        };
        for (name, kind) in file::list(&self.0)? {
            if !is_file_name(&name) {
                continue;
            }
            if kind.is_file() {
                listing.files.push(name);
            } else {
                listing.others.push(name);
            }
        }
        if listing.files.len() > MAX_FILES {
            return Err(Refusal::new(format!(
                "The memory folder holds more than {MAX_FILES} Markdown files, too many to read. The person has to take some out."
            )));
        }
        listing.files.sort();
        Ok(listing)
    }

    pub fn look(&self, file: &str) -> Result<Option<Looked>, Refusal> {
        let Some(found) = file::read(&self.0.join(file), MAX_FILE_BYTES)? else {
            return Ok(None);
        };
        let text = if found.size > MAX_FILE_BYTES as u64 {
            Err(Refusal::new(format!(
                "/memories/{file} is too long to read here ({} KB). The person can shorten it in an editor.",
                found.size / 1_000
            )))
        } else {
            String::from_utf8(found.bytes).map_err(|_| {
                Refusal::new(format!(
                    "/memories/{file} isn't plain text (UTF-8). The person can save it again as that."
                ))
            })
        };
        Ok(Some(Looked {
            text,
            bytes: found.size,
            modified: found.modified,
        }))
    }

    /// `None`: there is no such file.
    pub fn read(&self, file: &str) -> Result<Option<String>, Refusal> {
        self.look(file)?.map(|found| found.text).transpose()
    }

    pub fn meta(&self) -> Result<Meta, Refusal> {
        let own = self.own();
        if !file::folder_is_there(&self.0)? || !file::folder_is_there(&own)? {
            return Ok(Meta::default());
        }
        let found = file::read_own(&own.join("meta.json"), MAX_META_BYTES)?;
        Ok(found.map_or_else(Meta::default, |found| Meta::read(&found.bytes)))
    }

    /// Whether only the person may change this note. Also one that says it is a rule and has no record as one: agents can't write
    /// that into a note, so the person did, or the records are lost.
    pub fn is_protected(&self, file: &str, text: &str, meta: &Meta) -> bool {
        let is_index = file.eq_ignore_ascii_case(INDEX);
        !is_index && (meta.files.get(file).is_some_and(|record| record.is_rule) || says_rule(text))
    }

    /// The note, by its file, that is about the same as `file` with `front`.
    pub fn same_subject(
        &self,
        listing: &Listing,
        file: &str,
        front: &Front,
    ) -> Result<Option<(String, Front)>, Refusal> {
        for other in listing.notes().filter(|other| *other != file) {
            let Some(Ok(text)) = self.look(other)?.map(|found| found.text) else {
                continue;
            };
            if let Some(theirs) = Front::of(&text)
                && is_same_subject(file, front, other, &theirs)
            {
                return Ok(Some((other.to_owned(), theirs)));
            }
        }
        Ok(None)
    }

    // Changing

    /// Makes all `changes` or none, keeps what they replace as earlier versions, and has `meta` as the signatures.
    pub fn commit(&self, changes: Vec<Change>, meta: Meta, now: SystemTime) -> Result<(), Refusal> {
        let old = self.meta()?;
        file::make_folder(&self.0)?;
        file::make_folder(&self.own())?;
        for change in &changes {
            if let Some(was) = &change.was {
                let by = old.signed(&change.file, was).map(|record| &record.by);
                self.keep_version(&change.file, was, by, now)?;
            }
        }
        let pending = Pending {
            changes,
            meta,
            old_meta: old,
        };
        let line = serde_json::to_vec(&pending).map_err(io::Error::from)?;
        if line.len() > MAX_PENDING_BYTES {
            return Err(Refusal::new(
                "That changes more than Aere can save at once.",
            ));
        }
        file::write(&self.own(), &self.pending(), &line)?;
        file::remember(&self.own());
        let refusal = match self.make(&pending) {
            Ok(true) => {
                // Still there, it would only do the same again.
                let _ = file::remove(&self.pending());
                return Ok(());
            }
            Ok(false) => Refusal::new(
                "The notes were changed meanwhile, outside Aere. Nothing was saved: look again.",
            ),
            Err(error) => error.into(),
        };
        self.take_back(pending)?;
        Err(refusal)
    }

    /// When this can't be done now, the next one to look does it. So it starts with a step that needs no room on the disk.
    fn take_back(&self, pending: Pending) -> io::Result<()> {
        file::rename(&self.pending(), &self.pending_back())?;
        file::remember(&self.own());
        self.make(&pending.back())?;
        file::remove(&self.pending_back())
    }

    /// Makes what isn't made yet. `false`: a file had neither the old text nor the new one. Whoever wrote it, theirs stays.
    fn make(&self, pending: &Pending) -> io::Result<bool> {
        let mut is_whole = true;
        // What goes first: "é" can be written in two ways that are one name on a Mac.
        let (go, stay): (Vec<_>, Vec<_>) = pending
            .changes
            .iter()
            .partition(|change| change.now.is_none());
        for Change { file, was, now } in go.into_iter().chain(stay) {
            let is = self.read(file).ok();
            if is.as_ref() == Some(now) {
                continue;
            }
            if is.as_ref() != Some(was) {
                is_whole = false;
                continue;
            }
            let path = self.0.join(file);
            match now {
                Some(text) => file::write(&self.own(), &path, text.as_bytes())?,
                None => file::remove(&path)?,
            }
        }
        file::remember(&self.0);
        self.write_meta(&pending.meta)?;
        file::remember(&self.own());
        Ok(is_whole)
    }

    fn write_meta(&self, meta: &Meta) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(meta)?;
        let path = self.own().join("meta.json");
        // A full disk doesn't matter where nothing is to be written.
        if file::read_own(&path, MAX_META_BYTES)?.is_some_and(|found| found.bytes == bytes) {
            return Ok(());
        }
        file::write(&self.own(), &path, &bytes)
    }

    /// For a folder that nobody uses yet.
    pub fn write_first_meta(&self, meta: &Meta) -> Result<(), Refusal> {
        file::make_folder(&self.own())?;
        Ok(self.write_meta(meta)?)
    }

    /// Finishes a save that a killed program left half made, or takes it back.
    pub fn finish_pending(&self) -> Result<(), Refusal> {
        if !file::folder_is_there(&self.0)? || !file::folder_is_there(&self.own())? {
            return Ok(());
        }
        if let Some(found) = file::read_own(&self.pending_back(), MAX_PENDING_BYTES)? {
            if let Some(pending) = Pending::read(&found.bytes) {
                self.make(&pending.back())?;
            }
            file::remove(&self.pending_back())?;
        }
        let Some(found) = file::read_own(&self.pending(), MAX_PENDING_BYTES)? else {
            return Ok(());
        };
        if let Some(pending) = Pending::read(&found.bytes)
            && self.make(&pending).is_err()
        {
            // One file that is locked doesn't block the notes: nobody was told that this was saved.
            return Ok(self.take_back(pending)?);
        }
        Ok(file::remove(&self.pending())?)
    }

    // Earlier versions

    /// Newest first. `file` in the spelling it has or had on the disk.
    pub fn versions(&self, file: &str) -> Result<Vec<Version>, Refusal> {
        if !is_file_name(file) {
            return Ok(Vec::new());
        }
        for folder in [self.0.clone(), self.own(), self.own().join("history")] {
            if !file::folder_is_there(&folder)? {
                return Ok(Vec::new());
            }
        }
        Ok(versions_in(&self.history(file))?)
    }

    /// Whether earlier versions are kept of `file`, in whatever spelling.
    pub(crate) fn was_there(&self, file: &str) -> Result<bool, Refusal> {
        let all = self.own().join("history");
        for folder in [&self.0, &self.own(), &all] {
            if !file::folder_is_there(folder)? {
                return Ok(false);
            }
        }
        let file = file.to_lowercase();
        let kept = file::list(&all)?;
        Ok(kept.iter().any(|(name, _)| name.to_lowercase() == file))
    }

    /// Of files that aren't there any more, the last version of each. The last to go comes first.
    pub fn gone(&self, most: usize) -> Result<Vec<(String, Version)>, Refusal> {
        let all = self.own().join("history");
        for folder in [&self.0, &self.own(), &all] {
            if !file::folder_is_there(folder)? {
                return Ok(Vec::new());
            }
        }
        let listing = self.list()?;
        let mut gone = Vec::new();
        for (name, kind) in file::list(&all)? {
            if kind.is_dir()
                && is_file_name(&name)
                && !listing.is_taken(&name)
                && let Some(last) = versions_in(&all.join(&name))?.into_iter().next()
            {
                gone.push((name, last));
            }
        }
        gone.sort_by(|(a, was), (b, is)| is.at.cmp(&was.at).then_with(|| a.cmp(b)));
        gone.truncate(most);
        Ok(gone)
    }

    pub fn read_version(&self, file: &str, id: &str) -> Result<Option<String>, Refusal> {
        if !self.versions(file)?.iter().any(|version| version.id == id) {
            return Ok(None);
        }
        let found = file::read(&self.history(file).join(id), MAX_FILE_BYTES)?;
        Ok(found.and_then(|found| String::from_utf8(found.bytes).ok()))
    }

    fn keep_version(
        &self,
        file: &str,
        text: &str,
        by: Option<&Author>,
        now: SystemTime,
    ) -> io::Result<()> {
        let all = self.own().join("history");
        let folder = self.history(file);
        file::make_folder(&all)?;
        if !file::folder_is_there(&folder)? {
            self.forget_old_histories(&all)?;
            file::make_folder(&folder)?;
            file::remember(&all);
        }
        let mut kept = versions_in(&folder)?;
        let label = by.map_or(OUTSIDE, |by| by.label.as_str());
        // Of a save that failed after this. Again and again, it would push the older ones out. The person's own is kept as
        // theirs, though an agent wrote the same before.
        if let Some(newest) = kept.first()
            && (is_persons(&newest.by) || !is_persons(label))
            && let Some(newest) = file::read(&folder.join(&newest.id), MAX_FILE_BYTES)?
            && newest.bytes == text.as_bytes()
        {
            return Ok(());
        }
        let at = after(kept.iter().map(|version| version.at), now);
        let mut who = String::new();
        for c in label.chars().take(60) {
            // A file's name holds 255 bytes on most systems.
            if who.len() + c.len_utf8() > 200 {
                break;
            }
            let is_odd = c.is_control() || r#"~/\:*?"<>|"#.contains(c);
            who.push(if is_odd { '-' } else { c });
        }
        let name = format!("{}~{who}.md", written(at, VERSION));
        file::write(&self.own(), &folder.join(name), text.as_bytes())?;
        file::remember(&folder);
        made_up_last(&mut kept, now, |version| version.at);
        // However often agents save after them, the last that the person wrote stays.
        let (kept, old) = kept.split_at(kept.len().min(KEPT_VERSIONS - 1));
        let mut has_persons = is_persons(label) || kept.iter().any(|one| is_persons(&one.by));
        for old in old {
            if !has_persons && is_persons(&old.by) {
                has_persons = true;
                continue;
            }
            file::remove(&folder.join(&old.id))?;
        }
        Ok(())
    }

    /// Makes room for one more note's versions: those of the note go that was deleted first, and of the person's only when there
    /// are no others.
    fn forget_old_histories(&self, all: &Path) -> io::Result<()> {
        let names = file::list(all)?;
        if names.len() < KEPT_HISTORIES {
            return Ok(());
        }
        let mut gone = Vec::new();
        for (name, kind) in names {
            if kind.is_dir() && fs::symlink_metadata(self.0.join(&name)).is_err() {
                let versions = versions_in(&all.join(&name))?;
                let has_persons = versions.iter().any(|version| is_persons(&version.by));
                let last = versions
                    .first()
                    .map_or(SystemTime::UNIX_EPOCH, |version| version.at);
                gone.push((has_persons, last, name));
            }
        }
        match gone.into_iter().min() {
            Some((_, _, name)) => file::remove_folder(&all.join(name)),
            None => Ok(()),
        }
    }
}

/// Who wrote what an agent didn't.
const OUTSIDE: &str = "outside Aere";

fn is_persons(label: &str) -> bool {
    label == OUTSIDE || label == Author::PERSON
}

/// `<when>~<who>.md`, newest first.
fn versions_in(folder: &Path) -> io::Result<Vec<Version>> {
    let mut versions: Vec<Version> = file::list(folder)?
        .into_iter()
        .filter(|(_, kind)| kind.is_file())
        .filter_map(|(id, _)| {
            let (at, by) = id.strip_suffix(".md")?.split_once('~')?;
            Some(Version {
                at: time_of(at, VERSION)?,
                by: by.to_owned(),
                id,
            })
        })
        .collect();
    versions.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
    Ok(versions)
}
