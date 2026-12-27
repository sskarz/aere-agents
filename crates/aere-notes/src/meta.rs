//! Who saved what, and when.

use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use time::{
    OffsetDateTime, PrimitiveDateTime,
    format_description::{BorrowedFormatItem, well_known::Rfc3339},
    macros::format_description,
};

/// Who made a save. The caller says it from the connection the call came in on: an agent can't choose it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Author {
    /// "the person", "coordinator", "t3", "tidy", "chat"
    pub label: String,
    /// The agent's name ("Claude Code"). `None` for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl Author {
    pub(crate) const PERSON: &str = "the person";
    const TIDY: &str = "tidy";
    const CHAT: &str = "chat";

    pub fn person() -> Self {
        Self {
            label: Self::PERSON.to_owned(),
            agent: None,
        }
    }

    /// The coordinator, or a thread by its id, with its agent's name.
    pub fn agent(label: &str, agent: &str) -> Self {
        Self {
            label: label.to_owned(),
            agent: Some(agent.to_owned()),
        }
    }

    /// A chat outside projects.
    pub fn chat(agent: &str) -> Self {
        Self::agent(Self::CHAT, agent)
    }

    pub fn tidy(agent: &str) -> Self {
        Self::agent(Self::TIDY, agent)
    }

    pub fn is_person(&self) -> bool {
        self.label == Self::PERSON && self.agent.is_none()
    }

    pub fn is_tidy(&self) -> bool {
        self.label == Self::TIDY
    }
}

/// What Aere knows of one file.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    pub by: Author,
    #[serde(with = "seconds")]
    pub at: SystemTime,
    pub created_by: Author,
    #[serde(with = "seconds")]
    pub created_at: SystemTime,
    pub is_rule: bool,
    /// Of the text Aere wrote. A file with another one was changed outside Aere.
    pub digest: String,
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Meta {
    pub files: BTreeMap<String, Record>,
}

impl Meta {
    /// What can be read of it: one broken record doesn't take the others along.
    pub fn read(bytes: &[u8]) -> Self {
        #[derive(Deserialize)]
        struct Loose<'a> {
            #[serde(borrow)]
            files: BTreeMap<String, &'a RawValue>,
        }
        let Ok(loose) = serde_json::from_slice::<Loose>(bytes) else {
            return Self::default();
        };
        let files = loose.files.into_iter();
        Self {
            files: files
                .filter_map(|(file, record)| Some((file, serde_json::from_str(record.get()).ok()?)))
                .collect(),
        }
    }

    /// The record of `file` if its text is still what Aere wrote.
    pub fn signed(&self, file: &str, text: &str) -> Option<&Record> {
        self.files
            .get(file)
            .filter(|record| record.digest == digest(text))
    }

    pub fn sign(&mut self, file: &str, text: &str, by: &Author, is_rule: bool, now: SystemTime) {
        let old = self.files.get(file);
        let record = Record {
            by: by.clone(),
            at: now,
            created_by: old.map_or_else(|| by.clone(), |old| old.created_by.clone()),
            created_at: old.map_or(now, |old| old.created_at),
            is_rule,
            digest: digest(text),
        };
        self.files.insert(file.to_owned(), record);
    }
}

pub(crate) fn digest(text: &str) -> String {
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// Times

/// `2026-12-17T09:15:00Z`. No fractions: today's Aere doesn't read a date with one.
const SECONDS: &[BorrowedFormatItem<'_>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");
/// Of an earlier version's file name.
pub(crate) const VERSION: &[BorrowedFormatItem<'_>] =
    format_description!("[year][month][day]T[hour][minute][second].[subsecond digits:3]Z");
/// Of a snapshot's folder: without colons, for Windows.
pub(crate) const SNAPSHOT: &[BorrowedFormatItem<'_>] =
    format_description!("[year]-[month]-[day]T[hour]_[minute]_[second].[subsecond digits:3]Z");

/// Since 1970. A clock that is set before that says 1970.
fn since_start(at: SystemTime) -> Duration {
    at.duration_since(UNIX_EPOCH).unwrap_or_default()
}

pub(crate) fn whole_seconds(at: SystemTime) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(since_start(at).as_secs())
}

pub(crate) fn written(at: SystemTime, format: &[BorrowedFormatItem<'_>]) -> String {
    let millis = i128::try_from(since_start(at).as_millis()).unwrap_or(i128::MAX);
    OffsetDateTime::from_unix_timestamp_nanos(millis.saturating_mul(1_000_000))
        .ok()
        .and_then(|at| at.format(format).ok())
        // After the year 9999.
        .unwrap_or_else(|| written(UNIX_EPOCH, format))
}

pub(crate) fn time_of(text: &str, format: &[BorrowedFormatItem<'_>]) -> Option<SystemTime> {
    system_time(PrimitiveDateTime::parse(text, format).ok()?.assume_utc())
}

fn is_made_up(at: SystemTime, now: SystemTime) -> bool {
    at > now + Duration::from_secs(24 * 60 * 60)
}

/// For throwing away what is at the end: `kept` is newest first.
pub(crate) fn made_up_last<T>(kept: &mut [T], now: SystemTime, at: impl Fn(&T) -> SystemTime) {
    kept.sort_by_key(|one| is_made_up(at(one), now));
}

/// `now`, or right after the newest of `kept`, so that two in one moment stay in order. One from days ahead doesn't count: a
/// clock was wrong, or somebody made it up.
pub(crate) fn after(kept: impl Iterator<Item = SystemTime>, now: SystemTime) -> SystemTime {
    kept.filter(|at| !is_made_up(*at, now))
        .map(|at| at + Duration::from_millis(1))
        .fold(now, SystemTime::max)
}

fn system_time(at: OffsetDateTime) -> Option<SystemTime> {
    let millis = u64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()?;
    Some(UNIX_EPOCH + Duration::from_millis(millis))
}

pub(crate) mod seconds {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(at: &SystemTime, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&written(*at, SECONDS))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<SystemTime, D::Error> {
        let text = String::deserialize(from)?;
        OffsetDateTime::parse(&text, &Rfc3339)
            .ok()
            .and_then(system_time)
            .ok_or_else(|| D::Error::custom("not a date"))
    }
}

pub(crate) mod maybe_seconds {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize, Deserialize)]
    struct At(#[serde(with = "seconds")] SystemTime);

    pub fn serialize<S: Serializer>(at: &Option<SystemTime>, to: S) -> Result<S::Ok, S::Error> {
        at.map(At).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<SystemTime>, D::Error> {
        Ok(Option::<At>::deserialize(from)?.map(|at| at.0))
    }
}
