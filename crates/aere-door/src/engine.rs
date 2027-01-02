// Changed for Aere Agents.
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use aere_wire::{
    BytesProblem, DesignComment, DisplayInfo, HandAct, HandsHeld, Id, Picture, ScreenSize, SignIn,
    SignInAsk, SignInOffer, SmallPicture, WorkHere, WorkOpening,
};
use futures::FutureExt as _;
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

    /// A bounded slice of a version's file starting at `from`, up to `max_len` bytes, without reading the whole blob.
    fn artifact_part(
        &self,
        id: Uuid,
        version: u32,
        file: String,
        from: u64,
        max_len: usize,
    ) -> BoxFuture<'_, Result<Option<ServedPart>, ErrorBody>> {
        async move {
            let whole = self.artifact_file(id, version, file).await?;
            Ok(whole.map(|file| crate::artifacts::slice_whole(file, from, max_len)))
        }
        .boxed()
    }

    /// What the person's other machines are told about agents that work on this one. `None`: it can't be done here.
    fn work_here(&self) -> Option<WorkHere>;

    /// An `ssh` of one of them: what it says goes to an `sshd` of the person's account here. Whoever calls it has looked at whether that may
    /// be. Dropped, what it runs ends.
    fn work(&self, opening: WorkOpening)
    -> BoxFuture<'static, Result<Box<dyn Line>, BytesProblem>>;

    /// The terminals of this machine.
    fn shells(&self) -> Arc<dyn Shells>;

    /// Whether the engine itself listens on this loopback `port` (its `[web]` page, say), which
    /// another machine may never be given by [`crate::host`].
    fn own_port(&self, _port: u16) -> bool {
        false
    }

    /// This machine's screen for devices that may look at or use it ([`aere_wire::ScreenGrant`]).
    fn screen(&self) -> Arc<dyn Screen> {
        Arc::new(NoScreen)
    }

    /// One browser step that an agent on another machine asked for this computer's browser to do
    /// for a chat there. `allowed` are the origins the person allowed for that chat on this
    /// computer; nothing else may load. The answer is JSON text. The default: this engine has no
    /// browser for guests.
    fn guest_browser(&self, _guest: GuestBrowser) -> BoxFuture<'static, Result<String, String>> {
        std::future::ready(Err(
            "Another machine can\u{2019}t use this computer\u{2019}s browser here.".to_owned(),
        ))
        .boxed()
    }

    /// That chat ended there, or the person took this computer's browser away from that machine:
    /// its guest pages and their profile go.
    fn guest_chat_ended(&self, _guest: GuestChat) -> BoxFuture<'static, ()> {
        std::future::ready(()).boxed()
    }
}

/// One browser step for a chat on another machine ([`Engine::guest_browser`]).
#[derive(Clone, Debug)]
pub struct GuestBrowser {
    pub machine: String,
    pub chat: String,
    pub agent: String,
    /// One `loft_page_script::BrowserCommand` as JSON.
    pub step: String,
    /// The origins (scheme, host and port) the person allowed for this chat here.
    pub allowed: Vec<String>,
}

/// A chat of another machine whose guest browser is over ([`Engine::guest_chat_ended`]).
#[derive(Clone, Debug)]
pub struct GuestChat {
    pub machine: String,
    pub chat: String,
}

/// Active screen share as shown in the local overlay (red border and pill with Stop).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenShareInfo {
    pub device: String,
    pub name: String,
    pub display: i64,
    pub is_controlled: bool,
}

/// One active capture session for one viewing device.
pub trait ScreenCapture: Send + Sync + 'static {
    /// Wait for and return the next encoded picture. `None`: failed to encode.
    fn next_picture(&self) -> BoxFuture<'static, Option<Picture>>;

    /// Request a whole picture (keyframe) next.
    fn again(&self);

    /// Resize or switch display.
    fn fit(&self, display: i64, size: ScreenSize);

    /// Adjust the encoder target bitrate, in bits per second.
    fn carry(&self, rate: f64);

    /// Resolves once if the OS stops capture unexpectedly. `true`: user pressed the OS Stop button.
    fn stopped(&self) -> BoxFuture<'static, bool>;

    /// End capture immediately.
    fn end(&self);
}

/// An action with any backend-generated keys resolved ONCE before journaling.
#[derive(Clone, Debug)]
pub struct PreparedAct {
    pub act: HandAct,
    /// Virtual key codes (`< 128`) the backend may press down and release when executing `act`.
    pub generated_keys: Vec<u16>,
    /// Layout-resolved `(virtual_key, needs_shift)` reused verbatim during execution.
    pub resolved_key: Option<(u16, bool)>,
}

impl PreparedAct {
    pub fn plain(act: HandAct, generated_keys: Vec<u16>) -> Self {
        Self {
            act,
            generated_keys,
            resolved_key: None,
        }
    }
}

#[derive(Default)]
struct CopyGateState {
    cancelled: bool,
    posted: bool,
}

/// Synchronizes async `Copy` key injection with authorization revocation and teardown.
///
/// The backend holds this gate while checking `cancelled` and injecting `⌘C`, so
/// teardown calling [`Self::cancel`] either prevents injection completely (`false`)
/// or observes that injection already ran (`true`).
#[derive(Default)]
pub struct CopyGate(Mutex<CopyGateState>);

impl CopyGate {
    pub fn new() -> Self {
        Self(Mutex::new(CopyGateState {
            cancelled: false,
            posted: false,
        }))
    }

    /// Cancel before injection. Returns `true` if `⌘C` was already posted before cancel won.
    pub fn cancel(&self) -> bool {
        let Ok(mut state) = self.0.lock() else {
            return true;
        };
        state.cancelled = true;
        state.posted
    }

    /// Whether `⌘C` was posted before cancellation or completion.
    pub fn was_posted(&self) -> bool {
        self.0.lock().is_ok_and(|state| state.posted)
    }

    /// Run `inject` only if not yet cancelled, marking `posted = true` atomically.
    /// Returns `Some(result)` when `inject` ran, or `None` if already cancelled.
    pub fn try_inject<R>(&self, inject: impl FnOnce() -> R) -> Option<R> {
        let mut state = self.0.lock().ok()?;
        if state.cancelled {
            return None;
        }
        state.posted = true;
        Some(inject())
    }
}

/// This machine's displays, capture, synthetic input, and OS permission checks.
///
/// Implementations must check live permissions on every call (on macOS, `AXIsProcessTrusted` — never
/// `CGPreflightPostEventAccess`, which caches start-time state) and persist held buttons/modifiers
/// so the next start releases them after a crash.
pub trait Screen: Send + Sync + 'static {
    /// Whether this machine offers screen sharing at all.
    fn is_offered(&self) -> bool;

    /// Whether the OS allows capturing the screen right now.
    fn is_allowed(&self) -> bool;

    /// Whether the OS allows synthetic pointer/key input right now (`AXIsProcessTrusted` on macOS).
    fn may_control(&self) -> bool;

    /// Whether the screen is locked or behind the login window.
    fn is_locked(&self) -> bool;

    /// Connected displays, main display first.
    fn displays(&self) -> Vec<DisplayInfo>;

    /// Whether the red border and pill overlay are currently visible to the person at this machine.
    /// Without visible marks, no picture leaves and no remote input is performed.
    fn shows_marks(&self, device: &str, display: i64) -> bool;

    /// Update the local overlay marks to match the currently active shares.
    fn update_marks(&self, shares: &[ScreenShareInfo]);

    /// Start capturing `display` at `size` and target `rate` (bits per second).
    fn start(&self, display: i64, size: ScreenSize, rate: f64) -> Option<Box<dyn ScreenCapture>>;

    /// Execute one already-validated pointer, keyboard, or paste action on `display`.
    ///
    /// Returns `true` if submitted to the OS, or `false` if skipped/failed (e.g.
    /// local-input priority, missing permission, lock, or failed event creation).
    /// Callers retain conservative journaled state for any release that returns `false`.
    fn act(&self, display: i64, act: HandAct) -> bool;

    /// Virtual key codes the backend itself may press down and release while
    /// executing `act` (e.g. Return/Tab for `Text`, layout key for `Letter`,
    /// `C`/`V` for `Copy`/`Paste`). Included in the pre-save journal BEFORE posting.
    fn generated_keys(&self, _act: &HandAct) -> Vec<u16> {
        Vec::new()
    }

    /// Resolve an action's backend-generated keys ONCE before journaling so the
    /// persisted snapshot and the posted events always match.
    fn prepare_act(&self, act: HandAct) -> PreparedAct {
        let generated_keys = self.generated_keys(&act);
        PreparedAct::plain(act, generated_keys)
    }

    /// Execute a previously prepared action, reusing its resolved layout key verbatim.
    fn act_prepared(&self, display: i64, prepared: &PreparedAct) -> bool {
        self.act(display, prepared.act.clone())
    }

    /// Trigger Copy on `display` and return newly copied non-secret text, if any.
    fn copy(&self, display: i64) -> BoxFuture<'static, Option<String>>;

    /// Trigger Copy synchronized with `gate` and reusing `prepared.resolved_key`.
    fn copy_prepared(
        &self,
        display: i64,
        _prepared: &PreparedAct,
        gate: Arc<CopyGate>,
    ) -> BoxFuture<'static, Option<String>> {
        if gate.try_inject(|| ()).is_none() {
            return std::future::ready(None).boxed();
        }
        self.copy(display)
    }

    /// Ask the OS for screen capture permission (once per run).
    fn ask_screen_access(&self);

    /// Ask the OS for Accessibility/control permission (once per run).
    fn ask_control_access(&self);

    /// Persist currently held mouse buttons and modifier keys (`None` to clear).
    ///
    /// Returns `false` if persistence failed so callers fail closed before posting
    /// new down events and keep leftovers journaled until clearing succeeds.
    fn save_held(&self, held: Option<&HandsHeld>) -> bool;

    /// Release any buttons/modifiers that were left held down by a previous crashed run.
    ///
    /// Returns `true` if there were no leftovers or if all releases were submitted
    /// and the journal cleared; `false` if recovery remains pending.
    fn let_go_of_leftovers(&self) -> bool;

    /// When the local person last moved the mouse or pressed a key (used to yield control for 1 s).
    fn person_moved_at(&self) -> Option<std::time::Instant>;
}

/// Default no-op screen backend for platforms/engines/tests without screen sharing.
struct NoScreen;

impl Screen for NoScreen {
    fn is_offered(&self) -> bool {
        false
    }

    fn is_allowed(&self) -> bool {
        false
    }

    fn may_control(&self) -> bool {
        false
    }

    fn is_locked(&self) -> bool {
        false
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        Vec::new()
    }

    fn shows_marks(&self, _device: &str, _display: i64) -> bool {
        false
    }

    fn update_marks(&self, _shares: &[ScreenShareInfo]) {}

    fn start(
        &self,
        _display: i64,
        _size: ScreenSize,
        _rate: f64,
    ) -> Option<Box<dyn ScreenCapture>> {
        None
    }

    fn act(&self, _display: i64, _act: HandAct) -> bool {
        false
    }

    fn copy(&self, _display: i64) -> BoxFuture<'static, Option<String>> {
        std::future::ready(None).boxed()
    }

    fn ask_screen_access(&self) {}

    fn ask_control_access(&self) {}

    fn save_held(&self, _held: Option<&HandsHeld>) -> bool {
        true
    }

    fn let_go_of_leftovers(&self) -> bool {
        true
    }

    fn person_moved_at(&self) -> Option<std::time::Instant> {
        None
    }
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
#[derive(Clone, Debug, PartialEq)]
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
    /// Of the newest version.
    pub stamp: String,
    /// The phone change of a design or a document that made the newest version what it is, where nothing else did.
    pub change: Option<Id>,
    /// A design's or slides' comments that aren't resolved.
    pub comments: Vec<DesignComment>,
    /// A design's agent is drawing it in the turn that runs.
    pub is_working: bool,
}

#[derive(Clone, Debug, PartialEq)]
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
    /// Of this version.
    pub stamp: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServedFile {
    /// "text/html"
    pub mime: String,
    pub data: Arc<[u8]>,
    /// Of the version it is.
    pub stamp: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServedPart {
    /// "video/mp4"
    pub mime: String,
    /// Full byte length of the file.
    pub total: u64,
    pub data: Arc<[u8]>,
    /// Of the version it is.
    pub stamp: String,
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
    /// Display list, lock state, or OS screen/control permissions changed.
    Screen,
    /// Some were lost: what is held has to be looked at again.
    Missed,
}
