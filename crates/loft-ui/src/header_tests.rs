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
    let field = app.cx.debug_bounds("name-field").unwrap();
    assert!(field.size.width > px(300.), "{field:?}");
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
    // (Without them the panel's button comes with the first page in it, and takes room.)
    app.has_extras(true);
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
    view.update_in(app.cx, |view, window, cx| {
        view.toggle_panel(window, cx);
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
    let field = app.cx.debug_bounds("name-field").unwrap();
    assert!(field.size.width > px(300.), "{field:?}");
    app.cx.simulate_input("Tulips");
    app.cx.simulate_keystrokes("enter");
    assert_eq!(renamed(&mut app), [("c7".to_owned(), "Tulips".to_owned())]);
}

/// Where the last chats weren't under the keys, a name changed there goes back to the message.
#[gpui::test]
fn a_name_changed_with_the_pointer_gives_the_keys_to_the_message(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_chat(&mut app, "one", 1);
    app.draws();
    let view = app.view.clone();
    app.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.renames_in_recent(id("one"), window, cx);
        });
    });
    app.draws();
    app.cx.simulate_input("Tulips");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(renamed(&mut app), [("one".to_owned(), "Tulips".to_owned())]);
    app.cx.simulate_input("a b");
    app.draws();
    assert_eq!(
        (selected(&app), app.message("new")),
        ("new".into(), "a b".into())
    );
}

/// Low windows: what is measured in a frame settles, and no height makes the list come and go.
#[gpui::test]
fn the_last_chats_stay_or_go_at_every_height(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    for n in 1..=5 {
        let name = ["c1", "c2", "c3", "c4", "c5"][n - 1];
        has_chat(&mut app, name, n as i64);
    }
    let rows = |app: &mut Shown| {
        let day =
            |name: &str, day: &str| -> &'static str { format!("recent {name}: {day}").leak() };
        ["c1", "c2", "c3", "c4", "c5"]
            .into_iter()
            .filter(|name| app.sees(day(name, "Jan 1")) || app.sees(day(name, "Dec 31")))
            .count()
    };
    let mut seen = Vec::new();
    for high in (400..=700).step_by(3) {
        app.cx
            .simulate_resize(gpui::size(px(1000.), px(high as f32)));
        for _ in 0..3 {
            app.draws();
        }
        let now = rows(&mut app);
        app.draws();
        assert_eq!(rows(&mut app), now, "at {high}");
        seen.push(now);
    }
    assert!(seen.is_sorted(), "{seen:?}");
    assert_eq!((seen[0], seen[seen.len() - 1]), (0, 5));
}

/// ⏎ picks no mode that nobody pointed at.
#[gpui::test]
fn enter_waits_where_no_choice_is_in_use(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_models(&mut app, 3);
    app.state("new").update(app.cx, |state, cx| {
        state.model.as_mut().unwrap().thread.model = Some("unheard of".into());
        cx.notify();
    });
    app.draws();
    built::sent();
    app.clicks("choice-model");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(asked_for_models(&mut app), []);
    app.cx.simulate_keystrokes("down down enter");
    app.draws();
    assert_eq!(asked_for_models(&mut app), [Some("m1".to_owned())]);
}

/// A ⏎ that is still held when a long list opens picks nothing; ↓ and ⏎ do at once.
#[gpui::test]
fn a_long_list_takes_no_key_meant_for_something_else(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_models(&mut app, 30);
    built::sent();
    app.clicks("choice-model");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert!(app.sees("Model 1"), "it is still open");
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert!(!app.sees("Model 1"));
    assert_eq!(asked_for_models(&mut app), [Some("m1".to_owned())]);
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
    assert!(!app.sees("Fake Small"), "one list at a time");
    assert!(app.sees("High"), "and one press is enough");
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

/// The agent of these chats has so many models.
fn has_models(app: &mut Shown, many: usize) {
    let models: Vec<_> = (0..many)
        .map(|n| json!({"id": format!("m{n}"), "display_name": format!("Model {n}"), "is_default": n == 0}))
        .collect();
    app.store.update(app.cx, |store, cx| {
        let harness = loft_protocol::HarnessId("fake".into());
        let models = serde_json::from_value(json!(models)).unwrap();
        store.models.insert(harness, models);
        cx.notify();
    });
    app.draws();
}

fn asked_for_models(app: &mut Shown) -> Vec<Option<String>> {
    app.cx.run_until_parked();
    let sent = built::sent().into_iter();
    sent.filter_map(|request| match request {
        Request::SetModel { model, .. } => Some(model),
        _ => None,
    })
    .collect()
}

#[gpui::test]
fn a_long_list_is_searched_as_soon_as_it_opens(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_models(&mut app, 30);
    built::sent();
    app.clicks("choice-model");
    app.cx.simulate_input("model 17");
    app.draws();
    assert!(app.sees("Model 17") && !app.sees("Model 18"));
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert!(!app.sees("Model 17"), "a pick closes it");
    assert_eq!(asked_for_models(&mut app), [Some("m17".to_owned())]);
    assert_eq!(app.message("new"), "", "what was typed stayed in the list");

    // The list after it, which has no field, has the keys itself.
    app.clicks("choice-model");
    app.cx.simulate_keystrokes("escape");
    app.draws();
    has_models(&mut app, 3);
    app.clicks("choice-model");
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert_eq!(asked_for_models(&mut app), [Some("m1".to_owned())]);
}

/// The keys stay on their choice when the rows change under them, and ⏎ never updates an agent by itself.
#[gpui::test]
fn the_keys_stay_on_their_choice(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_models(&mut app, 3);
    app.clicks("choice-model");
    app.cx.simulate_keystrokes("down");
    built::sent();
    app.store.update(app.cx, |store, cx| {
        let harness = loft_protocol::HarnessId("fake".into());
        let models = store.models.get_mut(&harness).unwrap();
        let first = json!({"id": "newest", "display_name": "Newest"});
        models.insert(0, serde_json::from_value(first).unwrap());
        cx.notify();
    });
    app.draws();
    app.cx.simulate_keystrokes("enter");
    assert_eq!(asked_for_models(&mut app), [Some("m1".to_owned())]);
}

/// A list speaks of the chat it was opened in.
#[gpui::test]
fn another_chat_closes_the_list(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    has_chat(&mut app, "one", 1);
    has_models(&mut app, 3);
    app.clicks("choice-model");
    assert!(app.sees("Model 2"));
    app.opens("one");
    assert!(!app.sees("Model 2"));
    app.opens("new");
    app.draws();
    assert!(!app.sees("Model 2"), "it doesn't come back by itself");
}

/// A name that comes while the field is open isn't taken back by a field nobody typed in.
#[gpui::test]
fn a_better_name_that_comes_meanwhile_stays(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    has_chat(&mut app, "one", 1);
    app.opens("one");
    double_clicks(&mut app, "named one");
    built::sent();
    app.state("one").update(app.cx, |state, cx| {
        state.model.as_mut().unwrap().thread.title = "Tulips by the wall".into();
        cx.notify();
    });
    app.draws();
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(renamed(&mut app), []);
    // And on with the message.
    app.cx.simulate_input("hello");
    app.draws();
    assert_eq!(app.message("one"), "hello");
}

/// ↩ in a name of the last chats leaves the keys there.
#[gpui::test]
fn the_keys_go_on_in_the_last_chats(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    for (at, name) in ["a", "b"].into_iter().enumerate() {
        has_chat(&mut app, name, at as i64 + 1);
    }
    app.draws();
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert!(app.sees("name-field"));
    app.cx.simulate_keystrokes("escape down space");
    app.draws();
    assert_eq!(selected(&app), "a", "the one under b");
}

/// The keys are on a chat, not on a place in the list.
#[gpui::test]
fn a_chat_that_moves_up_takes_no_keys(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    begins(&mut app);
    for (at, name) in ["a", "b"].into_iter().enumerate() {
        has_chat(&mut app, name, at as i64 + 1);
    }
    app.draws();
    app.cx.simulate_keystrokes("down down");
    app.draws();
    // Something is said in a third one, which comes first now.
    has_chat(&mut app, "c", 9);
    app.draws();
    app.cx.simulate_keystrokes("space");
    app.draws();
    assert_eq!(selected(&app), "a");
}

/// A panel that was open before is as it was when the chat comes back.
#[gpui::test]
fn the_panel_is_as_wide_as_before(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    has_chat(&mut app, "one", 1);
    app.opens("one");
    let view = app.view.clone();
    let width = |app: &mut Shown| app.view.read_with(app.cx, |view, _| view.sides.width.get());
    let is_out = |app: &mut Shown| app.view.read_with(app.cx, |view, _| view.sides.is_out());
    let toggles = |app: &mut Shown| {
        view.update_in(app.cx, |view, window, cx| {
            view.toggle_panel(window, cx);
            cx.notify();
        });
        app.draws();
    };
    let before = width(&mut app);
    // It was closed.
    app.clicks("Move to the side");
    app.draws();
    assert!(width(&mut app) > before);
    app.clicks("Open as a tab");
    app.draws();
    assert!(!is_out(&mut app));
    assert_eq!(width(&mut app), before);
    // (Nobody closed it to be rid of it: an agent may still show something there.)
    let is_shut = |app: &mut Shown| {
        let view = app.view.clone();
        view.read_with(app.cx, |view, _| view.sides.closed_in.contains(&id("one")))
    };
    assert!(!is_shut(&mut app));
    // It was open.
    toggles(&mut app);
    let before = width(&mut app);
    app.clicks("Move to the side");
    app.draws();
    app.clicks("Open as a tab");
    app.draws();
    assert!(is_out(&mut app));
    assert_eq!(width(&mut app), before);
    // Closed another way.
    app.clicks("Move to the side");
    app.draws();
    toggles(&mut app);
    assert!(app.sees("Move to the side"));
    toggles(&mut app);
    assert_eq!(width(&mut app), before);
}

#[gpui::test]
fn it_says_where_an_agent_works_and_a_press_ends_that(cx: &mut TestAppContext) {
    use loft_protocol::OnMachine;
    let mut app = shown(cx);
    has_chat(&mut app, "one", 1);
    app.opens("one");
    let on = |id: &str, name: &str| OnMachine {
        id: id.into(),
        name: name.into(),
    };
    let works_on = |app: &mut Shown, all: Vec<OnMachine>| {
        app.state("one").update(app.cx, |state, cx| {
            state.model.as_mut().unwrap().thread.on_machines = all;
            cx.notify();
        });
        app.draws();
    };
    // What the engine was told to end, once the menu's entry at `keys` was picked.
    let ends = |app: &mut Shown, chip: &'static str, keys: &str| -> Vec<(String, String)> {
        built::sent();
        app.clicks(chip);
        app.plays(1_000);
        let away = gpui::point(px(5.), px(5.));
        (app.cx).simulate_mouse_move(away, None, gpui::Modifiers::default());
        app.cx.simulate_keystrokes(keys);
        app.draws();
        let sent = built::sent().into_iter();
        sent.filter_map(|request| match request {
            Request::StopMachineWork { thread_id, machine } => Some((thread_id.0, machine)),
            _ => None,
        })
        .collect()
    };
    let one = |machine: &str| vec![("one".to_owned(), machine.to_owned())];
    works_on(&mut app, vec![]);
    assert!(!app.sees("Works on Mac mini"));
    works_on(&mut app, vec![on("mini", "Mac mini")]);
    let ended = ends(&mut app, "Works on Mac mini", "down enter");
    assert_eq!(ended, one("mini"));
    works_on(&mut app, vec![on("mini", "Mac mini"), on("air", "Air")]);
    let ended = ends(&mut app, "Works on Mac mini, Air", "down down enter");
    assert_eq!(ended, one("air"));
    works_on(&mut app, vec![]);
    assert!(!app.sees("Works on Mac mini, Air"));
}
