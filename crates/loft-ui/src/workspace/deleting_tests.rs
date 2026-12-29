// Changed for Aere Agents: new here.
//! Deleting as a person sees it: the question where something would be lost, the line with Undo, what comes back, and what the person is told of
//! while they are elsewhere. A stand-in answers for the engine.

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
        self.store.update(self.cx, |store, cx| {
            let event = EventEnvelope {
                seq: store.workspace.seq + 1,
                at_ms: 0,
                event,
            };
            let sub_id = WORKSPACE;
            store.on_client_event(ClientEvent::Event { sub_id, event }, cx);
        });
        self.cx.run_until_parked();
    }

    fn catches_up(&mut self, engine: &Rc<RefCell<Engine>>) {
        self.cx.run_until_parked();
        loop {
            let news = std::mem::take(&mut engine.borrow_mut().news);
            if news.is_empty() {
                break;
            }
            for event in news {
                self.hears_event(event);
            }
        }
        self.draws();
    }

    fn answers_with(&mut self, button: &'static str, engine: &Rc<RefCell<Engine>>) {
        self.clicks(button);
        self.catches_up(engine);
    }

    fn asked(&self) -> Option<String> {
        self.cx.read(|cx| self.view.read(cx).asks_to_delete(cx))
    }

    fn lines(&self) -> Vec<String> {
        self.cx.read(|cx| self.view.read(cx).says_deleted(cx))
    }

    fn open_now(&self) -> String {
        self.selected().map(|id| id.to_string()).unwrap_or_default()
    }
}

#[gpui::test]
fn a_chat_goes_at_once_and_undo_brings_it_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    app.opens("b");
    app.deletes_chats(&["b"], &engine);
    assert_eq!(app.asked(), None);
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
}

#[gpui::test]
fn what_undo_cant_bring_back_is_asked_about(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has(vec![plain("a", 1), plain("b", 9)]);
    engine.borrow_mut().takes.insert("b".into(), busy());
    app.opens("b");
    app.deletes_chats(&["b"], &engine);
    let question = app.asked().unwrap();
    assert!(question.starts_with("Delete “b”? "), "{question}");
    assert!(question.ends_with("is working on it. Undo brings the chat back, but not this work."));
    assert!(app.sees("chat b") && app.lines().is_empty());

    // A press that was on its way to something else is no yes.
    app.answers_with("delete yes", &engine);
    assert!(app.asked().is_some() && app.sees("chat b"));

    // Esc is a no, and so is a press beside it.
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.asked().is_none() && app.sees("chat b"));
    assert!(!app.sees("delete question"));
    app.deletes_chats(&["b"], &engine);
    let beside = gpui::point(px(1190.), px(790.));
    app.cx.simulate_click(beside, gpui::Modifiers::default());
    app.draws();
    assert!(app.asked().is_none() && app.sees("chat b"));
    // The close-window key closes the question and nothing under it.
    app.deletes_chats(&["b"], &engine);
    app.cx.simulate_keystrokes("secondary-w");
    app.catches_up(&engine);
    assert!(app.asked().is_none() && app.open_now() == "b");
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
    assert!(app.asked().unwrap().contains("in the background"));
    app.plays(701);
    engine.borrow_mut().takes.insert("b".into(), busy());
    app.answers_with("delete yes", &engine);
    assert!(app.asked().unwrap().contains("is working on it"));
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
    let sheet = app.asked().unwrap();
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
    assert!(!app.sees("project Garden") && app.open_now() == "a");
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
fn who_isnt_there_is_told_once_and_no_longer_than_needed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut asks = plain("a", 1);
    app.has(vec![asks.clone(), plain("b", 9)]);
    app.opens("b");
    let seen = app.cx.update(|_, cx| attention::testing::on_paper(cx));
    let store = app.store.downgrade();
    app.cx
        .update(|window, cx| crate::windows::testing::is_open(window, store, cx));
    app.cx.deactivate_window();
    app.cx.run_until_parked();
    let told = || -> Vec<String> {
        let seen = seen.borrow();
        seen.iter()
            .map(|(_, title, body)| format!("{title}: {body}"))
            .collect()
    };

    asks.handover = Some("Sign in, please.".into());
    asks.status = ThreadStatus::Running;
    app.hears_event(Event::ThreadUpdated {
        thread: asks.clone(),
    });
    asks.status = ThreadStatus::WaitingApproval;
    let thread = asks.clone();
    app.hears_event(Event::ThreadUpdated { thread });
    assert_eq!(told(), ["“a” needs you: Sign in, please."]);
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
