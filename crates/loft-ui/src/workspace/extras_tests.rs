// Changed for Aere Agents: new here.
//! `ui.extras`, in the whole window: off, nothing of what today's app doesn't have is there, on the pages, in the command bar, in the
//! menus or among the keys; on, it is.

use super::*;
use loft_client::model::ThreadModel;
use loft_protocol::{HarnessId, Request, ThreadStatus, ThreadWorkspace};
use std::rc::Rc;

/// What shows of a chat's extras, by the names the tests know them by.
const OF_A_CHAT: [&str; 10] = [
    "worktree-clean-up",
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
        store.stand_in = Some(Rc::new(|request| {
            let look = loft_protocol::MergeLook {
                branch: "tulips".into(),
                base: "main".into(),
                commits: 2,
                ..Default::default()
            };
            Ok(match request {
                Request::LookAtMerge { .. } => Response::Merge { look },
                _ => Response::Ok,
            })
        }));
    });
    app
}

impl Shown<'_> {
    /// The engine sends this chat again, with a change.
    pub(super) fn is_now(&mut self, name: &str, change: impl FnOnce(&mut ThreadModel)) {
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
        self.just_commands(words);
        // (Its fading away is no part of this.)
        self.waits(1_000);
    }

    /// (The tools are in it while they are on; here they are for as long as it takes to open it.)
    fn just_commands(&mut self, words: &str) {
        let was_on = self.cx.read(crate::theme::extras);
        (self.cx).update(|_, cx| crate::theme::set_extras(true, cx));
        self.view.update_in(self.cx, |view, window, cx| {
            let store = view.store.clone();
            crate::palette::open_with(cx.entity(), &store, words, window, cx);
        });
        (self.cx).update(|_, cx| crate::theme::set_extras(was_on, cx));
        self.draws();
        self.cx.simulate_keystrokes("enter");
        self.draws();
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

/// Its clock looked like the one of earlier chats.
#[gpui::test]
fn automations_are_in_the_command_bar(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.gets("one", 3);
    app.opens("one");
    let is_open = |app: &Shown| {
        app.store
            .read_with(app.cx, |store, _| store.automations_open)
    };
    assert!(!app.sees("sidebar-automations"));
    app.commands("Automations");
    assert!(is_open(&app));
    app.opens("one");
    assert!(!is_open(&app));
    app.has_extras(true);
    assert!(app.sees("sidebar-automations"));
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
        // (Undo goes by that word too, but doesn't come first.)
        ("changes", "tab Changes", "close tab Changes"),
        (
            "Files changed by the last answer",
            "tab Changes",
            "close tab Changes",
        ),
    ];
    for (words, tab, close) in ways {
        app.commands(words);
        assert!(app.is_out() && app.sees(tab), "{words}");
        let others = app.sees_of(IN_THE_PANEL);
        assert!(others.iter().all(|other| *other == tab), "{words}");
        app.hovers(tab);
        app.clicks(close);
        assert!(!app.is_out() && !app.sees(tab), "{words}");
        assert!(!app.sees("hdr-panel"), "{words}");
    }
    // Those that are called what they show. (Not a terminal: it would start a shell.)
    use crate::panel::Tab;
    for (words, kind) in [
        ("Show browser", Tab::Browser),
        ("New browser tab", Tab::Browser),
        ("Show device", Tab::Device),
        ("New device tab", Tab::Device),
    ] {
        app.commands(words);
        let panel = app.view.read_with(app.cx, |view, _| view.panel.clone());
        let tab = app.cx.read(|cx| panel.read(cx).active_tab(cx));
        assert!(app.is_out() && tab == Some(kind), "{words}");
        panel.update(app.cx, |panel, cx| panel.close_shown(cx));
        app.draws();
        assert!(!app.is_out() && !app.sees("hdr-panel"), "{words}");
    }
    // The keys do the same. (Those of files are a tool's: they come with the others.)
    app.cx.simulate_keystrokes("secondary-shift-e");
    app.draws();
    assert!(!app.is_out());
    app.cx.simulate_keystrokes("secondary-j");
    app.draws();
    assert!(app.sees("tab Changes"));
    app.hovers("tab Changes");
    app.clicks("close tab Changes");
    assert!(!app.is_out());
    app.has_extras(true);
    app.cx.simulate_keystrokes("secondary-shift-e");
    app.draws();
    let panel = app.view.read_with(app.cx, |view, _| view.panel.clone());
    let tab = app.cx.read(|cx| panel.read(cx).active_tab(cx));
    assert!(app.is_out() && tab == Some(Tab::Files));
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
        ("Create pull request", "pull request"),
        ("Clean up worktree", "clean up"),
    ] {
        app.commands(words);
        assert_eq!(app.did(), [did], "{words}");
    }
    // It says first what goes where. (The Return that picked it is no yes.)
    app.just_commands("Merge into main");
    app.cx.simulate_keystrokes("enter");
    app.waits(900);
    app.cx.simulate_keystrokes("enter");
    assert_eq!(app.did(), [""; 0]);
    app.waits(1_000);
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(app.did(), ["merge"]);
    app.waits(1_000);
    // It asks first, as the button does.
    app.just_commands("Undo the last answer's changes");
    assert_eq!(app.did(), [""; 0]);
    // (The Return that picked it, held or pressed twice, is no yes.)
    app.cx.simulate_keystrokes("enter");
    app.waits(900);
    app.cx.simulate_keystrokes("enter");
    assert_eq!(app.did(), [""; 0]);
    app.waits(1_000);
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(app.did(), ["undo"]);
    app.waits(1_000);

    assert!(app.top("one") > 60);
    app.commands("Go to: Question 0");
    assert_eq!(app.top("one"), 0);

    app.commands("Toggle details");
    assert!(app.sees("details"));
    // With no speech model yet it leads to Settings.
    let windows = |app: &mut Shown| app.cx.update(|_, cx| cx.windows().len());
    let before = windows(&mut app);
    app.commands("Dictate");
    assert_eq!(windows(&mut app), before + 1);
}

/// There is nothing to say yes to.
#[gpui::test]
fn a_merge_that_cant_be_is_only_said(cx: &mut TestAppContext) {
    use loft_protocol::{ErrorBody, ErrorCode, MergeLook};
    let mut app = shown(cx);
    app.has_worked("one");
    app.did();
    let said = Rc::new(std::cell::RefCell::new(Vec::new()));
    let hears = said.clone();
    let _heard = app.cx.update(|_, cx| {
        cx.subscribe(&app.store, move |_, event, _| {
            if let crate::store::StoreEvent::Notify { message, .. } = event {
                hears.borrow_mut().push(message.clone());
            }
        })
    });
    let look = |is_nothing, conflicts: &[&str]| MergeLook {
        branch: "tulips".into(),
        base: "main".into(),
        commits: 1,
        is_nothing,
        conflicts: conflicts.iter().map(|&f| f.into()).collect(),
        ..MergeLook::default()
    };
    for (answer, says) in [
        (Ok(look(true, &[])), "There's nothing new"),
        (
            Ok(look(false, &["a.rs"])),
            "changed the same lines in a.rs.",
        ),
        (
            Err(ErrorBody::new(ErrorCode::BadRequest, "check out `main`")),
            "check out `main`",
        ),
    ] {
        app.store.update(app.cx, |store, _| {
            store.stand_in = Some(Rc::new(move |request| match request {
                Request::LookAtMerge { .. } => answer.clone().map(|look| Response::Merge { look }),
                _ => Ok(Response::Ok),
            }));
        });
        app.commands("Merge into main");
        let heard = std::mem::take(&mut *said.borrow_mut());
        assert!(heard.len() == 1 && heard[0].contains(says), "{heard:?}");
        app.waits(2_000);
        app.cx.simulate_keystrokes("enter");
        assert_eq!(app.did(), [""; 0], "{says}");
    }
    // The person says no.
    app.store.update(app.cx, |store, _| {
        let look = look(false, &[]);
        store.stand_in = Some(Rc::new(move |_| Ok(Response::Merge { look: look.clone() })));
    });
    app.commands("Merge into main");
    app.waits(2_000);
    app.cx.simulate_keystrokes("escape");
    app.waits(1_000);
    app.cx.simulate_keystrokes("enter");
    assert_eq!(app.did(), [""; 0]);
}

#[gpui::test]
fn earlier_answers_have_theirs_by_the_message(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.did();
    let state = app.state("one");
    let first = state.read_with(app.cx, |s, _| s.model.as_ref().unwrap().turns[0].id.clone());
    app.commands("Fork after: Question 0");
    app.cx.run_until_parked();
    let forks = built::sent()
        .into_iter()
        .filter_map(|request| match request {
            Request::ForkThread {
                at_turn, harness, ..
            } => Some((at_turn, harness)),
            _ => None,
        });
    let own = HarnessId("fake".into());
    assert_eq!(
        forks.collect::<Vec<_>>(),
        [(Some(first.clone()), Some(own))]
    );
    app.commands("Copy the answer to: Question 0");
    let copied = app.copied().unwrap();
    assert!(copied.starts_with("Answer **0**"), "{copied}");
    app.commands("Undo back to before: Question 0");
    app.waits(1_000);
    app.cx.simulate_keystrokes("enter");
    app.cx.run_until_parked();
    let undone = built::sent()
        .into_iter()
        .filter_map(|request| match request {
            Request::RevertTurn { turn_id, .. } => Some(turn_id),
            _ => None,
        });
    assert_eq!(undone.collect::<Vec<_>>(), [first]);
    app.waits(1_000);
    app.commands("Files changed after: Question 0");
    assert!(app.is_out() && app.sees("tab Changes"));
}

#[gpui::test]
fn a_branch_that_is_gone_is_brought_back_from_the_command_bar(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.is_now("one", |model| {
        let gone = json!({"kind": "released", "path": "/made/up", "branch": "tulips", "base": "main", "tip": "abc"});
        model.thread.workspace = serde_json::from_value(gone).unwrap();
    });
    app.did();
    assert!(!app.sees("worktree-restore-branch"));
    app.commands("Restore branch");
    assert_eq!(app.did(), ["restore"]);
    app.has_extras(true);
    assert!(app.sees("worktree-restore-branch"));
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
    // That it failed is said either way.
    assert!(app.sees("Failed") && !app.sees("Try again"));
    app.did();
    app.commands("Retry the last message");
    assert_eq!(app.did(), ["retry"]);
    fails(&mut app, true);
    app.clicks("Try again");
    assert_eq!(app.did(), ["retry"]);
}

/// One red line, and under it what can be done about it.
#[gpui::test]
fn what_went_wrong_has_its_way_out_under_it(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    let fails = |app: &mut Shown, why: &str| {
        app.is_now("one", |model| {
            let turn = model.turns.last_mut().unwrap();
            turn.status = loft_protocol::TurnStatus::Failed;
            turn.harness = Some(HarnessId(HarnessId::CODEX.into()));
            let turn = turn.id.clone();
            let is_its = |item: &loft_protocol::Item| item.turn_id.as_ref() == Some(&turn);
            let last = model.items.iter().rposition(is_its).unwrap();
            let mut error = model.items[last].clone();
            error.id = loft_protocol::ItemId("why".into());
            error.body = ItemBody::Error { text: why.into() };
            (model.items).retain(|i| !is_its(i) || matches!(i.body, ItemBody::UserMessage { .. }));
            model.items.push(error);
        });
    };
    fails(&mut app, "The agent process exited unexpectedly.");
    assert!(!app.sees("Failed") && !app.sees("Open Settings ▸ AI Agents"));
    app.clicks("Try again");
    assert_eq!(app.did(), ["retry"]);
    let signed_out = "Codex isn't signed in. Sign in from Settings ▸ AI Agents, then go on here.";
    fails(&mut app, signed_out);
    assert!(app.sees("Try again"));
    app.clicks("Open Settings ▸ AI Agents");
    let shown = app.cx.update(|_, cx| {
        let settings = crate::settings::shown(cx).unwrap();
        settings.read(cx).place()
    });
    assert_eq!(shown.1, Some(HarnessId::CODEX));
}

/// "… so it carries on in a new session" is about the whole turn, and isn't
/// folded away with its steps.
#[gpui::test]
fn how_a_turn_began_stays_in_view(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    for (steps_before, is_in_view) in [(0, true), (1, false)] {
        app.is_now("one", |model| {
            let turn = model.turns.last().unwrap().id.clone();
            let is_its = |item: &loft_protocol::Item| item.turn_id.as_ref() == Some(&turn);
            let mut like = model.items.iter().rfind(|i| is_its(i)).unwrap().clone();
            let mut its = |id: &str, body| {
                (like.id, like.body) = (loft_protocol::ItemId(id.into()), body);
                like.clone()
            };
            let says = |text: &str| ItemBody::AssistantMessage { text: text.into() };
            let level = loft_protocol::NoticeLevel::Info;
            let text = "It carries on in a new session.".into();
            let mut said = vec![its("step", says("I look")), its("answer", says("Done"))];
            said.insert(steps_before, its("line", ItemBody::Notice { level, text }));
            model
                .items
                .retain(|i| !is_its(i) || matches!(i.body, ItemBody::UserMessage { .. }));
            model.items.extend(said);
        });
        let is_shown = app.state("one").read_with(app.cx, |state, _| {
            let items = &state.model.as_ref().unwrap().items;
            let line = items.iter().position(|i| i.id.0 == "line").unwrap();
            state.rows.contains(&crate::store::Row::Item(line))
        });
        assert_eq!(is_shown, is_in_view);
    }
}

#[gpui::test]
fn a_new_chat_says_where_it_works_once_that_was_asked_for(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.gets("one", 3);
    app.begins();
    // (Its folders are behind the +.)
    assert!(!app.sees("place folder") && !app.sees("place workspace"));
    app.did();
    app.commands("Work in a new worktree");
    assert_eq!(app.did(), ["a worktree"]);
    app.commands("Work in the project's folder");
    assert_eq!(app.did(), ["the folder"]);
    app.commands("Choose the branch it starts from");
    assert_eq!(app.did(), ["a worktree"]);
    app.is_now("new", |model| {
        model.thread.workspace = ThreadWorkspace::NewWorktree { base: None };
    });
    assert!(app.sees("place workspace") && app.sees("branches"));
    assert!(!app.sees("place folder"));
    // Whoever chose it: that a chat gets a worktree is never left out.
    app.opens("one");
    app.opens("new");
    assert!(app.sees("place workspace"));
    app.is_now("new", |model| {
        model.thread.workspace = ThreadWorkspace::Local
    });
    assert!(!app.sees("place workspace") && !app.sees("branches"));
    app.has_extras(true);
    assert!(app.sees("place workspace") && app.sees("place folder"));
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
    app.commands("Unpin project Garden");
    let projects = app.store.read_with(app.cx, |s, _| s.pinned_projects.len());
    assert_eq!(projects, 0);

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

    // Another chat comes up some other way: nothing is picked any more, and a press opens again.
    app.commands("Select several chats");
    assert_eq!(picked(&app), 1);
    app.opens("three");
    assert_eq!(picked(&app), 0);
    app.clicks("chat two");
    assert_eq!((picked(&app), selected(&app)), (0, "two".to_owned()));

    app.has_extras(true);
    shift(&mut app, "chat three");
    assert!(picked(&app) >= 2);
}

#[gpui::test]
fn nothing_is_picked_that_has_no_row(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    let of_project = json!({"project_id": "Garden"});
    let thread = super::project::member("t3", "t3", of_project);
    app.stands_with(&["Garden"], vec![thread]);
    app.opens("t3");
    app.commands("Select several chats");
    let picked = app.view.read_with(app.cx, |view, _| view.picked());
    assert_eq!(picked, 0);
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

/// Two chats side by side: the first one's panel has the files, the second one's has nothing and is pressed last.
fn side_by_side(app: &mut Shown) {
    app.has_worked("one");
    app.has_worked("two");
    app.opens("one");
    app.cx.simulate_resize(size(px(1_600.), px(900.)));
    app.commands("Show files");
    app.commands("Open in new pane");
    assert_eq!(selected(app), "two");
    assert!(!app.is_out() && !app.sees("hdr-panel"));
}

#[gpui::test]
fn beside_another_chat_each_still_has_its_own_panel(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    side_by_side(&mut app);
    let at = |app: &mut Shown| {
        let page = app.cx.debug_bounds("pane one").unwrap();
        (page, page.center())
    };
    let (before, there) = at(&mut app);
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    app.cx.simulate_mouse_down(there, left, none);
    app.draws();
    // What is pressed stays under the pointer until the button is up.
    assert_eq!(selected(&app), "one");
    assert_eq!(at(&mut app).0, before);
    assert!(!app.is_out());
    app.cx.simulate_mouse_up(there, left, none);
    app.waits(1_000);
    assert!(app.is_out() && app.sees("tab Files"));
    assert!(at(&mut app).0.size.width < before.size.width);
}

#[gpui::test]
fn where_both_have_no_room_the_panel_takes_no_chats_place(cx: &mut TestAppContext) {
    let mut app = shown(cx);
    app.has_worked("one");
    app.has_worked("two");
    app.opens("one");
    app.commands("Open in new pane");
    app.opens("one");
    app.commands("Show files");
    assert!(app.is_out());
    for name in ["two", "one"] {
        app.opens(name);
        app.waits(1_000);
        assert!(!app.is_out(), "{name}");
        assert!(app.sees("pane one") && app.sees("pane two"), "{name}");
    }
    // Asked for it comes.
    app.commands("Toggle panel");
    assert!(app.is_out());
}

/// Today's: its first lines and how many more there are, as they were typed. Find shows the whole of it.
#[gpui::test]
fn a_long_message_of_the_persons_is_unfolded(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("one", 1);
    let lines: Vec<String> = (1..=30).map(|n| format!("# line {n}")).collect();
    app.is_now("one", |model| {
        for item in &mut model.items {
            if let ItemBody::UserMessage { text, .. } = &mut item.body {
                *text = lines.join("\n");
            }
        }
    });
    app.opens("one");
    assert!(!app.tree().has("Show less"));
    app.reader_presses("Show 18 more lines");
    let tree = app.tree();
    assert!(tree.has("Show less") && !tree.has("Show 18 more lines"));
    // (Copying it is one of the extras.)
    assert!(!tree.has("Copy message"));
    app.has_extras(true);
    assert!(app.tree().has("Copy message"));
    app.reader_presses("Show less");
    assert!(app.tree().has("Show 18 more lines"));
}
