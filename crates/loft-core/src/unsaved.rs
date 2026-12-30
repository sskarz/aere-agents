// Added for Aere Agents.
//! What the person changed in a design or a document while it couldn't be
//! saved: their disk or the store is full, or the store doesn't work. It lies
//! in `<private>/unsaved` until it can be, one file for each artifact. The next
//! page of that artifact shows it, and the engine tries again until it can.

use crate::{Core, lock};
use aere_artifacts::{Drawn, Drew, Look, Problem};
use loft_store::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

/// How soon it is tried again for what nobody has open, the longest between two
/// tries, and how long the engine waits for it as it stops.
const AGAIN: Duration = Duration::from_secs(5);
const AGAIN_WITHIN: Duration = Duration::from_secs(60);
const AT_LAST: Duration = Duration::from_secs(5);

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

    /// Deleted, and not only until the person takes that back.
    async fn is_gone(&self, artifact: Uuid) -> bool {
        let there = self.on_shelf(move |all| all.look(artifact)).await;
        matches!(there, Ok(Look::Gone)) && !lock(&self.shelf.leaving).contains_key(&artifact)
    }

    /// In the place of what was put aside of that artifact before.
    pub(crate) async fn puts_aside(&self, artifact: Uuid, changes: Vec<Unsaved>) {
        if self.is_gone(artifact).await {
            return self.forgets_aside(artifact).await;
        }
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
            let written = match std::fs::read(&file) {
                Ok(data) => serde_json::from_slice::<Vec<Written>>(&data).map_err(Into::into),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
                Err(err) => Err(err),
            };
            match written {
                Ok(written) => Some(written.into_iter().map(Unsaved::from).collect()),
                Err(err) => {
                    // (Its kind alone: what it says is the person's. The next
                    // that is kept doesn't go in its place.)
                    tracing::warn!(kind = ?err.kind(), "a change that was kept can't be read");
                    let _ = std::fs::rename(&file, file.with_extension("unread"));
                    None
                }
            }
        });
        read.await.ok().flatten().unwrap_or_default()
    }

    /// It is saved, or its artifact is gone.
    pub(crate) async fn forgets_aside(&self, artifact: Uuid) {
        lock(&self.shelf.aside).remove(&artifact);
        if let Some(file) = self.unsaved_file(artifact) {
            let _ = tokio::fs::remove_file(file.with_extension("unread")).await;
            let gone = tokio::fs::remove_file(&file).await;
            if let Err(err) = gone.or_else(|err| match err.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(err),
            }) {
                tracing::warn!(%err, "a change that is saved stays aside too");
            }
        }
    }

    /// Into a folder that the person can open: the document's text, or the
    /// design with the pages that changed. `None`: that didn't work, and it
    /// stays where it is.
    pub(crate) async fn gives_up(&self, artifact: Uuid, changes: &[Unsaved]) -> Option<PathBuf> {
        let kept = self.opts().paths.as_ref()?.kept_dir();
        let Ok(Look::Here(it)) = self.on_shelf(move |all| all.look(artifact)).await else {
            return None;
        };
        let changes = changes.to_vec();
        let written = tokio::task::spawn_blocking(move || {
            let name = format!("{}-{}", &artifact.simple().to_string()[..8], now_ms());
            let folder = kept.join(name);
            std::fs::create_dir_all(&folder)?;
            // (The last one of each: it was made on those before.)
            for change in &changes {
                let text = if it.kind == aere_artifacts::Kind::Doc {
                    "doc.md"
                } else {
                    aere_artifacts::DESIGN_FILE
                };
                loft_config::replace_private(&folder.join(text), &change.drawn.design)?;
                for (page, data) in &change.drawn.files {
                    if let Some(data) = data.as_ref().filter(|_| aere_artifacts::is_page(page)) {
                        loft_config::replace_private(&folder.join(page), data)?;
                    }
                }
            }
            std::io::Result::Ok(folder)
        });
        match written.await.ok()? {
            Ok(folder) => {
                self.forgets_aside(artifact).await;
                Some(folder)
            }
            Err(err) => {
                tracing::warn!(kind = ?err.kind(), "what is refused stays aside");
                None
            }
        }
    }

    /// As the engine starts: what the one before couldn't save.
    pub(crate) fn takes_up_aside(self: &Arc<Self>) {
        let Some(dir) = self.unsaved_dir() else {
            return;
        };
        let core = self.clone();
        tokio::task::spawn_blocking(move || {
            let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
            let mut is_any = false;
            for file in files {
                is_any = true;
                // (An engine was ended while it wrote one.)
                let name = file.file_name();
                let own = format!(".{}.tmp", std::process::id());
                if let Some(name) = name.to_str()
                    && name.ends_with(".tmp")
                    && !name.ends_with(&own)
                {
                    let _ = std::fs::remove_file(file.path());
                }
            }
            if is_any {
                core.tries_aside();
            }
        });
    }

    /// Tries to save what is aside until nothing is that may be saved later.
    /// Where nothing is aside, nobody tries.
    pub(crate) fn tries_aside(self: &Arc<Self>) {
        if self.shelf.is_trying.swap(true, Ordering::Relaxed) {
            return;
        }
        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut again = AGAIN;
            loop {
                {
                    let Some(core) = core.upgrade() else {
                        return;
                    };
                    // (Whoever comes while it looks starts another.)
                    core.shelf.is_trying.store(false, Ordering::Relaxed);
                    if !core.saves_aside().await
                        || core.shelf.is_trying.swap(true, Ordering::Relaxed)
                    {
                        return;
                    }
                }
                tokio::time::sleep(again).await;
                again = (again * 2).min(AGAIN_WITHIN);
            }
        });
    }

    /// The engine stops.
    pub(crate) async fn saves_aside_at_last(&self) {
        if (tokio::time::timeout(AT_LAST, self.saves_aside()).await).is_err() {
            tracing::warn!("what the person changed may not all be kept");
        }
    }

    /// Tries once more to save all that is aside and that nobody has open.
    /// Whether trying again later may help.
    pub(crate) async fn saves_aside(&self) -> bool {
        let mut ids: Vec<Uuid> = lock(&self.shelf.aside).keys().copied().collect();
        if let Some(dir) = self.unsaved_dir() {
            let files = tokio::task::spawn_blocking(move || {
                let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
                let files = files.map(|file| file.path());
                let files = files.filter(|file| file.extension().is_some_and(|end| end == "json"));
                let ids =
                    files.filter_map(|file| Uuid::parse_str(file.file_stem()?.to_str()?).ok());
                ids.collect::<Vec<_>>()
            });
            ids.extend(files.await.unwrap_or_default());
        }
        ids.sort_unstable();
        ids.dedup();
        let mut is_worth_it = false;
        for id in ids {
            // (Who has it open tries by themselves.)
            if self.canvas_of(id).is_none() {
                is_worth_it |= self.saves_one(id).await;
            }
        }
        is_worth_it
    }

    async fn saves_one(&self, id: Uuid) -> bool {
        match self.on_shelf(move |all| all.look(id)).await {
            Ok(Look::Here(_)) => {}
            Ok(Look::Gone) => {
                // (The person may take a deletion back.)
                let is_gone = self.is_gone(id).await;
                if is_gone {
                    self.forgets_aside(id).await;
                }
                return !is_gone;
            }
            Err(_) => return true,
        }
        let is_in_memory = lock(&self.shelf.aside).contains_key(&id);
        let changes = self.unsaved_of(id).await;
        if changes.is_empty() {
            return false;
        }
        let (mut left, mut place, mut is_worth_it) = (Vec::new(), None, false);
        let before = changes.len();
        for change in changes {
            let change = Arc::new(change);
            match self.draws(id, change.clone()).await {
                Ok(drew) => place = Some(drew.saved.artifact().place),
                Err(why) => {
                    tracing::debug!(%why, "what the person changed isn't saved yet");
                    is_worth_it |= matches!(why, Problem::Failed(_));
                    left.push(Arc::unwrap_or_clone(change));
                }
            }
        }
        if left.is_empty() {
            self.forgets_aside(id).await;
        } else if left.len() < before || is_in_memory {
            self.puts_aside(id, left).await;
        }
        if let Some(place) = place {
            self.ends_sitting(id).await;
            if let Ok(project) = self.project_of_place(place) {
                self.artifact_changed(&project.id, id);
            }
        }
        is_worth_it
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
