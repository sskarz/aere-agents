// Added for Aere Agents.
//! What agents made and remember, as far as the person's iPhone shows it
//! (`crates/aere-door`). It gets each file as a view on this computer does,
//! made safe, and shows it under the same rules. What it changes goes through
//! [`Core::handle_device`].

use crate::project_artifacts::{for_person, info, kind_of};
use crate::{Core, CoreResult, lock};
use aere_artifacts::{Comment, CommentState, Kind, Look, Maker, Origin, VIEW_FILE, limits};
use aere_wire::{DesignComment, Id as WireId};
use loft_protocol::{
    ArtifactChangeId, ArtifactId, ArtifactInfo, ArtifactKind, ErrorBody, ErrorCode, ProjectId,
    Response, ThreadId,
};
use loft_store::now_ms;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most a phone's change of a design or document may carry.
const MAX_CHANGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_CHANGE_FILES: usize = 200;

/// What a version is, as a phone knows it changes when the version is written again.
pub(crate) fn version_stamp(id: Uuid, version: u32, saves: u32) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{id}:{version}:{saves}").as_bytes())
    )
}

/// One of them, with the versions that are kept, the newest first.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceArtifact {
    pub project: ProjectId,
    pub title: String,
    pub kind: ArtifactKind,
    pub versions: Vec<DeviceVersion>,
    /// Its newest version is one file.
    pub is_alone: bool,
    pub picture: Option<Vec<u8>>,
    /// Of the newest version.
    pub stamp: String,
    /// The phone change of a design or a document that made the newest version what it is, where nothing else did.
    pub change: Option<WireId>,
    /// A design's or slides' comments that aren't resolved.
    pub comments: Vec<DesignComment>,
    /// A design's agent is drawing it in the turn that runs.
    pub is_working: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceVersion {
    pub version: u32,
    pub by: String,
    pub note: String,
    pub at_ms: i64,
    /// The agent's own file.
    pub entry: String,
    /// The one that shows it.
    pub view: String,
    /// Of this version.
    pub stamp: String,
}

impl Core {
    /// What was made in a project, the newest change first, and whether there
    /// is a small picture of it.
    pub async fn device_artifacts(
        &self,
        project: &ProjectId,
    ) -> CoreResult<Vec<(ArtifactInfo, bool)>> {
        let of = self.project(project)?;
        let place = self.place_of(&of)?;
        let listed = self.on_shelf(move |all| {
            let pictured = all.pictured(place)?;
            Ok((all.list(Some(place))?, pictured, all.sizes(Some(place))?))
        });
        let (list, pictured, sizes) = listed.await.map_err(for_person)?;
        let pictured: HashSet<_> = pictured.into_iter().collect();
        let list = list.into_iter().map(|one| {
            let has_picture = pictured.contains(&one.id);
            (info(one, of.id.clone(), &sizes), has_picture)
        });
        Ok(list.collect())
    }

    /// `None`: the person deleted it, or there never was one.
    pub async fn device_artifact(&self, id: Uuid) -> CoreResult<Option<DeviceArtifact>> {
        let found = self.on_shelf(move |all| {
            let Look::Here(artifact) = all.look(id)? else {
                return Ok(None);
            };
            let versions = all.versions(id)?;
            let files = all.files(id, artifact.latest)?.len();
            let picture = all.picture(id)?;
            let comments = if artifact.kind.is_design() {
                let list = all.comments(id)?;
                list.into_iter().filter_map(device_comment).collect()
            } else {
                Vec::new()
            };
            Ok(Some((artifact, versions, files, picture, comments)))
        });
        let Some((artifact, versions, files, picture, comments)) =
            found.await.map_err(for_person)?
        else {
            return Ok(None);
        };
        let project = match self.project_of_place(artifact.place) {
            Ok(project) => project.id,
            // It is being removed.
            Err(err) if err.code == ErrorCode::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let picture = match picture {
            Some((png, _)) => self.light_picture(png).await,
            None => None,
        };
        let stamp = version_stamp(artifact.id, artifact.latest, artifact.saves);
        let change = lock(&self.shelf.device_changes)
            .get(&artifact.id)
            .filter(|(of, _)| *of == stamp)
            .map(|(_, change)| WireId::from(*change));
        let is_working = if artifact.kind.is_design() {
            let chat = ThreadId(artifact.chat.to_string());
            let turn = self.busy_turn(&chat);
            let agent = self.load_thread(&chat).ok().map(|chat| chat.harness);
            match turn {
                Some(turn_ms) => {
                    let drawn = artifact.clone();
                    let maker = Maker {
                        place: artifact.place,
                        chat: artifact.chat,
                        label: artifact.made_by.clone(),
                        agent: agent.map_or_else(|| artifact.agent.clone(), |agent| agent.0),
                        earlier: Vec::new(),
                        turn_ms: Some(turn_ms),
                    };
                    self.on_shelf(move |all| Ok(all.is_drawn_by(&drawn, &maker)))
                        .await
                        .unwrap_or(false)
                }
                None => false,
            }
        } else {
            false
        };
        let versions = versions.into_iter().rev().map(|one| DeviceVersion {
            version: one.version,
            by: one.made_by,
            note: one.note,
            at_ms: one.created_ms,
            view: match artifact.kind {
                Kind::Page => one.entry.clone(),
                _ => VIEW_FILE.to_owned(),
            },
            stamp: version_stamp(artifact.id, one.version, one.saves),
            entry: one.entry,
        });
        Ok(Some(DeviceArtifact {
            project,
            versions: versions.collect(),
            title: artifact.title,
            kind: kind_of(artifact.kind),
            is_alone: files == 1,
            picture,
            stamp,
            change,
            comments,
            is_working,
        }))
    }

    /// The type, the bytes and the stamp of a file of one version. `None`: there is none
    /// by that name.
    pub async fn device_artifact_file(
        &self,
        id: Uuid,
        version: u32,
        file: String,
    ) -> CoreResult<Option<(String, Arc<[u8]>, String)>> {
        if file.len() > limits::NAME_BYTES {
            return Ok(None);
        }
        let served = self.on_shelf(move |all| {
            let Some(shown) = all.show(id, version, Origin::Scheme)? else {
                return Ok(None);
            };
            let Some(stamp) = all
                .versions(id)?
                .into_iter()
                .find(|one| one.version == version)
                .map(|one| version_stamp(id, one.version, one.saves))
            else {
                return Ok(None);
            };
            let served = all.served(&shown, &file)?;
            Ok(served.map(|(mime, data)| (mime.to_owned(), Arc::from(data), stamp)))
        });
        served.await.map_err(for_person)
    }

    /// A bounded slice of one file of one version (`from..from+max_len`), returning
    /// `(mime, total_bytes, chunk, stamp)` without materializing large media blobs whole.
    pub async fn device_artifact_part(
        &self,
        id: Uuid,
        version: u32,
        file: String,
        from: u64,
        max_len: usize,
    ) -> CoreResult<Option<(String, u64, Arc<[u8]>, String)>> {
        if file.len() > limits::NAME_BYTES {
            return Ok(None);
        }
        let served = self.on_shelf(move |all| {
            let Some(shown) = all.show(id, version, Origin::Scheme)? else {
                return Ok(None);
            };
            let Some(stamp) = all
                .versions(id)?
                .into_iter()
                .find(|one| one.version == version)
                .map(|one| version_stamp(id, one.version, one.saves))
            else {
                return Ok(None);
            };
            let part = all.served_part(&shown, &file, from, max_len)?;
            Ok(part.map(|part| {
                (
                    part.mime.to_owned(),
                    part.total,
                    Arc::from(part.data),
                    stamp,
                )
            }))
        });
        served.await.map_err(for_person)
    }

    /// Whether chats outside projects remember across chats.
    pub fn chats_remember(&self) -> bool {
        self.config().threads.remember_chats
    }

    pub fn set_chats_remember(&self, on: bool) -> CoreResult<Response> {
        self.change_setting("threads.remember_chats", &Value::Bool(on))
    }

    /// The project of the chats outside projects, made if there is none yet.
    pub fn chats_place(&self) -> CoreResult<ProjectId> {
        self.chats_project().map(|project| project.id)
    }

    /// A phone changes a design, slides or a document where it is shown. `on`: the stamp of the version its
    /// canvas showed; `base`: the design.json or text it was made on. Saved as the person's own version, merged
    /// with what is there now (`aere_artifacts::Artifacts::draw`).
    #[allow(
        clippy::too_many_arguments,
        reason = "a change keeps its fields explicit"
    )]
    pub(crate) async fn draw_device_artifact(
        self: &Arc<Self>,
        id: &ArtifactId,
        change_id: &ArtifactChangeId,
        design: String,
        files: BTreeMap<String, String>,
        gone: Vec<String>,
        steps: i64,
        base: Option<String>,
        on: String,
    ) -> CoreResult<Response> {
        let uid = crate::project_artifacts::uuid(id.as_str())?;
        let change = Uuid::parse_str(change_id.as_str())
            .map_err(|_| ErrorBody::new(ErrorCode::BadRequest, "not an id"))?;
        let files_bytes = files
            .values()
            .try_fold(0usize, |sum, value| sum.checked_add(value.len()));
        let bytes = files_bytes.and_then(|files| {
            design
                .len()
                .checked_add(base.as_ref().map_or(0, String::len))
                .and_then(|total| total.checked_add(files))
        });
        if bytes.is_none_or(|bytes| bytes > MAX_CHANGE_BYTES)
            || files.len() > MAX_CHANGE_FILES
            || gone.len() > MAX_CHANGE_FILES
        {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "That change is too large to save.",
            ));
        }
        // A canvas open here saves what it has first; then this change alone saves.
        self.settles_canvas(uid).await;
        let _alone = self.saves_alone(uid).await;
        if lock(&self.shelf.device_changes)
            .get(&uid)
            .is_some_and(|(_, last)| *last == change)
        {
            return Ok(Response::Ok);
        }
        let mut pages = BTreeMap::new();
        for (name, page) in files {
            if aere_artifacts::is_page(&name) {
                pages.insert(name, Some(page.into_bytes()));
            }
        }
        for name in gone {
            if aere_artifacts::is_page(&name) {
                pages.insert(name, None);
            }
        }
        let drawn = aere_artifacts::Drawn {
            design: design.into_bytes(),
            files: pages,
        };
        let base = base.map(String::into_bytes);
        let steps = steps.clamp(-1_000, 1_000);
        let saved = self
            .on_shelf(move |all| {
                let shows = all.shows(uid)?;
                let stamp = version_stamp(uid, shows.0, shows.1);
                let shown = (on == stamp).then_some(shows);
                all.draw(uid, &drawn, steps, base.as_deref(), shown, now_ms())
            })
            .await
            .map_err(for_person)?;
        let place = saved.saved.artifact().place;
        let stamp = version_stamp(uid, saved.shows.0, saved.shows.1);
        {
            let mut changes = lock(&self.shelf.device_changes);
            if saved.is_alone {
                changes.insert(uid, (stamp, change));
            } else {
                changes.remove(&uid);
            }
        }
        if let Ok(project) = self.project_of_place(place) {
            self.artifact_changed(&project.id, uid);
        }
        Ok(Response::Ok)
    }
}

/// A design comment as the phone takes it (`RemoteDesignComment`).
fn device_comment(comment: Comment) -> Option<DesignComment> {
    let place = comment.anchor.design()?;
    let state = match (&comment.state, &place.answer) {
        (CommentState::Unsent, _) => "open",
        (CommentState::Sent { .. } | CommentState::Done, None) => "sent",
        (CommentState::Sent { .. } | CommentState::Done, Some(_)) => "answered",
    };
    Some(DesignComment {
        id: WireId::from(comment.id),
        number: i64::from(place.number.max(1)),
        state: state.to_owned(),
        text: comment.body,
        frame: place.part.frame.clone(),
        selector: (!place.part.selector.is_empty()).then_some(place.part.selector.clone()),
        at: place.at,
        on: place.on,
        answer: place.answer.clone(),
        by: place
            .answer
            .as_ref()
            .map(|_| place.by.clone())
            .filter(|by| !by.is_empty()),
        problem: place.problem.clone(),
    })
}
