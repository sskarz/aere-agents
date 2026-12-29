// Added for Aere Agents.
//! The agent's own earlier chats, as the person opens, searches and changes them. A stand-in answers for the engine.

use super::*;
use loft_protocol::{EarlierChat, EarlierPage, ErrorBody, ErrorCode, HarnessId};
use std::cell::RefCell;
use std::rc::Rc;

/// What the agent keeps, in pages, and what the engine was asked but for the pages.
#[derive(Default)]
struct Engine {
    pages: Vec<Vec<EarlierChat>>,
    fails: Option<ErrorBody>,
    /// Opening or changing one fails.
    refuses: Option<ErrorBody>,
    listed: usize,
    asked: Vec<Request>,
}

type Shared = Rc<RefCell<Engine>>;

fn kept(name: &str, day: i64) -> EarlierChat {
    EarlierChat {
        id: format!("session {name}"),
        title: name.into(),
        folder: Some(format!("/srv/{}", name.to_lowercase())),
        updated_at_ms: Some(day * 86_400_000),
        ..Default::default()
    }
}

/// A chat with Codex is open, which keeps these.
fn with_kept<'a>(cx: &'a mut TestAppContext, pages: Vec<Vec<EarlierChat>>) -> (Shown<'a>, Shared) {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    let engine = Rc::new(RefCell::new(Engine {
        pages,
        ..Default::default()
    }));
    let shared = engine.clone();
    app.store.update(app.cx, |store, _| {
        let project = json!({ "id": "p", "name": "p", "root_path": "/srv/p", "created_at_ms": 0 });
        let project = serde_json::from_value(project).unwrap();
        store.workspace.projects.push(project);
        store.stand_in = Some(Rc::new(move |body| shared.borrow_mut().answers(body)));
    });
    for chat in ["chat", "reopened"] {
        app.gets(chat, 3);
        is_of(&mut app, chat, HarnessId::CODEX);
    }
    app.opens("chat");
    (app, engine)
}

fn is_of(app: &mut Shown, chat: &str, agent: &str) {
    app.store.update(app.cx, |store, cx| {
        let harness = HarnessId(agent.into());
        let threads = &mut store.workspace.threads;
        let thread = threads.iter_mut().find(|t| t.id == id(chat)).unwrap();
        thread.harness = harness.clone();
        store.threads[&id(chat)].update(cx, |state, _| {
            state.model.as_mut().unwrap().thread.harness = harness;
        });
    });
}

impl Engine {
    fn answers(&mut self, body: &Request) -> Result<Response, ErrorBody> {
        match body {
            Request::EarlierChats { harness, after } => {
                if harness.as_str() != HarnessId::CODEX {
                    let page = EarlierPage::default();
                    return Ok(Response::EarlierChats { page });
                }
                self.listed += 1;
                if let Some(why) = &self.fails {
                    return Err(why.clone());
                }
                let page = after.as_ref().map_or(0, |after| after.parse().unwrap());
                let next = (page + 1 < self.pages.len()).then(|| (page + 1).to_string());
                let chats = self.pages.get(page).cloned().unwrap_or_default();
                return Ok(Response::EarlierChats {
                    page: EarlierPage {
                        chats,
                        next,
                        ..Default::default()
                    },
                });
            }
            Request::OpenEarlierChat { .. } => {
                self.asked.push(body.clone());
                if let Some(why) = &self.refuses {
                    return Err(why.clone());
                }
                return Ok(Response::Thread {
                    thread: thread("reopened"),
                });
            }
            Request::RenameEarlierChat { .. } | Request::HideEarlierChat { .. } => {
                self.asked.push(body.clone());
                if let Some(why) = &self.refuses {
                    return Err(why.clone());
                }
            }
            _ => {}
        }
        Ok(Response::Ok)
    }

    fn asked(engine: &Shared) -> Vec<Request> {
        std::mem::take(&mut engine.borrow_mut().asked)
    }
}

fn selected(app: &Shown) -> ThreadId {
    app.store
        .read_with(app.cx, |store, _| store.selected.clone().unwrap())
}

fn right_clicks(app: &mut Shown, what: &'static str) {
    let position = app.cx.debug_bounds(what).unwrap().center();
    let (button, modifiers) = (gpui::MouseButton::Right, gpui::Modifiers::default());
    app.cx
        .simulate_mouse_move(position, None, gpui::Modifiers::default());
    app.cx.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers,
        button,
        click_count: 1,
        first_mouse: false,
    });
    app.cx.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers,
        button,
        click_count: 1,
    });
    app.draws();
}

#[gpui::test]
fn the_newest_stands_first_and_goes_on_here(cx: &mut TestAppContext) {
    let undated = EarlierChat {
        updated_at_ms: None,
        ..kept("Undated", 0)
    };
    let pages = vec![
        vec![undated, kept("Old", 1), kept("New", 3)],
        vec![kept("Middle", 2), kept("Old", 1)],
    ];
    let (mut app, engine) = with_kept(cx, pages);
    assert_eq!(engine.borrow().listed, 0, "nobody opened it");
    app.clicks("earlier chats");
    let top = |app: &mut Shown, chat| app.cx.debug_bounds(chat).unwrap().top();
    assert!(top(&mut app, "New") < top(&mut app, "Old"));
    assert!(top(&mut app, "Old") < top(&mut app, "Undated"));
    assert!(!app.sees("Middle"));

    app.clicks("Show more");
    assert!(!app.sees("Show more"));
    assert!(top(&mut app, "New") < top(&mut app, "Middle"));
    assert!(top(&mut app, "Middle") < top(&mut app, "Old"));

    app.clicks("Middle");
    let asked = Engine::asked(&engine);
    let [Request::OpenEarlierChat { harness, id: chat }] = &asked[..] else {
        panic!("{asked:?}");
    };
    assert_eq!(
        (harness.as_str(), &chat[..]),
        (HarnessId::CODEX, "session Middle")
    );
    assert_eq!(selected(&app), id("reopened"));
    assert!(!app.sees("Middle"), "the list closed");
}

#[gpui::test]
fn typing_searches_all_of_them(cx: &mut TestAppContext) {
    let pages = vec![
        vec![kept("Alpha", 9), kept("Beta", 8)],
        vec![kept("Gamma", 7)],
        vec![kept("Alphabet", 6)],
    ];
    let (mut app, engine) = with_kept(cx, pages);
    app.clicks("earlier chats");
    app.cx.simulate_input("ALPHA");
    app.draws();
    assert!(app.sees("Alpha") && app.sees("Alphabet"));
    assert!(!app.sees("Beta") && !app.sees("Gamma"));
    assert_eq!(engine.borrow().listed, 3, "each page once");

    // The arrow keys go over what is found; Enter takes it.
    app.cx.simulate_keystrokes("down down enter");
    app.draws();
    let asked = Engine::asked(&engine);
    assert!(
        matches!(&asked[..], [Request::OpenEarlierChat { id, .. }] if id == "session Alphabet"),
        "{asked:?}"
    );

    // What was typed is gone the next time, and a folder is found too.
    app.opens("chat");
    app.clicks("earlier chats");
    assert!(app.sees("Alpha") && app.sees("Beta"));
    app.cx.simulate_input("srv/bet");
    app.draws();
    assert!(app.sees("Beta") && !app.sees("Alpha"));
    app.cx.simulate_input("x");
    app.draws();
    assert!(app.sees("No match"));
    app.cx.simulate_keystrokes("enter escape");
    app.draws();
    assert!(!app.sees("No match"), "it closed");
    assert!(Engine::asked(&engine).is_empty(), "nothing was found");
}

#[gpui::test]
fn the_chat_on_the_screen_cant_be_picked(cx: &mut TestAppContext) {
    let here = EarlierChat {
        thread: Some(id("chat")),
        ..kept("Here", 2)
    };
    let (mut app, engine) = with_kept(cx, vec![vec![here, kept("There", 1)]]);
    app.clicks("earlier chats");
    app.clicks("Here");
    assert!(app.sees("Here"));
    // Nor by the keys.
    app.cx.simulate_keystrokes("up up enter");
    app.draws();
    let asked = Engine::asked(&engine);
    assert!(
        matches!(&asked[..], [Request::OpenEarlierChat { id, .. }] if id == "session There"),
        "{asked:?}"
    );
}

#[gpui::test]
fn an_agent_that_doesnt_answer_is_asked_again(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![]]);
    let slow = "Codex didn't answer in time.";
    engine.borrow_mut().fails = Some(ErrorBody::new(ErrorCode::Internal, slow));
    app.clicks("earlier chats");
    assert!(app.sees("Codex didn't answer in time."));
    engine.borrow_mut().fails = None;
    app.clicks("Try again");
    assert!(app.sees("No earlier chats yet."));

    // One that can't say has no clock any more, another agent's still does.
    engine.borrow_mut().fails = Some(ErrorBody::new(ErrorCode::Unsupported, "It doesn't."));
    app.clicks("earlier chats");
    app.clicks("earlier chats");
    assert!(!app.sees("earlier chats"));
    // `/resume` asks it again: it may be a newer one.
    let listed = engine.borrow().listed;
    types_resume(&mut app);
    assert_eq!(engine.borrow().listed, listed + 1);
    assert!(!app.sees("earlier chats"));
    is_of(&mut app, "reopened", HarnessId::CLAUDE);
    app.opens("reopened");
    assert!(app.sees("earlier chats"));
}

#[gpui::test]
fn what_is_there_stays_when_more_cant_be_had(cx: &mut TestAppContext) {
    let pages = vec![vec![kept("One", 3)], vec![kept("Two", 2)]];
    let (mut app, engine) = with_kept(cx, pages);
    app.clicks("earlier chats");
    engine.borrow_mut().fails = Some(ErrorBody::new(ErrorCode::Internal, "It is busy."));
    app.clicks("Show more");
    assert!(app.sees("One") && app.sees("It is busy.") && !app.sees("Show more"));
    engine.borrow_mut().fails = None;
    app.clicks("Try again");
    assert!(app.sees("One") && app.sees("Two") && !app.sees("Try again"));
    assert_eq!(engine.borrow().listed, 3, "the first page isn't had again");
}

#[gpui::test]
fn a_search_ends_though_there_is_always_more(cx: &mut TestAppContext) {
    let pages = (0..60).map(|n| vec![kept(&format!("Chat {n}"), n)]);
    let (mut app, engine) = with_kept(cx, pages.collect());
    app.clicks("earlier chats");
    app.cx.simulate_input("nowhere");
    app.draws();
    // The first page, and so many for each search.
    let listed = engine.borrow().listed;
    assert!((21..=1 + 7 * 20).contains(&listed), "{listed}");
    app.cx.simulate_keystrokes("backspace");
    app.draws();
    assert!(engine.borrow().listed <= listed + 20);
}

/// The person was in another agent's chat by the time it came.
#[gpui::test]
fn a_late_list_isnt_another_agents(cx: &mut TestAppContext) {
    let (mut app, _engine) = with_kept(cx, vec![vec![kept("One", 3)]]);
    is_of(&mut app, "reopened", HarnessId::CLAUDE);
    built::is_on_its_way();
    app.clicks("earlier chats");
    app.opens("reopened");
    built::arrives();
    app.draws();
    assert!(!app.sees("One"), "the list closed with its chat");
    app.opens("chat");
    assert!(!app.sees("One"), "and stays closed");
}

#[gpui::test]
fn one_that_cant_be_changed_is_still_there(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    engine.borrow_mut().refuses = Some(ErrorBody::new(ErrorCode::Internal, "It is busy."));
    app.clicks("earlier chats");
    app.clicks("One");
    assert_eq!(selected(&app), id("chat"));
    assert!(app.sees("One"), "to try it again");
    right_clicks(&mut app, "One");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    app.waits(1_000);
    assert_eq!(Engine::asked(&engine).len(), 2);
    assert!(app.sees("One") && !app.sees("Undo"));
}

#[gpui::test]
fn a_deleted_one_can_be_brought_back(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![kept("One", 2), kept("Two", 1)]]);
    app.clicks("earlier chats");
    for _ in 0..2 {
        right_clicks(&mut app, "One");
        // Delete is the last in its menu.
        app.cx.simulate_keystrokes("up enter");
        app.draws();
        assert!(
            !app.sees("One") && app.sees("Two"),
            "the list is still open"
        );
        let asked = Engine::asked(&engine);
        let [Request::HideEarlierChat { id, hidden, .. }] = &asked[..] else {
            panic!("{asked:?}");
        };
        assert_eq!((&id[..], *hidden), ("session One", true));
        app.waits(1_000);
        app.clicks("Undo");
        let asked = Engine::asked(&engine);
        assert!(
            matches!(&asked[..], [Request::HideEarlierChat { hidden: false, .. }]),
            "{asked:?}"
        );
        app.waits(1_000);
        assert!(!app.sees("Undo"));
        app.clicks("earlier chats");
        assert!(app.sees("One"));
    }
}

#[test]
fn it_is_said_what_becomes_of_the_agents_own_copy() {
    let said = |title, deletes| crate::earlier_chats::said_of(title, "Codex", deletes);
    assert_eq!(
        said("One", true),
        "Deleted “One”. Codex deletes its own copy too."
    );
    assert_eq!(
        said("One", false),
        "Deleted “One”. Codex keeps its own copy."
    );
    assert_eq!(
        said("", true),
        "Deleted the chat. Codex deletes its own copy too."
    );
}

#[gpui::test]
fn undo_is_there_for_eight_seconds(cx: &mut TestAppContext) {
    let (mut app, _engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    app.clicks("earlier chats");
    right_clicks(&mut app, "One");
    app.cx.simulate_keystrokes("up enter");
    app.waits(7_500);
    assert!(app.sees("Undo"));
    app.waits(600);
    app.waits(1_000);
    assert!(!app.sees("Undo"));
}

/// "One" is deleted, and the engine answers only after `ms`.
fn deletes_slowly(app: &mut Shown, ms: u64) {
    app.clicks("earlier chats");
    right_clicks(app, "One");
    built::is_on_its_way();
    app.cx.simulate_keystrokes("up enter");
    app.waits(ms);
    built::arrives();
    app.waits(300);
}

/// The engine's time runs from when it is asked.
#[gpui::test]
fn a_slow_answer_leaves_undo_for_the_rest_of_the_time(cx: &mut TestAppContext) {
    let (mut app, _engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    deletes_slowly(&mut app, 5_000);
    assert!(app.sees("Undo"));
    app.waits(2_000);
    assert!(app.sees("Undo"));
    app.waits(800);
    app.waits(1_000);
    assert!(!app.sees("Undo"), "eight seconds after the press");
}

#[gpui::test]
fn an_answer_after_that_leaves_none(cx: &mut TestAppContext) {
    let (mut app, _engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    deletes_slowly(&mut app, 9_000);
    assert!(!app.sees("One") && !app.sees("Undo"));
}

#[gpui::test]
fn an_undo_that_fails_is_said_with_another_agents_list_too(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    app.clicks("earlier chats");
    right_clicks(&mut app, "One");
    app.cx.simulate_keystrokes("up enter");
    app.waits(1_000);
    is_of(&mut app, "reopened", HarnessId::CLAUDE);
    app.opens("reopened");
    app.clicks("earlier chats");
    app.waits(500);
    let told = app.tells();
    engine.borrow_mut().refuses = Some(ErrorBody::new(ErrorCode::NotFound, "It is too late."));
    app.clicks("Undo");
    app.waits(500);
    assert_eq!(*told.borrow(), ["It is too late."]);
}

#[gpui::test]
fn it_is_renamed_on_a_card(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    let renames = |app: &mut Shown, name: &str| {
        app.clicks("earlier chats");
        right_clicks(app, "One");
        app.cx.simulate_keystrokes("down down enter");
        app.draws();
        app.waits(500);
        app.cx.simulate_input(name);
        app.draws();
        app.clicks("Save");
        app.waits(500);
        Engine::asked(&engine)
    };
    let asked = renames(&mut app, "A better name");
    assert!(
        matches!(&asked[..], [Request::RenameEarlierChat { title, .. }] if title == "A better name"),
        "{asked:?}"
    );
    assert!(renames(&mut app, "  ").is_empty(), "it keeps its name");
}

#[gpui::test]
fn a_projects_chat_can_only_be_opened(cx: &mut TestAppContext) {
    let its = EarlierChat {
        thread: Some(id("reopened")),
        ..kept("Its", 2)
    };
    let (mut app, engine) = with_kept(cx, vec![vec![its]]);
    app.store.update(app.cx, |store, _| {
        let thread = store.workspace.threads.last_mut().unwrap();
        let role = json!({ "kind": "thread", "number": 1, "started_by": "person" });
        thread.role = Some(serde_json::from_value(role).unwrap());
    });
    app.clicks("earlier chats");
    right_clicks(&mut app, "Its");
    // The first is the last.
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    let asked = Engine::asked(&engine);
    assert!(
        matches!(&asked[..], [Request::OpenEarlierChat { .. }]),
        "{asked:?}"
    );
    assert_eq!(selected(&app), id("reopened"));

    // There `/resume` says where its chats are.
    let listed = engine.borrow().listed;
    types_resume(&mut app);
    assert_eq!(engine.borrow().listed, listed);
}

/// An answer that comes when the person has gone on opens nothing.
#[gpui::test]
fn nothing_jumps_to_a_chat_nobody_waits_for(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    app.gets("other", 3);
    app.clicks("earlier chats");
    built::is_on_its_way();
    app.clicks("One");
    assert!(app.sees("One"), "it says that it is opening");
    app.clicks("One");
    assert_eq!(Engine::asked(&engine).len(), 1, "once is enough");
    app.opens("other");
    built::arrives();
    app.draws();
    assert_eq!(selected(&app), id("other"));
}

/// `/resume` in the message box of the chat that is open.
fn types_resume(app: &mut Shown) {
    let within = app.cue().0 + gpui::point(px(-200.), px(40.));
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_input("/resume");
    app.cx.simulate_keystrokes("escape enter");
    app.draws();
}

#[gpui::test]
fn resume_opens_them(cx: &mut TestAppContext) {
    let (mut app, engine) = with_kept(cx, vec![vec![kept("One", 2)]]);
    // Into the message box.
    let within = app.cue().0 + gpui::point(px(-200.), px(40.));
    app.cx.simulate_click(within, gpui::Modifiers::default());
    for (count, typed) in ["/resume", "/resume "].into_iter().enumerate() {
        app.cx.simulate_input(typed);
        app.cx.simulate_keystrokes("escape enter");
        app.draws();
        assert!(app.sees("One"), "{typed}");
        assert_eq!(app.message("chat"), "", "it isn't sent");
        app.cx.simulate_keystrokes("escape");
        app.draws();
        assert!(!app.sees("One"));
        assert_eq!(engine.borrow().listed, count + 1);
    }
}
