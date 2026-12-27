// Changed for Aere Agents: new here.
//! What the person gives a project, from their hand to the agents that get it.

use super::notes::new_chat;
use super::*;
use loft_harness::given::{SkillsIn, Words};
use loft_harness::{SessionConfig, SessionHandle, Takes};
use loft_protocol::{ContextChange, ErrorCode, Event, ProjectContext};
use tokio::sync::mpsc;

/// An agent that takes this much, and says how it was started.
struct Taker(Takes, mpsc::UnboundedSender<(SessionConfig, SessionEnds)>);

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

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, ends) = SessionHandle::pair();
        let _ = self.1.send((cfg, ends));
        Ok(handle)
    }
}

const ALL: Takes = Takes {
    instructions: Some(Words::File),
    skills: Some(SkillsIn::Agents),
    folders: true,
};

struct Place {
    dir: tempfile::TempDir,
    core: Arc<Core>,
    project: ProjectId,
    sessions: mpsc::UnboundedReceiver<(SessionConfig, SessionEnds)>,
}

impl Place {
    async fn new(takes: Takes) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["work", "aere", "more", "skills/letters", "skills/maths"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        for name in ["letters", "maths"] {
            let text = format!("---\nname: {name}\ndescription: About {name}\n---\nDo it.\n");
            std::fs::write(dir.path().join(format!("skills/{name}/SKILL.md")), text).unwrap();
        }
        let (tx, sessions) = mpsc::unbounded_channel();
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(Taker(takes, tx))],
            CoreOptions {
                paths: Some(loft_config::Paths::new(dir.path().join("aere"))),
                chats_dir: dir.path().join("chats"),
                attachments_dir: dir.path().join("attachments"),
                secrets_dir: dir.path().join("secrets"),
                worktrees_dir: dir.path().join("worktrees"),
                ..Default::default()
            },
        );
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

    fn path(&self, name: &str) -> String {
        let path = self.dir.path().join(name);
        let path = loft_config::canonicalize(&path).unwrap_or(path);
        path.to_string_lossy().into_owned()
    }

    async fn tries(&self, change: ContextChange) -> crate::CoreResult<ProjectContext> {
        let change = Request::ChangeProjectContext {
            project_id: self.project.clone(),
            change,
        };
        match self.core.handle(change).await? {
            Response::ProjectContext { context } => Ok(context),
            other => panic!("{other:?}"),
        }
    }

    async fn gives(&self, change: ContextChange) -> ProjectContext {
        self.tries(change).await.unwrap()
    }

    /// All there is to give, with one of two skills turned off.
    async fn gives_all(&self) {
        let (text, over) = ("Be brief".into(), String::new());
        self.gives(ContextChange::Instructions { text, over }).await;
        let path = self.path("more");
        self.gives(ContextChange::AddFolder { path }).await;
        let mut there = ProjectContext::default();
        for name in ["skills/letters", "skills/maths"] {
            let path = self.path(name);
            there = self.gives(ContextChange::AddSkill { path }).await;
        }
        let maths = there.skills.iter().find(|s| s.name == "maths").unwrap();
        let (id, is_on) = (maths.id.clone(), false);
        self.gives(ContextChange::TurnSkill { id, is_on }).await;
    }

    async fn starts(&mut self, thread: &ThreadId) -> (SessionConfig, SessionEnds) {
        let send = Request::SendMessage {
            thread_id: thread.clone(),
            text: "go".into(),
            attachments: vec![],
        };
        self.core.handle(send).await.unwrap();
        let started = tokio::time::timeout(HUNG, self.sessions.recv()).await;
        started.unwrap().unwrap()
    }

    async fn thread(&self) -> ThreadId {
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

    fn told(&self, thread: &ThreadId) -> Vec<String> {
        let (_, _, items, _) = thread_snapshot(&self.core, thread);
        let notices = items.into_iter().filter_map(|item| match item.body {
            ItemBody::Notice { text, .. } => Some(text),
            _ => None,
        });
        notices.collect()
    }
}

#[tokio::test]
async fn an_agent_starts_with_what_the_person_turned_on() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let thread = place.thread().await;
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
    let thread = place.thread().await;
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
    let thread = place.thread().await;
    let (cfg, _ends) = place.starts(&thread).await;
    assert!(cfg.given.folders.is_empty() && cfg.given.skills.is_some());
    let context = Request::ProjectContext {
        project_id: place.project.clone(),
    };
    let there = place.core.handle(context).await.unwrap();
    let Response::ProjectContext { context } = there else {
        panic!("{there:?}")
    };
    assert!(!context.folders[0].is_there);
}

#[tokio::test]
async fn chats_outside_projects_have_none() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let make = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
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

/// Aere's own folder is no project's, and neither is its parent.
#[tokio::test]
async fn aeres_own_folder_cant_be_given() {
    let place = Place::new(ALL).await;
    for name in ["aere", "aere/private", "", "work"] {
        std::fs::create_dir_all(place.dir.path().join(name)).unwrap();
        let path = place.path(name);
        let refused = place.tries(ContextChange::AddFolder { path }).await;
        assert_eq!(refused.unwrap_err().code, ErrorCode::Conflict, "{name}");
    }
}

#[tokio::test]
async fn a_removed_project_leaves_nothing_of_it() {
    let mut place = Place::new(ALL).await;
    place.gives_all().await;
    let thread = place.thread().await;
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
async fn artifacts_come_from_a_given_folder_too() {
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
    let change = |change| {
        lead.core().handle(Request::ChangeProjectContext {
            project_id: lead.project.clone(),
            change,
        })
    };
    let path = lead.machine.path("more").to_string_lossy().into_owned();
    change(ContextChange::AddFolder { path }).await.unwrap();
    let made = makes(lead.mate()).await;
    assert!(!made.is_error, "{}", made.text);
    // It is this project's only.
    assert!(makes(new_chat(lead.core()).await).await.is_error);
    let path = loft_config::canonicalize(lead.machine.path("more")).unwrap();
    let path = path.to_string_lossy().into_owned();
    change(ContextChange::RemoveFolder { path }).await.unwrap();
    assert!(makes(lead.mate()).await.is_error);
}
