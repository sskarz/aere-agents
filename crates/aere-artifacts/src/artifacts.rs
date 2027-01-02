//! What is kept of an artifact, and the rules for making and changing one. The rows themselves: `store.rs`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use rusqlite::{Connection, OptionalExtension as _, Row, Transaction, params};
use serde_json::Value;
use uuid::Uuid;

use crate::DESIGN_FILE;
use crate::design::{Design, Drawn, Files, is_page};
use crate::doc::merged;
use crate::edit::{Edit, apply};
use crate::hands::{self, Hands, Shown, different};
use crate::limits;
use crate::payload::{Kind, Payload};
use crate::problem::Problem;
use crate::render::text_of;
use crate::serve::Origin;
use crate::store::{Artifacts, Room, size, uuid};
use crate::words::{as_on_disk, first_characters, folded, line, shown_name};

const MINUTE: i64 = 60_000;

/// Where an artifact is listed and numbered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Project(Uuid),
    /// All chats outside projects.
    Chats,
}

impl Place {
    pub(crate) fn key(self) -> String {
        match self {
            Self::Project(id) => id.to_string(),
            Self::Chats => "chats".into(),
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        if key == "chats" {
            Some(Self::Chats)
        } else {
            Uuid::try_parse(key).ok().map(Self::Project)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub id: Uuid,
    pub place: Place,
    /// The chat that made it.
    pub chat: Uuid,
    /// a1, a2… in its place. Never used again, whatever is deleted.
    pub number: u32,
    pub title: String,
    pub kind: Kind,
    pub summary: String,
    /// "coordinator", "t3", "chat" or "you".
    pub made_by: String,
    /// "claude". Empty: the person made it, as a copy of another.
    pub agent: String,
    pub latest: u32,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// How often the latest version was written ([`Version::saves`]).
    pub saves: u32,
    /// The artifact and version it was copied or overlaid from (`create_artifact` `based_on`).
    pub based_on: Option<(Uuid, u32)>,
    /// The person pinned it as a living foundation: listed ahead of the rest.
    pub pinned: bool,
}

impl Artifact {
    /// "a4"
    pub fn handle(&self) -> String {
        format!("a{}", self.number)
    }

    pub(crate) const COLUMNS: &str = "id, place, chat, number, title, kind, summary, made_by, agent, latest, created_ms, updated_ms,
        coalesce((SELECT saves FROM versions WHERE artifact = artifacts.id AND version = artifacts.latest), 1),
        based_on, based_on_version, pinned";

    pub(crate) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let broken = |column: usize| {
            rusqlite::Error::InvalidColumnType(column, String::new(), rusqlite::types::Type::Text)
        };
        Ok(Self {
            id: uuid(row, 0)?,
            place: Place::from_key(row.get_ref(1)?.as_str()?).ok_or_else(|| broken(1))?,
            chat: uuid(row, 2)?,
            number: row.get(3)?,
            title: row.get(4)?,
            kind: Kind::from_name(row.get_ref(5)?.as_str()?).ok_or_else(|| broken(5))?,
            summary: row.get(6)?,
            made_by: row.get(7)?,
            agent: row.get(8)?,
            latest: row.get(9)?,
            created_ms: row.get(10)?,
            updated_ms: row.get(11)?,
            saves: row.get(12)?,
            based_on: if row.get_ref(13)? == rusqlite::types::ValueRef::Null {
                None
            } else {
                Some((uuid(row, 13)?, row.get(14)?))
            },
            pinned: row.get::<_, u32>(15)? != 0,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub version: u32,
    pub made_by: String,
    pub agent: String,
    /// What changed.
    pub note: String,
    pub entry: String,
    pub bytes: u64,
    pub created_ms: i64,
    /// How often it was written: more than once only where a sitting at a design, or an agent's turn, is one version.
    pub saves: u32,
}

/// Who makes a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Maker {
    pub place: Place,
    pub chat: Uuid,
    /// "coordinator", "t3" or "chat".
    pub label: String,
    pub agent: String,
    /// The chats outside projects that this one carries on from: what they made is its own too.
    pub earlier: Vec<Uuid>,
    /// When the turn of the chat's agent began that this happens in: all that it does to a design in one turn is one version.
    pub turn_ms: Option<i64>,
}

impl Maker {
    /// The person, who may change any artifact.
    pub fn person(artifact: &Artifact) -> Self {
        Self {
            place: artifact.place,
            chat: artifact.chat,
            label: "you".into(),
            agent: String::new(),
            earlier: Vec::new(),
            turn_ms: None,
        }
    }

    fn is_person(&self) -> bool {
        self.agent.is_empty()
    }

    fn may_use(&self, artifact: &Artifact) -> bool {
        self.place == artifact.place
            && (artifact.place != Place::Chats
                || artifact.chat == self.chat
                || self.earlier.contains(&artifact.chat))
    }
}

/// What an update changes. A new version is made only of `payload`, and only if it says something else than the latest one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Change<'a> {
    pub payload: Option<&'a Payload>,
    /// Of a design, the frame (its file) that `payload`'s one page is for.
    pub file: Option<&'a str>,
    pub note: &'a str,
    pub title: Option<&'a str>,
    pub summary: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// The artifact's `latest` is a new version.
    Version(Artifact),
    /// The version that there was has it now too: a design's, made in this sitting or turn.
    Joined(Artifact),
    /// The same files as the latest version: at most its title or summary changed.
    NoVersion(Artifact),
}

impl Saved {
    pub fn artifact(&self) -> &Artifact {
        match self {
            Self::Version(artifact) | Self::Joined(artifact) | Self::NoVersion(artifact) => {
                artifact
            }
        }
    }
}

/// What came of a change on a design's canvas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drew {
    pub saved: Saved,
    /// What is stored now: the version, and how often it was written.
    pub shows: (u32, u32),
    /// Nobody else saved since what the canvas was showing: it shows what is stored now.
    pub is_alone: bool,
}

/// What the person changed, not saved, as [`Artifacts::drafted`] says it.
#[derive(Clone, Debug)]
pub struct Drafted {
    pub drawn: Drawn,
    /// The `design.json`, or the text, that is stored now, and its version: what `drawn` is made on.
    pub base: Vec<u8>,
    pub shows: (u32, u32),
    /// For `aereCanvas.load`.
    pub state: Value,
}

/// What there is of an artifact that something (a card, a tab) names by its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Look {
    Here(Artifact),
    /// The person deleted it, or is about to: there is an Undo.
    Gone,
}

/// What came of resolving comment numbers an agent addressed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedComments {
    pub resolved: Vec<u32>,
    pub already_resolved: Vec<u32>,
    pub ambiguous: Vec<u32>,
    pub not_found: Vec<u32>,
}

/// A file as an agent reads it, a slice at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadText {
    /// The slice.
    pub text: String,
    /// The characters of the whole file.
    pub total: usize,
    /// 0-based character offset of the slice.
    pub offset: usize,
    /// 0-based exclusive end character of the slice.
    pub end: usize,
    /// How many characters the slice has when the file goes on after it.
    pub cut_at: Option<usize>,
}

impl ReadText {
    pub fn is_cut(&self) -> bool {
        self.cut_at.is_some()
    }

    /// Every character of the file was in this read.
    pub fn covers_all(&self) -> bool {
        self.offset == 0 && self.end >= self.total
    }
}

/// Whether every word of `query` is in the artifact's title, summary or handle, whatever the accents and capitals.
pub fn matches(artifact: &Artifact, query: &str) -> bool {
    let hay = folded(&format!(
        "{} {} {}",
        artifact.title,
        artifact.summary,
        artifact.handle()
    ));
    folded(query)
        .split_whitespace()
        .all(|word| hay.contains(word))
}

/// A title that somebody gives, as it is kept.
pub fn title_line(title: &str) -> String {
    let title = line(title, limits::TITLE_CHARACTERS);
    if title.is_empty() {
        "Untitled".into()
    } else {
        title
    }
}

/// "a4", "A4" or "4"
fn number_in(name: &str) -> Option<u32> {
    let name = name.trim();
    let digits = name.strip_prefix(['a', 'A']).unwrap_or(name);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|number| *number > 0)
}

/// What a refusal says when all of the room is taken.
const STORAGE_FULL: &str =
    "Aere’s artifact storage is full (2 GB). Ask the person to delete some artifacts.";

fn get(db: &Connection, id: Uuid) -> Result<Option<Artifact>, Problem> {
    let sql = format!("SELECT {} FROM artifacts WHERE id = ?1", Artifact::COLUMNS);
    Ok(db
        .prepare_cached(&sql)?
        .query_row([id.to_string()], Artifact::from_row)
        .optional()?)
}

fn entry_of(db: &Connection, id: Uuid, version: u32) -> Result<Option<String>, Problem> {
    let sql = "SELECT entry FROM versions WHERE artifact = ?1 AND version = ?2";
    Ok(db
        .prepare_cached(sql)?
        .query_row(params![id.to_string(), version], |row| row.get(0))
        .optional()?)
}

pub(crate) fn file_of(
    db: &Connection,
    id: Uuid,
    version: u32,
    name: &str,
) -> Result<Option<Vec<u8>>, Problem> {
    let sql = "SELECT data FROM files WHERE artifact = ?1 AND version = ?2 AND name = ?3";
    Ok(db
        .prepare_cached(sql)?
        .query_row(params![id.to_string(), version, name], |row| row.get(0))
        .optional()?)
}

/// Byte length of one stored file without reading its blob into memory.
pub(crate) fn file_len(
    db: &Connection,
    id: Uuid,
    version: u32,
    name: &str,
) -> Result<Option<u64>, Problem> {
    let sql = "SELECT length(data) FROM files WHERE artifact = ?1 AND version = ?2 AND name = ?3";
    Ok(db
        .prepare_cached(sql)?
        .query_row(params![id.to_string(), version, name], |row| size(row, 0))
        .optional()?
        .map(|len| len as u64))
}

/// Bounded byte slice `[offset .. offset + len]` of one stored file via SQLite `substr`.
pub(crate) fn file_slice(
    db: &Connection,
    id: Uuid,
    version: u32,
    name: &str,
    offset: u64,
    len: usize,
) -> Result<Option<Vec<u8>>, Problem> {
    let Some(start) = i64::try_from(offset).ok().and_then(|n| n.checked_add(1)) else {
        return Ok(file_len(db, id, version, name)?.map(|_| Vec::new()));
    };
    let count = i64::try_from(len).unwrap_or(i64::MAX);
    let sql =
        "SELECT substr(data, ?4, ?5) FROM files WHERE artifact = ?1 AND version = ?2 AND name = ?3";
    Ok(db
        .prepare_cached(sql)?
        .query_row(
            params![id.to_string(), version, name, start, count],
            |row| row.get(0),
        )
        .optional()?)
}

/// The name of a version's file that `name` means: that very one, or else the only one that the disk of a Mac or of Windows takes for the
/// same (other capitals, an accent written another way). There the agent's page worked.
pub(crate) fn name_of(
    db: &Connection,
    id: Uuid,
    version: u32,
    name: &str,
) -> Result<Option<String>, Problem> {
    let mut rows =
        db.prepare_cached("SELECT name FROM files WHERE artifact = ?1 AND version = ?2")?;
    let names = rows
        .query_map(params![id.to_string(), version], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    if names.iter().any(|one| one == name) {
        return Ok(Some(name.to_owned()));
    }
    let wanted = as_on_disk(name);
    let mut same = names.into_iter().filter(|one| as_on_disk(one) == wanted);
    let found = same.next();
    Ok(found.filter(|_| same.next().is_none()))
}

pub(crate) fn files_of(db: &Connection, id: Uuid, version: u32) -> Result<Files, Problem> {
    let mut rows =
        db.prepare_cached("SELECT name, data FROM files WHERE artifact = ?1 AND version = ?2")?;
    let files = rows.query_map(params![id.to_string(), version], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    Ok(files.collect::<Result<_, _>>()?)
}

pub(crate) fn versions_of(db: &Connection, id: Uuid) -> Result<Vec<Version>, Problem> {
    let sql = "SELECT version, made_by, agent, note, entry, bytes, created_ms, saves FROM versions WHERE artifact = ?1 ORDER BY version";
    let mut rows = db.prepare_cached(sql)?;
    let found = rows.query_map([id.to_string()], |row| {
        Ok(Version {
            version: row.get(0)?,
            made_by: row.get(1)?,
            agent: row.get(2)?,
            note: row.get(3)?,
            entry: row.get(4)?,
            bytes: size(row, 5)? as u64,
            created_ms: row.get(6)?,
            saves: row.get(7)?,
        })
    })?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// All files of a version, to copy it or to change one of them.
fn payload_of(
    db: &Connection,
    artifact: &Artifact,
    version: u32,
) -> Result<Option<Payload>, Problem> {
    let Some(entry) = entry_of(db, artifact.id, version)? else {
        return Ok(None);
    };
    let files = files_of(db, artifact.id, version)?;
    // (Checked again: never a copy with a file missing.)
    Payload::checked(artifact.kind, entry, files).map(Some)
}

/// Whether `adding` more bytes fit, in an artifact that `chat` made.
fn check_storage(
    db: &Connection,
    by: &Maker,
    chat: Uuid,
    adding: usize,
    room: &Room,
) -> Result<(), Problem> {
    let limit = if by.is_person() {
        room.all
    } else {
        let sql =
            "SELECT coalesce(sum(v.bytes), 0) FROM versions v JOIN artifacts a ON a.id = v.artifact
                   WHERE v.agent <> '' AND a.place = ?1 AND (?2 IS NULL OR a.chat = ?2)";
        let fits = |chat: Option<Uuid>, limit: u64| -> Result<bool, Problem> {
            let place = by.place.key();
            let used = db
                .prepare_cached(sql)?
                .query_row(params![place, chat.map(|id| id.to_string())], |row| {
                    size(row, 0)
                })?;
            Ok(used as u64 + adding as u64 <= limit)
        };
        if by.place == Place::Chats && !fits(Some(chat), room.chat)? {
            return Problem::refused(
                "What this chat made takes up all the room it has (512 MB). Ask the person to delete some artifacts.",
            );
        }
        if !fits(None, room.place)? {
            return Problem::refused(match by.place {
                Place::Project(_) => {
                    "This project’s artifacts take up all the room it has (1 GB). Ask the person to delete some."
                }
                Place::Chats => {
                    "The artifacts of chats outside projects take up all the room they have (1 GB). Ask the person to delete some."
                }
            });
        }
        room.all.saturating_sub(room.persons)
    };
    // What the store really takes on the disk: names, comments and pictures too.
    let pragma = |name: &str| db.query_row(&format!("PRAGMA {name}"), [], |row| size(row, 0));
    let pages = pragma("page_count")?.saturating_sub(pragma("freelist_count")?);
    let used = pages.saturating_mul(pragma("page_size")?);
    if (used as u64).saturating_add(adding as u64) > limit {
        return Problem::refused(STORAGE_FULL);
    }
    Ok(())
}

/// Whether a refusal says that there is no room, which only the person can make.
pub fn is_full(why: &str) -> bool {
    why.to_lowercase().contains("ask the person to delete some")
}

/// How many of `sql`'s rows are of the last minute. (What a clock that was set back left in the future doesn't count, or it would hold
/// everything up until then.)
fn in_the_last_minute(db: &Connection, sql: &str, of: Uuid, now: i64) -> Result<usize, Problem> {
    let since = now.saturating_sub(MINUTE);
    Ok(db
        .prepare_cached(sql)?
        .query_row(params![of.to_string(), since, now], |row| size(row, 0))?)
}

/// Lets the oldest versions of `artifact` go, until there is room for one of `adding` bytes. Whether any went.
fn drop_versions(
    db: &Connection,
    artifact: &Artifact,
    adding: usize,
    most: u64,
) -> Result<bool, Problem> {
    let id = artifact.id.to_string();
    let mut rows = db.prepare_cached(
        "SELECT version, bytes, version = 1 OR version = ?2
            OR version IS (SELECT max(version) FROM versions WHERE artifact = ?1 AND agent = '')
            OR version IN (SELECT version FROM comments WHERE artifact = ?1 AND state = 'unsent' AND removed_ms IS NULL)
         FROM versions WHERE artifact = ?1 ORDER BY version",
    )?;
    let there = rows
        .query_map(params![id, artifact.latest], |row| {
            Ok((row.get(0)?, size(row, 1)? as u64, row.get(2)?))
        })?
        .collect::<Result<Vec<(u32, u64, bool)>, _>>()?;
    let mut count = there.len() + 1;
    let mut bytes = there.iter().map(|(_, bytes, _)| bytes).sum::<u64>() + adding as u64;
    let before = count;
    for (version, size, _) in there.into_iter().filter(|(.., stays)| !stays) {
        if count <= limits::VERSIONS_KEPT && bytes <= most {
            break;
        }
        db.prepare_cached("DELETE FROM versions WHERE artifact = ?1 AND version = ?2")?
            .execute(params![id, version])?;
        (count, bytes) = (count - 1, bytes - size);
    }
    Ok(count < before)
}

struct NewVersion<'a> {
    id: Uuid,
    version: u32,
    payload: &'a Payload,
    note: &'a str,
    by: &'a Maker,
    now: i64,
}

/// Writes a version, or once more the one that is there.
fn write_version(db: &Connection, new: &NewVersion<'_>) -> Result<(), Problem> {
    let id = new.id.to_string();
    let bytes = i64::try_from(new.payload.bytes()).unwrap_or(i64::MAX);
    let there = {
        let mut names =
            db.prepare_cached("SELECT name FROM files WHERE artifact = ?1 AND version = ?2")?;
        let names = names.query_map(params![id, new.version], |row| row.get(0))?;
        names.collect::<Result<Vec<String>, _>>()?
    };
    let gone = there
        .iter()
        .filter(|name| !new.payload.files().contains_key(*name));
    for name in gone {
        db.prepare_cached("DELETE FROM files WHERE artifact = ?1 AND version = ?2 AND name = ?3")?
            .execute(params![id, new.version, name])?;
    }
    db.prepare_cached(
        "INSERT INTO versions (artifact, version, made_by, agent, note, entry, bytes, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (artifact, version) DO UPDATE SET note = ?5, bytes = ?7, created_ms = ?8, saves = saves + 1",
    )?
    .execute(params![
        id,
        new.version,
        line(&new.by.label, limits::MAKER_CHARACTERS),
        line(&new.by.agent, limits::MAKER_CHARACTERS),
        line(new.note, limits::NOTE_CHARACTERS),
        new.payload.entry(),
        bytes,
        new.now
    ])?;
    // (While a design is drawn that is many times a minute, and one file of many.)
    let mut file = db.prepare_cached(
        "INSERT INTO files (artifact, version, name, data) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (artifact, version, name) DO UPDATE SET data = excluded.data WHERE data <> excluded.data",
    )?;
    for (name, data) in new.payload.files() {
        file.execute(params![id, new.version, name, data])?;
    }
    Ok(())
}

impl Artifacts {
    // Reading.

    pub fn look(&self, id: Uuid) -> Result<Look, Problem> {
        Ok(match get(&self.db, id)? {
            Some(artifact) if !self.is_hidden(&artifact) => Look::Here(artifact),
            _ => Look::Gone,
        })
    }

    /// The artifacts of `place`, or of all places (`None`), the newest change first.
    pub fn list(&self, place: Option<Place>) -> Result<Vec<Artifact>, Problem> {
        let sql = format!(
            "SELECT {} FROM artifacts WHERE ?1 IS NULL OR place = ?1",
            Artifact::COLUMNS
        );
        let mut rows = self.db.prepare_cached(&sql)?;
        let found = rows.query_map([place.map(Place::key)], Artifact::from_row)?;
        let mut list = found.collect::<Result<Vec<_>, _>>()?;
        list.retain(|artifact| !self.is_hidden(artifact));
        list.sort_by_key(|artifact| {
            (
                Reverse(artifact.pinned),
                Reverse(artifact.updated_ms),
                Reverse(artifact.number),
            )
        });
        Ok(list)
    }

    /// The artifact an agent calls "a4", if `by` may read and change it.
    pub fn named(&self, name: &str, by: &Maker) -> Result<Artifact, Problem> {
        let unknown = || {
            Problem::refused(format!(
                "No artifact {} here. list_artifacts shows them.",
                shown_name(name.trim())
            ))
        };
        let Some(number) = number_in(name) else {
            return unknown();
        };
        let sql = format!(
            "SELECT {} FROM artifacts WHERE place = ?1 AND number = ?2",
            Artifact::COLUMNS
        );
        let found = self
            .db
            .prepare_cached(&sql)?
            .query_row(params![by.place.key(), number], Artifact::from_row)
            .optional()?;
        match found {
            Some(artifact) if !self.is_hidden(&artifact) => {
                may_use(&artifact, by)?;
                Ok(artifact)
            }
            _ if number <= self.last_number(by.place)? => {
                Problem::refused(format!("a{number} was deleted by the person."))
            }
            _ => unknown(),
        }
    }

    fn last_number(&self, place: Place) -> Result<u32, Problem> {
        let sql = "SELECT last_number FROM places WHERE place = ?1";
        Ok(self
            .db
            .prepare_cached(sql)?
            .query_row([place.key()], |row| row.get(0))
            .optional()?
            .unwrap_or(0))
    }

    /// The versions that are kept, the oldest first.
    pub fn versions(&self, id: Uuid) -> Result<Vec<Version>, Problem> {
        versions_of(&self.db, id)
    }

    /// The names and sizes of a version's files, by name.
    pub fn files(&self, id: Uuid, version: u32) -> Result<Vec<(String, u64)>, Problem> {
        let sql = "SELECT name, length(data) FROM files WHERE artifact = ?1 AND version = ?2 ORDER BY name";
        let mut rows = self.db.prepare_cached(sql)?;
        let found = rows.query_map(params![id.to_string(), version], |row| {
            Ok((row.get(0)?, size(row, 1)? as u64))
        })?;
        Ok(found.collect::<Result<_, _>>()?)
    }

    /// The bytes of a file as they were made (what a view gets is [`Artifacts::answer`]).
    pub fn file(&self, id: Uuid, version: u32, name: &str) -> Result<Option<Vec<u8>>, Problem> {
        file_of(&self.db, id, version, name)
    }

    /// The frame of a design that one page goes into (`file`, or else its first), if nobody gave it a width: only the page can say it.
    pub fn awaits_width(
        &self,
        of: &Artifact,
        file: Option<&str>,
    ) -> Result<Option<String>, Problem> {
        let Some(design) = self
            .file(of.id, of.latest, DESIGN_FILE)?
            .filter(|_| of.kind == Kind::Design)
        else {
            return Ok(None);
        };
        let design = Design::waiting(&Files::from([(DESIGN_FILE.to_owned(), design)]), false);
        let mut frames = design.frames.iter();
        Ok(
            match frames.find(|frame| file.is_none_or(|file| frame.file == file)) {
                Some(frame) => frame.awaits_width.then(|| frame.file.clone()),
                // (A new one is as wide as the last that has a width.)
                None => file
                    .filter(|_| design.last_width().is_none())
                    .map(str::to_owned),
            },
        )
    }

    /// All files of a version.
    pub fn payload(&self, id: Uuid, version: u32) -> Result<Payload, Problem> {
        let artifact = self.kept(&self.db, id)?;
        payload_of(&self.db, &artifact, version)?.ok_or_else(not_kept)
    }

    /// A file's text for an agent. `version`: the latest if none is given; `file`: the artifact's own.
    pub fn read(
        &self,
        artifact: &Artifact,
        version: Option<u32>,
        file: Option<&str>,
    ) -> Result<ReadText, Problem> {
        self.read_range(artifact, version, file, None, None)
    }

    /// A slice of a file's text: `offset` is a 0-based character offset, `limit` at most
    /// [`limits::READ_CHARACTERS`] (default: that too).
    pub fn read_range(
        &self,
        artifact: &Artifact,
        version: Option<u32>,
        file: Option<&str>,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Result<ReadText, Problem> {
        let (handle, number) = (artifact.handle(), version.unwrap_or(artifact.latest));
        let Some(entry) = entry_of(&self.db, artifact.id, number)? else {
            let kept: Vec<_> = self
                .versions(artifact.id)?
                .iter()
                .map(|version| format!("v{}", version.version))
                .collect();
            return Problem::refused(format!(
                "{handle} has no v{number} (kept: {}).",
                kept.join(", ")
            ));
        };
        let file = file.unwrap_or(&entry);
        let data = match name_of(&self.db, artifact.id, number, file)? {
            Some(name) => file_of(&self.db, artifact.id, number, &name)?,
            None => None,
        };
        let Some(data) = data else {
            return Problem::refused(format!(
                "{handle} v{number} has no file {}.",
                shown_name(file)
            ));
        };
        let Ok(text) = String::from_utf8(data) else {
            return Problem::refused(format!("{} isn't text.", shown_name(file)));
        };
        let total =
            unicode_segmentation::UnicodeSegmentation::graphemes(text.as_str(), true).count();
        let start = offset.unwrap_or(0).min(total);
        let most = limit
            .unwrap_or(limits::READ_CHARACTERS)
            .clamp(1, limits::READ_CHARACTERS);
        let (chunk, end) = slice_of(&text, start, most);
        Ok(ReadText {
            text: chunk.to_owned(),
            total,
            offset: start,
            end,
            cut_at: (end < total).then_some(end),
        })
    }

    /// The bytes that all versions of one artifact, or of all (`None`), take.
    pub fn used_bytes(&self, id: Option<Uuid>) -> Result<u64, Problem> {
        let sql = "SELECT coalesce(sum(bytes), 0) FROM versions WHERE ?1 IS NULL OR artifact = ?1";
        Ok(self
            .db
            .prepare_cached(sql)?
            .query_row([id.map(|id| id.to_string())], |row| size(row, 0))? as u64)
    }

    /// The same for each artifact of `place`, or of all (`None`).
    pub fn sizes(&self, place: Option<Place>) -> Result<HashMap<Uuid, u64>, Problem> {
        let sql = "SELECT artifact, sum(bytes) FROM versions
            WHERE ?1 IS NULL OR artifact IN (SELECT id FROM artifacts WHERE place = ?1)
            GROUP BY artifact";
        let mut rows = self.db.prepare_cached(sql)?;
        let found = rows.query_map([place.map(Place::key)], |row| {
            Ok((uuid(row, 0)?, size(row, 1)? as u64))
        })?;
        Ok(found.collect::<Result<_, _>>()?)
    }

    /// Its small picture. `true`: of what was there before a change.
    pub fn picture(&self, id: Uuid) -> Result<Option<(Vec<u8>, bool)>, Problem> {
        let sql =
            "SELECT picture, picture_old FROM artifacts WHERE id = ?1 AND picture IS NOT NULL";
        Ok(self
            .db
            .prepare_cached(sql)?
            .query_row([id.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?)
    }

    // Making and changing.

    /// Saves a new artifact as version 1. `id` is a new one.
    pub fn create(
        &mut self,
        id: Uuid,
        title: &str,
        summary: &str,
        payload: &Payload,
        by: &Maker,
        now: i64,
    ) -> Result<Artifact, Problem> {
        self.create_based_on(id, title, summary, payload, by, None, "", now)
    }

    /// Saves a new artifact as version 1, optionally copied or overlaid from another artifact's version.
    #[allow(
        clippy::too_many_arguments,
        reason = "create-with-lineage keeps the public create signature plus based_on and note"
    )]
    pub fn create_based_on(
        &mut self,
        id: Uuid,
        title: &str,
        summary: &str,
        payload: &Payload,
        by: &Maker,
        based_on: Option<(Uuid, u32)>,
        note: &str,
        now: i64,
    ) -> Result<Artifact, Problem> {
        let room = self.room;
        let tx = self.write()?;
        let place = by.place.key();
        if is_deleted(&tx, by.place)? {
            return Problem::refused("The project was deleted.");
        }
        let count = |chat: Option<Uuid>| -> Result<usize, Problem> {
            let sql =
                "SELECT count(*) FROM artifacts WHERE place = ?1 AND (?2 IS NULL OR chat = ?2)";
            Ok(tx
                .prepare_cached(sql)?
                .query_row(params![place, chat.map(|id| id.to_string())], |row| {
                    size(row, 0)
                })?)
        };
        if !by.is_person() && by.place == Place::Chats {
            let count = count(Some(by.chat))?;
            if count >= limits::PER_CHAT {
                return Problem::refused(format!(
                    "This chat already has {count} artifacts, the most it can hold. Update one instead, or ask the person to delete some."
                ));
            }
        }
        let count = count(None)?;
        let more = if by.is_person() {
            limits::PERSONS_OWN
        } else {
            0
        };
        if count >= limits::PER_PLACE + more {
            let full = match by.place {
                Place::Project(_) => {
                    format!("This project already has {count} artifacts, the most it can hold.")
                }
                Place::Chats => format!(
                    "The chats outside projects already have {count} artifacts, the most they can hold."
                ),
            };
            return Problem::refused(
                full + " Update one instead, or ask the person to delete some.",
            );
        }
        check_storage(&tx, by, by.chat, payload.bytes(), &room)?;
        if !by.is_person() {
            let sql = "SELECT count(*) FROM artifacts WHERE chat = ?1 AND agent <> '' AND created_ms > ?2 AND created_ms <= ?3";
            if in_the_last_minute(&tx, sql, by.chat, now)? >= limits::CREATES_PER_MINUTE {
                return Problem::refused(format!(
                    "This chat already made {} artifacts this minute. Wait a minute, and put things that belong together in one artifact.",
                    limits::CREATES_PER_MINUTE
                ));
            }
        }
        let number: u32 = tx
            .prepare_cached(
                "INSERT INTO places (place, last_number) VALUES (?1, 1)
                 ON CONFLICT (place) DO UPDATE SET last_number = last_number + 1 RETURNING last_number",
            )?
            .query_row([&place], |row| row.get(0))?;
        let artifact = Artifact {
            id,
            place: by.place,
            chat: by.chat,
            number,
            title: title_line(title),
            kind: payload.kind(),
            summary: line(summary, limits::SUMMARY_CHARACTERS),
            made_by: line(&by.label, limits::MAKER_CHARACTERS),
            agent: line(&by.agent, limits::MAKER_CHARACTERS),
            latest: 1,
            created_ms: now,
            updated_ms: now,
            saves: 1,
            based_on,
            pinned: false,
        };
        tx.prepare_cached(
            "INSERT INTO artifacts (id, place, chat, number, title, kind, summary, made_by, agent, latest, created_ms, updated_ms, based_on, based_on_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?10, ?11, ?12)",
        )?
        .execute(params![
            id.to_string(),
            place,
            artifact.chat.to_string(),
            number,
            artifact.title,
            artifact.kind.name(),
            artifact.summary,
            artifact.made_by,
            artifact.agent,
            now,
            based_on.map(|(of, _)| of.to_string()),
            based_on.map(|(_, version)| version)
        ])?;
        write_version(
            &tx,
            &NewVersion {
                id,
                version: 1,
                payload,
                note,
                by,
                now,
            },
        )?;
        tx.commit()?;
        if artifact.kind.is_design() {
            self.hands.saved_in_turn(id, by, 1);
        }
        Ok(artifact)
    }

    pub fn update(
        &mut self,
        id: Uuid,
        change: &Change<'_>,
        by: &Maker,
        now: i64,
    ) -> Result<Saved, Problem> {
        self.by_hands(by, |all, hands| {
            all.change(id, by, now, |db, artifact| {
                let mut wanted = Wanted {
                    payload: change.payload.cloned(),
                    note: change.note.to_owned(),
                    title: change.title.map(title_line),
                    summary: (change.summary)
                        .map(|summary| line(summary, limits::SUMMARY_CHARACTERS)),
                    into: None,
                };
                if artifact.kind.is_design() {
                    if let Some(payload) = &change.payload
                        && payload.kind() == artifact.kind
                    {
                        let payload = replaced(db, artifact, payload, change.file, by, hands)?;
                        wanted.payload = Some(payload);
                    }
                    wanted.joins_turn(db, artifact, by, hands)?;
                } else if artifact.kind == Kind::Doc
                    && change.file.is_none()
                    && change.payload.is_some()
                    && !by.is_person()
                {
                    hands.learn(db, id)?;
                    let entry = latest_entry(db, artifact)?;
                    if let Some(why) = hands.unseen_text(artifact, by.chat, &entry, |file| {
                        seen_of(db, artifact, file)
                    }) {
                        return Err(Problem::Slip(why));
                    }
                } else if change.file.is_some() {
                    return Err(Problem::Slip(
                        "file is only for a design's frames and for slides. Use edit_artifact, or give the whole folder with path."
                            .into(),
                    ));
                }
                Ok(wanted)
            })
        })
    }

    /// Runs a change with what is known of who is at which design, and keeps which version an agent's turn made.
    fn by_hands(
        &mut self,
        by: &Maker,
        change: impl FnOnce(&mut Self, &mut Hands) -> Result<Saved, Problem>,
    ) -> Result<Saved, Problem> {
        let mut hands = std::mem::take(&mut self.hands);
        self.hands.joins = std::mem::take(&mut hands.joins);
        let saved = change(self, &mut hands);
        hands.joins = std::mem::take(&mut self.hands.joins);
        if let Ok(Saved::Version(new) | Saved::Joined(new)) = &saved
            && new.kind.is_design()
        {
            hands.saved_in_turn(new.id, by, new.latest);
        }
        self.hands = hands;
        saved
    }

    /// (The person) Saves what changed on a design's canvas, or in a document that is typed in: its text is the change's `design` then, and it
    /// has no files. `base`: the `design.json`, or the text, it was showing; `shown`: the version it was showing,
    /// and how often that was written; `steps`: how many changes it is (an undo takes one off).
    pub fn draw(
        &mut self,
        id: Uuid,
        drawn: &Drawn,
        steps: i64,
        base: Option<&[u8]>,
        shown: Option<(u32, u32)>,
        now: i64,
    ) -> Result<Drew, Problem> {
        let artifact = self.kept(&self.db, id)?;
        if artifact.kind.is_design() && !Design::is_one(&drawn.design) {
            return Problem::refused("Aere couldn’t read what was changed.");
        }
        let person = Maker::person(&artifact);
        let mut stored = None;
        let mut changed = Default::default();
        let mut steps = steps;
        let saved = self.by_hands(&person, |all, hands| {
            all.change(id, &person, now, |db, artifact| {
                if !artifact.kind.is_typed_in() {
                    return Problem::refused(format!(
                        "{} isn’t changed where it is shown.",
                        artifact.handle()
                    ));
                }
                hands.learn(db, id)?;
                let (into, before) = hands.sitting(artifact, now);
                steps += before;
                stored = shown_now(db, artifact)?;
                let old = payload_of(db, artifact, artifact.latest)?
                    .ok_or_else(|| files_missing(artifact))?;
                let new = with_drawn(old.clone(), drawn, base)?;
                changed = different(old.files(), new.files());
                Ok(Wanted {
                    into,
                    ..Wanted::version(new, &hands::note(steps))
                })
            })
        })?;
        let new = saved.artifact();
        if matches!(saved, Saved::NoVersion(_)) {
            self.hands.still_sits(id, now);
        } else {
            self.hands.sat(id, new.latest, steps, now);
            self.hands.person_changed(id, new.latest, changed);
        }
        Ok(Drew {
            shows: shown_now(&self.db, new)?.unwrap_or((new.latest, 1)),
            is_alone: stored == shown,
            saved,
        })
    }

    /// What `changes` would make of the artifact, which nothing of is saved: each with the text it was made on, one after the other. All
    /// of them as one change of what is stored now, and what the artifact's page gets to show it. `None`: the artifact is gone.
    pub fn drafted(
        &self,
        id: Uuid,
        changes: &[(&Drawn, Option<&[u8]>)],
    ) -> Result<Option<Drafted>, Problem> {
        let Look::Here(artifact) = self.look(id)? else {
            return Ok(None);
        };
        let Some(shown) = self.show(id, artifact.latest, Origin::Web)? else {
            return Ok(None);
        };
        let old = payload_of(&self.db, &artifact, artifact.latest)?
            .ok_or_else(|| files_missing(&artifact))?;
        let shows = shown_now(&self.db, &artifact)?.unwrap_or((artifact.latest, 1));
        let text = |of: &Payload| of.files().get(of.entry()).cloned().unwrap_or_default();
        let base = text(&old);
        let mut new = old;
        let mut files = BTreeMap::new();
        for (drawn, base) in changes {
            new = with_drawn(new, drawn, *base)?;
            files.extend(drawn.files.clone());
        }
        let state = shown.state_of(new.files(), new.entry());
        let design = text(&new);
        Ok(Some(Drafted {
            drawn: Drawn { design, files },
            base,
            shows,
            state,
        }))
    }

    /// (The person) The design is closed: what they change next is a new version.
    pub fn end_sitting(&mut self, id: Uuid) {
        self.hands.end_sitting(id);
    }

    /// The agent `by` was given all of `file` of `version`: what the person changed in it, it has seen.
    pub fn agent_reads(
        &mut self,
        artifact: &Artifact,
        version: u32,
        file: &str,
        by: &Maker,
    ) -> Result<(), Problem> {
        if !artifact.kind.is_typed_in() || version != artifact.latest {
            return Ok(());
        }
        self.hands.learn(&self.db, artifact.id)?;
        let there = self.files(artifact.id, version)?;
        let there = there.into_iter().map(|(name, _)| name).collect();
        let name = name_of(&self.db, artifact.id, version, file)?;
        let file = name.as_deref().unwrap_or(file);
        self.hands.read(artifact.id, by.chat, file, &there);
        Ok(())
    }

    /// The agent `by` read the character range `offset..end` of `total` in `file`: once the pieces cover
    /// the whole file, what the person changed in it counts as seen.
    #[allow(
        clippy::too_many_arguments,
        reason = "range read keeps its bounds, file, version and reader explicit"
    )]
    pub fn agent_reads_range(
        &mut self,
        artifact: &Artifact,
        version: u32,
        file: &str,
        offset: usize,
        end: usize,
        total: usize,
        by: &Maker,
    ) -> Result<(), Problem> {
        if !artifact.kind.is_typed_in() || version != artifact.latest {
            return Ok(());
        }
        self.hands.learn(&self.db, artifact.id)?;
        let name = name_of(&self.db, artifact.id, version, file)?;
        let file = name.as_deref().unwrap_or(file);
        let Some(count) = self.hands.person_count(artifact.id, file) else {
            return Ok(());
        };
        self.hands
            .read_piece(artifact.id, by.chat, file, count, offset, end, total);
        Ok(())
    }

    /// The "a1 v2" label of what `artifact` was based on, or `None` when it wasn't.
    pub fn lineage(&self, id: Uuid, version: u32) -> Option<String> {
        let number: Option<u32> = self
            .db
            .prepare_cached("SELECT number FROM artifacts WHERE id = ?1")
            .ok()?
            .query_row([id.to_string()], |row| row.get(0))
            .optional()
            .ok()
            .flatten();
        Some(match number {
            Some(number) => format!("a{number} v{version}"),
            None => format!("deleted artifact v{version}"),
        })
    }

    /// Whether this turn of `by`'s made the design's latest version: its agent is at it.
    pub fn is_drawn_by(&self, artifact: &Artifact, by: &Maker) -> bool {
        self.hands.turns_version(artifact.id, by) == Some(artifact.latest)
    }

    /// A new version: the latest with `edits` made in one of its files (the artifact's own, if none is named).
    pub fn edit(
        &mut self,
        id: Uuid,
        file: Option<&str>,
        edits: &[Edit],
        note: &str,
        by: &Maker,
        now: i64,
    ) -> Result<Saved, Problem> {
        self.by_hands(by, |all, hands| {
            all.change(id, by, now, |db, artifact| {
                match artifact.kind {
                    Kind::Image => {
                        return Err(Problem::Slip(format!(
                            "{} is an image; replace it with update_artifact and path.",
                            artifact.handle()
                        )));
                    }
                    Kind::Video => {
                        return Err(Problem::Slip(format!(
                            "{} is a video; replace it with update_artifact and path.",
                            artifact.handle()
                        )));
                    }
                    Kind::Page | Kind::Design | Kind::Slides | Kind::Doc | Kind::Diagram => {}
                }
                let latest = payload_of(db, artifact, artifact.latest)?
                    .ok_or_else(|| files_missing(artifact))?;
                let file = file.unwrap_or(latest.entry());
                let file =
                    name_of(db, id, artifact.latest, file)?.unwrap_or_else(|| file.to_owned());
                let name = format!("{} v{}", artifact.handle(), artifact.latest);
                let Some(text) = latest
                    .files()
                    .get(&file)
                    .and_then(|data| std::str::from_utf8(data).ok())
                else {
                    return Err(Problem::Slip(format!(
                        "{name} has no text file {}.",
                        shown_name(&file)
                    )));
                };
                let text = apply(edits, text, &name)?;
                // (An edit fits only what is there now, so nothing of the person's is lost.)
                let mut wanted = Wanted::version(latest.with(&file, text.into_bytes())?, note);
                wanted.joins_turn(db, artifact, by, hands)?;
                Ok(wanted)
            })
        })
    }

    /// (The person) Copies an old version forward as a new one.
    pub fn make_latest(&mut self, id: Uuid, version: u32, now: i64) -> Result<Saved, Problem> {
        let person = Maker::person(&self.kept(&self.db, id)?);
        self.change(id, &person, now, |db, artifact| {
            let payload = payload_of(db, artifact, version)?.ok_or_else(not_kept)?;
            Ok(Wanted::version(payload, &format!("Back to v{version}")))
        })
    }

    /// Those of `place` whose small picture shows them as they are ([`Artifacts::picture`]).
    pub fn pictured(&self, place: Place) -> Result<Vec<Uuid>, Problem> {
        let sql =
            "SELECT id FROM artifacts WHERE place = ?1 AND picture IS NOT NULL AND picture_old = 0";
        let mut query = self.db.prepare_cached(sql)?;
        let rows = query.query_map([place.key()], |row| uuid(row, 0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// (The person) A version of an artifact as a new one, "Pricing copy".
    pub fn duplicate(
        &mut self,
        id: Uuid,
        version: u32,
        new: Uuid,
        now: i64,
    ) -> Result<Artifact, Problem> {
        const COPY: &str = " copy";
        let artifact = self.kept(&self.db, id)?;
        let payload = self.payload(id, version)?;
        let title = first_characters(&artifact.title, limits::TITLE_CHARACTERS - COPY.len())
            .to_owned()
            + COPY;
        self.create(
            new,
            &title,
            &artifact.summary,
            &payload,
            &Maker::person(&artifact),
            now,
        )
    }

    /// (The person) Another title; no new version, and no change that a list of the newest ones shows.
    pub fn rename(&mut self, id: Uuid, title: &str) -> Result<Artifact, Problem> {
        let mut artifact = self.kept(&self.db, id)?;
        artifact.title = title_line(title);
        self.db
            .prepare_cached("UPDATE artifacts SET title = ?2 WHERE id = ?1")?
            .execute([&id.to_string(), &artifact.title])?;
        Ok(artifact)
    }

    /// (The person) Pins or unpins an artifact as a living foundation; no new version.
    pub fn set_pinned(&mut self, id: Uuid, pinned: bool) -> Result<Artifact, Problem> {
        let mut artifact = self.kept(&self.db, id)?;
        if artifact.pinned != pinned {
            artifact.pinned = pinned;
            self.db
                .prepare_cached("UPDATE artifacts SET pinned = ?2 WHERE id = ?1")?
                .execute(params![id.to_string(), if pinned { 1_i64 } else { 0_i64 }])?;
        }
        Ok(artifact)
    }

    /// What is stored now of `id`: its latest version, and how often that was written.
    pub fn shows(&self, id: Uuid) -> Result<(u32, u32), Problem> {
        let artifact = self.kept(&self.db, id)?;
        Ok(shown_now(&self.db, &artifact)?.unwrap_or((artifact.latest, 1)))
    }

    /// Keeps `picture` (a small PNG or JPEG) of what [`Artifacts::shows`] said when it was drawn. Whether it is that still. (A design that was
    /// changed meanwhile keeps it until there is a new one.)
    pub fn set_picture(
        &mut self,
        id: Uuid,
        (version, saves): (u32, u32),
        picture: &[u8],
    ) -> Result<bool, Problem> {
        if picture.len() > limits::PICTURE_BYTES {
            return Problem::refused("The picture is too large.");
        }
        let sql = "UPDATE artifacts SET picture = ?3, picture_old =
                       (SELECT saves <> ?4 FROM versions WHERE artifact = ?1 AND version = ?2)
                   WHERE id = ?1 AND latest = ?2 RETURNING picture_old";
        let is_old: Option<bool> = self
            .db
            .prepare_cached(sql)?
            .query_row(params![id.to_string(), version, picture, saves], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(is_old == Some(false))
    }

    /// Makes one change, on what is there now: two at once both land, one after the other.
    fn change(
        &mut self,
        id: Uuid,
        by: &Maker,
        now: i64,
        wanted: impl FnOnce(&Connection, &Artifact) -> Result<Wanted, Problem>,
    ) -> Result<Saved, Problem> {
        let room = self.room;
        let is_renamed_too_often = !by.is_person() && self.is_renamed_too_often(id, now);
        let hidden = self.hidden.clone();
        let mut joins = self.hands.joins.get(&id).cloned().unwrap_or_default();
        let tx = self.write()?;
        let old = get(&tx, id)?;
        let Some(old) = old.filter(|artifact| !hidden.hides(artifact)) else {
            return Err(gone(&tx, id)?);
        };
        may_use(&old, by)?;
        let wanted = wanted(&tx, &old)?;
        let mut new = old.clone();
        if let Some(title) = wanted.title {
            new.title = title;
        }
        if let Some(summary) = wanted.summary {
            new.summary = summary;
        }
        let mut payload = wanted.payload;
        if let Some(given) = &payload {
            if given.kind() != old.kind {
                let (handle, kind) = (old.handle(), old.kind.name());
                return Problem::refused(format!(
                    "{handle} is a {kind}, and stays one. Make a new artifact for a {}.",
                    given.kind().name()
                ));
            }
            // (A latest one that lost its files is no reason to keep a new one out.)
            if payload_of(&tx, &old, old.latest).ok().flatten().as_ref() == Some(given) {
                payload = None;
            }
        }
        let Some(payload) = payload else {
            if new != old {
                if is_renamed_too_often {
                    return Problem::refused(format!(
                        "{} already got {} names this minute. Wait a minute.",
                        old.handle(),
                        limits::NAMES_PER_MINUTE
                    ));
                }
                new.updated_ms = now;
                save_facts(&tx, &new)?;
                tx.commit()?;
                if !by.is_person() {
                    self.named.entry(id).or_default().push(now);
                }
            }
            return Ok(Saved::NoVersion(new));
        };
        let is_joined = wanted.into == Some(old.latest)
            && (versions_of(&tx, id)?.last()).is_some_and(|last| {
                last.version == old.latest && last.made_by == by.label && last.agent == by.agent
            });
        let too_many = |most: usize, what: &str| {
            Problem::refused(format!(
                "{} already got {most} {what} this minute. Wait a minute, and put the changes in one update.",
                old.handle()
            ))
        };
        if by.is_person() {
            // Never held up.
        } else if is_joined {
            joins.retain(|at| (now.saturating_sub(MINUTE) + 1..=now).contains(at));
            if joins.len() >= limits::JOINS_PER_MINUTE {
                return too_many(limits::JOINS_PER_MINUTE, "changes");
            }
        } else {
            let sql = "SELECT count(*) FROM versions WHERE artifact = ?1 AND agent <> '' AND created_ms > ?2 AND created_ms <= ?3";
            if in_the_last_minute(&tx, sql, id, now)? >= limits::VERSIONS_PER_MINUTE {
                return too_many(limits::VERSIONS_PER_MINUTE, "versions");
            }
        }
        let has_dropped = !is_joined && drop_versions(&tx, &old, payload.bytes(), room.versions)?;
        check_storage(&tx, by, old.chat, payload.bytes(), &room)?;
        new.saves = if is_joined { old.saves + 1 } else { 1 };
        if !is_joined {
            new.latest = old
                .latest
                .checked_add(1)
                .ok_or_else(|| Problem::Refused("It has too many versions.".into()))?;
        }
        new.updated_ms = now;
        write_version(
            &tx,
            &NewVersion {
                id,
                version: new.latest,
                payload: &payload,
                note: &wanted.note,
                by,
                now,
            },
        )?;
        save_facts(&tx, &new)?;
        // The picture shows what was there before. What is typed in changes many times over: until a new one is drawn, its old one stays.
        let sql = if old.kind.is_typed_in() {
            "UPDATE artifacts SET picture_old = 1 WHERE id = ?1"
        } else {
            "UPDATE artifacts SET picture = NULL WHERE id = ?1"
        };
        tx.prepare_cached(sql)?.execute([id.to_string()])?;
        tx.commit()?;
        if has_dropped {
            self.give_back_space();
        }
        if !is_joined {
            return Ok(Saved::Version(new));
        }
        if !by.is_person() {
            joins.push(now);
            self.hands.joins.insert(id, joins);
        }
        Ok(Saved::Joined(new))
    }

    fn is_renamed_too_often(&mut self, id: Uuid, now: i64) -> bool {
        self.named.retain(|_, times| {
            times.retain(|at| (now.saturating_sub(MINUTE) + 1..=now).contains(at));
            !times.is_empty()
        });
        (self.named.get(&id)).is_some_and(|times| times.len() >= limits::NAMES_PER_MINUTE)
    }

    // Deleting. Only the person does.

    /// Takes an artifact out of every list while its Undo runs. Not kept: after a crash it is back.
    pub fn hide(&mut self, id: Uuid) {
        self.hidden.artifacts.insert(id);
    }

    /// Undo of [`Artifacts::hide`].
    pub fn show_again(&mut self, id: Uuid) {
        self.hidden.artifacts.remove(&id);
    }

    /// The same for all of a project's, while the project's own Undo runs.
    pub fn hide_project(&mut self, project: Uuid) {
        self.hidden.projects.insert(project);
    }

    pub fn show_project_again(&mut self, project: Uuid) {
        self.hidden.projects.remove(&project);
    }

    /// Deletes an artifact with its versions and comments, for good.
    pub fn delete(&mut self, id: Uuid) -> Result<(), Problem> {
        self.db
            .prepare_cached("DELETE FROM artifacts WHERE id = ?1")?
            .execute([id.to_string()])?;
        self.hidden.artifacts.remove(&id);
        self.hands.forget(id);
        self.give_back_space();
        Ok(())
    }

    /// Deletes all of a deleted project's. Nothing is saved for that project from then on.
    pub fn delete_project(&mut self, project: Uuid) -> Result<(), Problem> {
        let place = Place::Project(project).key();
        let tx = self.write()?;
        tx.prepare_cached("DELETE FROM artifacts WHERE place = ?1")?
            .execute([&place])?;
        tx.prepare_cached("INSERT INTO places (place, deleted) VALUES (?1, 1) ON CONFLICT (place) DO UPDATE SET deleted = 1")?
            .execute([&place])?;
        tx.commit()?;
        self.hidden.projects.remove(&project);
        self.give_back_space();
        Ok(())
    }

    /// The artifact, if it is neither deleted nor hidden.
    pub(crate) fn kept(&self, db: &Connection, id: Uuid) -> Result<Artifact, Problem> {
        match get(db, id)? {
            Some(artifact) if !self.is_hidden(&artifact) => Ok(artifact),
            _ => Err(gone(db, id)?),
        }
    }

    fn is_hidden(&self, artifact: &Artifact) -> bool {
        self.hidden.hides(artifact)
    }
}

struct Wanted {
    payload: Option<Payload>,
    note: String,
    title: Option<String>,
    summary: Option<String>,
    /// Where this is still the latest version and the maker's own, it is written again instead of a new one after it.
    into: Option<u32>,
}

impl Wanted {
    fn version(payload: Payload, note: &str) -> Self {
        Self {
            payload: Some(payload),
            note: note.to_owned(),
            title: None,
            summary: None,
            into: None,
        }
    }

    /// All that an agent does to a design in one turn is one version, whose note says all of it.
    fn joins_turn(
        &mut self,
        db: &Connection,
        artifact: &Artifact,
        by: &Maker,
        hands: &Hands,
    ) -> Result<(), Problem> {
        if !artifact.kind.is_design() {
            return Ok(());
        }
        self.into = hands.turns_version(artifact.id, by);
        let versions = versions_of(db, artifact.id)?;
        let Some(there) = versions.iter().find(|one| Some(one.version) == self.into) else {
            return Ok(());
        };
        let note = line(&self.note, limits::NOTE_CHARACTERS);
        self.note = if there.version == 1 || there.note.contains(&note) {
            there.note.clone()
        } else if there.note.is_empty() {
            note
        } else {
            format!("{}; {note}", there.note)
        };
        Ok(())
    }
}

/// The name of the latest version's own file.
fn latest_entry(db: &Connection, artifact: &Artifact) -> Result<String, Problem> {
    let versions = versions_of(db, artifact.id)?;
    let latest = (versions.into_iter()).find(|one| one.version == artifact.latest);
    Ok(latest.ok_or_else(|| files_missing(artifact))?.entry)
}

/// `old` with what the person changed in it, a document's text or a design.
fn with_drawn(old: Payload, drawn: &Drawn, base: Option<&[u8]>) -> Result<Payload, Problem> {
    if old.kind() == Kind::Doc {
        return typed(old, &drawn.design, base);
    }
    let files = Design::applying(drawn, base, old.files().clone());
    Payload::drawn(files, old.kind())
}

/// A document with what the person typed, `text`, and with what somebody else saved since `base`.
fn typed(old: Payload, text: &[u8], base: Option<&[u8]>) -> Result<Payload, Problem> {
    let theirs = old.files().get(old.entry()).map_or(&[][..], Vec::as_slice);
    // (What isn't UTF-8 can't be typed in: its page doesn't let anyone.)
    if std::str::from_utf8(theirs).is_err() || std::str::from_utf8(text).is_err() {
        return Problem::refused("Aere couldn’t read what was changed.");
    }
    let (theirs, mine) = (text_of(theirs), text_of(text));
    let text = match base.map(text_of) {
        Some(base) if base != theirs => merged(&base, &mine, &theirs),
        _ => mine.into_owned(),
    };
    let entry = old.entry().to_owned();
    old.with(&entry, text.into_bytes())
}

/// The version of the artifact that is stored now, and how often it was written.
fn shown_now(db: &Connection, artifact: &Artifact) -> Result<Option<(u32, u32)>, Problem> {
    let versions = versions_of(db, artifact.id)?;
    let latest = versions.iter().find(|one| one.version == artifact.latest);
    Ok(latest.map(|one| (one.version, one.saves)))
}

/// What an agent that reads `text` is given of it: `most` graphemes from `offset`, with a
/// byte cap too so one giant grapheme cluster cannot swallow the answer.
fn slice_of(text: &str, offset: usize, most: usize) -> (&str, usize) {
    use unicode_segmentation::UnicodeSegmentation as _;
    let mut all = text.grapheme_indices(true).skip(offset);
    let Some((start_byte, _)) = all.next() else {
        return ("", offset);
    };
    let limit = 16 * limits::READ_CHARACTERS;
    let mut end = offset;
    let mut bytes = 0usize;
    let mut end_byte = start_byte;
    for (at, one) in text.grapheme_indices(true).skip(offset) {
        if end - offset >= most || bytes + one.len() > limit {
            break;
        }
        bytes += one.len();
        end += 1;
        end_byte = at + one.len();
    }
    (&text[start_byte..end_byte], end)
}

/// What an agent that reads `file`, as it is now, sees of it.
fn seen_of(db: &Connection, artifact: &Artifact, file: &str) -> Shown {
    match file_of(db, artifact.id, artifact.latest, file).map(|data| data.map(String::from_utf8)) {
        Ok(None) => Shown::Gone,
        Ok(Some(Err(_))) => Shown::NoText,
        Ok(Some(Ok(text))) => {
            let (read, _) = slice_of(&text, 0, limits::READ_CHARACTERS);
            if read.len() < text.len() {
                Shown::Part
            } else {
                Shown::Whole
            }
        }
        Err(_) => Shown::Whole,
    }
}

/// What an agent gives for a design in the place of what is there: all of it, or one frame's page. Refused where the person changed something
/// that the agent hasn't seen.
fn replaced(
    db: &Connection,
    artifact: &Artifact,
    given: &Payload,
    file: Option<&str>,
    by: &Maker,
    hands: &mut Hands,
) -> Result<Payload, Problem> {
    let is_part = file.is_some() || given.is_one_page();
    let slip = |words: String| Err(Problem::Slip(words));
    if file.is_some_and(|file| !is_page(file)) {
        return slip(
            "file must be a page of the design, like pay.html. Change design.json with edit_artifact."
                .into(),
        );
    }
    let old = payload_of(db, artifact, artifact.latest);
    if is_part && file.is_none() {
        let frames = Design::of(
            old.as_ref()
                .ok()
                .and_then(Option::as_ref)
                .map_or(&Files::new(), Payload::files),
        )
        .frames;
        if frames.len() != 1 {
            let files: Vec<_> = frames
                .iter()
                .take(12)
                .map(|frame| frame.file.as_str())
                .collect();
            return slip(format!(
                "{} has {} {}. Say with file which one content is for: {}.",
                artifact.handle(),
                frames.len(),
                if artifact.kind == Kind::Slides {
                    "slides"
                } else {
                    "frames"
                },
                files.join(", ")
            ));
        }
    }
    if !by.is_person() {
        hands.learn(db, artifact.id)?;
        if let Some(why) = hands.unseen(artifact, by.chat, file, is_part, |file| {
            seen_of(db, artifact, file)
        }) {
            return slip(why);
        }
    }
    if !is_part {
        return Ok(given.clone());
    }
    old?.ok_or_else(|| files_missing(artifact))?
        .with_frame(file, given)
}

fn save_facts(tx: &Transaction<'_>, artifact: &Artifact) -> Result<(), Problem> {
    tx.prepare_cached(
        "UPDATE artifacts SET title = ?2, summary = ?3, latest = ?4, updated_ms = ?5 WHERE id = ?1",
    )?
    .execute(params![
        artifact.id.to_string(),
        artifact.title,
        artifact.summary,
        artifact.latest,
        artifact.updated_ms
    ])?;
    Ok(())
}

fn may_use(artifact: &Artifact, by: &Maker) -> Result<(), Problem> {
    if by.may_use(artifact) {
        return Ok(());
    }
    let handle = artifact.handle();
    if by.place == Place::Chats && artifact.place == Place::Chats {
        return Problem::refused(format!(
            "{handle} was made in another chat; a chat outside projects can only use its own."
        ));
    }
    Problem::refused(format!("{handle} belongs to another project."))
}

fn is_deleted(db: &Connection, place: Place) -> Result<bool, Problem> {
    let sql = "SELECT deleted FROM places WHERE place = ?1";
    Ok(db
        .prepare_cached(sql)?
        .query_row([place.key()], |row| row.get(0))
        .optional()?
        .unwrap_or(false))
}

fn gone(db: &Connection, id: Uuid) -> Result<Problem, Problem> {
    let handle =
        get(db, id)?.map_or_else(|| "That artifact".to_owned(), |artifact| artifact.handle());
    Ok(Problem::Refused(format!(
        "{handle} was deleted by the person."
    )))
}

fn not_kept() -> Problem {
    Problem::Refused("That version isn't kept any more.".into())
}

fn files_missing(artifact: &Artifact) -> Problem {
    Problem::Failed(format!("{}'s files are missing.", artifact.handle()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Uuid = Uuid::from_u128(1);
    const NEW: Uuid = Uuid::from_u128(2);

    fn maker() -> Maker {
        Maker {
            place: Place::Chats,
            chat: Uuid::from_u128(9),
            label: "chat".into(),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: None,
        }
    }

    fn page(bytes: usize) -> Payload {
        Payload::from_content(&"x".repeat(bytes), Kind::Page).unwrap()
    }

    fn opened() -> (Artifacts, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        (
            Artifacts::open(&folder.path().join("home/a.db")).unwrap(),
            folder,
        )
    }

    #[test]
    fn a_full_store_takes_nothing_more() {
        let (mut store, _folder) = opened();
        store
            .create(ID, "a", "", &page(100_000), &maker(), 0)
            .unwrap();
        let used = |store: &Artifacts| {
            let count = |of: &str| -> u64 {
                let sql = format!("PRAGMA {of}");
                let found = store.db.query_row(&sql, [], |row| size(row, 0));
                found.unwrap() as u64
            };
            (count("page_count") - count("freelist_count")) * 4_096
        };
        store.room.persons = 0;
        store.room.all = used(&store) + 50_000;
        let full = |result: Result<(), Problem>| assert_eq!(result, Problem::refused(STORAGE_FULL));
        assert!(is_full(STORAGE_FULL) && !is_full("The picture is too large."));
        let payload = page(50_001);
        let change = Change {
            payload: Some(&payload),
            title: Some("b"),
            ..Change::default()
        };
        full(store.create(NEW, "a", "", &payload, &maker(), 0).map(drop));
        full(store.update(ID, &change, &maker(), 0).map(drop));
        full(store.duplicate(ID, 1, NEW, 0).map(drop));
        let list = store.list(None).unwrap();
        assert_eq!(
            (list.len(), list[0].latest, list[0].title.as_str()),
            (1, 1, "a")
        );
        let fits = page(50_000);
        let change = Change {
            payload: Some(&fits),
            ..Change::default()
        };
        assert!(store.update(ID, &change, &maker(), 0).is_ok());
        store.room.all = used(&store);
        full(store.create(NEW, "a", "", &page(1), &maker(), 0).map(drop));
        store.delete(ID).unwrap();
        assert!(
            store.create(NEW, "a", "", &payload, &maker(), 0).is_ok(),
            "there is room again"
        );
    }

    #[test]
    fn no_chat_takes_the_room_of_others_or_of_the_person() {
        let (mut store, _folder) = opened();
        (store.room.chat, store.room.place) = (100_000, 150_000);
        let elsewhere = Maker {
            chat: Uuid::from_u128(8),
            ..maker()
        };
        let mut ids = (10..).map(Uuid::from_u128);
        let mut make = |store: &mut Artifacts, by: &Maker, bytes| {
            store.create(ids.next().unwrap(), "a", "", &page(bytes), by, 0)
        };
        let full = |result: Result<Artifact, Problem>, of: &str| {
            let said = result.unwrap_err().words().to_owned();
            assert!(said.contains(of), "{said}");
        };
        store
            .create(ID, "a", "", &page(60_000), &maker(), 0)
            .unwrap();
        full(make(&mut store, &maker(), 40_001), "this chat");
        // A new version counts beside the old ones.
        let second = page(40_001);
        let change = Change {
            payload: Some(&second),
            ..Change::default()
        };
        let refused = store.update(ID, &change, &maker(), 0);
        full(refused.map(|saved| saved.artifact().clone()), "this chat");
        // The person's copies don't, and are never refused for it.
        store.duplicate(ID, 1, NEW, 0).unwrap();
        make(&mut store, &maker(), 40_000).unwrap();
        full(make(&mut store, &elsewhere, 50_001), "outside projects");
        make(&mut store, &elsewhere, 50_000).unwrap();
        let project = Maker {
            place: Place::Project(Uuid::from_u128(7)),
            ..maker()
        };
        full(make(&mut store, &project, 150_001), "This project");
        make(&mut store, &project, 150_000).unwrap();
        // Agents have used all of theirs: the person still has some.
        store.room.persons = store.room.all;
        full(make(&mut store, &project, 0), "storage is full");
        store.make_latest(ID, 1, 0).unwrap();
        store.duplicate(ID, 1, Uuid::from_u128(3), 0).unwrap();
    }

    #[test]
    fn large_versions_make_room_for_the_next() {
        let (mut store, _folder) = opened();
        store.room.versions = 100;
        store.create(ID, "a", "", &page(30), &maker(), 0).unwrap();
        for bytes in [31, 32, 33, 34, 90, 200] {
            let payload = page(bytes);
            let change = Change {
                payload: Some(&payload),
                ..Change::default()
            };
            store.update(ID, &change, &maker(), 0).unwrap();
            let kept = store.versions(ID).unwrap();
            let kept: Vec<_> = kept.iter().map(|one| one.bytes).collect();
            // The first and the one before stay, whatever they take.
            let there: &[u64] = match bytes {
                31 => &[30, 31],
                32 => &[30, 31, 32],
                33 => &[30, 32, 33],
                34 => &[30, 33, 34],
                90 => &[30, 34, 90],
                _ => &[30, 90, 200],
            };
            assert_eq!(kept, there);
        }
    }

    #[test]
    fn names_take_room_too() {
        let (mut store, _folder) = opened();
        let files = (0..150)
            .map(|n| (format!("{n:0>1000}"), vec![]))
            .chain([("index.html".to_owned(), vec![])])
            .collect();
        let names = Payload::checked(Kind::Page, "index.html".into(), files).unwrap();
        (store.room.all, store.room.persons) = (300_000, 0);
        store.create(ID, "a", "", &names, &maker(), 0).unwrap();
        assert_eq!(store.used_bytes(None).unwrap(), 0);
        assert!(store.create(NEW, "a", "", &names, &maker(), 0).is_err());
    }

    #[test]
    fn a_version_that_lost_its_files_keeps_no_new_one_out() {
        let (mut store, _folder) = opened();
        store.create(ID, "a", "", &page(1), &maker(), 0).unwrap();
        store.db.execute("DELETE FROM files", []).unwrap();
        assert!(store.payload(ID, 1).is_err());
        let payload = page(1);
        let change = Change {
            payload: Some(&payload),
            ..Change::default()
        };
        let saved = store.update(ID, &change, &maker(), 0).unwrap();
        assert!(matches!(saved, Saved::Version(Artifact { latest: 2, .. })));
        assert_eq!(store.payload(ID, 2).unwrap(), payload);
    }
}
