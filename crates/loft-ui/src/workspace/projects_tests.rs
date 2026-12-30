// Changed for Aere Agents: new here.
//! Projects as a person makes them, puts them away and brings them back, and where a chat outside projects works. A stand-in answers for the engine.

use super::project::{COORDINATOR, member};
use super::*;
use loft_protocol::{
    AddedFolder, ChatFolderChange, Event, EventEnvelope, FoundFolder, NewIcon, Project, Stamp,
    StampInk, StampShape, Thread, ThreadWorkspace,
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
            Request::LookAtFolder { path } if path.contains("broken") => {
                let why = "Nobody can say.";
                return Err(ErrorBody::new(loft_protocol::ErrorCode::Internal, why));
            }
            Request::LookAtFolder { path } => Response::Folders {
                folders: vec![FoundFolder {
                    path: path.clone(),
                    is_git: path.contains("site"),
                    needs_tools: false,
                    changed_at_ms: None,
                }],
            },
            Request::FindFolders { .. } => Response::Folders {
                folders: vec![FoundFolder {
                    path: "/code/site".into(),
                    is_git: true,
                    needs_tools: false,
                    changed_at_ms: None,
                }],
            },
            Request::SetChatFolder {
                folder: Some(folder),
                ..
            } if folder == "/broken" => {
                let why = "That folder isn't there.";
                return Err(ErrorBody::new(loft_protocol::ErrorCode::BadRequest, why));
            }
            Request::SetChatFolder {
                thread_id,
                folder,
                own_copy,
            } => {
                let chat = self.chats.iter_mut().find(|t| t.id == *thread_id);
                let chat = chat.unwrap();
                chat.folder = folder.clone();
                chat.added.retain(|f| Some(&f.path) != folder.as_ref());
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
            Request::ChangeChatFolders { thread_id, change } => {
                let chat = self.chats.iter_mut().find(|t| t.id == *thread_id);
                let chat = chat.unwrap();
                let is_busy = chat.status == loft_protocol::ThreadStatus::Running;
                match change {
                    ChatFolderChange::Add { path, .. } if path == "/broken" => {
                        let why = "That folder isn't there.";
                        return Err(ErrorBody::new(loft_protocol::ErrorCode::BadRequest, why));
                    }
                    ChatFolderChange::Add { path, .. }
                        if chat.added.iter().any(|f| f.path == *path) =>
                    {
                        let mut added = chat.added.iter_mut();
                        let folder = added.find(|f| f.path == *path).unwrap();
                        (folder.leaves, folder.waits) = (false, false);
                    }
                    ChatFolderChange::Add { path, .. } => chat.added.push(AddedFolder {
                        path: path.clone(),
                        is_git: path.contains("site"),
                        own_copy: path.contains("site"),
                        waits: is_busy,
                        ..AddedFolder::default()
                    }),
                    ChatFolderChange::Copies { path, own_copy } => {
                        let mut added = chat.added.iter_mut();
                        added.find(|f| f.path == *path).unwrap().own_copy = *own_copy;
                    }
                    ChatFolderChange::Remove { path } => {
                        let at = chat.added.iter().position(|f| f.path == *path).unwrap();
                        match is_busy {
                            true => {
                                let folder = &mut chat.added[at];
                                (folder.leaves, folder.waits) = (true, true);
                            }
                            false => drop(chat.added.remove(at)),
                        }
                    }
                    ChatFolderChange::ToProject { path } => {
                        let mut added = chat.added.iter_mut();
                        added.find(|f| f.path == *path).unwrap().is_projects = true;
                        let of = self.projects.iter_mut().find(|p| p.id == chat.project_id);
                        let project = of.unwrap();
                        let folder = json!({ "path": path });
                        project
                            .folders
                            .push(serde_json::from_value(folder).unwrap());
                        let project = project.clone();
                        self.news.push(Event::ProjectUpdated { project });
                    }
                }
                let thread = chat.clone();
                self.news.push(Event::ThreadUpdated {
                    thread: thread.clone(),
                });
                Response::Thread { thread }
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
    fn is_told_all(&mut self, engine: &Rc<RefCell<Engine>>) {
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

    /// How many notes stand in the window.
    fn is_told(&mut self) -> usize {
        use gpui_kit::component::WindowExt as _;
        (self.cx).update(|window, cx| window.notifications(cx).len())
    }

    /// The folders behind the +.
    fn opens_folders(&mut self) {
        self.clicks("attach");
        self.clicks("add-folder");
    }

    /// The chat has begun, or what `change` says.
    fn chat_is(&mut self, engine: &Rc<RefCell<Engine>>, change: impl FnOnce(&mut Thread)) {
        let thread = {
            let mut engine = engine.borrow_mut();
            change(&mut engine.chats[0]);
            engine.chats[0].clone()
        };
        let news = Event::ThreadUpdated { thread };
        engine.borrow_mut().news.push(news);
        self.is_told_all(engine);
    }

    fn sees_all(&mut self, all: &[&'static str]) {
        for name in all {
            assert!(self.cx.debug_bounds(name).is_some(), "{name}");
        }
    }

    fn sees_none(&mut self, all: &[&'static str]) {
        for name in all {
            assert!(self.cx.debug_bounds(name).is_none(), "{name}");
        }
    }

    /// How often the engine was asked to change a chat's folder.
    fn folder_picks(&self, engine: &Rc<RefCell<Engine>>) -> usize {
        let is_pick = |r: &&Request| matches!(r, Request::SetChatFolder { .. });
        engine.borrow().asked.iter().filter(is_pick).count()
    }

    /// The messages sent in this chat since it was asked last.
    fn words_sent(&self, chat: &str) -> Vec<String> {
        let words = built::sent().into_iter().filter_map(|r| match r {
            Request::SendMessage {
                thread_id, text, ..
            } if thread_id == id(chat) => Some(text),
            _ => None,
        });
        words.collect()
    }

    /// Opens the menu of a row and presses these keys in it.
    fn picks_in_menu(&mut self, row: &'static str, keys: &str) {
        let at = self.hovers(row);
        let (button, modifiers) = (gpui::MouseButton::Right, gpui::Modifiers::default());
        self.cx.simulate_mouse_down(at, button, modifiers);
        self.cx.simulate_mouse_up(at, button, modifiers);
        self.draws();
        self.cx.simulate_keystrokes(keys);
        self.draws();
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
    app.is_told_all(&engine);
    assert!(app.has_sheet() && engine.borrow().projects.is_empty());
    app.cx.simulate_input("  Trip ");
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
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
    app.is_told_all(&engine);
    assert!(app.has_sheet());
    app.cx.simulate_input(" not");
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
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
    app.is_told_all(&engine);
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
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
        app.is_told_all(&engine);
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
    app.is_told_all(&engine);
    assert!(app.cx.debug_bounds("archived projects").is_none());
    assert!(app.cx.debug_bounds("unarchive").is_none());
    app.store
        .update(app.cx, |s, cx| s.archive_project(garden.clone(), cx));
    app.is_told_all(&engine);
    assert!(app.cx.debug_bounds("project Garden").is_none());
    assert!(app.cx.debug_bounds("project House").is_some());
    assert!(app.cx.debug_bounds("archived projects").is_some());
    // Its page can be read. Nothing can be written there.
    assert_eq!(app.shows(), COORDINATOR);
    app.cx.simulate_input("hello");
    assert_eq!(app.message(COORDINATOR), "");
    app.clicks("unarchive");
    app.is_told_all(&engine);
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
    app.is_told_all(&engine);
    app.clicks("pick Moss");
    // (At once, before the engine said that it is Moss.)
    app.draws();
    app.clicks("pick Leaf");
    app.is_told_all(&engine);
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
    app.opens_folders();
    // Found by its name.
    app.cx.simulate_input("sit");
    app.waits(200);
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
    assert_eq!(app.folder_now().as_deref(), Some("/code/site"));
    let is_copy = |engine: &Rc<RefCell<Engine>>| engine.borrow().chats[0].workspace.is_apart();
    assert!(is_copy(&engine), "a repository is worked on in a copy");
    // What was picked stays so for the next.
    let blank = id("blank");
    app.store.update(app.cx, |s, cx| {
        s.set_chat_folder(blank.clone(), Some("/code/site".into()), Some(false), cx)
    });
    app.is_told_all(&engine);
    app.store.update(app.cx, |s, cx| {
        s.set_chat_folder(blank.clone(), Some("/code/other-site".into()), None, cx)
    });
    app.is_told_all(&engine);
    assert!(!is_copy(&engine));
}

/// All that can be done with a chat's folders is behind the +, before it begins and after.
#[gpui::test]
fn a_chats_folders_stand_behind_the_plus(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![project("Garden", &["/papers", "/letters"])]);
    app.opens("blank");
    // Nothing about folders stands under the box.
    app.sees_none(&["chat folder", "folder"]);
    app.clicks("attach");
    app.sees_all(&["add-files", "add-images", "add-folder"]);
    app.sees_none(&["folders count"]);
    app.clicks("add-folder");
    app.sees_none(&["add-files"]);
    for name in ["site", "/papers"] {
        app.cx.simulate_input(name);
        app.waits(200);
        app.cx.simulate_keystrokes("enter");
        app.is_told_all(&engine);
        app.waits(500);
        // Pressed once too often, it takes no other one.
        app.cx.simulate_keystrokes("enter");
        app.is_told_all(&engine);
    }
    // It stayed open, and both are among the chat's now: the first is where it begins.
    app.sees_all(&["folder row site", "folder row papers"]);
    assert_eq!(app.folder_now().as_deref(), Some("/code/site"));
    let added = |engine: &Rc<RefCell<Engine>>| -> Vec<String> {
        let chat = &engine.borrow().chats[0];
        chat.added.iter().map(|f| f.path.clone()).collect()
    };
    assert_eq!(added(&engine), ["/papers"]);
    // What can be done with one is a page of its own.
    app.clicks("folder row site");
    app.waits(500);
    app.sees_all(&["act Own copy", "act Your files", "act Remove"]);
    app.sees_none(&["act New Chat in Another Folder"]);
    app.clicks("act Your files");
    app.is_told_all(&engine);
    assert!(!engine.borrow().chats[0].workspace.is_apart());
    app.sees_all(&["act Own copy"]);
    // The first one is taken out: the next is the first then.
    app.clicks("act Remove");
    app.is_told_all(&engine);
    app.waits(500);
    assert_eq!(app.folder_now().as_deref(), Some("/papers"));
    assert!(added(&engine).is_empty());
    app.sees_none(&["folder page"]);
    app.clicks("menu back");
    app.waits(500);
    app.sees_all(&["folders count"]);
    app.cx.simulate_keystrokes("escape");
    app.waits(500);
    app.sees_none(&["add-folder"]);

    // The chat has begun: that one stays. One more waits until the agent is done.
    app.chat_is(&engine, |chat| {
        chat.started_at_ms = Some(1);
        chat.status = loft_protocol::ThreadStatus::Running;
    });
    app.opens_folders();
    app.cx.simulate_input("site");
    app.waits(200);
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
    app.waits(500);
    assert_eq!(app.folder_now().as_deref(), Some("/papers"));
    assert_eq!(added(&engine), ["/code/site"]);
    app.clicks("menu back");
    app.waits(500);
    app.sees_all(&["folders waiting"]);
    app.chat_is(&engine, |chat| chat.added[0].waits = false);
    app.sees_all(&["folders count"]);
    app.clicks("add-folder");
    app.waits(500);
    // Taken out, it stands there until the agent has let go of it. A press keeps it.
    app.clicks("folder row site");
    app.waits(500);
    app.clicks("act Remove");
    app.is_told_all(&engine);
    app.waits(500);
    app.sees_all(&["folder row site"]);
    assert!(engine.borrow().chats[0].added[0].leaves);
    app.clicks("folder row site");
    app.is_told_all(&engine);
    app.waits(500);
    app.sees_none(&["folder page"]);
    assert!(!engine.borrow().chats[0].added[0].leaves);
    app.clicks("folder row papers");
    app.waits(500);
    app.sees_none(&["act Remove", "act Own copy"]);
    // In another folder it is another chat, which begins with picking one.
    app.clicks("act New Chat in Another Folder");
    let is_new = |r: &Request| matches!(r, Request::CreateChat { .. });
    assert!(engine.borrow().asked.iter().any(is_new));
    app.sees_none(&["folder page"]);
}

/// In a project they are the ones that this thread alone has.
#[gpui::test]
fn a_threads_folder_can_be_given_to_its_project(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![project("Garden", &["/code/site"])]);
    app.chat_is(&engine, |chat| {
        chat.project_id = ProjectId("Garden".into());
        chat.folder = Some("/code/site".into());
        chat.started_at_ms = Some(1);
    });
    app.opens("blank");
    app.clicks("attach");
    app.sees_none(&["folders count"]);
    app.clicks("add-folder");
    app.waits(500);
    app.cx.simulate_input("site");
    app.waits(200);
    app.sees_none(&["folder row site"]);
    app.cx.simulate_keystrokes("secondary-a backspace");
    app.cx.simulate_input("/music");
    app.waits(200);
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
    app.waits(500);
    app.clicks("folder row music");
    app.waits(500);
    app.sees_all(&["act Add to Garden", "act Remove"]);
    // (By the keys: the last but one.)
    app.cx.simulate_keystrokes("up up enter");
    app.is_told_all(&engine);
    app.waits(500);
    app.sees_none(&["folder row music", "folder page"]);
    let folders = engine.borrow().projects[0].folders.len();
    assert_eq!(folders, 2);
}

/// The next empty chat doesn't begin where the last one would have.
#[gpui::test]
fn an_empty_chat_used_again_has_no_folders(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.opens("blank");
    let adds = |app: &mut Shown, all: &[&str]| {
        for path in all {
            app.store.update(app.cx, |s, cx| {
                let step = crate::store::Step::Add((*path).into());
                s.change_chat_folders(id("blank"), step, cx)
            });
        }
        app.is_told_all(&engine);
    };
    adds(&mut app, &["/papers", "/music", "/tea"]);
    let has = |engine: &Rc<RefCell<Engine>>| {
        let chat = &engine.borrow().chats[0];
        (chat.folder.clone(), chat.added.len())
    };
    assert_eq!(has(&engine), (Some("/papers".into()), 2));
    // One that isn't there says so, and the others are as they were.
    adds(&mut app, &["/broken", "/more"]);
    assert_eq!(has(&engine), (Some("/papers".into()), 3));
    assert_eq!(app.is_told(), 1);
    app.store.update(app.cx, |s, cx| s.new_chat(None, cx));
    app.is_told_all(&engine);
    assert_eq!(app.shows(), "blank");
    assert_eq!(has(&engine), (None, 0));
}

/// How often the engine was asked about this folder.
fn looks_at(engine: &Rc<RefCell<Engine>>, folder: &str) -> usize {
    let asked =
        |request: &&Request| matches!(request, Request::LookAtFolder { path } if path == folder);
    engine.borrow().asked.iter().filter(asked).count()
}

#[gpui::test]
fn a_folder_nobody_can_look_at_is_asked_about_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.opens("blank");
    app.store.update(app.cx, |s, cx| {
        s.set_chat_folder(id("blank"), Some("/code/broken".into()), Some(false), cx)
    });
    app.is_told_all(&engine);
    app.opens_folders();
    for _ in 0..5 {
        app.view.update(app.cx, |_, cx| cx.notify());
        app.draws();
    }
    assert_eq!(looks_at(&engine, "/code/broken"), 1);
    // The menu asks again: it may be mended.
    app.cx.simulate_keystrokes("escape");
    app.waits(500);
    app.clicks("attach");
    app.draws();
    assert_eq!(looks_at(&engine, "/code/broken"), 2);
}

#[gpui::test]
fn what_is_sent_right_after_a_folder_was_picked_goes_there(cx: &mut TestAppContext) {
    use crate::items::built::{arrives, is_on_its_way};
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.opens("blank");
    app.cx.simulate_input("look around");
    // (An Enter in the very moment a chat opens isn't meant for it.)
    app.waits(2_000);
    is_on_its_way();
    app.store.update(app.cx, |s, cx| {
        s.set_chat_folder(id("blank"), Some("/papers".into()), None, cx)
    });
    app.draws();
    built::sent();
    app.cx.simulate_keystrokes("enter");
    app.draws();
    let sent = built::sent();
    let is_message = |r: &Request| matches!(r, Request::SendMessage { .. });
    assert!(!sent.iter().any(is_message));
    let drafts = |sent: Vec<Request>| -> Vec<String> {
        let texts = sent.into_iter().filter_map(|r| match r {
            Request::SetDraft { text, .. } => Some(text),
            _ => None,
        });
        texts.collect()
    };
    // Whoever quits now finds it there again: it stays the draft.
    assert_eq!(drafts(sent), [""; 0]);
    let kept = |store: &AppStore, _: &App| store.draft_kept(&id("blank")).to_owned();
    assert_eq!(app.store.read_with(app.cx, kept), "look around");
    // It has left the box: what is typed now is for later, and another chat may be shown.
    assert_eq!(app.message("blank").trim(), "");
    app.cx.simulate_input("not yet");
    app.waits(1_000);
    assert_eq!(drafts(built::sent()), ["look around\n\nnot yet"]);
    app.store.update(app.cx, |s, cx| s.new_chat(None, cx));
    app.draws();
    assert_eq!(app.folder_picks(&engine), 1, "that chat isn't an empty one");
    built::sent();
    arrives();
    app.is_told_all(&engine);
    assert_eq!(app.words_sent("blank"), ["look around"]);
    assert_eq!(app.message("blank").trim(), "not yet");
    // The draft went with the message: what is in the box is kept anew.
    assert_eq!(app.store.read_with(app.cx, kept), "not yet");
}

/// All that is sent before it is there begins the chat, and it comes back when the chat can't work there.
#[gpui::test]
fn what_waits_for_a_folder_goes_as_one_or_comes_back(cx: &mut TestAppContext) {
    use crate::items::built::{arrives, is_on_its_way};
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.opens("blank");
    let sends_two = |app: &mut Shown, folder: &str| {
        app.waits(2_000);
        is_on_its_way();
        app.store.update(app.cx, |s, cx| {
            s.set_chat_folder(id("blank"), Some(folder.into()), None, cx)
        });
        for words in ["one", "two"] {
            app.cx.simulate_input(words);
            app.cx.simulate_keystrokes("enter");
            app.draws();
        }
        built::sent();
        arrives();
        app.is_told_all(&engine);
    };
    sends_two(&mut app, "/broken");
    assert!(app.words_sent("blank").is_empty());
    assert_eq!(app.message("blank").trim(), "one\n\ntwo");
    app.cx.simulate_keystrokes("secondary-a backspace");
    sends_two(&mut app, "/papers");
    assert_eq!(app.words_sent("blank"), ["one\n\ntwo"]);
    // The engine keeps no order: the draft may be written down after its message went.
    app.store.update(app.cx, |s, _| {
        let mut chats = s.workspace.threads.iter_mut();
        let chat = chats.find(|t| t.id == id("blank")).unwrap();
        chat.draft = Some("one\n\ntwo".into());
    });
    app.waits(1_000);
    let is_emptied = |r: &Request| matches!(r, Request::SetDraft { text, .. } if text.is_empty());
    assert!(built::sent().iter().any(is_emptied));
}

#[gpui::test]
fn nothing_starts_in_a_project_that_was_put_away(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut garden = project("Garden", &[]);
    garden.is_archived = true;
    let engine = app.works_on(vec![garden]);
    let unread = id(COORDINATOR);
    let id = ProjectId("Garden".into());
    let begins = |app: &mut Shown, id: Option<ProjectId>| {
        app.view
            .update(app.cx, |view, cx| view.new_thread(id, None, cx));
        app.is_told_all(&engine);
        let is_new = |r: &Request| matches!(r, Request::CreateThread { .. });
        engine.borrow().asked.iter().any(is_new)
    };
    assert!(!begins(&mut app, Some(id.clone())));
    // Also from its own page.
    app.store.update(app.cx, |s, cx| s.open_project(id, cx));
    app.is_told_all(&engine);
    assert_eq!(app.shows(), COORDINATOR);
    assert!(!begins(&mut app, None));
    // Its threads don't ask for the person either.
    app.store.update(app.cx, |s, _| {
        s.unread.insert(unread.clone());
        assert_eq!(crate::inbox::attention_count(s), 0);
        assert!(crate::inbox::collect_entries(s).is_empty());
        s.workspace.projects[0].is_archived = false;
        assert_eq!(crate::inbox::attention_count(s), 1);
    });
}

#[gpui::test]
fn the_folders_picked_last_are_offered_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let folders: Vec<_> = (0..7).map(|_| tempfile::tempdir().unwrap()).collect();
    let paths: Vec<String> = (folders.iter())
        .map(|dir| dir.path().to_str().unwrap().to_owned())
        .collect();
    let engine = app.works_on(vec![project("Garden", &["/papers"])]);
    app.opens("blank");
    for path in paths.iter().chain([&paths[4]]) {
        app.store.update(app.cx, |s, cx| {
            s.set_chat_folder(id("blank"), Some(path.clone()), None, cx)
        });
        app.is_told_all(&engine);
    }
    let last = [4, 6, 5, 3, 2].map(|at| paths[at].clone());
    let recent = |app: &Shown| app.store.read_with(app.cx, |s, _| s.recent_folders());
    // (A project's folder isn't one that was picked here.)
    assert_eq!(recent(&app), last);
    // They are there with the next window too.
    let kept = app.store.read_with(app.cx, |s, _| s.kept("folders_picked"));
    assert_eq!(kept, last);
}

#[gpui::test]
fn only_one_real_folder_can_be_dropped(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let folder = tempfile::tempdir().unwrap();
    let (one, file) = (folder.path().to_path_buf(), folder.path().join("a.txt"));
    std::fs::write(&file, "words").unwrap();
    app.works_on(vec![]);
    let can = |app: &mut Shown, paths: &[std::path::PathBuf]| {
        built::sent();
        app.view.update_in(app.cx, |view, window, cx| {
            let paths = gpui::ExternalPaths(paths.iter().cloned().collect());
            view.drop_folders(&paths, window, cx)
        });
        app.draws();
        let has_sheet = app.has_sheet();
        app.cx.simulate_keystrokes("escape");
        app.waits(500);
        assert!(!app.has_sheet());
        has_sheet
    };
    assert!(can(&mut app, std::slice::from_ref(&one)));
    assert!(!can(&mut app, std::slice::from_ref(&file)));
    assert!(!can(&mut app, &[one.clone(), one.clone()]));
    assert!(!can(&mut app, &[folder.path().join("gone")]));
    assert!(!can(&mut app, &[]));
}

#[gpui::test]
fn folders_keep_their_order_and_go_with_a_key(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    let folders = ["/papers", "/code/site", "/code/broken", "/music"];
    app.view.update_in(app.cx, |view, window, cx| {
        view.new_project(folders.map(String::from).to_vec(), None, window, cx)
    });
    app.is_told_all(&engine);
    // The one that can't be looked at isn't there.
    assert!(app.cx.debug_bounds("sheet folder 2").is_some());
    assert!(app.cx.debug_bounds("sheet folder 3").is_none());
    app.clicks("sheet folder 0");
    app.cx.simulate_keystrokes("down backspace");
    app.draws();
    assert!(app.cx.debug_bounds("sheet folder 2").is_none());
    app.clicks("create project");
    app.is_told_all(&engine);
    let made = engine.borrow().projects[0].clone();
    let folders: Vec<&str> = made.folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(made.name, "papers", "the first one names it");
    assert_eq!(folders, ["/papers", "/music"]);
}

#[gpui::test]
fn a_folder_that_became_a_repository_gets_copies(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let garden = project("Garden", &["/papers", "/code/site"]);
    let engine = app.works_on(vec![garden.clone()]);
    app.view.update_in(app.cx, |view, window, cx| {
        view.edit_project(&garden.id, window, cx)
    });
    app.is_told_all(&engine);
    app.clicks("create project");
    app.is_told_all(&engine);
    let asked = engine.borrow().asked.clone();
    let changed = asked.iter().find_map(|request| match request {
        Request::EditProject { folders, name, .. } => Some((folders.clone(), name.clone())),
        _ => None,
    });
    let (folders, name) = changed.unwrap();
    let copies: Vec<_> = folders.unwrap().iter().map(|f| f.own_copy).collect();
    assert_eq!((copies, name), (vec![Some(false), Some(true)], None));
}

#[gpui::test]
fn folders_come_from_the_file_window(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.clicks("new project");
    app.clicks("add folder");
    app.cx
        .simulate_path_prompt_response(|_| Some(vec!["/code/site".into(), "/papers".into()]));
    app.is_told_all(&engine);
    assert!(app.cx.debug_bounds("sheet folder 1").is_some());
    // Closed without a choice: nothing more, and nothing is said.
    app.clicks("add folder");
    app.cx.simulate_path_prompt_response(|_| None);
    app.is_told_all(&engine);
    assert!(app.cx.debug_bounds("sheet folder 2").is_none());
    assert_eq!(app.is_told(), 0);
}

/// Some Linux desktops have no file window for others to open.
#[gpui::test]
fn a_file_window_that_does_not_open_is_no_dead_button(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works_on(vec![]);
    let (says, panel) = futures::channel::oneshot::channel();
    let picked = Rc::new(RefCell::new(Some(vec![])));
    let answer = picked.clone();
    app.cx.update(|window, cx| {
        let panel = window.spawn(cx, async move |cx| {
            *answer.borrow_mut() = crate::folder_picker::chosen(panel, cx).await;
        });
        panel.detach();
    });
    says.send(Err(anyhow::anyhow!("no portal"))).unwrap();
    app.draws();
    assert_eq!(*picked.borrow(), None);
    assert_eq!(app.is_told(), 1);
}

/// The keys stay with the sheet, also when its last folder is gone.
#[gpui::test]
fn the_keys_never_leave_the_sheet(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    let opens = |app: &mut Shown, folders: &[&str]| {
        let folders = folders.iter().map(|path| path.to_string()).collect();
        app.view.update_in(app.cx, |view, window, cx| {
            view.new_project(folders, None, window, cx)
        });
        app.is_told_all(&engine);
    };
    opens(&mut app, &["/papers", "/music"]);
    app.clicks("sheet folder 0");
    let held = gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("backspace").unwrap(),
        is_held: true,
        prefer_character_input: false,
    };
    app.cx.simulate_event(held);
    app.draws();
    assert!(app.cx.debug_bounds("sheet folder 1").is_some());
    app.cx.simulate_keystrokes("backspace backspace");
    app.draws();
    assert!(app.cx.debug_bounds("sheet folder 0").is_none());
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(!app.has_sheet());
    // Return makes the project, also from a folder's row.
    opens(&mut app, &["/papers"]);
    app.clicks("sheet folder 0");
    app.cx.simulate_keystrokes("enter");
    app.is_told_all(&engine);
    assert!(!app.has_sheet());
    assert_eq!(engine.borrow().projects.len(), 1);
}

#[gpui::test]
fn the_folder_picked_last_counts(cx: &mut TestAppContext) {
    use crate::items::built::{arrives, is_on_its_way};
    let mut app = Shown::new(cx);
    let engine = app.works_on(vec![]);
    app.opens("blank");
    is_on_its_way();
    for folder in ["/papers", "/music", "/code/site"] {
        app.store.update(app.cx, |s, cx| {
            s.set_chat_folder(id("blank"), Some(folder.into()), None, cx)
        });
    }
    app.draws();
    arrives();
    app.is_told_all(&engine);
    let asked = engine.borrow().asked.clone();
    let folders = asked.iter().filter_map(|request| match request {
        Request::SetChatFolder { folder, .. } => folder.as_deref(),
        _ => None,
    });
    assert_eq!(folders.collect::<Vec<_>>(), ["/papers", "/code/site"]);
    assert_eq!(app.folder_now().as_deref(), Some("/code/site"));
    let is_placing = |s: &AppStore, _: &App| s.is_placing(&id("blank"));
    assert!(!app.store.read_with(app.cx, is_placing));
}

#[gpui::test]
fn a_projects_notifications_are_muted_and_come_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works_on(vec![project("Garden", &[])]);
    for (is_muted, now) in [(false, true), (true, false)] {
        app.store.update(app.cx, |s, cx| {
            s.workspace.projects[0].is_muted = is_muted;
            cx.notify();
        });
        app.draws();
        built::sent();
        // (From the end: Delete, Rename, Archive, Mute.)
        app.picks_in_menu("project Garden", "up up up up enter");
        let sent = built::sent().into_iter().filter_map(|r| match r {
            Request::MuteProject {
                project_id,
                is_muted,
            } => Some((project_id.0, is_muted)),
            _ => None,
        });
        assert_eq!(sent.collect::<Vec<_>>(), [("Garden".to_owned(), now)]);
    }
}
