use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

use uuid::Uuid;

use crate::{
    INDEX, MAX_FILE_NAME_CHARACTERS, MAX_FILES, MAX_NOTES, Tidy,
    checks::{
        check_index, check_note, check_seen, date_nudge, index_nudge, is_file_name, is_note_name,
        is_only_quote, is_said, rule_refusal, secret_refusal, secrets, stem,
    },
    file::{self, Lock},
    folder::{Change, Folder, Listing, Looked},
    meta::{Author, Meta, whole_seconds},
    refusal::Refusal,
    text::{
        Front, INDEX_HEADING, characters, index_line, is_line_of, line_count, lines_of, one_line,
        with_plain_ends,
    },
};

/// Today's `<storage>/Project Memory`.
#[derive(Clone)]
pub struct Notebook {
    folder: PathBuf,
    patience: Duration,
}

impl Notebook {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            patience: Duration::from_secs(5),
        }
    }

    /// How long a call waits while another program is at the notes, before it is refused.
    pub fn patience(mut self, patience: Duration) -> Self {
        self.patience = patience;
        self
    }

    /// Those of a project, or of a profile's chats outside projects.
    pub fn notes(&self, owner: Uuid) -> Notes {
        // In capitals, as today's Aere writes it.
        let name = owner.hyphenated().to_string().to_uppercase();
        self.notes_in(self.folder.join(name))
    }

    pub(crate) fn notes_in(&self, root: PathBuf) -> Notes {
        Notes {
            book: self.clone(),
            folder: Folder(root),
        }
    }

    pub fn tidy(&self, owner: Uuid) -> Tidy {
        let tidies = self.folder.join(".tidy");
        let own = tidies.join(owner.hyphenated().to_string().to_uppercase());
        Tidy::new(self.notes(owner), tidies, own)
    }

    pub(crate) fn lock(&self) -> Result<Lock, Refusal> {
        file::private_folder()
            .recursive(true)
            .create(&self.folder)?;
        file::lock(&self.folder.join(".lock"), self.patience)?.ok_or_else(|| {
            Refusal::new(
                "Another program is at the notes right now. Nothing changed: try again in a moment.",
            )
        })
    }
}

/// What one project remembers.
#[derive(Clone)]
pub struct Notes {
    pub(crate) book: Notebook,
    pub(crate) folder: Folder,
}

/// A note, as lists show it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Note {
    pub file: String,
    pub name: String,
    /// Empty when the person wrote a file without one.
    pub description: String,
    /// The person's rule: theirs, or an agent quoting them.
    pub is_rule: bool,
    pub bytes: u64,
    /// `None`: the last change was made outside Aere.
    pub by: Option<Author>,
    pub at: Option<SystemTime>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Overview {
    /// `None`: there is none, or (with `index_bytes`) it can't be read.
    pub index: Option<String>,
    pub index_lines: usize,
    pub index_bytes: u64,
    /// Newest change first.
    pub notes: Vec<Note>,
}

impl Overview {
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && match &self.index {
                Some(index) => index.trim().is_empty(),
                None => self.index_bytes == 0,
            }
    }

    /// Says to shorten the index when it is nearly full.
    pub fn nudge(&self) -> Option<String> {
        index_nudge(self.index.as_deref()?)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Saved {
    pub file: String,
    /// What the agent should do about it next.
    pub nudges: Vec<String>,
    /// The index got a line, lost one, or has it in new words.
    pub index_changed: bool,
}

/// What a save replaced or removed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Version {
    pub id: String,
    /// When it was replaced.
    pub at: SystemTime,
    /// Who had written it: an [`Author`]'s label, or "outside Aere".
    pub by: String,
}

impl Notes {
    /// The folder, for a person who wants to see it.
    pub fn path(&self) -> &std::path::Path {
        &self.folder.0
    }

    /// Everything below happens while this is held.
    pub(crate) fn lock(&self) -> Result<Lock, Refusal> {
        let lock = self.book.lock()?;
        self.folder.finish_pending()?;
        Ok(lock)
    }

    // Reading

    pub fn overview(&self) -> Result<Overview, Refusal> {
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        let meta = self.folder.meta()?;
        let mut overview = Overview::default();
        if let Some(index) = listing.find(INDEX)
            && let Some(found) = self.folder.look(index)?
        {
            overview.index_bytes = found.bytes;
            overview.index = found.text.ok();
            overview.index_lines = overview.index.as_deref().map_or(0, line_count);
        }
        for file in listing.notes() {
            if let Some(found) = self.folder.look(file)? {
                overview.notes.push(note(file, &found, &meta));
            }
        }
        overview
            .notes
            .sort_by_key(|note| std::cmp::Reverse(note.at));
        Ok(overview)
    }

    /// One note, or the index, with its whole text. `None`: there is no such file.
    pub fn note(&self, name: &str) -> Result<Option<(Note, String)>, Refusal> {
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        let Some(file) = listing.find(name) else {
            return Ok(None);
        };
        let Some(found) = self.folder.look(file)? else {
            return Ok(None);
        };
        let note = note(file, &found, &self.folder.meta()?);
        Ok(Some((note, found.text?)))
    }

    /// Newest first, also of a note that is gone.
    pub fn versions(&self, file: &str) -> Result<Vec<Version>, Refusal> {
        let _lock = self.lock()?;
        self.folder.versions(file)
    }

    // Changing, for agents and the person

    /// Makes a note, or the index if there is none. A new note gets its line in the index.
    ///
    /// `said` is what the person wrote themselves in this project's chats, for a note that says it is their rule; without
    /// [`crate::claims_rule`] it isn't looked at. What they pasted isn't their words.
    pub fn create(
        &self,
        name: &str,
        text: &str,
        by: &Author,
        said: &[String],
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let is_index = name.eq_ignore_ascii_case(INDEX);
        let name = if is_index { INDEX } else { name };
        if !is_index && !is_note_name(name) {
            return Err(Refusal::new(format!(
                "A note's file name is letters, digits, - or _ and ends in .md (at most {MAX_FILE_NAME_CHARACTERS} characters), like /memories/release-flow.md."
            )));
        }
        let text = with_plain_ends(text);
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        if let Some(found) = listing.find(name) {
            return Err(Refusal::new(format!(
                "/memories/{found} already exists. Update it with str_replace (view it first); create is only for a new subject."
            )));
        }
        if listing.is_taken(name) {
            return Err(taken(name));
        }
        let front = if is_index {
            check_index(&text)?;
            None
        } else {
            Some(check_note(&text)?)
        };
        if !by.is_person() {
            check_seen(&text)?;
        }
        if secrets(&text) > 0 {
            return Err(secret_refusal());
        }
        let mut meta = self.folder.meta()?;
        // Of a file by this name that the person took out of the folder.
        meta.files.remove(name);
        let at = whole_seconds(now);
        let Some(front) = front else {
            meta.sign(INDEX, &text, by, false, at);
            self.folder
                .commit(vec![Change::write(INDEX, &text)], &meta, now)?;
            return Ok(Saved {
                file: INDEX.to_owned(),
                nudges: index_nudge(&text)
                    .into_iter()
                    .chain(date_nudge(&text))
                    .collect(),
                index_changed: false,
            });
        };
        check_rule(&front, &text, false, by, said)?;
        self.check_subject(&listing, name, &front)?;
        if listing.notes().count() >= MAX_NOTES {
            return Err(Refusal::new(format!(
                "The memory already holds {MAX_NOTES} notes, the most. Merge related notes or delete stale ones first."
            )));
        }
        let mut changes = vec![Change::write(name, &text)];
        meta.sign(name, &text, by, front.claims_rule(), at);
        let mut nudges = Vec::new();
        let (index_file, index) = self.index(&listing)?;
        let has_line = index
            .as_deref()
            .is_some_and(|index| !lines_of(index, name).is_empty());
        if !has_line {
            let index = with_line(index.as_deref(), &index_line(name, &front));
            check_index(&index).map_err(|refusal| {
                Refusal::new(format!(
                    "{INDEX} is full, so the note wasn't saved. {refusal}"
                ))
            })?;
            nudges.extend(index_nudge(&index));
            meta.sign(&index_file, &index, by, false, at);
            changes.push(Change::write(&index_file, &index));
        }
        nudges.extend(date_nudge(&text));
        self.folder.commit(changes, &meta, now)?;
        Ok(Saved {
            file: name.to_owned(),
            nudges,
            index_changed: !has_line,
        })
    }

    /// Puts `new` in the place of `old`, which has to be in the file as it is now exactly once. `said` as in [`Notes::create`].
    pub fn replace(
        &self,
        name: &str,
        old: &str,
        new: &str,
        by: &Author,
        said: &[String],
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let (old, new) = (with_plain_ends(old), with_plain_ends(new));
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        let (file, current) = self.existing(&listing, name, "; create makes a new one")?;
        if old.is_empty() {
            return Err(Refusal::new(
                "str_replace needs old_str: the exact text to replace.",
            ));
        }
        match current.matches(&old).count() {
            0 => {
                return Err(Refusal {
                    now: Some(current),
                    ..Refusal::new(format!(
                        "old_str isn't in /memories/{file} (it may have changed since you read it)."
                    ))
                });
            }
            1 => {}
            count => {
                return Err(Refusal::new(format!(
                    "old_str appears {count} times in /memories/{file}: include more of the text around it so it appears once."
                )));
            }
        }
        let text = current.replacen(&old, &new, 1);
        if text == current {
            return Ok(Saved {
                file,
                nudges: Vec::new(),
                index_changed: false,
            });
        }
        let is_index = file.eq_ignore_ascii_case(INDEX);
        let front = if is_index {
            check_index(&text)?;
            None
        } else {
            Some(check_note(&text)?)
        };
        if !by.is_person() {
            check_seen(&new)?;
        }
        // On the whole text too: a key can't be put together over two saves.
        if secrets(&new) > 0 || secrets(&text) > secrets(&current) {
            return Err(secret_refusal());
        }
        let mut meta = self.folder.meta()?;
        let at = whole_seconds(now);
        let Some(front) = front else {
            if !by.is_person() {
                self.check_rule_lines(&listing, &meta, &current, &text)?;
            }
            meta.sign(&file, &text, by, false, at);
            self.folder
                .commit(vec![Change::write(&file, &text)], &meta, now)?;
            return Ok(Saved {
                file,
                nudges: index_nudge(&text)
                    .into_iter()
                    .chain(date_nudge(&new))
                    .collect(),
                index_changed: false,
            });
        };
        let was_rule = self.folder.is_protected(&file, &current, &meta);
        check_rule(&front, &text, was_rule, by, said)?;
        let old_front = Front::of(&current);
        let is_renamed = old_front
            .as_ref()
            .is_none_or(|old| old.name != front.name || old.description != front.description);
        if is_renamed {
            self.check_subject(&listing, &file, &front)?;
        }
        let mut changes = vec![Change::write(&file, &text)];
        meta.sign(&file, &text, by, front.claims_rule(), at);
        // The line Aere wrote for it follows. One that somebody put into other words stays.
        let mut index_changed = false;
        if let Some(old_front) = old_front.filter(|_| is_renamed)
            && let (index_file, Some(index)) = self.index(&listing)?
        {
            let (was, will) = (index_line(&file, &old_front), index_line(&file, &front));
            let lines: Vec<_> = index
                .split('\n')
                .map(|line| if line == was { &will } else { line })
                .collect();
            let updated = lines.join("\n");
            if updated != index && check_index(&updated).is_ok() {
                meta.sign(&index_file, &updated, by, false, at);
                changes.push(Change::write(&index_file, &updated));
                index_changed = true;
            }
        }
        self.folder.commit(changes, &meta, now)?;
        Ok(Saved {
            file,
            nudges: date_nudge(&new).into_iter().collect(),
            index_changed,
        })
    }

    /// Removes a note and its lines in the index. What it said is kept as an earlier version.
    pub fn delete(&self, name: &str, by: &Author, now: SystemTime) -> Result<Saved, Refusal> {
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        let (file, current) = self.existing(&listing, name, "")?;
        if file.eq_ignore_ascii_case(INDEX) {
            return Err(Refusal::new(format!(
                "{INDEX} can't be deleted: shorten it with str_replace."
            )));
        }
        let mut meta = self.folder.meta()?;
        if !by.is_person() && self.folder.is_protected(&file, &current, &meta) {
            return Err(Refusal::new(format!(
                "/memories/{file} is the person's rule: only the person can remove it."
            )));
        }
        let mut changes = vec![Change::remove(&file)];
        meta.files.remove(&file);
        let mut index_changed = false;
        if let (index_file, Some(index)) = self.index(&listing)? {
            let lines: Vec<_> = index
                .split('\n')
                .filter(|line| !is_line_of(line, &file))
                .collect();
            let updated = lines.join("\n");
            if updated != index {
                meta.sign(&index_file, &updated, by, false, whole_seconds(now));
                changes.push(Change::write(&index_file, &updated));
                index_changed = true;
            }
        }
        self.folder.commit(changes, &meta, now)?;
        Ok(Saved {
            file,
            nudges: Vec::new(),
            index_changed,
        })
    }

    // Changing, for the person alone

    /// Writes a whole note or the index, signed as the person's. `None` for `as_rule` leaves it what it is. `seen` is the text
    /// that the person was shown: a newer one isn't written over. Without it, whatever is there goes.
    pub fn write(
        &self,
        name: &str,
        text: &str,
        as_rule: Option<bool>,
        seen: Option<&str>,
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let _lock = self.lock()?;
        self.write_locked(name, text, as_rule, seen, now)
    }

    fn write_locked(
        &self,
        name: &str,
        text: &str,
        as_rule: Option<bool>,
        seen: Option<&str>,
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let text = with_plain_ends(text);
        let listing = self.folder.list()?;
        let file = match listing.find(name) {
            Some(file) => file.to_owned(),
            None if !is_file_name(name) => {
                return Err(Refusal::new(
                    "A note can't have that file name on every system.",
                ));
            }
            None if listing.is_taken(name) || listing.files.len() >= MAX_FILES => {
                return Err(taken(name));
            }
            None => name.to_owned(),
        };
        let current = self.folder.read(&file)?;
        if let (Some(seen), Some(current)) = (seen, &current)
            && seen != current
        {
            return Err(Refusal::new(
                "This note was changed meanwhile. Save again to put yours in its place.",
            ));
        }
        let is_index = file.eq_ignore_ascii_case(INDEX);
        let front = if is_index {
            check_index(&text)?;
            None
        } else {
            Some(check_note(&text)?)
        };
        if secrets(&text) > 0 {
            return Err(secret_refusal());
        }
        let mut meta = self.folder.meta()?;
        let at = whole_seconds(now);
        let is_rule = !is_index
            && as_rule.unwrap_or_else(|| {
                current
                    .as_deref()
                    .is_some_and(|current| self.folder.is_protected(&file, current, &meta))
            });
        let person = Author::person();
        let mut changes = vec![Change::write(&file, &text)];
        meta.sign(&file, &text, &person, is_rule, at);
        let mut index_changed = false;
        // An index that can't be read doesn't stop the person from saving a note.
        if let Some(front) = front
            && let Ok((index_file, index)) = self.index(&listing)
        {
            let old = current.as_deref().and_then(Front::of);
            if let Some(updated) = following(index.as_deref(), &file, old.as_ref(), &front) {
                meta.sign(&index_file, &updated, &person, false, at);
                changes.push(Change::write(&index_file, &updated));
                index_changed = true;
            }
        }
        self.folder.commit(changes, &meta, now)?;
        Ok(Saved {
            file,
            nudges: Vec::new(),
            index_changed,
        })
    }

    /// Puts an earlier version back as the person's save. What is there now becomes one in turn.
    pub fn restore(&self, file: &str, id: &str, now: SystemTime) -> Result<Saved, Refusal> {
        let _lock = self.lock()?;
        let Some(text) = self.folder.read_version(file, id)? else {
            return Err(Refusal::new("That version isn't there any more."));
        };
        // A rule that was deleted comes back as one.
        let is_gone = self.folder.list()?.find(file).is_none();
        let was_rule = is_gone.then(|| Front::of(&text).is_some_and(|front| front.claims_rule()));
        self.write_locked(file, &text, was_rule, None, now)
    }

    /// A free file name for a note that the person calls `name`: `release-flow.md`, `release-flow-2.md`.
    pub fn free_name(&self, name: &str) -> Result<String, Refusal> {
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        let words = name
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let short: String = words.chars().take(MAX_FILE_NAME_CHARACTERS - 8).collect();
        let stem = match short.trim_end_matches('-') {
            "" => "note",
            stem => stem,
        };
        let is_free = |name: &String| is_note_name(name) && !listing.is_taken(name);
        let numbered = (2..).map(|number| format!("{stem}-{number}.md"));
        std::iter::once(format!("{stem}.md"))
            .chain(numbered)
            // There are fewer files than this.
            .take(MAX_FILES + 2)
            .find(is_free)
            .ok_or_else(|| Refusal::new("There is no free name for that note."))
    }

    // Parts

    fn existing(
        &self,
        listing: &Listing,
        name: &str,
        else_do: &str,
    ) -> Result<(String, String), Refusal> {
        if let Some(file) = listing.find(name)
            && let Some(text) = self.folder.read(file)?
        {
            return Ok((file.to_owned(), text));
        }
        Err(Refusal::new(format!(
            "There's no /memories/{}. view /memories lists the notes{else_do}.",
            one_line(name, MAX_FILE_NAME_CHARACTERS)
        )))
    }

    /// The index's file, and its text if there is one.
    fn index(&self, listing: &Listing) -> Result<(String, Option<String>), Refusal> {
        let file = listing.find(INDEX).unwrap_or(INDEX);
        Ok((file.to_owned(), self.folder.read(file)?))
    }

    fn check_subject(&self, listing: &Listing, file: &str, front: &Front) -> Result<(), Refusal> {
        let Some((other, theirs)) = self.folder.same_subject(listing, file, front)? else {
            return Ok(());
        };
        let name = one_line(&theirs.name, crate::MAX_NAME_CHARACTERS);
        let description = one_line(&theirs.description, crate::MAX_DESCRIPTION_CHARACTERS);
        Err(Refusal {
            other: Some(name.clone()),
            ..Refusal::new(format!(
                "A note on this subject already exists: /memories/{other} (\"{name}\": {description}). Update it with str_replace (view it first) instead of adding another note; create a note only for a new subject."
            ))
        })
    }

    /// An agent's edit of the index leaves each rule's line as it is.
    fn check_rule_lines(
        &self,
        listing: &Listing,
        meta: &Meta,
        before: &str,
        after: &str,
    ) -> Result<(), Refusal> {
        for file in listing.notes() {
            if lines_of(before, file) == lines_of(after, file) {
                continue;
            }
            let Some(found) = self.folder.look(file)? else {
                continue;
            };
            let text = found.text.unwrap_or_default();
            if self.folder.is_protected(file, &text, meta) {
                return Err(Refusal::new(format!(
                    "That edit changes the index line of /memories/{file}, the person's rule: only the person changes or removes a rule."
                )));
            }
        }
        Ok(())
    }
}

fn note(file: &str, found: &Looked, meta: &Meta) -> Note {
    let text = found.text.as_deref().unwrap_or_default();
    let front = Front::of(text);
    let signed = meta.signed(file, text);
    let (name, description) = match front {
        Some(front) => (front.name, front.description),
        None => (stem(file).unwrap_or(file).to_owned(), String::new()),
    };
    Note {
        file: file.to_owned(),
        // The person may have written a whole page there.
        name: if characters(&name) > crate::MAX_NAME_CHARACTERS {
            one_line(&name, crate::MAX_NAME_CHARACTERS)
        } else {
            name
        },
        description: if characters(&description) > crate::MAX_DESCRIPTION_CHARACTERS {
            one_line(&description, crate::MAX_DESCRIPTION_CHARACTERS)
        } else {
            description
        },
        is_rule: meta.files.get(file).is_some_and(|record| record.is_rule),
        bytes: found.bytes,
        by: signed.map(|record| record.by.clone()),
        at: signed.map(|record| record.at).or(found.modified),
    }
}

fn taken(name: &str) -> Refusal {
    Refusal::new(format!(
        "/memories/{} can't be made: something else in the folder has that name, or the folder is full.",
        one_line(name, MAX_FILE_NAME_CHARACTERS)
    ))
}

fn with_line(index: Option<&str>, line: &str) -> String {
    let mut index = index.unwrap_or(INDEX_HEADING).to_owned();
    if !index.is_empty() && !index.ends_with('\n') {
        index.push('\n');
    }
    index + line + "\n"
}

/// The index after the person saved a note: Aere's line for it follows, or it gets one. `None`: nothing to change, or no room.
fn following(index: Option<&str>, file: &str, old: Option<&Front>, new: &Front) -> Option<String> {
    let will = index_line(file, new);
    let text = index.unwrap_or(INDEX_HEADING);
    let was = old.map(|old| index_line(file, old));
    let updated = if let Some(was) = was
        && text.split('\n').any(|line| line == was)
    {
        let mut lines: Vec<_> = text.split('\n').collect();
        let at = lines.iter().position(|line| *line == was)?;
        lines[at] = &will;
        lines.join("\n")
    } else if lines_of(text, file).is_empty() {
        with_line(index, &will)
    } else {
        return None;
    };
    (updated != text && check_index(&updated).is_ok()).then_some(updated)
}

/// Agents never change a rule, and make one only of the person's own words.
fn check_rule(
    front: &Front,
    text: &str,
    was_rule: bool,
    by: &Author,
    said: &[String],
) -> Result<(), Refusal> {
    if by.is_person() {
        return Ok(());
    }
    if was_rule {
        return Err(Refusal::new(
            "This note is the person's rule: only the person changes it. Tell them what you think should change.",
        ));
    }
    if !front.claims_rule() {
        return Ok(());
    }
    if by.is_tidy() {
        return Err(Refusal::new(
            "The tidy can't make a rule: leave rules to the person.",
        ));
    }
    let quote = front.source.as_deref().unwrap_or_default();
    if is_said(quote, said) && is_only_quote(&crate::body(text), quote) {
        Ok(())
    } else {
        Err(rule_refusal())
    }
}
