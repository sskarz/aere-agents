// Changed for Aere Agents: new here.
//! Projects as a person makes them, puts them away and brings them back, and where a chat outside projects works. A stand-in answers for the engine.

use super::project::{COORDINATOR, member};
use super::*;
use loft_protocol::{
    Event, EventEnvelope, FoundFolder, NewIcon, Project, Stamp, StampInk, StampShape, Thread,
    ThreadWorkspace,
};
use std::cell::RefCell;
use std::rc::Rc;

const WORKSPACE: u64 = 78;

/// The engine: what it was asked, and what it has.
#[derive(Default)]
struct Engine {
    asked: Vec<Request>,
    projects: Vec<Project>,
    chats: Vec<Thread>,
    news: Vec<Event>,
}

fn project(id: &str, folders: &[&str]) -> Project {
    let folders: Vec<_> = folders.iter().map(|path| json!({"path": path})).collect();
    let project = json!({
        "id": id, "name": id, "root_path": "/made/by/aere", "created_at_ms": 0, "folders": folders,
    });
    serde_json::from_value(project).unwrap()
}

/// The project's own chat.
fn page_of(project: &str) -> Thread {
    let more = json!({"project_id": project, "role": {"kind": "coordinator"}});
    member(COORDINATOR, "Coordinator", more)
}

impl Engine {
    fn has(&mut self, project: Project) -> Response {
        self.projects.retain(|p| p.id != project.id);
        self.projects.push(project.clone());
        self.news.push(Event::ProjectUpdated {
            project: project.clone(),
        });
        Response::Project { project }
    }

    fn answers(&mut self, request: &Request) -> Result<Response, ErrorBody> {
        self.asked.push(request.clone());
        Ok(match request {
            Request::NewProject { name, folders, .. } => {
                if name == "Taken" {
                    let why = "That didn't work.";
                    return Err(ErrorBody::new(loft_protocol::ErrorCode::Conflict, why));
                }
                let folders: Vec<&str> = folders.iter().map(|f| f.path.as_str()).collect();
                self.has(project(name, &folders))
            }
            Request::EditProject {
                project_id, icon, ..
            } => {
                let of = self.projects.iter().find(|p| p.id == *project_id);
                let mut project = of.unwrap().clone();
                if let Some(NewIcon::Stamp { stamp }) = icon {
                    project.stamp = *stamp;
                }
                self.has(project)
            }
            Request::ArchiveProject {
                project_id,
                archived,
            } => {
                let of = self.projects.iter().find(|p| p.id == *project_id);
                let mut project = of.unwrap().clone();
                project.is_archived = *archived;
                self.has(project)
            }
            Request::OpenCoordinator { project_id, .. } => {
                let thread = page_of(project_id.as_str());
                self.news.push(Event::ThreadUpdated {
                    thread: thread.clone(),
                });
                Response::Thread { thread }
            }
            Request::LookAtFolder { path } => Response::Folders {
                folders: vec![FoundFolder {
                    path: path.clone(),
                    is_git: path.contains("site"),
                }],
            },
            Request::FindFolders { .. } => Response::Folders {
                folders: vec![FoundFolder {
                    path: "/code/site".into(),
                    is_git: true,
                }],
            },
            Request::SetChatFolder {
                thread_id,
                folder,
                own_copy,
            } => {
                let chat = self.chats.iter_mut().find(|t| t.id == *thread_id);
                let chat = chat.unwrap();
                chat.folder = folder.clone();
                chat.workspace = match own_copy {
                    true => ThreadWorkspace::NewWorktree { base: None },
                    false => ThreadWorkspace::Local,
                };
                self.news.push(Event::ThreadUpdated {
                    thread: chat.clone(),
                });
                Response::Thread {
                    thread: chat.clone(),
                }
            }
            _ => Response::Ok,
        })
    }
}

impl Shown<'_> {
    /// These projects, and a chat outside them that hasn't begun.
    fn works_on(&mut self, projects: Vec<Project>) -> Rc<RefCell<Engine>> {
        let chat = member(
            "blank",
            "New chat",
            json!({"project_id": "chats", "role": null, "started_at_ms": null}),
        );
        let engine = Rc::new(RefCell::new(Engine {
            projects: projects.clone(),
            chats: vec![chat.clone()],
            ..Engine::default()
        }));
        let answers = engine.clone();
        // (What opens does so in the time of a real clock.)
        self.cx.update(|_, cx| cx.set_reduce_motion(true));
        self.store.update(self.cx, |store, cx| {
            store.ws_sub = Some(WORKSPACE);
            let answers = move |request: &Request| answers.borrow_mut().answers(request);
            store.stand_in = Some(Rc::new(answers));
            let mut chats = project("chats", &[]);
            chats.root_path = store.daemon_paths().chats_dir().display().to_string();
            store.workspace.projects = projects;
            store.workspace.projects.push(chats);
            store.workspace.threads = vec![chat.clone()];
            store.is_sent(chat, cx);
        });
        self.draws();
        engine
    }

    /// What the engine has to say since.
    fn catches_up(&mut self, engine: &Rc<RefCell<Engine>>) {
        self.draws();
        loop {
            let news = std::mem::take(&mut engine.borrow_mut().news);
            if news.is_empty() {
                return;
            }
            for event in news {
                self.store.update(self.cx, |store, cx| {
                    if let Event::ThreadUpdated { thread } = &event {
                        store.is_sent(thread.clone(), cx);
                    }
                    let event = EventEnvelope {
                        seq: store.workspace.seq + 1,
                        at_ms: 0,
                        event,
                    };
                    let sub_id = WORKSPACE;
                    store.on_client_event(ClientEvent::Event { sub_id, event }, cx);
                });
                self.draws();
            }
        }
    }

    fn shows(&self) -> String {
        let shown = self.store.read_with(self.cx, |s, _| s.selected.clone());
        shown.map(|id| id.to_string()).unwrap_or_default()
    }

    fn has_sheet(&mut self) -> bool {
        self.cx.debug_bounds("project sheet").is_some()
    }

    fn folder_now(&self) -> Option<String> {
        let folder = |s: &AppStore, _: &App| s.workspace.thread(&id("blank"))?.folder.clone();
        self.store.read_with(self.cx, folder)
    }
}

impl AppStore {
    /// The engine sent this chat, with nothing in it.
    fn is_sent(&mut self, chat: Thread, cx: &mut Context<Self>) {
        let state = self.ensure_thread(&chat.id, cx);
        let empty = Snapshot::Thread {
            seq: 1,
            thread: chat,
            turns: vec![],
            items: vec![],
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        };
        state.update(cx, |state, cx| state.apply_snapshot(empty, cx));
    }
}

#[gpui::test]
fn a_project_takes_only_a_name(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.clicks("new project");
    assert!(app.has_sheet());
    // Without a name there is none.
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    assert!(app.has_sheet() && engine.borrow().projects.is_empty());
    app.cx.simulate_input("  Trip ");
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    assert!(!app.has_sheet());
    let asked = engine.borrow().asked.clone();
    let made = asked.iter().find_map(|request| match request {
        Request::NewProject {
            name,
            folders,
            icon,
        } => Some((name.clone(), folders.len(), icon.clone())),
        _ => None,
    });
    let (name, folders, icon) = made.unwrap();
    assert_eq!((name.as_str(), folders), ("Trip", 0));
    assert!(matches!(icon, Some(NewIcon::Stamp { stamp }) if stamp.shape == StampShape::Star));
    assert!(app.cx.debug_bounds("project Trip").is_some());
    assert_eq!(app.shows(), COORDINATOR, "its page opened");
}

#[gpui::test]
fn what_went_wrong_leaves_the_sheet_as_it_was(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.clicks("new project");
    app.cx.simulate_input("Taken");
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    assert!(app.has_sheet());
    app.cx.simulate_input(" not");
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    assert!(!app.has_sheet());
    assert_eq!(engine.borrow().projects[0].name, "Taken not");
}

#[gpui::test]
fn a_folder_names_the_project_and_is_worked_on_as_it_is_best(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    let folders = [
        "/code/site".to_owned(),
        "/papers".into(),
        "/code/site".into(),
    ];
    app.view.update_in(app.cx, |view, window, cx| {
        view.new_project(folders.to_vec(), None, window, cx)
    });
    app.catches_up(&engine);
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    let asked = engine.borrow().asked.clone();
    let made = asked.iter().find_map(|request| match request {
        Request::NewProject { name, folders, .. } => Some((name.clone(), folders.clone())),
        _ => None,
    });
    let (name, folders) = made.unwrap();
    let folders: Vec<_> = (folders.iter())
        .map(|folder| (folder.path.as_str(), folder.own_copy))
        .collect();
    assert_eq!(name, "site");
    assert_eq!(
        folders,
        [("/code/site", Some(true)), ("/papers", Some(false))]
    );
}

#[gpui::test]
fn a_folder_that_has_its_project_opens_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let folder = tempfile::tempdir().unwrap();
    let path = loft_config::canonicalize(folder.path()).unwrap();
    let engine = app.works_on(vec![project("Garden", &[path.to_str().unwrap()])]);
    let drops = |app: &mut Shown, path: &std::path::Path| {
        let paths = gpui::ExternalPaths([path.to_path_buf()].into_iter().collect());
        app.view.update_in(app.cx, |view, window, cx| {
            view.drop_folders(&paths, window, cx)
        });
        app.catches_up(&engine);
    };
    drops(&mut app, folder.path());
    assert!(!app.has_sheet());
    assert_eq!(app.shows(), COORDINATOR);
    let other = tempfile::tempdir().unwrap();
    drops(&mut app, other.path());
    assert!(app.has_sheet());
}

#[gpui::test]
fn a_project_is_put_away_and_brought_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![project("Garden", &[]), project("House", &[])]);
    let garden = ProjectId("Garden".into());
    app.store
        .update(app.cx, |s, cx| s.open_project(garden.clone(), cx));
    app.catches_up(&engine);
    assert!(app.cx.debug_bounds("archived projects").is_none());
    assert!(app.cx.debug_bounds("unarchive").is_none());
    app.store
        .update(app.cx, |s, cx| s.archive_project(garden.clone(), cx));
    app.catches_up(&engine);
    assert!(app.cx.debug_bounds("project Garden").is_none());
    assert!(app.cx.debug_bounds("project House").is_some());
    assert!(app.cx.debug_bounds("archived projects").is_some());
    // Its page can be read. Nothing can be written there.
    assert_eq!(app.shows(), COORDINATOR);
    app.cx.simulate_input("hello");
    assert_eq!(app.message(COORDINATOR), "");
    app.clicks("unarchive");
    app.catches_up(&engine);
    assert!(app.cx.debug_bounds("project Garden").is_some());
    assert!(app.cx.debug_bounds("archived projects").is_none());
    assert!(app.cx.debug_bounds("unarchive").is_none());
}

#[gpui::test]
fn its_icon_is_picked_on_its_page(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![project("Garden", &[])]);
    let garden = ProjectId("Garden".into());
    app.view
        .update(app.cx, |view, cx| view.change_icon(garden, cx));
    app.catches_up(&engine);
    app.clicks("pick Moss");
    app.catches_up(&engine);
    app.clicks("pick Leaf");
    app.catches_up(&engine);
    let stamp = Stamp {
        shape: StampShape::Leaf,
        ink: StampInk::Moss,
    };
    assert_eq!(engine.borrow().projects[0].stamp, stamp);
}

#[gpui::test]
fn a_chat_outside_projects_works_in_any_folder(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![project("Garden", &["/papers"])]);
    app.opens("blank");
    app.clicks("chat folder");
    // Found by its name.
    app.cx.simulate_input("sit");
    app.waits(200);
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    assert_eq!(app.folder_now().as_deref(), Some("/code/site"));
    let is_copy = |engine: &Rc<RefCell<Engine>>| engine.borrow().chats[0].workspace.is_apart();
    assert!(is_copy(&engine), "a repository is worked on in a copy");
    // What was picked stays so for the next.
    let blank = id("blank");
    app.store.update(app.cx, |s, cx| {
        s.set_chat_folder(blank.clone(), Some("/code/site".into()), Some(false), cx)
    });
    app.catches_up(&engine);
    app.store.update(app.cx, |s, cx| {
        s.set_chat_folder(blank.clone(), Some("/code/other-site".into()), None, cx)
    });
    app.catches_up(&engine);
    assert!(!is_copy(&engine));
    // "No folder" is the first in the list.
    app.clicks("chat folder");
    app.cx.simulate_keystrokes("enter");
    app.catches_up(&engine);
    assert_eq!(app.folder_now(), None);
}
