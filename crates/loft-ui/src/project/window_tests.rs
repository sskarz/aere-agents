// Changed for Aere Agents: new here.
//! A project's page in the whole window: its coordinator's chat, the cards in it, its threads beside it, and its row in the sidebar.
//! What takes work is counted, not timed.

use super::*;
use loft_protocol::{CardPress, EventEnvelope, Item, Request, RequestId, Thread};

const COORDINATOR: &str = "coordinator";
const HELPER: &str = "0b6c7e52-3a1f-4c49-9e0c-6e8a5d2f1b34";
const REQUEST: &str = "a3b0c1d2-1111-4222-8333-444455556666";

/// A thread of the project, with what it has besides.
fn member(id: &str, title: &str, more: Value) -> Thread {
    let mut thread = json!({
        "id": id, "project_id": "p", "title": title, "harness": "fake", "model": null, "interaction_mode": "ask",
        "cwd": "/", "status": "idle", "created_at_ms": 0, "updated_at_ms": 0, "started_at_ms": 1,
        "role": {"kind": "thread", "number": 1, "started_by": "coordinator"},
    });
    for (key, value) in more.as_object().unwrap() {
        thread[key] = value.clone();
    }
    serde_json::from_value(thread).unwrap()
}

/// What the coordinator's chat says of the thread, as the engine writes it.
fn card(kind: Value) -> Item {
    let body = json!({"kind": "card", "card": {"id": REQUEST.to_uppercase(), "kind": kind}, "words": "A card."});
    serde_json::from_value(json!({
        "id": "card", "thread_id": COORDINATOR, "turn_id": null, "ordinal": 1_000, "status": "completed", "body": body,
        "updated_at_ms": 0,
    }))
    .unwrap()
}

fn permission(tool: &str, kind: &str, answer: Option<&str>) -> Item {
    let mut asks = json!({
        "thread": HELPER.to_uppercase(), "threadTitle": "Fix it", "requestID": REQUEST.to_uppercase(), "tool": tool,
        "toolKind": kind, "offersAlways": false,
    });
    if let Some(answer) = answer {
        asks["answer"] = json!(answer);
    }
    card(json!({"permission": asks}))
}

fn question() -> Item {
    let option = |label: &str| json!({"label": label});
    card(json!({"question": {
        "thread": HELPER.to_uppercase(), "threadTitle": "Fix it", "requestID": REQUEST.to_uppercase(),
        "question": {
            "text": "Which one?", "options": [option("First"), option("Second")], "multiSelect": false,
            "allowsOther": true, "isSecret": false, "positionIndex": 0, "positionCount": 1,
        },
    }}))
}

impl Shown<'_> {
    /// The project, its coordinator's chat with so many rows, and its threads.
    fn has_project(&mut self, rows: usize, threads: Vec<Thread>) {
        let mut said = chat(COORDINATOR, rows);
        let Snapshot::Thread { thread, .. } = &mut said else {
            unreachable!()
        };
        *thread = member(
            COORDINATOR,
            "Coordinator",
            json!({"role": {"kind": "coordinator"}, "status": "running"}),
        );
        let coordinator = thread.clone();
        let project = json!({"id": "p", "name": "Garden", "root_path": "/", "created_at_ms": 0});
        self.store.update(self.cx, |store, cx| {
            store.workspace.projects = vec![serde_json::from_value(project).unwrap()];
            store.workspace.threads = threads;
            store.workspace.threads.push(coordinator);
            let state = store.ensure_thread(&id(COORDINATOR), cx);
            state.update(cx, |state, cx| state.apply_snapshot(said, cx));
            cx.notify();
        });
        self.draws();
    }

    /// The engine sent this item of the coordinator's chat, new or changed.
    fn gets_card(&mut self, item: Item) {
        self.state(COORDINATOR).update(self.cx, |state, cx| {
            let seq = state.model.as_ref().unwrap().seq + 1;
            let event = loft_protocol::Event::ItemUpserted { item };
            state.apply_event(
                &EventEnvelope {
                    seq,
                    at_ms: 0,
                    event,
                },
                cx,
            );
        });
        self.draws();
    }

    /// Something of a thread changed.
    fn hears_of(&mut self, name: &str, change: impl FnOnce(&mut Thread)) {
        self.store.update(self.cx, |store, cx| {
            let mut threads = store.workspace.threads.iter_mut();
            change(threads.find(|t| t.id == id(name)).unwrap());
            cx.notify();
        });
        self.draws();
    }

    fn sees(&mut self, what: &'static str) -> bool {
        self.cx.debug_bounds(what).is_some()
    }

    fn hovers(&mut self, what: &'static str) -> gpui::Point<gpui::Pixels> {
        let bounds = self.cx.debug_bounds(what);
        let at = bounds.unwrap_or_else(|| panic!("no {what}")).center();
        self.cx
            .simulate_mouse_move(at, None, gpui::Modifiers::default());
        self.draws();
        at
    }

    fn clicks(&mut self, what: &'static str) {
        let at = self.hovers(what);
        self.cx.simulate_click(at, gpui::Modifiers::default());
        self.draws();
    }

    fn selected(&self) -> Option<ThreadId> {
        self.store
            .read_with(self.cx, |store, _| store.selected.clone())
    }

    /// The presses on cards since it was asked last, and nothing else that was asked of the engine.
    fn presses(&mut self) -> Vec<CardPress> {
        self.cx.run_until_parked();
        let presses = built::sent()
            .into_iter()
            .filter_map(|request| match request {
                Request::PressCard {
                    project_id,
                    thread_id,
                    request_id,
                    press,
                } => {
                    assert_eq!(project_id.as_str(), "p");
                    assert_eq!(thread_id, id(HELPER));
                    assert_eq!(request_id, RequestId(REQUEST.into()));
                    Some(press)
                }
                _ => None,
            });
        presses.collect()
    }
}

fn helper(more: Value) -> Thread {
    member(HELPER, "Fix it", more)
}

#[gpui::test]
fn a_projects_row_opens_its_page_with_its_threads_beside_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "running"}))]);
    app.gets("plain", 3);
    app.opens("plain");
    assert!(app.sees("project Garden"));
    // Neither its threads nor its own chat stand among the chats.
    assert!(!app.sees("chat Fix it") && !app.sees("chat Garden") && !app.sees("chat Coordinator"));
    assert!(
        !app.sees("project thread Fix it"),
        "a chat has no threads beside it"
    );

    app.clicks("project Garden");
    assert_eq!(app.selected(), Some(id(COORDINATOR)));
    // (The panel slides out.)
    app.plays(1_000);
    let shown = app.cx.debug_bounds("project thread Fix it").unwrap();
    assert!(shown.size.width > px(300.), "{shown:?}");

    app.clicks("project thread Fix it");
    assert_eq!(app.selected(), Some(id(HELPER)));
    assert!(!app.sees("project thread Fix it"));
}

#[gpui::test]
fn a_project_without_a_chat_asks_the_engine_for_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.clear();
        cx.notify();
    });
    app.draws();
    built::sent();
    app.clicks("project Garden");
    let sent = built::sent();
    let asked = sent.iter().any(
        |r| matches!(r, Request::OpenCoordinator { project_id, .. } if project_id.as_str() == "p"),
    );
    assert!(asked, "{sent:?}");
}

#[gpui::test]
fn a_thread_that_needs_the_person_stands_in_the_sidebar_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "running"}))]);
    assert!(!app.sees("chat Fix it"));
    app.hears_of(HELPER, |t| t.status = ThreadStatus::WaitingApproval);
    assert!(app.sees("chat Fix it"));
    app.clicks("chat Fix it");
    assert_eq!(app.selected(), Some(id(HELPER)));
}

#[gpui::test]
fn a_threads_page_leads_back_to_the_project(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.gets(HELPER, 3);
    app.hears_of(HELPER, |t| *t = helper(json!({})));
    app.state(HELPER).update(app.cx, |state, _| {
        state.model.as_mut().unwrap().thread = helper(json!({}));
    });
    app.opens(HELPER);
    app.clicks("to the project");
    assert_eq!(app.selected(), Some(id(COORDINATOR)));
}

#[gpui::test]
fn only_the_threads_on_the_screen_are_built_however_many_there_are(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let many = |count: usize| {
        let threads = (0..count).map(|n| {
            member(
                &format!("t{n}"),
                &format!("Thread {n}"),
                json!({"updated_at_ms": n}),
            )
        });
        threads.collect::<Vec<_>>()
    };
    let mut built_of = |count: usize| {
        app.has_project(3, many(count));
        app.opens(COORDINATOR);
        app.gets("plain", 3);
        app.opens("plain");
        let built = |count| {
            let lines = (0..count).map(|n| built::take(&id(&format!("t{n}")), "line"));
            lines.filter(|built| *built > 0).count()
        };
        built(count);
        app.opens(COORDINATOR);
        built(count)
    };
    let (some, more) = (built_of(60), built_of(1_200));
    assert!(some > 5 && some < 40, "{some}");
    assert_eq!(some, more);
}

#[gpui::test]
fn an_agent_that_writes_builds_no_line_of_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(30, vec![helper(json!({"status": "running"}))]);
    app.opens(COORDINATOR);
    app.plays(1_000);
    app.writes(COORDINATOR, 1);
    assert!(built::take(&id(HELPER), "line") > 0);
    app.writes(COORDINATOR, 20);
    let [rows, _] = app.built(COORDINATOR);
    assert!(rows > 0, "the chat is drawn");
    assert_eq!(built::take(&id(HELPER), "line"), 0);
    // But when the thread itself changes.
    app.hears_of(HELPER, |t| t.status = ThreadStatus::Idle);
    assert!(built::take(&id(HELPER), "line") > 0);
}

#[gpui::test]
fn a_command_is_allowed_on_its_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.presses();
    app.gets_card(permission("Run: ls", "execute", None));
    // Not with a press that was meant for what was there before.
    app.clicks("card Allow Once");
    assert_eq!(app.presses(), []);
    app.waits(1_000);
    app.clicks("card Allow Once");
    assert_eq!(app.presses(), [CardPress::AllowOnce]);
    app.waits(4_000);
    app.clicks("card Deny");
    assert_eq!(app.presses(), [CardPress::Deny]);

    app.gets_card(permission("Run: ls", "execute", Some("Allowed once")));
    assert!(!app.sees("card Allow Once") && !app.sees("card Deny"));
}

#[gpui::test]
fn a_card_that_shows_only_a_part_cant_say_yes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    let cut = format!("Run: ls (more){}", aere_inbox::NOT_ALL);
    for (tool, kind) in [(cut.as_str(), "execute"), ("The plan", "plan")] {
        app.gets_card(permission(tool, kind, None));
        assert!(!app.sees("card Allow Once"), "{kind}");
        assert!(app.sees("card Deny"));
    }
    app.waits(1_000);
    app.clicks("card Open");
    assert_eq!(app.presses(), []);
    assert_eq!(app.selected(), Some(id(HELPER)));
}

#[gpui::test]
fn a_question_is_answered_on_its_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.presses();
    // It takes no keys: they are for the message to the coordinator.
    app.waits(1_000);
    app.cx.simulate_keystrokes("1 enter");
    assert_eq!(app.presses(), []);
    app.clicks("choice 1");
    app.clicks("send answers");
    let picked = CardPress::Choices { picked: vec![1] };
    assert_eq!(app.presses(), [picked]);
}

#[gpui::test]
fn a_picked_choice_stays_when_the_page_comes_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.gets("plain", 3);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.waits(1_000);
    app.clicks("choice 0");
    app.opens("plain");
    app.opens(COORDINATOR);
    app.waits(1_000);
    app.presses();
    app.clicks("send answers");
    assert_eq!(app.presses(), [CardPress::Choices { picked: vec![0] }]);
}

#[gpui::test]
fn a_thread_is_resolved_from_its_line_and_waits_behind_done(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(
        3,
        vec![helper(json!({})), member("other", "Other", json!({}))],
    );
    app.opens(COORDINATOR);
    built::sent();
    app.plays(1_000);
    app.hovers("project thread Fix it");
    app.clicks("resolve Fix it");
    assert_eq!(
        app.selected(),
        Some(id(COORDINATOR)),
        "the press was for the button alone"
    );
    let sent = built::sent();
    let resolves = Request::SetThreadResolved {
        thread_id: id(HELPER),
        resolved: true,
    };
    assert!(sent.contains(&resolves), "{sent:?}");

    let role =
        json!({"kind": "thread", "number": 1, "started_by": "coordinator", "resolved": true});
    app.hears_of(HELPER, |t| {
        t.role = Some(serde_json::from_value(role).unwrap())
    });
    assert!(!app.sees("project thread Fix it") && app.sees("project thread Other"));
    app.clicks("done");
    assert!(app.sees("project thread Fix it"));
}

#[gpui::test]
fn a_projects_own_chat_is_never_put_away(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    built::sent();
    app.store.update(app.cx, |store, cx| {
        store.set_done(id(COORDINATOR), true, cx);
    });
    let sent = built::sent();
    let away = |r: &Request| {
        matches!(
            r,
            Request::SetThreadResolved { .. } | Request::ArchiveThread { .. }
        )
    };
    assert!(!sent.iter().any(away), "{sent:?}");
}

#[gpui::test]
fn what_the_engine_told_the_coordinator_is_one_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    let from = json!({"who": "updates"});
    let mut item = card(json!({}));
    item.body = ItemBody::UserMessage {
        text: "Fix it is done. ".repeat(100),
        attachments: vec![],
        from: Some(serde_json::from_value(from).unwrap()),
    };
    app.gets_card(item);
    let height = |app: &mut Shown| {
        app.cx
            .debug_bounds("caught up")
            .expect("it shows")
            .size
            .height
    };
    assert!(height(&mut app) < px(30.));
}
