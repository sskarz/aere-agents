// Added for Aere Agents.
//! The finished things that agents make for the person: `aere-artifacts`
//! keeps them in `<home>/private/artifacts.db`. An agent reaches them with
//! its artifact tools, the person in the app.
//!
//! Who makes one is known from the connection a call came in on. A file or
//! folder that an agent names is read only inside its own working folder and
//! its project's, never in Aere's own folder.

use crate::project_tools::{Done, agent, nonce};
use crate::thread::{Outgoing, ThreadCmd};
use crate::{BusMsg, Core, CoreResult, Way, internal, lock};
use aere_artifacts::{
    Anchor, Artifact, Artifacts, Change, Comment, CommentState, Edit, Folder, Format, Kind, Look,
    Maker, Payload, Place, Problem, Reach, Saved, Update,
};
use aere_tools::answer::artifacts as words;
use aere_tools::{ArtifactKind as ToolKind, Call, Content, Refusal};
use aere_wire::ArtifactCard;
use base64::Engine as _;
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactCommentSent, ArtifactFormat, ArtifactId,
    ArtifactInfo, ArtifactKind, ArtifactVersion, ErrorBody, ErrorCode, Event, HarnessId, ItemBody,
    Project, ProjectId, Response, Thread, ThreadId, ThreadStatus, TurnStatus,
};
use loft_store::now_ms;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

/// The longer side of a picture that an agent looks at.
const SEEN_BY_AGENT: u32 = 1_568;
/// What a picture may take in memory once it is unpacked.
const UNPACKED: u64 = 256 * 1_024 * 1_024;

type Store = Arc<Mutex<Option<Artifacts>>>;

/// The artifacts, opened when they are first asked for.
#[derive(Default)]
pub(crate) struct Shelf {
    store: Store,
    /// Deleted ones that the person can still have back, each with the number
    /// of its deletion.
    leaving: Mutex<HashMap<Uuid, u64>>,
}

/// An agent that calls.
#[derive(Clone)]
struct By {
    maker: Maker,
    /// When its call came, and the turn it runs in.
    began_ms: i64,
    turn_began_ms: Option<i64>,
    reads: Folders,
}

/// Where an agent's files may come from.
#[derive(Clone)]
struct Folders {
    /// Its working folder.
    base: PathBuf,
    home: Option<PathBuf>,
    /// Each as the person chose it, and where that is without links.
    roots: Vec<(PathBuf, PathBuf)>,
    /// Aere's own.
    closed: Option<PathBuf>,
}

impl Folders {
    fn read(&self, content: &Content, kind: Kind) -> Result<Payload, Problem> {
        let path = match content {
            Content::Text(text) => return Payload::from_content(text, kind),
            Content::Path(path) => path,
        };
        let mut roots = Vec::new();
        for (chosen, place) in &self.roots {
            // One that leads elsewhere by now was put there by somebody else.
            match Folder::chosen(chosen) {
                Ok(folder) if folder.path() == place => roots.push(folder),
                _ => {}
            }
        }
        let closed = match &self.closed {
            Some(closed) if closed.exists() => Some(Folder::chosen(closed)?),
            _ => None,
        };
        Reach {
            base: Some(&self.base),
            home: self.home.as_deref(),
            roots: &roots,
            closed: closed.as_ref(),
        }
        .read(path, kind)
    }
}

/// `path`, which is in Aere's folder `of`, without the links that lead to
/// that folder. The rest is as Aere made it.
fn without_links(path: &Path, of: &Path) -> Option<PathBuf> {
    let settled = loft_config::canonicalize(of).ok()?;
    let rest = path
        .strip_prefix(of)
        .or_else(|_| path.strip_prefix(&settled));
    Some(settled.join(rest.ok()?))
}

/// The person's words for what went wrong.
pub(crate) fn for_person(why: Problem) -> ErrorBody {
    match why {
        Problem::Refused(words) | Problem::Slip(words) => {
            ErrorBody::new(ErrorCode::Conflict, words)
        }
        Problem::Failed(words) => internal(words),
    }
}

fn for_agent(why: Problem) -> Refusal {
    Refusal(why.words().to_owned())
}

fn trouble(err: ErrorBody) -> Refusal {
    Refusal(err.message)
}

fn isnt_there() -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, "that artifact isn't there (any more)")
}

pub(crate) fn uuid(id: &str) -> CoreResult<Uuid> {
    Uuid::parse_str(id).map_err(|_| isnt_there())
}

fn uuids(ids: &[ArtifactCommentId]) -> CoreResult<Vec<Uuid>> {
    ids.iter().map(|id| uuid(id.as_str())).collect()
}

pub(crate) fn kind_of(kind: Kind) -> ArtifactKind {
    match kind {
        Kind::Page => ArtifactKind::Page,
        Kind::Doc => ArtifactKind::Doc,
        Kind::Diagram => ArtifactKind::Diagram,
        Kind::Image => ArtifactKind::Image,
    }
}

fn from_tool(kind: ToolKind) -> Kind {
    match kind {
        ToolKind::Page => Kind::Page,
        ToolKind::Doc => Kind::Doc,
        ToolKind::Diagram => Kind::Diagram,
        ToolKind::Image => Kind::Image,
    }
}

fn to_tool(kind: Kind) -> ToolKind {
    match kind {
        Kind::Page => ToolKind::Page,
        Kind::Doc => ToolKind::Doc,
        Kind::Diagram => ToolKind::Diagram,
        Kind::Image => ToolKind::Image,
    }
}

fn format_of(format: Format) -> ArtifactFormat {
    match format {
        Format::Html => ArtifactFormat::Html,
        Format::Folder => ArtifactFormat::Folder,
        Format::Markdown => ArtifactFormat::Markdown,
        Format::Mermaid => ArtifactFormat::Mermaid,
        Format::Svg => ArtifactFormat::Svg,
        Format::Image => ArtifactFormat::Image,
        Format::Pdf => ArtifactFormat::Pdf,
        Format::Png => ArtifactFormat::Png,
    }
}

fn harness(agent: &str) -> Option<HarnessId> {
    (!agent.is_empty()).then(|| HarnessId(agent.to_owned()))
}

/// "coordinator", "t3" or "chat"
fn label(thread: &Thread) -> String {
    match thread.number() {
        _ if thread.is_coordinator() => "coordinator".to_owned(),
        Some(number) => format!("t{number}"),
        None => "chat".to_owned(),
    }
}

pub(crate) fn info(artifact: Artifact, project: ProjectId) -> ArtifactInfo {
    ArtifactInfo {
        id: ArtifactId(artifact.id.to_string()),
        project_id: project,
        thread_id: ThreadId(artifact.chat.to_string()),
        handle: artifact.handle(),
        kind: kind_of(artifact.kind),
        agent: harness(&artifact.agent),
        title: artifact.title,
        summary: artifact.summary,
        by: artifact.made_by,
        version: artifact.latest,
        created_at_ms: artifact.created_ms,
        updated_at_ms: artifact.updated_ms,
    }
}

fn comment(comment: Comment) -> ArtifactComment {
    ArtifactComment {
        id: ArtifactCommentId(comment.id.to_string()),
        version: comment.version,
        place: comment.anchor.place(),
        short_place: comment.anchor.short_place(),
        body: comment.body,
        at_ms: comment.created_ms,
        sent: match comment.state {
            CommentState::Sent {
                to,
                at_ms,
                is_on_way,
                ..
            } => Some(ArtifactCommentSent {
                to,
                at_ms,
                is_on_its_way: is_on_way,
            }),
            CommentState::Unsent | CommentState::Done => None,
        },
    }
}

fn versions(all: &Artifacts, artifact: &Artifact) -> Result<Vec<ArtifactVersion>, Problem> {
    let mut versions = Vec::new();
    for one in all.versions(artifact.id)?.into_iter().rev() {
        let files = all.files(artifact.id, one.version)?.len();
        let formats = aere_artifacts::formats(artifact.kind, &one.entry, files);
        versions.push(ArtifactVersion {
            version: one.version,
            agent: harness(&one.agent),
            by: one.made_by,
            note: one.note,
            bytes: one.bytes,
            at_ms: one.created_ms,
            formats: formats.into_iter().map(format_of).collect(),
        });
    }
    Ok(versions)
}

/// The artifact as an agent hears of it.
fn as_told(artifact: &Artifact, version: u32, bytes: Option<u64>) -> words::Version {
    words::Version {
        artifact: aere_tools::ArtifactId(artifact.number),
        kind: to_tool(artifact.kind),
        title: artifact.title.clone(),
        version: version as usize,
        bytes,
        url: None,
    }
}

/// A picture for an agent: a PNG in Base64, no larger than one looks at.
fn picture(data: &[u8]) -> Result<String, Problem> {
    let unreadable = || Problem::Refused("Aere can't open that picture.".to_owned());
    let reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format();
    let mut reader = reader.map_err(|_| unreadable())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(UNPACKED);
    reader.limits(limits);
    let mut picture = reader.decode().map_err(|_| unreadable())?;
    if picture.width().max(picture.height()) > SEEN_BY_AGENT {
        picture = picture.thumbnail(SEEN_BY_AGENT, SEEN_BY_AGENT);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    // (A PNG has no colours in floating point.)
    image::DynamicImage::from(picture.into_rgba8())
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| unreadable())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(png.into_inner()))
}

/// What an agent's call did to an artifact.
struct Made {
    answer: aere_tools::Answer,
    /// It is new, or has a new version.
    news: Option<News>,
    /// `None`: nothing is as it was not.
    changed: Option<Uuid>,
}

struct News {
    artifact: Artifact,
    is_new: bool,
    note: String,
    /// The agent would like it to be open beside the chat.
    opens: bool,
}

fn make(all: &mut Artifacts, by: &By, call: Call) -> Result<Made, Problem> {
    let now = now_ms();
    match call {
        Call::CreateArtifact {
            title,
            kind,
            summary,
            content,
            open,
        } => {
            let payload = by.reads.read(&content, from_tool(kind))?;
            let new = all.create(Uuid::new_v4(), &title, &summary, &payload, &by.maker, now)?;
            let told = as_told(&new, 1, Some(payload.bytes() as u64));
            let in_project = by.maker.place != Place::Chats;
            Ok(Made {
                answer: words::created(&told, in_project, false),
                changed: Some(new.id),
                news: Some(News {
                    artifact: new,
                    is_new: true,
                    note: String::new(),
                    opens: open,
                }),
            })
        }
        Call::UpdateArtifact {
            artifact,
            note,
            content,
            title,
            summary,
        } => {
            let old = all.named(&artifact.to_string(), &by.maker)?;
            let payload = content.map(|content| by.reads.read(&content, old.kind));
            let payload = payload.transpose()?;
            let change = Change {
                payload: payload.as_ref(),
                note: &note,
                title: title.as_deref(),
                summary: summary.as_deref(),
            };
            let saved = all.update(old.id, &change, &by.maker, now)?;
            after(all, by, &old, saved, note, None)
        }
        Call::EditArtifact {
            artifact,
            note,
            file,
            edits,
        } => {
            let old = all.named(&artifact.to_string(), &by.maker)?;
            let count = edits.len();
            let edits: Vec<Edit> = edits
                .into_iter()
                .map(|edit| Edit {
                    old: edit.old,
                    new: edit.new,
                })
                .collect();
            let saved = all.edit(old.id, file.as_deref(), &edits, &note, &by.maker, now)?;
            after(all, by, &old, saved, note, Some(count))
        }
        _ => Err(Problem::Failed("That is no change of an artifact.".into())),
    }
}

fn after(
    all: &mut Artifacts,
    by: &By,
    old: &Artifact,
    saved: Saved,
    note: String,
    edits: Option<usize>,
) -> Result<Made, Problem> {
    let new = match saved {
        Saved::Version(new) => new,
        Saved::NoVersion(now) => {
            let what = if now.title != old.title {
                words::Kept::Renamed
            } else if now.summary != old.summary {
                words::Kept::NewSummary
            } else {
                words::Kept::NoChange
            };
            return Ok(Made {
                answer: words::kept(&as_told(&now, now.latest, None), what),
                changed: (what != words::Kept::NoChange).then_some(now.id),
                news: None,
            });
        }
    };
    // It is saved, whatever becomes of the comments.
    let update = Update {
        chat: Some(by.maker.chat),
        began_ms: by.began_ms,
        turn_began_ms: by.turn_began_ms,
    };
    if let Err(why) = all.agent_updated(new.id, &update) {
        tracing::warn!(%why, "the comments it answers stay");
    }
    let told = as_told(&new, new.latest, None);
    Ok(Made {
        answer: match edits {
            Some(count) => words::edited(&told, count, &note),
            None => words::updated(&told, &note),
        },
        changed: Some(new.id),
        news: Some(News {
            artifact: new,
            is_new: false,
            note,
            opens: false,
        }),
    })
}

fn seconds_since(at_ms: i64) -> u64 {
    u64::try_from((now_ms() - at_ms) / 1_000).unwrap_or_default()
}

fn look(all: &mut Artifacts, by: &By, call: Call) -> Result<aere_tools::Answer, Problem> {
    match call {
        Call::ListArtifacts {
            last,
            made_by,
            words,
        } => {
            let mut list = all.list(Some(by.maker.place))?;
            // A chat outside projects has only its own.
            list.retain(|one| by.maker.place != Place::Chats || one.chat == by.maker.chat);
            list.retain(|one| {
                (made_by.as_ref()).is_none_or(|by| one.made_by.to_lowercase() == *by)
                    && words.are_in(&one.title, &format!("{} {}", one.summary, one.handle()))
            });
            let rows = list.into_iter().map(|one| words::Row {
                artifact: aere_tools::ArtifactId(one.number),
                title: one.title,
                kind: to_tool(one.kind),
                version: one.latest as usize,
                made_by: one.made_by,
                agent: agent(&HarnessId(one.agent)),
                seconds_ago: seconds_since(one.updated_ms),
                summary: one.summary,
            });
            Ok(words::list(&rows.collect::<Vec<_>>(), last, nonce()))
        }
        Call::ReadArtifact {
            artifact,
            file,
            version,
        } => {
            let found = all.named(&artifact.to_string(), &by.maker)?;
            let version = match version {
                Some(version) => u32::try_from(version).unwrap_or(u32::MAX),
                None => found.latest,
            };
            let history = all.versions(found.id)?;
            let this = history.iter().find(|one| one.version == version);
            let entry = this.map(|one| one.entry.clone()).unwrap_or_default();
            let name = file.clone().unwrap_or_else(|| entry.clone());
            let body = if found.kind == Kind::Image && this.is_some() && name == entry {
                let data = all.file(found.id, version, &entry)?;
                let data = data.ok_or_else(|| {
                    Problem::Failed(format!("{artifact} lost the file of v{version}."))
                })?;
                words::Body::Picture(picture(&data)?)
            } else {
                let read = all.read(&found, Some(version), file.as_deref())?;
                words::Body::Text(read.text)
            };
            let past = history.iter().rev().map(|one| words::Past {
                version: one.version as usize,
                made_by: one.made_by.clone(),
                seconds_ago: seconds_since(one.created_ms),
                note: one.note.clone(),
            });
            let read = words::Read {
                version: as_told(&found, version, None),
                latest: found.latest as usize,
                file: name,
                body,
                files: all.files(found.id, version)?,
                history: past.collect(),
                page_errors: Vec::new(),
            };
            Ok(words::read(read, nonce()))
        }
        _ => Err(Problem::Failed("That is no look at an artifact.".into())),
    }
}

impl Core {
    /// Works on the artifacts, off the threads that everything else runs on.
    pub(crate) async fn on_shelf<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Artifacts) -> Result<T, Problem> + Send + 'static,
    ) -> Result<T, Problem> {
        let failed = |words: &str| Problem::Failed(words.to_owned());
        let file = self.opts().artifacts_file.clone();
        let file = file.ok_or_else(|| failed("There is no place for artifacts."))?;
        let store = self.shelf.store.clone();
        let done = tokio::task::spawn_blocking(move || {
            let mut open = lock(&store);
            let all = match &mut *open {
                Some(all) => all,
                closed => closed.insert(Artifacts::open(&file)?),
            };
            work(all)
        });
        let done = done.await;
        done.unwrap_or_else(|_| Err(failed("Aere couldn't finish that.")))
    }

    pub(crate) fn place_of(&self, project: &Project) -> CoreResult<Place> {
        if self.is_chats(project) {
            return Ok(Place::Chats);
        }
        Uuid::parse_str(project.id.as_str())
            .map(Place::Project)
            .map_err(internal)
    }

    pub(crate) fn project_of_place(&self, place: Place) -> CoreResult<Project> {
        match place {
            Place::Project(id) => self.project(&ProjectId(id.to_string())),
            Place::Chats => self.chats_project(),
        }
    }

    // MARK: The agents

    /// Where files of `me`'s agent may come from.
    fn folders_of(&self, me: &Thread, project: &Project) -> Folders {
        let base = PathBuf::from(&me.cwd);
        let opts = self.opts();
        let mut roots = Vec::new();
        // Its own copy, or a chat's own folder: Aere made them, in its own.
        let own = [&opts.worktrees_dir, &opts.chats_dir];
        let own = own.into_iter().find_map(|of| without_links(&base, of));
        if let Some(own) = own {
            roots.push((base.clone(), own));
        }
        if !self.is_chats(project) {
            // Without links since the person chose it.
            let root = PathBuf::from(&project.root_path);
            roots.push((root.clone(), root));
        }
        Folders {
            base,
            home: std::env::home_dir(),
            roots,
            closed: opts.paths.as_ref().map(|paths| paths.private_dir()),
        }
    }

    /// An agent's call of one of its artifact tools.
    pub(crate) async fn artifacts_for_agent(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        call: Call,
    ) -> Done {
        let began_ms = now_ms();
        let turns = self.with_store(|s| s.turns(&me.id)).map_err(trouble)?;
        let by = By {
            maker: Maker {
                place: self.place_of(project).map_err(trouble)?,
                chat: uuid(me.id.as_str()).map_err(trouble)?,
                label: label(me),
                agent: me.harness.as_str().to_owned(),
                earlier: Vec::new(),
            },
            began_ms,
            turn_began_ms: turns.last().map(|turn| turn.started_at_ms),
            reads: self.folders_of(me, project),
        };
        if matches!(call, Call::ListArtifacts { .. } | Call::ReadArtifact { .. }) {
            let looked = self.on_shelf(move |all| look(all, &by, call)).await;
            return looked.map_err(for_agent);
        }
        let made = self.on_shelf(move |all| make(all, &by, call)).await;
        let made = made.map_err(for_agent)?;
        let opens = made.news.as_ref().is_some_and(|news| news.opens);
        if let Some(id) = made.changed {
            self.artifact_changed(&project.id, id, opens.then(|| me.id.clone()));
        }
        if let Some(news) = made.news {
            self.show_artifact(me, news).await;
        }
        Ok(made.answer)
    }

    /// A card in the chat that made it, and one in its coordinator's.
    async fn show_artifact(self: &Arc<Self>, me: &Thread, news: News) {
        let card = ArtifactCard {
            state: if news.is_new { "saved" } else { "updated" }.to_owned(),
            artifact: Some(news.artifact.id.into()),
            handle: news.artifact.handle(),
            title: news.artifact.title,
            kind: Some(news.artifact.kind.name().to_owned()),
            version: news.artifact.latest.into(),
            by: label(me),
            note: news.note,
            is_from_thread: false,
            is_storage_full: false,
        };
        let own = card.clone();
        let shown = self.thread_call(&me.id, |reply| ThreadCmd::ArtifactCard { card: own, reply });
        if let Err(err) = shown.await {
            tracing::warn!(thread = %me.id, err = %err.message, "an artifact has no card");
        }
        self.thread_made_artifact(&me.id, card);
    }

    /// `open_in`: its agent would like it open beside that chat.
    pub(crate) fn artifact_changed(
        &self,
        project: &ProjectId,
        artifact: Uuid,
        open_in: Option<ThreadId>,
    ) {
        let changed = Event::ArtifactsChanged {
            project_id: project.clone(),
            artifact_id: ArtifactId(artifact.to_string()),
            open_in,
        };
        if let Err(err) = self.commit(vec![changed]) {
            tracing::warn!(err = %err.message, "windows don't hear of an artifact");
        }
    }

    // MARK: The person

    async fn for_person<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Artifacts) -> Result<T, Problem> + Send + 'static,
    ) -> CoreResult<T> {
        self.on_shelf(work).await.map_err(for_person)
    }

    pub(crate) async fn artifact(&self, id: &ArtifactId) -> CoreResult<Artifact> {
        let id = uuid(id.as_str())?;
        match self.for_person(move |all| all.look(id)).await? {
            Look::Here(artifact) => Ok(artifact),
            Look::Gone => Err(isnt_there()),
        }
    }

    pub(crate) async fn list_artifacts(&self, project: &ProjectId) -> CoreResult<Response> {
        let of = self.project(project)?;
        let place = self.place_of(&of)?;
        let list = self.for_person(move |all| all.list(Some(place))).await?;
        let list = list.into_iter().map(|one| info(one, of.id.clone()));
        Ok(Response::Artifacts {
            artifacts: list.collect(),
        })
    }

    pub(crate) async fn read_artifact(&self, id: &ArtifactId) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        let project = self.project_of_place(artifact.place)?.id;
        self.for_person(move |all| {
            let comments = all.comments(artifact.id)?;
            Ok(Response::Artifact {
                versions: versions(all, &artifact)?,
                comments: comments.into_iter().map(comment).collect(),
                artifact: info(artifact, project),
            })
        })
        .await
    }

    /// The person changes `id`, and gets it as it is then.
    async fn change_artifact(
        &self,
        id: &ArtifactId,
        change: impl FnOnce(&mut Artifacts, &Artifact) -> Result<Uuid, Problem> + Send + 'static,
    ) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        let place = artifact.place;
        let changed = self.for_person(move |all| change(all, &artifact)).await?;
        self.artifact_changed(&self.project_of_place(place)?.id, changed, None);
        self.read_artifact(&ArtifactId(changed.to_string())).await
    }

    pub(crate) async fn rename_artifact(
        &self,
        id: &ArtifactId,
        title: String,
    ) -> CoreResult<Response> {
        if title.trim().is_empty() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "it needs a title"));
        }
        self.change_artifact(id, move |all, one| Ok(all.rename(one.id, &title)?.id))
            .await
    }

    pub(crate) async fn make_artifact_latest(
        &self,
        id: &ArtifactId,
        version: u32,
    ) -> CoreResult<Response> {
        self.change_artifact(id, move |all, one| {
            Ok(all.make_latest(one.id, version, now_ms())?.artifact().id)
        })
        .await
    }

    pub(crate) async fn duplicate_artifact(
        &self,
        id: &ArtifactId,
        version: u32,
    ) -> CoreResult<Response> {
        self.change_artifact(id, move |all, one| {
            Ok(all.duplicate(one.id, version, Uuid::new_v4(), now_ms())?.id)
        })
        .await
    }

    pub(crate) async fn delete_artifact(self: &Arc<Self>, id: &ArtifactId) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        let (id, project) = (artifact.id, self.project_of_place(artifact.place)?.id);
        let number = {
            let mut leaving = lock(&self.shelf.leaving);
            let number = leaving.values().max().map_or(1, |last| last + 1);
            leaving.insert(id, number);
            number
        };
        self.for_person(move |all| {
            all.hide(id);
            Ok(())
        })
        .await?;
        self.artifact_changed(&project, id, None);
        let core = Arc::downgrade(self);
        let undo = self.opts().artifact_undo;
        tokio::spawn(async move {
            tokio::time::sleep(undo).await;
            let Some(core) = core.upgrade() else {
                return;
            };
            let is_last = {
                let mut leaving = lock(&core.shelf.leaving);
                let is_last = leaving.get(&id) == Some(&number);
                is_last.then(|| leaving.remove(&id)).is_some()
            };
            if is_last {
                core.forget_artifacts_named(vec![id]).await;
            }
        });
        Ok(Response::Ok)
    }

    pub(crate) async fn restore_artifact(&self, id: &ArtifactId) -> CoreResult<Response> {
        let of = uuid(id.as_str())?;
        if lock(&self.shelf.leaving).remove(&of).is_none() {
            return Err(isnt_there());
        }
        self.for_person(move |all| {
            all.show_again(of);
            Ok(())
        })
        .await?;
        let place = self.artifact(id).await?.place;
        self.artifact_changed(&self.project_of_place(place)?.id, of, None);
        self.read_artifact(id).await
    }

    async fn forget_artifacts_named(&self, ids: Vec<Uuid>) {
        let gone = self.on_shelf(move |all| {
            for id in ids {
                all.delete(id)?;
            }
            Ok(())
        });
        if let Err(why) = gone.await {
            // Hidden until the next start, and back then.
            tracing::warn!(%why, "a deleted artifact stays");
        }
    }

    /// The daemon ends: what the person deleted has no Undo any more.
    pub(crate) async fn settle_artifacts(&self) {
        let leaving: Vec<Uuid> = lock(&self.shelf.leaving)
            .drain()
            .map(|(id, _)| id)
            .collect();
        if !leaving.is_empty() {
            self.forget_artifacts_named(leaving).await;
        }
    }

    /// The project is being removed, and its chats are gone already. `is_over`:
    /// it is removed, and nothing is saved for it from then on.
    pub(crate) async fn forget_artifacts(
        &self,
        project: &Project,
        is_over: bool,
    ) -> CoreResult<()> {
        // What chats outside projects made is the person's, not that entry's.
        if self.opts().artifacts_file.is_none() {
            return Ok(());
        }
        let Place::Project(id) = self.place_of(project)? else {
            return Ok(());
        };
        self.for_person(move |all| {
            if is_over {
                return all.delete_project(id);
            }
            for artifact in all.list(Some(Place::Project(id)))? {
                all.delete(artifact.id)?;
            }
            Ok(())
        })
        .await
    }

    // MARK: Comments

    pub(crate) async fn add_artifact_comment(
        &self,
        id: &ArtifactId,
        version: u32,
        anchor: serde_json::Value,
        body: String,
    ) -> CoreResult<Response> {
        self.change_artifact(id, move |all, one| {
            let anchor = Anchor::from_page(&anchor);
            if !all.versions(one.id)?.iter().any(|v| v.version == version) {
                return Err(Problem::Refused(format!("There is no version {version}.")));
            }
            all.add_comment(Uuid::new_v4(), one.id, version, &anchor, &body, now_ms())?;
            Ok(one.id)
        })
        .await
    }

    pub(crate) async fn edit_artifact_comment(
        &self,
        id: &ArtifactId,
        comment: &ArtifactCommentId,
        body: String,
    ) -> CoreResult<Response> {
        let comment = uuid(comment.as_str())?;
        self.change_artifact(id, move |all, one| {
            is_on(all, one, &[comment])?;
            all.rewrite_comment(comment, &body, Uuid::new_v4(), now_ms())?;
            Ok(one.id)
        })
        .await
    }

    pub(crate) async fn remove_artifact_comments(
        &self,
        id: &ArtifactId,
        comments: &[ArtifactCommentId],
    ) -> CoreResult<Response> {
        let comments = uuids(comments)?;
        self.change_artifact(id, move |all, one| {
            is_on(all, one, &comments)?;
            all.remove_comments(&comments, now_ms())?;
            Ok(one.id)
        })
        .await
    }

    pub(crate) async fn restore_artifact_comments(
        &self,
        id: &ArtifactId,
        comments: &[ArtifactCommentId],
    ) -> CoreResult<Response> {
        let comments = uuids(comments)?;
        self.change_artifact(id, move |all, one| {
            all.restore_comments(&comments)?;
            Ok(one.id)
        })
        .await
    }

    /// The chat that comments on `artifact` go to.
    fn hears_of(&self, artifact: &Artifact, to: Option<&ThreadId>) -> CoreResult<Thread> {
        let project = self.project_of_place(artifact.place)?;
        let maker = ThreadId(artifact.chat.to_string());
        let is_chat = |thread: &Thread| {
            thread.project_id == project.id && thread.status != ThreadStatus::Archived
        };
        let chat = |id: &ThreadId| self.load_thread(id).ok().filter(is_chat);
        let gone = |words: &str| ErrorBody::new(ErrorCode::NotFound, words);
        match to {
            // Another chat outside projects can't use it.
            Some(to) if artifact.place == Place::Chats && *to != maker => Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "only the chat that made it can use it",
            )),
            Some(to) => chat(to).ok_or_else(|| gone("that chat isn't there (any more)")),
            None => chat(&maker)
                .or_else(|| chat(&self.coordinator_of(&project.id)?))
                .ok_or_else(|| gone("the chat that made it is gone")),
        }
    }

    pub(crate) async fn send_artifact_comments(
        self: &Arc<Self>,
        id: &ArtifactId,
        comments: &[ArtifactCommentId],
        to: Option<&ThreadId>,
    ) -> CoreResult<Response> {
        let wanted = uuids(comments)?;
        let artifact = self.artifact(id).await?;
        let project = self.project_of_place(artifact.place)?.id;
        let chat = self.hears_of(&artifact, to)?;
        let (label, chat_id) = (label(&chat), uuid(chat.id.as_str())?);
        let one = artifact.clone();
        // Written down first: whatever happens then, none goes out twice.
        let (sent, text) = self
            .for_person(move |all| {
                let mut all_there = all.comments(one.id)?;
                all_there.retain(|comment| {
                    wanted.contains(&comment.id) && comment.state == CommentState::Unsent
                });
                let ids: Vec<Uuid> = all_there.iter().map(|comment| comment.id).collect();
                all.mark_sent(&ids, &label, Some(chat_id), true, now_ms())?;
                Ok((ids, aere_artifacts::message(&one, &all_there)))
            })
            .await?;
        if sent.is_empty() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "there are no comments to send",
            ));
        }
        let news = self.subscribe();
        self.person_wrote(&chat.id).await;
        let message = Outgoing::typed(text.clone(), Vec::new());
        if let Err(err) = self.send_in(&chat.id, message, Way::Send).await {
            self.person_not_heard(&chat.id);
            self.settle_comments(&project, artifact.id, sent, false)
                .await;
            return Err(err);
        }
        self.artifact_changed(&project, artifact.id, None);
        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            let has_answered = answered(news, &chat.id, &text).await;
            if let Some(core) = core.upgrade() {
                core.settle_comments(&project, artifact.id, sent, has_answered)
                    .await;
            }
        });
        self.read_artifact(id).await
    }

    async fn settle_comments(
        &self,
        project: &ProjectId,
        artifact: Uuid,
        comments: Vec<Uuid>,
        has_answered: bool,
    ) {
        let settled = self.on_shelf(move |all| all.settle_sent(&comments, has_answered));
        match settled.await {
            Ok(_) => self.artifact_changed(project, artifact, None),
            Err(why) => tracing::warn!(%why, "comments stay on their way"),
        }
    }
}

/// Refuses comments that aren't on `artifact`.
fn is_on(all: &Artifacts, artifact: &Artifact, ids: &[Uuid]) -> Result<(), Problem> {
    let there = all.comments(artifact.id)?;
    if ids.iter().all(|id| there.iter().any(|one| one.id == *id)) {
        return Ok(());
    }
    Err(Problem::Refused(
        "That comment isn't there (any more).".into(),
    ))
}

/// Whether chat `id` gets to answering `text`, which was just sent there: not
/// if its turn ends before its agent said or did anything.
async fn answered(mut news: broadcast::Receiver<BusMsg>, id: &ThreadId, text: &str) -> bool {
    let mut turn = None;
    loop {
        let event = match news.recv().await {
            Ok(BusMsg::Event(event)) => event,
            Ok(_) => continue,
            // Too much happened to have seen it all.
            Err(_) => return true,
        };
        match &event.event {
            Event::ItemUpserted { item } if item.thread_id == *id => match &item.body {
                ItemBody::UserMessage { text: this, .. } if this == text => {
                    turn.clone_from(&item.turn_id);
                }
                ItemBody::AssistantMessage { .. }
                | ItemBody::Reasoning { .. }
                | ItemBody::ToolCall { .. }
                    if turn.is_some() && item.turn_id == turn =>
                {
                    return true;
                }
                _ => {}
            },
            Event::TurnUpdated { turn: ended }
                if turn.as_ref() == Some(&ended.id) && ended.status != TurnStatus::Running =>
            {
                return ended.status == TurnStatus::Completed;
            }
            Event::ThreadDeleted { thread_id } if thread_id == id => return false,
            _ => {}
        }
    }
}
