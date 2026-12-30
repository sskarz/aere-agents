// Changed for Aere Agents: new here.
//! Deleting as a person sees it: the question where something would be lost, the line with Undo, what comes back, and what the person is told of
//! while they are elsewhere. A stand-in answers for the engine.

use super::machines::{machine, row, there};
use super::project::{COORDINATOR, HELPER, helper, member};
use super::*;
use crate::attention;
use loft_protocol::{
    Deletion, DeletionId, Doomed, ErrorBody, ErrorCode, Event, EventEnvelope, Loses, ProjectId,
    Request, Response, Takes, Thread, ThreadStatus, UnsavedCopy,
};
use std::cell::RefCell;
use std::rc::Rc;

const WORKSPACE: u64 = 77;

/// The engine, as far as deleting goes.
#[derive(Default)]
struct Engine {
    threads: Vec<Thread>,
    project: Option<loft_protocol::Project>,
    /// What there is to lose of each, `"p"` for the project.
    takes: HashMap<String, Takes>,
    /// Whose own copies of each go too.
    deleters: HashMap<String, Vec<loft_protocol::HarnessId>>,
    aside: Vec<(DeletionId, Doomed, Vec<Thread>)>,
    news: Vec<Event>,
    /// The time for Undo is over there.
    is_late: bool,
    made: usize,
}

impl Engine {
    fn of(what: &Doomed) -> String {
        match what {
            Doomed::Thread { thread_id } => thread_id.to_string(),
            Doomed::Coordinator { .. } => COORDINATOR.into(),
            Doomed::Project { project_id } => project_id.to_string(),
        }
    }

    fn answers(&mut self, request: &Request) -> Result<Response, ErrorBody> {
        match request {
            Request::LookAtDelete { what } => {
                let takes = self.takes.get(&Self::of(what)).cloned();
                let takes = takes.unwrap_or_default();
                return Ok(Response::Takes { takes });
            }
            Request::Delete { what, told, .. } => return Ok(self.deletes(what, told)),
            Request::UndoDelete { .. } if self.is_late => {
                return Err(ErrorBody::new(ErrorCode::NotFound, "Too late."));
            }
            Request::UndoDelete { id } => {
                let at = self.aside.iter().position(|(aside, ..)| aside == id);
                let (_, what, threads) = self.aside.remove(at.unwrap());
                if let (Doomed::Project { .. }, Some(project)) = (&what, &self.project) {
                    let project = project.clone();
                    self.news.push(Event::ProjectBack { project });
                }
                if matches!(what, Doomed::Coordinator { .. }) {
                    // The new chat makes room for the old one.
                    let is_new = |t: &Thread| t.is_coordinator();
                    if let Some(at) = self.threads.iter().position(is_new) {
                        let thread_id = self.threads.remove(at).id;
                        self.news.push(Event::ThreadDeleted { thread_id });
                    }
                }
                for thread in threads {
                    self.threads.push(thread.clone());
                    self.news.push(Event::ThreadBack { thread });
                }
            }
            Request::OpenCoordinator { .. } => {
                let mut threads = self.threads.iter();
                let thread = threads.find(|t| t.is_coordinator()).unwrap().clone();
                return Ok(Response::Thread { thread });
            }
            Request::CreateChat { .. } => {
                let new = json!({"project_id": "chats", "role": null, "started_at_ms": null});
                let thread = member("new", "new", new);
                self.threads.push(thread.clone());
                self.news.push(Event::ThreadCreated {
                    thread: thread.clone(),
                });
                return Ok(Response::Thread { thread });
            }
            _ => {}
        }
        Ok(Response::Ok)
    }

    fn deletes(&mut self, what: &Doomed, told: &Loses) -> Response {
        let takes = self.takes.get(&Self::of(what)).cloned().unwrap_or_default();
        if takes.loses.is_more_than(told) {
            return Response::Takes { takes };
        }
        let is_it = |t: &Thread| match what {
            Doomed::Thread { thread_id } => t.id == *thread_id,
            Doomed::Coordinator { .. } => t.is_coordinator(),
            Doomed::Project { project_id } => t.project_id == *project_id,
        };
        let (gone, stay): (Vec<_>, Vec<_>) = self.threads.drain(..).partition(is_it);
        self.threads = stay;
        match what {
            Doomed::Project { project_id } => {
                let project_id = project_id.clone();
                self.news.push(Event::ProjectAside { project_id });
            }
            _ => self.news.extend(gone.iter().map(|t| Event::ThreadAside {
                thread_id: t.id.clone(),
            })),
        }
        if matches!(what, Doomed::Coordinator { .. }) {
            self.made += 1;
            let new = json!({"role": {"kind": "coordinator"}, "started_at_ms": null});
            let thread = member(&format!("coordinator {}", self.made), "Coordinator", new);
            self.threads.push(thread.clone());
            self.news.push(Event::ThreadCreated { thread });
        }
        let id = DeletionId::new();
        self.aside.push((id.clone(), what.clone(), gone));
        Response::Deletion {
            deletion: Deletion {
                id,
                what: what.clone(),
                undo_ms: 8_000,
                copies_kept: takes.loses.copies.len() as u32,
                keepers: takes.keepers,
                deleters: self
                    .deleters
                    .get(&Self::of(what))
                    .cloned()
                    .unwrap_or_default(),
            },
        }
    }
}

fn plain(name: &str, at: i64) -> Thread {
    let more = json!({"project_id": "chats", "role": null, "used_at_ms": at});
    member(name, name, more)
}

fn coordinator() -> Thread {
    let role = json!({"role": {"kind": "coordinator"}});
    member(COORDINATOR, "Coordinator", role)
}

fn busy() -> Takes {
    Takes {
        loses: Loses {
            working: 1,
            ..Loses::default()
        },
        ..Takes::default()
    }
}

impl Shown<'_> {
    /// The project Garden (if it has any thread), and chats outside it.
    fn has(&mut self, threads: Vec<Thread>) -> Rc<RefCell<Engine>> {
        self.stands_with(&["p"], threads.clone());
        let engine = Rc::new(RefCell::new(Engine {
            threads,
            ..Engine::default()
        }));
        let answers = engine.clone();
        self.store.update(self.cx, |store, _| {
            let project = &mut store.workspace.projects[0];
            project.name = "Garden".into();
            answers.borrow_mut().project = Some(project.clone());
            let answers = move |request: &Request| answers.borrow_mut().answers(request);
            store.stand_in = Some(Rc::new(answers));
        });
        self.draws();
        engine
    }

    fn deletes(&mut self, what: Vec<Doomed>, engine: &Rc<RefCell<Engine>>) {
        self.store
            .update(self.cx, |store, cx| store.delete(what, cx));
        self.catches_up(engine);
    }

    fn deletes_chats(&mut self, names: &[&str], engine: &Rc<RefCell<Engine>>) {
        let what = |name: &&str| Doomed::Thread {
            thread_id: id(name),
        };
        self.deletes(names.iter().map(what).collect(), engine);
    }

    fn hears_event(&mut self, event: Event) {
        self.hears_events(vec![event]);
    }

    /// What the engine did in one go is heard before any answer that comes after it.
    fn hears_events(&mut self, events: Vec<Event>) {
        self.store.update(self.cx, |store, cx| {
            for event in events {
                let event = EventEnvelope {
                    seq: store.workspace.seq + 1,
                    at_ms: 0,
                    event,
                };
                let sub_id = WORKSPACE;
                store.on_client_event(ClientEvent::Event { sub_id, event }, cx);
            }
        });
        self.cx.run_until_parked();
    }

    /// The engine's list of them all, as after a line that broke.
    fn lists(&mut self, projects: Vec<loft_protocol::Project>, threads: Vec<Thread>) {
        self.store.update(self.cx, |store, cx| {
            let sub_id = WORKSPACE;
            let snapshot = Snapshot::Workspace {
                seq: store.workspace.seq + 1,
                projects,
                threads,
                automations: Vec::new(),
            };
            store.on_client_event(ClientEvent::Snapshot { sub_id, snapshot }, cx);
        });
        self.draws();
    }

    fn typed(&self, name: &str) -> String {
        self.cx
            .read(|cx| self.view.read(cx).typed_in(&id(name), cx))
    }

    fn writes_in(&mut self, name: &str, text: &str) {
        let view = self.view.clone();
        self.cx.update(|window, cx| {
            view.update(cx, |view, cx| view.types(&id(name), text, window, cx));
        });
        self.draws();
    }

    fn catches_up(&mut self, engine: &Rc<RefCell<Engine>>) {
        self.cx.run_until_parked();
        loop {
            let news = std::mem::take(&mut engine.borrow_mut().news);
            if news.is_empty() {
                break;
            }
            self.hears_events(news);
        }
        self.draws();
    }

    fn answers_with(&mut self, button: &'static str, engine: &Rc<RefCell<Engine>>) {
        self.clicks(button);
        self.catches_up(engine);
    }

    fn question(&self) -> Option<String> {
        self.cx.read(|cx| self.view.read(cx).asks_to_delete(cx))
    }

    fn lines(&self) -> Vec<String> {
        self.cx.read(|cx| self.view.read(cx).says_deleted(cx))
    }

    /// The person goes to another app. What they are told of there.
    fn is_left(&mut self) -> attention::testing::Seen {
        let seen = self.cx.update(|_, cx| attention::testing::on_paper(cx));
        let store = self.store.downgrade();
        self.cx
            .update(|window, cx| crate::windows::testing::is_open(window, store, cx));
        self.cx.deactivate_window();
        self.cx.run_until_parked();
        seen
    }

    fn open_now(&self) -> String {
        self.selected().map(|id| id.to_string()).unwrap_or_default()
    }
}

fn told(seen: &attention::testing::Seen) -> Vec<String> {
    let seen = seen.borrow();
    let told = seen.iter();
    told.map(|(_, title, body)| format!("{title}: {body}"))
        .collect()
}

fn in_the_browser(name: &str) -> String {
    format!("Echo needs you: It waits for you in the browser in “{name}”.")
}

/// A plain chat that waits for the person.
fn waits(name: &str, reason: &str) -> Thread {
    let mut thread = plain(name, 1);
    thread.handover = Some(reason.into());
    thread.status = ThreadStatus::WaitingApproval;
    thread
}

#[gpui::test]
fn a_chat_goes_at_once_and_undo_brings_it_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    app.opens("a");
    app.opens("b");
    app.deletes_chats(&["b"], &engine);
    assert_eq!(app.question(), None);
    assert_eq!(app.lines(), ["Deleted “b” [Undo · 8]"]);
    assert_eq!(app.open_now(), "a");
    assert!(!app.sees("chat b") && app.sees("undo toast"));

    // It counts down by itself.
    app.plays(3_100);
    assert_eq!(app.lines(), ["Deleted “b” [Undo · 5]"]);
    app.answers_with("undo delete", &engine);
    assert_eq!(app.open_now(), "b");
    assert!(app.sees("chat b") && app.lines().is_empty());
    app.plays(1_000);
    assert!(!app.sees("undo toast"));
}

/// The files its agent made go with it: the person is told, though nothing else would ask.
#[gpui::test]
fn an_idle_chat_with_files_is_asked_about(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    let files = Loses {
        files: 2,
        ..Loses::default()
    };
    let takes = Takes {
        loses: files,
        ..Takes::default()
    };
    engine.borrow_mut().takes.insert("b".into(), takes);
    app.deletes_chats(&["b"], &engine);
    let asked = app.question();
    assert_eq!(
        asked.as_deref(),
        Some("Delete “b”? Its 2 files are deleted with it.")
    );
    assert!(app.sees("chat b"));
    app.plays(701);
    app.answers_with("delete yes", &engine);
    assert_eq!(app.lines(), ["Deleted “b” and its 2 files [Undo · 8]"]);
}

#[gpui::test]
fn the_line_says_when_the_agents_own_copy_goes_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(["a", "b", "c", "d"].map(|name| plain(name, 1)).to_vec());
    let codex = loft_protocol::HarnessId(loft_protocol::HarnessId::CODEX.into());
    for name in ["a", "b", "c"] {
        let whose = vec![codex.clone()];
        engine.borrow_mut().deleters.insert(name.into(), whose);
    }
    app.deletes_chats(&["a"], &engine);
    assert_eq!(
        app.lines(),
        ["Deleted “a”. Codex deletes its own copy too. [Undo · 8]"]
    );
    app.answers_with("undo delete", &engine);
    app.deletes_chats(&["a", "b"], &engine);
    assert_eq!(
        app.lines(),
        ["Deleted 2 chats. Codex deletes its own copies too. [Undo · 8]"]
    );
    app.answers_with("undo delete", &engine);
    // Nobody knows of the last one's: nothing is said.
    app.deletes_chats(&["c", "d"], &engine);
    assert_eq!(app.lines(), ["Deleted 2 chats [Undo · 8]"]);
}

#[gpui::test]
fn the_time_for_undo_ends(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    app.deletes_chats(&["b"], &engine);
    app.plays(7_900);
    assert_eq!(app.lines(), ["Deleted “b” [Undo · 1]"]);
    app.plays(1_000);
    assert!(app.lines().is_empty() && !app.sees("undo toast"));

    // Its own clock may be a little behind the engine's.
    app.deletes_chats(&["a"], &engine);
    app.plays(1_000);
    engine.borrow_mut().is_late = true;
    app.answers_with("undo delete", &engine);
    assert!(app.lines().is_empty() && !app.sees("chat a"));
    let said = app.cx.update(|window, cx| {
        use gpui_kit::component::WindowExt as _;
        window.notifications(cx).len()
    });
    assert_eq!(said, 1);
}

/// It is gone for good before its time: somebody wrote in the chat that took its place, or deleted its project from a phone.
#[gpui::test]
fn what_is_gone_for_good_has_no_undo(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 5), plain("c", 9)]);
    app.deletes_chats(&["a", "b"], &engine);
    app.hears_event(Event::ThreadDeleted { thread_id: id("a") });
    app.draws();
    assert_eq!(app.lines().len(), 1);
    app.hears_event(Event::ThreadDeleted { thread_id: id("b") });
    app.draws();
    assert!(app.lines().is_empty());
}

/// Two lines, and Undo in both before the first is back.
#[gpui::test]
fn two_come_back_at_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 5), plain("c", 9)]);
    app.opens("b");
    app.deletes_chats(&["b"], &engine);
    app.opens("a");
    app.deletes_chats(&["a"], &engine);
    app.store.update(app.cx, |store, cx| {
        for gone in store.gone().to_vec().into_iter().rev() {
            store.undo_delete(gone.id(), cx);
        }
    });
    app.catches_up(&engine);
    assert!(app.sees("chat a") && app.sees("chat b") && app.lines().is_empty());
    // Each was open when it went: the last to come back is.
    assert!(["a", "b"].contains(&&*app.open_now()));
}

/// The person has gone on to a chat on another machine meanwhile.
#[gpui::test]
fn undo_shows_what_was_open_instead_of_another_machines_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    app.hears_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.opens("a");
    app.store
        .update(app.cx, |store, cx| store.open_pane(id("b"), cx));
    app.draws();
    for selected in ["b", "a"] {
        app.opens(selected);
        assert!(app.sees("chat a") && app.sees("chat b"));
        app.deletes_chats(&["b"], &engine);
        assert!(!app.sees("chat b"));
        app.store
            .update(app.cx, |store, cx| store.open_there(&there("c"), cx));
        app.draws();
        let is_there = |app: &Shown| {
            app.store
                .read_with(app.cx, |store, _| store.place_shown().is_some())
        };
        assert!(is_there(&app));
        app.answers_with("undo delete", &engine);
        assert!(!is_there(&app));
        assert!(app.sees("chat a") && app.sees("chat b"));
        assert_eq!(app.open_now(), selected);
    }
}

/// The window has just come, and knows no chats yet.
#[gpui::test]
fn what_is_asked_too_early_waits(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    let known = app
        .store
        .update(app.cx, |store, _| std::mem::take(&mut store.workspace));
    app.deletes_chats(&["b"], &engine);
    assert!(app.lines().is_empty());
    app.lists(known.projects, known.threads);
    app.catches_up(&engine);
    assert_eq!(app.lines(), ["Deleted “b” [Undo · 8]"]);
}

#[gpui::test]
fn a_no_leaves_them_picked(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 5), plain("c", 9)]);
    engine.borrow_mut().takes.insert("b".into(), busy());
    let picked = |app: &Shown| app.cx.read(|cx| app.view.read(cx).picked());
    app.view
        .update(app.cx, |view, _| view.picks(vec![id("a"), id("b")]));
    app.deletes_chats(&["a", "b"], &engine);
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.question().is_none());
    assert_eq!(picked(&app), 2);
    app.deletes_chats(&["a", "b"], &engine);
    app.plays(701);
    app.answers_with("delete yes", &engine);
    assert_eq!(picked(&app), 0);
}

#[gpui::test]
fn what_undo_cant_bring_back_is_asked_about(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    engine.borrow_mut().takes.insert("b".into(), busy());
    app.opens("b");
    app.deletes_chats(&["b"], &engine);
    let question = app.question().unwrap();
    assert!(question.starts_with("Delete “b”? "), "{question}");
    assert!(question.ends_with("is working on it. Undo brings the chat back, but not this work."));
    assert!(app.sees("chat b") && app.lines().is_empty());

    // A press that was on its way to something else is no yes.
    app.answers_with("delete yes", &engine);
    assert!(app.question().is_some() && app.sees("chat b"));

    // Esc is a no, and so is a press beside it.
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.question().is_none() && app.sees("chat b"));
    assert!(!app.sees("delete question"));
    app.deletes_chats(&["b"], &engine);
    let beside = gpui::point(px(1190.), px(790.));
    app.cx.simulate_click(beside, gpui::Modifiers::default());
    app.draws();
    assert!(app.question().is_none() && app.sees("chat b"));
    // The close-window key closes the question and nothing under it.
    app.deletes_chats(&["b"], &engine);
    app.cx.simulate_keystrokes("secondary-w");
    app.catches_up(&engine);
    assert!(app.question().is_none() && app.open_now() == "b");
    let sent = built::sent();
    let is_delete =
        |r: &Request| matches!(r, Request::Delete { .. } | Request::ArchiveThread { .. });
    assert!(!sent.iter().any(is_delete), "{sent:?}");

    app.deletes_chats(&["b"], &engine);
    app.plays(701);
    app.answers_with("delete yes", &engine);
    assert_eq!(app.lines(), ["Deleted “b” [Undo · 8]"]);
}

/// The agent began to work between the look and the yes: the person hears of it before anything goes.
#[gpui::test]
fn it_is_asked_again_when_more_would_be_lost(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    let mut takes = busy();
    (takes.loses.working, takes.loses.background) = (0, 1);
    engine.borrow_mut().takes.insert("b".into(), takes);
    app.deletes_chats(&["b"], &engine);
    assert!(app.question().unwrap().contains("in the background"));
    app.plays(701);
    engine.borrow_mut().takes.insert("b".into(), busy());
    app.answers_with("delete yes", &engine);
    assert!(app.question().unwrap().contains("is working on it"));
    assert!(app.sees("chat b") && app.lines().is_empty());
}

#[gpui::test]
fn several_chats_are_one_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9), plain("c", 5)]);
    app.deletes_chats(&["a", "b"], &engine);
    assert_eq!(app.lines(), ["Deleted 2 chats [Undo · 8]"]);
    app.answers_with("undo delete", &engine);
    assert!(app.sees("chat a") && app.sees("chat b"));
}

#[gpui::test]
fn the_lines_stand_on_each_other_and_the_oldest_makes_room(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let names = ["a", "b", "c", "d", "e"];
    let engine = app.has(names.iter().map(|name| plain(name, 1)).collect());
    for name in ["a", "b", "c", "d"] {
        app.deletes_chats(&[name], &engine);
        app.plays(500);
    }
    let lines = app.lines();
    // (The newest takes the first place that is free when it comes.)
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("“a”")), "{lines:?}");
    // Nor does it come back as something new.
    app.store.update(app.cx, |_, cx| cx.notify());
    app.draws();
    assert_eq!(app.lines(), lines);
}

/// Over the message box, not on it.
#[gpui::test]
fn the_line_covers_no_message_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    app.opens("a");
    app.deletes_chats(&["b"], &engine);
    app.plays(1_000);
    let line = app.cx.debug_bounds("undo toast").unwrap();
    let message = app.cx.debug_bounds("message box").unwrap();
    let between = f32::from(message.top() - line.bottom());
    assert!((5. ..25.).contains(&between), "{line:?} {message:?}");
}

#[gpui::test]
fn a_project_is_deleted_by_its_own_sheet(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![coordinator(), helper(json!({})), plain("a", 1)]);
    let mut takes = busy();
    takes.has_coordinator = true;
    takes.threads = 1;
    takes.kept_in = "~/.aere/kept".into();
    takes.loses.copies = vec![UnsavedCopy {
        thread_id: id(HELPER),
        number: Some(1),
        title: "Fix it".into(),
        path: "/tmp/copy".into(),
        files: 2,
        ..UnsavedCopy::default()
    }];
    engine.borrow_mut().takes.insert("p".into(), takes);
    app.opens(COORDINATOR);
    assert!(app.sees("project Garden"));
    let project_id = ProjectId::from("p".to_owned());
    let garden = || Doomed::Project {
        project_id: project_id.clone(),
    };
    app.deletes(vec![garden()], &engine);
    let sheet = app.question().unwrap();
    assert!(sheet.contains("Delete “Garden”?"), "{sheet}");
    // It is no small question: a press beside it does nothing.
    let beside = gpui::point(px(1190.), px(790.));
    app.cx.simulate_click(beside, gpui::Modifiers::default());
    app.draws();
    assert!(app.sees("delete sheet"));
    app.plays(701);
    app.answers_with("keep copies", &engine);
    built::sent();
    app.answers_with("delete yes", &engine);
    let sent = built::sent();
    let deletes = sent.iter().find_map(|r| match r {
        Request::Delete { keep_copies, .. } => Some(*keep_copies),
        _ => None,
    });
    assert_eq!(deletes, Some(false));
    assert!(!app.sees("project Garden") && app.open_now() == "new");
    app.answers_with("undo delete", &engine);
    assert!(app.sees("project Garden"));
    assert_eq!(app.open_now(), COORDINATOR);
}

#[gpui::test]
fn a_new_coordinator_chat_takes_the_old_ones_place(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![coordinator(), helper(json!({})), plain("a", 1)]);
    app.opens(COORDINATOR);
    let project_id = ProjectId::from("p".to_owned());
    app.deletes(vec![Doomed::Coordinator { project_id }], &engine);
    assert_eq!(app.open_now(), "coordinator 1");
    assert_eq!(app.lines(), ["Deleted the old coordinator chat [Undo · 8]"]);
    app.answers_with("undo delete", &engine);
    assert_eq!(app.open_now(), COORDINATOR);
}

#[gpui::test]
fn what_was_typed_in_the_new_chat_goes_on_in_the_old_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![coordinator(), helper(json!({})), plain("a", 1)]);
    let project_id = ProjectId::from("p".to_owned());
    let new = || Doomed::Coordinator {
        project_id: project_id.clone(),
    };
    // On its page, and with something else open.
    for (made, leaves) in [("coordinator 1", false), ("coordinator 2", true)] {
        app.opens(COORDINATOR);
        app.deletes(vec![new()], &engine);
        app.writes_in(made, "And water them.");
        assert_eq!(app.typed(made), "And water them.");
        if leaves {
            app.opens("a");
        }
        let view = app.view.clone();
        if !leaves {
            // (The message box is drawn only for a chat that is loaded.)
            for name in [COORDINATOR, made] {
                app.store.update(app.cx, |store, cx| {
                    let state = store.ensure_thread(&id(name), cx);
                    state.update(cx, |state, cx| state.apply_snapshot(chat(name, 0), cx));
                });
            }
            app.draws();
            app.cx.update(|window, cx| {
                view.update(cx, |view, cx| view.focuses(&id(made), window, cx));
            });
        }
        app.answers_with("undo delete", &engine);
        if !leaves {
            // Who types goes on typing.
            assert_eq!(app.open_now(), COORDINATOR);
            let is_at = app
                .cx
                .update(|window, cx| view.read(cx).has_keys_in(&id(COORDINATOR), window, cx));
            assert!(is_at);
        }
        app.opens(COORDINATOR);
        let typed = app.typed(COORDINATOR);
        let count = typed.matches("And water them.").count();
        assert_eq!(count, if leaves { 2 } else { 1 }, "{typed}");
    }
}

/// This window hasn't shown the old chat yet, in which something was typed before.
#[gpui::test]
fn what_was_typed_long_ago_stays_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut old = coordinator();
    old.draft = Some("Paint the fence.".into());
    let engine = app.has(vec![old, helper(json!({})), plain("a", 1)]);
    app.opens("a");
    let project_id = ProjectId::from("p".to_owned());
    app.deletes(vec![Doomed::Coordinator { project_id }], &engine);
    app.writes_in("coordinator 1", "And water them.");
    app.answers_with("undo delete", &engine);
    let typed = app.typed(COORDINATOR);
    assert_eq!(typed, "Paint the fence.\n\nAnd water them.");
}

#[gpui::test]
fn who_isnt_there_is_told_once_and_no_longer_than_needed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut asks = plain("a", 1);
    app.has(vec![asks.clone(), plain("b", 9)]);
    app.opens("b");
    let seen = app.is_left();
    let told = || told(&seen);

    asks.handover = Some("Sign in, please.".into());
    asks.status = ThreadStatus::Running;
    app.hears_event(Event::ThreadUpdated {
        thread: asks.clone(),
    });
    asks.status = ThreadStatus::WaitingApproval;
    let thread = asks.clone();
    app.hears_event(Event::ThreadUpdated { thread });
    assert_eq!(told(), [in_the_browser("a")]);
    assert_eq!(attention::testing::shown(), 1);
    // Answered elsewhere.
    asks.status = ThreadStatus::Running;
    let thread = asks.clone();
    app.hears_event(Event::ThreadUpdated { thread });
    assert!(told().is_empty());

    // What the engine has to say of a project, until it takes it back.
    let project_id = ProjectId::from("p".to_owned());
    let shown = Event::NoticeShown {
        project_id: project_id.clone(),
        thread_id: None,
        key: "k".into(),
        title: "Garden".into(),
        body: "t1 is done.".into(),
    };
    app.hears_event(shown.clone());
    assert_eq!(told(), ["Garden: t1 is done."]);
    let key = "k".to_owned();
    app.hears_event(Event::NoticeGone { project_id, key });
    assert!(told().is_empty());

    // A press opens what it is about.
    asks.status = ThreadStatus::WaitingApproval;
    app.hears_event(Event::ThreadUpdated { thread: asks });
    assert_eq!(told().len(), 1);
    // (It comes from outside any window.)
    TestAppContext::update(app.cx, |cx| attention::testing::press("a", cx));
    app.cx.run_until_parked();
    assert_eq!(app.open_now(), "a");
    assert!(told().is_empty());
}

/// Which agent, what kind of thing and in which chat, and nothing of the command.
#[gpui::test]
fn it_is_told_what_kind_of_thing_a_chat_asks_for(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has(vec![plain("a", 1), plain("b", 9)]);
    app.opens("b");
    let seen = app.is_left();
    let mut thread = waits("a", "");
    thread.handover = None;
    app.hears_event(Event::ThreadUpdated {
        thread: thread.clone(),
    });
    // It isn't known yet what it asks.
    assert!(told(&seen).is_empty());
    let snapshot = json!({
        "kind": "thread", "seq": 1, "older": false, "turns": [], "items": [], "queue": [], "outline": [], "thread": thread,
        "requests": [{
            "id": "r", "thread_id": "a", "turn_id": null, "item_id": null, "kind": "tool_approval", "title": "Bash: rm -rf build",
            "detail": { "tool": "Bash", "input": { "command": "rm -rf build" } }, "options": ["allow_once", "deny"],
            "status": "open", "decision": null, "opened_at_ms": 0,
        }],
    });
    let snapshot = serde_json::from_value(snapshot).unwrap();
    app.store.update(app.cx, |store, cx| {
        let state = store.ensure_thread(&ThreadId("a".into()), cx);
        state.update(cx, |state, cx| state.apply_snapshot(snapshot, cx));
    });
    app.cx.run_until_parked();
    let line = "Echo needs your approval: It wants to run a command in “a”.";
    assert_eq!(told(&seen), [line]);
}

/// The line to the engine broke, and what happened meanwhile was said to nobody.
#[gpui::test]
fn what_was_missed_is_told_and_what_is_over_taken_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has(vec![plain("a", 1), plain("b", 5), plain("c", 9)]);
    app.opens("c");
    let seen = app.is_left();
    app.hears_event(Event::ThreadUpdated {
        thread: waits("a", "Sign in."),
    });
    assert_eq!(told(&seen), [in_the_browser("a")]);
    let projects = app
        .store
        .read_with(app.cx, |s, _| s.workspace.projects.clone());
    // Answered elsewhere, and its agent goes on.
    let mut works = plain("a", 1);
    works.status = ThreadStatus::Running;
    let now = vec![
        works,
        waits("b", "Pay."),
        waits("new", "Look."),
        plain("c", 9),
    ];
    app.lists(projects.clone(), now.clone());
    let mut said = told(&seen);
    said.sort();
    assert_eq!(said, ["b", "new"].map(in_the_browser));
    // The same list again says nothing again.
    let before = attention::testing::shown();
    app.lists(projects.clone(), now);
    assert_eq!(attention::testing::shown(), before);
    app.lists(projects, vec![plain("c", 9)]);
    assert!(told(&seen).is_empty());
}

/// It was on the screen, and so counts as seen, but nobody looked.
#[gpui::test]
fn what_is_done_stays_told_after_a_broken_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let works = |name: &str| {
        let mut thread = plain(name, 5);
        thread.status = ThreadStatus::Running;
        thread
    };
    app.has(vec![works("a"), works("b")]);
    app.opens("a");
    let seen = app.is_left();
    app.hears_event(Event::ThreadUpdated {
        thread: plain("a", 5),
    });
    assert_eq!(told(&seen), ["“a” is done: "]);
    let projects = app
        .store
        .read_with(app.cx, |s, _| s.workspace.projects.clone());
    app.lists(projects, vec![plain("a", 5), plain("b", 5)]);
    let mut said = told(&seen);
    said.sort();
    assert_eq!(said, ["“a” is done: ", "“b” is done: "]);
}

#[gpui::test]
fn nothing_is_told_of_a_project_that_goes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has(vec![coordinator(), helper(json!({})), plain("a", 1)]);
    app.opens("a");
    let seen = app.is_left();
    for project in ["p", "p2"] {
        app.hears_event(Event::NoticeShown {
            project_id: ProjectId::from(project.to_owned()),
            thread_id: None,
            key: "k".into(),
            title: project.into(),
            body: "t1 is done.".into(),
        });
    }
    assert_eq!(told(&seen).len(), 2);
    let project_id = ProjectId::from("p".to_owned());
    app.hears_event(Event::ProjectAside { project_id });
    assert_eq!(told(&seen), ["p2: t1 is done."]);
}

#[gpui::test]
fn who_is_there_is_told_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has(vec![plain("a", 1), plain("b", 9)]);
    app.opens("b");
    let seen = app.is_left();
    let there = |app: &mut Shown| {
        app.cx.update(|window, _| window.activate_window());
        app.cx.run_until_parked();
    };
    there(&mut app);
    app.hears_event(Event::ThreadUpdated {
        thread: waits("a", "Sign in."),
    });
    assert!(told(&seen).is_empty());
    // Answered; and the next time they aren't there, but come back and look.
    app.hears_event(Event::ThreadUpdated {
        thread: plain("a", 1),
    });
    app.cx.deactivate_window();
    app.cx.run_until_parked();
    let mut works = plain("b", 9);
    works.status = ThreadStatus::Running;
    app.hears_event(Event::ThreadUpdated { thread: works });
    app.hears_event(Event::ThreadUpdated {
        thread: plain("b", 9),
    });
    assert_eq!(told(&seen), ["“b” is done: "]);
    there(&mut app);
    assert!(told(&seen).is_empty());
}

/// A screen reader hears the question, with the keys in it, and afterwards what went.
#[gpui::test]
fn a_reader_is_told_the_question_and_what_went(cx: &mut TestAppContext) {
    use gpui::accesskit::{Live, Role};
    let mut app = Shown::listening(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 5)]);
    engine.borrow_mut().takes.insert("b".into(), busy());
    app.opens("a");
    app.deletes_chats(&["b"], &engine);
    let question = app.question().expect("it asks");
    let tree = app.tree();
    assert_eq!(tree.told(), [(Live::Assertive, question.clone())]);
    assert_eq!(tree.of(Role::Dialog), [question]);
    app.waits(1_000);
    app.reader_presses("Delete");
    app.catches_up(&engine);
    let told = app.tree().told();
    let [(Live::Polite, line)] = &told[..] else {
        panic!("{told:?}")
    };
    assert!(line.contains('b'), "{line}");
}
