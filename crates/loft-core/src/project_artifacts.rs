// Added for Aere Agents.
//! The finished things that agents make for the person: `aere-artifacts`
//! keeps them in `<home>/private/artifacts.db`. An agent reaches them with
//! its artifact tools, the person in the app.
//!
//! Who makes one is known from the connection a call came in on. A file or
//! folder that an agent names is read only inside its own working folder and
//! its project's, never in Aere's own folder.

use crate::agent_limits::one_line;
use crate::design_canvas::{Canvas, Given, Shows};
use crate::pages::{ArtifactHost, ArtifactRequest, Drawing};
use crate::project_designs::DesignFile;
use crate::project_tools::{Done, agent, nonce};
use crate::thread::ThreadCmd;
use crate::{BusMsg, Core, CoreResult, internal, lock};
use aere_artifacts::{
    Anchor, Answer, Artifact, Artifacts, Change, Comment, CommentState, Coverage, Edit, Folder,
    Format, Kind, Look, Maker, Origin, Payload, Place, Problem, ProjectSpec, Reach,
    ResolvedComments, Saved, Shown, SpecMode, Update,
};
use aere_tools::answer::artifacts as words;
use aere_tools::limits;
use aere_tools::{ArtifactKind as ToolKind, BasedOn, Call, Content, Refusal, ResolveComments};
use aere_wire::ArtifactCard;
use base64::Engine as _;
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactCommentSent, ArtifactFormat, ArtifactId,
    ArtifactInfo, ArtifactKind, ArtifactPin, ArtifactSpot, ArtifactVersion, CanvasSaid, ErrorBody,
    ErrorCode, Event, HarnessId, ItemBody, ItemId, PageAction, PageId, Project, ProjectId,
    Response, Thread, ThreadId, ThreadStatus, TurnStatus,
};
use loft_store::now_ms;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast, oneshot};
use uuid::Uuid;

/// The longer side of a picture that an agent looks at.
const SEEN_BY_AGENT: u32 = 1_568;
/// The most a picture in a list is, in pixels.
const SMALL: (u32, u32) = (480, 300);
/// What a picture may take in memory once it is unpacked.
const UNPACKED: u64 = 256 * 1_024 * 1_024;
/// A picture for an agent is made smaller until its PNG is.
const FOR_AGENT: usize = 3_500_000;
/// Files that agents hand over are read side by side, so many at a time.
pub(crate) const READERS: usize = 4;
/// How long an agent waits for that. (What is on another computer's disk may
/// never come.)
const READ_WITHIN: Duration = Duration::from_secs(30);
/// How long the end of the daemon waits for what was deleted to go.
const SETTLES_WITHIN: Duration = Duration::from_secs(5);
/// How long a message may be neither in line nor said, on its way between:
/// both are in one stroke.
const BETWEEN: Duration = Duration::from_secs(1);

type Store = Arc<Mutex<Option<Artifacts>>>;

/// The artifacts, opened when they are first asked for.
pub(crate) struct Shelf {
    store: Store,
    /// Deleted ones that the person can still have back, each with the number
    /// of its deletion.
    pub(crate) leaving: Mutex<HashMap<Uuid, u64>>,
    deletions: AtomicU64,
    /// Held while files that agents hand over are read, or a picture is
    /// unpacked. Neither keeps anybody from the store.
    pub(crate) reading: Arc<Semaphore>,
    pub(crate) unpacking: Arc<Semaphore>,
    /// Held while a page is drawn unseen: one small picture at a time, and one
    /// thing that the person saves.
    drawing: tokio::sync::Mutex<()>,
    saving: tokio::sync::Mutex<()>,
    /// Held while a page is drawn for an agent that looks at it.
    pub(crate) looking: Semaphore,
    /// Held while a copy is put where the person can look at it.
    placing: tokio::sync::Mutex<()>,
    /// The windows are about to hear of what went wrong in an artifact.
    tells: Arc<std::sync::atomic::AtomicBool>,
    /// One for each chat whose agent has a call running.
    pub(crate) calls: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// Versions whose small picture couldn't be drawn, and how often that was
    /// tried.
    pub(crate) undrawn: Mutex<HashMap<Uuid, (Shows, u32)>>,
    wrongs: Wrongs,
    /// Of the designs that somebody has open.
    pub(crate) canvases: Mutex<HashMap<Uuid, Canvas>>,
    pub(crate) aside: crate::unsaved::Aside,
    /// Held while what the person changed of one is saved.
    pub(crate) saves: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// Somebody tries to save that.
    pub(crate) is_trying: std::sync::atomic::AtomicBool,
    /// The last change a phone made of each design or document, with the stamp it made.
    pub(crate) device_changes: Mutex<HashMap<Uuid, (String, Uuid)>>,
}

impl Default for Shelf {
    fn default() -> Self {
        Self {
            store: Store::default(),
            leaving: Mutex::default(),
            deletions: AtomicU64::default(),
            reading: Arc::new(Semaphore::new(READERS)),
            unpacking: Arc::new(Semaphore::new(1)),
            drawing: tokio::sync::Mutex::default(),
            saving: tokio::sync::Mutex::default(),
            looking: Semaphore::new(LOOKERS),
            placing: tokio::sync::Mutex::default(),
            tells: Arc::default(),
            calls: Mutex::default(),
            undrawn: Mutex::default(),
            wrongs: Wrongs::default(),
            canvases: Mutex::default(),
            aside: Mutex::default(),
            saves: Mutex::default(),
            is_trying: Default::default(),
            device_changes: Mutex::default(),
        }
    }
}

impl Shelf {
    /// The turn of `chat`'s agent: one call after the other, so that no agent
    /// has much in memory at once, or keeps the others waiting.
    async fn turn_of(&self, chat: Uuid) -> Result<Turn, Problem> {
        let call = {
            let mut calls = lock(&self.calls);
            calls.retain(|_, call| Arc::strong_count(call) > 1);
            calls.entry(chat).or_default().clone()
        };
        let turn = tokio::time::timeout(READ_WITHIN, call.lock_owned()).await;
        let turn = turn.map_err(|_| {
            Problem::Refused("Aere is still at work on what you handed over before.".into())
        })?;
        Ok(Arc::new(turn))
    }

    /// Nothing is known any more of what these showed.
    fn forget(&self, ids: &[Uuid]) {
        for id in ids {
            lock(&self.undrawn).remove(id);
            lock(&self.wrongs).remove(id);
            lock(&self.device_changes).remove(id);
        }
    }
}

/// Held by an agent's call, and by what it had read, for as long as that takes.
type Turn = Arc<tokio::sync::OwnedMutexGuard<()>>;

/// What went wrong in the page of an artifact's latest version, by its
/// scripts' own words.
type Wrongs = Arc<Mutex<HashMap<Uuid, (u32, Vec<String>)>>>;

/// How many agents have a page drawn at a time.
const LOOKERS: usize = 2;
/// How often a small picture is tried: the computer may have been busy.
const TRIES: u32 = 2;
/// How many of an artifact are kept.
const WRONGS: usize = 20;
/// How long what goes wrong is gathered before the windows hear of it.
const TELLS_WRONGS: std::time::Duration = std::time::Duration::from_millis(300);
/// What a picture for the clipboard may have, in pixels and as a file.
const COPIED_PIXELS: u64 = 40_000_000;
const COPIED: usize = 32 * 1_024 * 1_024;

/// Keeps what goes wrong in the pages of a project's artifacts, and tells it.
#[derive(Clone)]
struct Told {
    core: Weak<Core>,
    project: ProjectId,
    wrongs: Wrongs,
    tells: Arc<std::sync::atomic::AtomicBool>,
}

impl Told {
    /// `version` is the latest: what went wrong in one before counts no more.
    fn is_at(&self, artifact: Uuid, version: u32) {
        let mut wrongs = lock(&self.wrongs);
        // (A newer one may have come meanwhile.)
        if (wrongs.get(&artifact)).is_none_or(|(of, _)| *of < version) {
            wrongs.insert(artifact, (version, Vec::new()));
        }
    }

    fn went_wrong(&self, (artifact, of): (Uuid, u32), problem: String) {
        let mut wrongs = lock(&self.wrongs);
        let Some((version, problems)) = wrongs.get_mut(&artifact) else {
            return;
        };
        if *version != of || problems.len() >= WRONGS || problems.contains(&problem) {
            return;
        }
        problems.push(problem);
        let is_first = problems.len() == 1;
        drop(wrongs);
        // The person can read what it was. A page that has one often has more, and all pages wait while this one tells.
        let is_told = self.tells.swap(true, std::sync::atomic::Ordering::Relaxed);
        if is_told && !is_first {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let told = self.clone();
        runtime.spawn(async move {
            tokio::time::sleep(TELLS_WRONGS).await;
            told.tells
                .store(false, std::sync::atomic::Ordering::Relaxed);
            if let Some(core) = told.core.upgrade() {
                core.artifact_changed(&told.project, artifact);
            }
        });
    }
}

/// An artifact's version, for the page that shows it.
struct Showing {
    told: Told,
    shown: Shown,
    /// It is a design's canvas as it is stored now.
    live: Option<Live>,
}

#[derive(Default)]
struct Live {
    given: Given,
    /// From the first that it says.
    canvas: OnceLock<Canvas>,
}

impl ArtifactHost for Showing {
    fn answer(
        &self,
        method: String,
        address: String,
    ) -> Pin<Box<dyn Future<Output = Answer> + Send>> {
        self.answer_with_range(method, address, None)
    }

    fn answer_with_range(
        &self,
        method: String,
        address: String,
        range: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Answer> + Send>> {
        let (core, shown) = (self.told.core.upgrade(), self.shown.clone());
        let given = self.live.as_ref().map(|live| live.given.clone());
        Box::pin(async move {
            let Some(core) = core else {
                return Answer::Refused;
            };
            let answer = core.on_shelf(move |all| {
                let Some(given) = given else {
                    return all.answer_range(&shown, &method, &address, range.as_deref());
                };
                let shows = all.shows(shown.artifact())?;
                if address == shown.address() {
                    *lock(&given) = Some(shows);
                }
                all.answer_range(
                    &shown.with_files_of(shows.0),
                    &method,
                    &address,
                    range.as_deref(),
                )
            });
            answer.await.unwrap_or_else(|why| {
                tracing::warn!(%why, "an artifact's page doesn't get a file");
                Answer::Refused
            })
        })
    }

    fn went_wrong(&self, problem: String) {
        let (told, artifact) = (self.told.clone(), self.shown.artifact());
        // (The page of a document stays while its versions come.)
        let core = self.live.as_ref().and_then(|_| self.told.core.upgrade());
        let runtime = tokio::runtime::Handle::try_current();
        let (Some(core), Ok(runtime)) = (core, runtime) else {
            return told.went_wrong((artifact, self.shown.version()), problem);
        };
        runtime.spawn(async move {
            if let Ok((latest, _)) = core.on_shelf(move |all| all.shows(artifact)).await {
                told.is_at(artifact, latest);
                told.went_wrong((artifact, latest), problem);
            }
        });
    }

    fn said(&self, page: &PageId, what: serde_json::Value) {
        if let (Some(live), Some(core)) = (&self.live, self.told.core.upgrade()) {
            let new = || Canvas::of(&core, self.shown.artifact(), live.given.clone());
            live.canvas.get_or_init(new).said(page, what);
        }
    }

    fn plays(&self, page: &PageId, file: String) {
        if let Some(core) = self.told.core.upgrade() {
            let said = CanvasSaid::Plays { file };
            core.pages.tell_viewer(page, PageAction::Canvas { said });
        }
    }

    fn is_left(&self) {
        if let Some(canvas) = self.live.as_ref().and_then(|live| live.canvas.get()) {
            canvas.left();
        }
    }

    fn is_closed(&self) {
        if let Some(canvas) = self.live.as_ref().and_then(|live| live.canvas.get()) {
            canvas.closed();
        }
    }
}

/// An agent that calls.
#[derive(Clone)]
struct By {
    maker: Maker,
    /// When its call came, and the turn it runs in.
    began_ms: i64,
    turn_began_ms: Option<i64>,
    wrongs: Wrongs,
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
    fn reach(&self) -> Result<(Vec<Folder>, Option<Folder>), Problem> {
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
        Ok((roots, closed))
    }

    fn read(&self, path: &str, kind: Kind) -> Result<Payload, Problem> {
        let (roots, closed) = self.reach()?;
        Reach {
            base: Some(&self.base),
            home: self.home.as_deref(),
            roots: &roots,
            closed: closed.as_ref(),
        }
        .read(path, kind)
    }

    fn overlay(&self, path: &str, base: &Payload) -> Result<Payload, Problem> {
        let (roots, closed) = self.reach()?;
        Reach {
            base: Some(&self.base),
            home: self.home.as_deref(),
            roots: &roots,
            closed: closed.as_ref(),
        }
        .overlay(path, base)
    }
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
        Kind::Design => ArtifactKind::Design,
        Kind::Slides => ArtifactKind::Slides,
        Kind::Doc => ArtifactKind::Doc,
        Kind::Diagram => ArtifactKind::Diagram,
        Kind::Image => ArtifactKind::Image,
        Kind::Video => ArtifactKind::Video,
    }
}

fn from_tool(kind: ToolKind) -> Kind {
    match kind {
        ToolKind::Page => Kind::Page,
        ToolKind::Design => Kind::Design,
        ToolKind::Slides => Kind::Slides,
        ToolKind::Doc => Kind::Doc,
        ToolKind::Diagram => Kind::Diagram,
        ToolKind::Image => Kind::Image,
        ToolKind::Video => Kind::Video,
    }
}

fn to_tool(kind: Kind) -> ToolKind {
    match kind {
        Kind::Page => ToolKind::Page,
        Kind::Design => ToolKind::Design,
        Kind::Slides => ToolKind::Slides,
        Kind::Doc => ToolKind::Doc,
        Kind::Diagram => ToolKind::Diagram,
        Kind::Image => ToolKind::Image,
        Kind::Video => ToolKind::Video,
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
        Format::Video => ArtifactFormat::Video,
        Format::Pdf => ArtifactFormat::Pdf,
        Format::Png => ArtifactFormat::Png,
        Format::Frames => ArtifactFormat::Frames,
        Format::Zip => ArtifactFormat::Zip,
        Format::PowerPoint => ArtifactFormat::PowerPoint,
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

/// `sizes`: what each takes, by [`Artifacts::sizes`].
pub(crate) fn info(
    artifact: Artifact,
    project: ProjectId,
    sizes: &HashMap<Uuid, u64>,
) -> ArtifactInfo {
    ArtifactInfo {
        bytes: sizes.get(&artifact.id).copied().unwrap_or_default(),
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
        saves: artifact.saves,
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
        let is_picture = formats.contains(&Format::Image);
        let is_video = formats.contains(&Format::Video);
        versions.push(ArtifactVersion {
            picture: if is_picture {
                Format::Image.extension(&one.entry)
            } else {
                String::new()
            },
            video: if is_video {
                Format::Video.extension(&one.entry)
            } else {
                String::new()
            },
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
pub(crate) fn as_told(artifact: &Artifact, version: u32, bytes: Option<u64>) -> words::Version {
    words::Version {
        artifact: aere_tools::ArtifactId(artifact.number),
        kind: to_tool(artifact.kind),
        title: artifact.title.clone(),
        version: version as usize,
        bytes,
        widthless: Vec::new(),
        based_on: None,
    }
}

/// A picture for an agent: a PNG in Base64, no larger than one looks at.
pub(crate) fn picture(data: &[u8]) -> Result<String, Problem> {
    let mut picture = unpacked(data)?;
    if picture.width().max(picture.height()) > SEEN_BY_AGENT {
        picture = picture.thumbnail(SEEN_BY_AGENT, SEEN_BY_AGENT);
    }
    let mut data = png(&picture)?;
    while data.len() > FOR_AGENT {
        picture = picture.thumbnail(picture.width() * 2 / 3, picture.height() * 2 / 3);
        data = png(&picture)?;
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(data))
}

/// The same for a list.
fn small(data: &[u8]) -> Result<Vec<u8>, Problem> {
    let (width, height) = SMALL;
    let picture = unpacked(data)?;
    png(&if picture.width() > width || picture.height() > height {
        picture.thumbnail(width, height)
    } else {
        picture
    })
}

/// A phone takes a picture of so many bytes at most.
const LIGHT: usize = 200 * 1_024;

/// A PNG that is more, for a phone, as the Mac app sends it.
fn light(png: Vec<u8>) -> Result<Vec<u8>, Problem> {
    let mut jpeg = Vec::new();
    // (Where one is clear, a page is white.)
    let picture = unpacked(&png)?.to_rgba8();
    let (width, height) = picture.dimensions();
    let on_white = image::RgbImage::from_fn(width, height, |x, y| {
        let [colours @ .., clear] = picture.get_pixel(x, y).0;
        let part = u32::from(clear);
        image::Rgb(colours.map(|one| ((u32::from(one) * part + 255 * (255 - part)) / 255) as u8))
    });
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&on_white)
        .map_err(|_| unreadable())?;
    Ok(jpeg)
}

/// A picture for the clipboard: whoever takes it from there unpacks it whole.
fn to_copy(data: &[u8]) -> Result<Vec<u8>, Problem> {
    let too_large =
        || Problem::Refused("That picture is too large to copy. Save it instead.".to_owned());
    let reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format();
    let size = reader.map_err(|_| unreadable())?.into_dimensions();
    let (width, height) = size.map_err(|_| unreadable())?;
    if u64::from(width) * u64::from(height) > COPIED_PIXELS {
        return Err(too_large());
    }
    let png = as_png(data)?;
    if png.len() > COPIED {
        return Err(too_large());
    }
    Ok(png)
}

/// A picture that isn't a PNG, as one.
fn as_png(data: &[u8]) -> Result<Vec<u8>, Problem> {
    if data.starts_with(b"\x89PNG") {
        return Ok(data.to_vec());
    }
    png(&unpacked(data)?)
}

/// The file that a version is, or begins with.
fn own(payload: &Payload) -> Result<&Vec<u8>, Problem> {
    (payload.files().get(payload.entry())).ok_or_else(unreadable)
}

fn unreadable() -> Problem {
    Problem::Refused("Aere can't open that picture.".to_owned())
}

fn unpacked(data: &[u8]) -> Result<image::DynamicImage, Problem> {
    let reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format();
    let mut reader = reader.map_err(|_| unreadable())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(UNPACKED);
    reader.limits(limits);
    let picture = reader.decode().map_err(|_| unreadable())?;
    // What becomes of it has four bytes a pixel, whatever this one has.
    if u64::from(picture.width()) * u64::from(picture.height()) > UNPACKED / 4 {
        return Err(unreadable());
    }
    Ok(picture)
}

fn png(picture: &image::DynamicImage) -> Result<Vec<u8>, Problem> {
    let mut png = std::io::Cursor::new(Vec::new());
    // (A PNG has no colours in floating point.)
    image::DynamicImage::from(picture.to_rgba8())
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| unreadable())?;
    Ok(png.into_inner())
}

/// Writes a file of the person's, whole or not at all. What was there goes:
/// they were asked.
fn write(to: &Path, data: &[u8]) -> std::io::Result<()> {
    let folder = to.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut new = tempfile::Builder::new();
    new.prefix(".aere-");
    #[cfg(unix)]
    {
        // As any program's: what the person's settings leave of it.
        use std::os::unix::fs::PermissionsExt as _;
        new.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut new = new.tempfile_in(folder)?;
    std::io::Write::write_all(&mut new, data)?;
    new.persist(to)?;
    Ok(())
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
    opens: Option<Opens>,
    /// It went into the version that this turn already made: that has its card.
    has_joined: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Opens {
    /// The agent asked for it.
    Asked,
    /// It is a new design.
    ByItself,
}

fn note_with_skip(note: &str, reason: &str) -> String {
    let reason = one_line(reason, limits::SPEC_REASON);
    if reason.is_empty() {
        return note.to_owned();
    }
    let suffix = format!(" (skipped spec: {reason})");
    if note.contains(&suffix) {
        return note.to_owned();
    }
    let mut full = format!("{note}{suffix}");
    if full.chars().count() > aere_artifacts::limits::NOTE_CHARACTERS {
        full = full
            .chars()
            .take(aere_artifacts::limits::NOTE_CHARACTERS)
            .collect();
    }
    full
}

fn spec_feedback(
    coverage: &Coverage,
    skip: Option<&str>,
    is_new: bool,
    based_on: Option<&str>,
    pinned: Option<&str>,
) -> String {
    let based = if is_new { based_on } else { Some("existing") };
    let mut line = coverage.factual_line(based, if is_new { pinned } else { None });
    if let Some(reason) = skip
        && !coverage.is_complete()
    {
        let reason = one_line(reason, limits::SPEC_REASON);
        if !reason.is_empty() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&format!("Override recorded: {reason}."));
        }
    }
    if line.is_empty() {
        String::new()
    } else {
        format!("\n{line}")
    }
}

fn resolution_text(handle: &str, outcome: &ResolvedComments, request: &ResolveComments) -> String {
    let list = |numbers: &[u32]| {
        numbers
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let plural = |count: usize| if count == 1 { "" } else { "s" };
    let mut parts: Vec<String> = Vec::new();
    if !outcome.resolved.is_empty() {
        parts.push(format!(
            "Resolved comment{} {}.",
            plural(outcome.resolved.len()),
            list(&outcome.resolved)
        ));
    }
    if !outcome.already_resolved.is_empty() {
        parts.push(format!(
            "Already resolved: {}.",
            list(&outcome.already_resolved)
        ));
    }
    if !outcome.ambiguous.is_empty() {
        parts.push(format!(
            "Ambiguous comment number{} on {handle} (left open): {}.",
            plural(outcome.ambiguous.len()),
            list(&outcome.ambiguous)
        ));
    }
    if !outcome.not_found.is_empty() {
        parts.push(format!(
            "Comment{} not found on {handle}: {}.",
            plural(outcome.not_found.len()),
            list(&outcome.not_found)
        ));
    }
    if let ResolveComments::Present {
        invalid,
        not_an_array,
        ..
    } = request
    {
        if *not_an_array {
            parts.push(
                "Ignored invalid resolve_comments (expected an array of positive integers)."
                    .to_owned(),
            );
        } else if *invalid > 0 {
            parts.push(format!(
                "Ignored {invalid} invalid comment number{}.",
                plural(*invalid)
            ));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" {}", parts.join(" "))
    }
}

/// `files`: what the call hands over. `based_on`: the base and version for lineage.
fn make(
    all: &mut Artifacts,
    by: &By,
    call: Call,
    files: Option<Payload>,
    based_on: Option<(Uuid, u32)>,
    base_handle: Option<String>,
    spec: Option<&ProjectSpec>,
) -> Result<Made, Problem> {
    let now = now_ms();
    match call {
        Call::CreateArtifact {
            title,
            summary,
            open,
            skip_spec_reason,
            ..
        } => {
            let payload = files.ok_or_else(|| Problem::Failed("It has no files.".into()))?;
            let mut coverage = None;
            if let Some(kind_spec) = spec.and_then(|spec| spec.spec(payload.kind())) {
                let checked = Coverage::evaluate(kind_spec, payload.kind(), payload.files());
                if kind_spec.mode == SpecMode::RequireOverride
                    && !checked.is_complete()
                    && skip_spec_reason.is_none()
                {
                    return Err(Problem::Refused(checked.refusal_text()));
                }
                coverage = Some(checked);
            }
            let note = match (&skip_spec_reason, &coverage) {
                (Some(reason), Some(checked)) if !checked.is_complete() => {
                    format!("Skipped spec: {}", one_line(reason, limits::SPEC_REASON))
                }
                _ => String::new(),
            };
            let new = all.create_based_on(
                Uuid::new_v4(),
                &title,
                &summary,
                &payload,
                &by.maker,
                based_on,
                &note,
                now,
            )?;
            let is_design = new.kind.is_design();
            let mut told = as_told(&new, 1, Some(payload.bytes() as u64));
            told.widthless = payload.widthless().to_vec();
            told.based_on = based_on.and_then(|(of, version)| all.lineage(of, version));
            let in_project = by.maker.place != Place::Chats;
            let pinned = if based_on.is_none() {
                all.list(Some(by.maker.place))
                    .ok()
                    .and_then(|all| all.into_iter().find(|one| one.pinned))
                    .map(|one| one.handle())
            } else {
                None
            };
            let spec_note = coverage.map_or_else(String::new, |checked| {
                spec_feedback(
                    &checked,
                    skip_spec_reason.as_deref(),
                    true,
                    base_handle.as_deref(),
                    pinned.as_deref(),
                )
            });
            let mut answer = words::created(&told, in_project, false);
            answer.text.push_str(&payload.diagnostics().note(&[]));
            answer.text.push_str(&spec_note);
            Ok(Made {
                answer,
                changed: Some(new.id),
                news: Some(News {
                    artifact: new,
                    is_new: true,
                    note,
                    opens: if open {
                        Some(Opens::Asked)
                    } else {
                        is_design.then_some(Opens::ByItself)
                    },
                    has_joined: false,
                }),
            })
        }
        Call::UpdateArtifact {
            artifact,
            note,
            title,
            summary,
            file,
            resolve_comments,
            skip_spec_reason,
            ..
        } => {
            let old = all.named(&artifact.to_string(), &by.maker)?;
            let final_payload = match &files {
                Some(incoming)
                    if old.kind.is_design() && (file.is_some() || incoming.is_one_page()) =>
                {
                    let base = all.payload(old.id, old.latest)?;
                    Some(base.with_frame(file.as_deref(), incoming)?)
                }
                Some(incoming) => Some(incoming.clone()),
                None => None,
            };
            let mut save_note = note.clone();
            let mut coverage = None;
            if let (Some(incoming), Some(kind_spec)) =
                (&final_payload, spec.and_then(|spec| spec.spec(old.kind)))
            {
                let checked = Coverage::evaluate(kind_spec, old.kind, incoming.files());
                if kind_spec.mode == SpecMode::RequireOverride
                    && !checked.is_complete()
                    && skip_spec_reason.is_none()
                {
                    return Err(Problem::Slip(checked.refusal_text()));
                }
                if kind_spec.mode == SpecMode::RequireOverride
                    && !checked.is_complete()
                    && let Some(reason) = &skip_spec_reason
                {
                    save_note = note_with_skip(&save_note, reason);
                }
                coverage = Some(checked);
            }
            let change = Change {
                payload: files.as_ref(),
                file: file.as_deref(),
                note: &save_note,
                title: title.as_deref(),
                summary: summary.as_deref(),
            };
            let widthless = match &files {
                None => Vec::new(),
                // (Of one page alone only this can be said: its frame waited for it to know its width.)
                Some(files) if file.is_some() || files.is_one_page() => {
                    let awaits = all.awaits_width(&old, file.as_deref())?;
                    Vec::from_iter(awaits.filter(|_| !files.widthless().is_empty()))
                }
                Some(files) => files.widthless().to_vec(),
            };
            let saved = all.update(old.id, &change, &by.maker, now)?;
            let diagnostics = final_payload
                .as_ref()
                .map_or_else(String::new, |payload| payload.diagnostics().note(&[]));
            let spec_note = coverage.map_or_else(String::new, |checked| {
                spec_feedback(&checked, skip_spec_reason.as_deref(), false, None, None)
            });
            after(
                all,
                by,
                &old,
                saved,
                save_note,
                None,
                widthless,
                diagnostics,
                spec_note,
                resolve_comments.is_present(),
                &resolve_comments,
            )
        }
        Call::EditArtifact {
            artifact,
            note,
            file,
            edits,
            resolve_comments,
            skip_spec_reason,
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
            let final_payload = (|| -> Option<Payload> {
                let latest = all.payload(old.id, old.latest).ok()?;
                let file = file.clone().unwrap_or_else(|| latest.entry().to_owned());
                let text = latest.files().get(&file)?;
                let text = std::str::from_utf8(text).ok()?;
                let name = format!("{} v{}", old.handle(), old.latest);
                let text = aere_artifacts::apply(&edits, text, &name).ok()?;
                latest.with(&file, text.into_bytes()).ok()
            })();
            let mut save_note = note.clone();
            let mut coverage = None;
            if let (Some(incoming), Some(kind_spec)) =
                (&final_payload, spec.and_then(|spec| spec.spec(old.kind)))
            {
                let checked = Coverage::evaluate(kind_spec, old.kind, incoming.files());
                if kind_spec.mode == SpecMode::RequireOverride
                    && !checked.is_complete()
                    && skip_spec_reason.is_none()
                {
                    return Err(Problem::Slip(checked.refusal_text()));
                }
                if kind_spec.mode == SpecMode::RequireOverride
                    && !checked.is_complete()
                    && let Some(reason) = &skip_spec_reason
                {
                    save_note = note_with_skip(&save_note, reason);
                }
                coverage = Some(checked);
            }
            let saved = all.edit(old.id, file.as_deref(), &edits, &save_note, &by.maker, now)?;
            let diagnostics = final_payload
                .as_ref()
                .map_or_else(String::new, |payload| payload.diagnostics().note(&[]));
            let spec_note = coverage.map_or_else(String::new, |checked| {
                spec_feedback(&checked, skip_spec_reason.as_deref(), false, None, None)
            });
            after(
                all,
                by,
                &old,
                saved,
                save_note,
                Some(count),
                Vec::new(),
                diagnostics,
                spec_note,
                resolve_comments.is_present(),
                &resolve_comments,
            )
        }
        _ => Err(Problem::Failed("That is no change of an artifact.".into())),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "artifact save carries file, lineage, diagnostics and comment resolution together"
)]
fn after(
    all: &mut Artifacts,
    by: &By,
    old: &Artifact,
    saved: Saved,
    note: String,
    edits: Option<usize>,
    widthless: Vec<String>,
    diagnostics: String,
    spec_note: String,
    resolves_explicitly: bool,
    resolutions: &ResolveComments,
) -> Result<Made, Problem> {
    let has_joined = matches!(saved, Saved::Joined(_));
    let new = match saved {
        Saved::Version(new) | Saved::Joined(new) => new,
        Saved::NoVersion(now) => {
            let what = if now.title != old.title {
                words::Kept::Renamed
            } else if now.summary != old.summary {
                words::Kept::NewSummary
            } else {
                words::Kept::NoChange
            };
            let mut answer = words::kept(&as_told(&now, now.latest, None), what);
            answer.text.push_str(&diagnostics);
            answer.text.push_str(&spec_note);
            let mut resolved_any = false;
            if resolves_explicitly {
                let numbers = match resolutions {
                    ResolveComments::Present { numbers, .. } => numbers.as_slice(),
                    ResolveComments::Absent => &[],
                };
                let outcome = all.resolve_comments(now.id, numbers, Some(by.maker.chat))?;
                resolved_any = !outcome.resolved.is_empty();
                answer
                    .text
                    .push_str(&resolution_text(&now.handle(), &outcome, resolutions));
            }
            let changed = what != words::Kept::NoChange || resolved_any;
            return Ok(Made {
                answer,
                changed: changed.then_some(now.id),
                news: None,
            });
        }
    };
    if !resolves_explicitly {
        // It is saved, whatever becomes of the comments.
        let update = Update {
            chat: Some(by.maker.chat),
            began_ms: by.began_ms,
            turn_began_ms: by.turn_began_ms,
        };
        if let Err(why) = all.agent_updated(new.id, &update) {
            tracing::warn!(%why, "the comments it answers stay");
        }
    }
    let mut told = as_told(&new, new.latest, None);
    told.widthless = widthless;
    let mut answer = match edits {
        Some(count) => words::edited(&told, count, &note),
        None => words::updated(&told, &note),
    };
    answer.text.push_str(&diagnostics);
    answer.text.push_str(&spec_note);
    if resolves_explicitly {
        let numbers = match resolutions {
            ResolveComments::Present { numbers, .. } => numbers.as_slice(),
            ResolveComments::Absent => &[],
        };
        let outcome = all.resolve_comments(new.id, numbers, Some(by.maker.chat))?;
        answer
            .text
            .push_str(&resolution_text(&new.handle(), &outcome, resolutions));
    }
    // (Of a design, all that this turn changed.)
    let versions = all.versions(new.id).unwrap_or_default();
    let row = versions.into_iter().find(|row| row.version == new.latest);
    let note = row.map_or(note, |row| row.note);
    Ok(Made {
        answer,
        changed: Some(new.id),
        news: Some(News {
            artifact: new,
            is_new: false,
            note,
            opens: None,
            has_joined,
        }),
    })
}

/// The card of one call that makes or changes an artifact, in the chat it came from. Every way out of the call ends it: none is left that
/// says something is being made.
pub(crate) struct Ticket {
    core: Arc<Core>,
    chat: ThreadId,
    card: ArtifactCard,
    kind: Option<Kind>,
    /// What says that it is being made.
    making: Option<ItemId>,
    /// The person has something to hear of if it fails.
    is_known: bool,
}

impl Ticket {
    pub(crate) fn new(core: &Arc<Core>, me: &Thread) -> Self {
        Self {
            core: core.clone(),
            chat: me.id.clone(),
            card: ArtifactCard {
                state: "making".to_owned(),
                artifact: None,
                handle: String::new(),
                title: String::new(),
                kind: None,
                version: 0,
                by: label(me),
                note: String::new(),
                is_from_thread: false,
                is_storage_full: false,
            },
            kind: None,
            making: None,
            is_known: false,
        }
    }

    fn is_of(&mut self, kind: Kind) {
        self.kind = Some(kind);
        self.card.kind = Some(kind.name().to_owned());
        self.is_known = true;
    }

    pub(crate) fn making(&mut self, title: String, kind: Kind) {
        self.is_of(kind);
        self.card.title = title;
        let id = self.failed_before().unwrap_or_default();
        self.making = Some(id.clone());
        drop(self.put(Some(id)));
    }

    /// An agent that tries again does so on the card that says why it couldn't: not a card for each try. Nor for
    /// each other name it tries in a turn, after a few.
    fn failed_before(&self) -> Option<ItemId> {
        const FEW: usize = 3;
        let mut failed = Vec::new();
        self.in_turn(|item, card| {
            if card.state != "refused" || card.artifact.is_some() {
                return None;
            }
            if card.title == self.card.title {
                return Some(item.id.clone());
            }
            failed.push(item.id.clone());
            (failed.len() >= FEW).then(|| failed.swap_remove(0))
        })
    }

    /// One that is there gets no card until it has changed.
    fn changing(&mut self, old: Artifact) {
        self.is_of(old.kind);
        self.card.artifact = Some(old.id.into());
        self.card.handle = old.handle();
        self.card.title = old.title;
        self.card.version = old.latest.into();
    }

    fn put(&self, of: Option<ItemId>) -> CoreResult<oneshot::Receiver<CoreResult<Response>>> {
        let (reply, answer) = oneshot::channel();
        let card = self.card.clone();
        let sent = self
            .core
            .thread_handle(&self.chat)?
            .send(ThreadCmd::ArtifactCard { card, of, reply });
        sent.map_err(|_| internal("thread actor stopped"))?;
        Ok(answer)
    }

    async fn show(&mut self) {
        let of = self.making.take();
        self.is_known = false;
        let shown = match self.put(of) {
            Ok(shown) => shown.await.unwrap_or_else(|_| Err(internal("no answer"))),
            Err(err) => Err(err),
        };
        if let Err(err) = shown {
            tracing::warn!(thread = %self.chat, err = %err.message, "an artifact has no card");
        }
    }

    /// A card in the chat that made it, and one in its coordinator's.
    async fn done(mut self, news: Option<News>) {
        let Some(news) = news else {
            self.is_known = false;
            return;
        };
        let state = if news.is_new { "saved" } else { "updated" };
        self.card = ArtifactCard {
            state: state.to_owned(),
            artifact: Some(news.artifact.id.into()),
            handle: news.artifact.handle(),
            title: news.artifact.title,
            kind: Some(news.artifact.kind.name().to_owned()),
            version: news.artifact.latest.into(),
            note: news.note,
            ..self.card.clone()
        };
        if news.has_joined
            && self.making.is_none()
            && let Some((id, before)) = self.shown_before()
        {
            // The card of that version says so now, and nobody is told of it again.
            if before == "saved" {
                self.card.note.clear();
            }
            self.card.state = before;
            self.making = Some(id);
            return self.show().await;
        }
        self.show().await;
        self.core
            .thread_made_artifact(&self.chat, self.card.clone());
    }

    /// This turn's card of the same version, and what it says of it.
    fn shown_before(&self) -> Option<(ItemId, String)> {
        self.in_turn(|item, card| {
            let is_its = card.artifact == self.card.artifact
                && card.version == self.card.version
                && matches!(&*card.state, "saved" | "updated");
            is_its.then_some((item.id.clone(), card.state))
        })
    }

    /// The newest of this turn's cards of artifacts that `which` takes.
    fn in_turn<T>(
        &self,
        mut which: impl FnMut(&loft_protocol::Item, ArtifactCard) -> Option<T>,
    ) -> Option<T> {
        let mut turn = None;
        let of_turn = |item: loft_protocol::Item| {
            // (Without a turn: only right after it.)
            let is_first = turn.is_none();
            let is_same = *turn.get_or_insert(item.turn_id.clone()) == item.turn_id;
            if !is_first && (item.turn_id.is_none() || !is_same) {
                return Some(None);
            }
            let card = crate::projects::artifact_on(&item.body)?;
            which(&item, card).map(Some)
        };
        let found = self
            .core
            .with_store(|s| s.find_item_newest_first(&self.chat, of_turn));
        found.ok().flatten().flatten()
    }

    fn refuse(&mut self, why: &str) {
        self.card.state = "refused".to_owned();
        self.card.note = why.to_owned();
        self.card.is_storage_full = aere_artifacts::is_full(why);
    }

    async fn couldnt(mut self, why: &Problem) {
        let is_slip = matches!(why, Problem::Slip(_));
        if self.making.is_none() && (is_slip || !self.is_known) {
            self.is_known = false;
            return;
        }
        self.refuse(why.words());
        self.show().await;
    }
}

impl Drop for Ticket {
    /// The call ended before it was through.
    fn drop(&mut self) {
        if let Some(of) = self.making.take() {
            self.refuse(INTERRUPTED);
            _ = self.put(Some(of));
        }
    }
}

/// On the card of what was being made when its call ended, or Aere.
pub(crate) const INTERRUPTED: &str = "It stopped before this was saved.";

fn seconds_since(at_ms: i64) -> u64 {
    u64::try_from((now_ms() - at_ms) / 1_000).unwrap_or_default()
}

/// What an agent looks at.
enum Seen {
    Rows(aere_tools::Answer),
    One(words::Read),
    /// The file of a picture goes with it, still to be unpacked.
    Picture(words::Read, Vec<u8>),
}

fn look(
    all: &mut Artifacts,
    by: &By,
    call: Call,
    spec: Option<&ProjectSpec>,
) -> Result<Seen, Problem> {
    match call {
        Call::ListArtifacts {
            last,
            made_by,
            words,
        } => {
            let mut list = all.list(Some(by.maker.place))?;
            let pinned: Vec<String> = list
                .iter()
                .filter(|one| one.pinned)
                .map(|one| one.handle())
                .collect();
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
                pinned: one.pinned,
                lineage: one
                    .based_on
                    .and_then(|(of, version)| all.lineage(of, version)),
            });
            let rows: Vec<_> = rows.collect();
            let header = spec.and_then(|spec| spec.summary_line(&pinned));
            Ok(Seen::Rows(words::list_with_header(
                &rows,
                last,
                header.as_deref(),
                nonce(),
            )))
        }
        Call::ReadArtifact {
            artifact,
            file,
            version,
            offset,
            limit,
            ..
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
            let mut picture = None;
            let body = if found.kind == Kind::Image && this.is_some() && name == entry {
                let data = all.file(found.id, version, &entry)?;
                picture = Some(data.ok_or_else(|| {
                    Problem::Failed(format!("{artifact} lost the file of v{version}."))
                })?);
                words::Body::Picture(String::new())
            } else if found.kind == Kind::Video && this.is_some() && name == entry {
                words::Body::Binary
            } else {
                let read = all.read_range(&found, Some(version), file.as_deref(), offset, limit)?;
                // (Of a part it doesn't know what the person changed in the rest.)
                if found.kind.is_typed_in() {
                    if read.covers_all() {
                        all.agent_reads(&found, version, &name, &by.maker)?;
                    } else {
                        all.agent_reads_range(
                            &found,
                            version,
                            &name,
                            read.offset,
                            read.end,
                            read.total,
                            &by.maker,
                        )?;
                    }
                }
                words::Body::Text {
                    text: read.text,
                    offset: read.offset,
                    end: read.end,
                    total: read.total,
                }
            };
            let past = history.iter().rev().map(|one| words::Past {
                version: one.version as usize,
                made_by: one.made_by.clone(),
                seconds_ago: seconds_since(one.created_ms),
                note: one.note.clone(),
            });
            let wrongs = lock(&by.wrongs).get(&found.id).cloned();
            let read = words::Read {
                version: as_told(&found, version, None),
                latest: found.latest as usize,
                file: name,
                body,
                files: all.files(found.id, version)?,
                history: past.collect(),
                page_errors: wrongs
                    .filter(|(of, _)| *of == version)
                    .map(|(_, wrongs)| wrongs)
                    .unwrap_or_default(),
            };
            Ok(match picture {
                Some(file) => Seen::Picture(read, file),
                None => Seen::One(read),
            })
        }
        _ => Err(Problem::Failed("That is no look at an artifact.".into())),
    }
}

fn read_spec_file(path: &Path) -> Option<ProjectSpec> {
    let facts = std::fs::symlink_metadata(path).ok()?;
    if !facts.file_type().is_file() || facts.len() > 64 * 1_024 {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    ProjectSpec::parse(&data)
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

    /// Aere ended while this was made: what its card says if it was saved before that. (Only as Aere starts, when nobody works on them yet.)
    pub(crate) fn was_saved(
        &self,
        card: &ArtifactCard,
        item: &loft_protocol::Item,
    ) -> Option<ArtifactCard> {
        let (file, chat) = (
            self.opts().artifacts_file.as_ref()?,
            uuid(item.thread_id.as_str()).ok()?,
        );
        let mut open = lock(&self.shelf.store);
        if open.is_none() {
            *open = Some(Artifacts::open(file).ok()?);
        }
        let there = open.as_ref()?.list(None).ok()?;
        let made = there.into_iter().find(|made| {
            made.chat == chat && made.title == card.title && made.created_ms >= item.updated_at_ms
        })?;
        Some(ArtifactCard {
            state: "saved".to_owned(),
            artifact: Some(made.id.into()),
            handle: made.handle(),
            title: made.title,
            kind: Some(made.kind.name().to_owned()),
            version: made.latest.into(),
            ..card.clone()
        })
    }

    /// Reads what an agent hands over, for no longer than it can wait.
    async fn handed_over(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        content: Content,
        kind: Kind,
        turn: Turn,
    ) -> Result<Payload, Problem> {
        let (core, readers) = (self.clone(), self.shelf.reading.clone());
        let (me, project) = (me.clone(), project.clone());
        let read = async {
            // Both stay with the reading, however long that takes.
            let reader = match content {
                Content::Text(_) => None,
                Content::Path(_) => Some(readers.acquire_owned().await),
            };
            let read = tokio::task::spawn_blocking(move || {
                let _until_read = (turn, reader);
                match content {
                    Content::Text(text) => Payload::from_content(&text, kind),
                    Content::Path(path) => core.folders_of(&me, &project).read(&path, kind),
                }
            });
            let failed = || Problem::Failed("Aere couldn't read that.".to_owned());
            read.await.unwrap_or_else(|_| Err(failed()))
        };
        let read = tokio::time::timeout(READ_WITHIN, read).await;
        read.unwrap_or_else(|_| Err(Problem::Refused("Reading that takes too long.".into())))
    }

    pub(crate) async fn light_picture(&self, png: Vec<u8>) -> Option<Vec<u8>> {
        if png.len() <= LIGHT {
            return Some(png);
        }
        self.on_picture(move || light(png)).await.ok()
    }

    /// Works on a picture, which may take much memory: one at a time.
    pub(crate) async fn on_picture<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, Problem> + Send + 'static,
    ) -> Result<T, Problem> {
        let turn = self.shelf.unpacking.clone().acquire_owned().await;
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        });
        done.await.unwrap_or_else(|_| Err(unreadable()))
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

    /// The project's optional artifact spec (Project Kit file, else `.aere/artifacts.json`).
    pub(crate) fn artifact_spec(&self, project: &Project) -> Option<ProjectSpec> {
        if self.is_chats(project) {
            return None;
        }
        let id = Uuid::parse_str(project.id.as_str()).ok()?;
        let paths = self.opts().paths.as_ref()?;
        let kit = paths
            .kits_dir()
            .join(id.to_string())
            .join("artifact-spec.json");
        if let Some(spec) = read_spec_file(&kit) {
            return Some(spec);
        }
        let root = project
            .folders
            .first()
            .map(|folder| PathBuf::from(&folder.path))
            .unwrap_or_else(|| PathBuf::from(&project.root_path));
        read_spec_file(&root.join(".aere").join("artifacts.json"))
    }

    /// Reads and overlays a `based_on` base artifact's version.
    async fn load_based_on(
        &self,
        by: &By,
        requested: &BasedOn,
        kind: Kind,
    ) -> Result<(Artifact, u32, Payload), Problem> {
        let name = requested.artifact.to_string();
        let maker = by.maker.clone();
        let requested_version = requested.version;
        self.on_shelf(move |all| {
            let base = all.named(&name, &maker)?;
            if base.kind != kind {
                return Err(Problem::Refused(format!(
                    "{} is a {}; use kind: {} with based_on.",
                    base.handle(),
                    base.kind.name(),
                    base.kind.name()
                )));
            }
            let version = requested_version.unwrap_or(base.latest);
            let kept = all.versions(base.id)?;
            if !kept.iter().any(|one| one.version == version) {
                let kept = kept
                    .iter()
                    .map(|one| format!("v{}", one.version))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(Problem::Refused(format!(
                    "{} has no v{version} (kept: {kept}).",
                    base.handle()
                )));
            }
            let payload = all.payload(base.id, version)?;
            Ok((base, version, payload))
        })
        .await
    }

    /// Reads an overlay `path` on top of a base payload, under the same read limits.
    async fn overlaid(
        &self,
        me: &Thread,
        project: &Project,
        path: String,
        base: Payload,
        turn: Turn,
    ) -> Result<Payload, Problem> {
        let folders = self.folders_of(me, project);
        let readers = self.shelf.reading.clone();
        let read = async {
            let reader = Some(readers.acquire_owned().await);
            let read = tokio::task::spawn_blocking(move || {
                let _until_read = (turn, reader);
                folders.overlay(&path, &base)
            });
            read.await
                .unwrap_or_else(|_| Err(Problem::Failed("Aere couldn't read that.".to_owned())))
        };
        tokio::time::timeout(READ_WITHIN, read)
            .await
            .unwrap_or_else(|_| Err(Problem::Refused("Reading that takes too long.".into())))
    }

    /// Where files of `me`'s agent may come from. Blocking.
    fn folders_of(&self, me: &Thread, project: &Project) -> Folders {
        let base = PathBuf::from(&me.cwd);
        let mut roots = Vec::new();
        // Its own copy, or a chat's own folder.
        if let Some(own) = self.in_aeres(&base) {
            roots.push((base.clone(), own));
        }
        for given in self.agreed_folders(me, project) {
            let place = self.in_aeres(&given).unwrap_or_else(|| given.clone());
            if roots.iter().all(|(_, root)| *root != place) {
                roots.push((given, place));
            }
        }
        Folders {
            base,
            home: std::env::home_dir(),
            roots,
            closed: self.private_dir(),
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
                turn_ms: turns.last().map(|turn| turn.started_at_ms),
            },
            began_ms,
            turn_began_ms: turns.last().map(|turn| turn.started_at_ms),
            wrongs: self.shelf.wrongs.clone(),
        };
        let turn = self.shelf.turn_of(by.maker.chat).await;
        let turn = turn.map_err(for_agent)?;
        if !matches!(call, Call::ListArtifacts { .. } | Call::ReadArtifact { .. }) {
            return self.change_for_agent(me, project, by, call, turn).await;
        }
        let looks_at = match &call {
            Call::ReadArtifact {
                artifact,
                file,
                version,
                picture: true,
                ..
            } => Some((*artifact, file.clone(), *version)),
            _ => None,
        };
        if let Some((name, file, version)) = looks_at {
            let maker = by.maker.clone();
            let is_image = self
                .on_shelf(move |all| Ok(all.named(&name.to_string(), &maker)?.kind == Kind::Image));
            // (One of those is its picture.)
            if !is_image.await.map_err(for_agent)? {
                // What it takes is the browser's, not the store's.
                drop(turn);
                let version = version.map(|version| u32::try_from(version).unwrap_or(u32::MAX));
                return self.look_for_agent(by.maker, name, file, version).await;
            }
        }
        let spec = self.artifact_spec(project);
        let looked = self
            .on_shelf(move |all| look(all, &by, call, spec.as_ref()))
            .await;
        Ok(match looked.map_err(for_agent)? {
            Seen::Rows(answer) => answer,
            Seen::One(read) => words::read(read, nonce()),
            Seen::Picture(mut read, file) => {
                let seen = self.on_picture(move || picture(&file)).await;
                read.body = words::Body::Picture(seen.map_err(for_agent)?);
                words::read(read, nonce())
            }
        })
    }

    /// The person sees a card of what was saved, and of what couldn't be. (A call that is only written wrong is between Aere and the agent.)
    async fn change_for_agent(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        by: By,
        call: Call,
        turn: Turn,
    ) -> Done {
        let mut card = Ticket::new(self, me);
        if let Call::CreateArtifact { title, kind, .. } = &call {
            card.making(aere_artifacts::title_line(title), from_tool(*kind));
        }
        let done = self.changed_for_agent(me, project, by, call, turn, &mut card);
        match done.await {
            Ok((answer, news)) => {
                card.done(news).await;
                Ok(answer)
            }
            Err(why) => {
                card.couldnt(&why).await;
                Err(for_agent(why))
            }
        }
    }

    async fn changed_for_agent(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        by: By,
        call: Call,
        turn: Turn,
        card: &mut Ticket,
    ) -> Result<(aere_tools::Answer, Option<News>), Problem> {
        if let Call::UpdateArtifact { artifact, .. } | Call::EditArtifact { artifact, .. } = &call {
            let (name, maker) = (artifact.to_string(), by.maker.clone());
            // No such one: nothing of the person's was to change.
            let old = self.on_shelf(move |all| all.named(&name, &maker)).await;
            card.changing(old?);
        }
        let (files, based_on, base_handle) = match &call {
            Call::CreateArtifact {
                content,
                kind,
                based_on: requested,
                ..
            } => {
                let kind = from_tool(*kind);
                if let Some(requested) = requested {
                    let (base, version, base_payload) =
                        self.load_based_on(&by, requested, kind).await?;
                    let payload = match content {
                        None => base_payload.clone(),
                        Some(Content::Text(text)) => {
                            let incoming = Payload::from_content(text, kind)?;
                            Payload::overlay_payload(&base_payload, &incoming)?
                        }
                        Some(Content::Path(path)) => {
                            self.overlaid(
                                me,
                                project,
                                path.clone(),
                                base_payload.clone(),
                                turn.clone(),
                            )
                            .await?
                        }
                    };
                    (
                        Some(payload),
                        Some((base.id, version)),
                        Some(format!("{} v{version}", base.handle())),
                    )
                } else {
                    let payload = match content {
                        Some(content) => {
                            let files =
                                self.handed_over(me, project, content.clone(), kind, turn.clone());
                            Some(files.await?)
                        }
                        None => None,
                    };
                    (payload, None, None)
                }
            }
            Call::UpdateArtifact { content, .. } => {
                let files = match (content.clone(), card.kind) {
                    (Some(content), Some(kind)) => {
                        let files = self.handed_over(me, project, content, kind, turn.clone());
                        Some(files.await?)
                    }
                    _ => None,
                };
                (files, None, None)
            }
            _ => (None, None, None),
        };
        let spec = self.artifact_spec(project);
        let made = self
            .on_shelf(move |all| make(all, &by, call, files, based_on, base_handle, spec.as_ref()))
            .await?;
        if let Some(id) = made.changed {
            let opens = made.news.as_ref().and_then(|news| news.opens);
            let opens = opens.map(|how| (me.id.clone(), how == Opens::ByItself));
            self.artifact_news(&project.id, id, opens);
        }
        Ok((made.answer, made.news))
    }

    pub(crate) fn artifact_changed(&self, project: &ProjectId, artifact: Uuid) {
        self.artifact_news(project, artifact, None);
    }

    /// `opens`: it would like to be open beside that chat, by itself or because its agent said so.
    fn artifact_news(&self, project: &ProjectId, artifact: Uuid, opens: Option<(ThreadId, bool)>) {
        let (open_in, by_itself) =
            opens.map_or((None, false), |(chat, by_itself)| (Some(chat), by_itself));
        let changed = Event::ArtifactsChanged {
            project_id: project.clone(),
            artifact_id: ArtifactId(artifact.to_string()),
            open_in,
            by_itself,
        };
        if let Err(err) = self.commit(vec![changed]) {
            tracing::warn!(err = %err.message, "windows don't hear of an artifact");
        }
        if let Some(canvas) = self.canvas_of(artifact) {
            canvas.changed();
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

    /// An artifact and `version` of it, with what the person changed a moment
    /// ago on its canvas: the one that was the latest is the latest then too.
    pub(crate) async fn settled(
        &self,
        id: &ArtifactId,
        version: u32,
    ) -> CoreResult<(Artifact, u32)> {
        let before = self.artifact(id).await?;
        if self.canvas_of(before.id).is_none() {
            return Ok((before, version));
        }
        self.settles_canvas(before.id).await;
        let now = self.artifact(id).await?;
        let is_latest = version == before.latest;
        let version = if is_latest { now.latest } else { version };
        Ok((now, version))
    }

    pub(crate) async fn list_artifacts(&self, project: &ProjectId) -> CoreResult<Response> {
        let of = self.project(project)?;
        let place = self.place_of(&of)?;
        let list =
            self.for_person(move |all| Ok((all.list(Some(place))?, all.sizes(Some(place))?)));
        let (list, sizes) = list.await?;
        let list = list.into_iter().map(|one| info(one, of.id.clone(), &sizes));
        Ok(Response::Artifacts {
            artifacts: list.collect(),
        })
    }

    pub(crate) async fn list_all_artifacts(&self) -> CoreResult<Response> {
        let list = self.for_person(|all| Ok((all.list(None)?, all.sizes(None)?)));
        let (list, sizes) = list.await?;
        let mut projects = HashMap::new();
        let list = list.into_iter().filter_map(|one| {
            // (One whose project is being removed has none any more.)
            let project = projects
                .entry(one.place)
                .or_insert_with(|| self.project_of_place(one.place).ok().map(|of| of.id));
            Some(info(one, project.clone()?, &sizes))
        });
        Ok(Response::Artifacts {
            artifacts: list.collect(),
        })
    }

    pub(crate) async fn read_artifact(&self, id: &ArtifactId) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        let project = self.project_of_place(artifact.place)?.id;
        let wrongs = lock(&self.shelf.wrongs).get(&artifact.id).cloned();
        let page_errors = wrongs
            .filter(|(of, _)| *of == artifact.latest)
            .map(|(_, wrongs)| wrongs)
            .unwrap_or_default();
        self.for_person(move |all| {
            let comments = all.comments(artifact.id)?;
            let bytes = all.used_bytes(Some(artifact.id))?;
            let sizes = HashMap::from([(artifact.id, bytes)]);
            Ok(Response::Artifact {
                versions: versions(all, &artifact)?,
                comments: comments.into_iter().map(comment).collect(),
                artifact: info(artifact, project, &sizes),
                page_errors,
                added_comment: None,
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
        self.settles_canvas(artifact.id).await;
        let artifact = self.artifact(id).await.unwrap_or(artifact);
        let place = artifact.place;
        let changed = self.for_person(move |all| change(all, &artifact)).await?;
        self.artifact_changed(&self.project_of_place(place)?.id, changed);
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

    pub(crate) async fn pin_artifact(&self, id: &ArtifactId, pinned: bool) -> CoreResult<Response> {
        self.change_artifact(id, move |all, one| Ok(all.set_pinned(one.id, pinned)?.id))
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
        let (_, version) = self.settled(id, version).await?;
        self.change_artifact(id, move |all, one| {
            Ok(all.duplicate(one.id, version, Uuid::new_v4(), now_ms())?.id)
        })
        .await
    }

    pub(crate) async fn delete_artifact(self: &Arc<Self>, id: &ArtifactId) -> CoreResult<Response> {
        let artifact = self.artifact(id).await?;
        // (It may come back.)
        self.settles_canvas(artifact.id).await;
        let (id, project) = (artifact.id, self.project_of_place(artifact.place)?.id);
        let number = self.shelf.deletions.fetch_add(1, Ordering::Relaxed);
        lock(&self.shelf.leaving).insert(id, number);
        self.for_person(move |all| {
            all.hide(id);
            Ok(())
        })
        .await?;
        self.pages.close_artifact(id);
        self.shelf.forget(&[id]);
        self.artifact_changed(&project, id);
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
        self.artifact_changed(&self.project_of_place(place)?.id, of);
        self.read_artifact(id).await
    }

    async fn forget_artifacts_named(&self, ids: Vec<Uuid>) {
        let its = ids.clone();
        let gone = self.on_shelf(move |all| {
            for id in ids {
                all.delete(id)?;
            }
            Ok(())
        });
        if let Err(why) = gone.await {
            // Hidden until the next start, and back then.
            return tracing::warn!(%why, "a deleted artifact stays");
        }
        for id in its {
            self.forgets_aside(id).await;
            if let Some(place) = self.placed_artifacts() {
                let dir = place.join(id.to_string());
                let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
            }
        }
    }

    /// The daemon ends: what the person deleted has no Undo any more.
    pub(crate) async fn settle_artifacts(&self) {
        let leaving: Vec<Uuid> = lock(&self.shelf.leaving)
            .drain()
            .map(|(id, _)| id)
            .collect();
        if !leaving.is_empty() {
            let gone = self.forget_artifacts_named(leaving);
            if tokio::time::timeout(SETTLES_WITHIN, gone).await.is_err() {
                tracing::warn!("deleted artifacts stay");
            }
        }
    }

    /// How many a project has, and how much they take.
    pub(crate) async fn count_artifacts(&self, project: &Project) -> CoreResult<(u32, u64)> {
        if self.opts().artifacts_file.is_none() {
            return Ok((0, 0));
        }
        let Place::Project(id) = self.place_of(project)? else {
            return Ok((0, 0));
        };
        let count = self.for_person(move |all| {
            let its = all.list(Some(Place::Project(id)))?;
            let sizes = all.sizes(Some(Place::Project(id)))?;
            let bytes = its.iter().filter_map(|one| sizes.get(&one.id)).sum();
            Ok((its.len() as u32, bytes))
        });
        count.await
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
        let gone = self.for_person(move |all| {
            let its = all.list(Some(Place::Project(id)))?;
            let its: Vec<Uuid> = its.into_iter().map(|one| one.id).collect();
            if is_over {
                all.delete_project(id)?;
            } else {
                for id in &its {
                    all.delete(*id)?;
                }
            }
            Ok(its)
        });
        let gone = gone.await?;
        self.shelf.forget(&gone);
        for id in gone {
            self.pages.close_artifact(id);
            self.forgets_aside(id).await;
        }
        Ok(())
    }

    // MARK: Its page

    /// What a page needs to show `version` (`None`: the latest, of a design or
    /// a document the one that the person changes), or a design's page `play`, and the
    /// browser it is shown in: all artifacts are in one, and nothing else is.
    pub(crate) async fn showing(
        self: &Arc<Self>,
        artifact: &Artifact,
        (version, play): (Option<u32>, Option<&str>),
    ) -> CoreResult<(ArtifactRequest, PathBuf, Option<String>)> {
        let profile = self.browser_home().ok_or_else(|| {
            ErrorBody::new(ErrorCode::Unsupported, "The browser isn't available here.")
        })?;
        let profile = profile.join("artifacts");
        let is_live = artifact.kind.is_typed_in() && version.is_none() && play.is_none();
        let (id, version) = (artifact.id, version.unwrap_or(artifact.latest));
        let shown = self.for_person(move |all| all.show(id, version, Origin::Web));
        let shown = shown.await?.ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::NotFound,
                format!("There is no version {version}."),
            )
        })?;
        let shown = match play {
            Some(file) => match shown.clone().playing(file) {
                Some(shown) => shown,
                // (Another version need not have that frame.)
                None => {
                    let design = self
                        .on_shelf(move |all| all.file(id, version, aere_artifacts::DESIGN_FILE));
                    let design = design.await.map_err(for_person)?.unwrap_or_default();
                    let first = aere_artifacts::Design::read(&design).frames.into_iter();
                    let mut first = first.filter_map(|frame| shown.clone().playing(&frame.file));
                    first.next().ok_or_else(isnt_there)?
                }
            },
            None => shown,
        };
        let told = Told {
            core: Arc::downgrade(self),
            project: self.project_of_place(artifact.place)?.id,
            wrongs: self.shelf.wrongs.clone(),
            tells: self.shelf.tells.clone(),
        };
        if version == artifact.latest {
            told.is_at(id, version);
        }
        let host = Showing {
            told,
            shown: shown.clone(),
            live: is_live.then(Live::default),
        };
        let request = ArtifactRequest {
            thread: ThreadId(artifact.chat.to_string()),
            shown,
            is_live,
            host: Arc::new(host),
            width: 0,
            height: 0,
            scale: 1.,
            is_dark: false,
        };
        let (profile, program) = self.browser_with(profile)?;
        Ok((request, profile, program))
    }

    pub(crate) async fn open_artifact(
        self: &Arc<Self>,
        id: &ArtifactId,
        version: Option<u32>,
        play: Option<&str>,
        (width, height, scale): (u32, u32, f32),
        is_dark: bool,
    ) -> CoreResult<Response> {
        let mut artifact = self.artifact(id).await?;
        if play.is_some() {
            // (With what was changed on it a moment ago.)
            self.settles_canvas(artifact.id).await;
            artifact = self.artifact(id).await?;
        }
        let (request, profile, program) = self.showing(&artifact, (version, play)).await?;
        let request = ArtifactRequest {
            width,
            height,
            scale,
            is_dark,
            ..request
        };
        let bus = self.bus.clone();
        let open = (self.pages).open_artifact(request, program.as_deref(), &profile, bus);
        let page = open.await?;
        // It may have been deleted meanwhile.
        if let Err(gone) = self.artifact(id).await {
            self.pages.close_artifact(artifact.id);
            return Err(gone);
        }
        Ok(Response::Page { page })
    }

    async fn draw_artifact(
        self: &Arc<Self>,
        artifact: &Artifact,
        version: u32,
        what: Drawing,
    ) -> CoreResult<Vec<u8>> {
        // (Tests share their computer with many others.)
        let within = match what {
            _ if cfg!(test) => 60,
            Drawing::Small => 5,
            Drawing::Png | Drawing::Pdf | Drawing::Sheet { .. } => 15,
        };
        let within = Duration::from_secs(within);
        let (request, profile, program) = self.showing(artifact, (Some(version), None)).await?;
        let (program, bus) = (program.as_deref(), self.bus.clone());
        let drawn = (self.pages).draw_artifact(request, what, within, program, &profile, bus);
        Ok(drawn.await?.0)
    }

    pub(crate) async fn artifact_picture(
        self: &Arc<Self>,
        id: &ArtifactId,
    ) -> CoreResult<Response> {
        let none = || ErrorBody::new(ErrorCode::NotFound, "It has no picture.");
        let _one_at_a_time = self.shelf.drawing.lock().await;
        // (Whoever drew before may have drawn this one.)
        let artifact = self.artifact(id).await?;
        let (id, version) = (artifact.id, artifact.latest);
        let kept = self.for_person(move |all| Ok((all.picture(id)?, all.shows(id)?)));
        let (kept, shows) = kept.await?;
        let old = match kept {
            Some((png, false)) => return Ok(Response::Picture { png: png.into() }),
            // (A design changed since: better than none.)
            Some((png, true)) => Some(png),
            None => None,
        };
        let none = || match old.clone() {
            Some(png) => Ok(Response::Picture { png: png.into() }),
            None => Err(none()),
        };
        let tries = match lock(&self.shelf.undrawn).get(&id) {
            Some((of, tries)) if *of == shows => *tries,
            _ => 0,
        };
        if tries >= TRIES {
            return none();
        }
        let drawn = if artifact.kind == Kind::Image {
            let payload = self.for_person(move |all| all.payload(id, version)).await?;
            let small = self.on_picture(move || small(own(&payload)?));
            small.await.map_err(|why| internal(why.words()))
        } else {
            self.draw_artifact(&artifact, version, Drawing::Small).await
        };
        let png = match drawn {
            Ok(png) => png,
            // It has nothing to do with this one, and may be over soon.
            Err(err) if err.code != ErrorCode::Internal => return Err(err),
            Err(err) => {
                // Its page closes with it.
                self.artifact(&ArtifactId(id.to_string())).await?;
                tracing::debug!(err = %err.message, "an artifact has no picture");
                lock(&self.shelf.undrawn).insert(id, (shows, tries + 1));
                return none();
            }
        };
        let picture = png.clone();
        let kept = self
            .for_person(move |all| {
                // (Else it is of something in between, and drawn once more.)
                Ok(all.shows(id)? == shows && all.set_picture(id, shows, &picture)?)
            })
            .await?;
        // A phone shows it in its list.
        if kept && let Ok(project) = self.project_of_place(artifact.place) {
            self.artifact_changed(&project.id, id);
        }
        Ok(Response::Picture { png: png.into() })
    }

    /// `frame`: the page of a design that is copied as a picture.
    pub(crate) async fn copy_artifact(
        self: &Arc<Self>,
        id: &ArtifactId,
        version: u32,
        frame: Option<&str>,
    ) -> CoreResult<Response> {
        let (artifact, version) = self.settled(id, version).await?;
        if artifact.kind.is_design() {
            let _one_at_a_time = self.shelf.saving.lock().await;
            let png = self.frame_picture(&artifact, version, frame).await?;
            let png = self.on_picture(move || to_copy(&png)).await;
            let png = Some(png.map_err(for_person)?.into());
            return Ok(Response::ArtifactCopy { text: None, png });
        }
        let (id, kind) = (artifact.id, artifact.kind);
        if kind == Kind::Video {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "Videos can’t be copied to the clipboard. Save it instead.",
            ));
        }
        let payload = self.for_person(move |all| all.payload(id, version)).await?;
        let (mut text, mut png) = (None, None);
        if kind == Kind::Image {
            let picture = self.on_picture(move || to_copy(own(&payload)?)).await;
            png = Some(picture.map_err(for_person)?.into());
        } else {
            let own = own(&payload).map_err(for_person)?;
            text = Some(String::from_utf8_lossy(own).into_owned());
        }
        Ok(Response::ArtifactCopy { text, png })
    }

    /// Agents can write where temporary files go, and this isn't one of theirs.
    fn placed_artifacts(&self) -> Option<PathBuf> {
        Some(
            self.opts
                .paths
                .as_ref()?
                .private_dir()
                .join("artifact-files"),
        )
    }

    pub(crate) fn forget_placed_artifacts(&self) {
        if let Some(place) = self.placed_artifacts()
            && let Err(err) = std::fs::remove_dir_all(&place)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%err, "copies of artifacts are left");
        }
    }

    pub(crate) async fn place_artifact(
        self: &Arc<Self>,
        id: &ArtifactId,
        version: u32,
    ) -> CoreResult<Response> {
        let (artifact, version) = self.settled(id, version).await?;
        let (of, kind) = (artifact.id, artifact.kind);
        let place = self.placed_artifacts().ok_or_else(isnt_there)?;
        // One of each artifact; videos stay immutable per version so concurrent viewers never collide.
        let _one_at_a_time = self.shelf.placing.lock().await;
        if kind == Kind::Video {
            let entry = self
                .for_person(move |all| {
                    let versions = all.versions(of)?;
                    Ok(versions
                        .into_iter()
                        .find(|one| one.version == version)
                        .map(|one| one.entry))
                })
                .await?
                .ok_or_else(isnt_there)?;
            let name = aere_artifacts::file_name(&artifact.title, &Format::Video.extension(&entry));
            let to = tokio::task::spawn_blocking(move || {
                loft_config::private_dir(&place)?;
                let artifact_dir = place.join(of.to_string());
                loft_config::private_dir(&artifact_dir)?;
                let version_dir = artifact_dir.join(format!("v{version}"));
                loft_config::private_dir(&version_dir)?;
                Ok::<_, std::io::Error>(version_dir.join(name))
            })
            .await
            .map_err(internal)?
            .map_err(internal)?;
            let text = to.to_string_lossy().into_owned();
            let exists = tokio::task::spawn_blocking({
                let to = to.clone();
                move || to.is_file()
            })
            .await
            .map_err(internal)?;
            if !exists {
                self.save_artifact(id, version, ArtifactFormat::Video, None, to)
                    .await?;
            }
            return Ok(Response::Text { text });
        }
        let payload = self.for_person(move |all| all.payload(of, version)).await?;
        // Its own form is the first. (A design is its pages.)
        let mut form = aere_artifacts::formats(kind, payload.entry(), payload.files().len());
        form.retain(|form| !kind.is_design() || *form == Format::Folder);
        let form = *form.first().ok_or_else(isnt_there)?;
        let name = match form {
            Format::Folder => aere_artifacts::folder_name(&artifact.title),
            _ => aere_artifacts::file_name(&artifact.title, &form.extension(payload.entry())),
        };
        let place = tokio::task::spawn_blocking(move || {
            loft_config::private_dir(&place)?;
            let place = place.join(of.to_string());
            match std::fs::remove_dir_all(&place) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
            loft_config::private_dir(&place).map(|()| place)
        });
        let to = place.await.map_err(internal)?.map_err(internal)?.join(name);
        let text = to.to_string_lossy().into_owned();
        self.save_artifact(id, version, format_of(form), None, to)
            .await?;
        Ok(Response::Text { text })
    }

    pub(crate) async fn save_artifact(
        self: &Arc<Self>,
        id: &ArtifactId,
        version: u32,
        format: ArtifactFormat,
        frame: Option<&str>,
        to: PathBuf,
    ) -> CoreResult<Response> {
        if !to.is_absolute() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "It needs a place."));
        }
        let (artifact, version) = self.settled(id, version).await?;
        let (id, kind) = (artifact.id, artifact.kind);
        let payload = self.for_person(move |all| all.payload(id, version)).await?;
        let can = aere_artifacts::formats(kind, payload.entry(), payload.files().len());
        let as_what = can.into_iter().find(|can| format_of(*can) == format);
        let as_what = as_what
            .ok_or_else(|| ErrorBody::new(ErrorCode::BadRequest, "It can't be saved as that."))?;
        // The name may be an agent's, and by its end a program opens it.
        let ending = as_what.extension(payload.entry());
        let ends = to.extension().and_then(|end| end.to_str());
        let same = |end: &str| match end.to_ascii_lowercase().as_str() {
            "jpeg" => "jpg".to_owned(),
            end => end.to_owned(),
        };
        // (On a Mac a folder with an ending is opened like a file.)
        if ending.is_empty() && ends.is_some_and(|end| end.starts_with(char::is_alphabetic)) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "A folder's name can't end like a file's.",
            ));
        }
        if !ending.is_empty() && ends.map(same) != Some(same(&ending)) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("Its name has to end in “.{ending}”."),
            ));
        }
        let mut folder = None;
        let drawing = match format {
            _ if kind.is_design() => None,
            ArtifactFormat::Pdf => Some(Drawing::Pdf),
            ArtifactFormat::Png if kind != Kind::Image => Some(Drawing::Png),
            _ => None,
        };
        let payload = Arc::new(payload);
        let drawn = match drawing {
            None if kind.is_design() => {
                let _one_at_a_time = self.shelf.saving.lock().await;
                match self.design_as(&artifact, version, format, frame).await? {
                    Some(DesignFile::One(file)) => Some(file),
                    Some(DesignFile::Folder(files)) => {
                        folder = Some(files);
                        None
                    }
                    None => None,
                }
            }
            None if format == ArtifactFormat::Png => {
                let payload = payload.clone();
                let png = self.on_picture(move || as_png(own(&payload)?)).await;
                Some(png.map_err(for_person)?)
            }
            Some(what) => {
                let _one_at_a_time = self.shelf.saving.lock().await;
                Some(self.draw_artifact(&artifact, version, what).await?)
            }
            None => None,
        };
        let title = aere_artifacts::folder_name(&artifact.title);
        let saved = tokio::task::spawn_blocking(move || {
            if let Some(files) = folder {
                return aere_artifacts::write_files(&files, &to, Uuid::new_v4());
            }
            let mut payload = payload;
            if let ArtifactFormat::Html
            | ArtifactFormat::Folder
            | ArtifactFormat::Zip
            | ArtifactFormat::Svg = format
            {
                // A browser opens these.
                payload = Arc::new(Arc::unwrap_or_clone(payload).for_browsers());
            }
            if format == ArtifactFormat::Folder {
                return aere_artifacts::write_folder(&payload, &to, Uuid::new_v4());
            }
            let zipped = (format == ArtifactFormat::Zip)
                .then(|| aere_artifacts::zipped(&payload, &title))
                .transpose()?;
            let data = match drawn.as_ref().or(zipped.as_ref()) {
                Some(made) => made,
                None => own(&payload)?,
            };
            write(&to, data)
                .map_err(|why| Problem::Failed(format!("Aere couldn’t save it: {why}.")))
        });
        saved.await.map_err(internal)?.map_err(for_person)?;
        Ok(Response::Ok)
    }

    pub(crate) async fn artifact_at(
        &self,
        id: &PageId,
        (x, y): (f64, f64),
        to: Option<(f64, f64)>,
    ) -> CoreResult<Response> {
        let is_point = |(x, y): (f64, f64)| x.is_finite() && y.is_finite();
        if !is_point((x, y)) || !to.is_none_or(is_point) {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "That is no point."));
        }
        // (That it is an artifact's.)
        self.pages.artifact_shown(id)?;
        let (anchor, rects) = match self.pages.artifact_at(id, (x, y), to).await? {
            Ok(None) => return Ok(Response::ArtifactSpot { spot: None }),
            Ok(Some((found, rects))) => (Anchor::from_page(&found), rects),
            Err(()) => {
                let page = self.pages.info(id).ok_or_else(isnt_there)?;
                let part = |at: f64, of: u32| at / f64::from(of.max(1));
                let anchor = Anchor::on_screen(part(x, page.width), part(y, page.height));
                (anchor, Vec::new())
            }
        };
        Ok(Response::ArtifactSpot {
            spot: Some(ArtifactSpot {
                place: anchor.place(),
                anchor: anchor.to_value(),
                rects,
            }),
        })
    }

    pub(crate) async fn artifact_takes_press(
        &self,
        id: &PageId,
        (x, y): (f64, f64),
    ) -> CoreResult<Response> {
        if !x.is_finite() || !y.is_finite() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "That is no point."));
        }
        self.pages.artifact_shown(id)?;
        let is_it = self.pages.artifact_takes_press(id, (x, y)).await?;
        Ok(Response::TakesPress { is_it })
    }

    pub(crate) async fn artifact_pins(&self, id: &PageId) -> CoreResult<Response> {
        let artifact = self.pages.artifact_shown(id)?.artifact();
        let comments = self.for_person(move |all| all.comments(artifact)).await?;
        let (mut ids, mut anchors) = (Vec::new(), Vec::new());
        let mut pins = Vec::new();
        for comment in comments {
            let id = ArtifactCommentId(comment.id.to_string());
            match comment.anchor.for_page() {
                Some(anchor) => {
                    ids.push(id);
                    anchors.push(anchor);
                }
                None => pins.push(ArtifactPin { id, rect: None }),
            }
        }
        let places = self.pages.artifact_pins(id, anchors).await?;
        let found = ids.into_iter().zip(places);
        pins.extend(found.map(|(id, rect)| ArtifactPin { id, rect }));
        Ok(Response::ArtifactPins { pins })
    }

    // MARK: Comments

    /// A device's comments are on a design's or slides' newest version only: what may be asked about them.
    pub(crate) async fn device_design_comment_target(
        &self,
        id: &ArtifactId,
    ) -> CoreResult<Artifact> {
        let artifact = self.artifact(id).await?;
        if !artifact.kind.is_design() {
            return Err(ErrorBody::new(ErrorCode::Conflict, "That isn’t a design."));
        }
        Ok(artifact)
    }

    /// Whether a device's new comment is a design's, on its newest version.
    pub(crate) async fn device_new_comment_ok(
        &self,
        id: &ArtifactId,
        version: u32,
        anchor: &serde_json::Value,
    ) -> CoreResult<()> {
        let artifact = self.device_design_comment_target(id).await?;
        if version != artifact.latest {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "Comments on a design go on its newest version.",
            ));
        }
        if anchor.get("design").is_none() || Anchor::from_value(anchor).design().is_none() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "That isn’t on the design any more.",
            ));
        }
        Ok(())
    }

    /// A device's comment operations are on a design's own design comments only.
    pub(crate) async fn device_design_comments_only(
        &self,
        id: &ArtifactId,
        comment_ids: &[ArtifactCommentId],
    ) -> CoreResult<()> {
        let artifact = self.device_design_comment_target(id).await?;
        let wanted = uuids(comment_ids)?;
        let all_design = self
            .on_shelf(move |all| {
                let comments = all.comments(artifact.id)?;
                Ok(wanted.iter().all(|id| {
                    comments
                        .iter()
                        .any(|one| one.id == *id && one.anchor.design().is_some())
                }))
            })
            .await
            .map_err(for_person)?;
        if all_design {
            Ok(())
        } else {
            Err(ErrorBody::new(
                ErrorCode::Conflict,
                "That comment isn’t there (any more).",
            ))
        }
    }

    /// A device's words about an artifact are about a design, slides or a document.
    pub(crate) async fn device_ask_artifact_ok(&self, id: &ArtifactId) -> CoreResult<()> {
        let artifact = self.artifact(id).await?;
        match artifact.kind {
            Kind::Design | Kind::Slides | Kind::Doc => Ok(()),
            _ => Err(ErrorBody::new(ErrorCode::Conflict, "That isn’t a design.")),
        }
    }

    pub(crate) async fn add_artifact_comment(
        &self,
        id: &ArtifactId,
        version: u32,
        anchor: serde_json::Value,
        body: String,
    ) -> CoreResult<Response> {
        let comment = Uuid::new_v4();
        let added = self.change_artifact(id, move |all, one| {
            let is_design_anchor = anchor.get("design").is_some();
            let anchor = Anchor::from_value(&anchor);
            if !all.versions(one.id)?.iter().any(|v| v.version == version) {
                return Err(Problem::Refused(format!("There is no version {version}.")));
            }
            if is_design_anchor {
                if anchor.design().is_none() {
                    return Err(Problem::Refused(
                        "That isn’t on the design any more.".into(),
                    ));
                }
                if !one.kind.is_design() {
                    return Err(Problem::Refused("That isn’t a design.".into()));
                }
                if version != one.latest {
                    return Err(Problem::Refused(
                        "Comments on a design go on its newest version.".into(),
                    ));
                }
            }
            all.add_comment(comment, one.id, version, &anchor, &body, now_ms())?;
            Ok(one.id)
        });
        let added = added.await?;
        if let Some(canvas) = self.canvas_of(uuid(id.as_str())?) {
            canvas.comment(comment);
        }
        match added {
            Response::Artifact {
                artifact,
                versions,
                comments,
                page_errors,
                ..
            } => Ok(Response::Artifact {
                artifact,
                versions,
                comments,
                page_errors,
                added_comment: Some(ArtifactCommentId(comment.to_string())),
            }),
            other => Ok(other),
        }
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
            all.restore_comments(one.id, &comments)?;
            Ok(one.id)
        })
        .await
    }

    /// The chat that comments on `artifact` go to.
    pub(crate) fn hears_of(
        &self,
        artifact: &Artifact,
        to: Option<&ThreadId>,
    ) -> CoreResult<Thread> {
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
        self.check_thread_goes_on(&chat.id)?;
        let (label, chat_id) = (label(&chat), uuid(chat.id.as_str())?);
        if artifact.kind.is_design() {
            let (of, wanted) = (artifact.id, wanted.clone());
            let its = self.for_person(move |all| {
                let mut its = all.comments(of)?;
                its.retain(|one| wanted.contains(&one.id) && one.state == CommentState::Unsent);
                its.retain(|one| one.anchor.design().is_some());
                Ok(its)
            });
            let its = its.await?;
            if !its.is_empty() {
                self.send_design_comments(&artifact, its, &chat, label)
                    .await?;
                return self.read_artifact(id).await;
            }
        }
        let one = artifact.clone();
        // Written down first: whatever happens then, none goes out twice.
        let (sent, text) = self
            .for_person(move |all| {
                let mut all_there = all.comments(one.id)?;
                all_there.retain(|comment| {
                    wanted.contains(&comment.id) && comment.state == CommentState::Unsent
                });
                let ids: Vec<Uuid> = all_there.iter().map(|comment| comment.id).collect();
                let ids = all.mark_sent(&ids, &label, Some(chat_id), true, now_ms())?;
                let mut sent_comments = all.comments(one.id)?;
                sent_comments.retain(|comment| ids.contains(&comment.id));
                Ok((ids, aere_artifacts::message(&one, &sent_comments)))
            })
            .await?;
        if sent.is_empty() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "there are no comments to send",
            ));
        }
        let news = self.subscribe();
        if let Err(err) = self.person_says(&chat.id, text.clone()).await {
            self.settle_comments(&project, artifact.id, sent, false)
                .await;
            return Err(err);
        }
        let there = sent.clone();
        if let Err(why) = self.on_shelf(move |all| all.got_there(&there)).await {
            tracing::warn!(%why, "comments may be sent again");
        }
        self.artifact_changed(&project, artifact.id);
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
            Ok(_) => self.artifact_changed(project, artifact),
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
/// if its turn ends before its agent said or did anything and nobody goes on
/// with it, nor if the person takes it out of the line.
async fn answered(mut news: broadcast::Receiver<BusMsg>, id: &ThreadId, text: &str) -> bool {
    let (mut turn, mut has_failed) = (None, false);
    let (mut waits_in_line, mut left_the_line) = (false, None);
    loop {
        let next = match left_the_line {
            None => news.recv().await,
            Some(at) => match tokio::time::timeout_at(at, news.recv()).await {
                Ok(next) => next,
                Err(_) => return false,
            },
        };
        let event = match next {
            Ok(BusMsg::Event(event)) => event,
            Ok(_) => continue,
            // Too much happened to have seen it all.
            Err(_) => return true,
        };
        match &event.event {
            Event::ItemUpserted { item } if item.thread_id == *id => match &item.body {
                ItemBody::UserMessage { text: this, .. } if this == text => {
                    turn.clone_from(&item.turn_id);
                    (has_failed, left_the_line) = (false, None);
                }
                ItemBody::AssistantMessage { .. }
                | ItemBody::Reasoning { .. }
                | ItemBody::ToolCall { .. }
                    if turn.is_some() && (has_failed || item.turn_id == turn) =>
                {
                    return true;
                }
                _ => {}
            },
            Event::QueueUpdated { thread_id, queue } if thread_id == id && turn.is_none() => {
                let was_there = waits_in_line;
                waits_in_line = queue.iter().any(|message| message.text == text);
                if waits_in_line {
                    left_the_line = None;
                } else if was_there {
                    left_the_line = Some(tokio::time::Instant::now() + BETWEEN);
                }
            }
            Event::TurnUpdated { turn: ended }
                if turn.as_ref() == Some(&ended.id) && ended.status != TurnStatus::Running =>
            {
                match ended.status {
                    TurnStatus::Completed => return true,
                    // After a limit it goes on with what it has, by itself or
                    // when the person says so, or another agent does. Else
                    // the thread says that it failed.
                    TurnStatus::Failed => has_failed = true,
                    TurnStatus::Running | TurnStatus::Interrupted => return false,
                }
            }
            Event::ThreadUpdated { thread }
                if thread.id == *id
                    && (thread.status == ThreadStatus::Archived
                        || has_failed
                            && thread.limit.is_none()
                            && (thread.status == ThreadStatus::Error || thread.is_resolved())) =>
            {
                return false;
            }
            Event::ThreadDeleted { thread_id } | Event::ThreadAside { thread_id }
                if thread_id == id =>
            {
                return false;
            }
            _ => {}
        }
    }
}
