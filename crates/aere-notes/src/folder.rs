//! One folder of notes, for whoever holds the lock: reading it, and changing it as a whole.

use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::{
    INDEX, KEPT_HISTORIES, KEPT_VERSIONS, MAX_FILE_BYTES, MAX_FILES, Version,
    checks::{is_file_name, is_same_subject},
    file,
    meta::{Author, Meta, VERSION, digest, time_of, written},
    refusal::Refusal,
    text::Front,
};

/// More than all notes of a folder at their longest.
const MAX_PENDING_BYTES: usize = 64 * 1024 * 1024;
const MAX_META_BYTES: usize = 4 * 1024 * 1024;
const MOMENT: Duration = Duration::from_millis(1);

#[derive(Clone)]
pub(crate) struct Folder(pub PathBuf);

/// The Markdown files of a folder.
pub(crate) struct Listing {
    /// Plain files, the index among them.
    pub files: Vec<String>,
    /// Links and folders that are called like one.
    others: Vec<String>,
}

impl Listing {
    pub fn of<'a>(files: impl Iterator<Item = &'a String>) -> Self {
        Self {
            files: files.cloned().collect(),
            others: Vec::new(),
        }
    }

    /// The file that `name` means, in its own spelling: some systems don't tell `A.md` from `a.md`.
    pub fn find(&self, name: &str) -> Option<&str> {
        let same = |file: &&String| file.to_lowercase() == name.to_lowercase();
        let exact = self.files.iter().find(|file| *file == name);
        exact
            .or_else(|| self.files.iter().find(same))
            .map(String::as_str)
    }

    /// Whether `name` can't be used for a new file.
    pub fn is_taken(&self, name: &str) -> bool {
        self.files
            .iter()
            .chain(&self.others)
            .any(|file| file.to_lowercase() == name.to_lowercase())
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

/// What becomes of one file. `now` is `None` for one that goes.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Change {
    pub file: String,
    pub now: Option<String>,
}

impl Change {
    pub fn write(file: &str, text: &str) -> Self {
        Self {
            file: file.to_owned(),
            now: Some(text.to_owned()),
        }
    }

    pub fn remove(file: &str) -> Self {
        Self {
            file: file.to_owned(),
            now: None,
        }
    }
}

/// A save on its way, written down before its first change.
#[derive(Serialize, Deserialize)]
struct Pending {
    changes: Vec<PendingChange>,
    meta: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
struct PendingChange {
    #[serde(flatten)]
    change: Change,
    /// Of the text the save takes the place of. `None`: there was no file.
    was: Option<String>,
}

impl Folder {
    fn own(&self) -> PathBuf {
        self.0.join(".aere")
    }

    fn pending(&self) -> PathBuf {
        self.own().join("pending.json")
    }

    fn history(&self, file: &str) -> PathBuf {
        self.own().join("history").join(file)
    }

    pub fn list(&self) -> Result<Listing, Refusal> {
        let mut listing = Listing {
            files: Vec::new(),
            others: Vec::new(),
        };
        for (name, is_file) in file::list(&self.0)? {
            if !is_file_name(&name) {
                continue;
            }
            if is_file {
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
        let found = file::read(&own.join("meta.json"), MAX_META_BYTES)?;
        Ok(found.map_or_else(Meta::default, |found| Meta::read(&found.bytes)))
    }

    /// Whether only the person may change this note. Also one that says it is a rule and has no signature: agents can't write that
    /// into a note, so the person did, or the signatures are lost.
    pub fn is_protected(&self, file: &str, text: &str, meta: &Meta) -> bool {
        meta.files.get(file).is_some_and(|record| record.is_rule)
            || meta.signed(file, text).is_none()
                && Front::of(text).is_some_and(|front| front.claims_rule())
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
    pub fn commit(
        &self,
        mut changes: Vec<Change>,
        meta: &Meta,
        now: SystemTime,
    ) -> Result<(), Refusal> {
        // What goes first: a name may come back in another spelling.
        changes.sort_by_key(|change| change.now.is_some());
        let old = self.meta()?;
        let mut before = Vec::new();
        for change in &changes {
            before.push(self.read(&change.file)?);
        }
        file::make_folder(&self.0)?;
        file::make_folder(&self.own())?;
        for (change, was) in changes.iter().zip(&before) {
            if let Some(was) = was {
                let by = old.signed(&change.file, was).map(|record| &record.by);
                self.keep_version(&change.file, was, by, now)?;
            }
        }
        let pending = Pending {
            changes: changes
                .iter()
                .zip(&before)
                .map(|(change, was)| PendingChange {
                    change: change.clone(),
                    was: was.as_deref().map(digest),
                })
                .collect(),
            meta: serde_json::to_value(meta).map_err(io::Error::from)?,
        };
        let line = serde_json::to_vec(&pending).map_err(io::Error::from)?;
        file::write(&self.own(), &self.pending(), &line)?;
        let made = changes
            .iter()
            .try_for_each(|change| self.make(change))
            .and_then(|()| self.write_meta(meta));
        if let Err(error) = made {
            for (change, was) in changes.iter().zip(before).rev() {
                // What can't be put back either is finished by the next one that looks.
                self.make(&Change {
                    file: change.file.clone(),
                    now: was,
                })?;
            }
            file::remove(&self.pending())?;
            return Err(error.into());
        }
        // Still there, it would only do the same again.
        let _ = file::remove(&self.pending());
        Ok(())
    }

    fn make(&self, change: &Change) -> io::Result<()> {
        let path = self.0.join(&change.file);
        match &change.now {
            Some(text) => file::write(&self.own(), &path, text.as_bytes()),
            None => file::remove(&path),
        }
    }

    fn write_meta(&self, meta: &Meta) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(meta)?;
        file::write(&self.own(), &self.own().join("meta.json"), &bytes)
    }

    /// For a folder that nobody uses yet.
    pub fn write_first_meta(&self, meta: &Meta) -> Result<(), Refusal> {
        file::make_folder(&self.own())?;
        Ok(self.write_meta(meta)?)
    }

    /// Finishes a save that a killed program left half made.
    pub fn finish_pending(&self) -> Result<(), Refusal> {
        if !file::folder_is_there(&self.0)? || !file::folder_is_there(&self.own())? {
            return Ok(());
        }
        let Some(found) = file::read(&self.pending(), MAX_PENDING_BYTES)? else {
            return Ok(());
        };
        if let Ok(pending) = serde_json::from_slice::<Pending>(&found.bytes) {
            for PendingChange { change, was } in &pending.changes {
                // Neither the old text nor the new one: the person changed it since, and theirs stays.
                let is_as_before = is_file_name(&change.file)
                    && self
                        .read(&change.file)
                        .is_ok_and(|now| now.as_deref().map(digest) == *was);
                if is_as_before {
                    self.make(change)?;
                }
            }
            let meta = serde_json::to_vec(&pending.meta).map_err(io::Error::from)?;
            self.write_meta(&Meta::read(&meta))?;
        }
        file::remove(&self.pending())?;
        Ok(())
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
        }
        let kept = versions_in(&folder)?;
        // Always after the newest one, so that two saves in one moment come back in order.
        let at = kept
            .first()
            .map_or(now, |newest| now.max(newest.at + MOMENT));
        let who: String = by
            .map_or("outside Aere", |by| by.label.as_str())
            .chars()
            .take(60)
            .map(|c| match c {
                '~' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
                c if c.is_control() => '-',
                c => c,
            })
            .collect();
        let name = format!("{}~{who}.md", written(at, VERSION));
        file::write(&self.own(), &folder.join(name), text.as_bytes())?;
        for old in kept.iter().skip(KEPT_VERSIONS - 1) {
            file::remove(&folder.join(&old.id))?;
        }
        Ok(())
    }

    /// Makes room for one more note's versions: those of the note go that was deleted first.
    fn forget_old_histories(&self, all: &Path) -> io::Result<()> {
        let names = file::list(all)?;
        if names.len() < KEPT_HISTORIES {
            return Ok(());
        }
        let mut oldest: Option<(SystemTime, PathBuf)> = None;
        for (name, _) in names {
            let folder = all.join(&name);
            if self.0.join(&name).exists() || !file::folder_is_there(&folder)? {
                continue;
            }
            let last = versions_in(&folder)?
                .first()
                .map_or(SystemTime::UNIX_EPOCH, |version| version.at);
            if oldest.as_ref().is_none_or(|(at, _)| last < *at) {
                oldest = Some((last, folder));
            }
        }
        match oldest {
            Some((_, folder)) => file::remove_folder(&folder),
            None => Ok(()),
        }
    }
}

/// `<when>~<who>.md`, newest first.
fn versions_in(folder: &Path) -> io::Result<Vec<Version>> {
    let mut versions: Vec<Version> = file::list(folder)?
        .into_iter()
        .filter(|(_, is_file)| *is_file)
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
