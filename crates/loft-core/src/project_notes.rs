// Added for Aere Agents.
//! What a project's agents and the person write down for later ones, and
//! what the person's chats outside projects remember: `aere-notes` keeps it
//! in `<home>/private/notes`. An agent reaches it with its `memory` tool,
//! the person in the app.
//!
//! Who saves is known from the connection a call came in on. An agent makes
//! a rule only out of one whole message of the person's, and they are shown
//! each one that it makes.

use crate::agent_limits::one_line;
use crate::project_tools::{Done, agent, nonce};
use crate::thread::{CARRY_ON, ThreadCmd};
use crate::worktrees::blocking;
use crate::{Core, CoreResult, internal};
use aere_notes::{Author, Notebook, Notes, Refusal};
use aere_tools::answer::memory::{self as words, Changed, Owner, no_such_note};
use aere_tools::{Answer, Command, MemoryFile};
use chrono::{DateTime, Local};
use loft_protocol::{
    ErrorBody, ErrorCode, Event, GoneNote, ItemId, NoteDraft, NoteInfo, NoteSeen, NoteVersion,
    NotesOverview, Project, ProjectId, Response, Thread, ThreadId,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::SystemTime;
use uuid::Uuid;

/// The chats outside projects have one memory. It stays when their project's
/// entry is made anew, so it isn't named after that.
const CHATS: Uuid = Uuid::from_u128(0x6165_7265_6368_4174_8000_6e6f_7465_7331);
/// A message longer than this is no rule, whatever stands around its words.
const LONGEST_RULE: usize = 1_000;
/// Deleted notes that the person is shown.
const GONE: usize = 50;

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

/// An agent's rule, as the person is shown it.
struct Rule {
    file: String,
    says: String,
    at: SystemTime,
    by: String,
}

impl Rule {
    fn of(note: &aere_notes::Note) -> Option<Self> {
        let author = note.by.as_ref().filter(|by| !by.is_person())?;
        note.is_rule.then_some(())?;
        Some(Self {
            file: note.file.clone(),
            says: note.description.clone(),
            at: note.at?,
            by: by(author),
        })
    }

    /// The same for the same rule in the same chat, so that it is there once.
    fn item(&self, chat: &ThreadId) -> ItemId {
        let mut hash = Sha256::new();
        for part in [chat.as_str(), &self.file, &self.says] {
            hash.update(part.as_bytes());
            hash.update([0]);
        }
        let hash = hash.finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&hash[..16]);
        let id = uuid::Builder::from_random_bytes(bytes).into_uuid();
        ItemId(id.to_string())
    }
}

/// What a call of the tool did.
struct Called {
    answer: Answer,
    /// The notes aren't as they were.
    changed: bool,
    /// Rules that agents made, as far as this call saw them.
    rules: Vec<Rule>,
}

impl Called {
    fn only(answer: impl Into<Answer>) -> Self {
        Self {
            answer: answer.into(),
            changed: false,
            rules: Vec::new(),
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
    let rules = all.notes.iter().filter_map(Rule::of).collect();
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
    let nudge = all.nudge();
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
    Ok(Called {
        rules,
        ..Called::only(words::view(owner, &overview, nonce()))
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
            notes.replace(file.as_str(), old, new, me, said, now)?,
            words::Done::Updated,
        ),
        Command::Delete(file) => (
            file,
            notes.delete(file.as_str(), me, now)?,
            words::Done::Deleted,
        ),
    };
    // No agent changes a rule: one that is there now was made just now.
    let made = if done == words::Done::Deleted {
        None
    } else {
        notes.note(&saved.file).ok().flatten()
    };
    Ok(Called {
        answer: words::done(done, file, saved.index_changed, &saved.nudges),
        changed: true,
        rules: made.iter().filter_map(|(note, _)| Rule::of(note)).collect(),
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
        let owner = Uuid::parse_str(project.id.as_str()).map_err(internal)?;
        Ok((self.notebook()?.notes(owner), Owner::Project))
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
        let may_be_rule = match &command {
            Command::Create { text, .. } => aere_notes::claims_rule(text),
            Command::Replace { new, .. } => aere_notes::claims_rule(new),
            Command::View(_) | Command::Delete(_) => false,
        };
        let core = self.clone();
        let of = project.id.clone();
        let called = blocking(move || {
            let said = if may_be_rule {
                let said = core.with_store(|s| s.persons_words(&of, LONGEST_RULE));
                let mut said = said.map_err(|err| anyhow::anyhow!(err.message))?;
                // In a chat outside projects nothing says that Aere wrote it.
                said.retain(|text| text != CARRY_ON);
                said
            } else {
                Vec::new()
            };
            let done = do_command(&notes, owner, &command, &author, &said);
            Ok(done.unwrap_or_else(Called::refused))
        });
        let called = called.await.map_err(trouble)?;
        if called.changed {
            self.notes_changed(&project.id);
        }
        for rule in &called.rules {
            // One that is only being read was shown where it was made.
            let here = called.changed.then_some(&me.id);
            self.show_rule(project, here, rule).await;
        }
        Ok(called.answer)
    }

    /// Shows the person a rule that an agent made of their words: in the
    /// chat it was made in, and in the coordinator's. That is asked again
    /// whenever an agent looks at the notes: the daemon may have ended right
    /// after the rule was saved.
    async fn show_rule(self: &Arc<Self>, project: &Project, here: Option<&ThreadId>, rule: &Rule) {
        let coordinator = self.coordinator_of(&project.id).filter(|id| {
            // An older rule isn't news to a new coordinator.
            let chat = self.load_thread(id);
            // Notes know the second.
            chat.is_ok_and(|chat| chat.created_at_ms / 1000 <= ms(rule.at) / 1000)
        });
        let mut chats: Vec<ThreadId> = here.cloned().into_iter().chain(coordinator).collect();
        chats.dedup();
        for chat in chats {
            let id = rule.item(&chat);
            match self.with_store(|s| s.item(&chat, &id)) {
                Ok(None) => {}
                Ok(Some(_)) => continue,
                Err(err) => {
                    tracing::warn!(%chat, err = %err.message, "a new rule isn't shown");
                    continue;
                }
            }
            let text = format!(
                "New rule for all agents here, from your words: \u{201c}{}\u{201d} Written down by {}.",
                one_line(&rule.says, aere_notes::MAX_DESCRIPTION_CHARACTERS),
                one_line(&rule.by, 60),
            );
            let put = self.thread_call(&chat, |reply| ThreadCmd::PutNotice { id, text, reply });
            if let Err(err) = put.await {
                tracing::warn!(%chat, err = %err.message, "a new rule isn't shown");
            }
        }
    }

    fn notes_changed(&self, project: &ProjectId) {
        let changed = Event::NotesChanged {
            project_id: project.clone(),
        };
        if let Err(err) = self.commit(vec![changed]) {
            tracing::warn!(err = %err.message, "windows don't hear of new notes");
        }
    }

    // MARK: The person

    async fn with_notes<T: Send + 'static>(
        &self,
        project: &ProjectId,
        work: impl FnOnce(&Notes) -> Result<T, Refusal> + Send + 'static,
    ) -> CoreResult<T> {
        let (notes, _) = self.notes_of(&self.project(project)?)?;
        let done = tokio::task::spawn_blocking(move || work(&notes)).await;
        done.map_err(internal)?
            .map_err(|why| ErrorBody::new(ErrorCode::Conflict, why.for_person()))
    }

    pub(crate) async fn list_notes(&self, project: &ProjectId) -> CoreResult<Response> {
        let (all, gone) = self
            .with_notes(project, |notes| Ok((notes.overview()?, notes.gone(GONE)?)))
            .await?;
        let gone = gone.into_iter().map(|(file, last)| GoneNote {
            file,
            version: version(last),
        });
        Ok(Response::Notes {
            notes: NotesOverview {
                index: all.index,
                notes: all.notes.into_iter().map(for_person).collect(),
                gone: gone.collect(),
            },
        })
    }

    pub(crate) async fn read_note(
        &self,
        project: &ProjectId,
        file: String,
    ) -> CoreResult<Response> {
        let found = self.with_notes(project, move |notes| {
            let Some((note, text)) = notes.note(&file)? else {
                return Ok(None);
            };
            let versions = notes.versions(&note.file)?;
            Ok(Some((note, text, versions)))
        });
        let Some((note, text, versions)) = found.await? else {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                "that note isn't there (any more)",
            ));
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
        let saved = self.with_notes(project, move |notes| {
            let now = SystemTime::now();
            let seen = over.as_ref().map(|over| over.text.as_str());
            let compose = || {
                let NoteDraft {
                    name,
                    description,
                    is_rule,
                    body,
                } = &draft;
                aere_notes::compose(name, description, *is_rule, body, seen)
            };
            match &over {
                None => notes.write(&notes.free_name(&draft.name)?, &compose(), Some(""), now),
                Some(over) if over.file.eq_ignore_ascii_case(aere_notes::INDEX) => {
                    notes.write(aere_notes::INDEX, &draft.body, seen, now)
                }
                Some(over) => notes.write(&over.file, &compose(), seen, now),
            }
        });
        let saved = saved.await?;
        self.notes_changed(project);
        self.read_note(project, saved.file).await
    }

    pub(crate) async fn delete_note(
        &self,
        project: &ProjectId,
        file: String,
    ) -> CoreResult<Response> {
        let gone = self.with_notes(project, move |notes| {
            notes.delete(&file, &Author::person(), SystemTime::now())
        });
        gone.await?;
        self.notes_changed(project);
        self.list_notes(project).await
    }

    pub(crate) async fn restore_note(
        &self,
        project: &ProjectId,
        file: String,
        version: String,
    ) -> CoreResult<Response> {
        let back = self.with_notes(project, move |notes| {
            notes.restore(&file, &version, SystemTime::now())
        });
        let back = back.await?;
        self.notes_changed(project);
        self.read_note(project, back.file).await
    }

    /// The project is being removed, and its chats are gone already.
    pub(crate) async fn forget_notes(&self, project: &Project) {
        // What the chats remember is the person's, not that entry's.
        if self.is_chats(project) || self.opts().notes_dir.is_none() {
            return;
        }
        let owner = Uuid::parse_str(project.id.as_str()).map_err(internal);
        let gone = match owner.and_then(|owner| Ok((self.notebook()?, owner))) {
            Ok((notebook, owner)) => blocking(move || Ok(notebook.tidy(owner).forget(true)?)).await,
            Err(err) => Err(err),
        };
        if let Err(err) = gone {
            tracing::warn!(project = %project.id, err = %err.message, "its notes stay");
        }
    }
}

fn version(one: aere_notes::Version) -> NoteVersion {
    NoteVersion {
        id: one.id,
        at_ms: ms(one.at),
        by: one.by,
    }
}
