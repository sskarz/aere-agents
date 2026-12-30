// Changed for Aere Agents.
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use aere_wire::{
    BytesProblem, Id, SignIn, SignInAsk, SignInOffer, SmallPicture, WorkHere, WorkOpening,
};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use loft_protocol::agent_rows::RowChange;
use loft_protocol::project_kit::{Setup, SetupChange};
use loft_protocol::project_models::Seat;
use loft_protocol::{
    AccountState, AgentHas, AgentItem, AgentRead, AgentsMay, ArtifactInfo, ArtifactKind, Delta,
    ErrorBody, EventEnvelope, HarnessId, KeyService, LocalServer, NewIcon, PermissionMode, Project,
    ProjectId, Request, Response, RuntimeRequest, SecretString, ServiceKey, Snapshot, Thread,
    ThreadId, Topic,
};
use uuid::Uuid;

use crate::pipe::Line;

/// The engine as a device's door sees it. In Aere Agents that is the daemon's core, in the same process.
///
/// Whoever implements it refuses what no device may ask for, whatever is asked here.
pub trait Engine: Send + Sync + 'static {
    fn ask(&self, request: Request) -> BoxFuture<'_, Result<Response, ErrorBody>>;

    /// A new chat with the id that the device made, so that one asked for twice is there once. A chat that is there already is
    /// answered as it is. No project: a chat outside all of them.
    fn new_chat(&self, new: NewChat) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>>;

    /// Another agent goes on from a chat outside projects, in one of its own with the id that the device made.
    fn goes_on(
        &self,
        id: ThreadId,
        from: ThreadId,
        agent: HarnessId,
    ) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>>;

    /// The agent that a thread was given didn't get its message: it is again as it was `before`, how much its agent may do included. `had`:
    /// the model that a coordinator's project had for the one it goes back from.
    fn goes_back(
        &self,
        before: Thread,
        had: Option<String>,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// `to`, made by [`Engine::goes_on`], has its first message, and nothing runs in `from`: that one is put away, and what is for it
    /// goes to `to` from here on, also what agents wrote that waits there.
    fn went_on(&self, from: ThreadId, to: ThreadId) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// A new project with the id that the device made, as for a chat.
    fn new_project(&self, new: NewProject) -> BoxFuture<'_, Result<Made<Project>, ErrorBody>>;

    fn look(&self, topic: Topic) -> BoxFuture<'_, Result<Snapshot, ErrorBody>>;

    /// What agents wait for the person with, in all chats.
    fn open_requests(&self) -> BoxFuture<'_, Result<Vec<RuntimeRequest>, ErrorBody>>;

    /// All that changes from this call on, also before the stream is read for the first time.
    fn follow(&self) -> BoxStream<'static, Change>;

    /// The agents it can start, whether they are installed or not.
    fn agents(&self) -> Vec<HarnessId>;

    /// Whether the settings here say how new chats with it begin.
    fn has_usual(&self, agent: &HarnessId) -> bool;

    /// How a new chat with the agent begins where nobody picked anything: the person's own settings here.
    fn usual(&self, agent: &HarnessId) -> Usual;

    fn set_usual(
        &self,
        agent: HarnessId,
        change: UsualChange,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// Whether projects may answer each other without asking the person.
    fn answers_projects(&self) -> bool;

    fn set_answers_projects(&self, on: bool) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// The person's own keys, as the settings here show them: never one itself.
    fn keys(&self) -> Vec<ServiceKey>;

    /// Kept once its service took it, or when the person is sure (`anyway`).
    fn put_key(&self, key: NewKey, anyway: bool) -> BoxFuture<'_, Result<(), NotKept>>;

    /// `agent`: whose own it is ([`NewKey::Own`]).
    fn remove_key(
        &self,
        agent: Option<HarnessId>,
        service: KeyService,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// How an agent that keeps its own key (Codex) is signed in. `None`: it didn't say. Its program is started for it.
    fn sign_in_of(&self, agent: HarnessId) -> BoxFuture<'_, Option<AccountState>>;

    /// The agents that a phone may sign in again here.
    fn sign_ins(&self) -> Vec<SignInOffer>;

    /// How far those are that this phone began. The last of each agent, also once it is over.
    fn signing_in(&self, phone: &str) -> Vec<SignIn>;

    /// What a phone's person did about one of them (`run`). The error is for them.
    fn sign_in(&self, phone: &str, run: Id, ask: SignInAsk) -> Result<(), String>;

    /// Somebody may want to know whose the agents' accounts are. It looks as rarely as is enough.
    fn look_at_sign_ins(&self);

    /// This phone may not come in now: what it began ends.
    fn forget_phone(&self, phone: &str);

    /// What an agent has for all of its chats, read first as `read` says. It is told as an event when that changed.
    fn agent(
        &self,
        agent: HarnessId,
        read: AgentRead,
    ) -> BoxFuture<'_, Result<AgentHas, ErrorBody>>;

    /// The agents whose plugins and skills a phone may look after here.
    fn plugin_agents(&self) -> Vec<HarnessId>;

    /// `Some`: nothing was done. The person has to be told first that a newer version does this by itself. `is_over`: the phone isn't
    /// allowed here any more, so what hasn't begun at the agent isn't done.
    fn change_agent(
        &self,
        agent: HarnessId,
        item: AgentItem,
        change: RowChange,
        is_over: Arc<AtomicBool>,
    ) -> BoxFuture<'_, Result<Option<String>, ErrorBody>>;

    /// The picture that a marketplace, or a plugin of `project`, has at `logo`. It may have to come from the web first.
    fn small_picture(
        &self,
        project: Option<ProjectId>,
        logo: String,
    ) -> BoxFuture<'_, Option<SmallPicture>>;

    /// How a project is set up. An archived one says nothing.
    fn setup(&self, project: ProjectId) -> BoxFuture<'_, Result<Setup, ErrorBody>>;

    /// What is so already is done.
    fn change_setup(
        &self,
        project: ProjectId,
        change: SetupChange,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// What a project's agents are told.
    fn instructions(&self, project: ProjectId) -> BoxFuture<'_, Result<String, ErrorBody>>;

    /// `over`: what stood there until now. A conflict if that is something else by then.
    fn instruct(
        &self,
        project: ProjectId,
        text: String,
        over: String,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// Whether a project's agents may change it.
    fn set_agents_may(
        &self,
        project: ProjectId,
        may: AgentsMay,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

    /// Which model a project's coordinator or its threads use with that agent. `None`: automatic. For threads the agent goes with it.
    fn pick_model(
        &self,
        project: ProjectId,
        seat: Seat,
        agent: HarnessId,
        model: Option<String>,
    ) -> BoxFuture<'_, Result<(), ErrorBody>>;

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

    /// What the person's other machines are told about agents that work on this one. `None`: it can't be done here.
    fn work_here(&self) -> Option<WorkHere>;

    /// An `ssh` of one of them: what it says goes to an `sshd` of the person's account here. Whoever calls it has looked at whether that may
    /// be. Dropped, what it runs ends.
    fn work(&self, opening: WorkOpening)
    -> BoxFuture<'static, Result<Box<dyn Line>, BytesProblem>>;

    /// The terminals of this machine.
    fn shells(&self) -> Arc<dyn Shells>;
}

/// The terminals of this machine, whoever opened them: the person at it, or a device that may ([`aere_wire::Grants`]). Whoever calls this has
/// looked at that. A terminal goes on when nobody looks at it.
///
/// What is no future here takes no time.
pub trait Shells: Send + Sync + 'static {
    /// Those that run, the oldest first.
    fn all(&self) -> Vec<Shell>;

    /// Done as well if there is one by that id.
    fn open(&self, new: NewShell) -> BoxFuture<'static, Result<(), BytesProblem>>;

    /// Where somebody begins who has everything up to `have` (0: nothing, as `None`). From here on [`Change::Shell`] tells of this one, until [`Self::leave`].
    /// `None`: there is none.
    fn beginning(&self, id: Id, have: Option<u64>) -> Option<Beginning>;

    /// What it wrote from there on, and no more than `most` bytes of it.
    fn read(&self, id: Id, from: u64, most: usize) -> Read;

    /// Done once the program there took it, which may be never. `is_over`: set when the device may use none any more, and what isn't in by
    /// then doesn't go in.
    fn type_in(&self, id: Id, bytes: Vec<u8>, is_over: Arc<AtomicBool>) -> BoxFuture<'static, ()>;

    /// A device uses it now, in a window of so many columns and rows.
    fn use_at(&self, id: Id, size: (u16, u16));

    /// Whether whoever used it last sits at this machine, as [`Shell::is_used_here`] says it of all.
    fn is_used_here(&self, id: Id) -> bool;

    /// No device looks at it any more.
    fn leave(&self, id: Id);

    /// A program that fills the whole window is to draw it again.
    fn redraw(&self, id: Id);

    /// What runs in it ends.
    fn close(&self, id: Id);

    /// Those that this device opened. `None`: that any device did.
    fn close_all_of(&self, device: Option<&str>);
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shell {
    pub id: Id,
    /// The program in front.
    pub name: String,
    /// Something else than its shell runs in it.
    pub is_busy: bool,
    /// As people read it: "~/code/app".
    pub folder: String,
    pub chat: Option<ThreadId>,
    pub project: Option<ProjectId>,
    pub began_ms: i64,
    pub size: (u16, u16),
    /// Whoever used it last sits at this machine.
    pub is_used_here: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewShell {
    pub id: Id,
    /// The device.
    pub owner: String,
    /// It starts where this chat works, or else this project. Neither: in the person's home.
    pub chat: Option<ThreadId>,
    pub project: Option<ProjectId>,
    pub size: (u16, u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beginning {
    pub place: u64,
    /// What an empty window has to be told first.
    pub modes: String,
    /// All before it was written before now.
    pub end: u64,
    /// Something before `place` is missed.
    pub is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// Nothing: that is all until now.
    Bytes(Vec<u8>),
    /// That is gone, there is only what came later.
    Behind,
    /// The terminal is.
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellChange {
    /// There is more to read.
    Wrote,
    /// The person at this machine uses it now, in a window of this size. It holds only as long as [`Shells::is_used_here`] says so too: a device
    /// may have taken it since, and an engine also says this when the last device left.
    UsedHere((u16, u16)),
    /// Its shell is done. What it wrote last can still be read.
    Ended(Option<i32>),
}

/// `None`: as the agent is by itself. One without an automatic mode stays as it is too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usual {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// How much it may do without asking.
    pub mode: Option<PermissionMode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsualChange {
    Model(Option<String>),
    Effort(Option<String>),
    Mode(Option<PermissionMode>),
}

/// One of the person's own, on its way in. (Not to be written down: an address can hold a password too.)
#[derive(Clone, PartialEq, Eq)]
pub enum NewKey {
    /// For OpenCode, beside what it is signed in to.
    Key(KeyService, SecretString),
    /// The agent is signed in with it.
    Own(HarnessId, KeyService, SecretString),
    /// The address of a server of theirs. `None`: it wants no key.
    Server(LocalServer, String, Option<SecretString>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotKept {
    /// For the person.
    pub why: String,
    /// It couldn't be told whether it works: it is kept all the same if they are sure.
    pub may_insist: bool,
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
    /// Its program may be another one, or what it is signed in with.
    Agent(HarnessId),
    /// Which agents can be signed in again from a phone, or how far one is.
    SignIns,
    /// One that a device looks at ([`Shells::beginning`]).
    Shell(Id, ShellChange),
    /// There are others, or one is called something else now. Maybe: look at [`Shells::all`].
    Shells,
    /// [`Engine::work_here`] may say something else.
    Work,
    /// Some were lost: what is held has to be looked at again.
    Missed,
}
