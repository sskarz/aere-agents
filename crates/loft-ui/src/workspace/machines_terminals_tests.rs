// Changed for Aere Agents: new here.
//! Another machine's terminals in the whole window, with a stand-in for the engine and one for the terminal itself.

use super::*;
use crate::owner::{self, Answer};
use loft_protocol::{Bytes, TerminalLook, TerminalOver, TerminalThereAct as Act, TerminalTold};
use std::cell::Cell;

fn listed(id: &str, more: Value) -> Value {
    let mut terminal = json!({
        "id": id, "name": "zsh", "folder": format!("~/{id}"), "chat": "c", "began_ms": 1,
    });
    for (key, value) in more.as_object().unwrap() {
        terminal[key] = value.clone();
    }
    terminal
}

/// It lets this computer in, and these run there.
fn open(all: &[Value]) -> Value {
    json!({"is_offered": true, "is_allowed": true, "all": all})
}

fn mini(terminals: Value) -> Machine {
    machine(json!({
        "projects": [notes()], "chats": [row("c", json!({}))], "terminals": terminals,
    }))
}

fn bytes(words: &str, is_old: bool) -> TerminalTold {
    let data = Bytes(words.as_bytes().to_vec());
    TerminalTold::Bytes { data, is_old }
}

impl Shown<'_> {
    /// The chat, and its terminals under it.
    fn opens_terminals(&mut self, terminals: Value) -> Answers {
        let answers = self.has_machines(vec![mini(terminals)]);
        self.clicks("chat c on Mac mini");
        self.acts();
        self.clicks("terminal there");
        self.comes_to_rest();
        answers
    }

    fn looks(&mut self) -> Vec<(u64, TerminalLook)> {
        self.draws();
        self.store
            .read_with(self.cx, |store, _| store.looks_there())
    }

    fn hears_in(&mut self, sub: u64, told: Vec<TerminalTold>) {
        self.store
            .update(self.cx, |store, cx| store.hears_terminal(sub, told, cx));
        self.cx.run_until_parked();
        self.draws();
    }

    fn is_looked_at(&self, sub: u64) -> bool {
        let is = |store: &AppStore, _: &App| store.is_looked_at(sub);
        self.store.read_with(self.cx, is)
    }

    /// What was done in terminals there since this was asked last.
    fn terminal_acts(&mut self) -> Vec<Act> {
        self.cx.run_until_parked();
        let acts = |request| match request {
            Request::TerminalThere { act, .. } => Some(act),
            _ => None,
        };
        built::sent().into_iter().filter_map(acts).collect()
    }

    fn front(&mut self) -> String {
        let front = self.view.read_with(self.cx, |view, cx| {
            let front = view.front_there(cx)?;
            Some(front.read(cx).shown.clone())
        });
        front.unwrap_or_else(|| "nothing".into())
    }

    fn notes(&mut self) -> usize {
        self.cx.update(|window, cx| {
            use gpui_kit::component::WindowExt as _;
            window.notifications(cx).len()
        })
    }

    fn asks_for_the_owner(&mut self, says_yes: bool) -> Rc<RefCell<Vec<String>>> {
        let asked: Rc<RefCell<Vec<String>>> = Rc::default();
        let keeps = asked.clone();
        let answer = if says_yes { Answer::Yes } else { Answer::No };
        self.cx.update(|_, cx: &mut App| {
            cx.set_global(owner::StandIn(Box::new(move |reason| {
                keeps.borrow_mut().push(reason.into());
                gpui_kit::Task::ready(answer)
            })));
        });
        asked
    }
}

fn typed(words: &str) -> Act {
    let data = Bytes(words.as_bytes().to_vec());
    Act::Type { data }
}

const ROOM: Act = Act::Size {
    cols: 100,
    rows: 30,
};

#[gpui::test]
fn the_button_is_there_only_where_the_machine_has_terminals(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![mini(Value::Null)]);
    app.clicks("chat c on Mac mini");
    assert!(!app.sees("terminal there") && !app.sees("terminals of Mac mini"));
    app.hears_machines(vec![mini(json!({"is_offered": false}))]);
    assert!(!app.sees("terminal there"));
    app.hears_machines(vec![mini(json!({"is_offered": true}))]);
    assert!(app.sees("terminal there") && app.sees("terminals of Mac mini"));
    // A chat that nobody has written in is in no folder there yet.
    app.store
        .update(app.cx, |store, cx| store.begins_there(MINI, cx));
    app.draws();
    assert!(!app.sees("terminal there"));
}

#[gpui::test]
fn one_is_opened_used_and_closed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[]));
    let looks = app.looks();
    let [(sub, look)] = &looks[..] else {
        panic!("{looks:?}")
    };
    assert_eq!(
        (look.machine.as_str(), look.chat.as_deref(), look.is_known),
        (MINI, Some("c"), false)
    );
    assert_eq!(
        (look.cols, look.rows),
        (100, 30),
        "as large as there is room"
    );
    let told = vec![
        TerminalTold::Reset,
        TerminalTold::InUse { is: true },
        bytes("before ", true),
        bytes("now", false),
    ];
    app.hears_in(*sub, told);
    assert_eq!(app.front(), "[before ]now");
    built::sent();

    // The keys are in it at once, and none goes into the message.
    app.strikes("l s");
    assert_eq!(app.terminal_acts(), [typed("l"), typed("s")]);

    // Listed, it is the same one.
    let id = look.terminal.clone();
    app.hears_machines(vec![mini(open(&[listed(&id, json!({"folder": "~/app"}))]))]);
    assert!(app.sees("terminal app"));
    assert_eq!(app.looks().len(), 1);

    app.clicks("close terminal app");
    app.comes_to_rest();
    let close = MachineAct::CloseTerminal { terminal: id };
    assert_eq!(app.acts(), [close]);
    assert!(!app.is_looked_at(*sub));
    assert!(
        !app.sees("close terminals there"),
        "with the last one they go"
    );
    app.strikes("h i");
    assert_eq!(app.terminal_acts(), []);
    // Its machine lists it for a moment more. Nothing opens.
    app.comes_to_rest();
    assert_eq!(app.looks().len(), 1);
}

#[gpui::test]
fn only_where_it_is_used_it_answers_and_has_its_size(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[listed("a", json!({}))]));
    let looks = app.looks();
    let (sub, look) = &looks[0];
    assert!(look.is_known && look.terminal == "a", "never made anew");
    app.hears_in(*sub, vec![TerminalTold::InUse { is: true }]);
    built::sent();
    // Somebody goes on with it on an iPhone.
    let elsewhere = vec![
        TerminalTold::InUse { is: false },
        TerminalTold::Size { cols: 40, rows: 20 },
    ];
    app.hears_in(*sub, elsewhere);
    assert_eq!(app.terminal_acts(), []);
    let view = |app: &mut Shown| {
        (app.view)
            .read_with(app.cx, |view, cx| view.front_there(cx))
            .unwrap()
    };
    let front = view(&mut app);
    assert!(front.read_with(app.cx, |view, _| view.follows_size()));
    let asks = |app: &mut Shown| {
        front.update(app.cx, |_, cx| {
            cx.emit(loft_terminal::TerminalEvent::Answer(b"yes".to_vec()));
        });
        app.terminal_acts()
    };
    assert_eq!(asks(&mut app), [], "that one answers");
    // A key brings it back here, first in this window's size.
    app.strikes("x");
    assert_eq!(app.terminal_acts(), [ROOM, typed("x")]);
    app.hears_in(*sub, vec![TerminalTold::InUse { is: true }]);
    app.terminal_acts();
    let data = Bytes(b"yes".to_vec());
    assert_eq!(asks(&mut app), [Act::Answer { data }]);
}

#[gpui::test]
fn what_a_program_there_writes_does_nothing_here(cx: &mut TestAppContext) {
    use loft_terminal::TerminalEvent;
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[listed("a", json!({}))]));
    app.looks();
    let front = (app.view)
        .read_with(app.cx, |view, cx| view.front_there(cx))
        .unwrap();
    let says = |app: &mut Shown, event| {
        front.update(app.cx, |_, cx| cx.emit(event));
        app.cx.run_until_parked();
    };
    says(&mut app, TerminalEvent::CopyOffered("rm -rf".into()));
    assert!(app.cx.read_from_clipboard().is_none());
    for url in ["file:///etc/passwd", "mailto:a@example.com", "aere://x"] {
        says(&mut app, TerminalEvent::OpenUrl(url.into()));
        assert_eq!(app.cx.opened_url(), None, "{url}");
    }
    let url = "https://a.example/".to_owned();
    says(&mut app, TerminalEvent::OpenUrl(url.clone()));
    assert_eq!(app.cx.opened_url(), Some(url));
}

#[gpui::test]
fn a_busy_one_is_closed_only_after_a_question(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let busy = listed("a", json!({"name": "npm", "is_busy": true}));
    app.opens_terminals(open(&[busy, listed("b", json!({}))]));
    app.clicks("terminal npm");
    app.strikes("secondary-w");
    app.comes_to_rest();
    assert_eq!(app.acts(), []);
    app.clicks("ok");
    let terminal = "a".to_owned();
    assert_eq!(app.acts(), [MachineAct::CloseTerminal { terminal }]);
    assert!(app.sees("terminal b") && !app.sees("terminal npm"));
    assert!(app.place().is_some(), "the page stays");
}

#[gpui::test]
fn what_ended_at_once_stays_to_be_read(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[]));
    let sub = app.looks()[0].0;
    let told = vec![
        bytes("no such shell", false),
        TerminalTold::Ended { code: Some(1) },
    ];
    app.hears_in(sub, told);
    app.comes_to_rest();
    assert_eq!(app.front(), "no such shell");
    assert!(app.sees("terminal Terminal"));
    app.clicks("close terminal Terminal");
    app.comes_to_rest();
    assert_eq!(app.acts(), [], "there is nothing left to end");
    assert!(!app.sees("close terminals there"));
}

#[gpui::test]
fn one_that_cant_be_opened_says_why(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[]));
    let sub = app.looks()[0].0;
    let why = TerminalOver::TooMany;
    app.hears_in(sub, vec![TerminalTold::Over { why }]);
    assert_eq!(app.notes(), 1);
    app.comes_to_rest();
    assert_eq!(app.looks().len(), 1, "it isn't tried again by itself");
}

#[gpui::test]
fn the_person_there_is_asked_once_and_again_only_by_a_press(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(json!({"is_offered": true}));
    assert_eq!(app.acts(), [MachineAct::AskTerminal]);
    assert_eq!(app.looks().len(), 0);
    app.hears_machines(vec![mini(json!({"is_offered": true, "is_asking": true}))]);
    assert!(
        !app.sees("terminals button"),
        "it is on that machine's screen"
    );
    app.hears_machines(vec![mini(json!({"is_offered": true, "said_no": true}))]);
    app.comes_to_rest();
    assert_eq!(app.acts(), []);
    app.clicks("terminals button");
    assert_eq!(app.acts(), [MachineAct::AskTerminal]);
    // With the yes the one opens that was wanted.
    app.hears_machines(vec![mini(open(&[]))]);
    assert_eq!(app.looks().len(), 1);
}

#[gpui::test]
fn whoever_sits_here_shows_first_that_it_is_theirs(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.asks_for_the_owner(false);
    app.opens_terminals(open(&[]));
    assert_eq!(*asked.borrow(), ["open Mac mini here"]);
    assert_eq!(app.looks().len(), 0);
    assert!(!app.sees("new terminal there"));
    let asked = app.asks_for_the_owner(true);
    app.clicks("terminals button");
    assert_eq!(asked.borrow().len(), 1);
    app.draws();
    assert_eq!(app.looks().len(), 0, "a no takes back that one was wanted");
    app.clicks("terminals button");
    app.draws();
    assert_eq!(app.looks().len(), 1);
    let sub = app.looks()[0].0;

    // The screen is locked: nothing is seen, and nothing opens by itself afterwards.
    let seat = app.cx.update(|_, cx: &mut App| owner::seat(cx));
    seat.update(app.cx, |_, cx| cx.emit(owner::Left));
    app.comes_to_rest();
    assert!(!app.is_looked_at(sub));
    assert_eq!(app.front(), "nothing");
    app.clicks("terminals button");
    app.comes_to_rest();
    assert_eq!(asked.borrow().len(), 2);
    assert_eq!(app.looks().len(), 1, "no new shell");
    assert!(app.sees("new terminal there"));
}

#[gpui::test]
fn away_from_the_page_it_is_let_go_and_asked_for_anew(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.asks_for_the_owner(true);
    app.opens_terminals(open(&[listed("a", json!({}))]));
    let sub = app.looks()[0].0;
    assert!(app.is_looked_at(sub));
    app.clicks("project Field Notes on Mac mini");
    app.comes_to_rest();
    assert!(!app.is_looked_at(sub));
    assert_eq!(app.acts(), [], "it goes on there");
    app.clicks("chat c on Mac mini");
    app.comes_to_rest();
    assert!(app.sees("close terminals there"), "its page remembers them");
    assert_eq!(app.looks().len(), 1);
    app.clicks("terminals button");
    app.draws();
    assert_eq!((asked.borrow().len(), app.looks().len()), (2, 2));
}

/// An account without a password, or a system that can't ask just now: nothing opens, and the person hears why.
#[gpui::test]
fn where_nobody_can_be_asked_it_says_why(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx: &mut App| {
        let answer = Answer::CantAsk(owner::Why::NoPassword);
        cx.set_global(owner::StandIn(Box::new(move |_| {
            gpui_kit::Task::ready(answer)
        })));
    });
    app.opens_terminals(open(&[listed("a", json!({}))]));
    app.comes_to_rest();
    assert_eq!(app.looks().len(), 0);
    assert_eq!(app.notes(), 1);
    app.clicks("terminals button");
    app.comes_to_rest();
    assert_eq!(app.looks().len(), 0);
}

/// The answer to a question that was for another machine opens nothing here.
#[gpui::test]
fn a_yes_that_comes_late_opens_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let (answers, answer) = futures::channel::oneshot::channel::<bool>();
    let answer = Cell::new(Some(answer));
    app.cx.update(|_, cx: &mut App| {
        let background = cx.background_executor().clone();
        cx.set_global(owner::StandIn(Box::new(move |_| {
            let answer = answer.take().expect("asked once");
            background.spawn(async move {
                match answer.await {
                    Ok(true) => Answer::Yes,
                    _ => Answer::No,
                }
            })
        })));
    });
    app.opens_terminals(open(&[listed("a", json!({}))]));
    // Before the answer is there, the person goes on, and comes back.
    app.clicks("project Field Notes on Mac mini");
    app.clicks("chat c on Mac mini");
    answers.send(true).unwrap();
    app.comes_to_rest();
    assert_eq!(app.looks().len(), 0);
    assert!(app.sees("terminals button"));
}

#[gpui::test]
fn a_machine_has_all_of_its_on_a_page(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let of_project = json!({"chat": null, "project": "NOTES"});
    let all = open(&[listed("a", json!({})), listed("b", of_project)]);
    app.has_machines(vec![mini(all)]);
    app.clicks("terminals of Mac mini");
    app.comes_to_rest();
    assert!(app.sees("terminal a") && app.sees("terminal b"));
    assert!(!app.sees("close terminals there"));
    assert_eq!(app.title(), "Mac mini");
    // One more starts in the home folder there.
    app.clicks("new terminal there");
    let looks = app.looks();
    let look = &looks.last().unwrap().1;
    assert_eq!(
        (&look.chat, &look.project, look.is_known),
        (&None, &None, false)
    );
    // Without any the page stays, and none opens by itself.
    app.hears_machines(vec![mini(open(&[]))]);
    let count = app.looks().len();
    app.clicks("close terminal Terminal");
    for (sub, _) in looks {
        let why = TerminalOver::Gone;
        if app.is_looked_at(sub) {
            app.hears_in(sub, vec![TerminalTold::Over { why }]);
        }
    }
    app.comes_to_rest();
    assert_eq!(app.title(), "Mac mini");
    assert!(app.sees("terminals button"));
    assert_eq!(app.looks().len(), count);
}

#[gpui::test]
fn whoever_didnt_show_who_they_are_ends_nothing(cx: &mut TestAppContext) {
    for is_busy in [false, true] {
        let mut app = Shown::new(cx);
        app.asks_for_the_owner(true);
        let one = listed("a", json!({"is_busy": is_busy, "name": "npm"}));
        app.opens_terminals(open(&[one]));
        app.looks();
        app.clicks("project Field Notes on Mac mini");
        app.clicks("chat c on Mac mini");
        // Somebody else sits there now.
        app.asks_for_the_owner(false);
        app.clicks("terminals button");
        app.strikes("secondary-w");
        app.comes_to_rest();
        assert_eq!(app.acts(), []);
        assert!(!app.sees("ok"), "nor is it said what runs there");
    }
}

#[gpui::test]
fn the_size_here_is_said_again_when_the_other_device_leaves(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[listed("a", json!({}))]));
    let sub = app.looks()[0].0;
    app.hears_in(sub, vec![TerminalTold::InUse { is: true }]);
    let elsewhere = vec![
        TerminalTold::InUse { is: false },
        TerminalTold::Size { cols: 40, rows: 20 },
    ];
    app.hears_in(sub, elsewhere);
    app.terminal_acts();
    app.hears_in(sub, vec![TerminalTold::InUse { is: true }]);
    assert_eq!(app.terminal_acts(), [ROOM]);
}

#[gpui::test]
fn while_the_line_is_gone_a_terminal_waits_with_all_that_is_in_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let all = open(&[listed("a", json!({}))]);
    app.opens_terminals(all.clone());
    let sub = app.looks()[0].0;
    app.hears_in(
        sub,
        vec![TerminalTold::InUse { is: true }, bytes("make", false)],
    );
    app.strikes("x");
    app.terminal_acts();
    let mut away = mini(Value::Null);
    away.state = serde_json::from_value(json!({"kind": "trouble", "why": "asleep"})).unwrap();
    app.hears_machines(vec![away]);
    app.comes_to_rest();
    // What is typed meanwhile goes nowhere, the message box least of all.
    app.strikes("l s");
    assert_eq!(app.terminal_acts(), []);
    app.hears_machines(vec![mini(all.clone())]);
    app.comes_to_rest();
    assert_eq!((app.front(), app.looks().len()), ("make".into(), 1));
    app.strikes("y");
    assert_eq!(app.terminal_acts(), [typed("y")]);
    // Without the yes there is nothing to wait for.
    app.hears_machines(vec![mini(json!({"is_offered": true}))]);
    app.comes_to_rest();
    assert!(!app.is_looked_at(sub));
}

#[gpui::test]
fn one_that_was_there_is_never_made_anew(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[]));
    let (sub, look) = app.looks().remove(0);
    assert!(!look.is_known);
    app.hears_in(sub, vec![TerminalTold::Reset]);
    // The engine here starts again.
    app.store
        .update(app.cx, |store, cx| store.look_at_terminals_again(cx));
    app.cx.run_until_parked();
    // (What was asked for before went with it.)
    let (_, again) = app.looks().remove(0);
    assert_eq!((again.terminal, again.is_known), (look.terminal, true));
    assert!(again.is_back && !look.is_back, "nobody pressed anything");
}

#[gpui::test]
fn more_than_can_be_shown_is_skipped(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.opens_terminals(open(&[listed("a", json!({}))]));
    for (count, is) in [(2, true), (3, false)] {
        let sub = app.looks().last().unwrap().0;
        let told = vec![TerminalTold::InUse { is }, bytes("much", false)];
        app.hears_in(sub, told);
        let front = (app.view)
            .read_with(app.cx, |view, cx| view.front_there(cx))
            .unwrap();
        front.update(app.cx, |view, _| view.waiting = 9 * 1024 * 1024);
        app.hears_in(sub, vec![bytes("more", false), bytes("and more", false)]);
        assert!(!app.is_looked_at(sub));
        let looks = app.looks();
        assert_eq!(looks.len(), count, "it goes on with the last of it");
        assert_eq!(app.front(), "");
        let [.., (_, before), (_, now)] = &looks[..] else {
            panic!("both");
        };
        assert_ne!(before.view, now.view);
        // Used here it goes on so, and else it takes it from nobody.
        assert_eq!(now.is_back, !is);
    }
}
