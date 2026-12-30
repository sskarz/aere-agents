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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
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

/// Of what goes to `<home>/kept`.
fn name_of(artifact: Uuid) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let nth = NEXT.fetch_add(1, Ordering::Relaxed);
    let its = artifact.simple().to_string();
    format!("{}-{}-{nth}", &its[..8], now_ms())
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

/// Whether it may be saved later. What the store refuses for what it is, it
/// always will; that it is full may pass.
pub(crate) fn is_worth_it(why: &Problem) -> bool {
    matches!(why, Problem::Failed(_)) || aere_artifacts::is_full(why.words())
}

/// The document's text, or the design with the pages that changed. Several that
/// weren't made one on the other have a folder each: "change 1", "change 2" …
fn writes_out(folder: &Path, is_doc: bool, changes: &[Unsaved]) -> std::io::Result<()> {
    let text = match is_doc {
        true => "doc.md",
        false => aere_artifacts::DESIGN_FILE,
    };
    for (nth, change) in changes.iter().enumerate() {
        let folder = match changes.len() {
            1 => folder.to_owned(),
            _ => folder.join(format!("change {}", nth + 1)),
        };
        let pages = change.drawn.files.iter();
        let pages = pages.filter(|(page, _)| aere_artifacts::is_page(page));
        let pages = pages.filter_map(|(page, data)| Some((&**page, data.as_ref()?)));
        for (name, data) in pages.chain([(text, &change.drawn.design)]) {
            let file = folder.join(name);
            std::fs::create_dir_all(file.parent().unwrap_or(&folder))?;
            loft_config::replace_private(&file, data)?;
        }
    }
    Ok(())
}

/// What `file` has. That it can't be read may pass: it is tried for a moment.
fn reads(file: &Path) -> std::io::Result<Vec<Unsaved>> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let mut tries = 0;
    let data = loop {
        match std::fs::read(file) {
            Ok(data) => break data,
            Err(err) if matches!(err.kind(), NotFound | NotADirectory) => return Ok(Vec::new()),
            Err(err) if tries == 4 => return Err(err),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    };
    let written: Vec<Written> = serde_json::from_slice(&data)?;
    Ok(written.into_iter().map(Unsaved::from).collect())
}

/// `file` can't be read. It goes where the person finds it, so that nothing is
/// written over it. (Beside itself, where a full disk has no room for a folder.)
fn sets_apart(file: &Path, kept: Option<PathBuf>, artifact: Uuid) -> PathBuf {
    let name = name_of(artifact);
    let kept = kept.map(|kept| kept.join(format!("{name}.json")));
    let beside = file.with_file_name(format!("{name}.unread"));
    for to in kept.into_iter().chain([beside]) {
        let made = to.parent().map_or(Ok(()), std::fs::create_dir_all);
        if made.and_then(|()| std::fs::rename(file, &to)).is_ok() {
            return to;
        }
    }
    file.to_owned()
}

/// What no file could take either, for as long as the engine runs. It is all
/// there is of that artifact: what its file has is older.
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

    /// Held by whoever saves what the person changed of that artifact, or looks
    /// what is aside: a page that opens, one that closes, and the one who tries
    /// again with nobody looking come at the same time.
    pub(crate) async fn saves_alone(&self, artifact: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
        let its = {
            let mut all = lock(&self.shelf.saves);
            all.retain(|_, its| Arc::strong_count(its) > 1);
            all.entry(artifact).or_default().clone()
        };
        its.lock_owned().await
    }

    /// What was put aside of it, oldest first. It stays there.
    pub(crate) async fn unsaved_of(&self, artifact: Uuid) -> Vec<Unsaved> {
        if let Some(changes) = lock(&self.shelf.aside).get(&artifact) {
            return changes.clone();
        }
        let Some(file) = self.unsaved_file(artifact) else {
            return Vec::new();
        };
        let kept = self.opts().paths.as_ref().map(|paths| paths.kept_dir());
        let read = tokio::task::spawn_blocking(move || match reads(&file) {
            Ok(changes) => (changes, None),
            Err(why) => {
                // (No word of it in the log: it is the person's.)
                tracing::warn!(kind = ?why.kind(), "what the person changed can't be read");
                (Vec::new(), Some(sets_apart(&file, kept, artifact)))
            }
        });
        let (changes, unread) = read.await.unwrap_or_default();
        if let Some(file) = unread {
            let file = file.display();
            let text = format!(
                "Something you changed couldn’t be saved, and Aere can’t read it any more. It is in {file}."
            );
            self.say_settled(None, Some((text, true)));
        }
        changes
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
            let folder = kept.join(name_of(artifact));
            let written = writes_out(&folder, it.kind == aere_artifacts::Kind::Doc, &changes);
            if written.is_err() {
                // (Nobody takes a part of it for all.)
                let _ = std::fs::remove_dir_all(&folder);
            }
            written.map(|()| folder)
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
            is_worth_it |= self.saves_one(id).await;
        }
        is_worth_it
    }

    async fn saves_one(&self, id: Uuid) -> bool {
        let _alone = self.saves_alone(id).await;
        // (Who has it open tries by themselves.)
        if self.canvas_of(id).is_some() {
            return false;
        }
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
            // (One after the other: an older one never comes after a newer.)
            if is_worth_it {
                left.push(change);
                continue;
            }
            let change = Arc::new(change);
            match self.draws(id, change.clone()).await {
                Ok(drew) => place = Some(drew.saved.artifact().place),
                Err(why) => {
                    tracing::debug!(%why, "what the person changed isn't saved yet");
                    is_worth_it = crate::unsaved::is_worth_it(&why);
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
