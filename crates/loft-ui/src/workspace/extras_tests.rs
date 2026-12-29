// Changed for Aere Agents: new here.
//! `ui.extras`, in the whole window: off, nothing of what today's app doesn't have shows by itself, and the command bar has all of it;
//! on, it is there.

use super::*;
use loft_client::model::ThreadModel;
use loft_protocol::{HarnessId, Request, ThreadStatus, ThreadWorkspace};
use std::rc::Rc;

/// What shows of a chat's extras, by the names the tests know them by.
const OF_A_CHAT: [&str; 9] = [
    "copy the answer",
    "fork from here",
    "undo changes",
    "changed files",
    "ticks",
    "microphone",
    "place and details",
    "pull request",
    "hdr-panel",
];

/// So much is in the panel unasked.
const IN_THE_PANEL: [&str; 4] = [
    "tab Changes",
    "tab Files",
    "tab Browser",
    "add to the panel",
];

fn shown(cx: &mut TestAppContext) -> Shown<'_> {
    let app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    let project = json!({"id": "p", "name": "Garden", "root_path": "/", "created_at_ms": 0});
    app.store.update(app.cx, |store, _| {
        store.workspace.projects = vec![serde_json::from_value(project).unwrap()];
        store.stand_in = Some(Rc::new(|_| Ok(Response::Ok)));
    });
    app
}

impl Shown<'_> {
    /// The engine sends this chat again, with a change.
    fn is_now(&mut self, name: &str, change: impl FnOnce(&mut ThreadModel)) {
        let mut model = self
            .state(name)
            .read_with(self.cx, |state, _| state.model.clone().unwrap());
        change(&mut model);
        self.store.update(self.cx, |store, cx| {
            let mut threads = store.workspace.threads.iter_mut();
            *threads.find(|t| t.id == id(name)).unwrap() = model.thread.clone();
            cx.notify();
        });
        let snapshot = Snapshot::Thread {
            seq: model.seq + 1,
            thread: model.thread,
            turns: model.turns,
            items: model.items,
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        };
        self.state(name)
            .update(self.cx, |state, cx| state.apply_snapshot(snapshot, cx));
        self.draws();
    }

    /// A chat with all there can be under its answers, open: forty turns, over, in a worktree with a pull request.
    fn has_worked(&mut self, name: &str) {
        self.gets(name, 120);
        self.ends(name);
        let pull = json!({
            "number": 7, "url": "https://example.com/7", "title": "Tulips", "state": "open", "checks": {"passing": 2},
            "refreshed_at_ms": 0,
        });
        let place =
            json!({"kind": "worktree", "path": "/made/up", "branch": "tulips", "base": "main"});
        let file = json!({"path": "src/bed.rs", "added": 3, "removed": 1, "binary": false});
        self.is_now(name, |model| {
            let thread = &mut model.thread;
            (thread.status, thread.started_at_ms) = (ThreadStatus::Idle, Some(1));
            thread.workspace = serde_json::from_value(place).unwrap();
            thread.pull_request = Some(serde_json::from_value(pull).unwrap());
            thread.landed = true;
            for turn in &mut model.turns {
                turn.changes = Some(vec![serde_json::from_value(file.clone()).unwrap()]);
                turn.checkpoint_before = Some("before".into());
            }
        });
        self.opens(name);
        self.draws();
    }

    /// A chat of the project in which nothing was said yet, open.
    fn begins(&mut self) {
        let mut blank = thread("new");
        blank.status = ThreadStatus::Idle;
        self.store.update(self.cx, |store, cx| {
            store.workspace.threads.push(blank.clone());
            let state = store.ensure_thread(&id("new"), cx);
            let nothing = Snapshot::Thread {
                seq: 1,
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
        self.opens("new");
    }

    /// The command bar comes up, this is typed, and Return pressed.
    fn commands(&mut self, words: &str) {
        self.view.update_in(self.cx, |view, window, cx| {
            let store = view.store.clone();
            crate::palette::open_with(cx.entity(), &store, words, window, cx);
        });
        self.draws();
        self.cx.simulate_keystrokes("enter");
        self.draws();
        // (Its fading away is no part of this.)
        self.waits(1_000);
    }

    fn sees_of<const N: usize>(&mut self, all: [&'static str; N]) -> Vec<&'static str> {
        all.into_iter().filter(|what| self.sees(what)).collect()
    }

    fn is_out(&mut self) -> bool {
        self.view.read_with(self.cx, |view, _| view.sides.is_out())
    }

    fn copied(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|it| it.text())
    }

    /// What was asked of the engine since, one word each.
    fn did(&mut self) -> Vec<&'static str> {
        self.cx.run_until_parked();
        let word = |request: Request| match request {
            Request::ForkThread { harness, .. }
                if harness == Some(HarnessId(HarnessId::CODEX.into())) =>
            {
                Some("fork")
            }
            Request::RetryTurn { .. } => Some("retry"),
            Request::RevertTurn { .. } => Some("undo"),
            Request::MergeThread { .. } => Some("merge"),
            Request::CreatePullRequest { .. } => Some("pull request"),
            Request::CleanUpWorktree { .. } => Some("clean up"),
            Request::RestoreBranch { .. } => Some("restore"),
            Request::SetThreadWorkspace { worktree: true, .. } => Some("a worktree"),
            Request::SetThreadWorkspace { .. } => Some("the folder"),
            _ => None,
        };
        built::sent().into_iter().filter_map(word).collect()
    }
}

#[gpui::test]
fn a_chat_shows_nothing_of_it_until_it_is_turned_on(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    assert_eq!(app.sees_of(OF_A_CHAT), [""; 0]);
    assert_eq!(app.sees_of(IN_THE_PANEL), [""; 0]);
    app.has_extras(true);
    app.draws();
    assert_eq!(app.sees_of(OF_A_CHAT), OF_A_CHAT);
    app.clicks("hdr-panel");
    assert_eq!(app.sees_of(IN_THE_PANEL), IN_THE_PANEL);
    // Off again it is as before. What was opened meanwhile stays until it is closed.
    app.has_extras(false);
    app.draws();
    assert_eq!(app.sees_of(OF_A_CHAT), ["hdr-panel"]);
    assert_eq!(app.sees_of(IN_THE_PANEL), ["tab Changes"]);
}

#[gpui::test]
fn the_panel_has_what_was_opened_and_goes_with_the_last_of_it(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    let ways = [
        ("Show files", "tab Files", "close tab Files"),
        ("Show changes", "tab Changes", "close tab Changes"),
        ("Toggle panel", "tab Changes", "close tab Changes"),
        ("Side-chat", "tab Side-chat", "close tab Side-chat"),
        (
            "Files changed by the last answer",
            "tab Changes",
            "close tab Changes",
        ),
    ];
    for (words, tab, close) in ways {
        app.commands(words);
        assert!(app.is_out() && app.sees(tab), "{words}");
        assert_eq!(
            app.sees_of(IN_THE_PANEL).len(),
            usize::from(tab != "tab Side-chat"),
            "{words}"
        );
        app.hovers(tab);
        app.clicks(close);
        assert!(!app.is_out() && !app.sees(tab), "{words}");
        assert!(!app.sees("hdr-panel"), "{words}");
    }
    // The keys do the same.
    for (keys, tab, close) in [
        ("secondary-j", "tab Changes", "close tab Changes"),
        ("secondary-shift-e", "tab Files", "close tab Files"),
    ] {
        app.cx.simulate_keystrokes(keys);
        app.draws();
        assert!(app.sees(tab), "{keys}");
        app.hovers(tab);
        app.clicks(close);
        assert!(!app.is_out(), "{keys}");
    }
}

#[gpui::test]
fn each_chat_has_its_own_panel(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.has_worked("two");
    app.opens("one");
    app.commands("Show files");
    assert!(app.is_out());
    app.opens("two");
    assert!(!app.is_out() && !app.sees("hdr-panel"));
    app.opens("one");
    assert!(app.is_out() && app.sees("tab Files"));
    // Closed with its tab in it: the button in the corner brings it back.
    app.clicks("hdr-panel");
    app.opens("two");
    app.opens("one");
    assert!(!app.is_out());
    app.clicks("hdr-panel");
    assert!(app.is_out() && app.sees("tab Files") && !app.sees("tab Changes"));
}

#[gpui::test]
fn a_chat_that_moves_aside_makes_room_for_a_page(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.clicks("Move to the side");
    let tab = app
        .cx
        .read(|cx| app.view.read(cx).panel.read(cx).active_tab(cx));
    assert!(app.is_out());
    assert_eq!(tab, Some(crate::panel::Tab::Browser));
}

#[gpui::test]
fn the_command_bar_does_what_the_buttons_do(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.did();
    app.commands("Copy the last answer");
    let answer = app.copied().unwrap();
    assert!(answer.starts_with("Answer **40**"), "{answer}");
    app.commands("Copy branch name");
    assert_eq!(app.copied().as_deref(), Some("tulips"));
    app.commands("Copy thread ID");
    assert_eq!(app.copied().as_deref(), Some("one"));
    for (words, did) in [
        ("Fork with Codex", "fork"),
        ("Merge into main", "merge"),
        ("Create pull request", "pull request"),
        ("Clean up worktree", "clean up"),
    ] {
        app.commands(words);
        assert_eq!(app.did(), [did], "{words}");
    }
    // It asks first, as the button does.
    app.commands("Undo the last answer's changes");
    assert_eq!(app.did(), [""; 0]);
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(app.did(), ["undo"]);
    app.waits(1_000);

    assert!(app.top("one") > 60);
    app.commands("Go to: Question 0");
    assert_eq!(app.top("one"), 0);

    app.commands("Show details");
    assert!(app.sees("details"));
    // With no speech model yet it leads to Settings.
    let windows = |app: &mut Shown| app.cx.update(|_, cx| cx.windows().len());
    let before = windows(&mut app);
    app.commands("Dictate");
    assert_eq!(windows(&mut app), before + 1);
}

#[gpui::test]
fn only_a_message_that_never_got_there_has_a_retry_under_it(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    let fails = |app: &mut Shown, did_nothing: bool| {
        app.is_now("one", |model| {
            let turn = model.turns.last_mut().unwrap();
            turn.status = loft_protocol::TurnStatus::Failed;
            let turn = turn.id.clone();
            model.items.retain(|item| {
                let is_said = matches!(item.body, ItemBody::UserMessage { .. });
                is_said || !did_nothing || item.turn_id.as_ref() != Some(&turn)
            });
        });
    };
    fails(&mut app, false);
    assert!(!app.sees("Retry"));
    app.did();
    app.commands("Retry the last message");
    assert_eq!(app.did(), ["retry"]);
    fails(&mut app, true);
    app.clicks("Retry");
    assert_eq!(app.did(), ["retry"]);
}

#[gpui::test]
fn a_new_chat_says_where_it_works_once_that_was_asked_for(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.begins();
    assert!(app.sees("place folder") && !app.sees("place workspace"));
    app.did();
    app.commands("Work in a new worktree");
    assert_eq!(app.did(), ["a worktree"]);
    assert!(app.sees("place workspace"));
    app.commands("Work in the project's folder");
    assert_eq!(app.did(), ["the folder"]);
    app.commands("Choose the branch it starts from");
    assert_eq!(app.did(), ["a worktree"]);
    app.is_now("new", |model| {
        model.thread.workspace = ThreadWorkspace::NewWorktree { base: None };
    });
    assert!(app.sees("place workspace") && app.sees("branches"));
    // It is for that chat alone.
    app.has_extras(true);
    assert!(app.sees("place workspace"));
}

#[gpui::test]
fn chats_are_pinned_and_picked_from_the_command_bar(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    let plain = |(at, name): (usize, &str)| {
        let more = json!({"project_id": "chats", "role": null, "used_at_ms": at});
        super::project::member(name, name, more)
    };
    let chats = ["one", "two", "three"].into_iter().enumerate();
    app.stands_with(&["Garden"], chats.map(plain).collect());
    app.opens("one");
    app.commands("Pin this chat");
    let pinned = |app: &Shown| app.store.read_with(app.cx, |s, _| s.pinned_threads.clone());
    assert_eq!(pinned(&app), [id("one")]);
    app.commands("Unpin this chat");
    assert_eq!(pinned(&app), []);
    app.commands("Pin project Garden");
    let projects = app.store.read_with(app.cx, |s, _| s.pinned_projects.len());
    assert_eq!(projects, 1);

    let picked = |app: &Shown| app.view.read_with(app.cx, |view, _| view.picked());
    let shift = |app: &mut Shown, row: &'static str| {
        let at = app.cx.debug_bounds(row).unwrap().center();
        app.cx.simulate_click(at, gpui::Modifiers::shift());
        app.draws();
    };
    // Held, Shift means nothing here.
    shift(&mut app, "chat two");
    assert_eq!((picked(&app), selected(&app)), (0, "two".to_owned()));
    app.commands("Select several chats");
    assert_eq!(picked(&app), 1);
    app.clicks("chat three");
    assert_eq!((picked(&app), selected(&app)), (2, "two".to_owned()));
    app.clicks("chat three");
    assert_eq!(picked(&app), 1);
    app.clicks("chat three");
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert_eq!(picked(&app), 0);
    app.clicks("chat one");
    assert_eq!((picked(&app), selected(&app)), (0, "one".to_owned()));

    app.has_extras(true);
    shift(&mut app, "chat two");
    assert!(picked(&app) >= 2);
}

fn selected(app: &Shown) -> String {
    let store = &app.store;
    store.read_with(app.cx, |store, _| store.selected.clone().unwrap().0)
}

#[gpui::test]
fn a_chat_opens_in_a_pane_from_the_command_bar(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.has_worked("two");
    let panes = |app: &Shown| app.store.read_with(app.cx, |s, _| s.panes());
    assert_eq!(panes(&app), [id("two")]);
    app.commands("Open in new pane");
    assert_eq!(panes(&app), [id("two"), id("one")]);
}
