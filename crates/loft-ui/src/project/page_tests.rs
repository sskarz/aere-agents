// Changed for Aere Agents: new here.
//! What the person does on a project's page, in the whole window: a thread beside the coordinator's chat, the search, the keys of the list, a new
//! thread, the header.

use super::*;
use crate::panel::Tab;
use loft_protocol::{ErrorBody, ErrorCode, Response};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) type Heard = Rc<RefCell<Vec<Request>>>;

pub(super) fn running(id: &str, title: &str, at: i64) -> Thread {
    member(id, title, json!({"status": "running", "updated_at_ms": at}))
}

impl Shown<'_> {
    /// The engine sent the chat of a thread that is listed.
    pub(super) fn has_chat(&mut self, of: &Thread, rows: usize) {
        let mut said = chat(of.id.as_str(), rows);
        let Snapshot::Thread { thread, .. } = &mut said else {
            unreachable!()
        };
        *thread = of.clone();
        self.store.update(self.cx, |store, cx| {
            let state = store.ensure_thread(&of.id, cx);
            state.update(cx, |state, cx| state.apply_snapshot(said, cx));
        });
    }

    /// The project's page, with these threads and their chats.
    pub(super) fn shows_project(&mut self, threads: Vec<Thread>) {
        self.has_project(3, threads.clone());
        for thread in &threads {
            self.has_chat(thread, 3);
        }
        self.opens(COORDINATOR);
        self.types_to_the_coordinator();
        self.plays(1_000);
    }

    /// An engine that answers `answer`, and what it was asked.
    pub(super) fn answers(
        &mut self,
        answer: impl Fn(&Request) -> Option<Result<Response, ErrorBody>> + 'static,
    ) -> Heard {
        let heard = Heard::default();
        let asked = heard.clone();
        self.store.update(self.cx, |store, _| {
            store.stand_in = Some(Rc::new(move |request: &Request| {
                asked.borrow_mut().push(request.clone());
                answer(request)
                    .unwrap_or_else(|| Err(ErrorBody::new(ErrorCode::Unsupported, "not here")))
            }));
        });
        heard
    }

    /// The keyboard is in the coordinator's message box, as it is when a window comes up.
    pub(super) fn types_to_the_coordinator(&mut self) {
        self.view
            .update_in(self.cx, |view, window, cx| view.focus_chat(window, cx));
        self.draws();
    }

    pub(super) fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draws();
    }

    pub(super) fn beside(&self) -> Option<ThreadId> {
        self.store
            .read_with(self.cx, |store, _| store.thread_beside().cloned())
    }

    pub(super) fn active(&self) -> Option<ThreadId> {
        self.store
            .read_with(self.cx, |store, _| store.active_thread().cloned())
    }

    pub(super) fn types_into(&mut self, words: &str) {
        self.cx.simulate_input(words);
        self.draws();
    }

    pub(super) fn double_clicks(&mut self, what: &'static str) {
        let at = self.hovers(what);
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
        for click_count in [1, 2] {
            self.cx.simulate_event(gpui::MouseDownEvent {
                position: at,
                modifiers,
                button,
                click_count,
                first_mouse: false,
            });
            self.cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                modifiers,
                button,
                click_count,
            });
        }
        self.draws();
    }
}

pub(super) fn two() -> Vec<Thread> {
    vec![running("one", "One", 2), running("two", "Two", 1)]
}

#[gpui::test]
fn a_thread_opens_beside_the_chat_and_goes_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.store.update(app.cx, |store, _| {
        store.unread.insert(id("one"));
    });
    let leaves: [fn(&mut Shown); 5] = [
        |app| app.clicks("back-to-the-threads"),
        // (While it works, Esc in its box stops it first.)
        |app| {
            app.ends("one");
            app.keys("escape");
        },
        |app| app.keys("secondary-["),
        |app| app.keys("secondary-w"),
        |app| app.clicks("tab Threads"),
    ];
    for leaves in leaves {
        app.clicks("project thread One");
        assert_eq!(app.beside(), Some(id("one")));
        assert!(app.sees("chat beside") && app.sees("thread beside"));
        assert!(!app.sees("project thread Two"), "it stands over the list");
        // The keyboard is in its message box.
        app.types_into("Hello");
        assert_eq!(app.message("one"), "Hello");
        app.view.update_in(app.cx, |view, window, cx| {
            let composer = view.composer_of(&id("one")).unwrap().clone();
            composer.update(cx, |c, cx| c.set_value("", window, cx));
        });
        app.draws();
        leaves(&mut app);
        assert_eq!(app.beside(), None);
        assert!(!app.sees("chat beside") && app.sees("project thread Two"));
    }
    let is_new = (app.store).read_with(app.cx, |store, _| store.unread.contains(&id("one")));
    assert!(!is_new, "it was seen");
    // Whoever typed there types to the coordinator now.
    app.clicks("project thread One");
    app.keys("escape");
    app.types_into("Go on");
    assert_eq!(app.message(COORDINATOR), "Go on");
}

#[gpui::test]
fn what_the_keys_do_is_for_the_chat_the_person_is_in(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    assert_eq!(app.active(), Some(id(COORDINATOR)));
    app.clicks("project thread One");
    assert_eq!(app.active(), Some(id("one")));
    built::sent();
    app.keys("secondary-.");
    let stops = |sent: Vec<Request>| -> Vec<ThreadId> {
        let stop = |r| match r {
            Request::Interrupt { thread_id, .. } => Some(thread_id),
            _ => None,
        };
        sent.into_iter().filter_map(stop).collect()
    };
    assert_eq!(stops(built::sent()), [id("one")]);

    // A press in the coordinator's chat, and it is that one again.
    let chat = app.cx.debug_bounds("chat beside").unwrap();
    let left = gpui::point(chat.left() - px(200.), px(400.));
    app.cx.simulate_click(left, gpui::Modifiers::default());
    app.draws();
    assert_eq!(app.active(), Some(id(COORDINATOR)));
    app.keys("secondary-.");
    assert_eq!(stops(built::sent()), [id(COORDINATOR)]);
    // Into the thread again.
    app.clicks("thread beside");
    assert_eq!(app.active(), Some(id("one")));
    // Behind another tab nobody is in it.
    app.clicks("tab Context");
    assert!(!app.sees("chat beside"));
    assert_eq!(app.active(), Some(id(COORDINATOR)));
    app.clicks("tab Threads");
    assert!(app.sees("chat beside"), "it waited there");
}

#[gpui::test]
fn a_thread_beside_is_seen_and_only_while_it_shows(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let is_seen = |app: &mut Shown| {
        app.draws();
        app.store
            .read_with(app.cx, |store, _| store.is_seen(&id("one")))
    };
    assert!(!is_seen(&mut app));
    app.clicks("project thread One");
    assert!(is_seen(&mut app));
    app.clicks("tab Context");
    assert!(!is_seen(&mut app));
    app.clicks("tab Threads");
    assert!(is_seen(&mut app));
    // The panel is put away.
    app.keys("alt-secondary-p");
    app.plays(1_000);
    assert!(!is_seen(&mut app));
    app.keys("alt-secondary-p");
    app.plays(1_000);
    assert!(is_seen(&mut app));
    // What came while it was away is seen now that it is back.
    app.clicks("tab Context");
    let is_new = |app: &Shown| {
        app.store
            .read_with(app.cx, |store, _| store.unread.contains(&id("one")))
    };
    app.store.update(app.cx, |store, cx| {
        store.unread.insert(id("one"));
        cx.notify();
    });
    app.draws();
    assert!(is_new(&app));
    app.clicks("tab Threads");
    assert!(!is_new(&app));
    app.gets("plain", 3);
    app.opens("plain");
    assert!(!is_seen(&mut app));
    // Each project's page has its own, and still has it.
    app.opens(COORDINATOR);
    assert!(is_seen(&mut app));
    // One that is gone leaves the list.
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.retain(|t| t.id != id("one"));
        cx.notify();
    });
    app.draws();
    assert!(!app.sees("chat beside") && app.sees("project thread Two"));
}

#[gpui::test]
fn an_agent_that_writes_beside_builds_nothing_of_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    app.writes("one", 1);
    app.built("one");
    built::take(&id("two"), "line");
    app.writes("one", 5);
    let [rows, _] = app.built("one");
    assert!(rows > 0, "its chat is drawn");
    assert_eq!(built::take(&id("two"), "line"), 0, "the list is hidden");
    // Nobody sees it any more.
    app.keys("secondary-[");
    app.built("one");
    app.writes("one", 5);
    assert_eq!(app.built("one"), [0, 0]);
}

#[gpui::test]
fn a_threads_files_come_up_on_its_own_page(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    app.store.update(app.cx, |_, cx| {
        cx.emit(StoreEvent::OpenFile {
            thread_id: id("one"),
            rel_path: "a.md".into(),
        });
    });
    app.draws();
    assert_eq!(app.selected(), Some(id("one")));
    let is_file = app.cx.read(|cx| {
        let tab = app.view.read(cx).panel.read(cx).active_tab(cx);
        matches!(tab, Some(Tab::File(path)) if path == "a.md")
    });
    assert!(is_file, "the file is in front there");
    // Its page has the message box: beside the coordinator is the list.
    app.opens(COORDINATOR);
    assert!(app.sees("chat beside"), "and there it is as it was");
}

#[gpui::test]
fn a_thread_gets_another_name_over_its_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    let renames = || {
        let sent = built::sent().into_iter();
        let names = sent.filter_map(|r| match r {
            Request::RenameThread { title, .. } => Some(title),
            _ => None,
        });
        names.collect::<Vec<_>>()
    };
    built::sent();
    app.double_clicks("thread beside");
    assert!(app.sees("name field"));
    app.waits(100);
    app.types_into("The first");
    app.keys("enter");
    assert!(!app.sees("name field"));
    assert_eq!(renames(), ["The first"]);
    // Esc leaves the name, and only that.
    app.double_clicks("thread beside");
    app.waits(100);
    app.types_into("Another");
    app.keys("escape");
    assert!(!app.sees("name field") && app.sees("chat beside"));
    assert_eq!(renames(), [""; 0]);
}

#[gpui::test]
fn a_search_finds_threads_and_the_keys_open_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let threads = vec![
        running("one", "Paint the shed", 2),
        running("two", "Water the roses", 1),
    ];
    app.shows_project(threads);
    let heard = app.answers(|request| match request {
        Request::SearchThreads { .. } => Some(Ok(Response::SearchHits { hits: vec![] })),
        _ => None,
    });
    app.keys("alt-secondary-f");
    app.types_into("ros");
    assert!(app.sees("project thread Paint the shed"), "a moment later");
    app.waits(1_000);
    app.draws();
    assert!(
        !app.sees("project thread Paint the shed") && app.sees("project thread Water the roses")
    );
    assert!(app.sees("heading Threads · 1 match"));
    let asked = |heard: &Heard| {
        let heard = heard.take().into_iter();
        let searches = heard.filter_map(|r| match r {
            Request::SearchThreads { query, .. } => Some(query),
            _ => None,
        });
        searches.collect::<Vec<_>>()
    };
    assert_eq!(asked(&heard), ["ros"], "asked once, not for each letter");
    app.keys("enter");
    assert_eq!(app.beside(), Some(id("two")));

    // From the thread back into the search, with what was typed ready to be typed over.
    app.keys("alt-secondary-f");
    assert_eq!(app.beside(), None);
    app.types_into("xyz");
    app.waits(1_000);
    app.draws();
    assert!(app.sees("Nothing matches “xyz”."));
    // Esc empties the field, then leaves it for the message box.
    app.keys("escape");
    assert!(app.sees("project thread Paint the shed"));
    app.keys("escape");
    app.types_into("Hello");
    assert_eq!(app.message(COORDINATOR), "Hello");
}

#[gpui::test]
fn the_list_is_gone_through_with_the_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(vec![
        running("one", "One", 3),
        running("two", "Two", 2),
        running("three", "Three", 1),
    ]);
    app.clicks("search threads");
    app.keys("down");
    assert!(app.sees("focus on one"));
    app.keys("down down");
    assert!(app.sees("focus on three") && !app.sees("focus on one"));
    app.keys("down");
    assert!(app.sees("focus on three"), "there is no other");
    app.keys("up");
    assert!(app.sees("focus on two"));
    // What the keys are on stays that, wherever it stands.
    app.hears_of("two", |t| t.status = ThreadStatus::WaitingApproval);
    app.draws();
    assert!(app.sees("focus on two"));
    app.keys("up");
    app.types_into("t");
    let typed = |app: &Shown| {
        app.cx.read(|cx| {
            let view = app.view.read(cx);
            let list = view.panel.read(cx).shown_list().unwrap();
            list.read(cx).search.read(cx).value().to_string()
        })
    };
    assert_eq!(typed(&app), "t", "over the first is the search");
    app.keys("escape");
    assert_eq!(typed(&app), "");
    app.keys("down");
    assert!(app.sees("focus on two"));
    app.keys("secondary-down");
    assert_eq!(app.beside(), Some(id("two")));
    // Return is for its name, over its chat.
    app.keys("secondary-[");
    app.clicks("search threads");
    built::sent();
    app.keys("down enter");
    app.waits(100);
    assert!(app.sees("name field") && app.sees("chat beside"));
    let first = app.beside().unwrap();
    app.types_into("Another");
    app.keys("enter");
    let named = |r: &Request| matches!(r, Request::RenameThread { thread_id, title } if *thread_id == first && title == "Another");
    assert!(built::sent().iter().any(named));
}

#[gpui::test]
fn a_filter_leaves_only_those_threads(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut threads = two();
    threads[1].pull_request = Some(
        serde_json::from_value(json!({
            "number": 7, "url": "https://github.com/a/b/pull/7", "title": "It", "state": "open",
        }))
        .unwrap(),
    );
    app.shows_project(threads);
    app.clicks("filter threads");
    // Everything, New, With a Pull Request.
    app.keys("down down down enter");
    app.leaves_the_list();
    assert!(!app.sees("project thread One") && app.sees("project thread Two"));
    app.hears_of("two", |t| t.pull_request = None);
    app.leaves_the_list();
    assert!(app.sees("No threads match this filter."));
    app.clicks("Clear");
    assert!(app.sees("project thread One") && app.sees("project thread Two"));
}

#[gpui::test]
fn a_page_without_threads_says_how_they_come(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(vec![]);
    assert!(app.sees("Threads the coordinator starts show up here."));
    app.clicks("New thread");
    assert!(app.sees("new thread card"));
}

pub(super) fn created(thread: &str) -> Response {
    let role = json!({"kind": "thread", "number": 5, "started_by": "person"});
    Response::Thread {
        thread: member(thread, "New", json!({"role": role, "harness": "codex"})),
    }
}

#[gpui::test]
fn a_new_thread_starts_beside_what_the_person_does(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let heard = app.answers(|request| match request {
        Request::CreateThread { .. } => Some(Ok(created("new"))),
        Request::SendMessage { .. } => Some(Ok(Response::Ok)),
        _ => None,
    });
    let begins = |heard: &Heard| {
        let heard = heard.take().into_iter();
        let words = heard.filter_map(|r| match r {
            Request::CreateThread { harness, .. } => {
                Some(format!("a thread with {}", harness.as_str()))
            }
            Request::SendMessage {
                thread_id, text, ..
            } => Some(format!("{}: {text}", thread_id.0)),
            _ => None,
        });
        words.collect::<Vec<_>>()
    };
    app.clicks("add to the panel");
    assert!(app.sees("new thread card") && app.sees("project thread One"));
    app.keys("enter");
    assert_eq!(begins(&heard), [""; 0], "there is nothing to do");
    app.clicks("new thread agent");
    app.keys("down down enter");
    app.waits(100);
    app.types_into(" Paint it ");
    app.keys("enter");
    assert_eq!(begins(&heard), ["a thread with codex", "new: Paint it"]);
    assert!(!app.sees("new thread card"));
    assert_eq!(
        (app.selected(), app.beside()),
        (Some(id(COORDINATOR)), None)
    );
    // The keys are the coordinator's again.
    app.types_into("Go on");
    assert_eq!(app.message(COORDINATOR), "Go on");

    // Esc, and what was typed is gone with the card.
    app.clicks("add to the panel");
    app.types_into("Something");
    app.keys("escape");
    assert!(!app.sees("new thread card"));
    app.clicks("add to the panel");
    app.clicks("start thread");
    assert_eq!(begins(&heard), [""; 0]);
    app.clicks("add to the panel");
    assert!(!app.sees("new thread card"), "the button closes it too");
}

/// As the engine has it for a project without one of its own for threads.
#[gpui::test]
fn a_new_thread_starts_with_the_coordinators_agent(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.store.update(app.cx, |store, cx| {
        store.default_harness = HarnessId("opencode".into());
        let mut threads = store.workspace.threads.iter_mut();
        let coordinator = threads.find(|thread| thread.is_coordinator());
        coordinator.expect("the project has one").harness = HarnessId("codex".into());
        cx.notify();
    });
    let heard = app.answers(|request| match request {
        Request::CreateThread { .. } => Some(Ok(created("new"))),
        Request::SendMessage { .. } => Some(Ok(Response::Ok)),
        _ => None,
    });
    app.clicks("add to the panel");
    app.types_into("Paint it");
    app.keys("enter");
    let sent = heard.take();
    let asks = sent.iter().find_map(|request| match request {
        Request::CreateThread { harness, .. } => Some(harness.as_str()),
        _ => None,
    });
    assert_eq!(asks, Some("codex"), "{sent:?}");
}

#[gpui::test]
fn a_thread_that_didnt_start_gives_its_words_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let fails = Rc::new(RefCell::new(true));
    let still = fails.clone();
    let heard = app.answers(move |request| match request {
        Request::CreateThread { .. } => Some(match *still.borrow() {
            true => Err(ErrorBody::new(ErrorCode::Internal, "It didn't start.")),
            false => Ok(created("new")),
        }),
        Request::SendMessage { .. } | Request::SetThreadHarness { .. } => Some(Ok(Response::Ok)),
        _ => None,
    });
    app.clicks("add to the panel");
    app.types_into("Paint it");
    app.keys("enter");
    assert!(app.sees("new thread card"));
    *fails.borrow_mut() = false;
    heard.take();
    app.clicks("start thread");
    let sent = heard.take();
    let is_it = |r: &Request| matches!(r, Request::SendMessage { text, .. } if text == "Paint it");
    assert!(sent.iter().any(is_it), "{sent:?}");
}

#[gpui::test]
fn the_projects_name_has_its_menu_and_is_typed_over(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let has_menu = |app: &Shown| app.cx.read(|cx| app.view.read(cx).page.has_menu());
    let renames = || {
        let sent = built::sent().into_iter();
        let names = sent.filter_map(|r| match r {
            Request::RenameProject { name, .. } => Some(name),
            _ => None,
        });
        names.collect::<Vec<_>>()
    };
    app.clicks("project name");
    assert!(!has_menu(&app), "a second press may come");
    app.waits(400);
    assert!(has_menu(&app));
    app.keys("escape");
    assert!(!has_menu(&app));
    built::sent();
    app.double_clicks("project name");
    app.waits(400);
    assert!(!has_menu(&app) && app.sees("name field"));
    app.types_into("Orchard");
    app.keys("enter");
    assert_eq!(renames(), ["Orchard"]);
    // The keyboard is back in the message box.
    app.types_into("Hello");
    assert_eq!(app.message(COORDINATOR), "Hello");
    app.double_clicks("project name");
    app.waits(100);
    app.types_into("Field");
    app.keys("escape");
    assert!(!app.sees("name field"));
    assert_eq!(renames(), [""; 0]);
}

#[gpui::test]
fn who_waits_for_the_person_is_one_press_away(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    assert!(!app.sees("needs you 1"));
    app.hears_of("two", |t| t.status = ThreadStatus::WaitingApproval);
    app.draws();
    app.clicks("needs you 1");
    assert_eq!(app.beside(), Some(id("two")));
    // Several: the list, with them open to see.
    app.hears_of("one", |t| t.status = ThreadStatus::WaitingApproval);
    app.draws();
    app.clicks("needs you 2");
    assert_eq!(app.beside(), None);
    assert!(app.sees("project thread One") && app.sees("project thread Two"));
    app.clicks("heading Needs you · 2");
    assert!(!app.sees("project thread One"));
    app.clicks("needs you 2");
    assert!(app.sees("project thread One"));
}

#[gpui::test]
fn the_panel_of_a_project_has_two_tabs_that_stay(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    assert!(app.sees("tab Threads") && app.sees("tab Context"));
    assert!(!app.sees("close tab Threads"));
    let is_threads = |app: &Shown| {
        app.cx
            .read(|cx| app.view.read(cx).panel.read(cx).active_tab(cx) == Some(Tab::Threads))
    };
    assert!(is_threads(&app));
    app.clicks("tab Context");
    assert!(!is_threads(&app));
    app.clicks("tab Threads");
    assert!(is_threads(&app));
}

#[gpui::test]
fn the_panel_is_as_wide_as_the_window_allows_until_it_is_dragged(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let wide = |app: &mut Shown| {
        app.plays(1_000);
        let tab = app.cx.debug_bounds("project thread One").unwrap();
        f32::from(tab.size.width).round()
    };
    let resize = |app: &mut Shown, width: f32| {
        app.cx.simulate_resize(size(px(width), px(800.)));
        app.draws();
    };
    let snug = wide(&mut app);
    assert!((410. ..=420.).contains(&snug), "{snug}");
    resize(&mut app, 1_600.);
    let roomy = wide(&mut app);
    assert!((478. ..=488.).contains(&roomy), "{roomy}");
    // Back and forth it loses nothing.
    for _ in 0..3 {
        resize(&mut app, 1_300.);
        assert_eq!(wide(&mut app), snug);
        resize(&mut app, 1_600.);
        assert_eq!(wide(&mut app), roomy);
    }
    // Dragged by its edge.
    let row = app.cx.debug_bounds("project thread One").unwrap();
    let frame = crate::workspace::frame::EDGE;
    let edge = gpui::point(px(1_600. - frame - 488.), row.center().y);
    let button = gpui::MouseButton::Left;
    let to = edge - gpui::point(px(60.), px(0.));
    app.cx
        .simulate_mouse_down(edge, button, gpui::Modifiers::default());
    for at in [edge - gpui::point(px(10.), px(0.)), to] {
        app.cx
            .simulate_mouse_move(at, button, gpui::Modifiers::default());
        app.draws();
    }
    app.cx
        .simulate_mouse_up(to, button, gpui::Modifiers::default());
    app.draws();
    let dragged = wide(&mut app);
    assert!((dragged - roomy - 60.).abs() < 3., "{dragged}");
    let kept = (app.store).read_with(app.cx, |store, _| store.beside.width);
    assert!(
        kept.is_some_and(|kept| (kept - 548.).abs() < 3.),
        "{kept:?}"
    );
    resize(&mut app, 1_300.);
    assert_eq!(wide(&mut app), dragged, "no window changes it now");
    // The chat keeps its column, and the panel comes back with the room.
    resize(&mut app, 1_120.);
    let narrow = wide(&mut app);
    let row = app.cx.debug_bounds("project thread One").unwrap();
    assert!(narrow < dragged - 20., "{narrow}");
    let chat = f32::from(row.left()) - frame - crate::workspace::SIDEBAR_WIDTH;
    assert!((420. ..=440.).contains(&chat), "{chat}");
    resize(&mut app, 1_600.);
    assert_eq!(wide(&mut app), dragged);
}
