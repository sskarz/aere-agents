// Added for Aere Agents.
//! What the person's iPhone shows and changes of how agents work here
//! (`crates/aere-door`, `docs/who-may.md`): each agent's usual model, thinking
//! and mode, whether projects may answer each other, the person's own keys,
//! a project's instructions and models, and whether its agents may change it.
//!
//! Nothing here takes the name of a setting: a device reaches no other one.
//! A key only comes in.

use crate::device_role::check_id;
use crate::thread::ThreadCmd;
use crate::{Core, CoreResult};
use loft_protocol::project_models::Seat;
use loft_protocol::{
    AccountState, AgentsMay, ContextChange, ErrorBody, ErrorCode, Event, ForkKind, HarnessId,
    KeyAnswer, KeyChange, KeyService, LocalServer, PermissionMode, ProjectId, Response,
    SecretString, ServiceKey, Thread, ThreadId, ThreadParent, ThreadStatus,
};
use serde_json::json;
use std::sync::Arc;

/// How new chats with an agent begin. `None`: as the agent is by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceUsual {
    Model(Option<String>),
    Effort(Option<String>),
    Mode(Option<PermissionMode>),
}

/// One of the person's own keys, or the address of a server of theirs.
#[derive(Clone, PartialEq, Eq)]
pub enum DeviceKey {
    Key(KeyService, SecretString),
    /// The one an agent is signed in with.
    Own(HarnessId, KeyService, SecretString),
    /// `None`: the server wants no key.
    Server(LocalServer, String, Option<SecretString>),
}

/// No model or amount of thinking has a longer name.
const MAX_NAME_BYTES: usize = 1_000;

impl Core {
    pub(crate) fn check_turned_on(&self, agent: &HarnessId) -> CoreResult<()> {
        let is_on = crate::harness_config(&self.config(), agent).enabled;
        if is_on && self.harness(agent).is_some() {
            return Ok(());
        }
        Err(ErrorBody::new(
            ErrorCode::Unsupported,
            "this agent is turned off",
        ))
    }

    /// The model and the thinking that new chats with `agent` begin with. (Its
    /// mode is [`Core::default_mode`].)
    pub fn device_usual(&self, agent: &HarnessId) -> (Option<String>, Option<String>) {
        let (model, _, effort) = crate::thread_defaults(&self.config(), agent);
        (model, effort)
    }

    pub fn set_device_usual(&self, agent: &HarnessId, usual: DeviceUsual) -> CoreResult<()> {
        self.check_turned_on(agent)?;
        let (field, value) = match usual {
            DeviceUsual::Model(model) => ("default_model", json!(or_auto(model)?)),
            DeviceUsual::Effort(effort) => ("default_effort", json!(or_auto(effort)?)),
            DeviceUsual::Mode(Some(mode)) => ("default_permission_mode", json!(mode)),
            DeviceUsual::Mode(None) => ("default_permission_mode", json!("harness-default")),
        };
        self.change_setting(&format!("harness.{agent}.{field}"), &value)?;
        Ok(())
    }

    /// Whether projects may answer each other without asking the person.
    pub fn answers_projects(&self) -> bool {
        self.config().projects.answer_others
    }

    /// Whether that switch is worth a word now: they never touched it, and never heard of it. Yes once.
    pub(crate) fn offers_answers(&self) -> bool {
        if self.answers_projects() {
            return false;
        }
        let Some(paths) = self.opts().paths.as_ref() else {
            return false;
        };
        let said = paths.private_dir().join("answers-offered");
        if said.exists() {
            return false;
        }
        let is_touched = match std::fs::read_to_string(paths.config_file()) {
            Ok(text) => toml::from_str::<toml::Table>(&text).map_or(true, |all| {
                (all.get("projects")).is_some_and(|p| p.get("answer_others").is_some())
            }),
            Err(err) => err.kind() != std::io::ErrorKind::NotFound,
        };
        // Two chats can get here at once: one makes the file.
        !is_touched && std::fs::File::create_new(said).is_ok()
    }

    pub fn set_answers_projects(&self, on: bool) -> CoreResult<()> {
        self.change_setting("projects.answer_others", &json!(on))?;
        Ok(())
    }

    /// The person's own keys as the settings show them. Nobody is asked
    /// whether they still work.
    pub fn device_keys(&self) -> Vec<ServiceKey> {
        self.keys.shown()
    }

    /// Changes whenever they do, here or from a device.
    pub fn key_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.keys.changes()
    }

    /// Keeps one once its service took it. `Err`: why not, and whether it is
    /// kept all the same when the person is sure.
    pub async fn put_device_key(
        self: &Arc<Self>,
        key: DeviceKey,
        anyway: bool,
    ) -> Result<(), (String, bool)> {
        if let DeviceKey::Own(agent, ..) = &key {
            self.check_turned_on(agent)
                .map_err(|err| (err.message, false))?;
        }
        let change = match key {
            DeviceKey::Key(service, key) => KeyChange::Key {
                service,
                agent: None,
                key,
                anyway,
            },
            DeviceKey::Own(agent, service, key) => KeyChange::Key {
                service,
                agent: Some(agent),
                key,
                anyway,
            },
            DeviceKey::Server(server, address, key) => KeyChange::Address {
                server,
                address,
                key,
                anyway,
            },
        };
        match self.change_keys(change).await {
            Ok(Response::KeysChanged {
                answer: KeyAnswer::Not { why, may_anyway },
            }) => Err((why, may_anyway)),
            Ok(_) => Ok(()),
            Err(err) => Err((err.message, false)),
        }
    }

    /// `agent`: whose own it is, of one that is signed in with a key.
    pub async fn remove_device_key(
        self: &Arc<Self>,
        agent: Option<HarnessId>,
        service: KeyService,
    ) -> CoreResult<()> {
        if let Some(agent) = &agent {
            self.check_turned_on(agent)?;
        }
        self.change_keys(KeyChange::Remove { service, agent })
            .await?;
        Ok(())
    }

    /// How Codex, which keeps its own key, is signed in: not as whom. `None`:
    /// it didn't say. The others aren't asked.
    pub async fn device_sign_in(&self, agent: &HarnessId) -> Option<AccountState> {
        if agent.as_str() != HarnessId::CODEX || self.check_turned_on(agent).is_err() {
            return None;
        }
        match self.agent_accounts(agent).await {
            Ok(Response::AgentAccounts { accounts }) => Some(accounts.first()?.state),
            _ => None,
        }
    }

    /// What the agents in a project are told. Nothing else of what it gives
    /// them.
    pub async fn device_instructions(&self, project: &ProjectId) -> CoreResult<String> {
        let of = self.project(project)?;
        if self.is_chats(&of) {
            return Ok(String::new());
        }
        self.with_kit(project, |kit| kit.instructions()).await
    }

    /// `over`: what stood there as the person wrote it. Something else by now
    /// is a conflict.
    pub async fn set_device_instructions(
        self: &Arc<Self>,
        project: &ProjectId,
        text: String,
        over: String,
    ) -> CoreResult<()> {
        let change = ContextChange::Instructions { text, over };
        self.change_project_context(project, change).await?;
        Ok(())
    }

    pub async fn set_device_agents_may(
        self: &Arc<Self>,
        project: &ProjectId,
        may: AgentsMay,
    ) -> CoreResult<()> {
        let change = ContextChange::AgentsMay { may };
        self.change_project_context(project, change).await?;
        Ok(())
    }

    /// The person picks a model for the project's coordinator or its threads,
    /// where that is `agent`. `None`: automatic. For threads the agent goes
    /// with it.
    pub async fn pick_device_model(
        self: &Arc<Self>,
        project: &ProjectId,
        seat: Seat,
        agent: &HarnessId,
        model: Option<String>,
    ) -> CoreResult<()> {
        self.check_turned_on(agent)?;
        let of = self.project(project)?;
        self.check_not_archived(&of)?;
        if model.as_ref().is_some_and(|it| it.len() > MAX_NAME_BYTES) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "no model has that name",
            ));
        }
        let coordinator = self.coordinator_of(project);
        let coordinator = coordinator.and_then(|id| self.load_thread(&id).ok());
        let mut defaults = of.defaults;
        let its = coordinator.as_ref().map(|chat| &chat.harness);
        defaults.pick(seat, agent, model, its);
        self.set_project_defaults(project, defaults).await?;
        Ok(())
    }

    /// A chat outside projects goes on with another agent, as a chat of its
    /// own in the same folder, under the id that the device made for it. It
    /// may do no more than the one before. The flag: it is new.
    pub async fn device_goes_on(
        self: &Arc<Self>,
        id: ThreadId,
        from: &ThreadId,
        agent: HarnessId,
    ) -> CoreResult<(Thread, bool)> {
        check_id(id.as_str())?;
        if let Some(thread) = self.with_store(|s| s.thread(&id))? {
            return Ok((thread, false));
        }
        self.check_turned_on(&agent)?;
        let before = self.load_thread(from)?;
        if !self.is_chats(&self.project(&before.project_id)?) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "a project's thread goes on by itself",
            ));
        }
        // Put away, its folder may be gone.
        if before.status == ThreadStatus::Archived {
            return Err(ErrorBody::new(ErrorCode::NotFound, "it was archived"));
        }
        match self.fork_thread(id, from, Some(agent), true, None).await? {
            Response::Forked { thread, .. } => Ok((thread, true)),
            _ => Err(crate::internal("the chat wasn't forked")),
        }
    }

    /// `to`, which goes on from `from` ([`Core::device_goes_on`]), has its
    /// first message: `from` is put away, and what is for it goes to `to`,
    /// what agents wrote that waits there first of all. Asked for twice it
    /// does what is left of that.
    pub async fn device_went_on(
        self: &Arc<Self>,
        from: &ThreadId,
        to: &ThreadId,
    ) -> CoreResult<()> {
        let next = self.load_thread(to)?;
        let is_its = |parent: &ThreadParent| {
            parent.thread_id == *from && matches!(parent.kind, ForkKind::Handoff | ForkKind::Native)
        };
        if next.role.is_some() || !next.parent.as_ref().is_some_and(is_its) {
            let why = "that chat doesn't go on from it";
            return Err(ErrorBody::new(ErrorCode::BadRequest, why));
        }
        // The terminals that a device opened go on with it.
        let of = |id: &ThreadId| format!("thread:{}#at:", id.as_str());
        self.terminals.move_of_devices(&of(from), &of(to));
        if self.load_thread(from)?.status != ThreadStatus::Archived {
            self.archive_gone_on(from).await?;
        }
        let from = from.clone();
        self.thread_call(to, |reply| ThreadCmd::TakeOver { from, reply })
            .await?;
        Ok(())
    }

    /// Thread `id`, or the chat that took its place once it was put away.
    /// `None`: it is gone, and nobody did.
    pub(crate) fn now_in(&self, id: &ThreadId) -> CoreResult<Option<Thread>> {
        let is_there = |thread: &Thread| thread.status != ThreadStatus::Archived;
        let first = self.with_store(|s| s.thread(id))?;
        if let Some(thread) = first.filter(is_there) {
            return Ok(Some(thread));
        }
        let all = self.with_store(|s| s.threads())?;
        let mut id = id.clone();
        // (Each is newer than the one before.)
        for _ in 0..all.len() {
            let next = all.iter().filter(|thread| {
                let parent = thread.parent.as_ref();
                parent.is_some_and(|parent| parent.took_over && parent.thread_id == id)
            });
            match next.max_by_key(|thread| thread.created_at_ms) {
                Some(thread) if is_there(thread) => return Ok(Some(thread.clone())),
                Some(thread) => id = thread.id.clone(),
                None => break,
            }
        }
        Ok(None)
    }

    /// The agent that a device picked for a thread didn't get its message:
    /// the one of `before` has it again, exactly as it was. `had`: the model
    /// that a coordinator's project had for the one it goes back from.
    pub async fn device_goes_back(
        self: &Arc<Self>,
        before: Thread,
        had: Option<String>,
    ) -> CoreResult<()> {
        let now = self.load_thread(&before.id)?;
        if now.harness == before.harness {
            return Ok(());
        }
        let before = Box::new(before);
        self.thread_call(&now.id, |reply| ThreadCmd::GoesBack { before, reply })
            .await?;
        let mut project = self.project(&now.project_id)?;
        let coordinator = Seat::Coordinator;
        if now.is_coordinator()
            && project.defaults.picked(coordinator, &now.harness) != had.as_deref()
        {
            (project.defaults).pick(coordinator, &now.harness, had, None);
            self.commit(vec![Event::ProjectUpdated { project }])?;
        }
        Ok(())
    }
}

/// As the settings have it.
fn or_auto(name: Option<String>) -> CoreResult<String> {
    match name {
        None => Ok("auto".into()),
        Some(name) if name.is_empty() || name.len() > MAX_NAME_BYTES => Err(ErrorBody::new(
            ErrorCode::BadRequest,
            "nothing has that name",
        )),
        Some(name) => Ok(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Answer, Ask, CoreOptions, NoAnswer, Web};
    use loft_config::Paths;
    use loft_harness::{Capabilities, Harness, SessionConfig, SessionHandle};
    use loft_protocol::{ProjectDefaults, Request};
    use loft_store::Store;
    use std::path::Path;
    use std::sync::Mutex;

    /// Agents that nobody writes to.
    struct Quiet(&'static str);

    impl Harness for Quiet {
        fn id(&self) -> HarnessId {
            HarnessId(self.0.into())
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }

        fn open_session(&self, _: SessionConfig) -> anyhow::Result<SessionHandle> {
            anyhow::bail!("nobody writes to it")
        }
    }

    /// A service that takes a key or not.
    struct Service(Mutex<Result<u16, NoAnswer>>);

    impl Web for Service {
        fn ask(&self, _: &Ask) -> Result<Answer, NoAnswer> {
            let status = (*self.0.lock().unwrap())?;
            let body = b"{}".to_vec();
            Ok(Answer { status, body })
        }
    }

    struct Fixture {
        core: Arc<Core>,
        web: Arc<Service>,
        dir: tempfile::TempDir,
    }

    const OFF: &str = "this agent is turned off";

    impl Fixture {
        /// With Codex turned off.
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let web = Arc::new(Service(Mutex::new(Ok(200))));
            let paths = Paths::new(dir.path().join("home"));
            std::fs::create_dir_all(paths.private_dir()).unwrap();
            let mut options = CoreOptions {
                chats_dir: dir.path().join("chats"),
                scratch_dir: dir.path().join("scratch"),
                paths: Some(paths),
                web: Some(web.clone()),
                ..CoreOptions::default()
            };
            options.config.harness.codex.enabled = false;
            let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
            let agents = [HarnessId::CLAUDE, HarnessId::CODEX, HarnessId::OPENCODE];
            let agents = agents.map(|id| Arc::new(Quiet(id)) as Arc<dyn Harness>);
            let core = Core::new(store, agents.into(), options);
            Self { core, web, dir }
        }

        fn project(&self) -> ProjectId {
            let path = self.dir.path().join("shed");
            std::fs::create_dir_all(&path).unwrap();
            let path = Some(path.to_string_lossy().into_owned());
            let id = ProjectId(uuid::Uuid::now_v7().to_string());
            self.core
                .device_project(id, "Shed", path, None)
                .unwrap()
                .0
                .id
        }

        fn chat(&self, project: Option<&ProjectId>) -> Thread {
            let made = self.core.device_thread(new_id(), project, claude(), None);
            made.unwrap().0
        }

        async fn ask(&self, request: Request) -> CoreResult<Response> {
            self.core.handle_device(request, self.dir.path()).await
        }
    }

    fn new_id() -> ThreadId {
        ThreadId(uuid::Uuid::now_v7().to_string())
    }

    fn agent(id: &str) -> HarnessId {
        HarnessId(id.into())
    }

    fn claude() -> HarnessId {
        agent(HarnessId::CLAUDE)
    }

    fn why<T: std::fmt::Debug>(result: CoreResult<T>) -> String {
        result.unwrap_err().message
    }

    /// Whether any file under `at` has `text` in it.
    fn has(at: &Path, text: &str) -> bool {
        let entries = std::fs::read_dir(at).unwrap();
        entries.map(|entry| entry.unwrap().path()).any(|path| {
            if path.is_dir() {
                return has(&path, text);
            }
            let bytes = std::fs::read(&path).unwrap_or_default();
            String::from_utf8_lossy(&bytes).contains(text)
        })
    }

    #[tokio::test]
    async fn how_new_chats_begin_is_what_the_settings_say_too() {
        let f = Fixture::new();
        let set = |usual| f.core.set_device_usual(&claude(), usual);
        assert_eq!(f.core.device_usual(&claude()), (None, None));
        set(DeviceUsual::Model(Some("opus".into()))).unwrap();
        set(DeviceUsual::Effort(Some("high".into()))).unwrap();
        set(DeviceUsual::Mode(Some(PermissionMode::FullAccess))).unwrap();
        let settings = &f.core.config().harness.claude;
        assert_eq!(settings.default_model, "opus");
        let chat = f.chat(None);
        assert_eq!(
            (chat.model.as_deref(), chat.effort.as_deref()),
            (Some("opus"), Some("high"))
        );
        assert_eq!(chat.permission_mode, Some(PermissionMode::FullAccess));

        // It stands in the file that the settings here write.
        f.core.handle(Request::ReloadConfig).await.unwrap();
        let usual = (Some("opus".into()), Some("high".into()));
        assert_eq!(f.core.device_usual(&claude()), usual);

        set(DeviceUsual::Model(None)).unwrap();
        set(DeviceUsual::Effort(None)).unwrap();
        set(DeviceUsual::Mode(None)).unwrap();
        assert_eq!(f.core.device_usual(&claude()), (None, None));
        assert_eq!(f.core.default_mode(&claude()), None);

        for name in [String::new(), "x".repeat(MAX_NAME_BYTES + 1)] {
            assert!(set(DeviceUsual::Model(Some(name.clone()))).is_err());
            assert!(set(DeviceUsual::Effort(Some(name))).is_err());
        }
        assert_eq!(f.core.device_usual(&claude()), (None, None));
    }

    /// Nor is any setting reached by what stands where an agent's name should.
    #[tokio::test]
    async fn an_agent_that_is_turned_off_or_unknown_gets_nothing_from_afar() {
        let f = Fixture::new();
        let project = f.project();
        let (chat, thread) = (f.chat(None), f.chat(Some(&project)));
        for name in [
            HarnessId::CODEX,
            "somebody",
            "",
            "claude.default_model",
            "../x",
        ] {
            let agent = agent(name);
            let usual = DeviceUsual::Model(Some("a".into()));
            assert_eq!(why(f.core.set_device_usual(&agent, usual)), OFF, "{name}");
            let seat = Seat::Threads;
            let pick = f.core.pick_device_model(&project, seat, &agent, None);
            assert_eq!(why(pick.await), OFF, "{name}");
            let id = new_id();
            let next = f.core.device_goes_on(id.clone(), &chat.id, agent.clone());
            assert_eq!(why(next.await), OFF, "{name}");
            assert!(f.core.with_store(|s| s.thread(&id)).unwrap().is_none());
            let switch = Request::SetThreadHarness {
                thread_id: thread.id.clone(),
                harness: agent,
                model: None,
                effort: None,
            };
            assert_eq!(why(f.ask(switch).await), OFF, "{name}");
        }
        assert_eq!(f.core.load_thread(&thread.id).unwrap().harness, claude());
        let defaults = f.core.project(&project).unwrap().defaults;
        assert_eq!(defaults, ProjectDefaults::default());

        let switch = Request::SetThreadHarness {
            thread_id: thread.id.clone(),
            harness: agent(HarnessId::OPENCODE),
            model: None,
            effort: None,
        };
        f.ask(switch).await.unwrap();
        let now = f.core.load_thread(&thread.id).unwrap().harness;
        assert_eq!(now, agent(HarnessId::OPENCODE));
    }

    #[tokio::test]
    async fn whether_projects_answer_each_other_is_the_setting_here() {
        let f = Fixture::new();
        let before = f.core.answers_projects();
        for on in [!before, before] {
            f.core.set_answers_projects(on).unwrap();
            assert_eq!(f.core.answers_projects(), on);
            assert_eq!(f.core.config().projects.answer_others, on);
        }
    }

    #[tokio::test]
    async fn the_switch_is_offered_once_and_never_to_one_who_touched_it() {
        let f = Fixture::new();
        assert!(f.core.offers_answers());
        assert!(!f.core.offers_answers());

        let f = Fixture::new();
        f.core.set_answers_projects(true).unwrap();
        assert!(!f.core.offers_answers());
        f.core.set_answers_projects(false).unwrap();
        assert!(!f.core.offers_answers());

        // Other settings are none of it.
        let f = Fixture::new();
        f.core.change_setting("ui.theme", &json!("dark")).unwrap();
        assert!(f.core.offers_answers());
    }

    #[tokio::test]
    async fn a_key_from_a_device_is_kept_as_one_typed_here_and_never_comes_back() {
        let f = Fixture::new();
        let text = "sk-ant-api03-made-up-for-a-test-0001";
        let put = |anyway| {
            let key = DeviceKey::Key(KeyService::Anthropic, SecretString::new(text));
            f.core.put_device_key(key, anyway)
        };
        for (answers, may_anyway) in [(Ok(401), false), (Err(NoAnswer::Silence), true)] {
            *f.web.0.lock().unwrap() = answers;
            let (why, may) = put(false).await.unwrap_err();
            assert!(!why.contains("made-up"), "{why}");
            assert_eq!(may, may_anyway, "{why}");
            assert_eq!(f.core.device_keys(), []);
        }
        let mut changes = f.core.key_changes();
        put(true).await.unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        let shown = f.core.device_keys();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].service, KeyService::Anthropic);
        assert!(!format!("{shown:?}").contains("made-up"));

        let paths = Paths::new(f.dir.path().join("home"));
        assert!(has(&paths.private_dir(), text));
        f.core
            .remove_device_key(None, KeyService::Anthropic)
            .await
            .unwrap();
        assert!(changes.has_changed().unwrap());
        assert_eq!(f.core.device_keys(), []);
        assert!(!has(f.dir.path(), text));
    }

    #[tokio::test]
    async fn a_projects_instructions_are_read_and_written_as_here() {
        let f = Fixture::new();
        let project = f.project();
        let write = |text: &str, over: &str| {
            let (text, over) = (text.to_owned(), over.to_owned());
            f.core.set_device_instructions(&project, text, over)
        };
        assert_eq!(f.core.device_instructions(&project).await.unwrap(), "");
        write("Be kind", "").await.unwrap();
        let now = f.core.device_instructions(&project).await;
        assert_eq!(now.unwrap(), "Be kind");
        let late = write("Be brief", "").await.unwrap_err();
        assert_eq!(late.code, ErrorCode::Conflict);
        let long = "a".repeat(loft_protocol::MAX_INSTRUCTIONS + 1);
        assert!(write(&long, "Be kind").await.is_err());
        let now = f.core.device_instructions(&project).await;
        assert_eq!(now.unwrap(), "Be kind");

        // The chats outside projects have none.
        let chats = f.chat(None).project_id;
        assert_eq!(f.core.device_instructions(&chats).await.unwrap(), "");
        let none = f
            .core
            .set_device_instructions(&chats, "a".into(), String::new());
        assert!(none.await.is_err());
        let gone = ProjectId(uuid::Uuid::now_v7().to_string());
        assert!(f.core.device_instructions(&gone).await.is_err());
    }

    #[tokio::test]
    async fn a_model_is_picked_for_a_seat_of_a_project_thats_open() {
        let f = Fixture::new();
        let project = f.project();
        let pick = |seat, model: Option<&str>| {
            let model = model.map(str::to_owned);
            let opencode = agent(HarnessId::OPENCODE);
            let f = &f;
            let project = &project;
            async move {
                let core = &f.core;
                core.pick_device_model(project, seat, &opencode, model)
                    .await
            }
        };
        pick(Seat::Threads, Some("big")).await.unwrap();
        let defaults = f.core.project(&project).unwrap().defaults;
        let opencode = agent(HarnessId::OPENCODE);
        assert_eq!(defaults.picked(Seat::Threads, &opencode), Some("big"));
        // For threads the agent goes with it.
        assert_eq!(defaults.agent, Some(opencode.clone()));
        pick(Seat::Threads, None).await.unwrap();
        let now = f.core.project(&project).unwrap().defaults;
        assert_eq!(now.picked(Seat::Threads, &opencode), None);
        let long = "x".repeat(MAX_NAME_BYTES + 1);
        assert!(pick(Seat::Threads, Some(&long)).await.is_err());

        let archive = Request::ArchiveProject {
            project_id: project.clone(),
            archived: true,
        };
        f.ask(archive).await.unwrap();
        assert!(pick(Seat::Threads, Some("big")).await.is_err());
        assert_eq!(f.core.project(&project).unwrap().defaults, now);
    }

    /// The mode above all: what the person picked was for the other agent.
    #[tokio::test]
    async fn a_thread_that_goes_back_is_as_it_was() {
        let f = Fixture::new();
        let project = f.project();
        let opencode = || agent(HarnessId::OPENCODE);
        let open = Request::OpenCoordinator {
            project_id: project.clone(),
            harness: claude(),
        };
        let Ok(Response::Thread { thread: lead }) = f.ask(open).await else {
            panic!("no coordinator");
        };
        for id in [f.chat(Some(&project)).id, lead.id] {
            let mode = |level, agent| Request::SetPermissionMode {
                thread_id: id.clone(),
                mode: Some(level),
                id: None,
                agent: Some(agent),
            };
            let switch = |to| Request::SetThreadHarness {
                thread_id: id.clone(),
                harness: to,
                model: Some("big".into()),
                effort: Some("high".into()),
            };
            for has_begun in [false, true] {
                f.ask(mode(PermissionMode::AskAll, claude())).await.unwrap();
                if has_begun {
                    let turn = json!({ "id": format!("turn of {}", id.0), "thread_id": id.0,
                        "ordinal": 1, "status": "completed", "started_at_ms": 1,
                        "ended_at_ms": 2, "usage": null, "error": null });
                    let turn = serde_json::from_value(turn).unwrap();
                    f.core.commit(vec![Event::TurnStarted { turn }]).unwrap();
                }
                let before = f.core.load_thread(&id).unwrap();
                let defaults = f.core.project(&project).unwrap().defaults;
                f.ask(switch(opencode())).await.unwrap();
                f.ask(mode(PermissionMode::FullAccess, opencode()))
                    .await
                    .unwrap();
                let left = f.core.load_thread(&id).unwrap().left;
                assert_eq!(left.is_some(), has_begun);
                let turn = |on: bool| {
                    let key = "harness.claude.enabled";
                    f.core.change_setting(key, &json!(on)).unwrap();
                };
                // Turned off since, it gets no other thread, but this one was its own.
                turn(false);
                f.core.device_goes_back(before.clone(), None).await.unwrap();
                turn(true);
                let now = f.core.load_thread(&id).unwrap();
                let as_before = Thread {
                    updated_at_ms: now.updated_at_ms,
                    ..before
                };
                assert_eq!(now, as_before, "{has_begun}");
                let kept = f.core.project(&project).unwrap().defaults;
                assert_eq!(kept, defaults, "{has_begun}");
            }
        }
    }

    #[tokio::test]
    async fn a_put_away_project_gets_no_other_agent_and_a_put_away_chat_no_next_one() {
        let f = Fixture::new();
        let project = f.project();
        let (chat, thread) = (f.chat(None), f.chat(Some(&project)));
        f.ask(Request::ArchiveProject {
            project_id: project,
            archived: true,
        })
        .await
        .unwrap();
        let switch = Request::SetThreadHarness {
            thread_id: thread.id.clone(),
            harness: agent(HarnessId::OPENCODE),
            model: None,
            effort: None,
        };
        assert_eq!(f.ask(switch).await.unwrap_err().code, ErrorCode::Conflict);
        assert_eq!(f.core.load_thread(&thread.id).unwrap().harness, claude());

        f.ask(Request::ArchiveThread {
            thread_id: chat.id.clone(),
            force: false,
        })
        .await
        .unwrap();
        let id = new_id();
        let next = agent(HarnessId::OPENCODE);
        let next = f.core.device_goes_on(id.clone(), &chat.id, next).await;
        assert_eq!(next.unwrap_err().code, ErrorCode::NotFound);
        assert!(f.core.with_store(|s| s.thread(&id)).unwrap().is_none());
    }

    #[tokio::test]
    async fn a_chat_outside_projects_goes_on_once_and_no_freer() {
        let f = Fixture::new();
        let opencode = || agent(HarnessId::OPENCODE);
        let chat = f.chat(None);
        f.ask(Request::SetPermissionMode {
            thread_id: chat.id.clone(),
            mode: Some(PermissionMode::ReadOnly),
            id: None,
            agent: Some(claude()),
        })
        .await
        .unwrap();
        // New chats there begin freer than this one was.
        let free = DeviceUsual::Mode(Some(PermissionMode::FullAccess));
        f.core.set_device_usual(&opencode(), free).unwrap();

        let id = new_id();
        let go_on = || f.core.device_goes_on(id.clone(), &chat.id, opencode());
        let (next, is_new) = go_on().await.unwrap();
        assert!(is_new);
        assert_eq!((&next.id, &next.harness), (&id, &opencode()));
        assert_eq!(next.cwd, chat.cwd);
        assert_eq!(next.permission_mode, Some(PermissionMode::ReadOnly));
        assert_eq!(next.status, ThreadStatus::Idle);
        // The answer got lost.
        let (again, is_new) = go_on().await.unwrap();
        assert!(!is_new && again.id == next.id);

        let thread = f.chat(Some(&f.project()));
        let of_project = f.core.device_goes_on(new_id(), &thread.id, opencode());
        let why = why(of_project.await);
        assert_eq!(why, "a project's thread goes on by itself");
        for (id, from) in [
            ("../../here", chat.id.as_str()),
            (new_id().as_str(), "gone"),
        ] {
            let (id, from) = (ThreadId(id.into()), ThreadId(from.into()));
            let none = f.core.device_goes_on(id, &from, opencode());
            assert!(none.await.is_err());
        }
    }
}
