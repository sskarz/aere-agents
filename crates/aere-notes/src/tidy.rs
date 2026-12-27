//! The files of the background tidy: when one is due, the copy it works on, and the notes as they were before.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::{
    INDEX, KEPT_SNAPSHOTS, MAX_NOTES, Notes,
    checks::{check_text, is_note_name, stem},
    file::{self, Lock},
    folder::{Change, Folder, Listing},
    meta::{
        Meta, Record, SNAPSHOT, after, digest, made_up_last, maybe_seconds, seconds, time_of,
        whole_seconds, written,
    },
    refusal::Refusal,
    text::{Front, says_rule},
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
    /// `.tidy/<project>`
    own: PathBuf,
}

impl Tidy {
    pub(crate) fn new(notes: Notes, own: PathBuf) -> Self {
        Self { notes, own }
    }

    fn folders(&self) -> impl Iterator<Item = &Path> {
        self.own.parent().into_iter().chain([self.own.as_path()])
    }

    fn is_there(&self) -> Result<bool, Refusal> {
        for folder in self.folders() {
            if !file::folder_is_there(folder)? {
                return Ok(false);
            }
        }
        Ok(true)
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
        if !self.is_there()? {
            return Ok(Tally::default());
        }
        let found = file::read_own(&self.own.join("tally.json"), MAX_TALLY_BYTES)?;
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
        for folder in self.folders() {
            file::make_folder(folder)?;
        }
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
        for file in &set.unread {
            // So that the tidy can't make another note by that name.
            file::make_folder(&staged.0.join(file))?;
        }
        let mut notes = self.notes.book.notes_in(staged.0);
        notes.under = self.folders().map(Path::to_owned).collect();
        Ok(Some(Run {
            tidy: self.clone(),
            staged: notes,
            began: set.fingerprint(),
            running: Some(running),
        }))
    }

    /// Newest first.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>, Refusal> {
        let _lock = self.notes.lock()?;
        self.list_snapshots()
    }

    fn list_snapshots(&self) -> Result<Vec<Snapshot>, Refusal> {
        if !self.is_there()? {
            return Ok(Vec::new());
        }
        let mut snapshots: Vec<Snapshot> = file::list(&self.own.join("snapshots"))?
            .into_iter()
            .filter(|(_, kind)| kind.is_dir())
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

    /// Keeps `set` as a snapshot. Also an empty one: Undo of the first tidy needs it.
    fn keep(&self, set: &Set, now: SystemTime) -> Result<String, Refusal> {
        self.make_folders()?;
        let folder = self.own.join("snapshots");
        file::make_folder(&folder)?;
        let kept = self.list_snapshots()?;
        let name = written(after(kept.iter().map(|kept| kept.at), now), SNAPSHOT);
        // Under another name until it is whole.
        let new = Folder(folder.join("new"));
        file::remove_folder(&new.0)?;
        set.write(&new)?;
        file::rename(&new.0, &folder.join(&name))?;
        file::remember(&folder);
        Ok(name)
    }

    fn drop_snapshot(&self, name: &str) -> std::io::Result<()> {
        // Under another name first: half of a set would pass for a whole one.
        let folder = self.own.join("snapshots");
        let gone = folder.join("gone");
        file::clear(&gone)?;
        file::rename(&folder.join(name), &gone)?;
        file::remember(&folder);
        // What stays of it goes with the next one.
        let _ = file::remove_folder(&gone);
        Ok(())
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
        let earlier = Set::of(&Folder(self.own.join("snapshots").join(name)))?;
        let current = Set::of(&self.notes.folder)?;
        let (changes, meta) = current.to(&earlier, self.notes.folder.meta()?);
        if !changes.is_empty() {
            let kept = self.keep(&current, now)?;
            if let Err(refusal) = self.notes.folder.commit(changes, meta, now) {
                let _ = self.drop_snapshot(&kept);
                return Err(refusal);
            }
        }
        // Only then may the set go: until the tally says so, Undo is offered and needs it.
        let is_last = |last: &Outcome| last.snapshot.as_deref() == Some(name);
        if self.read_tally()?.last.as_ref().is_some_and(is_last) {
            self.change_tally(|tally| {
                tally.chats.clear();
                if let Some(last) = &mut tally.last {
                    last.undone = true;
                }
            })?;
        }
        // It is done, whether or not the set can go.
        let _ = self.drop_snapshot(name);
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
        self.read_tally()
    }

    /// Removes all notes with all that is kept of them, for good. `is_owner_gone`: the project was deleted, so the count of its
    /// chats goes too. A tidy that runs finds its copy gone and changes nothing.
    pub fn forget(&self, is_owner_gone: bool) -> Result<(), Refusal> {
        // Not `Notes::lock`: a save that can't be finished doesn't matter any more.
        let _lock = self.notes.book.lock()?;
        file::remove_folder(&self.notes.folder.0)?;
        if !self.is_there()? {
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
        // One that runs removes the folder when it ends.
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
    running: Option<Lock>,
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
        let _lock = tidy.notes.lock()?;
        // The copy's lock is the same one.
        self.staged.check_way()?;
        self.staged.folder.finish_pending()?;
        let before = Set::of(&tidy.notes.folder)?;
        if !file::folder_is_there(&self.staged.folder.0)? || before.fingerprint() != self.began {
            return Ok(Finish::ChangedMeanwhile);
        }
        let mut after = Set::of(&self.staged.folder)?;
        after.keep_theirs_of(&before);
        let meta = tidy.notes.folder.meta()?;
        let (changes, new_meta) = before.to(&after, meta.clone());
        self.check(&changes, &meta)?;
        let count = |set: &Set| {
            let notes = set.notes.keys();
            notes
                .filter(|file| !file.eq_ignore_ascii_case(INDEX))
                .count()
        };
        if count(&after) > MAX_NOTES.max(count(&before)) {
            return Err(Refusal::new("The tidy made too many notes."));
        }
        let mut outcome = before.outcome(&changes, whole_seconds(now));
        if !changes.is_empty() {
            outcome.snapshot = Some(tidy.keep(&before, now)?);
            // Before the notes change, or a kill right after that would leave no Undo.
            let last = tidy.read_tally()?.last;
            let done = tidy
                .change_tally(|tally| tally.last = Some(outcome.clone()))
                .and_then(|_| tidy.notes.folder.commit(changes, new_meta, now));
            if let Err(refusal) = done {
                let is_forgotten = tidy.change_tally(|tally| tally.last = last).is_ok();
                // Otherwise Undo is still offered, and has to find it.
                if is_forgotten && let Some(kept) = &outcome.snapshot {
                    let _ = tidy.drop_snapshot(kept);
                }
                return Err(refusal);
            }
            let mut kept = tidy.list_snapshots().unwrap_or_default();
            made_up_last(&mut kept, now, |kept| kept.at);
            for old in kept.iter().skip(KEPT_SNAPSHOTS) {
                // One that can't go now goes after the next tidy.
                let _ = tidy.drop_snapshot(&old.name);
            }
        }
        let counted = tidy.change_tally(|tally| {
            tally.last_tidy_at = Some(outcome.at);
            tally.counting_since = Some(outcome.at);
            tally.chats.clear();
            tally.needs_rule = false;
        });
        match counted {
            // The notes are tidied, and that is what counts: the next tidy only comes sooner.
            Err(refusal) if outcome.is_empty() => Err(refusal),
            _ => Ok(Finish::Done(outcome)),
        }
    }

    /// The tools see to all of this too. A copy that was changed past them doesn't get further than here.
    fn check(&self, changes: &[Change], meta: &Meta) -> Result<(), Refusal> {
        let notes = &self.tidy.notes;
        for Change { file, was, now } in changes {
            let is_index = file.eq_ignore_ascii_case(INDEX);
            let Some(now) = now else {
                if is_index {
                    return Err(Refusal::new("The tidy removed the index."));
                }
                continue;
            };
            if was.is_none() && !is_index && !is_note_name(file) {
                return Err(Refusal::new(
                    "The tidy gave a note a name that agents can't.",
                ));
            }
            check_text(is_index, was.as_deref(), now, false)?;
            if is_index {
                let was = was.as_deref().unwrap_or_default();
                notes.check_rule_lines(&notes.folder.list()?, meta, was, now)?;
            } else if says_rule(now) {
                return Err(Refusal::new(
                    "The tidy made a rule, which only the person can.",
                ));
            }
        }
        Ok(())
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let tidy = &self.tidy;
        // The next one throws the copy away when this one can't. Its folder may be a link by now, to somewhere else.
        let Ok(_lock) = tidy.notes.book.lock() else {
            return;
        };
        if !tidy.is_there().is_ok_and(|is_there| is_there) {
            return;
        }
        let _ = file::remove_folder(&self.staged.folder.0);
        self.running = None;
        // The project was removed meanwhile, or nothing was ever counted for it.
        let has = |name| tidy.own.join(name).exists();
        if !has("tally.json") && !has("snapshots") {
            let _ = file::remove_folder(&tidy.own);
        }
    }
}

/// All notes of a folder that can be read, with the index.
struct Set {
    notes: BTreeMap<String, SetNote>,
    /// Too long or no text: the person's own, and no tidy touches them.
    unread: Vec<String>,
}

#[derive(Clone)]
struct SetNote {
    text: String,
    record: Option<Record>,
    is_protected: bool,
}

/// What the person calls the note.
fn name(file: &str, text: &str) -> String {
    if file.eq_ignore_ascii_case(INDEX) {
        return "Index".to_owned();
    }
    let stem = || stem(file).unwrap_or(file).to_owned();
    Front::of(text).map_or_else(stem, |front| front.name)
}

impl Set {
    fn of(folder: &Folder) -> Result<Self, Refusal> {
        let listing = folder.list()?;
        let mut meta = folder.meta()?;
        let mut set = Self {
            notes: BTreeMap::new(),
            unread: Vec::new(),
        };
        for file in listing.files {
            match folder.look(&file)?.map(|found| found.text) {
                Some(Ok(text)) => {
                    let note = SetNote {
                        is_protected: folder.is_protected(&file, &text, &meta),
                        record: meta.files.remove(&file),
                        text,
                    };
                    set.notes.insert(file, note);
                }
                Some(Err(_)) => set.unread.push(file),
                None => {}
            }
        }
        Ok(set)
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
        folder.write_first_meta(&meta)?;
        file::remember(&folder.0);
        Ok(())
    }

    /// Another one when a note's file, text or being a rule changes.
    fn fingerprint(&self) -> String {
        let lines: Vec<_> = self
            .notes
            .iter()
            .map(|(file, note)| format!("{file} {} {}\n", digest(&note.text), note.is_protected))
            .collect();
        digest(&lines.concat())
    }

    /// What makes this set `other`, and the signatures it has then.
    fn to(&self, other: &Self, mut meta: Meta) -> (Vec<Change>, Meta) {
        let mine = Listing::of(self.notes.keys());
        let mut changes = Vec::new();
        let mut kept = Vec::new();
        for (file, note) in &other.notes {
            if self.unread.contains(file) {
                // Too long since, by the person's hand. Theirs stays.
                continue;
            }
            // In the spelling it has here, unless that is another note there too.
            let file = mine
                .find(file)
                .filter(|mine| *mine == file || !other.notes.contains_key(*mine))
                .unwrap_or(file);
            kept.push(file);
            let was = self.notes.get(file).map(|note| note.text.as_str());
            if was != Some(&note.text) {
                changes.push(Change::new(file, was, Some(&note.text)));
            }
            match &note.record {
                Some(record) => meta.files.insert(file.to_owned(), record.clone()),
                None => meta.files.remove(file),
            };
        }
        for (file, note) in &self.notes {
            if !kept.contains(&file.as_str()) {
                changes.push(Change::new(file, Some(&note.text), None));
                meta.files.remove(file);
            }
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
        for Change { file, was, now } in changes {
            match (was, now) {
                (None, Some(now)) => outcome.added.push(name(file, now)),
                (Some(_), Some(now)) => outcome.updated.push(name(file, now)),
                (Some(was), None) => outcome.removed.push(name(file, was)),
                (None, None) => {}
            }
        }
        outcome
    }

    /// For a copy that was changed past the tidy's tools: the person's rules are as they are in `before`, no other note is one,
    /// and what changed is signed by the tidy or by nobody.
    fn keep_theirs_of(&mut self, before: &Self) {
        for (file, note) in &mut self.notes {
            note.record = match before.notes.get(file) {
                Some(theirs) if theirs.text == note.text => theirs.record.clone(),
                _ => note
                    .record
                    .take()
                    .filter(|record| record.by.is_tidy() && !record.is_rule),
            };
        }
        for (file, rule) in &before.notes {
            if rule.is_protected {
                self.notes
                    .retain(|name, _| name.to_lowercase() != file.to_lowercase());
                self.notes.insert(file.clone(), rule.clone());
            }
        }
    }
}
