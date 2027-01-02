// Changed for Aere Agents: new here.
//! The window's left side as a person uses it: new chats, the lists, renaming, closing and what comes then, the way back, unread marks, and Cue
//! at its foot. A stand-in answers for the engine.

use super::project::{COORDINATOR, HELPER, helper, member};
use super::*;
use aere_cue::{Eyes, Mark};
use gpui::Modifiers;
use loft_protocol::{Event, EventEnvelope, Project, Thread, ThreadStatus};
use std::cell::RefCell;
use std::rc::Rc;

/// The workspace's subscription.
const WORKSPACE: u64 = 77;

/// The engine: it does what it is asked, and says what became of the thread.
#[derive(Default)]
pub(super) struct Engine {
    threads: Vec<Thread>,
    news: Vec<Event>,
    /// Closing would throw something away: it wants to be told twice.
    is_careful: bool,
    /// The next chat isn't opened again.
    is_away: bool,
    made: usize,
}

impl Engine {
    fn change(&mut self, of: &ThreadId, change: impl FnOnce(&mut Thread)) {
        if let Some(thread) = self.threads.iter_mut().find(|t| &t.id == of) {
            change(thread);
            let thread = thread.clone();
            self.news.push(Event::ThreadUpdated { thread });
        }
    }

    fn answers(&mut self, request: &Request) -> Result<Response, ErrorBody> {
        match request {
            Request::UnarchiveThread { .. } if std::mem::take(&mut self.is_away) => {
                return Err(ErrorBody::new(
                    loft_protocol::ErrorCode::Internal,
                    "Not now.",
                ));
            }
            Request::CreateChat { .. } => {
                self.made += 1;
                let name = format!("new {}", self.made);
                let thread = plain(&name, json!({"started_at_ms": null}));
                self.threads.push(thread.clone());
                self.news.push(Event::ThreadUpdated {
                    thread: thread.clone(),
                });
                return Ok(Response::Thread { thread });
            }
            Request::ArchiveThread { force, .. } if self.is_careful && !force => {
                let why = "There is something in it.";
                return Err(ErrorBody::new(loft_protocol::ErrorCode::Conflict, why));
            }
            Request::ArchiveThread { thread_id, .. } => {
                self.change(thread_id, |t| t.status = ThreadStatus::Archived)
            }
            Request::UnarchiveThread { thread_id } => {
                self.change(thread_id, |t| t.status = ThreadStatus::Idle)
            }
            Request::MarkSeen { thread_ids } => {
                for id in thread_ids {
                    self.change(id, |t| t.is_unread = false);
                }
            }
            Request::DeleteThread { thread_id } => {
                self.threads.retain(|t| &t.id != thread_id);
                let thread_id = thread_id.clone();
                self.news.push(Event::ThreadDeleted { thread_id });
            }
            _ => {}
        }
        Ok(Response::Ok)
    }
}

/// A chat outside projects.
pub(super) fn plain(name: &str, more: Value) -> Thread {
    let mut all = json!({"project_id": "chats", "role": null});
    for (key, value) in more.as_object().unwrap() {
        all[key] = value.clone();
    }
    member(name, name, all)
}

impl Shown<'_> {
    /// Projects of these names, and chats: each with when it was used last.
    fn stands(&mut self, projects: &[&str], chats: &[(&str, i64)]) -> Rc<RefCell<Engine>> {
        let threads = (chats.iter()).map(|(name, at)| plain(name, json!({"used_at_ms": at})));
        self.stands_with(projects, threads.collect())
    }

    pub(super) fn stands_with(
        &mut self,
        projects: &[&str],
        threads: Vec<Thread>,
    ) -> Rc<RefCell<Engine>> {
        let engine = Rc::new(RefCell::new(Engine {
            threads: threads.clone(),
            ..Engine::default()
        }));
        let answers = engine.clone();
        self.store.update(self.cx, |store, cx| {
            store.ws_sub = Some(WORKSPACE);
            let answers = move |request: &Request| answers.borrow_mut().answers(request);
            store.stand_in = Some(Rc::new(answers));
            let project = |id: &str, root: &std::path::Path| -> Project {
                let project = json!({"id": id, "name": id, "root_path": root, "created_at_ms": 0});
                serde_json::from_value(project).unwrap()
            };
            let chats = store.daemon_paths().chats_dir();
            let own = projects.iter().map(|name| project(name, "/".as_ref()));
            store.workspace.projects = own.chain([project("chats", &chats)]).collect();
            store.workspace.threads = threads;
            // (What was said in them, for as many as are opened.)
            for thread in store.workspace.threads.clone().into_iter().take(5) {
                let mut said = chat(thread.id.as_str(), 3);
                let state = store.ensure_thread(&thread.id, cx);
                let Snapshot::Thread {
                    thread: of, turns, ..
                } = &mut said
                else {
                    unreachable!()
                };
                *of = thread;
                turns.retain(|turn| turn.status == loft_protocol::TurnStatus::Completed);
                state.update(cx, |state, cx| state.apply_snapshot(said, cx));
            }
            cx.notify();
        });
        self.draws();
        built::sent();
        engine
    }

    /// What the engine has to say since.
    pub(super) fn hears_all(&mut self, engine: &Rc<RefCell<Engine>>) {
        self.cx.run_until_parked();
        loop {
            let news = std::mem::take(&mut engine.borrow_mut().news);
            if news.is_empty() {
                break;
            }
            for event in news {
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
        }
        self.draws();
    }

    pub(super) fn presses_keys(&mut self, keys: &str, engine: &Rc<RefCell<Engine>>) {
        self.cx.simulate_keystrokes(keys);
        self.hears_all(engine);
    }

    /// ⌘W, some time after the last one.
    fn closes(&mut self, engine: &Rc<RefCell<Engine>>) {
        self.waits(200);
        self.presses_keys("secondary-w", engine);
    }

    pub(super) fn open(&self) -> String {
        let open = self.selected();
        open.map(|id| id.to_string()).unwrap_or_default()
    }

    /// From top to bottom.
    pub(crate) fn top_of(&mut self, what: &'static str) -> f32 {
        let bounds = self.cx.debug_bounds(what);
        f32::from(bounds.unwrap_or_else(|| panic!("no {what}")).top())
    }

    fn unread(&self) -> Vec<String> {
        let unread = |s: &AppStore, _: &App| {
            let mut all: Vec<_> = s.unread.iter().map(|id| id.to_string()).collect();
            all.sort();
            all
        };
        self.store.read_with(self.cx, unread)
    }

    /// Until nothing of Cue at the foot goes on any more.
    fn cue_rests(&mut self) -> (aere_cue::Face, String) {
        for _ in 0..200 {
            let (face, goes_on, hint) = self.cue_button();
            if !goes_on {
                return (face, hint);
            }
            self.waits(50);
        }
        panic!("he never rests");
    }

    fn cue_button(&self) -> (aere_cue::Face, bool, String) {
        self.cx.read(|cx| self.view.read(cx).cue_button_shows(cx))
    }
}

#[gpui::test]
fn the_lists_stand_as_in_todays_app(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut threads: Vec<_> = [("old", 1), ("new", 9), ("middle", 5)]
        .map(|(name, at)| plain(name, json!({"used_at_ms": at})))
        .into();
    threads.push(member(
        COORDINATOR,
        "Coordinator",
        json!({"project_id": "Garden", "role": {"kind": "coordinator"}}),
    ));
    app.stands_with(&["Garden", "House"], threads);
    let order = [
        "new chat",
        "project Garden",
        "project House",
        "chat new",
        "chat middle",
        "chat old",
    ];
    let tops = order.map(|what| app.top_of(what));
    assert!(tops.is_sorted(), "{tops:?}");
    // The rows' own measures.
    let step = |a, b| tops[b] - tops[a];
    assert_eq!((step(1, 2), step(3, 4), step(4, 5)), (34., 34., 34.));
    assert_eq!(
        app.cx.debug_bounds("chat new").unwrap().size.height,
        px(32.)
    );
    // Under the open one is a breath more, as today.
    app.opens(COORDINATOR);
    app.waits(1_000);
    assert!(app.sees("options"));
    assert_eq!(app.top_of("project House"), tops[2] + 4.);
    assert_eq!(
        app.cx.debug_bounds("project Garden").unwrap().size.height,
        px(32.)
    );
    assert!(
        !app.sees("project chats"),
        "what they are filed under is no project"
    );
}

#[gpui::test]
fn a_new_chat_is_outside_projects(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&["Garden"], &[("one", 1)]);
    app.opens("one");
    app.presses_keys("secondary-n", &engine);
    assert_eq!(app.open(), "new 1");
    // Nothing is in it: it isn't in the list, and the next new chat is this one.
    assert!(!app.sees("chat new 1"));
    app.clicks("chat one");
    app.clicks("new chat");
    app.hears_all(&engine);
    assert_eq!((app.open(), engine.borrow().made), ("new 1".into(), 1));
}

#[gpui::test]
fn closing_a_chat_deletes_nothing_and_shows_its_neighbour(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let chats = [("a", 1), ("b", 9), ("c", 5), ("not opened", 20)];
    let engine = app.stands(&["Garden"], &chats);
    for name in ["a", "b", "c", "b"] {
        app.opens(name);
    }
    // The one opened after it; at the end the one before it.
    app.closes(&engine);
    assert_eq!(app.open(), "c");
    assert!(!app.sees("chat b") && app.sees("chat a"));
    app.closes(&engine);
    assert_eq!(app.open(), "a");
    let sent = built::sent();
    assert!(
        !sent
            .iter()
            .any(|r| matches!(r, Request::DeleteThread { .. })),
        "{sent:?}"
    );

    // The last one closed comes back first.
    app.presses_keys("secondary-shift-t", &engine);
    assert_eq!(app.open(), "c");
    // One that couldn't be opened is the next one again.
    engine.borrow_mut().is_away = true;
    app.presses_keys("secondary-shift-t", &engine);
    assert_eq!(app.open(), "c");
    app.presses_keys("secondary-shift-t", &engine);
    assert_eq!(app.open(), "b");
    assert!(app.sees("chat b") && app.sees("chat c"));
    app.presses_keys("secondary-shift-t", &engine);
    assert_eq!(app.open(), "b", "nothing is left to open");
}

#[gpui::test]
fn after_the_last_chat_comes_a_new_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&[], &[("only", 1), ("saved", 5)]);
    app.opens("only");
    // Not one from the list, which nobody asked for.
    app.closes(&engine);
    assert_eq!(app.open(), "new 1");
    // One that hasn't begun has nothing to close.
    built::sent();
    app.closes(&engine);
    assert_eq!((app.open().as_str(), engine.borrow().made), ("new 1", 1));
    let sent = built::sent();
    assert!(
        !sent
            .iter()
            .any(|r| matches!(r, Request::ArchiveThread { .. })),
        "{sent:?}"
    );
}

#[gpui::test]
fn a_held_key_closes_one_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&[], &[("a", 1), ("b", 2), ("c", 3)]);
    for name in ["a", "b", "c"] {
        app.opens(name);
    }
    for _ in 0..10 {
        app.presses_keys("secondary-w", &engine);
        app.waits(30);
    }
    assert_eq!(app.open(), "b");
    app.closes(&engine);
    assert_eq!(app.open(), "a");
}

#[gpui::test]
fn what_would_be_lost_is_asked_about_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&[], &[("a", 1), ("b", 9)]);
    engine.borrow_mut().is_careful = true;
    for name in ["a", "b"] {
        app.opens(name);
    }
    let forced = |sent: Vec<Request>| {
        let archived = sent.into_iter().filter_map(|r| match r {
            Request::ArchiveThread { force, .. } => Some(force),
            _ => None,
        });
        archived.collect::<Vec<_>>()
    };
    let asks = |app: &mut Shown| {
        use gpui_kit::component::WindowExt as _;
        app.cx.update(|window, cx| window.has_active_dialog(cx))
    };
    // Esc in the question: nothing is closed.
    app.closes(&engine);
    assert!(asks(&mut app));
    assert_eq!(forced(built::sent()), [false]);
    app.presses_keys("escape", &engine);
    app.waits(500);
    assert!(!asks(&mut app));
    assert_eq!(forced(built::sent()), [false; 0]);
    assert_eq!(app.open(), "b", "it is still there");

    app.closes(&engine);
    assert!(asks(&mut app));
    app.presses_keys("enter", &engine);
    app.waits(500);
    assert_eq!(forced(built::sent()), [false, true]);
    assert_eq!(app.open(), "a");
}

#[gpui::test]
fn a_deleted_chat_makes_room_for_its_neighbour(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let coordinator = member(
        COORDINATOR,
        "Coordinator",
        json!({"project_id": "Garden", "role": {"kind": "coordinator"}}),
    );
    let mut fix = helper(json!({}));
    fix.project_id = coordinator.project_id.clone();
    let [a, b] = ["a", "b"].map(|name| plain(name, json!({})));
    let engine = app.stands_with(&["Garden"], vec![coordinator, fix, a, b]);
    for name in ["a", "b"] {
        app.opens(name);
    }
    // (From here: `deleting_tests`.)
    let gone = |app: &mut Shown, name: &str| {
        let thread_id = id(name);
        let request = Request::DeleteThread { thread_id };
        engine.borrow_mut().answers(&request).unwrap();
        app.hears_all(&engine);
    };
    gone(&mut app, "b");
    assert_eq!(app.open(), "a");
    app.opens(HELPER);
    gone(&mut app, HELPER);
    assert_eq!(app.open(), COORDINATOR);
    app.opens("a");
    gone(&mut app, "a");
    assert_eq!(app.open(), "new 1");
    assert_eq!(engine.borrow().made, 1);
}

#[gpui::test]
fn the_innermost_closes_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let coordinator = member(
        COORDINATOR,
        "Coordinator",
        json!({"project_id": "Garden", "role": {"kind": "coordinator"}}),
    );
    let mut fix = helper(json!({}));
    fix.project_id = coordinator.project_id.clone();
    let threads = vec![coordinator, fix, plain("chat", json!({}))];
    let engine = app.stands_with(&["Garden"], threads);
    let board = |app: &mut Shown| {
        app.store.update(app.cx, |s, cx| {
            s.board_open = true;
            cx.notify();
        });
        app.draws();
    };
    let has_board = |app: &Shown| app.store.read_with(app.cx, |s, _| s.board_open);
    // With no chat there either.
    board(&mut app);
    app.closes(&engine);
    assert!(!has_board(&app));
    app.opens(HELPER);
    board(&mut app);
    app.closes(&engine);
    assert!(!has_board(&app));
    assert_eq!(app.open(), HELPER);
    app.closes(&engine);
    assert_eq!(app.open(), COORDINATOR, "the page of its project");
    app.closes(&engine);
    assert_eq!(app.open(), "new 1", "not a chat nobody asked for");
    let sent = built::sent();
    assert!(
        !sent
            .iter()
            .any(|r| matches!(r, Request::ArchiveThread { .. })),
        "{sent:?}"
    );

    // The way back, from a thread only.
    for keys in ["secondary-[", "escape"] {
        app.opens(HELPER);
        app.presses_keys(keys, &engine);
        assert_eq!(app.open(), COORDINATOR, "{keys}");
        app.presses_keys(keys, &engine);
        assert_eq!(app.open(), COORDINATOR, "{keys} on its page");
    }
}

#[gpui::test]
fn a_menus_last_two_are_close_and_delete(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&[], &[("a", 1), ("b", 9)]);
    app.opens("a");
    let at = app.hovers("chat b");
    let right = gpui::MouseButton::Right;
    app.cx.simulate_mouse_down(at, right, Modifiers::default());
    app.cx.simulate_mouse_up(at, right, Modifiers::default());
    app.draws();
    // What a row says under the pointer doesn't come over its menu.
    app.waits(2_000);
    assert_eq!(built::take(&id("sidebar"), "hint"), 0);
    app.presses_keys("up up enter", &engine);
    assert!(!app.sees("chat b") && app.sees("chat a"));
    assert_eq!(app.open(), "a", "it wasn't the one shown");
    app.hovers("new chat");
    app.waits(2_000);
    assert_eq!(built::take(&id("sidebar"), "hint"), 1);
}

#[gpui::test]
fn a_second_click_renames_in_the_row(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&["Garden"], &[("a", 1)]);
    for (row, is_project) in [("chat a", false), ("project Garden", true)] {
        let twice = |app: &mut Shown| {
            let position = app.hovers(row);
            for click_count in [1, 2] {
                let (button, modifiers) = (gpui::MouseButton::Left, Modifiers::default());
                app.cx.simulate_event(gpui::MouseDownEvent {
                    position,
                    modifiers,
                    button,
                    click_count,
                    first_mouse: false,
                });
                app.cx.simulate_event(gpui::MouseUpEvent {
                    position,
                    modifiers,
                    button,
                    click_count,
                });
            }
            app.waits(500);
        };
        let renamed = |sent: Vec<Request>| {
            sent.into_iter().find_map(|r| match r {
                Request::RenameThread { title, .. } if !is_project => Some(title),
                Request::RenameProject { name, .. } if is_project => Some(name),
                _ => None,
            })
        };
        twice(&mut app);
        assert!(app.sees("rename"), "{row}");
        built::sent();
        app.presses_keys("n e w enter", &engine);
        assert_eq!(renamed(built::sent()).as_deref(), Some("new"), "{row}");
        assert!(!app.sees("rename"));
        // Esc keeps the name.
        twice(&mut app);
        built::sent();
        app.presses_keys("x escape", &engine);
        assert!(!app.sees("rename"));
        assert_eq!(renamed(built::sent()), None, "{row}");
    }
}

#[gpui::test]
fn as_many_rows_are_built_for_many_chats_as_for_some(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let rows = [300, 3_000].map(|count| {
        let names: Vec<_> = (0..count).map(|n| format!("c{n}")).collect();
        let chats: Vec<_> = (names.iter().zip(0i64..))
            .map(|(name, at)| (name.as_str(), at))
            .collect();
        app.stands(&["Garden"], &chats);
        built::take(&id("sidebar"), "row");
        app.draws();
        built::take(&id("sidebar"), "row")
    });
    assert_eq!(rows[0], rows[1]);
}

#[gpui::test]
fn only_the_rows_in_sight_are_built(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let names: Vec<_> = (0..3_000).map(|n| format!("c{n}")).collect();
    let chats: Vec<_> = (names.iter().zip(0i64..))
        .map(|(name, at)| (name.as_str(), at))
        .collect();
    app.stands(&["Garden"], &chats);
    built::take(&id("sidebar"), "row");
    app.draws();
    let rows = built::take(&id("sidebar"), "row");
    assert!((20..100).contains(&rows), "{rows}");
    assert!(app.sees("chat c2999") && !app.sees("chat c0"));
    // The last one can be reached.
    let on = app.cx.debug_bounds("chat c2999").unwrap().center();
    for _ in 0..3 {
        app.cx.simulate_event(gpui::ScrollEvent {
            position: on,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-200_000.))),
            ..Default::default()
        });
        app.draws();
    }
    assert!(app.sees("chat c0") && !app.sees("chat c2999"));
    built::take(&id("sidebar"), "row");
    app.draws();
    let rows = built::take(&id("sidebar"), "row");
    assert!((20..100).contains(&rows), "{rows} at the end");
}

#[gpui::test]
fn what_is_on_the_screen_is_seen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands(&[], &[("a", 1), ("b", 9)]);
    app.opens("a");
    built::sent();
    let seen = |sent: Vec<Request>| {
        let seen = sent.into_iter().filter_map(|r| match r {
            Request::MarkSeen { thread_ids } => Some(thread_ids),
            _ => None,
        });
        seen.flatten().map(|id| id.to_string()).collect::<Vec<_>>()
    };
    for name in ["a", "b"] {
        engine
            .borrow_mut()
            .change(&id(name), |t| t.is_unread = true);
    }
    app.hears_all(&engine);
    // The one that is open is seen at once, the other when it is opened.
    assert_eq!(seen(built::sent()), ["a"]);
    assert_eq!(app.unread(), ["b"]);
    app.clicks("chat b");
    app.hears_all(&engine);
    assert_eq!(seen(built::sent()), ["b"]);
    assert_eq!(app.unread(), [""; 0]);

    // Behind a page it isn't seen, until the page is gone.
    app.store.update(app.cx, |s, cx| {
        s.inbox_open = true;
        cx.notify();
    });
    engine.borrow_mut().change(&id("b"), |t| t.is_unread = true);
    app.hears_all(&engine);
    assert_eq!(
        (seen(built::sent()), app.unread()),
        (vec![], vec!["b".to_owned()])
    );
    app.closes(&engine);
    assert_eq!(seen(built::sent()), ["b"]);
    assert_eq!(app.unread(), [""; 0]);
}

/// More than the engine takes at once.
#[gpui::test]
fn everything_can_be_read_at_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let threads = (0..1_201).map(|n| plain(&format!("c{n}"), json!({"is_unread": true})));
    app.stands_with(&[], threads.collect());
    app.store.update(app.cx, |s, cx| {
        s.note_all_unread(cx);
        s.mark_all_inbox_read(vec![], cx);
    });
    let asked: Vec<_> = (built::sent().into_iter())
        .filter_map(|r| match r {
            Request::MarkSeen { thread_ids } => Some(thread_ids.len()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [500, 500, 201]);
}

#[gpui::test]
fn the_apps_keys_do_what_they_say(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let coordinator = member(
        COORDINATOR,
        "Coordinator",
        json!({"project_id": "Garden", "role": {"kind": "coordinator"}}),
    );
    let mut fix = helper(json!({}));
    fix.project_id = coordinator.project_id.clone();
    let engine = app.stands_with(&["Garden"], vec![coordinator, fix, plain("a", json!({}))]);
    app.opens("a");
    app.presses_keys("secondary-s", &engine);
    app.waits(1_000);
    assert!(!app.sees("chat a"));
    app.presses_keys("secondary-s", &engine);
    app.waits(1_000);
    assert!(app.sees("chat a"));

    // A project's page: its threads beside it away and back, and looked for without ever going away.
    app.opens(COORDINATOR);
    app.waits(1_000);
    assert!(app.sees("project thread Fix it"));
    app.presses_keys("alt-secondary-p", &engine);
    app.waits(1_000);
    assert!(!app.sees("project thread Fix it"));
    for _ in 0..2 {
        app.presses_keys("alt-secondary-f", &engine);
        app.waits(1_000);
        assert!(app.sees("project thread Fix it"));
    }

    // Whoever waits, else a new chat.
    engine
        .borrow_mut()
        .change(&id("a"), |t| t.status = ThreadStatus::WaitingApproval);
    app.hears_all(&engine);
    app.presses_keys("secondary-shift-a", &engine);
    assert_eq!(app.open(), "a");
}

#[gpui::test]
fn cue_shows_what_all_agents_do(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|window, _| window.activate_window());
    let engine = app.stands(&["Garden"], &[("a", 1), ("b", 9)]);
    app.opens("a");
    let (face, hint) = app.cue_rests();
    assert_eq!((face.eyes, face.mark), (Eyes::Open, None));
    assert!(hint.starts_with("Ask an agent ("), "{hint}");

    let becomes = |app: &mut Shown, name: &str, status: ThreadStatus| {
        engine.borrow_mut().change(&id(name), |t| t.status = status);
        app.hears_all(&engine);
    };
    becomes(&mut app, "b", ThreadStatus::Running);
    app.plays(1_000);
    let (face, goes_on, _) = app.cue_button();
    assert_eq!((face.tilt, goes_on), (-2., true));
    // Done, he is happy for a moment, and then nothing goes on any more.
    becomes(&mut app, "b", ThreadStatus::Idle);
    assert_eq!(app.cue_button().0.eyes, Eyes::Happy);
    assert_eq!(app.cue_rests().0.eyes, Eyes::Open);

    becomes(&mut app, "b", ThreadStatus::WaitingApproval);
    assert!(app.sees("b waits"));
    let (face, hint) = app.cue_rests();
    assert_eq!(face.mark, Some(Mark::Bang));
    assert_eq!(hint, "1 waiting for you");
    app.clicks("cue button");
    assert_eq!(app.open(), "b", "to the one that waits");
    becomes(&mut app, "b", ThreadStatus::Idle);
    app.clicks("cue button");
    app.hears_all(&engine);
    assert_eq!(app.open(), "new 1");
}

#[gpui::test]
fn cue_counts_what_runs_on_and_not_a_chat_that_failed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|window, _| window.activate_window());
    let engine = app.stands(&["Garden"], &[("a", 1), ("b", 9)]);
    app.opens("a");
    // What it left running is work, and its end is one.
    let runs_on = |app: &mut Shown, on: Vec<String>| {
        engine.borrow_mut().change(&id("b"), |t| t.waiting_on = on);
        app.hears_all(&engine);
    };
    runs_on(&mut app, vec!["tests".into()]);
    app.plays(1_000);
    assert_eq!(app.cue_button().0.tilt, -2.);
    runs_on(&mut app, vec![]);
    assert_eq!(app.cue_button().0.eyes, Eyes::Happy);
    app.cue_rests();

    // A chat that failed says so itself.
    engine.borrow_mut().change(&id("b"), |t| {
        (t.status, t.waits_for_person) = (ThreadStatus::Error, true)
    });
    app.hears_all(&engine);
    assert!(app.cue_button().2.starts_with("Ask an agent"));
    assert!(!app.sees("b waits"));
}

/// Without a screen reader too: the menu gives the keyboard back to what had it.
#[gpui::test]
fn a_right_click_leaves_the_keyboard_where_it_is(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.stands(&[], &[("a", 2), ("b", 1)]);
    app.opens("a");
    let has_keys = |app: &mut Shown| app.cx.update(|window, cx| window.focused(cx));
    let before = has_keys(&mut app);
    assert!(before.is_some(), "the message box has it");
    let row = app.cx.debug_bounds("chat b").unwrap().center();
    for button in [gpui::MouseButton::Right, gpui::MouseButton::Middle] {
        let none = gpui::Modifiers::default();
        app.cx.simulate_mouse_down(row, button, none);
        app.cx.simulate_mouse_up(row, button, none);
        app.draws();
        app.cx.simulate_keystrokes("escape");
        app.draws();
        assert!(has_keys(&mut app) == before, "{button:?}");
    }
}
