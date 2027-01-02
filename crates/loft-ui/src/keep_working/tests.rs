// Changed for Aere Agents: new here.
//! What the app does without a window, on a computer that has a place for its mark.

use super::*;
use crate::attention::testing::{Seen, on_paper};
use gpui::TestAppContext;
use loft_config::{Paths, SettingValue};
use loft_protocol::Thread;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

/// What the computer was told to do. (Without a place for the mark, as in every other test.)
#[derive(Default)]
pub(super) struct Paper {
    told: Rc<RefCell<Vec<String>>>,
    has_mark: bool,
}

impl Paper {
    fn note(&self, what: impl Into<String>) {
        self.told.borrow_mut().push(what.into());
    }
}

impl Desk for Paper {
    fn has_mark(&self) -> bool {
        self.has_mark
    }

    fn shows(&mut self, shown: Option<&Shown>) {
        self.note(shown.map_or("no mark".into(), |shown| shown.work.line()));
    }

    fn leaves(&mut self, _: &mut App) {
        self.note("leaves");
    }

    fn comes_back(&mut self, _: &mut App) {
        self.note("comes back");
    }

    fn quits(&mut self, _: &mut App) {
        self.note("quits");
    }

    fn stops_engine(&mut self, why: ShutdownReason, _: &mut App) {
        self.note(match why {
            ShutdownReason::User => "stops the engine",
            _ => "leaves the engine to others",
        });
    }
}

/// The app with one window.
struct Aere<'a> {
    _home: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
    paths: Paths,
    told: Rc<RefCell<Vec<String>>>,
    notes: Seen,
    cx: &'a mut TestAppContext,
}

fn chat(id: &str, status: &str) -> Thread {
    serde_json::from_value(json!({
        "id": id, "project_id": "p", "title": format!("Chat {id}"), "harness": "fake", "model": null,
        "interaction_mode": "ask", "cwd": "/", "status": status, "created_at_ms": 0, "updated_at_ms": 0,
    }))
    .unwrap()
}

impl<'a> Aere<'a> {
    fn new(cx: &'a mut TestAppContext, has_mark: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        paths.ensure_dirs().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let handle = runtime.handle().clone();
        let told = Rc::<RefCell<Vec<String>>>::default();
        let desk = Paper {
            told: told.clone(),
            has_mark,
        };
        let notes = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(paths.clone(), cx);
            crate::bind_keys(cx);
            windows::init(handle, paths.clone(), cx);
            start(Box::new(desk), cx);
            let notes = on_paper(cx);
            windows::restore(cx);
            notes
        });
        cx.run_until_parked();
        Aere {
            _home: home,
            _runtime: runtime,
            paths,
            told,
            notes,
            cx,
        }
    }

    fn windows(&mut self) -> usize {
        self.cx.update(|cx| cx.windows().len())
    }

    /// What stands in for the windows.
    fn behind(&mut self) -> Entity<AppStore> {
        let behind = |cx: &mut App| {
            cx.global::<KeepWorking>()
                .behind
                .as_ref()
                .unwrap()
                .0
                .clone()
        };
        self.cx.update(behind)
    }

    /// The engine says what goes on, to the window or to what stands in for it.
    fn hears(&mut self, chats: &[(&str, &str)], lets_in: bool) {
        let chats = chats.iter().map(|(id, status)| chat(id, status)).collect();
        self.cx.update(|cx| {
            let behind = cx.global::<KeepWorking>().behind.as_ref();
            let store = behind.map(|(store, _)| store.clone());
            let store = store.or_else(|| windows::store_here(cx)).unwrap();
            store.update(cx, |store, cx| store.hears(chats, lets_in, cx));
        });
        self.cx.run_until_parked();
    }

    fn hears_of_an_older_engine(&mut self, chats: &[(&str, &str)]) {
        let chats = chats.iter().map(|(id, status)| chat(id, status)).collect();
        self.cx.update(|cx| {
            let behind = cx.global::<KeepWorking>().behind.as_ref();
            let store = behind.map(|(store, _)| store.clone());
            let store = store.or_else(|| windows::store_here(cx)).unwrap();
            store.update(cx, |store, cx| {
                store.hears(chats, false, cx);
                store.machines.lets_in = None;
            });
        });
        self.cx.run_until_parked();
    }

    /// Without a window.
    fn quits_from_the_dock(&mut self) {
        self.cx.update(quit);
        self.cx.run_until_parked();
    }

    fn quits(&mut self) {
        self.cx
            .update(|cx| cx.dispatch_action(&crate::workspace::Quit));
        self.cx.run_until_parked();
    }

    /// The person closes its window with its own button.
    fn closes(&mut self) {
        self.cx.update(|cx| {
            for window in cx.windows() {
                let closes = |_, window: &mut gpui_kit::Window, cx: &mut App| {
                    windows::close(window, cx);
                };
                window.update(cx, closes).unwrap();
            }
        });
        self.cx.run_until_parked();
    }

    fn waits(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    fn presses(&mut self, what: Pressed) {
        self.cx.update(|cx| press(what, cx));
        self.cx.run_until_parked();
    }

    /// The process ends, whoever wanted that.
    fn ends(&mut self) {
        self.cx.update(|cx| cx.shutdown());
    }

    fn told(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.told.borrow_mut())
    }

    fn turns_off(&mut self) {
        let key = ["threads", "keep_working"];
        crate::host::write_setting(&self.paths, &key, SettingValue::Bool(false)).unwrap();
    }
}

const NOTHING: [String; 0] = [];

#[test]
fn the_menu_says_who_waits() {
    let name = |at: usize| (ThreadId::from(at.to_string()), format!("“{at}”"));
    let mut shown = Shown {
        work: Work {
            working: 2,
            needs_you: 1,
            is_shared: false,
        },
        waiting: vec![name(1)],
        is_at_work: true,
    };
    let answer = Pressed::Answer(ThreadId::from("1".to_owned()));
    let rows = [
        Row::Says("2 agents are working, 1 needs you".into()),
        Row::Press("Answer “1”".into(), answer),
        Row::Between,
        Row::Press("Open Aere".into(), Pressed::Open),
        Row::Press("Quit and Stop Agents".into(), Pressed::Quit { stops: true }),
    ];
    assert_eq!(shown.rows(), rows);
    assert_eq!(shown.count(), "3");
    shown = Shown::default();
    let quit = |stops| Row::Press("Quit Aere".into(), Pressed::Quit { stops });
    assert_eq!(shown.rows().last(), Some(&quit(false)));
    assert_eq!(shown.rows()[0], Row::Says("Your agents are done".into()));
    assert_eq!(shown.count(), "");
    // The same words do the same.
    shown.work.is_shared = true;
    assert_eq!(shown.rows().last(), Some(&quit(false)));
}

#[gpui::test]
fn it_stays_until_the_agents_are_done(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.hears(&[("a", "running")], false);
    aere.quits();
    assert_eq!(aere.windows(), 0);
    assert_eq!(aere.told(), ["leaves"]);
    aere.hears(&[("a", "running"), ("b", "waiting_approval")], false);
    assert_eq!(aere.told(), ["1 agent is working, 1 needs you"]);
    // What nobody sees there isn't drawn again.
    aere.hears(
        &[("a", "running"), ("b", "waiting_approval"), ("c", "idle")],
        false,
    );
    aere.waits(SETTLES);
    assert_eq!(aere.told(), NOTHING);
    // Longer than the engine has for its first answer.
    aere.waits(ANSWERS * 2);
    assert_eq!(aere.told(), NOTHING);

    aere.hears(&[("a", "idle"), ("b", "idle")], false);
    assert_eq!(aere.told(), NOTHING, "it may go on at once");
    aere.waits(SETTLES);
    assert_eq!(aere.told(), ["Your agents are done"]);
    aere.waits(IDLE - TOLD);
    assert!(aere.notes.borrow().is_empty());
    // One goes on after all: then the time begins anew.
    aere.hears(&[("a", "running")], false);
    aere.waits(SETTLES);
    aere.hears(&[("a", "idle")], false);
    aere.waits(SETTLES);
    aere.told();
    aere.waits(IDLE - TOLD);
    assert!(aere.notes.borrow().is_empty());
    aere.waits(TOLD);
    let (_, title, body) = aere.notes.borrow()[0].clone();
    assert_eq!(title, "Your agents are done");
    assert_eq!(
        body,
        "Aere has quit now too. Open it to read what they did."
    );
    assert_eq!(aere.told(), NOTHING);
    aere.waits(TOLD);
    assert_eq!(aere.told(), ["quits"]);
    // The engine stays: its agents have nothing to do, and other windows on it may.
    aere.ends();
    assert_eq!(aere.told(), NOTHING);
}

/// It waits for its plan's limit to reset, for days maybe: that alone holds nothing awake. In a project that was put away it doesn't go on at all.
#[gpui::test]
fn one_that_waits_for_its_limit_is_waited_for(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    let is_awake = |aere: &mut Aere| {
        let is_it = |cx: &mut App| cx.global::<KeepWorking>().awake.is_some();
        aere.cx.update(is_it)
    };
    aere.hears(&[("a", "running")], false);
    aere.quits();
    aere.hears(&[("a", "running")], false);
    assert!(is_awake(&mut aere));
    let store = aere.behind();
    let mut waits = chat("a", "idle");
    waits.limit = serde_json::from_value(json!({ "resets_at_ms": 5, "resume": true })).unwrap();
    store.update(aere.cx, |store, cx| {
        store.hears(vec![waits.clone()], false, cx)
    });
    aere.waits(IDLE * 2);
    aere.waits(TOLD);
    assert_eq!(aere.told(), ["leaves", "1 agent is working"]);
    assert!(!is_awake(&mut aere));

    let away = json!({
        "id": "p", "name": "P", "root_path": "/", "created_at_ms": 0, "sort_order": 0, "is_archived": true,
    });
    store.update(aere.cx, |store, cx| {
        store.workspace.projects = vec![serde_json::from_value(away).unwrap()];
        store.hears(vec![waits], false, cx);
    });
    aere.waits(SETTLES);
    assert_eq!(aere.told(), ["Your agents are done"]);
}

#[gpui::test]
fn work_that_begins_as_it_goes_keeps_it(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.hears(&[("a", "running")], false);
    aere.quits();
    aere.hears(&[("a", "running")], false);
    aere.hears(&[("a", "idle")], false);
    aere.waits(SETTLES);
    aere.waits(IDLE);
    assert_eq!(aere.notes.borrow().len(), 1);
    aere.told();
    aere.hears(&[("a", "running")], false);
    aere.waits(TOLD);
    assert_eq!(aere.told(), ["1 agent is working"]);
    assert!(aere.notes.borrow().is_empty(), "it isn't so");
    aere.waits(IDLE * 2);
    assert_eq!(aere.told(), NOTHING);
}

#[gpui::test]
fn with_nothing_to_stay_for_it_quits(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.hears(&[("a", "idle"), ("b", "error")], false);
    aere.quits();
    assert_eq!(aere.told(), ["quits"]);
    assert_eq!(aere.windows(), 1, "nothing flickers before");
}

#[gpui::test]
fn it_asks_the_engine_when_it_quits_before_it_knows(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.quits();
    assert_eq!(aere.told(), ["leaves"]);
    aere.hears(&[("a", "idle")], false);
    assert_eq!(aere.told(), ["quits"]);
    assert!(aere.notes.borrow().is_empty(), "nothing was done");
}

#[gpui::test]
fn an_engine_that_never_answers_doesnt_keep_it(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.quits();
    aere.waits(ANSWERS);
    assert_eq!(aere.told(), ["leaves", "quits"]);
}

#[gpui::test]
fn it_stays_for_another_device(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.hears(&[], true);
    aere.quits();
    aere.hears(&[], true);
    assert_eq!(aere.told(), ["leaves", "Ready for your other devices"]);
    aere.waits(IDLE * 2);
    assert_eq!(aere.told(), NOTHING);
    // It may not come in any more: then as if the agents were done, but there is nothing to tell.
    aere.hears(&[], false);
    aere.waits(SETTLES);
    aere.waits(IDLE + TOLD);
    assert_eq!(aere.told(), ["Your agents are done", "quits"]);
    assert_eq!(crate::attention::testing::shown(), 0);
}

#[gpui::test]
fn with_the_switch_off_the_agents_go_too(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.turns_off();
    aere.hears(&[("a", "running")], false);
    aere.quits();
    assert_eq!(aere.told(), ["quits"]);
    aere.ends();
    assert_eq!(aere.told(), ["leaves the engine to others"]);
}

#[gpui::test]
fn without_a_place_for_a_mark_the_app_goes_and_the_agents_go_on(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, false);
    aere.hears(&[("a", "running")], false);
    aere.quits();
    assert_eq!(aere.told(), ["quits"]);
    aere.closes();
    let behind = aere
        .cx
        .update(|cx| cx.global::<KeepWorking>().behind.is_some());
    assert!(!behind, "nobody would see what it says");
    aere.ends();
    assert_eq!(aere.told(), NOTHING);
}

#[gpui::test]
fn the_mark_is_there_when_only_the_windows_are_closed(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.closes();
    aere.hears(&[], false);
    assert_eq!(aere.told(), NOTHING, "there is nothing to say");
    aere.hears(&[("a", "running")], false);
    aere.waits(SETTLES);
    aere.hears(&[("a", "idle")], false);
    aere.waits(SETTLES);
    assert_eq!(aere.told(), ["1 agent is working", "no mark"]);
    aere.waits(IDLE * 2);
    assert_eq!(aere.told(), NOTHING, "it is still in the Dock");
    // Now the person quits it there.
    aere.hears(&[("a", "running")], false);
    aere.quits();
    assert_eq!(aere.told(), ["1 agent is working", "leaves"]);
    aere.presses(Pressed::Open);
    assert_eq!(aere.told(), ["no mark", "comes back"]);
}

#[gpui::test]
fn with_the_switch_off_nothing_is_followed_without_a_window(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.turns_off();
    aere.closes();
    let behind = aere
        .cx
        .update(|cx| cx.global::<KeepWorking>().behind.is_some());
    assert!(!behind);
}

#[gpui::test]
fn it_comes_back_as_it_was(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    let a = ThreadId::from("a".to_owned());
    let chosen = |aere: &mut Aere| {
        aere.cx.update(|cx| {
            let store = windows::store_here(cx).unwrap();
            store.read(cx).selected.clone()
        })
    };
    aere.hears(&[("a", "running"), ("b", "waiting_approval")], false);
    aere.cx.update(|cx| {
        let store = windows::store_here(cx).unwrap();
        store.update(cx, |store, cx| store.select_thread(a.clone(), cx));
    });
    for at in 0..2 {
        // Quit, and with its window closed.
        match at {
            0 => aere.quits(),
            _ => aere.closes(),
        }
        aere.hears(&[("a", "running"), ("b", "waiting_approval")], false);
        aere.told();
        assert_eq!(aere.windows(), 0);
        // (Nothing it saves without a window takes the place of that.)
        aere.cx.update(windows::save_session);
        aere.presses(Pressed::Open);
        assert_eq!(aere.windows(), 1);
        assert_eq!(chosen(&mut aere), Some(a.clone()));
        assert!(aere.told().starts_with(&["no mark".to_owned()]));
    }
    let behind = aere
        .cx
        .update(|cx| cx.global::<KeepWorking>().behind.is_some());
    assert!(!behind, "the window has its own");
    // The one that waits, from the menu.
    aere.quits();
    aere.hears(&[("a", "running"), ("b", "waiting_approval")], false);
    let b = ThreadId::from("b".to_owned());
    aere.presses(Pressed::Answer(b.clone()));
    aere.hears(&[("a", "running"), ("b", "waiting_approval")], false);
    assert_eq!(chosen(&mut aere), Some(b));
}

#[gpui::test]
fn the_marks_own_quit_stops_them(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.quits();
    aere.hears(&[("a", "running")], false);
    aere.told();
    aere.presses(Pressed::Quit { stops: true });
    aere.ends();
    assert_eq!(aere.told(), ["quits", "stops the engine"]);
}

#[gpui::test]
fn with_nothing_to_stop_the_engine_goes_unless_another_app_has_it(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.presses(Pressed::Quit { stops: false });
    aere.ends();
    assert_eq!(aere.told(), ["quits", "leaves the engine to others"]);
}

/// Its last agent ended after the windows had gone, before anything else heard of it.
#[gpui::test]
fn what_ends_as_it_goes_is_told_too(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.hears(&[("a", "running")], false);
    aere.quits();
    aere.hears(&[("a", "idle")], false);
    assert_eq!(aere.told(), ["leaves", "Your agents are done"]);
    aere.waits(IDLE + TOLD);
    assert_eq!(aere.told(), ["quits"]);
    let told = &aere.notes.borrow()[0];
    assert_eq!(told.1, "Your agents are done");
}

/// How the chats stood in the window goes with what stands in for it, whether it was closed or the person quit.
#[gpui::test]
fn it_knows_how_the_chats_stood(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    for closes in [false, true] {
        aere.hears(&[("a", "running")], false);
        match closes {
            true => aere.closes(),
            false => aere.quits(),
        }
        let behind = aere.behind();
        let stood = aere.cx.update(|cx| behind.read(cx).stood_in_the_windows());
        assert_eq!(stood, [ThreadId::from("a".to_owned())]);
        aere.presses(Pressed::Open);
    }
}

/// Only another computer's window was open.
#[gpui::test]
fn no_engine_is_started_to_ask_it(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.closes();
    let behind = aere.behind();
    let nobody = |aere: &mut Aere, behind: &Entity<AppStore>| {
        aere.cx
            .update(|cx| behind.update(cx, |store, cx| store.hears_nobody(cx)));
        aere.cx.run_until_parked();
    };
    nobody(&mut aere, &behind);
    assert_eq!(aere.told(), NOTHING);
    aere.quits_from_the_dock();
    assert_eq!(aere.told(), ["quits"]);
    // And with a window until then.
    aere.presses(Pressed::Open);
    aere.quits();
    assert_eq!(aere.told(), ["leaves"]);
    let behind = aere.behind();
    nobody(&mut aere, &behind);
    assert_eq!(aere.told(), ["quits"]);
}

/// It doesn't know the question whether another device may come in.
#[gpui::test]
fn an_engine_from_before_an_update_counts_too(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.hears_of_an_older_engine(&[("a", "running")]);
    aere.quits();
    aere.hears_of_an_older_engine(&[("a", "running")]);
    aere.waits(ANSWERS);
    assert_eq!(aere.told(), ["leaves", "1 agent is working"]);
    aere.hears_of_an_older_engine(&[("a", "idle")]);
    aere.waits(SETTLES);
    aere.waits(IDLE + TOLD);
    assert_eq!(aere.told(), ["Your agents are done", "quits"]);
}

/// Waiting for another device takes nothing from the computer.
#[gpui::test]
fn it_is_kept_awake_only_for_work(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    let is_awake = |aere: &mut Aere| {
        let awake = |cx: &mut App| cx.global::<KeepWorking>().awake.is_some();
        aere.cx.update(awake)
    };
    aere.hears(&[("a", "running")], true);
    aere.quits();
    aere.hears(&[("a", "running")], true);
    assert!(is_awake(&mut aere));
    aere.hears(&[("a", "idle")], true);
    aere.waits(SETTLES);
    assert!(!is_awake(&mut aere));
}

/// The engine was gone for a moment as the person quit, and the mark was there already.
#[gpui::test]
fn it_goes_too_when_the_work_ended_unseen(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.closes();
    aere.hears(&[("a", "running")], false);
    aere.cx.update(|cx| {
        let (store, _) = cx.global::<KeepWorking>().behind.as_ref().unwrap();
        store
            .clone()
            .update(cx, |store, _| store.machines.lets_in = None);
    });
    aere.quits();
    aere.hears(&[("a", "idle")], false);
    aere.waits(SETTLES);
    assert_eq!(
        aere.told(),
        ["1 agent is working", "leaves", "Your agents are done"]
    );
    aere.waits(ANSWERS);
    aere.waits(IDLE + TOLD);
    assert_eq!(aere.told(), ["quits"]);
}

#[gpui::test]
fn what_was_done_before_isnt_told_again(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.quits();
    aere.hears(&[("a", "running")], false);
    aere.presses(Pressed::Open);
    aere.quits();
    aere.hears(&[("a", "idle")], true);
    aere.hears(&[("a", "idle")], false);
    aere.waits(SETTLES);
    aere.waits(IDLE + TOLD);
    assert_eq!(aere.told().last().unwrap(), "quits");
    assert_eq!(crate::attention::testing::shown(), 0);
}

#[gpui::test]
fn a_closed_window_leaves_nothing_running(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    for _ in 0..3 {
        aere.closes();
        aere.waits(Duration::from_secs(2));
        assert_eq!(aere.cx.update(|cx| windows::resting(cx)), 0);
        aere.presses(Pressed::Open);
        aere.waits(Duration::from_secs(2));
    }
}

#[gpui::test]
fn what_the_app_said_as_it_went_goes_when_it_is_opened(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    aere.closes();
    aere.cx.update(|cx| {
        cx.global_mut::<KeepWorking>().may_have_told = true;
        attention::say(DONE, "Your agents are done", "", cx);
    });
    aere.presses(Pressed::Open);
    assert!(aere.notes.borrow().is_empty());
}

#[gpui::test]
fn what_is_asked_for_a_windows_sake_rests_without_one(cx: &mut TestAppContext) {
    let mut aere = Aere::new(cx, true);
    let asked = Rc::new(RefCell::new(0));
    let counts = asked.clone();
    let asks = aere.cx.update(|cx| {
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                windows::until_open(cx).await;
                *counts.borrow_mut() += 1;
            }
        })
    });
    for _ in 0..3 {
        aere.waits(Duration::from_secs(1));
    }
    assert_eq!(asked.take(), 3);
    aere.closes();
    for _ in 0..3 {
        aere.waits(Duration::from_secs(1));
    }
    assert_eq!(asked.take(), 0);
    aere.presses(Pressed::Open);
    assert_eq!(asked.take(), 1);
    drop(asks);
}
