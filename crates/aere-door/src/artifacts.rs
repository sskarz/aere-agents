// Added for Aere Agents.
//! What agents made, for a phone: what one is, the files its view loads, and what the person does with it from there. Only the engine reads
//! them; what is in them is untrusted, and the phone shows it under the same rules as this machine.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use aere_wire::{
    Artifact, ArtifactAsk, ArtifactAskPart, ArtifactEdit, ArtifactItem, ArtifactPart,
    ArtifactState, ArtifactVersion, Bytes, Id, MAX_PART_BYTES,
};
use loft_protocol::{ArtifactId, ArtifactKind, ErrorBody, ErrorCode, ProjectId, Request};
use uuid::Uuid;

use crate::chat::wire_id;
use crate::engine::{Engine, MadeThing, ServedFile};
use crate::jobs::{CANT_DO, Problem};
use crate::text::one_line;

const DELETED: &str = "That artifact was deleted.";
const MAX_TITLE: usize = 80;
/// Of a file in it.
const MAX_NAME_BYTES: usize = 1_024;
/// One is 480 by 300, and the engine gives none that is larger than this.
const MAX_PICTURE_BYTES: usize = 200 * 1_024;
/// Files that a phone gets in parts, so that each part is of the same bytes. No single one is larger.
const MAX_SERVED_BYTES: usize = 32 * 1_024 * 1_024;
const SERVED_TIME: Duration = Duration::from_secs(60);

type Key = (Uuid, u32, String);

/// The files that phones are getting right now, the one asked for last at the end.
#[derive(Default)]
pub(crate) struct Served {
    files: VecDeque<(Key, ServedFile, Instant)>,
}

impl Served {
    fn get(&mut self, key: &Key, now: Instant) -> Option<ServedFile> {
        let at = self.files.iter().position(|(this, ..)| this == key)?;
        let (key, file, _) = self.files.remove(at)?;
        self.files.push_back((key, file.clone(), now));
        Some(file)
    }

    fn put(&mut self, key: Key, file: ServedFile, now: Instant) {
        // Two parts were asked for at once.
        self.files.retain(|(this, ..)| *this != key);
        self.files.push_back((key, file, now));
        let bytes = |files: &VecDeque<(Key, ServedFile, Instant)>| {
            files
                .iter()
                .map(|(_, file, _)| file.data.len())
                .sum::<usize>()
        };
        while bytes(&self.files) > MAX_SERVED_BYTES {
            self.files.pop_front();
        }
    }

    pub fn forget(&mut self, artifact: Uuid) {
        self.files.retain(|((of, ..), ..)| *of != artifact);
    }

    pub fn clear(&mut self) {
        self.files.clear();
    }

    pub fn deadline(&self) -> Option<Instant> {
        let oldest = self.files.front();
        oldest.map(|(_, _, used)| *used + SERVED_TIME)
    }

    pub fn drop_old(&mut self, now: Instant) {
        self.files.retain(|(_, _, used)| now < *used + SERVED_TIME);
    }
}

pub(crate) fn lock(served: &Mutex<Served>) -> MutexGuard<'_, Served> {
    served.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One of a phone's list, newest change first as the engine has them.
pub(crate) async fn list(
    engine: &dyn Engine,
    project: ProjectId,
) -> Result<Vec<ArtifactItem>, ErrorBody> {
    let all = engine.artifacts(project).await?.into_iter();
    let items = all.map(|(one, has_picture)| ArtifactItem {
        id: wire_id(one.id.as_str()),
        number: one.handle.trim_start_matches('a').parse().unwrap_or(0),
        title: one.title,
        kind: kind(one.kind).into(),
        version: one.version.into(),
        by: one.by,
        chat: wire_id(one.thread_id.as_str()),
        changed: one.updated_at_ms as f64 / 1_000.0,
        // It is of the newest version, and made once.
        picture: if has_picture { one.version.into() } else { 0 },
    });
    Ok(items.collect())
}

pub(crate) fn kind(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Page => "page",
        ArtifactKind::Design => "design",
        ArtifactKind::Slides => "slides",
        ArtifactKind::Doc => "doc",
        ArtifactKind::Diagram => "diagram",
        ArtifactKind::Image => "image",
    }
}

/// `of`: only one of this project's. `None`: it is known that this phone may see it.
pub(crate) async fn answer(
    engine: Arc<dyn Engine>,
    served: Arc<Mutex<Served>>,
    ask: ArtifactAsk,
    of: Option<ProjectId>,
    now: Instant,
) -> Artifact {
    let id = Uuid::from(ask.artifact);
    let answered = match &ask.part {
        Some(part) => {
            if let Some(of) = of {
                match engine.artifact(id).await {
                    Ok(Some(thing)) if thing.project == of => {}
                    Ok(Some(_)) => return Artifact::new(ArtifactState::Missing),
                    Ok(None) => return Artifact::new(ArtifactState::Gone),
                    Err(_) => return Artifact::new(ArtifactState::Later),
                }
            }
            give(&*engine, &served, id, part, now).await
        }
        None => engine.artifact(id).await.map(|thing| match thing {
            Some(thing) if of.is_none_or(|of| thing.project == of) => what_it_is(thing),
            Some(_) => Artifact::new(ArtifactState::Missing),
            None => Artifact::new(ArtifactState::Gone),
        }),
    };
    answered.unwrap_or_else(|_| Artifact::new(ArtifactState::Later))
}

fn what_it_is(thing: MadeThing) -> Artifact {
    let versions: Vec<_> = thing
        .versions
        .into_iter()
        .map(|one| ArtifactVersion {
            version: one.version.into(),
            by: one.by,
            note: one.note,
            made: one.at_ms as f64 / 1_000.0,
            view: one.view,
            file: one.file,
        })
        .collect();
    let Some(newest) = versions.first() else {
        return Artifact::new(ArtifactState::Missing);
    };
    let small = |picture: &Vec<u8>| picture.len() <= MAX_PICTURE_BYTES;
    Artifact {
        title: Some(thing.title),
        kind: Some(kind(thing.kind).into()),
        version: Some(newest.version),
        view: Some(newest.view.clone()),
        file: Some(newest.file.clone()),
        is_alone: Some(thing.is_alone),
        picture: thing.picture.filter(small).map(Bytes),
        versions: Some(versions),
        ..Artifact::new(ArtifactState::Here)
    }
}

async fn give(
    engine: &dyn Engine,
    served: &Mutex<Served>,
    id: Uuid,
    part: &ArtifactAskPart,
    now: Instant,
) -> Result<Artifact, ErrorBody> {
    let missing = || Ok(Artifact::new(ArtifactState::Missing));
    let (Ok(version), Ok(from)) = (u32::try_from(part.version), usize::try_from(part.from)) else {
        return missing();
    };
    if part.file.len() > MAX_NAME_BYTES {
        return missing();
    }
    let key = (id, version, part.file.clone());
    let known = lock(served).get(&key, now);
    let file = match known {
        Some(file) => file,
        None => match engine.artifact_file(id, version, part.file.clone()).await? {
            Some(file) => {
                // One that goes whole isn't asked for again.
                if file.data.len() > MAX_PART_BYTES {
                    lock(served).put(key, file.clone(), now);
                    // Deleted meanwhile, nobody would take it out again.
                    let there = engine.artifact(id).await;
                    if !matches!(there, Ok(Some(_))) {
                        lock(served).forget(id);
                        there?;
                        return Ok(Artifact::new(ArtifactState::Gone));
                    }
                }
                file
            }
            None if engine.artifact(id).await?.is_none() => {
                return Ok(Artifact::new(ArtifactState::Gone));
            }
            None => return missing(),
        },
    };
    let Some(rest) = file.data.get(from..) else {
        return missing();
    };
    let data = rest[..rest.len().min(MAX_PART_BYTES)].to_vec();
    let part = ArtifactPart {
        from: part.from,
        total: file.data.len() as i64,
        kind: file.mime,
        data: Bytes(data),
    };
    Ok(Artifact {
        part: Some(part),
        ..Artifact::new(ArtifactState::Here)
    })
}

/// Nothing is asked here: the person is somewhere else, so the phone asked them.
pub(crate) async fn edit(
    engine: &dyn Engine,
    project: &ProjectId,
    artifact: Id,
    edit: ArtifactEdit,
) -> Problem {
    let id = Uuid::from(artifact);
    let thing = match engine.artifact(id).await {
        Err(error) => return Some(why(&error)),
        // Deleted here already: that is what was asked.
        Ok(None) if edit == (ArtifactEdit::Delete {}) => return None,
        Ok(thing) => thing.filter(|thing| thing.project == *project),
    };
    let Some(thing) = thing else {
        return Some(DELETED.into());
    };
    let artifact_id = ArtifactId(id.to_string());
    let request = match edit {
        ArtifactEdit::Rename { title } => {
            let title = one_line(&title, MAX_TITLE);
            if title.is_empty() {
                return Some("It needs a name.".into());
            }
            if title == thing.title {
                return None;
            }
            Request::RenameArtifact { artifact_id, title }
        }
        ArtifactEdit::Delete {} => Request::DeleteArtifact { artifact_id },
        ArtifactEdit::MakeLatest { version } => {
            let mut versions = thing.versions.iter().map(|one| one.version);
            if versions.next().map(i64::from) == Some(version) {
                return None;
            }
            let Some(version) = versions.find(|one| i64::from(*one) == version) else {
                return Some("That version isn\u{2019}t kept any more.".into());
            };
            Request::MakeArtifactLatest {
                artifact_id,
                version,
            }
        }
        // [`aere_wire::ArtifactEdit::Duplicate`]
        ArtifactEdit::Duplicate { .. } => return Some(CANT_DO.into()),
    };
    match engine.ask(request).await {
        Ok(_) => None,
        Err(error) => Some(why(&error)),
    }
}

fn why(error: &ErrorBody) -> String {
    match error.code {
        ErrorCode::NotFound => DELETED.into(),
        // The store's own words for the person.
        ErrorCode::Conflict => one_line(&error.message, 300),
        _ => CANT_DO.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_so_many_bytes_are_held_and_only_for_a_minute() {
        let now = Instant::now();
        let file = |bytes: usize| ServedFile {
            mime: "text/plain".into(),
            data: vec![0; bytes].into(),
        };
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let key = |id: Uuid, name: &str| (id, 1, name.to_owned());
        let mut served = Served::default();
        served.put(key(a, "1"), file(20 << 20), now);
        served.put(key(a, "2"), file(10 << 20), now);
        let later = now + Duration::from_secs(30);
        assert!(served.get(&key(a, "1"), later).is_some());
        // The one asked for longest ago makes room.
        served.put(key(b, "3"), file(5 << 20), later);
        assert!(served.get(&key(a, "2"), later).is_none());
        assert!(served.get(&key(a, "1"), later).is_some());
        served.forget(a);
        assert!(served.get(&key(a, "1"), later).is_none());
        assert_eq!(served.deadline(), Some(later + SERVED_TIME));
        served.drop_old(later + SERVED_TIME);
        assert!(served.deadline().is_none());
    }
}
