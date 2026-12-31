// Added for Aere Agents.
//! What agents made and remember, as far as the person's iPhone shows it
//! (`crates/aere-door`). It gets each file as a view on this computer does,
//! made safe, and shows it under the same rules. What it changes goes through
//! [`Core::handle_device`].

use crate::project_artifacts::{for_person, info, kind_of};
use crate::{Core, CoreResult};
use aere_artifacts::{Kind, Look, Origin, VIEW_FILE, limits};
use loft_protocol::{ArtifactInfo, ArtifactKind, ErrorCode, ProjectId, Response};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// One of them, with the versions that are kept, the newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceArtifact {
    pub project: ProjectId,
    pub title: String,
    pub kind: ArtifactKind,
    pub versions: Vec<DeviceVersion>,
    /// Its newest version is one file.
    pub is_alone: bool,
    pub picture: Option<Vec<u8>>,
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
            Ok(Some((artifact, versions, files, all.picture(id)?)))
        });
        let Some((artifact, versions, files, picture)) = found.await.map_err(for_person)? else {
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
        let versions = versions.into_iter().rev().map(|one| DeviceVersion {
            version: one.version,
            by: one.made_by,
            note: one.note,
            at_ms: one.created_ms,
            view: match artifact.kind {
                Kind::Page => one.entry.clone(),
                _ => VIEW_FILE.to_owned(),
            },
            entry: one.entry,
        });
        Ok(Some(DeviceArtifact {
            project,
            versions: versions.collect(),
            title: artifact.title,
            kind: kind_of(artifact.kind),
            is_alone: files == 1,
            picture,
        }))
    }

    /// The type and the bytes of a file of one version. `None`: there is none
    /// by that name.
    pub async fn device_artifact_file(
        &self,
        id: Uuid,
        version: u32,
        file: String,
    ) -> CoreResult<Option<(String, Arc<[u8]>)>> {
        if file.len() > limits::NAME_BYTES {
            return Ok(None);
        }
        let served = self.on_shelf(move |all| {
            let Some(shown) = all.show(id, version, Origin::Scheme)? else {
                return Ok(None);
            };
            let served = all.served(&shown, &file)?;
            Ok(served.map(|(mime, data)| (mime.to_owned(), Arc::from(data))))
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
}
