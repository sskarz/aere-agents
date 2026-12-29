// Changed for Aere Agents: new here.
//! The strip over a chat, the four choices in its box and the last chats under a new one, in the whole window.

use super::*;
use loft_protocol::{Request, Response, ThreadStatus};
use std::rc::Rc;

/// The project all chats of these tests are in.
fn in_garden(app: &mut Shown) {
    let project = json!({"id": "p", "name": "Garden", "root_path": "/", "created_at_ms": 0});
    app.store.update(app.cx, |store, _| {
        store.workspace.projects = vec![serde_json::from_value(project).unwrap()];
        // (It says yes to everything.)
        store.stand_in = Some(Rc::new(|_| Ok(Response::Ok)));
    });
}

/// The list of the engine knows a chat: begun, idle, and used then.
fn knows(app: &mut Shown, name: &str, at: i64) {
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.retain(|t| t.id != id(name));
        let mut thread = thread(name);
        thread.status = ThreadStatus::Idle;
        (thread.started_at_ms, thread.updated_at_ms) = (Some(1), at);
        store.workspace.threads.push(thread);
        cx.notify();
    });
}

/// A chat that hasn't begun is open.
fn begins(app: &mut Shown) {
    app.store.update(app.cx, |store, cx| {
        let mut blank = thread("new");
        blank.status = ThreadStatus::Idle;
        let Snapshot::Thread { seq, .. } = chat("new", 3) else {
            unreachable!()
        };
        store.workspace.threads.push(blank.clone());
        let state = store.ensure_thread(&id("new"), cx);
        let nothing = Snapshot::Thread {
            seq,
            thread: blank,
            turns: vec![],
            items: vec![],
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        };
        state.update(cx, |state, cx| state.apply_snapshot(nothing, cx));
    });
    app.opens("new");
}

/// A chat with what was said in it, whose list entry says it has begun.
fn has_chat(app: &mut Shown, name: &str, at: i64) {
    app.gets(name, 3);
    knows(app, name, at);
    app.state(name).update(app.cx, |state, _| {
        state.model.as_mut().unwrap().thread.started_at_ms = Some(1);
    });
}

fn shown(cx: &mut TestAppContext) -> Shown<'_> {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    in_garden(&mut app);
    app
}

fn selected(app: &Shown) -> String {
    let store = &app.store;
    store.read_with(app.cx, |store, _| store.selected.clone().unwrap().0)
}

/// What the engine was asked to call something.
fn renamed(app: &mut Shown) -> Vec<(String, String)> {
    app.cx.run_until_parked();
    let sent = built::sent().into_iter();
    sent.filter_map(|request| match request {
        Request::RenameThread { thread_id, title } => Some((thread_id.0, title)),
        _ => None,
    })
    .collect()
}

fn double_clicks(app: &mut Shown, what: &'static str) {
    let position = app.cx.debug_bounds(what).unwrap().center();
    for click_count in 1..=2 {
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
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
    app.draws();
}

#[gpui::test]
fn a_double_click_on_the_name_changes_it(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    has_chat(&mut app, "one", 1);
    app.opens("one");
    assert!(app.sees("named one") && !app.sees("name-field"));
    built::sent();

    double_clicks(&mut app, "named one");
    assert!(app.sees("name-field"));
    app.cx.simulate_input("Tulips");
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(!app.sees("name-field"));
    assert_eq!(renamed(&mut app), [], "Esc keeps nothing");

    double_clicks(&mut app, "named one");
    // All of the old name is picked.
    app.cx.simulate_input("Tulips");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert!(!app.sees("name-field"));
    let want = [("one".to_owned(), "Tulips".to_owned())];
    assert_eq!(renamed(&mut app), want);

    // A press elsewhere keeps it; nothing typed, or nothing changed, is nothing to keep.
    double_clicks(&mut app, "named one");
    app.cx.simulate_input("Roses");
    app.cx
        .simulate_click(gpui::point(px(700.), px(400.)), gpui::Modifiers::default());
    app.draws();
    assert_eq!(renamed(&mut app), [("one".to_owned(), "Roses".to_owned())]);
    double_clicks(&mut app, "named one");
    app.cx.simulate_input(" ");
    app.cx.simulate_keystrokes("enter");
    double_clicks(&mut app, "named one");
    app.cx.simulate_keystrokes("enter");
    assert_eq!(renamed(&mut app), []);
}

#[gpui::test]
fn x_goes_to_the_chat_that_was_open_before(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    for (at, name) in ["one", "two", "three"].into_iter().enumerate() {
        has_chat(&mut app, name, at as i64);
    }
    for name in ["three", "one", "two"] {
        app.opens(name);
    }
    app.clicks("Close");
    assert_eq!(selected(&app), "one");
    app.clicks("Close");
    assert_eq!(selected(&app), "three");
    // Nothing is left of what was open: the one that was used last.
    app.clicks("Close");
    assert_eq!(selected(&app), "two");
}

#[gpui::test]
fn a_new_chat_has_no_name_and_nowhere_to_go(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    assert!(app.sees("New Chat") && !app.sees("named new"));
    assert!(!app.sees("Close"), "it is all there is");
    has_chat(&mut app, "one", 1);
    app.draws();
    app.clicks("Close");
    assert_eq!(selected(&app), "one");
}

#[gpui::test]
fn a_chat_moves_aside_and_back(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    has_chat(&mut app, "one", 1);
    app.opens("one");
    let wide = |app: &mut Shown| {
        let ends = app.cx.debug_bounds("New Chat").unwrap().right();
        f32::from(ends)
    };
    let before = wide(&mut app);
    app.clicks("Move to the side");
    app.draws();
    let aside = wide(&mut app);
    assert!(aside < before - 300., "{aside} {before}");
    app.clicks("Open as a tab");
    app.draws();
    assert_eq!(wide(&mut app), before);
    // Closed another way it is back too.
    app.clicks("Move to the side");
    let view = app.view.clone();
    view.update(app.cx, |view, cx| {
        view.toggle_panel(cx);
        cx.notify();
    });
    app.draws();
    assert!(app.sees("Move to the side"));
}

#[gpui::test]
fn the_last_chats_open_and_take_keys(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    for n in 1..=7 {
        let name = ["c1", "c2", "c3", "c4", "c5", "c6", "c7"][n - 1];
        has_chat(&mut app, name, n as i64);
    }
    app.draws();
    // The five that were used last. (Long ago.)
    for name in ["c7", "c6", "c5", "c4", "c3"] {
        let row: &'static str = format!("recent {name}: Jan 1").leak();
        assert!(
            app.sees(row) || app.sees(row.replace("Jan 1", "Dec 31").leak()),
            "{row}"
        );
    }
    assert!(!app.sees("recent c2: Jan 1") && !app.sees("recent c2: Dec 31"));

    // ↓ from the empty box, and one more.
    app.cx.simulate_keystrokes("down down space");
    app.draws();
    assert_eq!(selected(&app), "c6");

    app.opens("new");
    built::sent();
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert!(app.sees("name-field"));
    app.cx.simulate_input("Tulips");
    app.cx.simulate_keystrokes("enter");
    assert_eq!(renamed(&mut app), [("c7".to_owned(), "Tulips".to_owned())]);
}

/// With something in the box ↓ is the box's.
#[gpui::test]
fn what_is_typed_keeps_the_keys(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_chat(&mut app, "one", 1);
    app.draws();
    app.cx.simulate_input("a");
    app.cx.simulate_keystrokes("down space b");
    app.draws();
    assert_eq!(selected(&app), "new");
    assert_eq!(app.message("new"), "a b");
}

#[gpui::test]
fn each_choice_opens_its_own_list(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    app.store.update(app.cx, |store, cx| {
        let models = json!([
            {"id": "big", "display_name": "Fake Big", "is_default": true, "efforts": ["low", "high"]},
            {"id": "small", "display_name": "Fake Small"},
        ]);
        let harness = loft_protocol::HarnessId("fake".into());
        store.models.insert(harness, serde_json::from_value(models).unwrap());
        cx.notify();
    });
    app.draws();
    assert!(app.sees("choice-agent"));
    app.clicks("choice-model");
    assert!(app.sees("✓ Fake Big") && app.sees("Fake Small"));
    app.clicks("choice-thinking");
    app.draws();
    if !app.sees("High") {
        app.clicks("choice-thinking");
    }
    assert!(
        app.sees("High") && !app.sees("Fake Small"),
        "one list at a time"
    );
    built::sent();
    app.clicks("High");
    assert!(!app.sees("Low"), "a pick closes it");
    let sent = built::sent();
    assert!(
        sent.iter().any(
            |request| matches!(request, Request::SetEffort { effort: Some(e), .. } if e == "high")
        ),
        "{sent:?}"
    );
}
