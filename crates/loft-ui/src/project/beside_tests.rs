// Changed for Aere Agents: new here.
//! Two chats at once on a project's page: which of them a key, a message or an answer is for, and what comes when one of them goes.

use super::page_tests::{Heard, created, running, two};
use super::*;
use loft_protocol::{Doomed, ErrorBody, ErrorCode, Response};
use std::cell::RefCell;
use std::rc::Rc;

impl Shown<'_> {
    /// A press in the coordinator's chat, on nothing in particular.
    fn clicks_the_chat(&mut self) {
        let beside = self.cx.debug_bounds("chat beside").unwrap();
        let left = gpui::point(beside.left() - px(200.), px(400.));
        self.cx.simulate_click(left, gpui::Modifiers::default());
        self.draws();
    }

    /// The person is done with a thread, and the engine heard it.
    fn resolves(&mut self) -> Vec<(ThreadId, bool)> {
        let sent = built::sent().into_iter();
        let resolved = sent.filter_map(|r| match r {
            Request::SetThreadResolved {
                thread_id,
                resolved,
            } => Some((thread_id, resolved)),
            _ => None,
        });
        resolved.collect()
    }
}

/// What the engine was told, by whom it was for.
fn told(sent: Vec<Request>) -> Vec<(ThreadId, String)> {
    let said = sent.into_iter().filter_map(|r| match r {
        Request::SendMessage {
            thread_id, text, ..
        }
        | Request::Steer {
            thread_id, text, ..
        }
        | Request::Enqueue {
            thread_id, text, ..
        } => Some((thread_id, text)),
        _ => None,
    });
    said.collect()
}

/// No key says yes, wherever the person is.
#[gpui::test]
fn no_key_answers_the_chat_or_the_thread_beside_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.asks("one", "r1");
    app.asks(COORDINATOR, "r2");
    let keys = [
        "enter",
        "secondary-enter",
        "secondary-shift-enter",
        "secondary-shift-backspace",
    ];
    let answers_nothing = |app: &mut Shown, at: &str| {
        app.waits(5_000);
        for keys in keys {
            app.keys(keys);
            let answered = (app.answered("one"), app.answered(COORDINATOR));
            assert_eq!(answered, (0, 0), "{keys} in {at}");
        }
    };
    app.clicks("project thread One");
    answers_nothing(&mut app, "the thread");
    app.clicks_the_chat();
    answers_nothing(&mut app, "the chat");
    app.clicks("back-to-the-threads");
    app.clicks("search threads");
    app.keys("down");
    // One key away from those that open and delete a thread.
    app.waits(5_000);
    for keys in &keys[1..] {
        app.keys(keys);
        assert_eq!(app.answered(COORDINATOR), 0, "{keys} in the list");
    }
}

#[gpui::test]
fn a_message_goes_to_the_chat_it_was_typed_in(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    app.waits(2_000);
    built::sent();
    app.types_into("Hello");
    app.keys("enter");
    assert_eq!(told(built::sent()), [(id("one"), "Hello".to_owned())]);
    // It works: the first Esc stops it, and the next one leaves.
    app.keys("escape");
    assert_eq!(app.beside(), Some(id("one")));
    app.ends("one");
    app.keys("escape");
    app.waits(2_000);
    app.types_into("Go on");
    app.keys("enter");
    assert_eq!(told(built::sent()), [(id(COORDINATOR), "Go on".to_owned())]);
}

#[gpui::test]
fn a_return_pressed_twice_sends_no_draft_of_another_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.answers(|request| match request {
        Request::CreateThread { .. } => Some(Ok(created("new"))),
        Request::SearchThreads { .. } => Some(Ok(Response::SearchHits { hits: vec![] })),
        Request::SendMessage { .. } | Request::SetThreadHarness { .. } => Some(Ok(Response::Ok)),
        _ => None,
    });
    app.types_into("Half a thou");
    app.clicks("add to the panel");
    app.types_into("Paint it");
    built::sent();
    app.keys("enter");
    app.keys("enter");
    assert_eq!(told(built::sent()), [(id("new"), "Paint it".to_owned())]);
    assert_eq!(app.message(COORDINATOR).trim(), "Half a thou");

    // Into a thread from the search, where a message waits as well.
    app.clicks("project thread Two");
    app.waits(2_000);
    app.types_into("Not yet");
    app.keys("alt-secondary-f");
    app.types_into("two");
    app.keys("enter");
    app.keys("enter");
    assert_eq!(app.beside(), Some(id("two")));
    assert_eq!(told(built::sent()), []);
    assert_eq!(app.message("two").trim(), "Not yet");
    // Once there was time to see where the keys are, it is sent.
    app.waits(2_000);
    app.keys("enter");
    assert_eq!(told(built::sent()), [(id("two"), "Not yet".to_owned())]);
}

#[gpui::test]
fn whoever_comes_to_a_page_is_in_its_coordinators_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    assert_eq!(app.active(), Some(id("one")));
    app.gets("plain", 3);
    app.opens("plain");
    app.opens(COORDINATOR);
    assert!(app.sees("chat beside"), "it is still open there");
    assert_eq!(app.active(), Some(id(COORDINATOR)));
}

#[gpui::test]
fn the_keyboard_says_which_chat_the_person_is_in(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    // (Only a window in front says who has the keyboard.)
    app.cx.update(|window, _| window.activate_window());
    app.clicks("project thread One");
    assert_eq!(app.active(), Some(id("one")));
    // Not with a press: as a terminal that closes gives the keys back.
    app.view.update_in(app.cx, |view, window, cx| {
        let composer = view.composer_of(&id(COORDINATOR)).unwrap().clone();
        composer.update(cx, |c, cx| c.focus(window, cx));
    });
    app.draws();
    assert_eq!(app.active(), Some(id(COORDINATOR)));
}

#[gpui::test]
fn who_needs_the_person_gets_the_keys_from_the_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.hears_of("two", |t| t.status = ThreadStatus::WaitingApproval);
    app.draws();
    app.clicks("add to the panel");
    app.types_into("Some");
    app.clicks("needs you 1");
    assert!(!app.sees("new thread card") && app.sees("chat beside"));
    app.types_into("Yes");
    assert_eq!(app.message("two"), "Yes");
    assert_eq!(app.message(COORDINATOR), "");
}

#[gpui::test]
fn the_thread_has_the_keys_while_it_has_the_page(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    app.clicks_the_chat();
    assert_eq!(app.active(), Some(id(COORDINATOR)));
    let is_seen = |app: &Shown, name: &str| {
        let name = id(name);
        app.store.read_with(app.cx, |store, _| store.is_seen(&name))
    };
    assert!(is_seen(&app, COORDINATOR));
    app.clicks("fill the page");
    assert_eq!(app.active(), Some(id("one")));
    app.types_into("Hello");
    assert_eq!(app.message("one"), "Hello");
    assert!(is_seen(&app, "one") && !is_seen(&app, COORDINATOR));
    // What the coordinator says meanwhile is new, until its chat is there again.
    let is_new = |app: &Shown| {
        app.store
            .read_with(app.cx, |store, _| store.unread.contains(&id(COORDINATOR)))
    };
    app.store.update(app.cx, |store, cx| {
        store.unread.insert(id(COORDINATOR));
        cx.notify();
    });
    app.draws();
    assert!(is_new(&app));
    app.clicks("fill the page");
    assert!(!is_new(&app) && is_seen(&app, COORDINATOR));
}

#[gpui::test]
fn a_panel_that_is_put_away_leaves_the_keys_to_the_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let is_whole = |app: &Shown| app.cx.read(|cx| app.view.read(cx).panel.read(cx).maximized);
    app.clicks("project thread One");
    app.clicks("fill the page");
    assert!(is_whole(&app));
    app.keys("alt-secondary-p");
    app.plays(1_000);
    assert!(!is_whole(&app));
    app.types_into("Go on");
    assert_eq!(app.message(COORDINATOR), "Go on");
    app.keys("alt-secondary-p");
    app.plays(1_000);
    assert!(app.sees("chat beside") && !is_whole(&app));
    // And a thread that is deleted.
    app.clicks("thread beside");
    app.clicks_the_chat();
    app.clicks("back-to-the-threads");
    app.clicks("project thread Two");
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.retain(|t| t.id != id("two"));
        cx.notify();
    });
    app.draws();
    app.types_into(" now");
    assert_eq!(app.message(COORDINATOR), "Go on now");
}

#[gpui::test]
fn the_thread_that_was_meant_is_deleted_from_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("search threads");
    app.keys("down");
    // (What becomes of it from there on: `deleting_tests`.)
    let deletes = || {
        let sent = built::sent().into_iter();
        let of = sent.filter_map(|r| match r {
            Request::LookAtDelete {
                what: Doomed::Thread { thread_id },
            } => Some(thread_id),
            _ => None,
        });
        of.collect::<Vec<_>>()
    };
    built::sent();
    // Held down it does nothing.
    let backspace = gpui::Keystroke::parse("backspace").unwrap();
    app.cx.simulate_event(gpui::KeyDownEvent {
        keystroke: backspace,
        is_held: true,
        prefer_character_input: false,
    });
    app.draws();
    assert_eq!(deletes(), []);
    app.keys("backspace");
    assert_eq!(deletes(), [id("one")]);
    // What it was meant for goes just before: not the one that comes in its place.
    if !app.sees("focus on one") {
        app.clicks("search threads");
        app.keys("down");
    }
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.retain(|t| t.id != id("one"));
        cx.notify();
    });
    app.cx.simulate_keystrokes("backspace");
    app.draws();
    assert!(app.sees("focus on two"));
    assert_eq!(deletes(), []);
    app.waits(1_000);
    app.keys("backspace");
    assert_eq!(deletes(), [id("two")], "now it is seen");
}

#[gpui::test]
fn a_thread_that_is_resolved_makes_room_for_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.answers(|request| match request {
        Request::SetThreadResolved { .. } => Some(Ok(Response::Ok)),
        _ => None,
    });
    app.clicks("project thread One");
    built::sent();
    app.clicks("thread-beside-menu");
    // Pin, Copy ID, Rename thread, Show Its Folder, then Resolve thread.
    app.keys("down down down down down enter");
    app.waits(100);
    assert_eq!(app.resolves(), [(id("one"), true)]);
    assert_eq!(app.beside(), None);
    app.types_into("Next");
    assert_eq!(app.message(COORDINATOR), "Next");
    // One that its agent resolves while it is read stays.
    app.clicks("project thread Two");
    app.hears_of("two", |t| {
        let role = json!({"kind": "thread", "number": 2, "started_by": "person", "resolved": true});
        t.role = serde_json::from_value(role).unwrap();
    });
    app.draws();
    assert_eq!(app.beside(), Some(id("two")));
}

#[gpui::test]
fn a_command_typed_beside_is_answered_on_its_own_page(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    app.waits(2_000);
    app.types_into("/diff");
    app.keys("escape");
    app.keys("enter");
    assert_eq!(app.selected(), Some(id("one")));
    let is_diff = app.cx.read(|cx| {
        let tab = app.view.read(cx).panel.read(cx).active_tab(cx);
        tab == Some(crate::panel::Tab::Changes)
    });
    assert!(is_diff);
}

#[gpui::test]
fn what_a_thread_was_told_is_found_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let hit = |thread: &str, from_user: bool| {
        let hit = json!({
            "thread_id": thread, "item_id": "i", "from_user": from_user, "snippet": "the roses", "start": 4, "end": 9,
            "count": 1,
        });
        serde_json::from_value(hit).unwrap()
    };
    let hits: Vec<loft_protocol::SearchHit> = vec![hit("one", true), hit("two", false)];
    app.answers(move |request| match request {
        Request::SearchThreads { query, .. } if query == "roses" => {
            Some(Ok(Response::SearchHits { hits: hits.clone() }))
        }
        Request::SearchThreads { .. } => Some(Ok(Response::SearchHits { hits: vec![] })),
        _ => None,
    });
    app.keys("alt-secondary-f");
    app.types_into("roses");
    app.waits(1_000);
    app.draws();
    assert!(app.sees("project thread One") && !app.sees("project thread Two"));
    // An answer that comes too late is for a search that is over.
    app.keys("escape");
    built::is_on_its_way();
    app.types_into("roses");
    app.waits(1_000);
    built::but_no_more();
    app.types_into(" and");
    app.waits(1_000);
    built::arrives();
    app.cx.run_until_parked();
    app.draws();
    assert!(!app.sees("project thread One"));
}

/// An engine that makes threads but fails to tell them anything while the flag stands.
fn tells_unless(app: &mut Shown, fails: &Rc<RefCell<bool>>) -> Heard {
    let fails = fails.clone();
    app.answers(move |request| match request {
        Request::CreateThread { .. } => Some(Ok(created("new"))),
        Request::SetThreadHarness { .. } => Some(Ok(Response::Ok)),
        Request::SendMessage { .. } => Some(match *fails.borrow() {
            true => Err(ErrorBody::new(ErrorCode::Internal, "It wasn't told.")),
            false => Ok(Response::Ok),
        }),
        _ => None,
    })
}

#[gpui::test]
fn a_thread_that_wasnt_told_is_told_again_and_not_made_twice(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let fails = Rc::new(RefCell::new(true));
    let heard = tells_unless(&mut app, &fails);
    let made = |heard: &Heard| {
        let heard = heard.take();
        let is_new = |r: &&Request| matches!(r, Request::CreateThread { .. });
        (heard.iter().filter(is_new).count(), told(heard.clone()))
    };
    app.clicks("add to the panel");
    app.types_into("Paint it");
    app.keys("enter");
    let words = [(id("new"), "Paint it".to_owned())];
    assert_eq!(made(&heard), (1, words.to_vec()));
    assert!(app.sees("new thread card"));
    *fails.borrow_mut() = false;
    app.clicks("start thread");
    assert_eq!(made(&heard), (0, words.to_vec()));
    // The next one is another.
    app.clicks("add to the panel");
    app.types_into("Paint it");
    app.keys("enter");
    assert_eq!(made(&heard).0, 1);
}

#[gpui::test]
fn the_agent_picked_on_the_card_is_the_one_that_starts(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    // The project's own agent comes, whatever is asked for.
    let heard = tells_unless(&mut app, &Rc::new(RefCell::new(false)));
    let agents = |heard: &Heard| {
        let heard = heard.take().into_iter();
        let agents = heard.filter_map(|r| match r {
            Request::SetThreadHarness { harness, .. } => Some(harness.as_str().to_owned()),
            Request::SendMessage { .. } => Some("told".to_owned()),
            _ => None,
        });
        agents.collect::<Vec<_>>()
    };
    app.clicks("add to the panel");
    app.clicks("new thread agent");
    app.keys("down enter");
    app.waits(100);
    app.types_into("Paint it");
    app.keys("enter");
    assert_eq!(agents(&heard), ["claude", "told"]);
    // Nobody picked one: it is still the one the card says.
    app.clicks("add to the panel");
    app.types_into("Paint it");
    app.keys("enter");
    assert_eq!(agents(&heard), ["claude", "told"]);
}

#[gpui::test]
fn words_that_come_back_lie_over_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    tells_unless(&mut app, &Rc::new(RefCell::new(true)));
    built::is_on_its_way();
    app.clicks("add to the panel");
    app.types_into("Paint it");
    app.keys("enter");
    built::but_no_more();
    app.clicks("tab Context");
    assert!(!app.sees("project thread One"));
    built::arrives();
    app.cx.run_until_parked();
    app.draws();
    assert!(app.sees("new thread card") && app.sees("project thread One"));
}

#[gpui::test]
fn a_press_on_the_open_menus_name_closes_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    let has_menu = |app: &Shown| app.cx.read(|cx| app.view.read(cx).page.has_menu());
    app.clicks("project name");
    app.waits(400);
    assert!(has_menu(&app));
    app.clicks("project name");
    app.waits(1_000);
    assert!(!has_menu(&app));
    app.clicks("project name");
    app.waits(400);
    assert!(has_menu(&app), "and the next one opens it");
}

#[gpui::test]
fn a_press_elsewhere_keeps_the_new_name(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    let renames = || {
        let sent = built::sent().into_iter();
        let names = sent.filter_map(|r| match r {
            Request::RenameThread { title, .. } => Some(title),
            Request::RenameProject { name, .. } => Some(name),
            _ => None,
        });
        names.collect::<Vec<_>>()
    };
    built::sent();
    for (what, name) in [("thread beside", "New"), ("project name", "Orchard")] {
        app.double_clicks(what);
        app.waits(100);
        app.types_into(name);
        app.clicks_the_chat();
        app.waits(500);
        assert_eq!(renames(), [name]);
        assert!(!app.sees("name field"));
    }
}

#[gpui::test]
fn another_projects_page_leaves_this_one_as_it_was_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("heading Working · 2");
    app.leaves_the_list();
    assert!(!app.sees("project thread One"));
    // A chat in between changes nothing.
    app.gets("plain", 3);
    app.opens("plain");
    app.opens(COORDINATOR);
    assert!(!app.sees("project thread One"));
    let mut other = member(
        "other",
        "Coordinator",
        json!({"role": {"kind": "coordinator"}}),
    );
    other.project_id = loft_protocol::ProjectId("q".into());
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.push(other.clone());
        cx.notify();
    });
    app.has_chat(&other, 3);
    app.opens("other");
    app.opens(COORDINATOR);
    assert!(app.sees("project thread One"));
}

#[gpui::test]
fn in_a_narrow_window_the_panel_lies_over_the_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.simulate_resize(size(px(700.), px(800.)));
    app.shows_project(vec![running("one", "One", 1)]);
    app.clicks("project thread One");
    let beside = app.cx.debug_bounds("chat beside").unwrap();
    // As wide as beside the chat, or as much as leaves the message box room to write in.
    assert_eq!(beside.right(), px(700. - crate::workspace::frame::EDGE));
    assert!((342. ..=346.).contains(&f32::from(beside.size.width)));
    app.clicks_the_chat();
    assert_eq!(app.active(), Some(id(COORDINATOR)), "it is there under it");
    app.clicks("back-to-the-threads");
    app.clicks("project thread One");
    app.types_into("Hello");
    assert_eq!(app.message("one"), "Hello");
    app.keys("secondary-[");
    assert!(!app.sees("chat beside") && app.sees("project thread One"));
    // It comes and goes with its key.
    for is_there in [false, true] {
        app.keys("alt-secondary-p");
        app.plays(1_000);
        assert_eq!(app.sees("project thread One"), is_there);
    }
    // No room for both: the chat comes first, and what was asked for has its place.
    app.cx.simulate_resize(size(px(450.), px(800.)));
    app.draws();
    app.keys("alt-secondary-f");
    app.plays(1_000);
    let search = app.cx.debug_bounds("search threads").unwrap();
    assert!(search.size.width > px(340.), "{search:?}");
}

#[gpui::test]
fn a_secret_question_is_not_read_out_in_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(vec![helper(json!({"status": "waiting_approval"}))]);
    app.gets_card(asked(true, None));
    app.draws();
    assert!(app.sees("project thread Fix it"));
    assert!(!app.sees("status Needs you · Which one?"));
    app.gets_card(asked(false, None));
    app.draws();
    assert!(app.sees("status Needs you · Which one?"));
}

/// Its words came up over the menu, when the pointer had not moved since.
#[gpui::test]
fn no_words_come_up_over_a_menu(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_project(vec![running("one", "One", 1)]);
    let says_nothing = |app: &mut Shown| {
        let shown = app.cx.update(crate::project::tip("One"));
        shown.downcast::<gpui_kit::EmptyView>().is_ok()
    };
    assert!(!says_nothing(&mut app));
    let row = app.cx.debug_bounds("project thread One").unwrap().center();
    for up in [false, true] {
        let (button, modifiers) = (gpui::MouseButton::Right, gpui::Modifiers::default());
        match up {
            false => app.cx.simulate_mouse_down(row, button, modifiers),
            true => app.cx.simulate_mouse_up(row, button, modifiers),
        }
        app.draws();
    }
    assert!(says_nothing(&mut app));
}

/// Its folder is on that computer: nothing here can show it.
#[gpui::test]
fn a_copy_on_another_computer_isnt_shown_in_a_file_window(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    // (With Aere Agents' own entries, which the one for the folder stands among.)
    app.has_extras(true);
    let mut threads = two();
    for thread in &mut threads {
        thread.status = loft_protocol::ThreadStatus::Idle;
        thread.workspace = loft_protocol::ThreadWorkspace::Worktree {
            path: "/w".into(),
            branch: "aere/one".into(),
            base: "main".into(),
        };
    }
    app.shows_project(threads);
    app.store
        .update(app.cx, |store, _| store.remote = Some("shed".into()));
    app.clicks("project thread One");
    built::sent();
    app.clicks("thread-beside-menu");
    // (From the end: Delete, More, which opens to the left; in that Copy branch name.)
    app.keys("up up left up up enter");
    let is_pull = |r: &Request| matches!(r, Request::CreatePullRequest { .. });
    assert!(built::sent().iter().any(is_pull));
}

/// The thread's own bar has the ring of what it used, and a press on it opens the card.
#[gpui::test]
fn a_thread_says_what_it_used_in_its_bar(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.shows_project(two());
    app.has_chat(&two()[0], 3);
    app.clicks("project thread One");
    assert!(!app.sees("usage"), "nothing was said");
    let used = json!({
        "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_write_tokens": 0,
        "cost_usd": null, "duration_ms": null,
        "reply": {"total": 1_000, "cache_read": 0, "cache_write": 0, "new_input": 40, "answer": 60,
            "models": []},
    });
    app.state("one").update(app.cx, |state, cx| {
        let turns = &mut state.model.as_mut().unwrap().turns;
        turns.last_mut().unwrap().usage = Some(serde_json::from_value(used).unwrap());
        cx.notify();
    });
    app.draws();
    app.clicks("usage");
    assert!(app.sees("Tokens 1k"));
    app.clicks("back-to-the-threads");
    assert!(!app.sees("usage") && !app.sees("Tokens 1k"));
}

/// "Bring In…" is there while there is something to bring in, and "Close Thread" only closes it.
#[gpui::test]
fn a_threads_menu_brings_in_and_closes(cx: &mut TestAppContext) {
    use loft_protocol::ThreadStatus;
    for (status, has_work, landed, brings) in [
        (ThreadStatus::Idle, true, false, true),
        (ThreadStatus::Idle, false, false, false),
        (ThreadStatus::Idle, true, true, false),
        (ThreadStatus::Running, true, false, false),
    ] {
        let mut app = Shown::new(cx);
        let mut threads = two();
        threads[0].status = status;
        threads[0].landed = landed;
        threads[0].glance.has_work = has_work;
        threads[0].workspace = loft_protocol::ThreadWorkspace::Worktree {
            path: "/w".into(),
            branch: "aere/one".into(),
            base: "main".into(),
        };
        app.shows_project(threads);
        // (So that its folder isn't in the menu.)
        app.store
            .update(app.cx, |store, _| store.remote = Some("shed".into()));
        app.clicks("project thread One");
        built::sent();
        app.clicks("thread-beside-menu");
        if has_work {
            app.keys("down down down down down enter");
        } else {
            app.keys("down down down down enter");
        }
        let is_look = |r: &Request| matches!(r, Request::LookAtMerge { .. });
        assert_eq!(
            built::sent().iter().any(is_look),
            brings,
            "{status:?} {has_work}"
        );
    }
    let mut app = Shown::new(cx);
    app.shows_project(two());
    app.clicks("project thread One");
    built::sent();
    app.clicks("thread-beside-menu");
    app.keys("up up enter");
    app.waits(100);
    assert_eq!(app.beside(), None);
    assert_eq!(app.resolves(), []);
}
