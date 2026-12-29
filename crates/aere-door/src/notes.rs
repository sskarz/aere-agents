// Added for Aere Agents.
//! What agents remember, for a phone: it reads the notes, writes, deletes and puts back. The same as in the app here, with the store's own
//! rules, and signed as the person's.

use std::sync::Arc;

use aere_wire::{CHANGED_MEANWHILE, Note, NoteChange};
use loft_protocol::{
    ErrorBody, ErrorCode, NoteDraft, NoteInfo, NoteSeen, NotesOverview, ProjectId, Request,
    Response,
};

use crate::engine::Engine;
use crate::jobs::{CANT_DO, Problem};
use crate::text::one_line;

pub(crate) const GONE: &str = "That note isn\u{2019}t there any more.";
pub(crate) const NOT_OPEN: &str = "What it belongs to isn\u{2019}t open on that machine any more.";
pub(crate) const TOO_LONG: &str = "That note is too long. Split it into two.";
/// Of a name that comes from the text.
const MAX_START: usize = 40;
/// Saved over what an agent wrote at that moment, when the person said that theirs counts.
const TRIES: usize = 3;

fn unexpected() -> ErrorBody {
    ErrorBody::new(ErrorCode::Internal, "another answer than was asked for")
}

async fn overview(engine: &dyn Engine, project: &ProjectId) -> Result<NotesOverview, ErrorBody> {
    let project_id = project.clone();
    match engine.ask(Request::ListNotes { project_id }).await? {
        Response::Notes { notes } => Ok(notes),
        _ => Err(unexpected()),
    }
}

pub(crate) async fn list(engine: &dyn Engine, project: ProjectId) -> Result<Vec<Note>, ErrorBody> {
    let notes = overview(engine, &project).await?.notes.into_iter();
    Ok(notes.map(said).collect())
}

fn said(note: NoteInfo) -> Note {
    let person = aere_notes::Author::person().label;
    let by = match note.by {
        None => "Changed outside Aere".into(),
        Some(by) if by == person && note.is_rule => "Your rule".into(),
        Some(by) if by == person => "Saved by you".into(),
        // A chat outside projects has no other name than its agent's.
        Some(by) => match by
            .strip_prefix("chat (")
            .and_then(|it| it.strip_suffix(')'))
        {
            Some(agent) => format!("Saved by {agent}"),
            None => format!("Saved by {by}"),
        },
    };
    Note {
        name: one_line(&note.name, 200),
        line: one_line(&note.description, 300),
        by: one_line(&by, 200),
        changed: note.at_ms.map(|at| at as f64 / 1_000.0),
        is_rule: note.is_rule.then_some(true),
        file: note.file,
    }
}

/// A note, and never the index: a phone doesn't show it.
struct Found {
    info: NoteInfo,
    text: String,
    body: String,
}

async fn find(
    engine: &dyn Engine,
    project: &ProjectId,
    file: &str,
) -> Result<Option<Found>, ErrorBody> {
    if file.eq_ignore_ascii_case(aere_notes::INDEX) {
        return Ok(None);
    }
    let request = Request::ReadNote {
        project_id: project.clone(),
        file: file.to_owned(),
    };
    match engine.ask(request).await {
        Ok(Response::Note {
            note, text, body, ..
        }) => Ok(Some(Found {
            info: note,
            text,
            body,
        })),
        Ok(_) => Err(unexpected()),
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// What it says. `None`: there is no such note.
pub(crate) async fn read(engine: Arc<dyn Engine>, project: ProjectId, file: String) -> Problem {
    let found = find(&*engine, &project, &file).await.ok()??;
    Some(found.body.trim().to_owned())
}

/// Longer than any note with its name, before anybody looks at it. Many may wait in line.
pub(crate) fn is_too_long(change: &NoteChange) -> bool {
    // One that the person wrote by hand may be longer than those saved here.
    const MOST: usize = 64 * 1_024;
    match change {
        NoteChange::Save {
            file,
            name,
            text,
            was,
            ..
        } => {
            let long = |it: &Option<String>| it.as_ref().is_some_and(|it| it.len() > MOST);
            name.len() > MOST || text.len() > MOST || long(was) || long(file)
        }
        NoteChange::Delete { file, .. } | NoteChange::PutBack { file, .. } => file.len() > MOST,
        NoteChange::Remember { .. } => false,
    }
}

/// `project`: the one that `change` is about.
pub(crate) async fn change(
    engine: &dyn Engine,
    project: &ProjectId,
    change: NoteChange,
) -> Problem {
    let done = match change {
        NoteChange::Save {
            file,
            name,
            text,
            was,
            ..
        } => save(engine, project, file, &name, &text, was).await,
        NoteChange::Delete { file, .. } => delete(engine, project, file).await,
        NoteChange::PutBack { file, .. } => put_back(engine, project, &file).await,
        NoteChange::Remember { .. } => Ok(()),
    };
    done.err().map(|error| match error.code {
        ErrorCode::NotFound => GONE.into(),
        // The store's own words for the person.
        ErrorCode::Conflict | ErrorCode::BadRequest => one_line(&error.message, 300),
        _ => CANT_DO.into(),
    })
}

fn no(why: &str) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why)
}

async fn save(
    engine: &dyn Engine,
    project: &ProjectId,
    file: Option<String>,
    name: &str,
    text: &str,
    was: Option<String>,
) -> Result<(), ErrorBody> {
    // Only a name is a note too ("Kelvin, never Celsius"): it is what the note says.
    let text = match text.trim() {
        "" => name.trim(),
        text => text,
    };
    if text.is_empty() {
        return Err(no("Write something in the note first."));
    }
    // The store counts it too, with the lines above it.
    if text.len() > aere_notes::MAX_NOTE_BYTES {
        return Err(no(TOO_LONG));
    }
    let name = match one_line(name, aere_notes::MAX_NAME_CHARACTERS) {
        name if name.is_empty() => one_line(&aere_notes::start_line(text), MAX_START),
        name => name,
    };
    if file
        .as_ref()
        .is_some_and(|it| it.eq_ignore_ascii_case(aere_notes::INDEX))
    {
        return Err(no(GONE));
    }
    let Some(file) = file else {
        return save_new(engine, project, name, text).await;
    };
    for _ in 0..TRIES {
        let old = find(engine, project, &file).await?;
        if let (Some(was), Some(old)) = (&was, &old)
            && old.body.trim() != was.trim()
            && old.body.trim() != text
        {
            return Err(no(CHANGED_MEANWHILE));
        }
        // The phone shows no field for it. An agent's own line stays, one that came from the text follows it.
        let own_line = old.as_ref().filter(|old| {
            let line = &old.info.description;
            !line.is_empty() && !aere_notes::is_start_line(line, &old.body)
        });
        let draft = NoteDraft {
            name: name.clone(),
            description: own_line.map_or_else(String::new, |old| old.info.description.clone()),
            // A rule stays one: the engine sees to it.
            is_rule: false,
            body: text.to_owned(),
        };
        let over = NoteSeen {
            // One that was deleted meanwhile is made again, so that nothing written is lost.
            file: file.clone(),
            text: old
                .as_ref()
                .map_or_else(String::new, |old| old.text.clone()),
        };
        let request = Request::SaveNote {
            project_id: project.clone(),
            draft,
            over: Some(over),
        };
        let Err(error) = engine.ask(request).await else {
            return Ok(());
        };
        let now = find(engine, project, &file).await?;
        let is_same = match (&old, &now) {
            (Some(old), Some(now)) => old.text == now.text,
            (None, None) => true,
            _ => false,
        };
        // It wasn't somebody else's change that was in the way.
        if error.code != ErrorCode::Conflict || is_same {
            return Err(error);
        }
    }
    Err(no(CHANGED_MEANWHILE))
}

async fn save_new(
    engine: &dyn Engine,
    project: &ProjectId,
    name: String,
    text: &str,
) -> Result<(), ErrorBody> {
    // Saved already, and the phone didn't hear of it.
    for note in overview(engine, project).await?.notes {
        if note.name == name
            && let Some(found) = find(engine, project, &note.file).await?
            && found.body.trim() == text
        {
            return Ok(());
        }
    }
    let draft = NoteDraft {
        name,
        body: text.to_owned(),
        ..NoteDraft::default()
    };
    let request = Request::SaveNote {
        project_id: project.clone(),
        draft,
        over: None,
    };
    engine.ask(request).await.map(|_| ())
}

async fn delete(engine: &dyn Engine, project: &ProjectId, file: String) -> Result<(), ErrorBody> {
    // Deleted here already: that is what was asked.
    if find(engine, project, &file).await?.is_none() {
        return Ok(());
    }
    let project_id = project.clone();
    match engine.ask(Request::DeleteNote { project_id, file }).await {
        Err(error) if error.code != ErrorCode::NotFound => Err(error),
        _ => Ok(()),
    }
}

async fn put_back(engine: &dyn Engine, project: &ProjectId, file: &str) -> Result<(), ErrorBody> {
    if file.eq_ignore_ascii_case(aere_notes::INDEX) {
        return Err(no(GONE));
    }
    if find(engine, project, file).await?.is_some() {
        return Ok(());
    }
    let gone = overview(engine, project).await?.gone;
    let gone = gone.into_iter().find(|gone| gone.file == file);
    let gone = gone.ok_or_else(|| no(GONE))?;
    let request = Request::RestoreNote {
        project_id: project.clone(),
        file: gone.file,
        version: gone.version.id,
    };
    engine.ask(request).await.map(|_| ())
}
