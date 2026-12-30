// Added for Aere Agents.
//! What a project's agents and the person write down for later ones, and
//! what the person's chats outside projects remember: `aere-notes` keeps it
//! in `<home>/private/notes`. An agent reaches it with its `memory` tool,
//! the person in the app.
//!
//! Who saves is known from the connection a call came in on. An agent makes
//! a rule only out of one whole message of the person's, and only once they
//! said yes to it on a card: the message may have meant less than it says
//! alone, or not have been typed by them.

use crate::project_tools::{Done, agent, nonce};
use crate::thread::CARRY_ON;
use crate::worktrees::blocking;
use crate::{Core, CoreResult, internal};
use aere_notes::{Author, Notebook, Notes, Refusal};
use aere_tools::answer::memory::{self as words, Changed, Owner, no_such_note};
use aere_tools::{Answer, Command, MemoryFile};
use chrono::{DateTime, Local};
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event, GoneNote, NoteDraft, NoteInfo, NoteSeen,
    NoteVersion, NotesOverview, Project, ProjectId, Response, Thread,
};
use std::sync::Arc;
use std::time::SystemTime;
use uuid::Uuid;

/// The chats outside projects have one memory. It stays when their project's
/// entry is made anew, so it isn't named after that. Whoever adds a project
/// from another machine picks its id, and can't pick this (`check_id`).
pub(crate) const CHATS: Uuid = Uuid::from_u128(0x6165_7265_6368_4174_8000_6e6f_7465_7331);
/// A message longer than this is no rule, whatever stands around its words.
const LONGEST_RULE: usize = 1_000;
/// How often another name is looked for when somebody took the one that was
/// free.
const NAMES: usize = 5;
/// So many earlier versions of a note a menu shows.
const MENU: usize = 10;

fn ms(at: SystemTime) -> i64 {
    let since = at.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    })
}

/// "2026-12-17 09:15"
fn here(at: SystemTime) -> String {
    let at: DateTime<Local> = at.into();
    at.format("%Y-%m-%d %H:%M").to_string()
}

fn by(author: &Author) -> String {
    match &author.agent {
        Some(agent) => format!("{} ({agent})", author.label),
        None => author.label.clone(),
    }
}

/// `None`: the person gave the file a name that agents can't call it by.
fn for_agent(note: &aere_notes::Note, text: Option<String>) -> Option<words::Note> {
    Some(words::Note {
        file: MemoryFile::named(&note.file)?,
        name: note.name.clone(),
        bytes: usize::try_from(note.bytes).unwrap_or(usize::MAX),
        changed: Changed {
            at: note.at.map(here),
            by: note.by.as_ref().map(by),
        },
        is_rule: note.is_rule,
        text,
    })
}

fn for_person(note: aere_notes::Note) -> NoteInfo {
    NoteInfo {
        file: note.file,
        name: note.name,
        description: note.description,
        is_rule: note.is_rule,
        bytes: note.bytes,
        by: note.by.as_ref().map(by),
        at_ms: note.at.map(ms),
    }
}

/// What a call of the tool did.
struct Called {
    answer: Answer,
    /// The notes aren't as they were.
    changed: bool,
}

impl Called {
    fn only(answer: impl Into<Answer>) -> Self {
        Self {
            answer: answer.into(),
            changed: false,
        }
    }

    fn refused(why: Refusal) -> Self {
        let text = aere_tools::Refusal(why.text);
        let (other, now) = (why.other.as_deref(), why.now.as_deref());
        Self::only(words::refused(text, other, now, nonce()))
    }
}

fn view(notes: &Notes, owner: Owner) -> Result<Called, Refusal> {
    let all = notes.overview()?;
    let sizes: Vec<usize> = all
        .notes
        .iter()
        .map(|note| usize::try_from(note.bytes).unwrap_or(usize::MAX))
        .collect();
    let whole = match owner {
        Owner::Project => vec![false; sizes.len()],
        Owner::Chats => words::shows_whole(&sizes),
    };
    let mut shown = Vec::new();
    for (note, is_whole) in all.notes.iter().zip(whole) {
        // One that is gone or can't be read since is only in the list.
        let text = is_whole.then(|| notes.note(&note.file).ok().flatten());
        let text = text.flatten().map(|(_, text)| aere_notes::body(&text));
        shown.extend(for_agent(note, text));
    }
    let nudge = [all.nudge(), closed(&all.notes)];
    let nudge: Vec<_> = nudge.into_iter().flatten().collect();
    let nudge = (!nudge.is_empty()).then(|| nudge.join(" "));
    let index = match all.index {
        None if all.index_bytes > 0 => {
            Some("(It can't be read here: it is too long, or not text.)".to_owned())
        }
        index => index,
    };
    let overview = words::Overview {
        index,
        index_lines: all.index_lines,
        notes: shown,
        nudge,
    };
    Ok(Called::only(words::view(owner, &overview, nonce())))
}

/// Notes in files that the person gave a name which agents can't call them
/// by. The person's rules may be among them.
fn closed(notes: &[aere_notes::Note]) -> Option<String> {
    let closed = notes
        .iter()
        .filter(|note| MemoryFile::named(&note.file).is_none());
    let (all, rules) = closed.fold((0, 0), |(all, rules), note| {
        (all + 1, rules + usize::from(note.is_rule))
    });
    (all > 0).then(|| {
        format!(
            "Not listed, because only the person can open files with such names: {all}, of which their rules: {rules}. Ask them when it matters."
        )
    })
}

fn do_command(
    notes: &Notes,
    owner: Owner,
    command: &Command,
    me: &Author,
    said: &[String],
) -> Result<Called, Refusal> {
    let now = SystemTime::now();
    let (file, saved, done) = match command {
        Command::View(None) => return view(notes, owner),
        Command::View(Some(file)) => {
            let found = notes.note(file.as_str())?;
            let found = found.and_then(|(note, text)| Some((for_agent(&note, None)?, text)));
            return Ok(Called::only(match found {
                Some((note, text)) => words::note(&note, &text, nonce()),
                None => no_such_note(file).into(),
            }));
        }
        Command::Create { file, text } => (
            file,
            notes.create(file.as_str(), text, me, said, now)?,
            words::Done::Created,
        ),
        Command::Replace { file, old, new } => (
            file,
            notes.replace(file.as_str(), old, new, me, now)?,
            words::Done::Updated,
        ),
        Command::Delete(file) => (
            file,
            notes.delete(file.as_str(), me, now)?,
            words::Done::Deleted,
        ),
    };
    // A rule's file has another name than the agent gave it.
    let file = MemoryFile::named(&saved.file).unwrap_or_else(|| file.clone());
    Ok(Called {
        answer: words::done(done, &file, saved.index_changed, &saved.nudges),
        changed: true,
    })
}

impl Core {
    fn notebook(&self) -> CoreResult<Notebook> {
        let folder = self.opts().notes_dir.as_ref();
        let folder = folder.ok_or_else(|| internal("there is no place for notes"))?;
        Ok(Notebook::new(folder))
    }

    /// Whose notes the chats of `project` have.
    fn notes_of(&self, project: &Project) -> CoreResult<(Notes, Owner)> {
        if self.is_chats(project) {
            return Ok((self.notebook()?.notes(CHATS), Owner::Chats));
        }
        Ok((self.notebook()?.notes(owner_of(project)?), Owner::Project))
    }

    /// Whether the person's chats outside projects remember anything yet.
    pub(crate) async fn has_chat_notes(&self) -> bool {
        let Ok(notebook) = self.notebook() else {
            return false;
        };
        let look = blocking(move || Ok(notebook.notes(CHATS).overview()));
        // One that can't be read isn't said to be empty.
        !matches!(look.await, Ok(Ok(all)) if all.is_empty())
    }

    /// An agent's call of its `memory` tool.
    pub(crate) async fn memory_for_agent(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        command: Command,
    ) -> Done {
        let trouble = |err: ErrorBody| aere_tools::Refusal(err.message);
        let (notes, owner) = self.notes_of(project).map_err(trouble)?;
        let name = agent(&me.harness).title();
        let author = match me.number() {
            _ if me.is_coordinator() => Author::agent("coordinator", name),
            Some(number) => Author::agent(&format!("t{number}"), name),
            None => Author::chat(name),
        };
        let mut said = Vec::new();
        if let Command::Create { file, text } = &command
            && aere_notes::claims_rule(text)
        {
            let made = self.rule_to_make(&project.id, &notes, &author, file, text);
            match made.await {
                Ok(Ok(None)) => {}
                Ok(Ok(Some(words))) => {
                    self.ask_for_rule(me, owner, &words).await?;
                    if matches!(owner, Owner::Chats) && !self.config().threads.remember_chats {
                        let off = "The person has turned off remembering across chats meanwhile, so nothing was saved.";
                        return Err(aere_tools::Refusal(off.to_owned()));
                    }
                    said.push(words);
                }
                Ok(Err(why)) => return Ok(Called::refused(why).answer),
                Err(err) => return Err(trouble(err)),
            }
        }
        let called = blocking(move || {
            let done = do_command(&notes, owner, &command, &author, &said);
            Ok(done.unwrap_or_else(Called::refused))
        });
        let called = called.await.map_err(trouble)?;
        if called.changed {
            self.notes_changed(project).await;
        }
        Ok(called.answer)
    }

    /// The person's words that the rule in an agent's `text` is made of, if it
    /// is one.
    async fn rule_to_make(
        self: &Arc<Self>,
        project: &ProjectId,
        notes: &Notes,
        author: &Author,
        file: &MemoryFile,
        text: &str,
    ) -> CoreResult<Result<Option<String>, Refusal>> {
        let (core, project) = (self.clone(), project.clone());
        let (notes, author) = (notes.clone(), author.clone());
        let (file, text) = (file.clone(), text.to_owned());
        blocking(move || {
            let said = core.with_store(|s| s.persons_words(&project, LONGEST_RULE));
            let mut said = said.map_err(|err| anyhow::anyhow!(err.message))?;
            // In a chat outside projects nothing says that Aere wrote it.
            said.retain(|text| text != CARRY_ON);
            Ok(notes.rule_to_make(file.as_str(), &text, &author, &said, SystemTime::now()))
        })
        .await
    }

    /// Whatever the chat's mode is: it holds for other chats too.
    async fn ask_for_rule(
        self: &Arc<Self>,
        me: &Thread,
        owner: Owner,
        words: &str,
    ) -> Result<(), aere_tools::Refusal> {
        let title = match owner {
            Owner::Project => "Make this a rule for every agent in this project",
            Owner::Chats => "Make this a rule for all your chats outside projects",
        };
        // Whole, as they are saved. They are one line, and nothing of ours comes
        // after them, so they can't pass for ours either.
        let asked = self.ask_agent_for(
            &me.id,
            title.to_owned(),
            format!("It would say exactly this:\n{words}"),
            None,
            vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            |_| (),
        );
        let why = match asked.await {
            Ok(Some(DecisionKind::AllowOnce)) => return Ok(()),
            Ok(Some(_)) => {
                "The person said no to that rule. Don't save it another way; ask them what they want instead."
            }
            Ok(None) => "The person didn't answer, so there is no such rule.",
            Err(err) => return Err(aere_tools::Refusal(err.message)),
        };
        Err(aere_tools::Refusal(why.to_owned()))
    }

    async fn notes_changed(&self, project: &Project) {
        let is_there = self.with_store(|s| s.project(&project.id));
        if is_there.is_ok_and(|project| project.is_none()) {
            // It was removed while this was being saved.
            if let Err(err) = self.forget_notes(project).await {
                tracing::warn!(project = %project.id, err = %err.message, "its notes stay");
            }
            return;
        }
        let changed = Event::NotesChanged {
            project_id: project.id.clone(),
        };
        if let Err(err) = self.commit(vec![changed]) {
            tracing::warn!(err = %err.message, "windows don't hear of new notes");
        }
    }

    // MARK: The person

    async fn with_notes<T: Send + 'static>(
        &self,
        project: &Project,
        work: impl FnOnce(&Notes) -> Result<T, Refusal> + Send + 'static,
    ) -> CoreResult<T> {
        let (notes, _) = self.notes_of(project)?;
        let done = tokio::task::spawn_blocking(move || work(&notes)).await;
        done.map_err(internal)?
            .map_err(|why| ErrorBody::new(ErrorCode::Conflict, why.for_person()))
    }

    pub(crate) async fn list_notes(&self, project: &ProjectId) -> CoreResult<Response> {
        let project = self.project(project)?;
        let found = self.with_notes(&project, |notes| {
            let gone = notes.gone(aere_notes::KEPT_HISTORIES)?;
            let folder = notes.path().to_str().map(str::to_owned);
            Ok((notes.overview()?, gone, notes.earlier(MENU)?, folder))
        });
        let (all, gone, earlier, folder) = found.await?;
        let earlier = earlier.into_iter().map(|(file, versions)| {
            let versions = versions.into_iter().map(version);
            (file, versions.collect())
        });
        let gone = gone.into_iter().map(|(file, last)| GoneNote {
            file,
            version: version(last),
        });
        Ok(Response::Notes {
            notes: NotesOverview {
                index: all.index,
                notes: all.notes.into_iter().map(for_person).collect(),
                gone: gone.collect(),
                earlier: earlier.collect(),
                folder,
            },
        })
    }

    pub(crate) async fn read_note(
        &self,
        project: &ProjectId,
        file: String,
    ) -> CoreResult<Response> {
        let project = self.project(project)?;
        let found = self.with_notes(&project, move |notes| {
            let Some((note, text)) = notes.note(&file)? else {
                return Ok(None);
            };
            let versions = notes.versions(&note.file)?;
            Ok(Some((note, text, versions)))
        });
        let Some((note, text, versions)) = found.await? else {
            return Err(isnt_there());
        };
        Ok(Response::Note {
            note: for_person(note),
            body: aere_notes::body(&text),
            text,
            versions: versions.into_iter().map(version).collect(),
        })
    }

    pub(crate) async fn save_note(
        &self,
        project: &ProjectId,
        draft: NoteDraft,
        over: Option<NoteSeen>,
    ) -> CoreResult<Response> {
        let is_index =
            (over.as_ref()).is_some_and(|over| over.file.eq_ignore_ascii_case(aere_notes::INDEX));
        if !is_index && draft.name.trim().is_empty() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "the note needs a name",
            ));
        }
        let of = self.project(project)?;
        let saved = self.with_notes(&of, move |notes| {
            let now = SystemTime::now();
            let seen = over.as_ref().map(|over| over.text.as_str());
            let NoteDraft {
                name,
                description,
                is_rule,
                body,
            } = &draft;
            // One that came from the text goes on following it.
            let line = description.trim();
            let follows = |line: &str| {
                line.is_empty() || seen.is_some_and(|seen| aere_notes::came_from(line, seen))
            };
            let description = match line {
                line if !follows(line) => line.to_owned(),
                _ if body.trim().is_empty() => aere_notes::start_line(name),
                _ => aere_notes::start_line(body),
            };
            let text = aere_notes::compose(name, &description, *is_rule, body, seen);
            let Some(over) = &over else {
                let mut tries = 1..=NAMES;
                loop {
                    let saved = notes.write(&notes.free_name(name)?, &text, Some(""), now);
                    let is_taken = saved.as_ref().is_err_and(|why| why.now.is_some());
                    if tries.next().is_none() || !is_taken {
                        return saved;
                    }
                }
            };
            let text = if is_index { body } else { &text };
            notes.write(&over.file, text, seen, now)
        });
        let saved = saved.await?;
        self.notes_changed(&of).await;
        self.read_note(project, saved.file).await
    }

    pub(crate) async fn delete_note(
        &self,
        project: &ProjectId,
        file: String,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        let gone = self.with_notes(&of, move |notes| {
            if notes.note(&file)?.is_none() {
                return Ok(None);
            }
            let gone = notes.delete(&file, &Author::person(), SystemTime::now());
            gone.map(Some)
        });
        gone.await?.ok_or_else(isnt_there)?;
        self.notes_changed(&of).await;
        self.list_notes(project).await
    }

    pub(crate) async fn restore_note(
        &self,
        project: &ProjectId,
        file: String,
        version: String,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        let back = self.with_notes(&of, move |notes| {
            notes.restore(&file, &version, SystemTime::now())
        });
        let back = back.await?;
        self.notes_changed(&of).await;
        self.read_note(project, back.file).await
    }

    /// All of them and all that is kept of them. The project stays, and so do the person's chats, whose notes can be forgotten too.
    pub(crate) async fn forget_all_notes(&self, project: &ProjectId) -> CoreResult<Response> {
        let of = self.project(project)?;
        let owner = match self.is_chats(&of) {
            true => CHATS,
            false => owner_of(&of)?,
        };
        let notebook = self.notebook()?;
        blocking(move || Ok(notebook.tidy(owner).forget(false)?)).await?;
        self.notes_changed(&of).await;
        self.list_notes(project).await
    }

    /// The project is being removed, and its chats are gone already.
    pub(crate) async fn forget_notes(&self, project: &Project) -> CoreResult<()> {
        // What the chats remember is the person's, not that entry's.
        if self.is_chats(project) || self.opts().notes_dir.is_none() {
            return Ok(());
        }
        let (notebook, owner) = (self.notebook()?, owner_of(project)?);
        blocking(move || Ok(notebook.tidy(owner).forget(true)?)).await
    }
}

fn isnt_there() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "that note isn't there (any more)")
}

/// Whose folder a project's notes are in.
fn owner_of(project: &Project) -> CoreResult<Uuid> {
    Uuid::parse_str(project.id.as_str()).map_err(internal)
}

fn version(one: aere_notes::Version) -> NoteVersion {
    NoteVersion {
        id: one.id,
        at_ms: ms(one.at),
        by: one.by,
    }
}
