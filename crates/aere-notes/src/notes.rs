use std::{
    path::PathBuf,
    time::{Duration, SystemTime},
};

use uuid::Uuid;

use crate::{
    INDEX, MAX_DESCRIPTION_CHARACTERS, MAX_FILE_NAME_CHARACTERS, MAX_FILES, MAX_NAME_CHARACTERS,
    MAX_NOTES, MAX_RULES, Tidy,
    checks::{
        check_index, check_text, date_nudge, index_nudge, is_file_name, is_new_file_name,
        is_note_name, is_only_quote, rule_refusal, said_words, stem,
    },
    file::{self, Lock},
    folder::{Change, Folder, Listing, Looked},
    meta::{Author, Meta, whole_seconds},
    refusal::Refusal,
    text::{
        Front, INDEX_HEADING, body, came_from, compose, index_line, is_entry, is_line_of,
        line_count, lines_with, one_line, plain, says_rule,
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
            under: Vec::new(),
        }
    }

    pub fn tidy(&self, owner: Uuid) -> Tidy {
        let name = owner.hyphenated().to_string().to_uppercase();
        Tidy::new(self.notes(owner), self.folder.join(".tidy").join(name))
    }

    pub(crate) fn lock(&self) -> Result<Lock, Refusal> {
        file::private_folder()
            .recursive(true)
            .create(&self.folder)?;
        file::keep_private(&self.folder)?;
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
    /// Folders on the way that have to be folders and not links. None but for a tidy's copy.
    pub(crate) under: Vec<PathBuf>,
}

/// A note, as lists show it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Note {
    pub file: String,
    pub name: String,
    /// Empty when the person wrote a file without one.
    pub description: String,
    /// The person's rule: theirs, or an agent quoting them. One that the person wrote in an editor isn't shown as one until they
    /// save it in Aere, though agents can't change it either.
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
        self.check_way()?;
        self.folder.finish_pending()?;
        Ok(lock)
    }

    pub(crate) fn check_way(&self) -> Result<(), Refusal> {
        for folder in &self.under {
            file::folder_is_there(folder)?;
        }
        Ok(())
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

    /// Whether the person's form sends a description of `file` that came from its text by itself, as it was when they `seen` it or in a
    /// version that is still kept: they may have written on while it was saved, or somebody else changed the text. Then it follows the text.
    pub fn is_from_text(&self, file: &str, seen: &str, line: &str) -> Result<bool, Refusal> {
        if came_from(line, seen) {
            return Ok(true);
        }
        let _lock = self.lock()?;
        for version in self.folder.versions(file)? {
            let was = self.folder.read_version(file, &version.id)?;
            if was.is_some_and(|was| came_from(line, &was)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Notes that were deleted, each with the last thing it said, the last deleted first. At most `most`.
    pub fn gone(&self, most: usize) -> Result<Vec<(String, Version)>, Refusal> {
        let _lock = self.lock()?;
        self.folder.gone(most)
    }

    // Changing, for agents and the person

    /// Makes a note, or the index if there is none. A new note gets its line in the index.
    ///
    /// `said` are the messages, each whole, that the person wrote themselves in this project's chats, for a note that says it is their rule; without
    /// [`crate::claims_rule`] it isn't looked at. Its caller can't tell what they pasted, so they are asked first ([`Notes::rule_to_make`]).
    /// A rule that an agent makes gets its file name from them too, not `name`.
    pub fn create(
        &self,
        name: &str,
        text: &str,
        by: &Author,
        said: &[String],
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let text = plain(text);
        let _lock = self.lock()?;
        let made = self.made(&self.folder.list()?, name, text, by, said, now)?;
        made.save.commit(&self.folder)?;
        Ok(made.saved)
    }

    /// What [`Notes::create`] would write.
    fn made<'a>(
        &self,
        listing: &Listing,
        name: &str,
        text: String,
        by: &'a Author,
        said: &[String],
        now: SystemTime,
    ) -> Result<Made<'a>, Refusal> {
        let is_index = name.eq_ignore_ascii_case(INDEX);
        let name = if is_index { INDEX } else { name };
        if !is_index && !is_note_name(name) {
            return Err(Refusal::new(format!(
                "A note's file name is letters, digits, - or _ and ends in .md (at most {MAX_FILE_NAME_CHARACTERS} characters), like /memories/release-flow.md."
            )));
        }
        let is_agents_rule = !by.is_person() && says_rule(&text);
        if is_agents_rule && is_index {
            return Err(Refusal::new(format!(
                "{INDEX} is the list of the notes and no rule. Make a rule with create, as a note of its own."
            )));
        }
        if !is_agents_rule {
            if let Some(found) = listing.find(name) {
                return Err(Refusal::new(format!(
                    "/memories/{found} already exists. Update it with str_replace (view it first); create is only for a new subject."
                )));
            }
            if listing.is_taken(name) {
                return Err(taken(name));
            }
        }
        let front = check_text(is_index, None, &text, by.is_person())?;
        let mut save = Save::new(by, self.folder.meta()?, now);
        let Some(front) = front else {
            if !by.is_person() {
                self.check_rule_lines(listing, &save.meta, "", &text)?;
            }
            save.put(INDEX, None, &text, false);
            return Ok(Made {
                save,
                saved: saved_index(INDEX, &text, &text),
                rule: None,
            });
        };
        let (name, text, front, rule) = if is_agents_rule {
            let quote = self.check_rule(listing, &save, &text, front, said)?;
            let (text, front) = rule_of(&quote)?;
            let file = self.rule_file(listing, &quote)?;
            (file, text, front, Some(quote))
        } else {
            (name.to_owned(), text, front, None)
        };
        let name = name.as_str();
        // Of a file by this name that the person took out of the folder.
        save.meta.files.remove(name);
        self.check_subject(listing, name, &front)?;
        if listing.notes().count() >= MAX_NOTES {
            return Err(Refusal::new(format!(
                "The memory already holds {MAX_NOTES} notes, the most. Merge related notes or delete stale ones first."
            )));
        }
        let is_rule = says_rule(&text);
        save.put(name, None, &text, is_rule);
        let mut nudges = Vec::new();
        let (index_file, index) = self.index(listing)?;
        let updated = following(index.as_deref(), name, None, &front, is_rule);
        if let Some(updated) = &updated {
            check_index(updated, None).map_err(|refusal| {
                Refusal::new(format!(
                    "{INDEX} is full, so the note wasn't saved. {refusal}"
                ))
            })?;
            if !by.is_person() {
                let was = plain(index.as_deref().unwrap_or_default());
                self.check_rule_lines(listing, &save.meta, &was, updated)?;
            }
            nudges.extend(index_nudge(updated));
            save.put(index_file, index.as_deref(), updated, false);
        }
        nudges.extend(date_nudge(&text));
        let saved = Saved {
            file: name.to_owned(),
            nudges,
            index_changed: updated.is_some(),
        };
        Ok(Made { save, saved, rule })
    }

    /// Puts `new` in the place of `old`, which has to be in the file as it is now exactly once.
    pub fn replace(
        &self,
        name: &str,
        old: &str,
        new: &str,
        by: &Author,
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let (old, new) = (plain(old), plain(new));
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        let (file, was) = self.existing(&listing, name, "; create makes a new one")?;
        let current = plain(&was);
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
        let is_index = file.eq_ignore_ascii_case(INDEX);
        let mut save = Save::new(by, self.folder.meta()?, now);
        let was_rule = self.folder.is_protected(&file, &was, &save.meta);
        if was_rule && !by.is_person() {
            return Err(Refusal::new(format!(
                "/memories/{file} is the person's rule: only the person changes it. Tell them what you think should change."
            )));
        }
        if text == current {
            return Ok(Saved {
                file,
                nudges: Vec::new(),
                index_changed: false,
            });
        }
        let front = check_text(is_index, Some(&current), &text, by.is_person())?;
        let Some(front) = front else {
            if !by.is_person() {
                self.check_rule_lines(&listing, &save.meta, &current, &text)?;
            }
            save.put(&file, Some(&was), &text, false);
            save.commit(&self.folder)?;
            return Ok(saved_index(&file, &text, &new));
        };
        if !by.is_person() && !is_index && says_rule(&text) {
            // Its file has a name that an agent chose.
            return Err(Refusal::new(
                "A note doesn't become a rule. Make the rule with create, as a note of its own.",
            ));
        }
        let old = Front::of(&current);
        let is_renamed = old
            .as_ref()
            .is_none_or(|old| old.name != front.name || old.description != front.description);
        if is_renamed {
            self.check_subject(&listing, &file, &front)?;
        }
        let is_rule = says_rule(&text);
        save.put(&file, Some(&was), &text, is_rule);
        let becomes_rule = is_rule && !was_rule;
        let index_changed = (is_renamed || becomes_rule)
            && self.follow(
                &listing,
                &file,
                old.as_ref(),
                &front,
                becomes_rule,
                &mut save,
            )?;
        save.commit(&self.folder)?;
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
        let (file, was) = self.existing(&listing, name, "")?;
        if file.eq_ignore_ascii_case(INDEX) {
            return Err(Refusal::new(format!(
                "{INDEX} can't be deleted: shorten it with str_replace."
            )));
        }
        let mut save = Save::new(by, self.folder.meta()?, now);
        if !by.is_person() && self.folder.is_protected(&file, &was, &save.meta) {
            return Err(Refusal::new(format!(
                "/memories/{file} is the person's rule: only the person can remove it."
            )));
        }
        save.changes.push(Change::new(&file, Some(&was), None));
        save.meta.files.remove(&file);
        let mut index_changed = false;
        // One that can't be read doesn't keep the note here.
        if let Ok((index_file, Some(index))) = self.index(&listing) {
            let text = plain(&index);
            let updated = text.split('\n').filter(|line| !is_line_of(line, &file));
            let updated = updated.collect::<Vec<_>>().join("\n");
            if updated != text {
                save.put(index_file, Some(&index), &updated, false);
                index_changed = true;
            }
        }
        save.commit(&self.folder)?;
        Ok(Saved {
            file,
            nudges: Vec::new(),
            index_changed,
        })
    }

    // Changing, for the person alone

    /// Writes a whole note or the index, signed as the person's. A note that says `type: rule` is their rule from then on, and one
    /// that doesn't isn't ([`crate::compose`] writes it). `seen` is the text that the person was shown: a newer one isn't written
    /// over but comes back in [`Refusal::now`]. Without it, whatever is there goes.
    pub fn write(
        &self,
        name: &str,
        text: &str,
        seen: Option<&str>,
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let _lock = self.lock()?;
        self.write_locked(name, &plain(text), seen, true, now)
    }

    fn write_locked(
        &self,
        name: &str,
        text: &str,
        seen: Option<&str>,
        is_checked: bool,
        now: SystemTime,
    ) -> Result<Saved, Refusal> {
        let listing = self.folder.list()?;
        let file = match listing.find(name) {
            Some(file) => file,
            None if !(is_new_file_name(name) || !is_checked && is_file_name(name)) => {
                return Err(Refusal::new(
                    "A note can't have that file name on every system.",
                ));
            }
            // One place is left for the index.
            None if listing.is_taken(name) || listing.files.len() + 1 >= MAX_FILES => {
                return Err(taken(name));
            }
            None => name,
        };
        let was = self.folder.read(file)?;
        if let (Some(seen), Some(was)) = (seen, &was)
            && seen != was
        {
            return Err(Refusal {
                now: Some(was.clone()),
                ..Refusal::new(
                    "This note was changed meanwhile. Open it again to see what it says now.",
                )
            });
        }
        let is_index = file.eq_ignore_ascii_case(INDEX);
        let front = if is_checked {
            check_text(is_index, None, text, true)?
        } else {
            Front::of(text)
        };
        let person = Author::person();
        let mut save = Save::new(&person, self.folder.meta()?, now);
        let is_rule = !is_index && says_rule(text);
        let becomes_rule = {
            let was_rule = was
                .as_deref()
                .is_some_and(|was| self.folder.is_protected(file, was, &save.meta));
            is_rule && !was_rule
        };
        save.put(file, was.as_deref(), text, is_rule);
        let old = was.as_deref().and_then(Front::of);
        let index_changed = match front {
            Some(front) if !is_index => self.follow(
                &listing,
                file,
                old.as_ref(),
                &front,
                becomes_rule,
                &mut save,
            )?,
            _ => false,
        };
        save.commit(&self.folder)?;
        Ok(Saved {
            file: file.to_owned(),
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
        // A note that is gone comes back whatever it says: it may be one that the person wrote in an editor.
        let is_checked = self.folder.list()?.find(file).is_some();
        self.write_locked(file, &text, None, is_checked, now)
    }

    /// A free file name for a note that the person calls `name`: `release-flow.md`, `release-flow-2.md`.
    pub fn free_name(&self, name: &str) -> Result<String, Refusal> {
        let _lock = self.lock()?;
        let listing = self.folder.list()?;
        free_file(&listing, name, |_| true)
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
    fn index<'a>(&self, listing: &'a Listing) -> Result<(&'a str, Option<String>), Refusal> {
        let file = listing.find(INDEX).unwrap_or(INDEX);
        Ok((file, self.folder.read(file)?))
    }

    /// Has the index follow the save of a note. `false`: nothing to change there, no room, or it can't be read. None of that
    /// stops the save.
    fn follow(
        &self,
        listing: &Listing,
        file: &str,
        old: Option<&Front>,
        new: &Front,
        becomes_rule: bool,
        save: &mut Save<'_>,
    ) -> Result<bool, Refusal> {
        let Ok((index_file, index)) = self.index(listing) else {
            return Ok(false);
        };
        let was = plain(index.as_deref().unwrap_or_default());
        let Some(updated) = following(index.as_deref(), file, old, new, becomes_rule) else {
            return Ok(false);
        };
        if check_index(&updated, Some(&was)).is_err() {
            return Ok(false);
        }
        if !save.by.is_person() {
            // As it was before this save.
            let meta = self.folder.meta()?;
            self.check_rule_lines(listing, &meta, &was, &updated)?;
        }
        save.put(index_file, index.as_deref(), &updated, false);
        Ok(true)
    }

    /// The words of the person's that an agent's rule is made of, in their spelling. Aere writes the whole note from them: a name or
    /// a description of the agent's would be read as the person's too.
    fn check_rule(
        &self,
        listing: &Listing,
        save: &Save<'_>,
        text: &str,
        front: Front,
        said: &[String],
    ) -> Result<String, Refusal> {
        if save.by.is_tidy() {
            return Err(Refusal::new(
                "The tidy can't make a rule: leave rules to the person.",
            ));
        }
        let quote = front.source.unwrap_or_default();
        if !is_only_quote(&body(text), &quote) {
            return Err(rule_refusal());
        }
        // In their spelling: "???" after it would say something else.
        let quote = said_words(&quote, said).ok_or_else(rule_refusal)?;
        let rules = listing.notes().filter(|file| {
            save.meta
                .files
                .get(*file)
                .is_some_and(|record| record.is_rule)
        });
        if rules.count() >= MAX_RULES {
            return Err(Refusal::new(format!(
                "The memory already holds {MAX_RULES} rules, the most that agents can make. The person can remove some."
            )));
        }
        Ok(quote)
    }

    /// The words of the rule that [`Notes::create`] would make with the same arguments, for the person to say yes to first. `None`:
    /// it wouldn't make one. Refused as there.
    pub fn rule_to_make(
        &self,
        name: &str,
        text: &str,
        by: &Author,
        said: &[String],
        now: SystemTime,
    ) -> Result<Option<String>, Refusal> {
        let text = plain(text);
        if by.is_person() || !says_rule(&text) {
            return Ok(None);
        }
        let _lock = self.lock()?;
        let made = self.made(&self.folder.list()?, name, text, by, said, now)?;
        Ok(made.rule)
    }

    /// The file of a rule that an agent makes. One that the index names already isn't free: what stands there would stand beside the
    /// rule, and nobody but the person could take it out.
    fn rule_file(&self, listing: &Listing, quote: &str) -> Result<String, Refusal> {
        let (_, index) = self.index(listing)?;
        let index = plain(index.as_deref().unwrap_or_default());
        // One made of a part of the words could say something else.
        let words = quote.trim_end_matches(['.', '!']);
        let is_whole = |c: char| c.is_ascii_alphanumeric() || c == ' ';
        let is_name = words.len() <= LONGEST_STEM && words.chars().all(is_whole);
        let stem = if is_name { words } else { "note" };
        free_file(listing, stem, |file| {
            // Nor is that of a deleted note: its versions would pass for the rule's.
            let is_new = self.folder.was_there(file).is_ok_and(|was| !was);
            is_new && lines_with(&index, file).is_empty()
        })
    }

    fn check_subject(&self, listing: &Listing, file: &str, front: &Front) -> Result<(), Refusal> {
        let Some((other, theirs)) = self.folder.same_subject(listing, file, front)? else {
            return Ok(());
        };
        Err(Refusal {
            other: Some(one_line(&theirs.name, MAX_NAME_CHARACTERS)),
            ..Refusal::new(format!(
                "A note on this subject already exists: /memories/{other}. Update it with str_replace (view it first) instead of adding another note; create a note only for a new subject."
            ))
        })
    }

    /// An agent's edit of the index leaves each line that names a rule as it is, or puts Aere's own line for it there. Another
    /// note's line may go, with its note.
    pub(crate) fn check_rule_lines(
        &self,
        listing: &Listing,
        meta: &Meta,
        before: &str,
        after: &str,
    ) -> Result<(), Refusal> {
        for file in listing.notes() {
            let lines = lines_with(after, file);
            let mut were = lines_with(before, file);
            were.retain(|line| {
                let is_anothers = is_entry(line) && !is_line_of(line, file);
                !is_anothers || lines.contains(line)
            });
            if lines == were {
                continue;
            }
            let Some(found) = self.folder.look(file)? else {
                continue;
            };
            let text = found.text.unwrap_or_default();
            let is_aeres = || {
                Front::of(&text).is_some_and(|front| lines == [index_line(file, &front).as_str()])
            };
            if self.folder.is_protected(file, &text, meta) && !is_aeres() {
                return Err(Refusal::new(format!(
                    "That changes what the index says about /memories/{file}, the person's rule: only the person changes or removes a rule. Don't name its file in another line or description."
                )));
            }
        }
        Ok(())
    }
}

/// The whole note of an agent's rule: the person's words, and nothing else.
fn rule_of(quote: &str) -> Result<(String, Front), Refusal> {
    let name = one_line(quote, MAX_NAME_CHARACTERS);
    let description = one_line(quote, MAX_DESCRIPTION_CHARACTERS);
    let source = format!("---\ntype: rule\nsource: {quote}\n---\n");
    let text = compose(&name, &description, true, quote, Some(&source));
    let front = check_text(false, None, &text, false)?.ok_or_else(rule_refusal)?;
    Ok((text, front))
}

/// Leaves room for a number and the ending.
const LONGEST_STEM: usize = MAX_FILE_NAME_CHARACTERS - 8;

/// A file name made of `name` that nobody has, and that `suits`.
fn free_file(
    listing: &Listing,
    name: &str,
    suits: impl Fn(&str) -> bool,
) -> Result<String, Refusal> {
    let words = name
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let short: String = words.chars().take(LONGEST_STEM).collect();
    let stem = match short.trim_end_matches('-') {
        "" => "note",
        stem => stem,
    };
    let is_free = |name: &String| is_note_name(name) && !listing.is_taken(name) && suits(name);
    let numbered = (2..).map(|number| format!("{stem}-{number}.md"));
    std::iter::once(format!("{stem}.md"))
        .chain(numbered)
        // There are fewer files than this.
        .take(MAX_FILES + 2)
        .find(is_free)
        .ok_or_else(|| Refusal::new("There is no free name for that note."))
}

/// A new note that isn't written yet.
struct Made<'a> {
    save: Save<'a>,
    saved: Saved,
    /// The person's words, if it is an agent's rule.
    rule: Option<String>,
}

/// What one save changes, and the signatures it leaves.
struct Save<'a> {
    by: &'a Author,
    now: SystemTime,
    meta: Meta,
    changes: Vec<Change>,
}

impl<'a> Save<'a> {
    fn new(by: &'a Author, meta: Meta, now: SystemTime) -> Self {
        Self {
            by,
            now,
            meta,
            changes: Vec::new(),
        }
    }

    fn put(&mut self, file: &str, was: Option<&str>, text: &str, is_rule: bool) {
        self.meta
            .sign(file, text, self.by, is_rule, whole_seconds(self.now));
        self.changes.push(Change::new(file, was, Some(text)));
    }

    fn commit(self, folder: &Folder) -> Result<(), Refusal> {
        folder.commit(self.changes, self.meta, self.now)
    }
}

/// `new` is what the save put in.
fn saved_index(file: &str, text: &str, new: &str) -> Saved {
    Saved {
        file: file.to_owned(),
        nudges: index_nudge(text)
            .into_iter()
            .chain(date_nudge(new))
            .collect(),
        index_changed: false,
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
        name: one_line(&name, MAX_NAME_CHARACTERS),
        description: one_line(&description, MAX_DESCRIPTION_CHARACTERS),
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

/// The index after a save of a note: Aere's line for it follows, or it gets one. One in somebody's own words stays, but not when
/// the note becomes a rule. `None`: nothing to change.
fn following(
    index: Option<&str>,
    file: &str,
    old: Option<&Front>,
    new: &Front,
    becomes_rule: bool,
) -> Option<String> {
    let text = plain(index.unwrap_or(INDEX_HEADING));
    let will = index_line(file, new);
    let was = old.map(|old| index_line(file, old));
    let mut lines: Vec<&str> = text.split('\n').collect();
    let first = lines.iter().position(|line| is_line_of(line, file));
    let ours = lines.iter().position(|line| was.as_deref() == Some(line));
    match (becomes_rule, first, ours) {
        (true, Some(first), _) => {
            lines[first] = &will;
            let mut at = 0..;
            lines.retain(|line| at.next() == Some(first) || !is_line_of(line, file));
        }
        (false, _, Some(ours)) => lines[ours] = &will,
        (false, Some(_), None) => {}
        (_, None, _) => {
            // After the last line, which may have no end.
            if lines.last() == Some(&"") {
                lines.pop();
            }
            lines.extend([will.as_str(), ""]);
        }
    }
    let updated = lines.join("\n");
    (updated != text).then_some(updated)
}
