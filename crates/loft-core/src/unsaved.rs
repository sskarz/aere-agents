// Added for Aere Agents.
//! What the person changed in a design or a document while it couldn't be
//! saved: their disk or the store is full, or the store doesn't work. It lies
//! in `<private>/unsaved` until it can be, one file for each artifact. The next
//! page of that artifact shows it, and the engine tries again as it starts and
//! as it stops.

use crate::{Core, lock};
use aere_artifacts::{Drawn, Drew, Look, Problem};
use loft_store::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// One change, or several that were made one on the other.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Unsaved {
    pub(crate) drawn: Drawn,
    pub(crate) steps: i64,
    /// The `design.json`, or the document's text, that they were made on.
    pub(crate) base: Option<Vec<u8>>,
    pub(crate) shown: Option<(u32, u32)>,
}

impl Unsaved {
    /// With `next`, which was made on it.
    pub(crate) fn then(&mut self, next: Self) {
        self.drawn.design = next.drawn.design;
        self.drawn.files.extend(next.drawn.files);
        self.steps += next.steps;
    }
}

/// It in its file. (All of it is text.)
#[derive(Serialize, Deserialize)]
struct Written {
    design: String,
    files: BTreeMap<String, Option<String>>,
    steps: i64,
    base: Option<String>,
    shown: Option<(u32, u32)>,
}

fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

impl From<&Unsaved> for Written {
    fn from(it: &Unsaved) -> Self {
        let files = it.drawn.files.iter();
        Self {
            design: text(&it.drawn.design),
            files: files
                .map(|(name, page)| (name.clone(), page.as_deref().map(text)))
                .collect(),
            steps: it.steps,
            base: it.base.as_deref().map(text),
            shown: it.shown,
        }
    }
}

impl From<Written> for Unsaved {
    fn from(it: Written) -> Self {
        let files = it.files.into_iter();
        Self {
            drawn: Drawn {
                design: it.design.into_bytes(),
                files: files
                    .map(|(name, page)| (name, page.map(String::into_bytes)))
                    .collect(),
            },
            steps: it.steps,
            base: it.base.map(String::into_bytes),
            shown: it.shown,
        }
    }
}

/// What no file could take either, for as long as the engine runs.
pub(crate) type Aside = Mutex<HashMap<Uuid, Vec<Unsaved>>>;

impl Core {
    fn unsaved_dir(&self) -> Option<PathBuf> {
        let paths = self.opts().paths.as_ref()?;
        Some(paths.private_dir().join("unsaved"))
    }

    fn unsaved_file(&self, artifact: Uuid) -> Option<PathBuf> {
        Some(self.unsaved_dir()?.join(format!("{artifact}.json")))
    }

    /// Saves it, on top of whatever others saved since.
    pub(crate) async fn draws(&self, id: Uuid, change: Arc<Unsaved>) -> Result<Drew, Problem> {
        self.on_shelf(move |all| {
            let base = change.base.as_deref();
            all.draw(
                id,
                &change.drawn,
                change.steps,
                base,
                change.shown,
                now_ms(),
            )
        })
        .await
    }

    /// In the place of what was put aside of that artifact before.
    pub(crate) async fn puts_aside(&self, artifact: Uuid, changes: Vec<Unsaved>) {
        let file = self.unsaved_file(artifact);
        let kept = tokio::task::spawn_blocking(move || {
            let written: Vec<Written> = changes.iter().map(Written::from).collect();
            let kept = file.is_some_and(|file| {
                let kept = (file.parent().map_or(Ok(()), std::fs::create_dir_all))
                    .and_then(|()| Ok(serde_json::to_vec(&written)?))
                    .and_then(|data| loft_config::replace_private(&file, &data));
                if let Err(err) = &kept {
                    tracing::warn!(%err, "what the person changed is only in memory");
                }
                kept.is_ok()
            });
            (!kept).then_some(changes)
        });
        let kept = kept.await;
        let mut aside = lock(&self.shelf.aside);
        match kept {
            Ok(Some(changes)) => aside.insert(artifact, changes),
            _ => aside.remove(&artifact),
        };
    }

    /// What was put aside of it, oldest first. It stays there.
    pub(crate) async fn unsaved_of(&self, artifact: Uuid) -> Vec<Unsaved> {
        if let Some(changes) = lock(&self.shelf.aside).get(&artifact) {
            return changes.clone();
        }
        let Some(file) = self.unsaved_file(artifact) else {
            return Vec::new();
        };
        let read = tokio::task::spawn_blocking(move || {
            let data = std::fs::read(&file).ok()?;
            let written = serde_json::from_slice::<Vec<Written>>(&data);
            // (No word of it: it is the person's.)
            let written = written.map_err(|_| tracing::warn!("a change that was kept isn't whole"));
            Some(written.ok()?.into_iter().map(Unsaved::from).collect())
        });
        read.await.ok().flatten().unwrap_or_default()
    }

    /// It is saved, or its artifact is gone.
    pub(crate) async fn forgets_aside(&self, artifact: Uuid) {
        lock(&self.shelf.aside).remove(&artifact);
        if let Some(file) = self.unsaved_file(artifact) {
            let gone = tokio::fs::remove_file(&file).await;
            if let Err(err) = gone.or_else(|err| match err.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(err),
            }) {
                tracing::warn!(%err, "a change that is saved stays aside too");
            }
        }
    }

    /// Tries once more to save all that is aside and that nobody has open.
    pub(crate) async fn saves_aside(&self) {
        let mut ids: Vec<Uuid> = lock(&self.shelf.aside).keys().copied().collect();
        if let Some(dir) = self.unsaved_dir()
            && let Ok(files) = std::fs::read_dir(dir)
        {
            let files = files.flatten().map(|file| file.path());
            let files = files.filter(|file| file.extension().is_some_and(|end| end == "json"));
            ids.extend(files.filter_map(|file| Uuid::parse_str(file.file_stem()?.to_str()?).ok()));
        }
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            if self.canvas_of(id).is_none() {
                self.saves_one(id).await;
            }
        }
    }

    async fn saves_one(&self, id: Uuid) {
        match self.on_shelf(move |all| all.look(id)).await {
            Ok(Look::Here(_)) => {}
            Ok(Look::Gone) => return self.forgets_aside(id).await,
            Err(_) => return,
        }
        let mut left = Vec::new();
        let mut place = None;
        let changes = self.unsaved_of(id).await;
        if changes.is_empty() {
            return;
        }
        let before = changes.len();
        for change in changes {
            let change = Arc::new(change);
            match self.draws(id, change.clone()).await {
                Ok(drew) => place = Some(drew.saved.artifact().place),
                Err(why) => {
                    tracing::debug!(%why, "what the person changed isn't saved yet");
                    left.push(Arc::unwrap_or_clone(change));
                }
            }
        }
        if left.is_empty() {
            self.forgets_aside(id).await;
        } else if left.len() < before {
            self.puts_aside(id, left).await;
        }
        if let Some(place) = place {
            self.ends_sitting(id).await;
            if let Ok(project) = self.project_of_place(place) {
                self.artifact_changed(&project.id, id);
            }
        }
    }

    /// What the person changes next is a new version.
    pub(crate) async fn ends_sitting(&self, id: Uuid) {
        let ended = self.on_shelf(move |all| {
            all.end_sitting(id);
            Ok(())
        });
        if let Err(why) = ended.await {
            tracing::debug!(%why, "a design's sitting goes on");
        }
    }
}
