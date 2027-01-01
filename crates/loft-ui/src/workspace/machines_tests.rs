// Changed for Aere Agents: new here.
//! The person's other machines in the whole window: their rows, their projects and chats, what is answered and made there. A stand-in answers
//! for the engine.

use super::*;
use loft_protocol::{Machine, MachineAct, MachineFolder, MachineFolders};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) const MINI: &str = "mini-key";

pub(super) fn there(chat: &str) -> ThreadId {
    ThreadId::there(MINI, chat)
}

pub(super) fn row(name: &str, more: Value) -> Value {
    let mut row = json!({
        "id": name, "title": name, "agent": "fake", "agent_name": "Fake", "group": "idle", "line": "Idle", "at_ms": 1,
    });
    for (key, value) in more.as_object().unwrap() {
        row[key] = value.clone();
    }
    row
}

pub(super) fn machine(more: Value) -> Machine {
    let mut machine = json!({
        "id": MINI, "name": "Mac mini", "kind": "macMini", "state": {"kind": "on"},
        "agents": [{"kind": "fake", "name": "Fake"}], "projects": [], "chats": [],
    });
    for (key, value) in more.as_object().unwrap() {
        machine[key] = value.clone();
    }
    serde_json::from_value(machine).unwrap()
}

/// A project with its own chat and two threads.
fn notes() -> Value {
    json!({
        "id": "NOTES", "name": "Field Notes", "folder_line": "~/notes", "needs_you": 1,
        "coordinator": row("own", json!({"title": "Coordinator"})),
        "threads": [
            row("fix", json!({"title": "Fix it", "group": "needsYou", "line": "Needs you"})),
            row("done", json!({"title": "Done one", "group": "resolved", "line": "Done"})),
        ],
    })
}

/// What stands in the chat there: a question and an answer.
fn said(chat: &str, project: &str) -> Snapshot {
    let id = there(chat);
    let item = |n: usize, body: Value| {
        json!({
            "id": format!("{chat}-{n}"), "thread_id": id, "turn_id": null, "ordinal": n, "status": "completed", "body": body,
            "updated_at_ms": 0,
        })
    };
    let role = (chat == "own").then(|| json!({"kind": "coordinator"}));
    let snapshot = json!({
        "kind": "thread", "seq": 1, "older": false, "turns": [], "requests": [], "queue": [], "outline": [],
        "thread": {
            "id": id, "project_id": project, "title": chat, "harness": "fake", "model": null, "interaction_mode": "ask",
            "cwd": "there:", "status": "idle", "created_at_ms": 0, "updated_at_ms": 0, "started_at_ms": 1, "role": role,
        },
        "items": [
            item(0, json!({"kind": "user_message", "text": "Hello there"})),
            item(1, json!({"kind": "assistant_message", "text": "Hello back"})),
        ],
    });
    serde_json::from_value(snapshot).unwrap()
}

type Answers = Rc<RefCell<Box<dyn Fn(&MachineAct) -> Result<Response, ErrorBody>>>>;

impl Shown<'_> {
    fn has_machines(&mut self, machines: Vec<Machine>) -> Answers {
        let answers: Answers = Rc::new(RefCell::new(Box::new(|_| Ok(Response::Ok))));
        let own = answers.clone();
        self.store.update(self.cx, |store, _| {
            store.stand_in = Some(Rc::new(move |request: &Request| match request {
                Request::Machine { act, .. } => (own.borrow())(act),
                _ => Ok(Response::Ok),
            }));
        });
        self.hears_machines(machines);
        built::sent();
        answers
    }

    pub(super) fn hears_machines(&mut self, machines: Vec<Machine>) {
        self.store
            .update(self.cx, |store, cx| store.hears_of_machines(machines, cx));
        self.draws();
    }

    fn hears_chat(&mut self, chat: &str, snapshot: Snapshot) {
        let is_open = (self.store).update(self.cx, |store, cx| {
            store.hears_there(&there(chat), snapshot, cx)
        });
        assert!(is_open, "{chat} isn't on the screen");
        self.draws();
    }

    /// What stands around the chat.
    fn stands_there(&mut self, chat: &str, state: Value) {
        let snapshot = json!({"kind": "machine_chat", "thread_id": there(chat), "state": state});
        self.hears_chat(chat, serde_json::from_value(snapshot).unwrap());
    }

    /// What was asked of the machine since it was asked last.
    fn acts(&mut self) -> Vec<MachineAct> {
        self.cx.run_until_parked();
        let sent = built::sent()
            .into_iter()
            .filter_map(|request| match request {
                Request::Machine { machine, act } => {
                    assert_eq!(machine, MINI);
                    Some(act)
                }
                _ => None,
            });
        // (What it is asked besides, only to show it, is beside the point here.)
        sent.filter(|act| {
            !matches!(
                act,
                MachineAct::Seen { .. } | MachineAct::LookForAgents | MachineAct::Folders { .. }
            )
        })
        .collect()
    }

    /// What slides has come to rest.
    fn comes_to_rest(&mut self) {
        for _ in 0..6 {
            self.cx
                .executor()
                .advance_clock(std::time::Duration::from_millis(200));
            self.draws();
        }
    }

    fn title(&mut self) -> String {
        self.cx.window_title().unwrap_or_default()
    }

    fn types_there(&mut self, words: &str) {
        self.cx.simulate_input(words);
        self.draws();
    }

    fn strikes(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draws();
    }

    /// Long enough for a card to take a press.
    fn waits_a_while(&mut self) {
        self.cx
            .executor()
            .advance_clock(std::time::Duration::from_secs(5));
        self.draws();
    }

    fn place(&self) -> Option<String> {
        let place = |s: &AppStore, _: &App| s.place_shown().map(|p| format!("{p:?}"));
        self.store.read_with(self.cx, place)
    }
}

#[gpui::test]
fn each_machine_has_its_heading_its_line_and_its_chats(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let chats: Vec<_> = (0..7)
        .map(|n| row(&format!("c{n}"), json!({"at_ms": 10 - n})))
        .collect();
    app.has_machines(vec![machine(
        json!({"projects": [notes()], "chats": chats}),
    )]);
    assert!(
        app.sees("machine MacBook Pro"),
        "this computer has a heading too"
    );
    let top = |app: &mut Shown, what| f32::from(app.cx.debug_bounds(what).unwrap().top());
    let order = [
        "machine MacBook Pro",
        "machine Mac mini",
        "project Field Notes on Mac mini",
        "chat c0 on Mac mini",
        "chat c3 on Mac mini",
    ];
    let tops = order.map(|what| top(&mut app, what));
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(!app.sees("chat c4 on Mac mini"), "four at first");
    app.clicks("more chats");
    app.comes_to_rest();
    assert!(app.sees("chat c6 on Mac mini"));
    app.clicks("more chats");
    app.comes_to_rest();
    assert!(!app.sees("chat c4 on Mac mini"));
    // Folded, and opened again.
    app.clicks("machine Mac mini");
    app.comes_to_rest();
    assert!(!app.sees("chat c0 on Mac mini"));
    assert!(app.sees("machine Mac mini"));
    app.clicks("machine Mac mini");
    app.comes_to_rest();
    assert!(app.sees("chat c0 on Mac mini"));
}

#[gpui::test]
fn without_other_machines_nothing_is_sorted_by_them(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![]);
    assert!(!app.sees("machine MacBook Pro"));
}

#[gpui::test]
fn one_that_is_away_keeps_its_rows_but_starts_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let away = json!({
        "state": {"kind": "trouble", "why": "asleep"}, "projects": [notes()], "chats": [row("c", json!({}))],
    });
    app.has_machines(vec![machine(away)]);
    assert!(app.sees("project Field Notes on Mac mini"));
    assert!(!app.sees("new on Mac mini"));
    app.clicks("chat c on Mac mini");
    assert!(app.sees("help there"), "why, and what helps");
    app.clicks("help there");
    assert!(matches!(app.acts()[..], [MachineAct::TryAgain]));
}

#[gpui::test]
fn a_chat_there_is_read_and_written_to(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.clicks("chat c on Mac mini");
    assert_eq!(app.title(), "c, on Mac mini");
    assert_eq!(app.selected(), None);
    app.hears_chat("c", said("c", "chats"));
    app.stands_there(
        "c",
        json!({"title": "c", "agent": "fake", "agent_name": "Fake", "status": "ready"}),
    );
    // The box is ready at once.
    app.types_there("Good morning");
    app.strikes("enter");
    let acts = app.acts();
    let [
        MachineAct::Send {
            project,
            chat,
            text,
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!(
        (project, chat.as_deref(), &**text),
        (&None, Some("c"), "Good morning")
    );
    app.strikes("enter");
    assert_eq!(app.acts(), [], "the box is empty again");
    // It works, and is told to stop.
    app.stands_there(
        "c",
        json!({"title": "c", "agent": "fake", "agent_name": "Fake", "status": "working"}),
    );
    let mut works = said("c", "chats");
    if let Snapshot::Thread { turns, .. } = &mut works {
        let turn = json!({"id": "t", "thread_id": there("c"), "ordinal": 0, "status": "running", "started_at_ms": 1_000});
        turns.push(serde_json::from_value(turn).unwrap());
    }
    app.hears_chat("c", works);
    app.acts();
    app.clicks("stop there");
    assert_eq!(app.acts(), [MachineAct::Stop { chat: "c".into() }]);
    app.strikes("escape");
    assert!(app.place().is_some(), "a page isn't left by Esc");
}

/// Its files aren't on this computer, and a picture on the web is a link.
#[gpui::test]
fn pictures_in_a_chat_there_are_only_named(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let store = app.store.clone();
    (app.cx).update(|window, cx| crate::windows::has_store(window, &store, cx));
    app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.clicks("chat c on Mac mini");
    let mut chat = said("c", "chats");
    let Snapshot::Thread { items, .. } = &mut chat else {
        unreachable!()
    };
    let text = "![Mine](/work/a.png)\n\n![One](https://a.example/1.png)";
    items[1].body = ItemBody::AssistantMessage { text: text.into() };
    app.hears_chat("c", chat);
    app.stands_there(
        "c",
        json!({"title": "c", "agent": "fake", "agent_name": "Fake", "status": "ready"}),
    );
    app.clicks("media line /work/a.png");
    assert_eq!(app.cx.opened_url(), None);
    app.clicks("media line https://a.example/1.png");
    let opened = app.cx.opened_url();
    assert_eq!(opened.as_deref(), Some("https://a.example/1.png"));
    let sent = built::sent();
    let asked = |request: &&Request| matches!(request, Request::FindMedia { .. });
    assert_eq!(sent.iter().filter(asked).count(), 0);
}

/// Its agent waits there, not here.
#[gpui::test]
fn escape_on_a_question_stops_the_agent_on_its_own_machine(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    app.stands_there("c", question("q.0", 0, false));
    app.waits_a_while();
    app.clicks("choice 0");
    assert_eq!(app.acts().len(), 1);
    for (id, way_in) in [("r", "question"), ("s", "its field")] {
        app.stands_there("c", question(id, 0, false));
        app.waits_a_while();
        if way_in == "its field" {
            app.clicks("own words");
        } else {
            app.strikes("tab");
        }
        built::sent();
        app.strikes("escape");
        app.cx.run_until_parked();
        let sent = built::sent();
        let stop = |request: &Request| matches!(request, Request::Machine { machine, act: MachineAct::Stop { chat } } if machine == MINI && chat == "c");
        assert_eq!(sent.iter().filter(|it| stop(it)).count(), 1, "{way_in}");
        let here = |request: &Request| matches!(request, Request::Interrupt { .. });
        assert!(!sent.iter().any(here), "{way_in}");
    }
}

#[gpui::test]
fn the_arrows_of_a_question_there_turn_it_on_its_machine(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    app.stands_there("c", question("q.0", 0, false));
    app.waits_a_while();
    app.clicks("question back");
    app.clicks("question on");
    assert_eq!(app.acts(), [], "nothing before it, and it isn't answered");
    let turned = |request: &str, back| MachineAct::Move {
        chat: "c".into(),
        request: request.into(),
        back,
    };
    app.stands_there("c", question("q.1", 1, true));
    app.waits_a_while();
    app.clicks("question on");
    assert_eq!(app.acts(), [], "it is the last");
    app.clicks("question back");
    app.clicks("question back");
    assert_eq!(app.acts(), [turned("q.1", true)], "once");
    app.stands_there("c", question("q.0", 0, true));
    app.waits_a_while();
    app.clicks("question on");
    assert_eq!(app.acts(), [turned("q.0", false)]);
}

/// The engine there knows them apart; the words, once they are cut, don't.
#[gpui::test]
fn of_two_choices_that_read_alike_the_pressed_one_is_sent(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    let long = "x".repeat(300);
    let mut alike = question("q", 0, false);
    alike["ask"]["question"]["options"] =
        json!([{"label": format!("{long} a")}, {"label": format!("{long} b")}]);
    app.stands_there("c", alike);
    app.waits_a_while();
    app.clicks("choice 1");
    let acts = app.acts();
    assert!(
        matches!(&acts[..], [MachineAct::Answer { option: Some(option), .. }] if option == "choice.1"),
        "{acts:?}"
    );
}

/// Its words may look like ours. Only the machine's own mark makes a line the place something goes.
#[gpui::test]
fn an_agents_question_there_cant_pass_for_a_place_that_keeps_a_secret(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    let hides = |id: &str, more: Value| {
        let mut asks = question(id, 0, false);
        let words = "Goes into /safe\nKey";
        let mut more = more.as_object().unwrap().clone();
        more.extend(
            json!({"text": words, "options": []})
                .as_object()
                .unwrap()
                .clone(),
        );
        asks["ask"]["question"]
            .as_object_mut()
            .unwrap()
            .extend(more);
        asks
    };
    for (id, more, is_place) in [
        ("a", json!({"isSecret": true}), false),
        ("b", json!({"isSecret": true, "isStored": false}), false),
        ("c", json!({"source": "shed", "isStored": true}), false),
        ("d", json!({"isSecret": true, "isStored": true}), true),
    ] {
        app.stands_there("c", hides(id, more));
        assert!(app.sees("own words"), "{id}");
        assert_eq!(app.sees("where it goes"), is_place, "{id}");
        assert_eq!(app.sees("goes to the agent"), !is_place, "{id}");
    }
    app.stands_there("c", question("e", 0, false));
    assert!(!app.sees("goes to the agent"), "nothing is hidden");
}

/// Somebody at that machine, or on a phone, brought it back while nobody looked here.
#[gpui::test]
fn a_question_that_is_brought_back_there_takes_an_answer_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    let second = || question("q.1", 1, false);
    app.stands_there("c", second());
    app.waits_a_while();
    app.clicks("question back");
    assert_eq!(app.acts().len(), 1);
    app.clicks("choice 0");
    assert_eq!(app.acts(), [], "that machine shows another one now");
    app.waits_a_while();
    app.waits_a_while();
    app.stands_there("c", second());
    app.clicks("choice 0");
    assert_eq!(app.acts().len(), 1, "after a turn");
    app.waits_a_while();
    app.waits_a_while();
    app.clicks("choice 1");
    assert_eq!(app.acts().len(), 1, "after an answer");
    // Answered, and shown once more: there is a way on now.
    app.stands_there("c", question("q.0", 0, false));
    app.stands_there("c", question("q.0", 0, true));
    app.waits_a_while();
    app.clicks("question on");
    assert_eq!(app.acts().len(), 1, "on past it");
}

/// Before something secret is typed, it is said where it goes.
#[gpui::test]
fn a_secret_there_says_first_where_it_goes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    let secret = |path: &str| {
        let mut asks = question("q", 0, false);
        let words = format!("Goes into {path}\nKey\n{}", "why ".repeat(400));
        let more = json!({"text": words, "options": [], "isSecret": true, "isStored": true, "positionCount": 1});
        let more = more.as_object().unwrap().clone();
        asks["ask"]["question"]
            .as_object_mut()
            .unwrap()
            .extend(more);
        asks["ask"]["options"] = json!([{"id": "skip", "name": "Skip", "kind": "reject_once"}]);
        asks
    };
    app.stands_there("c", secret("/home/a/.env"));
    assert!(app.sees("where it goes") && app.sees("own words"));
    let line = app.cx.debug_bounds("where it goes").unwrap();
    assert!(line.size.height < px(30.), "a line of its own: {line:?}");
    app.stands_there("c", secret(&"x".repeat(2_000)));
    app.waits_a_while();
    assert!(!app.sees("own words"), "not all of it can be shown");
    app.clicks("answer Skip");
    let acts = app.acts();
    assert!(
        matches!(&acts[..], [MachineAct::Answer { option: Some(option), .. }] if option == "skip"),
        "{acts:?}"
    );
}

#[gpui::test]
fn what_couldnt_be_sent_stands_in_the_box_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let answers = app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    *answers.borrow_mut() = Box::new(|_| {
        let gone = loft_protocol::ErrorCode::Conflict;
        Err(ErrorBody::new(gone, "The connection to Mac mini dropped."))
    });
    app.clicks("chat c on Mac mini");
    app.hears_chat("c", said("c", "chats"));
    app.stands_there(
        "c",
        json!({"title": "c", "agent": "fake", "agent_name": "Fake", "status": "ready"}),
    );
    app.types_there("Good morning");
    app.strikes("enter");
    assert_eq!(app.acts().len(), 1);
    *answers.borrow_mut() = Box::new(|_| Ok(Response::Ok));
    app.strikes("enter");
    let acts = app.acts();
    assert!(
        matches!(&acts[..], [MachineAct::Send { text, .. }] if text == "Good morning"),
        "{acts:?}"
    );
}

#[gpui::test]
fn a_project_there_has_its_threads_beside_its_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({"projects": [notes()]}))]);
    app.clicks("project Field Notes on Mac mini");
    assert_eq!(app.title(), "Field Notes, on Mac mini");
    app.hears_chat("own", said("own", "there:mini-key:NOTES"));
    assert!(app.sees("thread Fix it there"));
    assert!(
        !app.sees("thread Done one there"),
        "what is done is folded away"
    );
    app.clicks("thread Fix it there");
    app.hears_chat("fix", said("fix", "there:mini-key:NOTES"));
    assert!(app.sees("back to the threads"));
    app.types_there("Go on");
    app.strikes("enter");
    let acts = app.acts();
    assert!(
        matches!(&acts[..], [MachineAct::Send { chat, .. }] if chat.as_deref() == Some("fix")),
        "{acts:?}"
    );
    // Back to the threads, then ⌘W closes the page.
    app.strikes("escape");
    assert!(app.sees("thread Fix it there"));
    app.strikes("secondary-w");
    assert_eq!(app.place(), None);
}

/// The unified chat and ask components draw a paired machine's chat, and every id it has stays on that machine.
#[gpui::test]
fn paired_machine_views_share_the_chat_parts_and_keep_remote_ids_scoped(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({
        "projects": [notes()], "chats": [row("c", json!({}))],
    }))]);
    app.clicks("project Field Notes on Mac mini");
    app.hears_chat("own", said("own", "there:mini-key:NOTES"));
    assert!(app.sees("thread Fix it there"));
    let scoped = |app: &Shown| {
        app.store.read_with(app.cx, |store, _| {
            store.selected.is_none()
                && store.workspace.threads.is_empty()
                && !store.threads.contains_key(&there("own"))
                && store.known_there(&there("own")).is_some()
        })
    };
    assert!(
        scoped(&app),
        "a chat there is never a local thread or selected"
    );
    // Its permission card is the shared one, answered through the machine's own act.
    app.stands_there("own", permission(json!({})));
    app.acts();
    app.waits_a_while();
    assert!(app.sees("answer Allow") && app.sees("answer Deny"));
    app.clicks("answer Allow");
    let acts = app.acts();
    assert!(
        matches!(
            &acts[..],
            [MachineAct::Answer {
                chat,
                request,
                option: Some(option),
                ..
            }] if chat == "own" && request == "r" && option == "opt-yes"
        ),
        "{acts:?}"
    );
    assert!(
        scoped(&app),
        "answering it leaves every id on its own machine"
    );
}

/// A question of the agent's, as the machine writes it.
fn permission(more: Value) -> Value {
    let mut tool =
        json!({"id": "r", "title": "rm -r build", "kind": "execute", "status": "pending"});
    for (key, value) in more.as_object().unwrap() {
        tool[key] = value.clone();
    }
    json!({
        "title": "c", "agent": "fake", "agent_name": "Fake", "status": "needsYou",
        "ask": {"id": "r", "tool": tool, "options": [
            {"id": "opt-yes", "name": "Allow", "kind": "allow_once"},
            {"id": "opt-no", "name": "Deny", "kind": "reject_once"},
        ]},
    })
}

fn asks_first(app: &mut Shown, more: Value) -> Answers {
    let answers = app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.clicks("chat c on Mac mini");
    app.hears_chat("c", said("c", "chats"));
    app.stands_there("c", permission(more));
    app.acts();
    answers
}

#[gpui::test]
fn a_yes_goes_to_the_machine_once_and_with_its_own_button(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    app.clicks("answer Allow");
    assert_eq!(app.acts(), [], "a press meant for what was there before");
    app.waits_a_while();
    app.clicks("answer Allow");
    let acts = app.acts();
    let [
        MachineAct::Answer {
            chat,
            request,
            option,
            words,
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!((&**chat, &**request), ("c", "r"));
    assert_eq!((option.as_deref(), words), (Some("opt-yes"), &None));
    app.waits_a_while();
    app.clicks("answer Allow");
    app.clicks("answer Deny");
    assert_eq!(app.acts(), [], "answered once");
}

#[gpui::test]
fn what_a_machine_asks_can_be_read_and_answered(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let chats = json!({"chats": [row("c", json!({}))]});
    app.has_machines(vec![machine(chats)]);
    // (And when it was used last, which is another month in another time zone.)
    let names = app.tree().names();
    let row = names.iter().find(|name| name.starts_with("c, ")).unwrap();
    app.reader_presses(row);
    app.hears_chat("c", said("c", "chats"));
    app.stands_there("c", permission(json!({"isCut": true})));
    app.acts();
    app.waits_a_while();
    let tree = format!("{:?}", app.tree().names());
    for words in ["Run this command?", "rm -r build", "Not all of it can be"] {
        assert!(tree.contains(words), "{words} isn't in {tree}");
    }
    app.reader_presses("Deny");
    assert!(matches!(&app.acts()[..], [MachineAct::Answer { .. }]));
}

#[gpui::test]
fn an_answer_that_wasnt_taken_can_be_given_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let answers = asks_first(&mut app, json!({}));
    *answers.borrow_mut() = Box::new(|_| {
        Err(ErrorBody::new(
            loft_protocol::ErrorCode::Conflict,
            "Not now.",
        ))
    });
    app.waits_a_while();
    app.clicks("answer Deny");
    assert_eq!(app.acts().len(), 1);
    app.waits_a_while();
    app.clicks("answer Deny");
    assert_eq!(app.acts().len(), 1);
}

#[gpui::test]
fn what_isnt_shown_whole_has_no_yes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({"isCut": true}));
    assert!(!app.sees("answer Allow"));
    assert!(app.sees("answer Deny"));
}

/// An agent there wants to change its project.
fn wants(id: &str, change: Value) -> Value {
    let mut asks = question(id, 0, false);
    let text = "Add Parcels to Shop?";
    asks["ask"]["question"] = json!({
        "text": text, "options": [], "multiSelect": false, "allowsOther": false, "isSecret": false, "positionIndex": 0,
        "positionCount": 1, "change": change,
    });
    asks
}

fn parcels(keys: &[&str]) -> Value {
    json!({"project": "Shop", "tool": {"name": "Parcels", "target": "npx parcels", "isProgram": true, "keys": keys}})
}

#[gpui::test]
fn a_change_an_agent_there_asks_for_is_allowed_on_its_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let answers = asks_first(&mut app, json!({}));
    app.stands_there("c", wants("q", parcels(&["PARCELS_KEY"])));
    assert!(app.sees("change card") && !app.sees("own words"));
    app.waits_a_while();
    app.clicks("change yes");
    assert_eq!(app.acts(), [], "its key is missing");
    app.clicks("change key 0");
    app.types_there("one");
    *answers.borrow_mut() = Box::new(|_| {
        let code = loft_protocol::ErrorCode::Conflict;
        Err(ErrorBody::new(code, "It didn't answer."))
    });
    let yes = MachineAct::Approve {
        chat: "c".into(),
        request: "q".into(),
        keys: [(
            "PARCELS_KEY".into(),
            loft_protocol::SecretString::new("one"),
        )]
        .into(),
    };
    app.clicks("change yes");
    assert_eq!(app.acts(), std::slice::from_ref(&yes));
    assert!(app.sees("change problem"));
    *answers.borrow_mut() = Box::new(|_| Ok(Response::Ok));
    app.waits_a_while();
    app.clicks("change yes");
    app.clicks("change no");
    assert_eq!(app.acts(), [yes], "once, with the key that was typed");
    // It is another change now: nothing that was typed for the first goes to it.
    app.stands_there("c", wants("q", parcels(&["OTHER_KEY"])));
    app.waits_a_while();
    app.clicks("change yes");
    assert_eq!(app.acts(), []);
    app.clicks("change no");
    let no = MachineAct::Answer {
        chat: "c".into(),
        request: "q".into(),
        option: Some(aere_wire::SKIP.into()),
        words: None,
    };
    assert_eq!(app.acts(), [no]);
    app.stands_there("c", permission(json!({})));
    assert!(!app.sees("change card") && app.sees("answer Allow"));
}

#[gpui::test]
fn a_change_there_that_cant_be_shown_whole_has_no_yes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    let long = "x\n".repeat(31_000);
    let unknown = json!({"role": "reviewer", "agent": "codex", "old": "Automatic", "new": "GPT-6"});
    for (id, change) in [
        (
            "a",
            json!({"project": "Shop", "instructions": {"old": "", "new": long}}),
        ),
        ("b", json!({"project": "Shop", "models": [unknown]})),
        ("c", json!({"project": "Shop"})),
    ] {
        app.stands_there("c", wants(id, change));
        app.waits_a_while();
        assert!(app.sees("change card") && !app.sees("change yes"), "{id}");
        assert!(app.sees("change no"), "{id}");
    }
    let mut cut = wants("d", parcels(&[]));
    cut["ask"]["tool"]["isCut"] = json!(true);
    app.stands_there("c", cut);
    assert!(app.sees("change no") && !app.sees("change yes"));
}

#[gpui::test]
fn a_change_there_is_undone_on_its_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    asks_first(&mut app, json!({}));
    let mut chat = serde_json::to_value(said("c", "chats")).unwrap();
    let kind = json!({"projectChange": {
        "project": "A3B0C1D2-1111-4222-8333-444455556666", "record": "B3B0C1D2-1111-4222-8333-444455556666",
        "words": "Parcels added to Shop", "state": "done",
    }});
    let card = "C3B0C1D2-1111-4222-8333-444455556666";
    chat["items"].as_array_mut().unwrap().push(json!({
        "id": "line", "thread_id": there("c"), "turn_id": null, "ordinal": 9, "status": "completed", "updated_at_ms": 0,
        "body": {"kind": "card", "card": {"id": card, "kind": kind}, "words": "Parcels added to Shop"},
    }));
    app.hears_chat("c", serde_json::from_value(chat).unwrap());
    app.waits_a_while();
    app.acts();
    app.clicks("undo change");
    let undo = MachineAct::Card {
        chat: "c".into(),
        card: card.into(),
        action: Some("undo".into()),
        words: None,
    };
    assert_eq!(app.acts(), [undo]);
}

fn question(id: &str, at: i64, before: bool) -> Value {
    json!({
        "title": "c", "agent": "fake", "agent_name": "Fake", "status": "needsYou",
        "ask": {
            "id": id, "options": [], "tool": {"id": id, "title": "", "kind": "other", "status": "pending"},
            "question": {
                "text": "Which one?", "options": [{"label": "First"}, {"label": "Second"}], "multiSelect": false, "allowsOther": true,
                "isSecret": false, "positionIndex": at, "positionCount": 2, "answeredBefore": before,
            },
        },
    })
}

#[gpui::test]
fn a_question_there_is_answered_in_words(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.clicks("chat c on Mac mini");
    app.hears_chat("c", said("c", "chats"));
    app.stands_there("c", question("q", 0, false));
    app.waits_a_while();
    app.clicks("choice 0");
    if app.sees("send answers") {
        app.clicks("send answers");
    }
    let acts = app.acts();
    let [
        MachineAct::Answer {
            request,
            option,
            words,
            ..
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!((&**request, option.as_deref()), ("q", Some("choice.0")));
    assert_eq!(words, &None);
    // The next of the two comes under the same name, and is a question of its own.
    app.stands_there("c", question("q", 1, false));
    app.waits_a_while();
    app.clicks("choice 1");
    if app.sees("send answers") {
        app.clicks("send answers");
    }
    let acts = app.acts();
    let [MachineAct::Answer { option, .. }] = &acts[..] else {
        panic!("{acts:?}")
    };
    assert_eq!(option.as_deref(), Some("choice.1"));
    // And one that is gone takes its form with it.
    app.stands_there(
        "c",
        json!({"title": "c", "agent": "fake", "agent_name": "Fake", "status": "working"}),
    );
    assert!(!app.sees("choice 0"));
}

#[gpui::test]
fn a_new_chat_there_begins_with_its_first_message(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({}))]);
    app.store
        .update(app.cx, |store, cx| store.begins_there(MINI, cx));
    app.draws();
    assert!(app.place().is_some());
    app.types_there("Look around");
    app.strikes("enter");
    let acts = app.acts();
    let [
        MachineAct::NewChat {
            agent,
            text,
            folder,
            ..
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!(
        (agent.as_ref().map(|a| a.as_str()), &**text, folder),
        (Some("fake"), "Look around", &None)
    );
}

/// "New Thread" is never one in a project of this machine then.
#[gpui::test]
fn a_new_thread_while_something_there_is_open_isnt_made_here(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(
        json!({"projects": [notes()], "chats": [row("alone", json!({}))]}),
    )]);
    let is_here =
        |r: &Request| matches!(r, Request::CreateThread { .. } | Request::CreateChat { .. });
    for (chat, opens_another) in [("alone", true), ("own", false)] {
        app.store
            .update(app.cx, |store, cx| store.open_there(&there(chat), cx));
        app.draws();
        let before = app.place();
        assert!(before.is_some());
        built::sent();
        app.view.update(app.cx, |view, cx| view.new_pane(cx));
        app.draws();
        assert!(!built::sent().iter().any(is_here), "{chat}");
        let next_in_new_pane = |s: &AppStore, _: &App| s.next_in_new_pane;
        assert!(!app.store.read_with(app.cx, next_in_new_pane), "{chat}");
        assert!(app.place().is_some());
        assert_eq!(app.place() != before, opens_another, "{chat}");
    }
}

#[gpui::test]
fn a_project_is_made_there_in_a_folder_of_its(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let answers = app.has_machines(vec![machine(json!({}))]);
    let folder = |name: &str| MachineFolder {
        path: format!("/Users/a/{name}"),
        name: name.into(),
        is_git: true,
    };
    *answers.borrow_mut() = Box::new(move |act| match act {
        MachineAct::Folders { path } => Ok(Response::MachineFolders {
            folders: MachineFolders {
                path: Some(path.clone().unwrap_or_else(|| "/Users/a".into())),
                parent: None,
                recent: vec![folder("recent")],
                folders: vec![folder("code"), folder("music")],
                is_cut: false,
                problem: None,
            },
        }),
        _ => Ok(Response::Ok),
    });
    new_project(&mut app);
    assert!(app.sees("where Mac mini"));
    app.clicks("other folder");
    app.comes_to_rest();
    app.clicks("folder music");
    app.clicks("use folder");
    app.comes_to_rest();
    app.acts();
    // The folder's name does while there is no other.
    app.clicks("create project");
    let acts = app.acts();
    let [
        MachineAct::AddProject {
            folder, name, id, ..
        },
    ] = &acts[..]
    else {
        panic!("{acts:?}")
    };
    assert_eq!((&**folder, &**name), ("/Users/a/music", "music"));
    // It is opened as soon as the machine has it.
    assert_eq!(app.place(), None);
    let mut made = notes();
    made["id"] = json!(id);
    app.hears_machines(vec![machine(json!({"projects": [made]}))]);
    assert_eq!(app.title(), "Field Notes, on Mac mini");
}

#[gpui::test]
fn only_a_few_chats_are_kept_and_only_whats_on_the_screen_is_followed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let chats: Vec<_> = (0..9).map(|n| row(&format!("c{n}"), json!({}))).collect();
    app.has_machines(vec![machine(json!({"chats": chats}))]);
    for n in 0..9 {
        app.store.update(app.cx, |store, cx| {
            store.open_there(&there(&format!("c{n}")), cx)
        });
        app.draws();
    }
    let kept = app.store.read_with(app.cx, |store, _| store.kept_there());
    assert_eq!(kept, 4);
}

#[gpui::test]
fn a_machine_that_is_taken_off_the_list_takes_its_page_with_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.clicks("chat c on Mac mini");
    assert!(app.place().is_some());
    app.hears_machines(vec![]);
    assert_eq!(app.place(), None);
}

#[gpui::test]
fn what_was_here_before_comes_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.has_project(
        3,
        vec![
            super::project::member("one", "one", json!({})),
            super::project::member("two", "two", json!({})),
        ],
    );
    app.store.update(app.cx, |store, cx| {
        store.select_thread(id("one"), cx);
        store.layout = vec![vec![id("one")], vec![id("two")]];
    });
    app.draws();
    app.clicks("chat c on Mac mini");
    assert_eq!(app.selected(), None);
    app.strikes("secondary-w");
    let panes = |app: &Shown| app.store.read_with(app.cx, |store, _| store.panes());
    assert_eq!(panes(&app), [id("one"), id("two")]);
    assert_eq!(app.selected(), Some(id("one")));
    // Also when that machine is taken off the list, but nothing that went meanwhile.
    app.clicks("chat c on Mac mini");
    app.hears_of("one", |thread| {
        thread.status = loft_protocol::ThreadStatus::Archived
    });
    app.hears_machines(vec![]);
    assert_eq!(panes(&app), [id("two")]);
    assert_eq!(app.selected(), Some(id("two")));
}

#[gpui::test]
fn nothing_goes_on_where_nobody_hears_of_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut one = json!({"chats": [row("c", json!({}))]});
    app.has_machines(vec![machine(one.clone())]);
    app.clicks("chat c on Mac mini");
    let mut works = said("c", "chats");
    if let Snapshot::Thread { turns, .. } = &mut works {
        let turn = json!({"id": "t", "thread_id": there("c"), "ordinal": 0, "status": "running", "started_at_ms": 1_000});
        turns.push(serde_json::from_value(turn).unwrap());
    }
    app.hears_chat("c", works);
    let counts = |app: &Shown| {
        (app.store).read_with(app.cx, |store, cx| store.counts_there(&there("c"), cx))
    };
    assert!(counts(&app));
    one["state"] = json!({"kind": "trouble", "why": "asleep"});
    app.hears_machines(vec![machine(one.clone())]);
    assert!(!counts(&app), "it sleeps");
    one["state"] = json!({"kind": "on"});
    app.hears_machines(vec![machine(one)]);
    assert!(counts(&app), "it is back");
    app.strikes("secondary-w");
    assert!(!counts(&app), "it isn't on the screen");
}

fn new_project(app: &mut Shown) {
    let store = app.store.clone();
    app.cx.update(|window, cx| {
        crate::project::sheet::new_project_on(&store, Some(MINI.into()), window, cx)
    });
    app.comes_to_rest();
    app.acts();
}

#[gpui::test]
fn return_makes_a_project_only_when_it_can_be_made(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let answers = app.has_machines(vec![machine(json!({"needs_folder": true}))]);
    let folder = json!({"path": "/home/a/code", "name": "code", "is_git": false});
    let folder: MachineFolder = serde_json::from_value(folder).unwrap();
    *answers.borrow_mut() = Box::new(move |act| match act {
        MachineAct::Folders { .. } => Ok(Response::MachineFolders {
            folders: MachineFolders {
                path: Some("/home/a".into()),
                parent: None,
                recent: vec![folder.clone()],
                folders: vec![],
                is_cut: false,
                problem: None,
            },
        }),
        _ => Err(ErrorBody::new(
            loft_protocol::ErrorCode::Conflict,
            "Not there.",
        )),
    });
    new_project(&mut app);
    app.strikes("enter");
    app.types_there("Shed");
    app.strikes("enter");
    assert_eq!(app.acts(), [], "it needs a folder");
    assert!(app.sees("create project"), "and stays open");
    app.clicks("folder code");
    app.strikes("enter");
    assert_eq!(app.acts().len(), 1);
    app.comes_to_rest();
    assert!(app.sees("create project"), "it says why it wasn't made");
}

/// A machine may take its time. What the person does meanwhile isn't interrupted.
#[gpui::test]
fn a_project_that_comes_late_doesnt_open_by_itself(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![machine(json!({}))]);
    new_project(&mut app);
    app.types_there("Shed");
    built::is_on_its_way();
    app.clicks("create project");
    let acts = app.acts();
    let [MachineAct::AddProject { id, .. }] = &acts[..] else {
        panic!("{acts:?}")
    };
    app.strikes("escape");
    app.comes_to_rest();
    assert!(!app.sees("create project"));
    built::arrives();
    let mut made = notes();
    made["id"] = json!(id);
    app.hears_machines(vec![machine(json!({"projects": [made]}))]);
    assert_eq!(app.place(), None);
}

#[gpui::test]
fn return_uses_the_folder_that_was_picked(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let answers = app.has_machines(vec![machine(json!({}))]);
    let folder = |name: &str| MachineFolder {
        path: format!("/Users/a/{name}"),
        name: name.into(),
        is_git: false,
    };
    *answers.borrow_mut() = Box::new(move |act| match act {
        MachineAct::Folders { path } => Ok(Response::MachineFolders {
            folders: MachineFolders {
                path: Some(path.clone().unwrap_or_else(|| "/Users/a".into())),
                parent: None,
                recent: vec![],
                folders: vec![folder("code")],
                is_cut: false,
                problem: None,
            },
        }),
        _ => Ok(Response::Ok),
    });
    new_project(&mut app);
    app.clicks("other folder");
    app.comes_to_rest();
    app.strikes("enter");
    app.comes_to_rest();
    assert!(app.sees("use folder"), "not the whole home folder");
    app.clicks("folder code");
    app.strikes("enter");
    app.comes_to_rest();
    assert!(!app.sees("use folder"));
    app.clicks("create project");
    let acts = app.acts();
    assert!(
        matches!(&acts[..], [MachineAct::AddProject { folder, .. }] if folder == "/Users/a/code"),
        "{acts:?}"
    );
}

#[gpui::test]
fn a_new_project_is_asked_where_it_lives_only_with_other_machines(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let opens = |app: &mut Shown| {
        app.view.clone().update_in(app.cx, |view, window, cx| {
            view.new_project(vec![], None, window, cx)
        });
        app.comes_to_rest();
    };
    let answers = app.has_machines(vec![]);
    opens(&mut app);
    assert!(app.sees("project sheet") && !app.sees("where Mac mini"));
    app.strikes("escape");
    app.comes_to_rest();
    app.hears_machines(vec![machine(json!({}))]);
    opens(&mut app);
    assert!(app.sees("where Mac mini") && !app.sees("other folder"));
    let folder =
        |name: &str| json!({"path": format!("/Users/a/{name}"), "name": name, "is_git": false});
    let folders = json!({"path": "/Users/a", "recent": [folder("code"), folder("music")], "folders": [], "is_cut": false});
    let folders: MachineFolders = serde_json::from_value(folders).unwrap();
    *answers.borrow_mut() = Box::new(move |act| match act {
        MachineAct::Folders { .. } => Ok(Response::MachineFolders {
            folders: folders.clone(),
        }),
        _ => Err(ErrorBody::new(
            loft_protocol::ErrorCode::Conflict,
            "Its disk is full.",
        )),
    });
    app.clicks("where Mac mini");
    app.comes_to_rest();
    app.acts();
    // Another folder brings its own name, but not over one that was typed.
    app.clicks("folder code");
    app.clicks("folder music");
    app.clicks("create project");
    let acts = app.acts();
    let [MachineAct::AddProject { name, icon, .. }] = &acts[..] else {
        panic!("{acts:?}")
    };
    assert_eq!(name, "music");
    assert!(icon.as_ref().is_some_and(|icon| icon.starts_with("stamp:")));
    app.comes_to_rest();
    assert!(app.sees("project sheet"), "it says why it couldn't be made");
    // The machine is taken off the list: it is a project here again.
    app.hears_machines(vec![]);
    app.comes_to_rest();
    assert!(app.sees("project sheet") && !app.sees("other folder"));
    built::sent();
    app.clicks("create project");
    app.comes_to_rest();
    let sent = built::sent();
    assert!(
        sent.iter()
            .any(|it| matches!(it, Request::NewProject { name, .. } if name == "music")),
        "{sent:?}"
    );
}

/// In a window on another computer, where folders are looked for by name.
#[gpui::test]
fn return_in_the_search_for_a_folder_makes_no_project(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_machines(vec![]);
    app.store
        .update(app.cx, |store, _| store.remote = Some("shed".into()));
    app.view.clone().update_in(app.cx, |view, window, cx| {
        view.new_project(vec![], None, window, cx)
    });
    app.comes_to_rest();
    app.types_there("Shed");
    let is_made = |it: &Request| matches!(it, Request::NewProject { name, .. } if name == "Shed");
    // (From the name on to the search.)
    app.strikes("tab");
    app.types_there("co");
    app.strikes("enter");
    app.comes_to_rest();
    let sent = built::sent();
    assert!(!sent.iter().any(is_made), "{sent:?}");
    app.strikes("shift-tab enter");
    app.comes_to_rest();
    let sent = built::sent();
    assert!(sent.iter().any(is_made), "{sent:?}");
}

#[gpui::test]
fn a_chat_there_says_where_it_works_and_is_told_to_end_that(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.has_machines(vec![machine(json!({"chats": [row("c", json!({}))]}))]);
    app.clicks("chat c on Mac mini");
    app.hears_chat("c", said("c", "chats"));
    let works_on = |app: &mut Shown, all: Value| {
        let state = json!({
            "title": "c", "agent": "fake", "agent_name": "Fake", "status": "ready", "on_machines": all,
        });
        app.stands_there("c", state);
    };
    works_on(&mut app, json!([]));
    assert!(!app.sees("Works on Studio"));
    works_on(&mut app, json!([{"id": "of-its-own", "name": "Studio"}]));
    app.acts();
    app.clicks("Works on Studio");
    app.plays(1_000);
    let away = gpui::point(px(5.), px(5.));
    (app.cx).simulate_mouse_move(away, None, gpui::Modifiers::default());
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    let (chat, machine) = ("c".to_owned(), "of-its-own".to_owned());
    assert_eq!(app.acts(), [MachineAct::StopWork { chat, machine }]);
}

#[path = "machines_terminals_tests.rs"]
mod terminals;
