// Changed for Aere Agents.
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use loft_protocol::{
    Delta, ErrorBody, EventEnvelope, HarnessId, PermissionMode, Project, ProjectId, Request,
    Response, RuntimeRequest, Snapshot, Thread, ThreadId, Topic,
};

/// The engine as a device's door sees it. In Aere Agents that is the daemon's core, in the same process.
///
/// Whoever implements it refuses what no device may ask for, whatever is asked here.
pub trait Engine: Send + Sync + 'static {
    fn ask(&self, request: Request) -> BoxFuture<'_, Result<Response, ErrorBody>>;

    /// A new chat with the id that the device made, so that one asked for twice is there once. A chat that is there already is
    /// answered as it is. No project: a chat outside all of them.
    fn new_chat(&self, new: NewChat) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>>;

    /// The same for a project. `path` was looked at.
    fn new_project(
        &self,
        id: ProjectId,
        path: String,
        name: Option<String>,
    ) -> BoxFuture<'_, Result<Made<Project>, ErrorBody>>;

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewChat {
    pub id: ThreadId,
    pub project: Option<ProjectId>,
    pub agent: HarnessId,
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
    /// Some were lost: what is held has to be looked at again.
    Missed,
}
