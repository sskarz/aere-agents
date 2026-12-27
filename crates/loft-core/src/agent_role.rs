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

use crate::{Core, CoreResult};
use loft_protocol::{
    Automation, AutomationId, ErrorBody, ErrorCode, ForkKind, Request, Response, SecretString,
    Thread, ThreadId, thread_ref,
};
use std::sync::{Arc, Mutex, PoisonError};
use subtle::ConstantTimeEq as _;
use tokio::sync::watch;

/// Who holds an agent's key: that agent, while its session lasts.
#[derive(Debug, Clone)]
pub struct AgentPass {
    thread: ThreadId,
    /// Its sender is the session's [`SessionKey`].
    session: watch::Receiver<()>,
}

impl AgentPass {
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
        let thread = thread.clone();
        self.lock()
            .push((key.clone(), AgentPass { thread, session }));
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

fn over() -> ErrorBody {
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
fn as_own(me: &ThreadId, thread: Option<ThreadId>) -> CoreResult<Option<ThreadId>> {
    if let Some(thread) = &thread {
        own(me, thread)?;
    }
    Ok(Some(me.clone()))
}

impl Core {
    /// Whose key this is, if it is one of a session that runs.
    pub fn agent_with_key(&self, key: &str) -> Option<AgentPass> {
        self.agent_keys.whose(key)
    }

    /// [`Core::handle`] for an agent.
    pub async fn handle_agent(
        self: &Arc<Self>,
        req: Request,
        agent: &AgentPass,
    ) -> CoreResult<Response> {
        if agent.is_over() {
            return Err(over());
        }
        let me = agent.thread();
        match req {
            // Its own thread: the browser and devices it uses there, what it
            // shows there, a secret it asks the person for there.
            Request::BrowserCall { ref thread_id, .. }
            | Request::ShowView { ref thread_id, .. }
            | Request::RequestSecret { ref thread_id, .. } => {
                own(me, thread_id)?;
                self.handle(req).await
            }
            Request::DeviceBoot {
                id,
                thread_id,
                wait,
            } => {
                let thread_id = as_own(me, thread_id)?;
                self.handle(Request::DeviceBoot {
                    id,
                    thread_id,
                    wait,
                })
                .await
            }
            Request::DeviceInput {
                id,
                input,
                thread_id,
            } => {
                let thread_id = as_own(me, thread_id)?;
                self.handle(Request::DeviceInput {
                    id,
                    input,
                    thread_id,
                })
                .await
            }
            Request::DeviceCapture { id, thread_id } => {
                let thread_id = as_own(me, thread_id)?;
                self.handle(Request::DeviceCapture { id, thread_id }).await
            }
            Request::DeviceApp { id, app, thread_id } => {
                let thread_id = as_own(me, thread_id)?;
                self.handle(Request::DeviceApp { id, app, thread_id }).await
            }
            // Devices are the computer's, not a thread's.
            Request::DeviceList
            | Request::DeviceShutdown { .. }
            | Request::DeviceSet { .. }
            | Request::DeviceSettings { .. }
            // The file it names is one of those `RequestSecret` made.
            | Request::DeleteSecret { .. }
            | Request::Ping => self.handle(req).await,

            // Threads: reading those it may read (`agent_limits`).
            Request::ListThreads {
                query,
                project_id,
                from,
            } => {
                let from = as_own(me, from)?;
                self.handle(Request::ListThreads {
                    query,
                    project_id,
                    from,
                })
                .await
            }
            Request::ReadThread {
                thread_id,
                detail,
                from,
            } => {
                let from = as_own(me, from)?;
                self.handle(Request::ReadThread {
                    thread_id,
                    detail,
                    from,
                })
                .await
            }
            Request::GetDiff {
                thread_id,
                scope,
                from,
            } => {
                let from = as_own(me, from)?;
                self.handle(Request::GetDiff {
                    thread_id,
                    scope,
                    from,
                })
                .await
            }
            Request::ThreadOutcome { thread_id, from } => {
                let from = as_own(me, from)?;
                self.handle(Request::ThreadOutcome { thread_id, from })
                    .await
            }
            // Starting others in its project (or as a chat), and working
            // with those.
            Request::SpawnThread {
                from,
                prompt,
                title,
                harness,
                model,
                effort,
                permission_mode,
                worktree,
                top_level,
                project,
                chat,
            } => {
                own(me, &from)?;
                if project.is_some() {
                    return Err(not_an_agents("Starting a thread in another project"));
                }
                self.handle(Request::SpawnThread {
                    from,
                    prompt: thread_ref::without_ids(&prompt).into_owned(),
                    title,
                    harness,
                    model,
                    effort,
                    permission_mode,
                    worktree,
                    top_level,
                    project,
                    chat,
                })
                .await
            }
            Request::Steer {
                thread_id,
                text,
                attachments,
            } => {
                let child = self.spawned_by(me, &thread_id)?.ok_or_else(|| {
                    ErrorBody::new(
                        ErrorCode::Forbidden,
                        "an agent writes only to threads it started",
                    )
                })?;
                // The person may have given it more since.
                let mode = self.mode_or_default(&child.harness, child.permission_mode);
                self.check_agent_grants(me, mode, "the thread it writes to")?;
                // A path would have the daemon read the file for it.
                if !attachments.is_empty() {
                    return Err(not_an_agents("Attaching files"));
                }
                self.handle(Request::Steer {
                    thread_id,
                    text: thread_ref::without_ids(&text).into_owned(),
                    attachments,
                })
                .await
            }
            Request::Interrupt { ref thread_id } => {
                if self.spawned_by(me, thread_id)?.is_none() {
                    self.check_agent_reads(me, thread_id)?;
                    let title = self.load_thread(thread_id)?.title;
                    self.ask(
                        agent,
                        format!("stop the thread “{title}”"),
                        "The agent asked to stop another thread's running turn, one it \
                         didn't start."
                            .into(),
                    )
                    .await?;
                }
                self.handle(req).await
            }

            // Its project's automations. Each change is asked about.
            Request::ListAutomations => Ok(Response::Json {
                value: self.automations_json(Some(&self.agent_reads(me)?))?,
            }),
            Request::SaveAutomation { id, mut spec, from } => {
                let from = as_own(me, from)?;
                let readable = self.agent_reads(me)?;
                if spec.project_id != readable.caller().project_id {
                    return Err(not_an_agents("An automation in another project"));
                }
                if let Some(id) = &id {
                    self.agents_automation(me, id)?;
                }
                self.check_agent_automation(me, &spec)?;
                spec.prompt = thread_ref::without_ids(&spec.prompt).into_owned();
                let what = if id.is_some() { "change" } else { "create" };
                self.ask(
                    agent,
                    format!("{what} the automation “{}”", spec.name),
                    format!(
                        "It starts a new thread on its schedule, with this prompt: {}",
                        crate::agent_limits::shorten(&spec.prompt, 400)
                    ),
                )
                .await?;
                self.handle(Request::SaveAutomation { id, spec, from }).await
            }
            Request::DeleteAutomation { ref id } => {
                self.ask_about_automation(agent, id, "delete").await?;
                self.handle(req).await
            }
            Request::RunAutomation { ref id } => {
                self.ask_about_automation(agent, id, "run now").await?;
                self.handle(req).await
            }

            // Which agents it can start. Not the person's account, nor where
            // the program lives.
            Request::ProbeHarness { .. } => match self.handle(req).await? {
                Response::HarnessStatus { mut status } => {
                    status.auth = None;
                    status.path = None;
                    Ok(Response::HarnessStatus { status })
                }
                other => Ok(other),
            },
            Request::ListModels { harness, .. } => {
                self.handle(Request::ListModels {
                    harness,
                    refresh: false,
                })
                .await
            }

            // Answering for the person: approvals, questions, secrets, a tab
            // handed to them.
            Request::RespondRequest { .. }
            | Request::SubmitSecret { .. }
            | Request::PageHandoffDone { .. } => Err(not_an_agents("Answering a question")),

            // What agents may do, and with what.
            Request::SetPermissionMode { .. }
            | Request::SetModel { .. }
            | Request::SetEffort { .. }
            | Request::SetThreadHarness { .. }
            | Request::SetThreadWorkspace { .. } => {
                Err(not_an_agents("Changing what a thread runs with"))
            }
            Request::GetSettings
            | Request::ChangeSetting { .. }
            | Request::ReloadConfig
            | Request::SaveTheme { .. }
            | Request::DeleteTheme { .. }
            | Request::UiFiles { .. }
            | Request::PutUiState { .. }
            | Request::UpdateHarness { .. }
            | Request::SetAutomationEnabled { .. }
            | Request::SavePrompt { .. }
            | Request::DeletePrompt { .. } => Err(not_an_agents("Changing or reading settings")),
            Request::ListProjects
            | Request::AddProject { .. }
            | Request::CreateProject { .. }
            | Request::CloneProject { .. }
            | Request::RenameProject { .. }
            | Request::RemoveProject { .. }
            | Request::SetProjectIcon { .. }
            | Request::SetProjectDefaults { .. } => Err(not_an_agents("Managing projects")),
            Request::WebStatus
            | Request::WebRotateToken
            | Request::WebRevokeSession { .. }
            | Request::WebRevokeAllSessions
            | Request::WebLinkStart
            | Request::WebLinkCancel
            | Request::WebUnlink
            | Request::WebSync => Err(not_an_agents("Managing web access")),
            Request::Shutdown { .. } => Err(not_an_agents("Stopping the app")),

            // Speaking as the person, and what they do to threads.
            Request::CreateChat { .. }
            | Request::CreateThread { .. }
            | Request::SendMessage { .. }
            | Request::Enqueue { .. }
            | Request::Dequeue { .. }
            | Request::MoveQueued { .. }
            | Request::SendQueued { .. }
            | Request::ResumeAtReset { .. }
            | Request::RevertTurn { .. }
            | Request::RetryTurn { .. }
            | Request::ForkThread { .. }
            | Request::MergeThread { .. }
            | Request::RenameThread { .. }
            | Request::ArchiveThread { .. }
            | Request::UnarchiveThread { .. }
            | Request::DeleteThread { .. }
            | Request::SetDraft { .. }
            | Request::StopSubagent { .. }
            | Request::AskOnce { .. }
            | Request::CleanUpWorktree { .. }
            | Request::RestoreBranch { .. }
            | Request::RemoveWorktreeLeftovers { .. }
            | Request::CreatePullRequest { .. }
            | Request::RefreshPullRequest { .. }
            | Request::GitFileAction { .. }
            | Request::GitApplyPatch { .. }
            | Request::RunVerify { .. } => Err(not_an_agents("This")),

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
            | Request::ListIssues { .. }
            | Request::ListPorts { .. }
            | Request::ListPrompts { .. }
            | Request::ListVerifyChecks { .. }
            | Request::InspectWorkspaceContext { .. }
            | Request::ProjectIcon { .. }
            | Request::ProjectActions { .. }
            | Request::CheckAppUpdate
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
            | Request::VoiceLiveCancel { .. } => Err(not_an_agents("This")),
        }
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

    /// Thread `id`, if `me`'s agent started it.
    fn spawned_by(&self, me: &ThreadId, id: &ThreadId) -> CoreResult<Option<Thread>> {
        let thread = self.with_store(|s| s.thread(id))?;
        Ok(thread.filter(|t| {
            t.parent
                .as_ref()
                .is_some_and(|p| p.kind == ForkKind::Spawned && &p.thread_id == me)
        }))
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

    async fn ask_about_automation(
        self: &Arc<Self>,
        agent: &AgentPass,
        id: &AutomationId,
        what: &str,
    ) -> CoreResult<()> {
        let asked = self.agents_automation(agent.thread(), id)?;
        self.ask(
            agent,
            format!("{what} the automation “{}”", asked.spec.name),
            format!(
                "Its prompt: {}",
                crate::agent_limits::shorten(&asked.spec.prompt, 400)
            ),
        )
        .await?;
        // The person said yes to the one they were shown.
        if self.agents_automation(agent.thread(), id)?.spec != asked.spec {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the automation changed while the user was asked; ask again",
            ));
        }
        Ok(())
    }
}
