//! The files of the background tidy: when one is due, the copy it works on, and the notes as they were before.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::{
    INDEX, KEPT_SNAPSHOTS, Notes,
    checks::stem,
    file::{self, Lock},
    folder::{Change, Folder, Listing},
    meta::{
        Meta, Record, SNAPSHOT, digest, maybe_seconds, seconds, time_of, whole_seconds, written,
    },
    refusal::Refusal,
    text::Front,
};

const MAX_TALLY_BYTES: usize = 1024 * 1024;

/// Which chats ended a turn since the last tidy, and what that one did.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tally {
    #[serde(with = "maybe_seconds", skip_serializing_if = "Option::is_none")]
    pub last_tidy_at: Option<SystemTime>,
    /// The first chat counted, or the last tidy.
    #[serde(with = "maybe_seconds", skip_serializing_if = "Option::is_none")]
    pub counting_since: Option<SystemTime>,
    pub chats: Vec<String>,
    /// The last tidy that changed something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Outcome>,
    /// The project's agent asks before each memory call and the person hasn't allowed them: no tidy until then.
    pub needs_rule: bool,
}

impl Tally {
    /// Only "at least five" matters.
    const MAX_CHATS: usize = 50;

    pub fn count(&mut self, chat: &str, now: SystemTime) {
        self.counting_since.get_or_insert(whole_seconds(now));
        if self.chats.iter().any(|counted| counted == chat) {
            return;
        }
        self.chats.push(chat.to_owned());
        let over = self.chats.len().saturating_sub(Self::MAX_CHATS);
        self.chats.drain(..over);
    }

    /// Claude Code's numbers are 24 hours and 5 chats.
    pub fn is_due(&self, now: SystemTime, after: Duration, chats: usize) -> bool {
        self.chats.len() >= chats
            && (self.last_tidy_at.or(self.counting_since)).is_some()
            && self.waited(now) >= after
    }

    /// Since the last tidy, or since counting began. The project that waited longest goes first.
    pub fn waited(&self, now: SystemTime) -> Duration {
        self.last_tidy_at
            .or(self.counting_since)
            .and_then(|since| now.duration_since(since).ok())
            .unwrap_or_default()
    }
}

/// What a tidy changed: the names of notes, and "Index".
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Outcome {
    #[serde(with = "seconds")]
    pub at: SystemTime,
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
    /// The notes as they were before it, for Undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    pub undone: bool,
}

impl Outcome {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }

    /// "updated 2 notes, added 1, removed 1"
    pub fn words(&self) -> String {
        let mut words = String::new();
        for (what, notes) in [
            ("updated", &self.updated),
            ("added", &self.added),
            ("removed", &self.removed),
        ] {
            let count = notes.len();
            match (count, words.is_empty()) {
                (0, _) => {}
                (1, true) => words = format!("{what} 1 note"),
                (_, true) => words = format!("{what} {count} notes"),
                (_, false) => words += &format!(", {what} {count}"),
            }
        }
        if words.is_empty() {
            "nothing to change".to_owned()
        } else {
            words
        }
    }
}

/// The notes before a tidy, or before an earlier set was put back.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Snapshot {
    pub name: String,
    pub at: SystemTime,
}

/// The tidy of one project's notes. It decides nothing: whether one is due, and which agent does it, is the caller's.
#[derive(Clone)]
pub struct Tidy {
    notes: Notes,
    /// Of all projects.
    tidies: PathBuf,
    own: PathBuf,
}

impl Tidy {
    pub(crate) fn new(notes: Notes, tidies: PathBuf, own: PathBuf) -> Self {
        Self { notes, tidies, own }
    }

    pub fn tally(&self) -> Result<Tally, Refusal> {
        let _lock = self.notes.lock()?;
        self.read_tally()
    }

    /// Reads it, changes it and writes it, with nobody in between.
    pub fn update_tally(&self, change: impl FnOnce(&mut Tally)) -> Result<Tally, Refusal> {
        let _lock = self.notes.lock()?;
        self.change_tally(change)
    }

    fn read_tally(&self) -> Result<Tally, Refusal> {
        if !file::folder_is_there(&self.tidies)? || !file::folder_is_there(&self.own)? {
            return Ok(Tally::default());
        }
        let found = file::read(&self.own.join("tally.json"), MAX_TALLY_BYTES)?;
        Ok(found
            .and_then(|found| serde_json::from_slice(&found.bytes).ok())
            .unwrap_or_default())
    }

    fn change_tally(&self, change: impl FnOnce(&mut Tally)) -> Result<Tally, Refusal> {
        let mut tally = self.read_tally()?;
        change(&mut tally);
        self.make_folders()?;
        let bytes = serde_json::to_vec_pretty(&tally).map_err(std::io::Error::from)?;
        file::write(&self.own, &self.own.join("tally.json"), &bytes)?;
        Ok(tally)
    }

    fn make_folders(&self) -> Result<(), Refusal> {
        file::make_folder(&self.tidies)?;
        file::make_folder(&self.own)?;
        Ok(())
    }

    /// Starts one: makes the copy that its agent works on. `None`: one is running already, here or in another program.
    pub fn begin(&self) -> Result<Option<Run>, Refusal> {
        let _lock = self.notes.lock()?;
        self.make_folders()?;
        let Some(running) = file::lock(&self.own.join("running"), Duration::ZERO)? else {
            return Ok(None);
        };
        let staged = Folder(self.own.join("staged"));
        // Of one that was killed.
        file::remove_folder(&staged.0)?;
        let set = Set::of(&self.notes.folder)?;
        set.write(&staged)?;
        Ok(Some(Run {
            tidy: self.clone(),
            staged: self.notes.book.notes_in(staged.0),
            began: set.fingerprint(),
            _running: running,
        }))
    }

    /// Newest first.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>, Refusal> {
        let _lock = self.notes.lock()?;
        self.list_snapshots()
    }

    fn list_snapshots(&self) -> Result<Vec<Snapshot>, Refusal> {
        for folder in [&self.tidies, &self.own] {
            if !file::folder_is_there(folder)? {
                return Ok(Vec::new());
            }
        }
        let mut snapshots: Vec<Snapshot> = file::list(&self.own.join("snapshots"))?
            .into_iter()
            .filter_map(|(name, _)| {
                Some(Snapshot {
                    at: time_of(&name, SNAPSHOT)?,
                    name,
                })
            })
            .collect();
        snapshots.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.at));
        Ok(snapshots)
    }

    /// Keeps `set` as a snapshot, and only the newest ones.
    fn keep(&self, set: &Set, now: SystemTime) -> Result<Option<String>, Refusal> {
        if set.notes.is_empty() {
            return Ok(None);
        }
        self.make_folders()?;
        let folder = self.own.join("snapshots");
        file::make_folder(&folder)?;
        let kept = self.list_snapshots()?;
        let at = kept
            .first()
            .map_or(now, |newest| now.max(newest.at + Duration::from_millis(1)));
        let name = written(at, SNAPSHOT);
        // Under another name until it is whole.
        let new = Folder(folder.join("new"));
        file::remove_folder(&new.0)?;
        set.write(&new)?;
        file::rename(&new.0, &folder.join(&name))?;
        for old in kept.iter().skip(KEPT_SNAPSHOTS - 1) {
            file::remove_folder(&folder.join(&old.name))?;
        }
        Ok(Some(name))
    }

    /// Makes an earlier set the project's notes again. What is there now is kept as one in turn.
    pub fn put_back(&self, name: &str, now: SystemTime) -> Result<(), Refusal> {
        let _lock = self.notes.lock()?;
        self.put_back_locked(name, now)
    }

    fn put_back_locked(&self, name: &str, now: SystemTime) -> Result<(), Refusal> {
        if !self.list_snapshots()?.iter().any(|kept| kept.name == name) {
            return Err(Refusal::new("That earlier set isn't there any more."));
        }
        let source = Folder(self.own.join("snapshots").join(name));
        let earlier = Set::of(&source)?;
        let current = Set::of(&self.notes.folder)?;
        self.keep(&current, now)?;
        let (changes, meta) = current.to(&earlier, self.notes.folder.meta()?);
        if !changes.is_empty() {
            self.notes.folder.commit(changes, &meta, now)?;
        }
        file::remove_folder(&source.0)?;
        Ok(())
    }

    /// Takes the last tidy back. The next one waits for new chats, and its agent should be told what was undone.
    pub fn undo(&self, now: SystemTime) -> Result<Tally, Refusal> {
        let _lock = self.notes.lock()?;
        let last = self.read_tally()?.last.filter(|last| !last.undone);
        let Some(snapshot) = last.and_then(|last| last.snapshot) else {
            return Err(Refusal::new("There's no tidy to undo."));
        };
        self.put_back_locked(&snapshot, now)?;
        self.change_tally(|tally| {
            tally.chats.clear();
            if let Some(last) = &mut tally.last {
                last.undone = true;
            }
        })
    }

    /// Removes all notes with all that is kept of them, for good. `is_owner_gone`: the project was deleted, so the count of its
    /// chats goes too. A tidy that runs finds its copy gone and changes nothing.
    pub fn forget(&self, is_owner_gone: bool) -> Result<(), Refusal> {
        let _lock = self.notes.lock()?;
        file::remove_folder(&self.notes.folder.0)?;
        if !file::folder_is_there(&self.tidies)? || !file::folder_is_there(&self.own)? {
            return Ok(());
        }
        for folder in ["staged", "snapshots"] {
            file::remove_folder(&self.own.join(folder))?;
        }
        if !is_owner_gone {
            // Its Undo would lead to a set that is gone.
            self.change_tally(|tally| tally.last = None)?;
            return Ok(());
        }
        file::remove(&self.own.join("tally.json"))?;
        let is_running = file::lock(&self.own.join("running"), Duration::ZERO)?.is_none();
        if !is_running {
            file::remove_folder(&self.own)?;
        }
        Ok(())
    }
}

/// A tidy at work. Dropped before [`Run::finish`], or killed, it changed nothing.
pub struct Run {
    tidy: Tidy,
    staged: Notes,
    began: String,
    _running: Lock,
}

/// How a tidy ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Finish {
    /// The notes are the tidied ones now, or there was nothing to change ([`Outcome::is_empty`]).
    Done(Outcome),
    /// Somebody saved, or removed the notes, while it ran. Theirs stays, and the tidy is thrown away.
    ChangedMeanwhile,
}

impl Run {
    /// The copy that the tidy's agent reads and changes. Sign what it saves with [`crate::Author::tidy`].
    pub fn notes(&self) -> &Notes {
        &self.staged
    }

    /// The copy takes the place of the project's notes, which are kept as a snapshot. The tally starts again.
    pub fn finish(self, now: SystemTime) -> Result<Finish, Refusal> {
        let tidy = &self.tidy;
        // The copy's lock is the same one, so this looks after both.
        let _lock = tidy.notes.lock()?;
        self.staged.folder.finish_pending()?;
        let before = Set::of(&tidy.notes.folder)?;
        if !file::folder_is_there(&self.staged.folder.0)? || before.fingerprint() != self.began {
            return Ok(Finish::ChangedMeanwhile);
        }
        let mut after = Set::of(&self.staged.folder)?;
        after.keep_rules_of(&before);
        let (changes, meta) = before.to(&after, tidy.notes.folder.meta()?);
        let mut outcome = before.outcome(&changes, whole_seconds(now));
        if !changes.is_empty() {
            outcome.snapshot = tidy.keep(&before, now)?;
            tidy.notes.folder.commit(changes, &meta, now)?;
        }
        tidy.change_tally(|tally| {
            tally.last_tidy_at = Some(outcome.at);
            tally.counting_since = Some(outcome.at);
            tally.chats.clear();
            tally.needs_rule = false;
            if !outcome.is_empty() {
                tally.last = Some(outcome.clone());
            }
        })?;
        Ok(Finish::Done(outcome))
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        // The next one throws it away when this one can't.
        if let Ok(_lock) = self.tidy.notes.book.lock() {
            let _ = file::remove_folder(&self.staged.folder.0);
        }
    }
}

/// All notes of a folder that can be read, with the index. What can't be read is the person's own, and no tidy touches it.
struct Set {
    notes: BTreeMap<String, SetNote>,
}

struct SetNote {
    text: String,
    record: Option<Record>,
}

impl SetNote {
    fn is_rule(&self) -> bool {
        self.record.as_ref().is_some_and(|record| record.is_rule)
    }

    fn name(&self, file: &str) -> String {
        if file.eq_ignore_ascii_case(INDEX) {
            return "Index".to_owned();
        }
        let stem = || stem(file).unwrap_or(file).to_owned();
        Front::of(&self.text).map_or_else(stem, |front| front.name)
    }
}

impl Set {
    fn of(folder: &Folder) -> Result<Self, Refusal> {
        let listing = folder.list()?;
        let mut records = folder.meta()?.files;
        let mut notes = BTreeMap::new();
        for file in listing.files {
            if let Some(Ok(text)) = folder.look(&file)?.map(|found| found.text) {
                let record = records.remove(&file);
                notes.insert(file, SetNote { text, record });
            }
        }
        Ok(Self { notes })
    }

    /// Into a folder that isn't there yet.
    fn write(&self, folder: &Folder) -> Result<(), Refusal> {
        file::make_folder(&folder.0)?;
        let mut meta = Meta::default();
        for (file, note) in &self.notes {
            file::write_aside(&folder.0.join(file), note.text.as_bytes())?;
            let record = note.record.clone().map(|record| (file.clone(), record));
            meta.files.extend(record);
        }
        folder.write_first_meta(&meta)
    }

    /// Changes with any note's name, text or being a rule.
    fn fingerprint(&self) -> String {
        let lines: Vec<_> = self
            .notes
            .iter()
            .map(|(file, note)| format!("{file} {} {}\n", digest(&note.text), note.is_rule()))
            .collect();
        digest(&lines.concat())
    }

    /// What makes this set `other`, and the signatures it has then.
    fn to(&self, other: &Self, mut meta: Meta) -> (Vec<Change>, Meta) {
        let mine = Listing::of(self.notes.keys());
        let mut changes = Vec::new();
        let mut kept = Vec::new();
        for (file, note) in &other.notes {
            // In the spelling it has here.
            let file = mine.find(file).unwrap_or(file);
            kept.push(file);
            if self
                .notes
                .get(file)
                .is_none_or(|mine| mine.text != note.text)
            {
                changes.push(Change::write(file, &note.text));
            }
            match &note.record {
                Some(record) => meta.files.insert(file.to_owned(), record.clone()),
                None => meta.files.remove(file),
            };
        }
        for file in self
            .notes
            .keys()
            .filter(|file| !kept.contains(&file.as_str()))
        {
            changes.push(Change::remove(file));
            meta.files.remove(file);
        }
        (changes, meta)
    }

    fn outcome(&self, changes: &[Change], at: SystemTime) -> Outcome {
        let mut outcome = Outcome {
            at,
            added: Vec::new(),
            updated: Vec::new(),
            removed: Vec::new(),
            snapshot: None,
            undone: false,
        };
        for Change { file, now } in changes {
            let was = self.notes.get(file);
            match (now, was) {
                (None, Some(was)) => outcome.removed.push(was.name(file)),
                (None, None) => {}
                (Some(text), was) => {
                    let name = SetNote {
                        text: text.clone(),
                        record: None,
                    }
                    .name(file);
                    if was.is_some() {
                        outcome.updated.push(name);
                    } else {
                        outcome.added.push(name);
                    }
                }
            }
        }
        outcome
    }

    /// The person's rules stay as they are in `before`, and no other note became one. The tidy's tools see to that already;
    /// this is for a copy that was changed past them.
    fn keep_rules_of(&mut self, before: &Self) {
        for note in self.notes.values_mut() {
            if let Some(record) = &mut note.record {
                record.is_rule = false;
            }
        }
        for (file, rule) in before.notes.iter().filter(|(_, note)| note.is_rule()) {
            let rule = SetNote {
                text: rule.text.clone(),
                record: rule.record.clone(),
            };
            self.notes.insert(file.clone(), rule);
        }
    }
}
