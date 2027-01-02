// Changed for Aere Agents.
// Added for Aere Agents.
//! What an agent may ask the daemon for (`docs/who-may.md`).
//!
//! Every agent session gets a key of its own ([`SessionKey`]). A connection
//! that shows it is that thread's agent and nobody else, whatever it says
//! about itself, until the session ends. [`Core::handle_agent`] goes through
//! every request there is: its thread, the threads and automations of its
//! project, and a few plain questions are open to it, the rest is refused.
//! There is no catch-all on purpose: a new request doesn't build until
//! somebody has said here whether an agent may make it.
//!
//! What an agent may then do with a request it is allowed, given its
//! thread's permission mode, is in `agent_limits`.

use crate::agent_limits::{label as mode_label, one_line, quoted, shorten};
use crate::devices::check_install_path;
use crate::sites::{Card, Wanted};
use crate::{Core, CoreResult};
use loft_protocol::{
    Automation, AutomationId, AutomationSpec, DeviceApp, DeviceId, DeviceInfo, DevicePlatform,
    DeviceSetting, ErrorBody, ErrorCode, MAX_AGENT_FRAME_LEN, PermissionMode, Request, Response,
    Schedule, SecretString, Thread, ThreadId, thread_ref,
};
use std::sync::{Arc, Mutex, PoisonError};
use subtle::ConstantTimeEq as _;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

/// Requests one agent's programs may have running at once, all together.
const MAX_IN_FLIGHT: usize = 64;
/// Connections they may hold open, all together.
const MAX_CONNECTIONS: usize = 64;
/// Bytes of answers that may wait for them to read, all together.
pub const MAX_UNREAD: usize = 64 * 1024 * 1024;
/// The longest prompt an agent may write for an automation, in bytes.
const MAX_PROMPT: usize = 256 * 1024;
/// The longest name of an automation of an agent's, in characters: the
/// person reads it whole on the card that asks them.
const MAX_NAME: usize = 80;
/// How much of an automation's prompt that card shows, in characters.
const PROMPT_SHOWN: usize = 2000;

/// Who holds an agent's key: that agent, while its session lasts.
#[derive(Debug, Clone)]
pub struct AgentPass {
    thread: ThreadId,
    /// Its sender is the session's [`SessionKey`].
    session: watch::Receiver<()>,
    in_flight: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    unread: Arc<Semaphore>,
    unheard: Arc<Semaphore>,
}

impl AgentPass {
    /// For an agent of `thread`, until the sender of `session` is gone.
    pub fn new(thread: ThreadId, session: watch::Receiver<()>) -> Self {
        Self {
            thread,
            session,
            in_flight: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            unread: Arc::new(Semaphore::new(MAX_UNREAD)),
            unheard: Arc::new(Semaphore::new(MAX_AGENT_FRAME_LEN)),
        }
    }

    /// The thread this agent works for.
    pub fn thread(&self) -> &ThreadId {
        &self.thread
    }

    /// Whether its session has ended: the key opens nothing any more.
    pub fn is_over(&self) -> bool {
        self.session.has_changed().is_err()
    }

    /// Resolves when its session ends.
    pub async fn over(&self) {
        let mut session = self.session.clone();
        while session.changed().await.is_ok() {}
    }

    /// A place for one more request, if there is one.
    pub fn slot(&self) -> Option<OwnedSemaphorePermit> {
        self.in_flight.clone().try_acquire_owned().ok()
    }

    /// A place for one more connection, if there is one.
    pub fn connection(&self) -> Option<OwnedSemaphorePermit> {
        self.connections.clone().try_acquire_owned().ok()
    }

    /// Room for the answers it hasn't read yet: [`MAX_UNREAD`] bytes.
    pub fn unread(&self) -> Arc<Semaphore> {
        self.unread.clone()
    }

    /// Room for what it is sending: [`MAX_AGENT_FRAME_LEN`] bytes.
    pub fn unheard(&self) -> Arc<Semaphore> {
        self.unheard.clone()
    }
}

/// The keys of the sessions that run now. In memory only.
#[derive(Default, Clone)]
pub(crate) struct AgentKeys(Arc<Mutex<Vec<(SecretString, AgentPass)>>>);

impl AgentKeys {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(SecretString, AgentPass)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new key for a session of `thread` that is about to start.
    pub(crate) fn issue(&self, thread: &ThreadId) -> SessionKey {
        // Two random (v4) ids: 244 bits from the system.
        let id = || uuid::Uuid::new_v4().simple().to_string();
        let key = SecretString::new(id() + &id());
        let (held, session) = watch::channel(());
        let pass = AgentPass::new(thread.clone(), session);
        self.lock().push((key.clone(), pass));
        SessionKey {
            key,
            held: Some(held),
            keys: self.clone(),
        }
    }

    pub(crate) fn whose(&self, key: &str) -> Option<AgentPass> {
        self.lock()
            .iter()
            .find(|(live, _)| live.expose().as_bytes().ct_eq(key.as_bytes()).into())
            .map(|(_, pass)| pass.clone())
    }
}

/// A running session's key. Dropping it ends what the key opens, and the
/// connections made with it.
pub(crate) struct SessionKey {
    key: SecretString,
    held: Option<watch::Sender<()>>,
    keys: AgentKeys,
}

impl SessionKey {
    pub(crate) fn expose(&self) -> &str {
        self.key.expose()
    }
}

impl Drop for SessionKey {
    fn drop(&mut self) {
        self.held = None;
        self.keys.lock().retain(|(_, pass)| !pass.is_over());
    }
}

fn not_an_agents(what: &str) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::Forbidden,
        format!("{what} is the person's to do, not an agent's. Ask them if it is needed."),
    )
}

pub(crate) fn over() -> ErrorBody {
    ErrorBody::new(ErrorCode::Forbidden, "this agent's session has ended")
}

/// Only its own thread.
fn own(me: &ThreadId, thread: &ThreadId) -> CoreResult<()> {
    if thread == me {
        Ok(())
    } else {
        Err(ErrorBody::new(
            ErrorCode::Forbidden,
            "an agent does this for its own thread only",
        ))
    }
}

/// The same where the thread may be left out: then it is its own.
fn as_own(me: &ThreadId, thread: &mut Option<ThreadId>) -> CoreResult<()> {
    if let Some(thread) = thread {
        own(me, thread)?;
    }
    *thread = Some(me.clone());
    Ok(())
}

/// Names of things from an agent's request, no longer than such names are:
/// they are kept, and in every list of threads.
fn short(names: [&Option<String>; 2]) -> CoreResult<()> {
    if names.into_iter().flatten().any(|name| name.len() > 200) {
        return Err(ErrorBody::new(
            ErrorCode::BadRequest,
            "no model or effort has so long a name",
        ));
    }
    Ok(())
}

/// What an agent writes that arrives as a message: it can't mention a thread
/// for the person.
fn written_by_an_agent(text: &mut String) -> CoreResult<()> {
    if text.len() > MAX_PROMPT {
        return Err(ErrorBody::new(
            ErrorCode::BadRequest,
            format!(
                "this is too long ({} KB; {} KB at most)",
                text.len().div_ceil(1024),
                MAX_PROMPT / 1024
            ),
        ));
    }
    if let std::borrow::Cow::Owned(plain) = thread_ref::without_ids(text) {
        *text = plain;
    }
    Ok(())
}

impl Core {
    /// Whose key this is, if it is one of a session that runs.
    pub fn agent_with_key(&self, key: &str) -> Option<AgentPass> {
        self.agent_keys.whose(key)
    }

    /// [`Core::handle`] for an agent.
    pub async fn handle_agent(
        self: &Arc<Self>,
        mut req: Request,
        agent: &AgentPass,
    ) -> CoreResult<Response> {
        if agent.is_over() {
            return Err(over());
        }
        let me = agent.thread();
        match &mut req {
            // Its own thread: the browser and devices it uses there, a secret
            // it asks the person for there.
            Request::BrowserCall { thread_id, .. }
            | Request::RequestSecret { thread_id, .. } => own(me, thread_id)?,
            Request::DeviceBoot { id, thread_id, .. }
            | Request::DeviceInput { id, thread_id, .. }
            | Request::DeviceCapture { id, thread_id } => {
                as_own(me, thread_id)?;
                self.ask_about_phone(agent, id).await?;
            }
            Request::DeviceApp { id, app, thread_id } => {
                as_own(me, thread_id)?;
                self.ask_about_phone(agent, id).await?;
                match app {
                    DeviceApp::Install { path } => {
                        // Nobody is asked about one that isn't there.
                        check_install_path(path)?;
                        self.ask_about_apps(agent, id).await?;
                    }
                    DeviceApp::Uninstall { .. } => self.ask_about_apps(agent, id).await?,
                    DeviceApp::Launch { .. }
                    | DeviceApp::Terminate { .. }
                    | DeviceApp::OpenUrl { .. } => {}
                }
            }
            // Devices are the computer's, not a thread's.
            Request::DeviceShutdown { id }
            | Request::DeviceSettings { id } => self.ask_about_phone(agent, id).await?,
            Request::DeviceSet { id, setting } => {
                self.ask_about_phone(agent, id).await?;
                if matches!(setting, DeviceSetting::Permission { .. }) {
                    self.ask_about_apps(agent, id).await?;
                }
            }
            Request::DeviceList
            // The file it names is one of those `RequestSecret` made.
            | Request::DeleteSecret { .. }
            | Request::Ping => {}

            // Other threads: reading those it may read (`agent_limits`). It
            // starts them and writes to them with its project's own tools.
            Request::ReadThread { from, .. } => as_own(me, from)?,
            Request::GetDiff {
                thread_id, from, ..
            } => {
                self.called_by_number(me, thread_id)?;
                as_own(me, from)?;
            }
            Request::ThreadOutcome { thread_id, from } => {
                own(me, thread_id)?;
                as_own(me, from)?;
            }

            // Its project's automations. Each change is asked about.
            Request::ListAutomations => {
                return Ok(Response::Json {
                    value: self.automations_json(Some(&self.agent_reads(me)?))?,
                });
            }
            Request::SaveAutomation { id, spec, from } => {
                as_own(me, from)?;
                self.ask_about_saving(agent, id.as_ref(), spec).await?;
            }
            Request::DeleteAutomation { id } => {
                self.ask_about_automation(agent, id, "delete").await?;
            }
            Request::RunAutomation { id } => {
                self.ask_about_automation(agent, id, "run now").await?;
            }

            // A project's own tools (`project_tools`): each says there what it
            // may do.
            Request::AgentTools => return self.agent_tools(me).await,
            Request::AgentToolCall { name, arguments } => {
                let arguments = std::mem::take(arguments);
                return self.agent_tool_call(agent, name, arguments).await;
            }

            // Which agents it can start.
            Request::ProbeHarness { .. } => {}
            Request::ListModels { harness, .. } => return self.models_for_agent(harness).await,

            // Answering for the person: approvals, questions, secrets, a tab
            // handed to them, a project's commands.
            Request::RespondRequest { .. }
            | Request::SubmitSecret { .. }
            | Request::PressCard { .. }
            | Request::AllowCommands { .. }
            | Request::ListAllowed { .. }
            | Request::TakeBackAllowed { .. }
            | Request::PutBackAllowed { .. }
            | Request::PageHandoffDone { .. } => return Err(not_an_agents("Answering a question")),

            // What agents may do, and with what.
            Request::SetPermissionMode { .. }
            | Request::SetModel { .. }
            | Request::SetEffort { .. }
            | Request::SetThreadHarness { .. }
            | Request::SetThreadWorkspace { .. } => {
                return Err(not_an_agents("Changing what a thread runs with"));
            }
            Request::GetSettings
            | Request::ChangeSetting { .. }
            | Request::ReloadConfig
            | Request::UpdateStatus
            | Request::CheckForUpdates { .. }
            | Request::SaveTheme { .. }
            | Request::DeleteTheme { .. }
            | Request::UiFiles { .. }
            | Request::PutUiState { .. }
            | Request::UpdateHarness { .. }
            | Request::SetUpAgent { .. }
            | Request::AgentAccounts { .. }
            | Request::ServiceKeys
            | Request::ChangeKeys { .. }
            | Request::SetAutomationEnabled { .. }
            | Request::SavePrompt { .. }
            | Request::DeletePrompt { .. } => return Err(not_an_agents("Changing or reading settings")),
            Request::AddProject { .. }
            | Request::NewProject { .. }
            | Request::EditProject { .. }
            | Request::ArchiveProject { .. }
            | Request::LookAtFolder { .. }
            | Request::FindFolders { .. }
            | Request::SetChatFolder { .. }
            | Request::ChangeChatFolders { .. }
            | Request::CreateProject { .. }
            | Request::CloneProject { .. }
            | Request::RenameProject { .. }
            | Request::MuteProject { .. }
            | Request::RemoveProject { .. }
            | Request::SetProjectIcon { .. }
            | Request::SetProjectDefaults { .. } => return Err(not_an_agents("Managing projects")),
            // It was given what is on when it started.
            // (A tool it has, it asks for with `ClientMsg::Tool`.)
            Request::ProjectContext { .. }
            | Request::ChangeProjectContext { .. }
            | Request::AllowChange { .. }
            | Request::SetChangeUndone { .. }
            | Request::CheckToolDraft { .. }
            | Request::CheckProjectTool { .. }
            | Request::AgentsTools { .. }
            | Request::MoveToolHere { .. }
            | Request::MoveToolBack { .. }
            | Request::StopToolCheck { .. }
            | Request::StartToolSignIn { .. }
            | Request::FinishToolSignIn { .. }
            | Request::StopToolSignIn { .. }
            | Request::FindPlugins { .. }
            | Request::LookAtPlugin { .. }
            | Request::StopLookingAtPlugin { .. }
            | Request::AddPlugin { .. }
            | Request::PluginIcon { .. }
            | Request::AddMarketplace { .. }
            | Request::RemoveMarketplace { .. }
            | Request::RestoreMarketplace { .. } => {
                return Err(not_an_agents("Handling a project's context"));
            }
            // They change every chat of every agent.
            Request::LookAtAgent { .. }
            | Request::ChangeAgent { .. }
            | Request::SignInForAgent { .. }
            | Request::FindAgentPlugins { .. }
            | Request::OpenAgentPlugin { .. }
            | Request::AgentPluginPage { .. }
            | Request::CloseAgentPlugin { .. }
            | Request::FindAgentPackage { .. }
            | Request::AgentPluginIcon { .. } => {
                return Err(not_an_agents("Handling plugins and skills"));
            }
            // Its own tool for them says who it is.
            Request::ListNotes { .. }
            | Request::ReadNote { .. }
            | Request::SaveNote { .. }
            | Request::DeleteNote { .. }
            | Request::RestoreNote { .. }
            | Request::ForgetNotes { .. } => return Err(not_an_agents("Handling notes for the person")),
            Request::ListArtifacts { .. }
            | Request::ListAllArtifacts
            | Request::ReadArtifact { .. }
            | Request::ArtifactOpen { .. }
            | Request::ArtifactPicture { .. }
            | Request::RenameArtifact { .. }
            | Request::PinArtifact { .. }
            | Request::MakeArtifactLatest { .. }
            | Request::DuplicateArtifact { .. }
            | Request::DeleteArtifact { .. }
            | Request::RestoreArtifact { .. }
            | Request::SaveArtifact { .. }
            | Request::CopyArtifact { .. }
            | Request::PlaceArtifact { .. }
            | Request::ArtifactCanvas { .. }
            | Request::DesignFrames { .. }
            | Request::DrawArtifact { .. }
            | Request::AskAboutArtifact { .. }
            | Request::ArtifactAt { .. }
            | Request::ArtifactTakesPress { .. }
            | Request::ArtifactPins { .. }
            | Request::AddArtifactComment { .. }
            | Request::EditArtifactComment { .. }
            | Request::RemoveArtifactComments { .. }
            | Request::RestoreArtifactComments { .. }
            | Request::SendArtifactComments { .. } => {
                return Err(not_an_agents("Handling artifacts for the person"));
            }
            Request::WebStatus
            | Request::WebRotateToken
            | Request::WebRevokeSession { .. }
            | Request::WebRevokeAllSessions => return Err(not_an_agents("Managing web access")),
            Request::MachineWork | Request::SetMachineWork { .. } | Request::StopMachineWork { .. } => {
                return Err(not_an_agents("where agents may work"));
            }
            Request::DoorShare { .. } | Request::DoorAnswer { .. } | Request::DoorRemove { .. } | Request::TerminalThere { .. } | Request::DoorGrant { .. } | Request::DoorWish { .. } | Request::DoorScreenGrant { .. } | Request::DoorScreenWish { .. } | Request::DoorStopScreen { .. } | Request::DoorConnect { .. } | Request::DoorConnectSsh { .. } | Request::DoorConfirm { .. } => {
                return Err(not_an_agents("Letting other machines in"));
            }
            // What the person may do there, their agents here may not.
            Request::Machine { .. } => return Err(not_an_agents("Using another machine")),
            Request::Shutdown { .. } => return Err(not_an_agents("Stopping the app")),

            // Speaking as the person, and what they do to threads.
            Request::SpawnThread { .. }
            | Request::ListThreads { .. }
            | Request::Steer { .. }
            | Request::Interrupt { .. }
            | Request::StopWork { .. }
            | Request::CreateChat { .. }
            | Request::EarlierChats { .. }
            | Request::OpenEarlierChat { .. }
            | Request::RenameEarlierChat { .. }
            | Request::HideEarlierChat { .. }
            | Request::CreateThread { .. }
            | Request::OpenCoordinator { .. }
            | Request::StartPlanned { .. }
            | Request::SetThreadResolved { .. }
            | Request::SendMessage { .. }
            | Request::Enqueue { .. }
            | Request::Dequeue { .. }
            | Request::MoveQueued { .. }
            | Request::SendQueued { .. }
            | Request::SendQueueNow { .. }
            | Request::ResumeAtReset { .. }
            | Request::HandOff { .. }
            | Request::RevertTurn { .. }
            | Request::RetryTurn { .. }
            | Request::ForkThread { .. }
            | Request::MergeThread { .. }
            | Request::LookAtMerge { .. }
            | Request::RenameThread { .. }
            | Request::ArchiveThread { .. }
            | Request::UnarchiveThread { .. }
            | Request::DeleteThread { .. }
            | Request::LookAtDelete { .. }
            | Request::Delete { .. }
            | Request::UndoDelete { .. }
            | Request::SetDraft { .. }
            | Request::MarkSeen { .. }
            | Request::StopSubagent { .. }
            | Request::AskOnce { .. }
            | Request::CleanUpWorktree { .. }
            | Request::RestoreBranch { .. }
            | Request::RemoveWorktreeLeftovers { .. }
            | Request::CreatePullRequest { .. }
            | Request::RefreshPullRequest { .. }
            | Request::GitFileAction { .. }
            | Request::GitApplyPatch { .. }
            | Request::RunVerify { .. } => return Err(not_an_agents("This")),

            // What the app shows the person: the daemon would read or run it
            // for the agent, outside what the agent's own limits say.
            Request::ListDir { .. }
            | Request::ReadFile { .. }
            | Request::WriteFile { .. }
            | Request::ReadPath { .. }
            | Request::FilesExist { .. }
            | Request::FindFiles { .. }
            | Request::TerminalOpen { .. }
            | Request::TerminalInput { .. }
            | Request::TerminalResize { .. }
            | Request::TerminalClose { .. }
            | Request::ListTerminals { .. }
            | Request::PageOpen { .. }
            | Request::PageOpenFile { .. }
            | Request::PageList { .. }
            | Request::PageNavigate { .. }
            | Request::PageInput { .. }
            | Request::PageResize { .. }
            | Request::PageSelection { .. }
            | Request::PageClose { .. }
            | Request::PageZoom { .. }
            | Request::PageEmulate { .. }
            | Request::PageClearData { .. }
            | Request::PageCapture { .. }
            | Request::PageAnnotate { .. }
            | Request::PageUnpin { .. }
            | Request::ShowView { .. }
            | Request::ViewOpen { .. }
            | Request::ViewTheme { .. }
            | Request::ViewState { .. }
            | Request::ViewKeep { .. }
            | Request::ThreadItems { .. }
            | Request::SearchThreads { .. }
            | Request::AgentInfo { .. }
            | Request::PlanLimits { .. }
            | Request::UsageReport { .. }
            | Request::ListCommands { .. }
            | Request::ListBranches { .. }
            | Request::WorktreeLeftovers
            | Request::GitHubLogin
            | Request::PullRequestDetails { .. }
            | Request::LookUpPulls { .. }
            | Request::FindMedia { .. }
            | Request::ListIssues { .. }
            | Request::ListPorts { .. }
            | Request::ListPrompts { .. }
            | Request::ListVerifyChecks { .. }
            | Request::InspectWorkspaceContext { .. }
            | Request::ProjectIcon { .. }
            | Request::ProjectActions { .. }
            | Request::BrowserApp { .. }
            | Request::VoiceStatus
            | Request::VoiceDownload { .. }
            | Request::VoiceCancelDownload { .. }
            | Request::VoiceRemoveModel { .. }
            | Request::VoiceTranscribe { .. }
            | Request::VoiceCleanup { .. }
            | Request::VoiceUnload
            | Request::VoiceLiveStart { .. }
            | Request::VoiceLiveFeed { .. }
            | Request::VoiceLiveFinish { .. }
            | Request::VoiceLiveCancel { .. } => return Err(not_an_agents("This")),
        }
        Ok(match self.handle(req).await? {
            // Not the person's account, nor where the program lives.
            Response::HarnessStatus { mut status } => {
                status.auth = None;
                status.path = None;
                Response::HarnessStatus { status }
            }
            other => other,
        })
    }

    /// Ask the person in the agent's thread ([`Core::ask_agent`]). An answer
    /// that comes after its session ended allows nothing.
    async fn ask(
        self: &Arc<Self>,
        agent: &AgentPass,
        title: String,
        reason: String,
    ) -> CoreResult<()> {
        self.ask_agent(agent.thread(), title, reason).await?;
        if agent.is_over() { Err(over()) } else { Ok(()) }
    }

    /// "t2", as the agents of a project call its threads, is that thread's id.
    fn called_by_number(&self, me: &ThreadId, id: &mut ThreadId) -> CoreResult<()> {
        let number = id.as_str().strip_prefix('t').and_then(|n| n.parse().ok());
        let Some(number) = number else {
            return Ok(());
        };
        let project = self.load_thread(me)?.project_id;
        let threads = self.with_store(|s| s.threads())?;
        if let Some(thread) = threads
            .into_iter()
            .find(|t| t.project_id == project && t.number() == Some(number))
        {
            *id = thread.id;
        }
        Ok(())
    }

    /// Automation `id`, if `me`'s agent may know of it.
    fn agents_automation(&self, me: &ThreadId, id: &AutomationId) -> CoreResult<Automation> {
        let readable = self.agent_reads(me)?;
        self.with_store(|s| s.automation(id))?
            .filter(|a| readable.allows_automation(a))
            .ok_or_else(|| {
                ErrorBody::new(
                    ErrorCode::NotFound,
                    "no such automation in this thread's project",
                )
            })
    }

    /// One of the person's own phones, plugged in to this computer, has
    /// their life on it. A simulator is a thing to try programs on.
    async fn ask_about_phone(self: &Arc<Self>, agent: &AgentPass, id: &DeviceId) -> CoreResult<()> {
        if id.phone_serial().is_none() {
            return Ok(());
        }
        let device = self.device_asked_about(id).await?;
        let phone = named(&device);
        self.ask_about_device(
            agent,
            Wanted::Phone(id.clone()),
            format!("use {phone}"),
            "The agent sees and does there what you can.",
            &phone,
        )
        .await
    }

    /// What is on a device, and what it may do there.
    async fn ask_about_apps(self: &Arc<Self>, agent: &AgentPass, id: &DeviceId) -> CoreResult<()> {
        let device = self.device_asked_about(id).await?;
        // Nothing the agent is held in holds what it installs there.
        let reason = match id.platform() {
            Some(DevicePlatform::Ios) => {
                "An app on a simulator can read and change your files on this computer."
            }
            _ => "Removing an app deletes what it has stored.",
        };
        let device = named(&device);
        self.ask_about_device(
            agent,
            Wanted::Apps(id.clone()),
            format!("install and remove apps on {device}, and set what they may do there"),
            reason,
            &format!("apps on {device}"),
        )
        .await
    }

    async fn ask_about_device(
        self: &Arc<Self>,
        agent: &AgentPass,
        wanted: Wanted,
        title: String,
        reason: &str,
        covers: &str,
    ) -> CoreResult<()> {
        let declined = format!(
            "The user declined: {title}. Don't try another way to do it; ask them what they want instead."
        );
        let card = Card {
            title,
            reason: reason.into(),
            covers: covers.into(),
            declined,
            does: None,
        };
        self.ask_for(agent.thread(), wanted, card).await?;
        // An answer that comes after its session ended allows it nothing.
        if agent.is_over() { Err(over()) } else { Ok(()) }
    }

    async fn device_asked_about(&self, id: &DeviceId) -> CoreResult<DeviceInfo> {
        if self.devices.info(id).is_none() {
            self.devices.refresh().await;
        }
        self.devices
            .info(id)
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such device"))
    }

    /// An automation an agent wants to create (`id: None`) or change.
    async fn ask_about_saving(
        self: &Arc<Self>,
        agent: &AgentPass,
        id: Option<&AutomationId>,
        spec: &mut AutomationSpec,
    ) -> CoreResult<()> {
        let me = agent.thread();
        let readable = self.agent_reads(me)?;
        if spec.project_id != readable.caller().project_id {
            return Err(not_an_agents("An automation in another project"));
        }
        let before = id.map(|id| self.agents_automation(me, id)).transpose()?;
        // What the person wrote in it themselves stays as it is.
        if before.as_ref().is_none_or(|b| b.spec.prompt != spec.prompt) {
            written_by_an_agent(&mut spec.prompt)?;
        }
        if before.as_ref().is_none_or(|b| b.spec.name != spec.name) {
            spec.name = one_line(&spec.name, MAX_NAME);
        }
        short([&spec.model, &spec.effort])?;
        if let Schedule::Cron { expr } = &spec.schedule {
            short([&Some(expr.clone()), &None])?;
        }
        let runs_with = self.check_agent_automation(me, spec)?;
        // Said on the card and kept: unset would leave it to the agent that
        // runs, whatever that does by itself. One in full access may leave
        // the person's as they left it.
        let caller = readable.caller();
        let full =
            crate::agent_limits::thread_level(caller.permission_mode) == PermissionMode::FullAccess;
        if !(full
            && before
                .as_ref()
                .is_some_and(|b| b.spec.permission_mode.is_none()))
        {
            spec.permission_mode = Some(runs_with);
        }
        let title = match &before {
            Some(before) if before.spec.name != spec.name => format!(
                "change the automation {} (now {})",
                quoted(&before.spec.name, MAX_NAME),
                quoted(&spec.name, MAX_NAME)
            ),
            before => format!(
                "{} the automation {}",
                if before.is_some() { "change" } else { "create" },
                quoted(&spec.name, MAX_NAME)
            ),
        };
        let goes_on = match before.clone() {
            Some(mut after) => {
                after.spec = spec.clone();
                after.saved_by_agent = true;
                self.goes_on_in(&after)?
            }
            None => None,
        };
        self.ask(agent, title, self.automation_in_words(spec, goes_on)?)
            .await?;
        // The person said yes to a change of the one they were shown.
        if let Some(before) = before
            && self.agents_automation(me, &before.id)?.spec != before.spec
        {
            return Err(changed_meanwhile());
        }
        Ok(())
    }

    /// What the person is told of an automation before they say yes.
    /// `goes_on`: the thread its next run goes on in, if it does.
    fn automation_in_words(
        &self,
        spec: &AutomationSpec,
        goes_on: Option<Thread>,
    ) -> CoreResult<String> {
        let project = self
            .with_store(|s| s.project(&spec.project_id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "its project is gone"))?;
        // What a thread that is there runs with is its own.
        let (harness, mode, model, effort) = match &goes_on {
            Some(t) => {
                let known = t.permission_mode.filter(|_| !t.mode_unsure);
                (t.harness.clone(), known, &t.model, &t.effort)
            }
            None => {
                // One that isn't set up any more is still deleted by name.
                let harness = match (self.run_harness(spec, &project), &spec.harness) {
                    (Err(_), Some(gone)) => gone.clone(),
                    (harness, _) => harness?,
                };
                let mode = spec
                    .permission_mode
                    .or_else(|| crate::thread_defaults(&self.config(), &harness).1);
                (harness, mode, &spec.model, &spec.effort)
            }
        };
        let mut words = format!(
            "{}: {}, {}, with {}",
            if spec.enabled {
                "It runs by itself"
            } else {
                "It is off; turned on, it runs by itself"
            },
            crate::automations::describe(&spec.schedule),
            match (&goes_on, spec.reuse_thread) {
                (Some(_), _) => "in the thread of its last run",
                (None, true) => "in a new thread that later runs go on in",
                (None, false) => "in a new thread each time",
            },
            one_line(harness.as_str(), MAX_NAME),
        );
        for (what, name) in [("model", model), ("effort", effort)] {
            if let Some(name) = name {
                words.push_str(&format!(", {what} {}", one_line(name, MAX_NAME)));
            }
        }
        words.push_str(&match mode {
            Some(mode) => format!(" and {} permissions", mode_label(mode)),
            None => " and permissions of its own, whatever they allow".into(),
        });
        if spec.worktree && goes_on.is_none() {
            words.push_str(
                ", in a new worktree, where the project's setup command runs if you allowed it",
            );
        }
        let long = spec.prompt.chars().count();
        if long > PROMPT_SHOWN {
            words.push_str(&format!(
                ".\n\nIts prompt has {long} characters; the first {PROMPT_SHOWN}:\n\n"
            ));
        } else {
            words.push_str(".\n\nIts prompt:\n\n");
        }
        // They see all there is in it, in the order it is in.
        let prompt = spec.prompt.replace(loft_protocol::unseen, "\u{fffd}");
        words.push_str(&shorten(&prompt, PROMPT_SHOWN));
        Ok(words)
    }

    async fn ask_about_automation(
        self: &Arc<Self>,
        agent: &AgentPass,
        id: &AutomationId,
        what: &str,
    ) -> CoreResult<()> {
        let asked = self.agents_automation(agent.thread(), id)?;
        let name = quoted(&asked.spec.name, MAX_NAME);
        self.ask(
            agent,
            format!("{what} the automation {name}"),
            self.automation_in_words(&asked.spec, self.goes_on_in(&asked)?)?,
        )
        .await?;
        // The person said yes to the one they were shown.
        if self.agents_automation(agent.thread(), id)?.spec != asked.spec {
            return Err(changed_meanwhile());
        }
        Ok(())
    }
}

/// What a card calls a device: whether it is the person's own phone comes
/// first, as an emulator may have the same name.
fn named(device: &DeviceInfo) -> String {
    let what = match device.platform {
        _ if device.id.phone_serial().is_some() => "your phone",
        DevicePlatform::Ios => "the simulator",
        DevicePlatform::Android => "the emulator",
    };
    let os = one_line(&device.os, MAX_NAME);
    format!("{what} {} ({os})", quoted(&device.name, MAX_NAME))
}

fn changed_meanwhile() -> ErrorBody {
    ErrorBody::new(
        ErrorCode::Conflict,
        "the automation changed while the user was asked; ask again",
    )
}
