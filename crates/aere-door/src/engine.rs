// Changed for Aere Agents.
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use loft_protocol::{
    ArtifactInfo, ArtifactKind, Delta, ErrorBody, EventEnvelope, HarnessId, NewIcon,
    PermissionMode, Project, ProjectId, Request, Response, RuntimeRequest, Snapshot, Thread,
    ThreadId, Topic,
};
use uuid::Uuid;

/// The engine as a device's door sees it. In Aere Agents that is the daemon's core, in the same process.
///
/// Whoever implements it refuses what no device may ask for, whatever is asked here.
pub trait Engine: Send + Sync + 'static {
    fn ask(&self, request: Request) -> BoxFuture<'_, Result<Response, ErrorBody>>;

    /// A new chat with the id that the device made, so that one asked for twice is there once. A chat that is there already is
    /// answered as it is. No project: a chat outside all of them.
    fn new_chat(&self, new: NewChat) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>>;

    /// The same for a project.
    fn new_project(&self, new: NewProject) -> BoxFuture<'_, Result<Made<Project>, ErrorBody>>;

    fn look(&self, topic: Topic) -> BoxFuture<'_, Result<Snapshot, ErrorBody>>;

    /// What agents wait for the person with, in all chats.
    fn open_requests(&self) -> BoxFuture<'_, Result<Vec<RuntimeRequest>, ErrorBody>>;

    /// All that changes from this call on, also before the stream is read for the first time.
    fn follow(&self) -> BoxStream<'static, Change>;

    /// The agents it can start, whether they are installed or not.
    fn agents(&self) -> Vec<HarnessId>;

    /// How much an agent may do without asking in a new chat where nobody picked it: the person's own setting here. `None`: as the
    /// agent is by itself. An agent without an automatic mode stays as it is too.
    fn usual_mode(&self, agent: &HarnessId) -> Option<PermissionMode>;

    /// The project that holds the chats outside projects. It isn't shown as one.
    fn is_chats(&self, project: &Project) -> bool;

    /// The same one, made if there is none yet.
    fn chats(&self) -> BoxFuture<'_, Result<ProjectId, ErrorBody>>;

    /// Whether chats outside projects remember across chats.
    fn remembers(&self) -> bool;

    fn set_remembers(&self, on: bool) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// What a project's agents made, the newest change first, and whether there is a small picture of it.
    fn artifacts(
        &self,
        project: ProjectId,
    ) -> BoxFuture<'_, Result<Vec<(ArtifactInfo, bool)>, ErrorBody>>;

    /// One of them. `None`: the person deleted it, or there never was one.
    fn artifact(&self, id: Uuid) -> BoxFuture<'_, Result<Option<MadeThing>, ErrorBody>>;

    /// A file of one of its versions, made safe as for a view on this machine. `None`: there is none by that name.
    fn artifact_file(
        &self,
        id: Uuid,
        version: u32,
        file: String,
    ) -> BoxFuture<'_, Result<Option<ServedFile>, ErrorBody>>;
}

/// Something an agent made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MadeThing {
    pub project: ProjectId,
    pub title: String,
    pub kind: ArtifactKind,
    /// Those that are kept, the newest first.
    pub versions: Vec<MadeVersion>,
    /// Its newest version is one file.
    pub is_alone: bool,
    /// A small one of the newest, once it was drawn.
    pub picture: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MadeVersion {
    pub version: u32,
    /// "t3"
    pub by: String,
    /// What is new in it.
    pub note: String,
    pub at_ms: i64,
    /// The agent's own file, and the one that shows it.
    pub file: String,
    pub view: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServedFile {
    /// "text/html"
    pub mime: String,
    pub data: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewChat {
    pub id: ThreadId,
    pub project: Option<ProjectId>,
    pub agent: HarnessId,
    /// For a chat outside projects: the folder it works in, which was looked at. `None`: one of its own.
    pub folder: Option<String>,
    /// In a copy of that folder, if it is a git project.
    pub is_own_copy: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewProject {
    pub id: ProjectId,
    pub name: String,
    /// It was looked at. A project needs none.
    pub folder: Option<String>,
    /// `None`: one that the engine picks.
    pub icon: Option<NewIcon>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Made<T> {
    New(T),
    There(T),
}

impl<T> Made<T> {
    pub fn into_inner(self) -> T {
        match self {
            Self::New(one) | Self::There(one) => one,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Change {
    Event(Arc<EventEnvelope>),
    Delta(Delta),
    /// Something in the person's settings here.
    Settings,
    /// Some were lost: what is held has to be looked at again.
    Missed,
}
