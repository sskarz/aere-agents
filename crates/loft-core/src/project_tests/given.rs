// Changed for Aere Agents: new here.
//! What the person gives a project, from their hand to the agents that get it.

use super::notes::new_chat;
use super::*;
use loft_harness::brought::Finder;
use loft_harness::given::{SkillsIn, Words};
use loft_harness::{Brought, ProjectFiles, SessionConfig, SessionHandle, Takes};
use loft_protocol::{
    ContextChange, DecisionKind, ErrorCode, Event, PickedFolder, ProjectContext, RequestStatus,
};
use tokio::sync::mpsc;

/// An agent that takes this much, and says how it was started. It runs what
/// stands in a `.hook`, wherever that is.
pub(super) struct Taker(Takes, mpsc::UnboundedSender<(SessionConfig, SessionEnds)>);

impl Harness for Taker {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::FAKE.into())
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        Default::default()
    }

    fn takes(&self) -> Takes {
        self.0
    }

    /// What lies there, and right above it.
    fn project_files(&self, cwd: &Path, _: &HashMap<String, String>) -> Vec<Brought> {
        let mut finder = Finder::new(cwd);
        finder.each(cwd, &["hook"], Finder::whole);
        if let Some(above) = cwd.parent() {
            finder.whole(&above.join("above.hook"));
        }
        finder.found()
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, ends) = SessionHandle::pair();
        let _ = self.1.send((cfg, ends));
        Ok(handle)
    }
}

pub(super) const ALL: Takes = Takes {
    instructions: Some(Words::File),
    skills: Some(SkillsIn::Agents),
    plugins: false,
    folders: true,
    without: true,
};

pub(super) struct Place {
    pub dir: tempfile::TempDir,
    pub core: Arc<Core>,
    pub project: ProjectId,
    pub sessions: mpsc::UnboundedReceiver<(SessionConfig, SessionEnds)>,
}

/// The copies for agents can't be written, and so not taken away either.
impl Drop for Place {
    fn drop(&mut self) {
        let paths = loft_config::Paths::new(self.dir.path().join("aere"));
        let (skills, data) = (paths.skills_dir(), paths.plugin_data_dir());
        let project = uuid::Uuid::parse_str(self.project.as_str()).unwrap();
        _ = aere_kit::Copies::new(skills, data).forget(project);
    }
}

impl Place {
    pub(super) async fn new(takes: Takes) -> Self {
        Self::with(takes, |_, _| {}).await
    }

    /// With what `change` changes of the engine's options, in that folder.
    pub(super) async fn with(takes: Takes, change: impl FnOnce(&Path, &mut CoreOptions)) -> Self {
        Self::among(takes, Vec::new(), change).await
    }

    /// With other agents too.
    pub(super) async fn among(
        takes: Takes,
        mut agents: Vec<Arc<dyn Harness>>,
        change: impl FnOnce(&Path, &mut CoreOptions),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "aere", "more", "skills/letters", "skills/maths"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        for name in ["letters", "maths"] {
            let text = format!("---\nname: {name}\ndescription: About {name}\n---\nDo it.\n");
            std::fs::write(dir.path().join(format!("skills/{name}/SKILL.md")), text).unwrap();
        }
        let (tx, sessions) = mpsc::unbounded_channel();
        agents.push(Arc::new(Taker(takes, tx)));
        let mut options = Self::options(dir.path());
        change(dir.path(), &mut options);
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let core = Core::new(store, agents, options);
        let path = dir.path().join("work").to_string_lossy().into_owned();
        let add = Request::AddProject { path, name: None };
        let Response::Project { project } = core.handle(add).await.unwrap() else {
            panic!("no project")
        };
        Self {
            dir,
            core,
            project: project.id,
            sessions,
        }
    }

    fn options(dir: &Path) -> CoreOptions {
        CoreOptions {
            paths: Some(loft_config::Paths::new(dir.join("aere"))),
            artifacts_file: Some(dir.join("artifacts/list.sqlite")),
            chats_dir: dir.join("chats"),
            attachments_dir: dir.join("attachments"),
            secrets_dir: dir.join("secrets"),
            worktrees_dir: dir.join("worktrees"),
            ..Default::default()
        }
    }

    /// The engine again, with what is on its disk (one made by [`Self::new`]).
    pub(super) fn again(&mut self, takes: Takes) {
        let (tx, sessions) = mpsc::unbounded_channel();
        let dir = self.dir.path();
        let store = Store::open(&dir.join("db.sqlite")).unwrap();
        let agent = Arc::new(Taker(takes, tx));
        self.core = Core::new(store, vec![agent], Self::options(dir));
        self.core.recover().unwrap();
        self.sessions = sessions;
    }

    pub(super) fn path(&self, name: &str) -> String {
        let path = self.dir.path().join(name);
        let path = loft_config::canonicalize(&path).unwrap_or(path);
        path.to_string_lossy().into_owned()
    }

    pub(super) async fn tries(&self, change: ContextChange) -> crate::CoreResult<ProjectContext> {
        let change = Request::ChangeProjectContext {
            project_id: self.project.clone(),
            change,
        };
        match self.core.handle(change).await? {
            Response::ProjectContext { context } => Ok(context),
            other => panic!("{other:?}"),
        }
    }

    pub(super) async fn gives(&self, change: ContextChange) -> ProjectContext {
        self.tries(change).await.unwrap()
    }

    /// All there is to give, with one of two skills turned off.
    async fn gives_all(&self) {
        let (text, over) = ("Be brief".into(), String::new());
        self.gives(ContextChange::Instructions { text, over }).await;
        put_folders(self, &[("work", false), ("more", false)]).await;
        let mut there = ProjectContext::default();
        for name in ["skills/letters", "skills/maths"] {
            let path = self.path(name);
            there = self.gives(ContextChange::AddSkill { path }).await;
        }
        let maths = there.skills.iter().find(|s| s.name == "maths").unwrap();
        let (id, is_on) = (maths.id.clone(), false);
        self.gives(ContextChange::TurnSkill { id, is_on }).await;
    }

    pub(super) async fn send(&self, thread: &ThreadId) {
        let send = Request::SendMessage {
            thread_id: thread.clone(),
            text: "go".into(),
            attachments: vec![],
        };
        self.core.handle(send).await.unwrap();
    }

    /// Answers what is asked before the agent starts. The files it is about.
    pub(super) async fn answers(
        &mut self,
        thread: &ThreadId,
        decision: DecisionKind,
    ) -> Vec<String> {
        let waits = |t: &Thread, _: &[_]| t.status == ThreadStatus::WaitingApproval;
        wait_for(&self.core, thread, waits).await;
        assert!(self.sessions.try_recv().is_err(), "it didn't wait");
        let (_, _, _, requests) = thread_snapshot(&self.core, thread);
        let open = |r: &loft_protocol::RuntimeRequest| r.status == RequestStatus::Open;
        let request = requests.into_iter().find(open).unwrap();
        let respond = Request::RespondRequest {
            thread_id: thread.clone(),
            request_id: request.id,
            decision,
            reply: None,
        };
        self.core.handle(respond).await.unwrap();
        let files = request.detail["project_files"].as_array().unwrap();
        let files = files
            .iter()
            .map(|file| file[0].as_str().unwrap().to_owned());
        files.collect()
    }

    pub(super) async fn starts(&mut self, thread: &ThreadId) -> (SessionConfig, SessionEnds) {
        self.send(thread).await;
        self.started().await
    }

    pub(super) async fn started(&mut self) -> (SessionConfig, SessionEnds) {
        let started = tokio::time::timeout(HUNG, self.sessions.recv()).await;
        started.unwrap().unwrap()
    }

    /// The agent is done with its turn and gone, and the chat has seen it.
    pub(super) async fn ends(&self, thread: &ThreadId, ends: &SessionEnds) {
        ends.events.send(HarnessEvent::TurnCompleted {
            status: TurnStatus::Completed,
            error: None,
            usage: None,
        });
        ends.events.send(HarnessEvent::Exited {
            code: Some(0),
            stderr_tail: String::new(),
        });
        let gone =
            |t: &Thread, _: &[_]| t.status == ThreadStatus::Idle && ends.commands.is_closed();
        wait_for(&self.core, thread, gone).await;
    }

    /// One that works in the project's first folder, as if it had begun when
    /// that was all the project had.
    async fn early_thread(&self) -> ThreadId {
        let id = self.thread().await;
        let mut thread = self.core.load_thread(&id).unwrap();
        (thread.cwd, thread.folder) = (self.path("work"), Some(self.path("work")));
        thread.workspace = loft_protocol::ThreadWorkspace::Local;
        (self.core.commit(vec![Event::ThreadUpdated { thread }])).unwrap();
        id
    }

    pub(super) async fn thread(&self) -> ThreadId {
        let make = Request::CreateThread {
            project_id: self.project.clone(),
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        };
        match self.core.handle(make).await.unwrap() {
            Response::Thread { thread } => thread.id,
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn told(&self, thread: &ThreadId) -> Vec<String> {
        let (_, _, items, _) = thread_snapshot(&self.core, thread);
        let notices = items.into_iter().filter_map(|item| match item.body {
            ItemBody::Notice { text, .. } => Some(text),
            _ => None,
        });
        notices.collect()
    }
}

pub(super) fn skills_in(cfg: &SessionConfig) -> Vec<String> {
    let Some(skills) = &cfg.given.skills else {
        return Vec::new();
    };
    let names = std::fs::read_dir(&skills.folder).unwrap();
    let names = names.map(|skill| skill.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort();
    names
}

#[tokio::test]
async fn what_a_folder_or_a_skill_would_run_is_asked_about_first() {
    let mut place = Place::new(ALL).await;
    let write = |place: &Place, file: &str, text: &str| {
        std::fs::write(place.dir.path().join(file), text).unwrap();
    };
    write(&place, "more/a.hook", "one");
    write(&place, "skills/letters/b.hook", "one");
    std::fs::create_dir(place.dir.path().join("plain")).unwrap();
    place.gives_all().await;
    let all = [("work", false), ("more", false), ("plain", false)];
    put_folders(&place, &all).await;
    let (id, is_on) = ("maths".to_owned(), true);
    place.gives(ContextChange::TurnSkill { id, is_on }).await;
    let in_more = PathBuf::from(place.path("more")).join("a.hook");
    let in_more = in_more.to_string_lossy().into_owned();
    let both = ["skills/letters/b.hook", &*in_more];
    let folders = |place: &Place, all: &[&str]| -> Vec<PathBuf> {
        all.iter().map(|name| place.path(name).into()).collect()
    };

    // No: all but those.
    let first = place.early_thread().await;
    place.send(&first).await;
    assert_eq!(place.answers(&first, DecisionKind::Deny).await, both);
    let (cfg, _first) = place.started().await;
    assert_eq!(cfg.project_files, ProjectFiles::BringNothing);
    assert_eq!(cfg.given.folders, folders(&place, &["plain"]));
    assert_eq!(skills_in(&cfg), ["maths"]);
    assert!(cfg.given.instructions.is_some());
    let told = place.told(&first);
    assert!(
        told[0].contains("without the folders and skills"),
        "{told:?}"
    );

    // Yes: all of it, and the next chat isn't asked.
    let second = place.early_thread().await;
    place.send(&second).await;
    assert_eq!(place.answers(&second, DecisionKind::AllowOnce).await, both);
    let everything = |place: &Place, cfg: &SessionConfig| {
        assert_eq!(cfg.given.folders, folders(place, &["more", "plain"]));
        assert_eq!(skills_in(cfg), ["letters", "maths"]);
    };
    let (cfg, _second) = place.started().await;
    everything(&place, &cfg);
    let third = place.early_thread().await;
    let (cfg, _third) = place.starts(&third).await;
    everything(&place, &cfg);
    // Nor when another skill that runs nothing changes.
    let kits = loft_config::Paths::new(place.dir.path().join("aere")).kits_dir();
    let maths = kits
        .join(place.project.as_str())
        .join("skills/maths/more.md");
    std::fs::write(maths, "x").unwrap();
    let fourth = place.early_thread().await;
    let (cfg, _fourth) = place.starts(&fourth).await;
    everything(&place, &cfg);

    // What changed is asked about again, with the project's own. What the
    // person agreed to stays, whatever they say to the rest.
    write(&place, "more/a.hook", "two");
    write(&place, "work/c.hook", "one");
    let fifth = place.early_thread().await;
    place.send(&fifth).await;
    let asked = place.answers(&fifth, DecisionKind::Deny).await;
    assert_eq!(asked, ["c.hook", both[1]]);
    let (cfg, ends) = place.started().await;
    assert_eq!(cfg.project_files, ProjectFiles::LeftOut);
    let without = |place: &Place, cfg: &SessionConfig| {
        assert_eq!(cfg.given.folders, folders(place, &["plain"]));
        assert_eq!(skills_in(cfg), ["letters", "maths"]);
    };
    without(&place, &cfg);

    // A yes in another chat isn't one here, where they said no. And what
    // comes now is all that is asked about.
    let sixth = place.early_thread().await;
    place.send(&sixth).await;
    let asked = place.answers(&sixth, DecisionKind::AllowOnce).await;
    assert_eq!(asked, ["c.hook", both[1]]);
    let (cfg, _sixth) = place.started().await;
    assert_eq!(cfg.project_files, ProjectFiles::Allowed);
    everything(&place, &cfg);
    let new = kits
        .join(place.project.as_str())
        .join("skills/maths/d.hook");
    std::fs::write(new, "one").unwrap();
    place.ends(&fifth, &ends).await;
    place.send(&fifth).await;
    let asked = place.answers(&fifth, DecisionKind::AllowOnce).await;
    assert_eq!(asked, ["skills/maths/d.hook"]);
    let (cfg, _fifth) = place.started().await;
    assert_eq!(cfg.project_files, ProjectFiles::LeftOut);
    without(&place, &cfg);
}

/// With full access the agent could run all of it anyway.
#[tokio::test]
async fn full_access_is_not_asked_about_what_the_person_gave() {
    let mut place = Place::new(ALL).await;
    std::fs::write(place.dir.path().join("more/a.hook"), "one").unwrap();
    std::fs::write(place.dir.path().join("skills/letters/b.hook"), "one").unwrap();
    std::fs::write(place.dir.path().join("work/c.hook"), "one").unwrap();
    place.gives_all().await;
    let thread = place.early_thread().await;
    let set = Request::SetPermissionMode {
        thread_id: thread.clone(),
        mode: Some(PermissionMode::FullAccess),
        id: None,
        agent: None,
    };
    place.core.handle(set).await.unwrap();
    let (cfg, _ends) = place.starts(&thread).await;
    assert_eq!(cfg.project_files, ProjectFiles::Allowed);
    assert_eq!(cfg.given.folders, [PathBuf::from(place.path("more"))]);
    assert_eq!(skills_in(&cfg), ["letters"]);
}

/// What stands where the folder was isn't what the person picked.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_became_a_link_is_not_followed() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let more = place.dir.path().join("more");
    std::fs::remove_dir(&more).unwrap();
    for to in ["aere/private", "skills"] {
        std::fs::create_dir_all(place.dir.path().join(to)).unwrap();
        std::os::unix::fs::symlink(place.dir.path().join(to), &more).unwrap();
        let thread = place.early_thread().await;
        let (cfg, _ends) = place.starts(&thread).await;
        assert!(cfg.given.folders.is_empty(), "{to}");
        let told = place.told(&thread);
        assert!(told[0].contains("leads somewhere else"), "{told:?}");
        std::fs::remove_file(&more).unwrap();
    }
}

/// Nor does what can't be read hide the rest from the person.
#[tokio::test]
async fn a_damaged_list_stops_no_chat() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let kits = loft_config::Paths::new(place.dir.path().join("aere")).kits_dir();
    let list = kits.join(place.project.as_str()).join("kit.json");
    std::fs::write(list, "{").unwrap();
    let thread = place.early_thread().await;
    let (cfg, _ends) = place.starts(&thread).await;
    assert_eq!(cfg.given.instructions.unwrap().text, "Be brief");
    let told = place.told(&thread);
    assert!(told[0].contains("damaged"), "{told:?}");
    let context = Request::ProjectContext {
        project_id: place.project.clone(),
    };
    let there = place.core.handle(context).await.unwrap();
    let Response::ProjectContext { context } = there else {
        panic!("{there:?}")
    };
    assert_eq!(context.instructions, "Be brief");
    let problem = context.problem.unwrap();
    assert_eq!(problem.matches("damaged").count(), 1, "{problem}");
}

/// A chat goes on with what it has. Started again it gets what there is
/// then, and what is left out isn't said again.
#[tokio::test]
async fn an_agent_that_starts_again_gets_what_there_is_now() {
    let mut place = Place::new(Takes {
        folders: false,
        ..ALL
    })
    .await;
    place.gives_all().await;
    let thread = place.early_thread().await;
    let (cfg, mut ends) = place.starts(&thread).await;
    let copy = cfg.given.skills.unwrap().root;
    let folder_unsaid = |place: &Place| {
        place
            .told(&thread)
            .iter()
            .filter(|t| t.contains("folders"))
            .count()
    };
    assert_eq!(folder_unsaid(&place), 1);
    ends.events.send(HarnessEvent::SessionReady {
        native_session_id: "s".into(),
        model: None,
        slash_commands: vec![],
        models: vec![],
    });
    // It keeps nothing of a conversation without a message.
    let sent = tokio::time::timeout(HUNG, ends.commands.recv()).await;
    assert!(sent.unwrap().is_some());
    let over = "Be brief".to_owned();
    let text = "Be long".to_owned();
    place
        .gives(ContextChange::Instructions { text, over })
        .await;
    let id = "letters".to_owned();
    place
        .gives(ContextChange::RemoveSkill { id: id.clone() })
        .await;
    assert!(copy.exists(), "it runs with that");

    place.ends(&thread, &ends).await;
    let (cfg, _ends) = place.starts(&thread).await;
    assert_eq!(cfg.given.instructions.unwrap().text, "Be long");
    assert!(cfg.given.skills.is_none());
    assert_eq!(cfg.resume.as_deref(), Some("s"));
    assert_eq!(folder_unsaid(&place), 1);
    // Nothing of it is left to be read once nobody has it.
    place
        .gives(ContextChange::RestoreSkill { id: id.clone() })
        .await;
    place.gives(ContextChange::RemoveSkill { id }).await;
    assert!(!copy.exists());
}

/// Claude Code and Codex keep the words a conversation began with.
#[tokio::test]
async fn a_conversation_hears_that_the_instructions_changed() {
    let mut place = Place::new(Takes {
        instructions: Some(Words::Text),
        ..ALL
    })
    .await;
    let thread = place.thread().await;
    let texts = ["", "Be brief", "Be brief", "Be long", ""];
    let mut heard = Vec::new();
    for (n, text) in texts.iter().enumerate() {
        let over = texts[n.saturating_sub(1)].to_owned();
        let text = (*text).to_owned();
        place
            .gives(ContextChange::Instructions { text, over })
            .await;
        let (_, mut ends) = place.starts(&thread).await;
        ends.events.send(HarnessEvent::SessionReady {
            native_session_id: "s".into(),
            model: None,
            slash_commands: vec![],
            models: vec![],
        });
        loop {
            let sent = tokio::time::timeout(HUNG, ends.commands.recv()).await;
            if let Some(SessionCommand::StartTurn(turn)) = sent.unwrap() {
                heard.push(turn.text);
                break;
            }
        }
        place.ends(&thread, &ends).await;
    }
    let is_told = |text: &str| {
        let note = text.strip_suffix("\n\ngo");
        assert!(note.is_some() || text == "go", "{text}");
        note.map(str::to_owned)
    };
    let notes: Vec<_> = heard.iter().map(|text| is_told(text)).collect();
    assert_eq!((&notes[0], &notes[2]), (&None, &None), "{heard:?}");
    let note = |n: usize| notes[n].as_deref().unwrap();
    for (n, now) in [(1, "Be brief"), (3, "Be long")] {
        let all = format!(" none from before:]\n{now}\n[Aere Agents: that is all of them.]");
        assert!(note(n).ends_with(&all), "{heard:?}");
    }
    assert!(note(4).contains("took this project's instructions away"));

    // One that begins has them from the start.
    let (text, over) = ("Be brief".into(), String::new());
    place
        .gives(ContextChange::Instructions { text, over })
        .await;
    let new = place.thread().await;
    let (cfg, mut ends) = place.starts(&new).await;
    assert_eq!(cfg.given.instructions.unwrap().text, "Be brief");
    let sent = tokio::time::timeout(HUNG, ends.commands.recv()).await;
    let Some(SessionCommand::StartTurn(turn)) = sent.unwrap() else {
        panic!("no message")
    };
    assert_eq!(turn.text, "go");
}

#[tokio::test]
async fn an_agent_starts_with_what_the_person_turned_on() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let thread = place.early_thread().await;
    let (cfg, _ends) = place.starts(&thread).await;
    let words = cfg.given.instructions.unwrap();
    assert_eq!(words.text, "Be brief");
    let file = std::fs::read_to_string(words.file.unwrap()).unwrap();
    assert_eq!(file, "Be brief");
    assert_eq!(cfg.given.folders, [PathBuf::from(place.path("more"))]);
    let skills = cfg.given.skills.unwrap();
    assert!(skills.folder.starts_with(&skills.root));
    let skills = std::fs::read_dir(&skills.folder).unwrap();
    let skills: Vec<_> = skills.map(|skill| skill.unwrap().file_name()).collect();
    assert_eq!(skills, ["letters"]);
    assert_eq!(place.told(&thread), [""; 0]);
}

/// Neither is an agent left to go without, nor a chat stopped, unsaid.
#[tokio::test]
async fn an_agent_that_takes_none_of_it_says_so() {
    let mut place = Place::new(Takes::default()).await;
    place.gives_all().await;
    let thread = place.early_thread().await;
    let (cfg, _ends) = place.starts(&thread).await;
    assert_eq!(cfg.given, Default::default());
    let told = place.told(&thread);
    let [said] = &told[..] else {
        panic!("{told:?}")
    };
    assert!(said.contains("instructions, folders or skills"), "{said}");
}

/// A folder on a disk that was taken out is only gone from what agents get.
#[tokio::test]
async fn a_folder_that_isnt_there_stops_nothing() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    std::fs::remove_dir(place.dir.path().join("more")).unwrap();
    let thread = place.early_thread().await;
    let (cfg, _ends) = place.starts(&thread).await;
    assert!(cfg.given.folders.is_empty() && cfg.given.skills.is_some());
}

#[tokio::test]
async fn chats_outside_projects_have_none() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let make = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: None,
        own_copy: false,
    };
    let Response::Thread { thread } = place.core.handle(make).await.unwrap() else {
        panic!("no chat")
    };
    let (cfg, _ends) = place.starts(&thread.id).await;
    assert_eq!(cfg.given, Default::default());
    place.project = thread.project_id;
    let text = "Mine".into();
    let over = String::new();
    let tried = place.tries(ContextChange::Instructions { text, over });
    assert_eq!(tried.await.unwrap_err().code, ErrorCode::BadRequest);
}

#[tokio::test]
async fn windows_hear_of_a_change_and_one_that_missed_it_is_refused() {
    let place = Place::new(ALL).await;
    let mut events = place.core.subscribe();
    let write = |text: &str, over: &str| {
        let (text, over) = (text.to_owned(), over.to_owned());
        place.tries(ContextChange::Instructions { text, over })
    };
    write("One", "").await.unwrap();
    let is_told = |event: &Event| matches!(event, Event::ProjectContextChanged { project_id } if *project_id == place.project);
    let mut told = 0;
    while let Ok(crate::BusMsg::Event(event)) = events.try_recv() {
        told += usize::from(is_told(&event.event));
    }
    assert_eq!(told, 1);
    let refused = write("Two", "").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(write("Two", "One").await.unwrap().instructions, "Two");
}

#[tokio::test]
async fn a_removed_project_leaves_nothing_of_it() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let thread = place.early_thread().await;
    let (cfg, ends) = place.starts(&thread).await;
    let copy = cfg.given.skills.unwrap().root;
    assert!(copy.exists());
    drop(ends);
    let remove = Request::RemoveProject {
        project_id: place.project.clone(),
    };
    place.core.handle(remove).await.unwrap();
    assert!(!copy.exists());
    let paths = loft_config::Paths::new(place.dir.path().join("aere"));
    let kit = paths.kits_dir().join(place.project.as_str());
    assert!(!kit.exists());
    // What the person has themselves stays.
    assert!(place.dir.path().join("skills/letters/SKILL.md").exists());
}

/// What agents make for the person may come from there too, as long as the
/// project has the folder.
#[tokio::test]
async fn artifacts_come_from_all_the_projects_folders() {
    let mut machine = Machine::new(rest, rest);
    machine.paths = Some(loft_config::Paths::new(machine.path("aere")));
    std::fs::create_dir_all(machine.path("more")).unwrap();
    std::fs::write(machine.path("more/index.html"), "<h1>Hello</h1>").unwrap();
    let lead = Lead::on(machine).await;
    let path = lead.machine.path("more/index.html");
    let make = json!({ "title": "Site", "kind": "page", "path": path });
    let makes = |mate: super::notes::Mate| {
        let make = make.clone();
        // (All of it: its session is over once its key goes.)
        async move {
            let mate = mate;
            call(&mate.core, &mate.agent, "create_artifact", make).await
        }
    };
    assert!(makes(lead.mate()).await.is_error);
    let work = lead.core().project(&lead.project).unwrap().root_path;
    let more = lead.machine.path("more").to_string_lossy().into_owned();
    let has = async |folders: &[&String]| {
        let folders = folders.iter().map(|path| PickedFolder {
            path: path.to_string(),
            own_copy: Some(false),
        });
        let edit = Request::EditProject {
            project_id: lead.project.clone(),
            name: None,
            folders: Some(folders.collect()),
            over: None,
            icon: None,
        };
        lead.core().handle(edit).await.unwrap();
    };
    has(&[&work, &more]).await;
    let made = makes(lead.mate()).await;
    assert!(!made.is_error, "{}", made.text);
    // They are this project's only.
    assert!(makes(new_chat(lead.core()).await).await.is_error);
    has(&[&work]).await;
    assert!(makes(lead.mate()).await.is_error);
}

/// Whether the chat's agent can make an artifact from the `index.html` there.
/// Its browser's tabs have the files of the same folders.
async fn makes(place: &Place, chat: &ThreadId, folder: &str) -> bool {
    let folder = PathBuf::from(place.path(folder));
    let make = json!({ "title": "Site", "kind": "page", "path": folder.join("index.html") });
    let mate = super::notes::Mate::of(&place.core, chat);
    let made = call(&mate.core, &mate.agent, "create_artifact", make).await;
    assert!(
        !made.is_error || made.text.contains("folder"),
        "{}",
        made.text
    );
    let thread = place.core.load_thread(chat).unwrap();
    let options = place.core.drive_options(Some(&thread)).await;
    // (It works there itself, whoever's folder it is now.)
    if Path::new(&thread.cwd) != folder {
        assert_eq!(options.file_roots.contains(&folder), !made.is_error);
    }
    !made.is_error
}

fn put_pages(place: &Place, folders: &[&str]) {
    for name in folders {
        std::fs::create_dir_all(place.dir.path().join(name)).unwrap();
        let page = place.dir.path().join(name).join("index.html");
        std::fs::write(page, "<h1>Hello</h1>").unwrap();
    }
}

/// A project can begin as a name only, and lose the folder it began with.
/// The one it has now isn't where those chats work.
#[tokio::test]
async fn a_folder_that_came_later_is_no_chats_own() {
    let mut place = Place::new(ALL).await;
    put_pages(&place, &["work", "more", "plain"]);
    std::fs::write(place.dir.path().join("more/a.hook"), "one").unwrap();
    let in_work = coordinator(&place.core, &place.project).await.id;
    let (_, _in_work) = place.starts(&in_work).await;
    put_folders(&place, &[("more", false), ("plain", false)]).await;
    assert!(!makes(&place, &in_work, "more").await);
    assert!(makes(&place, &in_work, "plain").await);

    let new = Request::NewProject {
        name: "Only a name".into(),
        folders: vec![],
        icon: None,
    };
    let Response::Project { project } = place.core.handle(new).await.unwrap() else {
        panic!("no project")
    };
    place.project = project.id;
    let chat = place.thread().await;
    let lead = coordinator(&place.core, &place.project).await.id;
    for thread in [&chat, &lead] {
        let (_, ends) = place.starts(thread).await;
        place.ends(thread, &ends).await;
    }
    put_folders(&place, &[("more", false), ("plain", false)]).await;
    for thread in [&chat, &lead] {
        assert!(!makes(&place, thread, "more").await);
        assert!(makes(&place, thread, "plain").await);
    }
}

/// Not from one with files the person was to say yes to, and didn't.
#[tokio::test]
async fn artifacts_come_from_no_folder_whose_files_werent_agreed_to() {
    let mut place = Place::new(ALL).await;
    put_pages(&place, &["more", "plain", "late", "work"]);
    let hook = |place: &Place, name: &str, text: &str| {
        std::fs::write(place.dir.path().join(name).join("a.hook"), text).unwrap();
    };
    hook(&place, "more", "one");
    let two = [("work", false), ("more", false), ("plain", false)];
    let three = [two[0], two[1], two[2], ("late", false)];

    // A no: from the others only.
    put_folders(&place, &two).await;
    let first = place.early_thread().await;
    place.send(&first).await;
    assert_eq!(place.answers(&first, DecisionKind::Deny).await.len(), 1);
    let (_, ends) = place.started().await;
    assert!(makes(&place, &first, "work").await);
    assert!(makes(&place, &first, "plain").await);
    assert!(!makes(&place, &first, "more").await);

    // One that comes while the agent works, once nothing is left to ask.
    put_folders(&place, &three).await;
    assert!(makes(&place, &first, "late").await);
    hook(&place, "late", "one");
    assert!(!makes(&place, &first, "late").await);

    // A yes in another chat is one for what came since, not for what was
    // refused here.
    let second = place.early_thread().await;
    place.send(&second).await;
    let asked = place.answers(&second, DecisionKind::AllowOnce).await;
    assert_eq!(asked.len(), 2, "{asked:?}");
    let (_, _second) = place.started().await;
    for name in ["work", "more", "plain", "late"] {
        assert!(makes(&place, &second, name).await, "{name}");
    }
    assert!(makes(&place, &first, "late").await);
    assert!(!makes(&place, &first, "more").await);

    // What the agent was started with stays its own until it starts again.
    hook(&place, "more", "two");
    assert!(makes(&place, &second, "more").await);
    place.ends(&first, &ends).await;
    assert!(!makes(&place, &first, "more").await);
}

/// With full access nothing is asked, so nothing is missing.
#[tokio::test]
async fn full_access_makes_artifacts_from_every_folder() {
    let place = Place::new(ALL).await;
    let more = place.dir.path().join("more");
    std::fs::write(more.join("a.hook"), "one").unwrap();
    std::fs::write(more.join("index.html"), "<h1>Hello</h1>").unwrap();
    let chat = place.early_thread().await;
    put_folders(&place, &[("work", false), ("more", false)]).await;
    let path = PathBuf::from(place.path("more")).join("index.html");
    let make = json!({ "title": "Site", "kind": "page", "path": path });
    let mate = super::notes::Mate::of(&place.core, &chat);
    let made = call(&mate.core, &mate.agent, "create_artifact", make.clone()).await;
    assert!(made.is_error);
    let mode = Request::SetPermissionMode {
        thread_id: chat.clone(),
        mode: Some(loft_protocol::PermissionMode::FullAccess),
        id: None,
        agent: None,
    };
    place.core.handle(mode).await.unwrap();
    let made = call(&mate.core, &mate.agent, "create_artifact", make).await;
    assert!(!made.is_error, "{}", made.text);
}

pub(super) async fn put_folders(place: &Place, folders: &[(&str, bool)]) {
    let folders = folders.iter().map(|(name, own_copy)| PickedFolder {
        path: place.path(name),
        own_copy: Some(*own_copy),
    });
    let edit = Request::EditProject {
        project_id: place.project.clone(),
        name: None,
        folders: Some(folders.collect()),
        over: None,
        icon: None,
    };
    place.core.handle(edit).await.unwrap();
}

/// A project's own folders beside the one an agent starts in, as today: the
/// ones it works right in, never one that it has a copy of.
#[tokio::test]
async fn the_projects_further_folders_are_given() {
    let mut place = Place::new(ALL).await;
    let app = place.dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("a.txt"), "a").unwrap();
    let git = |args: &[&str]| crate::tests::git(&app, args);
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@t"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    std::fs::write(place.dir.path().join("more/a.hook"), "one").unwrap();
    put_folders(&place, &[("work", false), ("app", true), ("more", false)]).await;
    let folders = |place: &Place, all: &[&str]| -> Vec<PathBuf> {
        all.iter().map(|name| place.path(name).into()).collect()
    };

    // A thread is asked once about the files of a folder that is linked.
    let thread = place.thread().await;
    place.send(&thread).await;
    let asked = place.answers(&thread, DecisionKind::AllowOnce).await;
    assert_eq!(asked, ["more/a.hook"]);
    let (cfg, _thread) = place.started().await;
    assert_eq!(cfg.given.folders, folders(&place, &["work", "more"]));

    // The coordinator starts in the first.
    let lead = coordinator(&place.core, &place.project).await;
    place.send(&lead.id).await;
    let hook = PathBuf::from(place.path("more")).join("a.hook");
    let asked = place.answers(&lead.id, DecisionKind::Deny).await;
    assert_eq!(asked, [hook.to_string_lossy()]);
    let (cfg, _lead) = place.started().await;
    assert_eq!(cfg.cwd, PathBuf::from(place.path("work")));
    assert_eq!(cfg.given.folders, folders(&place, &["app"]));
}

/// What an agent finds above a folder that is linked into where it starts is asked about too.
#[tokio::test]
async fn what_lies_above_a_linked_folder_is_asked_about() {
    let mut place = Place::new(ALL).await;
    let inner = place.dir.path().join("big/inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(place.dir.path().join("big/above.hook"), "one").unwrap();
    put_folders(&place, &[("work", false), ("big/inner", false)]).await;
    let thread = place.thread().await;
    place.send(&thread).await;
    let asked = place.answers(&thread, DecisionKind::AllowOnce).await;
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].ends_with("above.hook"), "{asked:?}");
    let (cfg, _thread) = place.started().await;
    assert_eq!(cfg.given.folders.len(), 2);
}

/// A thread that began when the project had one folder may work in the others from its next start on.
#[tokio::test]
async fn a_thread_that_had_begun_gets_the_folders_added_since() {
    let mut place = Place::new(ALL).await;
    let thread = place.thread().await;
    let (cfg, ends) = place.starts(&thread).await;
    assert!(cfg.given.folders.is_empty());
    drop(ends);
    place.core.stop_thread_actor(&thread).await.unwrap();
    put_folders(&place, &[("work", false), ("more", false)]).await;
    let (cfg, _ends) = place.starts(&thread).await;
    assert_eq!(cfg.cwd, PathBuf::from(place.path("work")));
    assert_eq!(cfg.given.folders, [PathBuf::from(place.path("more"))]);
}
