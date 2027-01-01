// Changed for Aere Agents: new here.
//! The keyboard and the command bar in the whole window: the sidebar's rows by the keys, how big the chats are drawn, what the command
//! bar offers, and the menus. A stand-in answers for the engine.

use super::machines::{machine, row};
use super::project::{COORDINATOR, member};
use super::sidebar::plain;
use super::*;
use loft_protocol::{Doomed, Thread};

/// A project with its own chat.
fn page_of(project: &str) -> Thread {
    let more = json!({"project_id": project, "role": {"kind": "coordinator"}});
    member(COORDINATOR, "Coordinator", more)
}

fn marked(app: &mut Shown, rows: &[&'static str]) -> Option<&'static str> {
    let on: Vec<_> = rows.iter().filter(|row| app.sees(row)).collect();
    assert!(on.len() < 2, "{on:?}");
    on.first().map(|row| **row)
}

const ROWS: [&str; 4] = [
    "keys on Garden",
    "keys on new",
    "keys on middle",
    "keys on old",
];

/// ⌃⌘S on a Mac.
fn goes_to_sidebar(app: &mut Shown) {
    let keys = app
        .cx
        .read(|cx| crate::keymap::keys_for("go_to_sidebar", cx));
    app.cx.simulate_keystrokes(&keys.unwrap());
    app.draws();
}

fn garden(app: &mut Shown) -> std::rc::Rc<std::cell::RefCell<super::sidebar::Engine>> {
    let mut threads: Vec<_> = [("old", 1), ("new", 9), ("middle", 5)]
        .map(|(name, at)| plain(name, json!({"used_at_ms": at})))
        .into();
    threads.push(page_of("Garden"));
    app.stands_with(&["Garden"], threads)
}

#[gpui::test]
fn the_sidebar_is_walked_by_the_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("middle");
    app.waits(1_000);
    assert_eq!(marked(&mut app, &ROWS), None);
    // ⌫ in the chat is about no row.
    app.presses_keys("backspace", &engine);
    assert!(app.sees("chat middle"));
    goes_to_sidebar(&mut app);
    assert_eq!(marked(&mut app, &ROWS), Some("keys on middle"));
    app.presses_keys("up", &engine);
    assert_eq!(marked(&mut app, &ROWS), Some("keys on new"));
    app.presses_keys("up up up", &engine);
    assert_eq!(marked(&mut app, &ROWS), Some("keys on Garden"));
    app.presses_keys("down down", &engine);
    assert_eq!(marked(&mut app, &ROWS), Some("keys on middle"));
    assert_eq!(app.open(), "middle", "it only looks");
    // Return renames it in its row, and the keys are on it again.
    app.presses_keys("enter", &engine);
    assert!(app.sees("rename"));
    app.presses_keys("escape", &engine);
    assert!(!app.sees("rename"));
    assert_eq!(marked(&mut app, &ROWS), Some("keys on middle"));
    // Esc goes back to the chat, and what is typed goes there.
    app.presses_keys("escape", &engine);
    assert_eq!(marked(&mut app, &ROWS), None);
    app.cx.simulate_input("hello");
    app.draws();
    assert_eq!(app.message("middle"), "hello");
    // ⌘↓ and Space open.
    for (keys, open) in [("secondary-down", "old"), ("space", "old")] {
        app.opens("middle");
        goes_to_sidebar(&mut app);
        app.presses_keys("down", &engine);
        app.presses_keys(keys, &engine);
        assert_eq!(app.open(), open, "{keys}");
        assert_eq!(marked(&mut app, &ROWS), None, "{keys}");
    }
}

/// The chats that are asked about, or go. (Never at once: Undo brings each back.)
fn to_delete() -> Vec<String> {
    let sent = built::sent()
        .into_iter()
        .filter_map(|request| match request {
            Request::LookAtDelete { what } => Some(what),
            Request::Delete { .. }
            | Request::DeleteThread { .. }
            | Request::RemoveProject { .. } => {
                panic!("{request:?} before anybody looked")
            }
            _ => None,
        });
    let name = |what: Doomed| match what {
        Doomed::Thread { thread_id } => thread_id.to_string(),
        Doomed::Project { project_id } => project_id.to_string(),
        what => format!("{what:?}"),
    };
    sent.map(name).collect()
}

/// The chat is gone, whoever deleted it.
fn goes(app: &mut Shown, name: &str) {
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.retain(|t| t.id != id(name));
        cx.notify();
    });
    app.draws();
}

#[gpui::test]
fn a_chat_is_deleted_from_its_row_and_the_mark_goes_on(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    app.waits(1_000);
    goes_to_sidebar(&mut app);
    app.presses_keys("down", &engine);
    assert_eq!(marked(&mut app, &ROWS), Some("keys on middle"));
    built::sent();
    app.presses_keys("backspace", &engine);
    assert_eq!(to_delete(), ["middle"]);
    // The row goes: the next one has the mark, and the keys are still here.
    goes(&mut app, "middle");
    assert_eq!(marked(&mut app, &ROWS), Some("keys on old"));
    // Held down, it is one press, on X11 too, where nothing says that it is held.
    for _ in 0..80 {
        app.waits(30);
        app.presses_keys("backspace", &engine);
    }
    assert_eq!(to_delete(), [""; 0]);
    app.waits(1_100);
    app.presses_keys("backspace", &engine);
    assert_eq!(to_delete(), ["old"]);
}

/// ⌫ that was meant for a row that just went isn't for the one that came in its place.
#[gpui::test]
fn a_row_that_just_came_under_the_keys_is_left_alone(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    app.waits(1_000);
    goes_to_sidebar(&mut app);
    built::sent();
    app.presses_keys("down", &engine);
    goes(&mut app, "middle");
    assert_eq!(marked(&mut app, &ROWS), Some("keys on old"));
    app.presses_keys("backspace enter", &engine);
    assert_eq!(to_delete(), [""; 0]);
    assert!(!app.sees("rename"));
    // The person moved it there: that one is meant.
    app.waits(1_100);
    app.presses_keys("up down", &engine);
    app.presses_keys("backspace", &engine);
    assert_eq!(to_delete(), ["old"]);
}

/// A name that was ended with a click has nothing to do with the next one.
#[gpui::test]
fn a_rename_elsewhere_doesnt_bring_the_keys_to_the_sidebar(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    app.waits(1_000);
    goes_to_sidebar(&mut app);
    app.presses_keys("enter", &engine);
    assert!(app.sees("rename"));
    app.clicks("message box");
    assert!(!app.sees("rename"));
    assert_eq!(marked(&mut app, &ROWS), None);
    app.view.update_in(app.cx, |view, window, cx| {
        view.start_rename(id("old"), window, cx)
    });
    app.waits(100);
    assert!(app.sees("rename"));
    app.presses_keys("enter", &engine);
    assert!(!app.sees("rename"));
    assert_eq!(marked(&mut app, &ROWS), None);
}

/// The keys never stay in a sidebar that nobody sees, and what comes over the window gives them back.
#[gpui::test]
fn the_keys_leave_a_sidebar_that_goes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    (app.cx).update(|_, cx| cx.set_reduce_motion(true));
    app.opens("new");
    app.waits(1_000);
    goes_to_sidebar(&mut app);
    built::sent();
    app.cx.simulate_keystrokes("secondary-s backspace");
    app.hears_all(&engine);
    app.draws();
    assert!(!app.sees("chat old"));
    assert_eq!(to_delete(), [""; 0]);
    app.cx.simulate_input("hello");
    app.draws();
    assert_eq!(app.message("new"), "hello");
    // The command bar over it, and away again.
    goes_to_sidebar(&mut app);
    app.presses_keys("secondary-k", &engine);
    app.waits(1_000);
    app.presses_keys("escape", &engine);
    app.waits(1_000);
    assert!(app.sees("chat old"));
    assert_eq!(marked(&mut app, &ROWS), Some("keys on new"));
    app.presses_keys("escape", &engine);
    app.waits(1_000);
    assert!(!app.sees("chat old"));
    // Who looks for a chat there keeps it.
    goes_to_sidebar(&mut app);
    app.presses_keys("secondary-shift-f", &engine);
    app.waits(1_000);
    app.cx.simulate_input("old");
    app.waits(1_000);
    assert!(app.sees("chat old") && !app.sees("chat middle"));
}

/// Who goes through the rows presses the next key for them, not for what an agent asks meanwhile.
#[gpui::test]
fn a_question_leaves_the_keys_in_the_sidebar(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    app.waits(1_000);
    goes_to_sidebar(&mut app);
    app.waits(2_000);
    let choices =
        json!([{"label": "Red", "description": ""}, {"label": "Blue", "description": ""}]);
    let which = json!({"questions": [
        {"id": "a", "question": "Which?", "header": "Which", "multi_select": false, "options": choices}
    ]});
    app.asks_for("new", "q", "question", which);
    app.waits(2_000);
    assert!(app.sees("choice 0"));
    assert_eq!(marked(&mut app, &ROWS), Some("keys on new"));
    built::sent();
    app.presses_keys("down", &engine);
    assert_eq!(marked(&mut app, &ROWS), Some("keys on middle"));
    app.presses_keys("enter", &engine);
    assert!(app.sees("rename"));
    app.presses_keys("escape escape", &engine);
    let is_said = |request: &Request| {
        matches!(
            request,
            Request::RespondRequest { .. } | Request::Interrupt { .. }
        )
    };
    assert!(!built::sent().iter().any(is_said));
    // Out of the sidebar they are the question's.
    app.waits(1_000);
    app.presses_keys("1", &engine);
    app.waits(1_000);
    app.presses_keys("enter", &engine);
    assert!(built::sent().iter().any(is_said));
}

/// A sidebar that was away comes out for the keys, and goes in again with them.
#[gpui::test]
fn a_hidden_sidebar_comes_out_for_the_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    app.presses_keys("secondary-s", &engine);
    app.waits(1_000);
    assert!(!app.sees("chat old"));
    goes_to_sidebar(&mut app);
    app.waits(1_000);
    assert!(app.sees("chat old"));
    assert_eq!(marked(&mut app, &ROWS), Some("keys on new"));
    app.presses_keys("escape", &engine);
    app.waits(1_000);
    assert!(!app.sees("chat old"));
}

/// With another machine there, the rows of this one keep the way to what was put away.
#[gpui::test]
fn archived_projects_have_their_row_beside_other_machines(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    app.store.update(app.cx, |store, cx| {
        let mut shed = store.workspace.projects[0].clone();
        (shed.id, shed.name) = (loft_protocol::ProjectId("Shed".into()), "Shed".into());
        shed.is_archived = true;
        store.workspace.projects.push(shed);
        cx.notify();
    });
    app.draws();
    assert!(app.sees("archived projects"));
    let chats = json!([row("over there", json!({}))]);
    app.hears_machines(vec![machine(json!({"chats": chats}))]);
    app.waits(1_000);
    assert!(app.sees("machine Mac mini"));
    assert!(app.sees("archived projects"));
    assert!(app.top_of("archived projects") < app.top_of("machine Mac mini"));
    // The keys go on to the rows there.
    goes_to_sidebar(&mut app);
    app.presses_keys("down down down", &engine);
    assert!(app.sees("keys on over there"));
}

/// ⌘+, ⌘− and ⌘0: the words of the chat, its column and the message box, and one size for all chats.
#[gpui::test]
fn the_chats_get_bigger_and_smaller(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.stands_with(&[], vec![plain("one", json!({})), plain("two", json!({}))]);
    app.opens("one");
    app.waits(1_000);
    let zoom = |app: &mut Shown| app.cx.read(crate::chat_zoom::of);
    let box_height = |app: &mut Shown| {
        let place = app.cx.debug_bounds("message box").unwrap();
        f32::from(place.size.height)
    };
    let normal = box_height(&mut app);
    app.presses_keys("secondary-=", &engine);
    assert!(app.sees("zoom 110 %"));
    assert_eq!(zoom(&mut app), 1.1);
    app.waits(3_000);
    assert!(!app.sees("zoom 110 %"), "the card goes by itself");
    app.presses_keys("secondary-+ secondary-+", &engine);
    assert_eq!(zoom(&mut app), 1.5);
    assert!(app.sees("zoom 150 %"));
    assert!(box_height(&mut app) > normal);
    // Another chat has it too, and it is kept.
    app.opens("two");
    assert!(box_height(&mut app) > normal);
    let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
    let kept = || loft_config::Config::load(&paths).unwrap().ui.chat_zoom;
    assert_eq!(kept(), 1.5);
    app.presses_keys("secondary--", &engine);
    assert_eq!(zoom(&mut app), 1.25);
    app.presses_keys("secondary-0", &engine);
    assert_eq!((zoom(&mut app), kept()), (1., 1.));
    assert_eq!(box_height(&mut app), normal);
}

fn offers(app: &mut Shown, typed: &str) -> Vec<(String, Vec<String>)> {
    let store = app.store.clone();
    app.cx.read(|cx| crate::palette::offers(&store, typed, cx))
}

#[gpui::test]
fn the_command_bar_begins_with_what_is_done_most(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    garden(&mut app);
    app.opens("new");
    let first = offers(&mut app, "");
    let names = |entries: &[&str]| {
        entries
            .iter()
            .map(|it| (*it).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(first[0].0, "Aere");
    assert_eq!(first[0].1, names(&["New chat", "New project…", "Settings"]));
    assert_eq!(first[1].0, "Chats");
    assert_eq!(
        first[1].1.len(),
        3,
        "not the project's own: {:?}",
        first[1].1
    );
    assert_eq!(first.len(), 2);
    // What Aere Agents adds is there with its tools, and not without them, whatever is typed.
    let has = |app: &mut Shown, name: &str| {
        let all = offers(app, name);
        all.iter()
            .any(|(_, names)| names.iter().any(|it| it == name))
    };
    let tools = [
        "Kanban thread board",
        "New pane",
        "Show files",
        "Pin this chat",
    ];
    for tool in tools {
        assert!(!has(&mut app, tool), "{tool}");
    }
    for ours in ["Go to sidebar", "Zoom in", "Archive chat", "New window"] {
        assert!(has(&mut app, ours), "{ours}");
    }
    app.has_extras(true);
    for tool in tools {
        assert!(has(&mut app, tool), "{tool}");
    }
    assert_eq!(offers(&mut app, "")[0].0, "Aere");
}

#[gpui::test]
fn a_project_is_opened_and_deleted_from_the_command_bar(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    let types = |app: &mut Shown, words: &'static str| {
        app.view.update_in(app.cx, |view, window, cx| {
            let store = view.store.clone();
            crate::palette::open(cx.entity(), &store, window, cx);
        });
        app.waits(1_000);
        app.cx.simulate_input(words);
        app.waits(1_000);
        app.presses_keys("enter", &engine);
        app.waits(1_000);
    };
    types(&mut app, "gard");
    assert_eq!(app.open(), COORDINATOR);
    app.opens("new");
    types(&mut app, "open project");
    assert_eq!(app.open(), COORDINATOR);
    built::sent();
    types(&mut app, "delete gard");
    assert_eq!(to_delete(), ["Garden"]);
}

/// Return is for the first row: a command by its name, then a project by its own.
#[gpui::test]
fn a_command_comes_before_a_project_of_a_like_name(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.stands_with(
        &["Asset tracker", "Promo", "Newsletter"],
        vec![plain("one", json!({}))],
    );
    app.opens("one");
    let headings = |app: &mut Shown, typed: &str| -> Vec<String> {
        offers(app, typed)
            .into_iter()
            .take(2)
            .map(|(label, _)| label)
            .collect()
    };
    assert_eq!(headings(&mut app, "new"), ["Aere", "Projects"]);
    let deleted = |app: &mut Shown, typed: &str| {
        let all = offers(app, typed);
        let projects = all.into_iter().find(|(label, _)| label == "Projects");
        projects.map_or(0, |(_, names)| names.len())
    };
    // ("pro" is a project's name here, not the beginning of "project".)
    assert_eq!(deleted(&mut app, "delete pro"), 1);
    assert_eq!(deleted(&mut app, "delete project"), 3);
}

/// ⌘T is the command bar's until a second chat can stand beside the first. The switch in Settings changes that at once.
#[gpui::test]
fn the_keys_and_menus_go_with_the_tools(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = garden(&mut app);
    app.opens("new");
    let has_dialog =
        |app: &mut Shown| (app.cx).update(gpui_kit::component::WindowExt::has_active_dialog);
    let panes = |app: &Shown| app.store.read_with(app.cx, |s, _| s.panes().len());
    app.presses_keys("secondary-t", &engine);
    assert!(has_dialog(&mut app));
    assert_eq!(panes(&app), 1);
    app.presses_keys("escape", &engine);
    app.waits(1_000);
    assert!(!has_dialog(&mut app));
    // A press beside it closes it too, one in it doesn't.
    app.presses_keys("secondary-t", &engine);
    app.waits(1_000);
    let press = |app: &mut Shown, at| {
        let at = gpui_kit::point(at, gpui_kit::px(110.));
        app.cx.simulate_click(at, gpui_kit::Modifiers::default());
        app.waits(1_000);
    };
    let middle = app.cx.update(|window, _| window.viewport_size().width / 2.);
    press(&mut app, middle);
    assert!(has_dialog(&mut app));
    press(&mut app, gpui_kit::px(20.));
    assert!(!has_dialog(&mut app));
    let of_pane = |app: &mut Shown| app.cx.read(|cx| crate::keymap::keys_for("new_pane", cx));
    assert_eq!(of_pane(&mut app), None);
    // The switch in Settings: another process or window may have written it too.
    let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
    let on = loft_config::SettingValue::Bool(true);
    crate::host::write_setting(&paths, &["ui", "extras"], on).unwrap();
    app.cx.update(|_, cx| _ = crate::theme::reload_written(cx));
    app.draws();
    assert!(of_pane(&mut app).is_some());
    built::sent();
    app.presses_keys("secondary-t", &engine);
    app.waits(1_000);
    assert!(!has_dialog(&mut app));
    let is_new = |request: &Request| {
        matches!(
            request,
            Request::CreateChat { .. } | Request::CreateThread { .. }
        )
    };
    assert!(built::sent().iter().any(is_new));

    let words = |extras: bool| -> Vec<String> {
        let menus = crate::workspace::app_menus(extras);
        let named = |item: &gpui_kit::MenuItem| match item {
            gpui_kit::MenuItem::Action { name, .. } => Some(name.to_string()),
            _ => None,
        };
        let items = menus.iter().flat_map(|menu| menu.items.iter());
        items.filter_map(named).collect()
    };
    let (few, all) = (words(false), words(true));
    for name in [
        "New Project…",
        "Go to Sidebar",
        "Actual Size",
        "Zoom In",
        "Zoom Out",
        "Project Panel",
        "Search Threads",
        "Search Chats",
    ] {
        assert!(few.contains(&name.to_owned()), "{name}");
    }
    for name in ["New Pane", "Terminal", "Device", "Toggle Light/Dark"] {
        let name = name.to_owned();
        assert!(!few.contains(&name) && all.contains(&name), "{name}");
    }
}
