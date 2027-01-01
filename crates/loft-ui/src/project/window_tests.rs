// Changed for Aere Agents: new here.
//! A project's page in the whole window: its coordinator's chat, the cards in it, its threads beside it, and its row in the sidebar.
//! What takes work is counted, not timed.

mod beside_tests;
mod made_tests;
mod page_tests;

use super::*;
use loft_protocol::{
    Allowed, CardPress, EventEnvelope, Item, PullRequestState, Request, RequestId, SeenPull, Thread,
};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) const COORDINATOR: &str = "coordinator";
pub(super) const HELPER: &str = "0b6c7e52-3a1f-4c49-9e0c-6e8a5d2f1b34";
const REQUEST: &str = "a3b0c1d2-1111-4222-8333-444455556666";

/// A thread of the project, with what it has besides.
pub(super) fn member(id: &str, title: &str, more: Value) -> Thread {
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

pub(super) fn question() -> Item {
    asked(false, None)
}

fn asked(is_secret: bool, answer: Option<&str>) -> Item {
    let option = |label: &str| json!({"label": label});
    let mut card = card(json!({"question": {
        "thread": HELPER.to_uppercase(), "threadTitle": "Fix it", "requestID": REQUEST.to_uppercase(),
        "question": {
            "text": "Which one?", "options": [option("First"), option("Second")], "multiSelect": false,
            "allowsOther": true, "isSecret": is_secret, "positionIndex": 0, "positionCount": 1,
        },
    }}));
    if let (Some(answer), ItemBody::Card { card, .. }) = (answer, &mut card.body) {
        card["kind"]["question"]["answer"] = json!(answer);
    }
    card
}

/// A thread's last words, as a card of its own.
fn report(words: &str) -> Item {
    let mut item = card(json!({"report": {
        "thread": HELPER.to_uppercase(), "from": "Fix it", "text": words,
    }}));
    item.id = ItemId("report".into());
    item.ordinal += 1;
    item
}

impl Shown<'_> {
    /// The project, its coordinator's chat with so many rows, and its threads.
    pub(super) fn has_project(&mut self, rows: usize, threads: Vec<Thread>) {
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
    pub(super) fn gets_card(&mut self, item: Item) {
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
        self.cx.run_until_parked();
    }

    /// Something of a thread changed.
    pub(super) fn hears_of(&mut self, name: &str, change: impl FnOnce(&mut Thread)) {
        self.store.update(self.cx, |store, cx| {
            let mut threads = store.workspace.threads.iter_mut();
            change(threads.find(|t| t.id == id(name)).unwrap());
            cx.notify();
        });
        // (Nothing else is drawn again than what heard of it.)
        self.cx.run_until_parked();
    }

    pub(crate) fn sees(&mut self, what: &'static str) -> bool {
        self.cx.debug_bounds(what).is_some()
    }

    #[track_caller]
    pub(super) fn hovers(&mut self, what: &'static str) -> gpui::Point<gpui::Pixels> {
        let Some(bounds) = self.cx.debug_bounds(what) else {
            panic!("no {what}");
        };
        let at = bounds.center();
        self.cx
            .simulate_mouse_move(at, None, gpui::Modifiers::default());
        self.draws();
        at
    }

    #[track_caller]
    pub(crate) fn clicks(&mut self, what: &'static str) {
        let at = self.hovers(what);
        let bounds = self.cx.debug_bounds(what).map(|bounds| bounds.center());
        assert_eq!(bounds, Some(at), "{what} moved under the pointer");
        self.cx.simulate_click(at, gpui::Modifiers::default());
        self.draws();
    }

    fn leaves_the_list(&mut self) {
        let away = gpui::point(px(5.), px(5.));
        (self.cx).simulate_mouse_move(away, None, gpui::Modifiers::default());
        self.draws();
    }

    pub(super) fn selected(&self) -> Option<ThreadId> {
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
                Request::RespondRequest { .. } => panic!("answered in its thread"),
                _ => None,
            });
        presses.collect()
    }
}

pub(super) fn helper(more: Value) -> Thread {
    member(HELPER, "Fix it", more)
}

#[gpui::test]
fn a_projects_row_opens_its_page_with_its_threads_beside_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "running"}))]);
    app.gets("plain", 3);
    app.gets(HELPER, 3);
    app.opens("plain");
    app.plays(1_000);
    assert!(app.sees("project Garden"));
    // Neither its threads nor its own chat stand among the chats.
    assert!(!app.sees("chat Fix it") && !app.sees("chat Garden") && !app.sees("chat Coordinator"));
    assert!(
        !app.sees("project thread Fix it"),
        "a chat has no threads beside it"
    );

    app.clicks("project Garden");
    assert_eq!(app.selected(), Some(id(COORDINATOR)));
    let shown = app.cx.debug_bounds("project thread Fix it").unwrap();
    assert!(shown.size.width > px(300.), "{shown:?}");
    assert!(shown.right() <= px(1200.), "{shown:?}");

    // A thread opens over the list, beside the coordinator's chat.
    app.clicks("project thread Fix it");
    assert_eq!(app.selected(), Some(id(COORDINATOR)));
    assert!(app.sees("chat beside") && !app.sees("project thread Fix it"));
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
fn a_project_says_in_the_sidebar_how_much_of_it_needs_the_person(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "running"}))]);
    assert!(!app.sees("1 in Garden"));
    app.hears_of(HELPER, |t| t.status = ThreadStatus::WaitingApproval);
    assert!(app.sees("1 in Garden"));
    // Its threads are on its page, not among the chats.
    assert!(!app.sees("chat Fix it"));
    app.hears_of(COORDINATOR, |t| t.waits_for_person = true);
    assert!(app.sees("2 in Garden"));
    app.hears_of(HELPER, |t| t.status = ThreadStatus::Idle);
    assert!(app.sees("1 in Garden"));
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
                json!({"updated_at_ms": n, "status": "running"}),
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
            lines.sum::<usize>()
        };
        built(count);
        app.opens(COORDINATOR);
        built(count)
    };
    let (some, more) = (built_of(60), built_of(1_200));
    assert!(some > 5 && some < 80, "{some}");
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
    // From the left, the main one first.
    let mut left = |what| app.cx.debug_bounds(what).unwrap().left();
    let places = ["card Allow once", "card Deny", "card View"].map(&mut left);
    assert!(places.is_sorted() && places[0] < places[1] && places[1] < places[2]);
    // Not with a press that was meant for what was there before.
    app.clicks("card Allow once");
    assert_eq!(app.presses(), []);
    app.waits(1_000);
    app.clicks("card Allow once");
    assert_eq!(app.presses(), [CardPress::AllowOnce]);
    app.waits(4_000);
    app.clicks("card Deny");
    assert_eq!(app.presses(), [CardPress::Deny]);

    app.gets_card(permission("Run: ls", "execute", Some("Allowed once")));
    assert!(!app.sees("card Allow once") && !app.sees("card Deny"));
}

#[gpui::test]
fn what_a_threads_card_asks_can_be_read_and_answered(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.presses();
    app.gets_card(permission("Run: ls", "execute", None));
    app.waits(1_000);
    let tree = format!("{:?}", app.tree().names());
    for words in ["Needs you", "Run commands: ls"] {
        assert!(tree.contains(words), "{words} isn't in {tree}");
    }
    // (Its rows found their places only now.)
    app.waits(1_000);
    app.reader_presses("Allow once");
    assert_eq!(app.presses(), [CardPress::AllowOnce]);
}

/// The engine says whether that would hold, and a yes for good is one to what the line says, so the card needn't show all of this one.
#[gpui::test]
fn it_is_allowed_for_good_on_its_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.presses();
    let cut = format!("Edit files: a.txt (more){}", aere_inbox::NOT_ALL);
    let mut asks = permission(&cut, "edit", None);
    let ItemBody::Card { card, .. } = &mut asks.body else {
        unreachable!()
    };
    card["kind"]["permission"]["offersAlways"] = json!(true);
    let mut asks_not = asks.clone();
    app.gets_card(asks);
    assert!(!app.sees("card Allow once"));
    app.clicks("card Always allow in this project");
    assert_eq!(app.presses(), []);
    app.waits(1_000);
    app.clicks("card Always allow in this project");
    assert_eq!(app.presses(), [CardPress::AllowHere]);

    if let ItemBody::Card { card, .. } = &mut asks_not.body {
        card["kind"]["permission"]["offersAlways"] = json!(false);
        card["kind"]["permission"]["noAlways"] = json!("Asked after a message from t2.");
    }
    app.gets_card(asks_not);
    assert!(!app.sees("card Always allow in this project") && app.sees("card why not"));
}

/// What was allowed for good stands in the project's settings, until it is taken back; and that can be undone.
#[gpui::test]
fn what_is_allowed_for_good_is_taken_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let command = Allowed::Command {
        command: "ls".into(),
        folder: "/".into(),
    };
    let kept = Rc::new(RefCell::new(vec![command.clone(), Allowed::Edit]));
    let engine = kept.clone();
    let refuses = Rc::new(std::cell::Cell::new(false));
    let refused = refuses.clone();
    app.store.update(app.cx, |store, _| {
        store.stand_in = Some(Rc::new(move |body| {
            if refused.get() && matches!(body, Request::PutBackAllowed { .. }) {
                let code = loft_protocol::ErrorCode::Internal;
                return Err(loft_protocol::ErrorBody::new(code, "not now"));
            }
            let mut kept = engine.borrow_mut();
            match body {
                Request::ListAllowed { .. } => {
                    return Ok(Response::Allowed {
                        allowed: kept.clone(),
                    });
                }
                Request::TakeBackAllowed { allowed, .. } => kept.retain(|one| one != allowed),
                Request::PutBackAllowed { allowed, at, .. } => kept.insert(*at, allowed.clone()),
                other => panic!("{other:?}"),
            }
            Ok(Response::Ok)
        }));
    });
    let store = app.store.clone();
    app.cx.update(|window, cx| {
        let project = loft_protocol::ProjectId("p".into());
        let list = cx.new(|cx| crate::project::allowed::AllowedView::new(store, project, cx));
        window.replace_root(cx, |window, cx| {
            gpui_kit::component::Root::new(list, window, cx)
        });
    });
    app.draws();
    assert!(app.sees("take back 1") && !app.sees("undo take back"));
    app.clicks("take back 0");
    assert_eq!(*kept.borrow(), [Allowed::Edit]);
    assert!(!app.sees("take back 1"));
    refuses.set(true);
    app.clicks("undo take back");
    assert_eq!(*kept.borrow(), [Allowed::Edit]);
    assert!(app.sees("undo take back"), "it can be tried again");
    refuses.set(false);
    app.clicks("undo take back");
    assert_eq!(*kept.borrow(), [command.clone(), Allowed::Edit]);
    assert!(app.sees("take back 1") && !app.sees("undo take back"));

    // The second click of two is not for the row that came up.
    let position = app.cx.debug_bounds("take back 0").unwrap().center();
    let (button, modifiers) = (gpui_kit::MouseButton::Left, gpui_kit::Modifiers::default());
    app.cx.simulate_event(gpui_kit::MouseDownEvent {
        position,
        modifiers,
        button,
        click_count: 2,
        first_mouse: false,
    });
    app.cx.simulate_event(gpui_kit::MouseUpEvent {
        position,
        modifiers,
        button,
        click_count: 2,
    });
    app.draws();
    assert_eq!(*kept.borrow(), [command, Allowed::Edit]);

    // One more, by a card.
    kept.borrow_mut().push(Allowed::Read);
    app.store.update(app.cx, |_, cx| {
        let project_id = loft_protocol::ProjectId("p".into());
        cx.emit(crate::store::StoreEvent::AllowedChanged { project_id });
    });
    app.draws();
    assert!(app.sees("take back 2"));
    kept.borrow_mut().clear();
    app.store.update(app.cx, |_, cx| {
        let project_id = loft_protocol::ProjectId("other".into());
        cx.emit(crate::store::StoreEvent::AllowedChanged { project_id });
    });
    app.draws();
    assert!(app.sees("take back 2"), "another project's");
}

/// What an answer names stands there with a mark that says how it is, and leads there.
#[gpui::test]
fn threads_and_pull_requests_in_an_answer_are_links(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "running"}))]);
    let store = app.store.clone();
    (app.cx).update(|window, cx| crate::windows::has_store(window, &store, cx));
    let asked = Rc::new(RefCell::new(Vec::new()));
    let engine = asked.clone();
    app.store.update(app.cx, |store, _| {
        store.stand_in = Some(Rc::new(move |body| {
            let Request::LookUpPulls { pulls, .. } = body else {
                return Ok(Response::Ok);
            };
            let numbers: Vec<_> = pulls.iter().map(|pull| pull.number).collect();
            engine.borrow_mut().push(numbers);
            let seen = pulls.iter().map(|pull| SeenPull {
                repo: pull.repo.clone().unwrap(),
                number: pull.number,
                state: (pull.number == 7).then_some(PullRequestState::Merged),
                title: "Fix it".into(),
            });
            Ok(Response::Pulls {
                repo: Some("acme/site".into()),
                pulls: seen.collect(),
            })
        }));
    });
    app.opens(COORDINATOR);
    let answer = |status: &str| {
        let mut item = card(json!({}));
        item.id = "answer".to_owned().into();
        item.status = serde_json::from_value(json!(status)).unwrap();
        item.body = ItemBody::AssistantMessage {
            text: "t1 made PR 7, and t2 closed #8.".into(),
        };
        item
    };
    app.gets_card(answer("in_progress"));
    app.draws();
    assert!(!app.sees("mark named/thread-working.svg"));
    assert!(asked.borrow().is_empty(), "nobody asks about half a number");

    app.gets_card(answer("completed"));
    app.draws();
    app.draws();
    assert!(app.sees("mark named/thread-working.svg"));
    assert!(app.sees("mark named/pull-merged.svg"));
    // First which repository it is, then what is named in it.
    assert_eq!(*asked.borrow(), [vec![], vec![7, 8]]);
    for idle in ["mark named/thread-idle.svg", "mark named/pull-draft.svg"] {
        assert!(!app.sees(idle), "{idle}: there is no t2 and no #8");
    }
    app.hears_of(HELPER, |t| t.status = ThreadStatus::WaitingApproval);
    app.draws();
    assert!(app.sees("mark named/thread-needs-you.svg"));
    app.clicks("mark named/thread-needs-you.svg");
    // Beside the chat, as from everywhere else in it.
    assert_eq!(app.beside(), Some(id(HELPER)));
}

#[gpui::test]
fn a_card_that_shows_only_a_part_cant_say_yes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    let cut = format!("Run: ls (more){}", aere_inbox::NOT_ALL);
    for (tool, kind) in [(cut.as_str(), "execute"), ("The plan", "plan")] {
        app.gets_card(permission(tool, kind, None));
        assert!(!app.sees("card Allow once"), "{kind}");
        assert!(!app.sees("card Always allow in this project"));
        // A plan is answered where it can be read.
        assert_eq!(app.sees("card Deny"), kind != "plan");
    }
    app.waits(1_000);
    app.clicks("card View");
    assert_eq!(app.presses(), []);
    assert_eq!(app.selected(), Some(id(COORDINATOR)));
    assert_eq!(app.beside(), Some(id(HELPER)), "beside its card");
}

#[gpui::test]
fn a_question_is_answered_on_its_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.presses();
    // Not with a press that was meant for what was there before.
    app.clicks("choice 0");
    app.waits(1_000);
    assert_eq!(app.presses(), []);
    // It takes no keys: they are for the message to the coordinator.
    let within = app.in_the_box();
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_input("1 or 2");
    app.waits(100);
    assert_eq!(app.message(COORDINATOR), "1 or 2");
    assert_eq!(app.presses(), []);
    app.clicks("choice 1");
    let picked = CardPress::Choices { picked: vec![1] };
    assert_eq!(app.presses(), [picked]);
}

#[gpui::test]
fn what_was_typed_stays_when_the_page_comes_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.gets("plain", 3);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.waits(1_000);
    app.clicks("own words");
    app.cx.simulate_input("Neither");
    app.opens("plain");
    app.opens(COORDINATOR);
    app.waits(1_000);
    app.presses();
    app.clicks("send answers");
    let text = "Neither".to_owned();
    assert_eq!(app.presses(), [CardPress::Words { text }]);
}

#[gpui::test]
fn a_resolved_thread_waits_behind_its_heading(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let running = || json!({"status": "running"});
    app.has_project(
        3,
        vec![helper(running()), member("other", "Other", running())],
    );
    app.opens(COORDINATOR);
    app.plays(1_000);
    app.hears_of(HELPER, |t| {
        t.status = ThreadStatus::Idle;
        let role =
            json!({"kind": "thread", "number": 1, "started_by": "coordinator", "resolved": true});
        t.role = Some(serde_json::from_value(role).unwrap());
    });
    app.leaves_the_list();
    assert!(!app.sees("project thread Fix it") && app.sees("project thread Other"));
    app.clicks("heading Resolved · 1");
    assert!(app.sees("project thread Fix it"));
    app.clicks("heading Resolved · 1");
    assert!(!app.sees("project thread Fix it"));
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

/// What the engine told the coordinator, as that reads it.
fn told(text: &str, ordinal: u64) -> Item {
    let mut item = news(ordinal, "", false);
    item.turn_id = None;
    if let ItemBody::UserMessage { text: said, .. } = &mut item.body {
        *said = text.into();
    }
    item
}

#[gpui::test]
fn what_the_engine_told_the_coordinator_is_one_line_or_none(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let long = "Fix it is done. ".repeat(100);
    app.gets_card(told(&format!("- t1 (Codex) finished. {long}"), 10));
    let line = app.cx.debug_bounds("news").expect("it shows").size.height;
    assert_eq!(line, px(24.));
    app.clicks("news from");
    assert_eq!(app.beside(), Some(id(HELPER)));

    // The line above says it already.
    let mut card = report("It works.");
    card.ordinal = 11;
    let ItemBody::Card { card: said, .. } = &mut card.body else {
        unreachable!()
    };
    said["kind"]["report"]["from"] = json!("t1 \u{b7} Fix it");
    app.gets_card(card);
    app.gets_card(told("- t1 (Codex) finished.", 12));
    assert_eq!(after_the_news(&mut app), ["news-10", "report"]);
}

/// So that what comes in from several reads as one thing, and opens each of them.
#[gpui::test]
fn threads_share_a_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let other = "1b6c7e52-3a1f-4c49-9e0c-6e8a5d2f1b35";
    let role = json!({"role": {"kind": "thread", "number": 2, "started_by": "coordinator"}});
    app.has_project(3, vec![helper(json!({})), member(other, "Dig", role)]);
    app.gets(other, 1);
    app.opens(COORDINATOR);
    let mut first = report("It works.");
    first.ordinal = 10;
    app.gets_card(first);
    let mut second = report("Dug.");
    second.id = ItemId("second".into());
    second.ordinal = 11;
    let ItemBody::Card { card, .. } = &mut second.body else {
        unreachable!()
    };
    card["kind"]["report"]["thread"] = json!(other.to_uppercase());
    app.gets_card(second);
    app.draws();
    assert_eq!(app.cx.debug_bounds("news").unwrap().size.height, px(24.));
    app.clicks("news from 1");
    assert_eq!(app.beside(), Some(id(other)));
    // A link to the second leads to the line.
    app.state(COORDINATOR).update(app.cx, |state, _| {
        let at = |id: &str| state.row_of_item(&ItemId(id.into()));
        assert!(at("report").is_some());
        assert_eq!(at("second"), at("report"));
    });
}

/// What the coordinator writes to a thread is for its agent.
#[gpui::test]
fn a_thread_doesnt_show_what_other_agents_wrote_to_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "running"}))]);
    app.gets(HELPER, 6);
    let from = |who: Value, state: &mut crate::store::ThreadState, at: usize| {
        let ItemBody::UserMessage { from, .. } = &mut state.model.as_mut().unwrap().items[at].body
        else {
            panic!("a message");
        };
        *from = Some(serde_json::from_value(who).unwrap());
    };
    let said = |state: &crate::store::ThreadState| -> Vec<usize> {
        let items = &state.model.as_ref().unwrap().items;
        let is_said = |ix: &usize| matches!(items[*ix].body, ItemBody::UserMessage { .. });
        (0..items.len()).filter(is_said).collect()
    };
    let shown = |app: &mut Shown| {
        app.state(HELPER).update(app.cx, |state, cx| {
            state.sync_rows(None, cx);
            let of = said(state);
            let is_drawn = |ix: &usize| state.rows.contains(&Row::Item(*ix));
            of.iter().map(is_drawn).collect::<Vec<_>>()
        })
    };
    app.state(HELPER).update(app.cx, |state, _| {
        let of = said(state);
        from(json!({"who": "coordinator"}), state, of[0]);
        from(json!({"who": "thread", "number": 2}), state, of[1]);
        from(
            json!({"who": "forwarded", "note": "Only the first part.", "also_in": [5, 6]}),
            state,
            of[2],
        );
    });
    assert_eq!(shown(&mut app), [true, false, true]);
    app.opens(HELPER);
    assert!(app.sees("started by") && app.sees("forwarded by"));

    // The person's first message stands for itself.
    app.state(HELPER).update(app.cx, |state, _| {
        let of = said(state);
        from(json!({"who": "forwarded"}), state, of[0]);
        from(json!({"who": "coordinator"}), state, of[1]);
    });
    assert_eq!(shown(&mut app), [true, false, true]);
    app.draws();
    assert!(!app.sees("started by"));
}

/// The words stand in the middle of the row, and so does what a press on them finds.
#[gpui::test]
fn a_press_on_who_was_missed_opens_them(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.gets(HELPER, 1);
    app.opens(COORDINATOR);
    let part = json!({"thread": HELPER.to_uppercase(), "label": "t1", "title": "Fix it",
        "phrase": null, "standing": "Finished"});
    app.gets_card(card(json!({"away": {"parts": [part], "away": "2 h"}})));
    app.draws();
    let line = app.cx.debug_bounds("away said").unwrap();
    // Folded away catch-up pill expands to clickable thread bullets.
    app.cx
        .simulate_click(line.center(), gpui::Modifiers::default());
    app.draws();
    let bullet = app.cx.debug_bounds("away bullet 0").unwrap();
    app.cx
        .simulate_click(bullet.center(), gpui::Modifiers::default());
    app.draws();
    assert_eq!(app.beside(), Some(id(HELPER)));
}

/// Two reports of a thread are one line, whatever its coordinator did between them.
#[gpui::test]
fn a_line_that_goes_on_later_in_a_turn_stays_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let turn = format!("{COORDINATOR}-turn1");
    let thinks = |name, ordinal| {
        let body = json!({"kind": "reasoning", "text": "Hm."});
        step(name, ordinal, &turn, body)
    };
    let said = |ordinal: u64| {
        let mut item = report("Done.");
        item.id = ItemId(format!("card-{ordinal}"));
        item.ordinal = ordinal;
        item
    };
    app.gets_card(thinks("one", 10));
    app.gets_card(said(11));
    app.gets_card(thinks("two", 12));
    app.gets_card(said(13));
    let is_one_line = |app: &Shown| {
        app.state(COORDINATOR).read_with(app.cx, |state, _| {
            let at = |id: &str| state.row_of_item(&ItemId(id.into()));
            assert!(at("card-11").is_some());
            assert_eq!(at("card-13"), at("card-11"));
        });
    };
    is_one_line(&app);
    app.ends(COORDINATOR);
    let state = app.state(COORDINATOR);
    state.update(app.cx, |state, cx| state.sync_rows(None, cx));
    is_one_line(&app);
}

/// So many threads as there is room for; "+N more" shows all of them.
#[gpui::test]
fn what_was_missed_is_one_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let part = |n: u8| {
        let thread = uuid::Uuid::from_bytes([n; 16]).to_string().to_uppercase();
        json!({"thread": thread, "label": format!("t{n}"), "title": format!("Bed {n}"),
            "phrase": null, "standing": "Finished"})
    };
    let parts: Vec<Value> = (1..=20).map(part).collect();
    app.gets_card(card(json!({"away": {"parts": parts, "away": "2 h"}})));
    // (What is measured in one picture is used in the next.)
    app.draws();
    app.draws();
    assert!(app.sees("away title"));
    let line = app.cx.debug_bounds("away said").unwrap();
    assert!(line.size.height < px(30.), "{line:?}");
    let list = |app: &mut Shown| {
        let panel = app.cx.read(|cx| app.view.read(cx).panel.clone());
        app.cx.read(|cx| panel.read(cx).active_tab(cx))
    };
    app.view.update_in(app.cx, |view, window, cx| {
        view.open_tab(crate::panel::Tab::Context, window, cx)
    });
    app.draws();
    assert_ne!(list(&mut app), Some(crate::panel::Tab::Threads));
    // Expanding the folded pill reveals bullets and "Show all threads".
    let line = app.cx.debug_bounds("away said").unwrap();
    app.cx
        .simulate_click(line.center(), gpui::Modifiers::default());
    app.draws();
    let all = app.cx.debug_bounds("away all").unwrap();
    app.cx
        .simulate_click(all.center(), gpui::Modifiers::default());
    app.draws();
    assert_eq!(list(&mut app), Some(crate::panel::Tab::Threads));
}

/// Aere's news to the coordinator, sent in a turn of its own.
fn news(ordinal: u64, turn: &str, folds: bool) -> Item {
    let from = json!({"who": "updates", "folds_answer": folds});
    let said = json!({"kind": "user_message", "text": "t2 works. t1 is done.", "attachments": [], "from": from});
    step(&format!("news-{ordinal}"), ordinal, turn, said)
}

fn says(ordinal: u64, turn: &str, text: &str) -> Item {
    let said = json!({"kind": "assistant_message", "text": text});
    step(&format!("says-{ordinal}"), ordinal, turn, said)
}

fn tool(name: &str, ordinal: u64, turn: &str) -> Item {
    let call = json!({"kind": "tool_call", "tool": name, "tool_kind": "command", "title": "Looks", "input": {},
        "output": "Looked.", "is_error": false});
    step(&format!("tool-{ordinal}"), ordinal, turn, call)
}

/// The turn before is over, and the next one begins.
fn begins(app: &mut Shown) -> String {
    app.ends(COORDINATOR);
    app.state(COORDINATOR).update(app.cx, |state, _| {
        let turns = &mut state.model.as_mut().unwrap().turns;
        let turn = json!({"id": "told", "thread_id": COORDINATOR, "ordinal": 2, "status": "running", "started_at_ms": 3_000});
        turns.push(serde_json::from_value(turn).unwrap());
    });
    "told".into()
}

/// The rows from the news on, in words.
fn after_the_news(app: &mut Shown) -> Vec<String> {
    app.state(COORDINATOR).update(app.cx, |state, cx| {
        state.sync_rows(None, cx);
        let items = &state.model.as_ref().unwrap().items;
        let row = |row: &Row| match row {
            Row::Item(ix) => items[*ix].id.0.clone(),
            Row::Work { stats, .. } => format!("{} steps", stats.steps),
            Row::TurnFooter { .. } => "footer".into(),
            other => format!("{other:?}"),
        };
        let mut rows = state
            .rows
            .iter()
            .map(row)
            .skip_while(|row| !row.starts_with("news"));
        rows.by_ref().collect()
    })
}

/// While other threads work, what the coordinator writes to the news is behind its line. A press opens it.
#[gpui::test]
fn an_answer_to_news_while_others_work_is_behind_its_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    let turn = begins(&mut app);
    app.gets_card(news(10, &turn, true));
    assert!(!app.sees("folded"), "nothing is folded yet");
    app.gets_card(tool("Bash", 11, &turn));
    app.gets_card(says(12, &turn, "t1 is done, t2 still works."));
    // While it runs, its step shows on the line at the end, not what it wrote.
    assert_eq!(after_the_news(&mut app), ["news-10", "1 steps"]);
    app.ends(COORDINATOR);
    assert_eq!(after_the_news(&mut app), ["news-10"]);
    assert!(app.sees("folded"));

    app.clicks("folded");
    let open = ["news-10", "1 steps", "says-12", "footer"];
    assert_eq!(after_the_news(&mut app), open);
    app.clicks("folded");
    assert_eq!(after_the_news(&mut app), ["news-10"]);

    // Nothing more was written about it: the engine takes its mark off.
    app.gets_card(news(10, &turn, false));
    assert_eq!(after_the_news(&mut app), open);
    assert!(!app.sees("folded"));
}

/// The last news isn't marked: what the coordinator writes to that is what the person came for.
#[gpui::test]
fn the_answer_when_the_work_is_done_stands_in_the_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    let turn = begins(&mut app);
    app.gets_card(news(10, &turn, false));
    app.gets_card(says(11, &turn, "Both are done."));
    app.ends(COORDINATOR);
    let shown = after_the_news(&mut app);
    assert_eq!(shown, ["news-10", "says-11", "footer"]);
}

/// Cards, an answered question with all after it, and what went wrong are never folded.
#[gpui::test]
fn what_the_person_needs_shows_in_a_folded_answer(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    let turn = begins(&mut app);
    app.gets_card(news(10, &turn, true));
    app.gets_card(says(11, &turn, "One moment."));
    let mut told = report("First.");
    told.ordinal = 12;
    app.gets_card(told);
    app.gets_card(tool("Bash", 13, &turn));
    let wrong = json!({"kind": "error", "text": "No more."});
    app.gets_card(step("wrong", 14, &turn, wrong));
    app.ends(COORDINATOR);
    let shown = after_the_news(&mut app);
    assert_eq!(shown, ["news-10", "report", "wrong"]);

    app.gets_card(tool("AskUserQuestion", 15, &turn));
    app.gets_card(says(16, &turn, "SQLite it is."));
    let shown = after_the_news(&mut app);
    let after = ["1 steps", "tool-15", "says-16", "footer"];
    assert_eq!(shown[..3], ["news-10", "report", "wrong"]);
    assert_eq!(shown[3..], after);
}

/// Another machine tells of turns only while they run. What the person answered there is a card.
#[gpui::test]
fn an_answer_is_folded_in_another_machines_chat_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    app.ends(COORDINATOR);
    let of_no_turn = |mut item: Item| {
        item.turn_id = None;
        item
    };
    app.gets_card(of_no_turn(news(10, "", true)));
    app.gets_card(of_no_turn(tool("Bash", 11, "")));
    app.gets_card(of_no_turn(says(12, "", "t1 is done.")));
    assert_eq!(after_the_news(&mut app), ["news-10"]);
    app.clicks("folded");
    let open = after_the_news(&mut app);
    assert_eq!((open.len(), &*open[2]), (3, "says-12"), "{open:?}");
    app.clicks("folded");

    let topic = json!({"topic": "DB", "words": ["SQLite"], "isSkipped": false});
    let mut answered = card(json!({"answered": {"agent": "Codex", "answers": [topic]}}));
    answered.ordinal = 13;
    app.gets_card(answered);
    app.gets_card(of_no_turn(says(14, "", "SQLite it is.")));
    assert_eq!(after_the_news(&mut app), ["news-10", "card", "says-14"]);
}

/// Its turn was stopped, or failed and went on: nothing but the line stands there.
#[gpui::test]
fn a_folded_turn_that_failed_shows_why(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    let turn = begins(&mut app);
    app.gets_card(news(10, &turn, true));
    app.gets_card(tool("Bash", 11, &turn));
    app.ends(COORDINATOR);
    assert_eq!(after_the_news(&mut app), ["news-10"]);
    let wrong = json!({"kind": "error", "text": "No more."});
    app.gets_card(step("wrong", 12, &turn, wrong));
    assert_eq!(after_the_news(&mut app), ["news-10", "wrong"]);
}

/// Search, or a link to a message, leads to the line that it is behind.
#[gpui::test]
fn a_folded_answer_is_found_at_its_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    let turn = begins(&mut app);
    app.gets_card(news(10, &turn, true));
    app.gets_card(says(11, &turn, "t1 is done."));
    app.ends(COORDINATOR);
    app.state(COORDINATOR).update(app.cx, |state, cx| {
        state.sync_rows(None, cx);
        let at = |id: &str| state.row_of_item(&ItemId(id.into()));
        assert!(at("news-10").is_some());
        assert_eq!(at("says-11"), at("news-10"));
    });
}

#[gpui::test]
fn a_press_that_wasnt_taken_can_be_made_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.presses();
    // (No engine is there to take it.)
    for _ in 0..2 {
        app.waits(5_000);
        app.clicks("choice 1");
        assert_eq!(app.presses(), [CardPress::Choices { picked: vec![1] }]);
    }
    app.waits(5_000);
    app.clicks("skip");
    assert_eq!(app.presses(), [CardPress::Skip]);
}

#[gpui::test]
fn after_own_words_the_keys_are_for_the_message_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.presses();
    app.waits(1_000);
    app.clicks("own words");
    app.cx.simulate_input("Neither");
    app.waits(1_000);
    app.clicks("send answers");
    let text = "Neither".to_owned();
    assert_eq!(app.presses(), [CardPress::Words { text }]);
    app.cx.simulate_input("Go on");
    app.waits(100);
    assert_eq!(app.message(COORDINATOR), "Go on");
}

#[gpui::test]
fn a_secret_is_given_in_its_thread_alone(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    for item in [permission("A key", "secret", None), asked(true, None)] {
        app.gets_card(item);
        app.draws();
        assert!(!app.sees("card Allow once") && !app.sees("own words"));
        assert!(app.sees("card View"));
    }
}

#[gpui::test]
fn the_list_says_what_a_threads_cards_say(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.plays(1_000);
    let asks = "status Needs you · Which one?";
    assert!(!app.sees(asks));
    app.gets_card(question());
    assert!(app.sees(asks));
    app.gets_card(asked(false, Some("First")));
    assert!(!app.sees(asks));
    app.gets_card(report("It works.\nAll of it."));
    assert!(app.sees("status It works."));
}

/// What the app says in a corner of the window from now on.
fn notes(app: &mut Shown) -> std::rc::Rc<std::cell::RefCell<Vec<String>>> {
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let hears = said.clone();
    app.cx.update(|_, cx| {
        let heard = cx.subscribe(&app.store, move |_, event, _| {
            if let crate::store::StoreEvent::Notify { message, .. } = event {
                hears.borrow_mut().push(message.clone());
            }
        });
        heard.detach();
    });
    said
}

#[gpui::test]
fn a_press_on_a_thread_that_is_gone_says_so(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    app.gets_card(report("It works."));
    app.draws();
    let said = notes(&mut app);
    app.clicks("news from");
    assert_eq!(app.beside(), None);
    assert_eq!(said.take(), ["That thread has ended."]);
}

#[gpui::test]
fn why_a_chat_elsewhere_cant_be_opened_depends_on_its_project(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    let name = (app.store).read_with(app.cx, |store, _| store.workspace.projects[0].name.clone());
    let said = notes(&mut app);
    for chat in [&name, &format!("{name}, Fix it"), "Taxes"] {
        (app.store).update(app.cx, |store, cx| store.open_named(None, Some(chat), cx));
    }
    let new = format!("That chat has ended. Open \u{201c}{name}\u{201d} to see its new one.");
    let gone = "\u{201c}Taxes\u{201d} isn\u{2019}t there any more.";
    assert_eq!(said.take(), [&new, "That thread has ended.", gone]);
}

#[gpui::test]
fn the_line_of_a_turn_about_news_says_whose_it_reads(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let says = |app: &mut Shown| {
        app.state(COORDINATOR).update(app.cx, |state, cx| {
            state.sync_rows(None, cx);
            let shown = state.now_line.shown().expect("a line");
            shown.verb.clone()
        })
    };
    let turn = begins(&mut app);
    // (The turn is there before what it is about.)
    assert_ne!(says(&mut app), "Reading what t1 found");
    let mut item = told("- t1 (Codex) finished.", 10);
    item.turn_id = Some(loft_protocol::TurnId(turn));
    app.gets_card(item);
    assert_eq!(says(&mut app), "Reading what t1 found");
}

/// The way today's Mac app has them: the yes first, from the left.
#[gpui::test]
fn the_answers_to_a_permission_begin_with_the_yes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    let mut item = permission("Run: ls", "execute", None);
    let ItemBody::Card { card, .. } = &mut item.body else {
        unreachable!()
    };
    card["kind"]["permission"]["offersAlways"] = json!(true);
    app.gets_card(item);
    app.draws();
    let all = [
        "card Allow once",
        "card Always allow in this project",
        "card Deny",
        "card View",
    ];
    let places = all.map(|what| app.cx.debug_bounds(what).expect(what));
    assert!(
        places.is_sorted_by_key(|of| (of.top(), of.left())),
        "{places:?}"
    );
}

/// What the agent wrote to somebody outside the project: a line that opens where it went, for as long as that is there.
#[gpui::test]
fn a_line_about_another_project_opens_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let theirs = helper(json!({"project_id": "other", "role": {"kind": "coordinator"}}));
    app.has_project(3, vec![theirs]);
    app.gets(HELPER, 3);
    app.opens(COORDINATOR);
    app.plays(1_000);
    let wrote = |thread: &str| {
        card(json!({"asked": {
            "thread": thread.to_uppercase(), "name": "Site", "text": "Which red?",
        }}))
    };
    app.gets_card(wrote("0193a5c0-0000-7000-8000-00001a2b3c4d"));
    app.draws();
    assert!(app.sees("news"));
    let said = notes(&mut app);
    app.clicks("news from");
    assert_eq!(app.selected(), Some(id(COORDINATOR)), "it is gone");
    let gone = "\u{201c}Site\u{201d} isn\u{2019}t there any more.";
    assert_eq!(said.take(), [gone]);
    app.gets_card(wrote(HELPER));
    app.draws();
    app.clicks("news from");
    assert_eq!(app.selected(), Some(id(HELPER)));
}

#[gpui::test]
fn the_form_of_a_question_goes_with_its_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.gets("plain", 3);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.draws();
    let forms = |app: &Shown| {
        app.state(COORDINATOR)
            .read_with(app.cx, |state, _| state.card_forms.len())
    };
    assert_eq!(forms(&app), 1);
    // Nobody sees it answered.
    app.opens("plain");
    app.gets_card(asked(false, Some("First")));
    assert_eq!(forms(&app), 0);
}

/// What the agent of the coordinator does, one item at a time.
fn step(name: &str, ordinal: u64, turn: &str, body: Value) -> Item {
    serde_json::from_value(json!({
        "id": name, "thread_id": COORDINATOR, "turn_id": turn, "ordinal": ordinal, "status": "completed", "body": body,
        "updated_at_ms": 0,
    }))
    .unwrap()
}

#[gpui::test]
fn cards_that_come_during_a_turn_dont_cut_it_and_stay_when_it_is_folded(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let turn = format!("{COORDINATOR}-turn1");
    let thinks = |name, ordinal| {
        step(
            name,
            ordinal,
            &turn,
            json!({"kind": "reasoning", "text": "Hm."}),
        )
    };
    let place = |mut item: Item, ordinal: u64| {
        item.id = ItemId(format!("card-{ordinal}"));
        item.ordinal = ordinal;
        item
    };
    app.gets_card(thinks("one", 10));
    app.gets_card(place(report("First."), 11));
    app.gets_card(thinks("two", 12));
    // (Two reports of a thread share a line.)
    let mut asks = question();
    asks.turn_id = None;
    app.gets_card(place(asks, 13));
    let rows = |app: &Shown| {
        app.state(COORDINATOR).read_with(app.cx, |state, _| {
            let items = &state.model.as_ref().unwrap().items;
            let work = state.rows.iter().filter_map(|row| match row {
                Row::Work { stats, .. } => Some(stats.steps),
                _ => None,
            });
            let cards = state.rows.iter().filter(
                |row| matches!(row, Row::Item(ix) if matches!(items[*ix].body, ItemBody::Card { .. })),
            );
            (work.collect::<Vec<_>>(), cards.count())
        })
    };
    let (work, cards) = rows(&app);
    assert_eq!((work.len(), cards), (1, 2), "{work:?}");

    app.gets_card(step(
        "last",
        14,
        &turn,
        json!({"kind": "assistant_message", "text": "Done."}),
    ));
    app.ends(COORDINATOR);
    let state = app.state(COORDINATOR);
    state.update(app.cx, |state, cx| state.sync_rows(None, cx));
    let (folded, cards) = rows(&app);
    // (The turn before had no work.)
    assert_eq!((folded.len(), cards), (1, 2), "{folded:?}");
}

/// Nor does a line of the engine's that is about no turn. One about the turn is a step of it.
#[gpui::test]
fn a_line_that_comes_during_a_turn_stays_when_it_is_folded(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let turn = format!("{COORDINATOR}-turn1");
    let line = |name: &str, ordinal, is_of_turn: bool| {
        let body = json!({"kind": "notice", "level": "info", "text": name});
        let mut item = step(name, ordinal, &turn, body);
        item.turn_id = item.turn_id.filter(|_| is_of_turn);
        item
    };
    let thinks = |name, ordinal| {
        let body = json!({"kind": "reasoning", "text": "Hm."});
        step(name, ordinal, &turn, body)
    };
    app.gets_card(thinks("one", 10));
    app.gets_card(line("unsent", 11, false));
    app.gets_card(line("its own", 12, true));
    app.gets_card(thinks("two", 13));
    let rows = |app: &Shown| {
        app.state(COORDINATOR).read_with(app.cx, |state, _| {
            let items = &state.model.as_ref().unwrap().items;
            let is_work = |row: &&Row| matches!(row, Row::Work { .. });
            let lines = state.rows.iter().filter_map(|row| match row {
                Row::Item(ix) => match &items[*ix].body {
                    ItemBody::Notice { text, .. } => Some(text.clone()),
                    _ => None,
                },
                _ => None,
            });
            (
                state.rows.iter().filter(is_work).count(),
                lines.collect::<Vec<_>>(),
            )
        })
    };
    assert_eq!(rows(&app), (1, vec!["unsent".into(), "its own".into()]));
    let body = json!({"kind": "assistant_message", "text": "Done."});
    app.gets_card(step("last", 14, &turn, body));
    app.ends(COORDINATOR);
    let state = app.state(COORDINATOR);
    state.update(app.cx, |state, cx| state.sync_rows(None, cx));
    assert_eq!(rows(&app), (1, vec!["unsent".into()]));
}

#[gpui::test]
fn a_long_page_with_cards_is_built_as_a_short_one(cx: &mut TestAppContext) {
    let counts = [SHORT, LONG].map(|rows| {
        let mut app = Shown::new(cx);
        app.has_project(rows, vec![helper(json!({"status": "running"}))]);
        app.gets("plain", 3);
        app.opens(COORDINATOR);
        for n in 0..12 {
            let mut item = report("It works.");
            item.id = ItemId(format!("report {n}"));
            item.ordinal = 100_000 + n;
            app.gets_card(item);
        }
        app.draws();
        let top = app.top(COORDINATOR);
        app.built(COORDINATOR);
        app.opens("plain");
        assert_eq!(app.built(COORDINATOR), [0, 0]);
        // Its threads go on.
        app.hears_of(HELPER, |t| t.updated_at_ms = 5);
        let mut item = report("Still.");
        item.ordinal = 200_000;
        app.gets_card(item);
        app.draws();
        assert_eq!(app.built(COORDINATOR), [0, 0]);
        app.opens(COORDINATOR);
        assert!(app.top(COORDINATOR) >= top);
        app.built(COORDINATOR)
    });
    assert!(counts[0][0] > 0 && counts[0][0] < 100, "{counts:?}");
    assert_eq!(counts[0], counts[1]);
}

#[gpui::test]
fn the_panel_beside_two_chats_is_that_of_the_pressed_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.simulate_resize(gpui::size(px(2000.), px(900.)));
    app.has_project(3, vec![helper(json!({}))]);
    app.gets("plain", 3);
    app.opens(COORDINATOR);
    app.plays(1_000);
    let is_out = |app: &Shown| (app.cx).read(|cx| app.view.read(cx).sides.is_out());
    assert!(is_out(&app));
    app.store
        .update(app.cx, |store, cx| store.open_pane(id("plain"), cx));
    app.draws();
    for name in ["plain", COORDINATOR, "plain"] {
        app.opens(name);
        // (That of a chat with nothing in it isn't open.)
        assert_eq!(is_out(&app), name == COORDINATOR, "{name}");
    }
    app.opens(COORDINATOR);
    // Where every chat has all tabs it is one for both.
    app.has_extras(true);
    for name in ["plain", COORDINATOR, "plain"] {
        app.opens(name);
        assert!(is_out(&app), "{name}");
    }
}

/// Where the threads of the list stand.
fn places(app: &mut Shown, names: &[&'static str]) -> Vec<Option<gpui::Bounds<gpui::Pixels>>> {
    names.iter().map(|name| app.cx.debug_bounds(name)).collect()
}

const THREE: [&str; 3] = [
    "project thread One",
    "project thread Two",
    "project thread Three",
];

fn three() -> Vec<Thread> {
    let thread = |id: &str, title: &str, at: i64| member(id, title, json!({"updated_at_ms": at}));
    vec![
        thread("one", "One", 3),
        thread("two", "Two", 2),
        thread("three", "Three", 1),
    ]
}

#[gpui::test]
fn no_row_moves_under_the_pointer_whatever_happens(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, three());
    app.opens(COORDINATOR);
    app.plays(1_000);
    app.hovers(THREE[1]);
    let before = places(&mut app, &THREE);
    app.hears_of("three", |t| t.status = ThreadStatus::WaitingApproval);
    app.hears_of("one", |t| t.status = ThreadStatus::Running);
    app.hears_of("two", |t| t.updated_at_ms = 9);
    app.draws();
    assert_eq!(places(&mut app, &THREE), before);
    // They say so where they stand.
    assert!(app.sees("status Needs you") && app.sees("status Working…"));
    // One that is gone leaves its place, and a new one comes below.
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.retain(|t| t.id != id("one"));
        let more = json!({"status": "waiting_approval", "updated_at_ms": 10});
        let new = member("new", "New", more);
        store.workspace.threads.insert(0, new);
        cx.notify();
    });
    app.draws();
    let now = places(&mut app, &THREE);
    assert_eq!((now[0], &now[1..]), (None, &before[1..]));
    let new = app.cx.debug_bounds("project thread New").unwrap();
    assert!(new.top() > before[2].unwrap().top());

    app.leaves_the_list();
    let new = app.cx.debug_bounds("project thread New").unwrap();
    assert!(new.top() < before[0].unwrap().top() + px(1.), "{new:?}");
}

#[gpui::test]
fn the_list_is_in_order_when_it_comes_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, three());
    app.gets("one", 3);
    app.opens(COORDINATOR);
    app.plays(1_000);
    // The pointer is over the list as it goes from the screen.
    app.clicks(THREE[0]);
    assert!(app.sees("chat beside") && !app.sees(THREE[0]));
    let away = gpui::point(px(5.), px(5.));
    (app.cx).simulate_mouse_move(away, None, gpui::Modifiers::default());
    app.draws();
    app.hears_of("three", |t| t.status = ThreadStatus::WaitingApproval);
    app.clicks("back-to-the-threads");
    app.plays(1_000);
    let tops: Vec<_> = (places(&mut app, &THREE).into_iter())
        .map(|b| b.unwrap().top())
        .collect();
    assert!(tops[2] < tops[0], "{tops:?}");
    app.hears_of("two", |t| t.status = ThreadStatus::WaitingApproval);
    let two = app.cx.debug_bounds(THREE[1]).unwrap().top();
    assert!(two < tops[0], "it goes on being kept in order");
}

#[gpui::test]
fn a_thread_with_something_that_waits_stands_where_it_is_seen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.plays(1_000);
    assert!(!app.sees("1 in Garden"));
    app.hears_of(HELPER, |t| t.waits_for_person = true);
    app.draws();
    assert!(app.sees("status Needs you"));
    assert!(app.sees("1 in Garden"), "in the sidebar too");
}

/// The engine's word on what waits in the coordinator's chat.
fn queues(app: &mut Shown, messages: Value) {
    app.state(COORDINATOR).update(app.cx, |state, cx| {
        let seq = state.model.as_ref().unwrap().seq + 1;
        let event = loft_protocol::Event::QueueUpdated {
            thread_id: id(COORDINATOR),
            queue: serde_json::from_value(messages).unwrap(),
        };
        let envelope = EventEnvelope {
            seq,
            at_ms: 0,
            event,
        };
        state.apply_event(&envelope, cx);
    });
    app.cx.run_until_parked();
    app.draws();
}

#[gpui::test]
fn an_agents_message_that_is_held_is_read_before_it_is_sent(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let message = |text: &str, is_held: bool| {
        json!([{
            "id": 7, "text": text, "queued_at_ms": 0, "from": {"who": "thread", "number": 1},
            "most": {"agent": "fake", "mode": "ask-all"}, "is_held": is_held,
        }])
    };
    let long = "Do this.\n".repeat(40);
    // What the coordinator adds to the person's words counts too.
    let mut passed_on = message("Do this.", true);
    passed_on[0]["from"] = json!({"who": "forwarded", "note": long});
    queues(&mut app, passed_on);
    assert!(app.sees("queued Show All") && !app.sees("queued Send"));
    queues(&mut app, message(&long, true));
    assert!(app.sees("queued by an agent"));
    app.waits(1_000);
    assert!(!app.sees("queued Send"), "not all of it is shown");
    app.clicks("queued Show All");
    app.waits(5_000);
    built::sent();
    let sends = |app: &mut Shown| {
        app.cx.run_until_parked();
        let sent = built::sent().into_iter();
        sent.filter(|r| matches!(r, Request::SendQueued { id: 7, .. }))
            .count()
    };
    app.clicks("queued Send");
    assert_eq!(sends(&mut app), 1);

    // A short one shows whole, and takes no press that was meant for what was there before.
    queues(&mut app, json!([]));
    queues(&mut app, message("Do this.", true));
    let held = app.cx.debug_bounds("queued by an agent").unwrap();
    app.clicks("queued Send");
    assert_eq!(sends(&mut app), 0);
    app.waits(5_000);
    app.clicks("queued Send");
    assert_eq!(sends(&mut app), 1);
    // The person's own looks otherwise.
    queues(
        &mut app,
        json!([{"id": 8, "text": "Mine", "queued_at_ms": 0}]),
    );
    assert!(!app.sees("queued by an agent"), "{held:?}");
}

/// Whether a message went out since it was asked last.
fn has_sent(app: &mut Shown) -> bool {
    app.cx.run_until_parked();
    let is_message = |r: &Request| {
        matches!(
            r,
            Request::SendMessage { .. } | Request::Steer { .. } | Request::Enqueue { .. }
        )
    };
    built::sent().iter().any(is_message)
}

#[gpui::test]
fn words_typed_on_a_card_that_is_answered_elsewhere_arent_lost(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.waits(1_000);
    app.clicks("own words");
    app.cx.simulate_input("The blue ");
    app.gets_card(asked(false, Some("First")));
    app.draws();
    app.cx.simulate_input("one");
    app.waits(100);
    assert_eq!(app.message(COORDINATOR), "The blue one");
    assert_eq!(app.presses(), []);
    // The Enter was for the card.
    app.cx.simulate_keystrokes("enter");
    assert!(!has_sent(&mut app));
    // (Only a test's key also types a line's end.)
    assert_eq!(app.message(COORDINATOR).trim_end(), "The blue one");
    app.waits(2_000);
    app.cx.simulate_keystrokes("enter");
    assert!(has_sent(&mut app));
}

#[gpui::test]
fn a_card_answered_while_its_page_is_on_its_way_stays_answered(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    let at = |mut item: Item, changed: i64| {
        (item.ordinal, item.updated_at_ms) = (0, changed);
        item
    };
    let state = app.state(COORDINATOR);
    state.update(app.cx, |state, _| {
        let model = state.model.as_mut().unwrap();
        model.older = true;
        for (item, ordinal) in model.items.iter_mut().zip(1..) {
            item.ordinal = ordinal;
        }
    });
    app.gets_card(at(
        permission("Run: ls", "execute", Some("Allowed once")),
        2,
    ));
    state.update(app.cx, |state, cx| {
        let page = vec![at(permission("Run: ls", "execute", None), 1)];
        state.take_older(page, false, cx);
        let card = &state.model.as_ref().unwrap().items[0];
        let request = crate::project::cards::request_of(card);
        assert_eq!(request, Some((RequestId(REQUEST.into()), false)));
    });
}

#[gpui::test]
fn a_form_whose_card_stands_on_an_earlier_page_stays(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.draws();
    let state = app.state(COORDINATOR);
    // The connection came back with the chat's last page alone.
    let comes_back = |app: &mut Shown, older: bool| {
        let mut said = chat(COORDINATOR, 3);
        let Snapshot::Thread { older: is_cut, .. } = &mut said else {
            unreachable!()
        };
        *is_cut = older;
        state.update(app.cx, |state, cx| state.apply_snapshot(said, cx));
        app.cx.run_until_parked();
        state.read_with(app.cx, |state, _| state.card_forms.len())
    };
    assert_eq!(comes_back(&mut app, true), 1);
    assert_eq!(comes_back(&mut app, false), 0);
}

/// A plan's steps: titles, and the threads they became.
fn planned(steps: &[(&str, Option<&str>)]) -> Item {
    let steps = steps.iter().map(|(title, started)| {
        let mut step = json!({"agent": "claude", "title": title, "task": format!("Do {title}")});
        if let Some(started) = started {
            step["started"] = json!(started);
        }
        step
    });
    let mut item = card(json!({"plan": {"items": steps.collect::<Vec<_>>()}}));
    item.id = ItemId("plan".into());
    item
}

impl Shown<'_> {
    /// The steps that were started since it was asked last.
    fn started(&mut self) -> Vec<Option<usize>> {
        let sent = built::sent()
            .into_iter()
            .filter_map(|request| match request {
                Request::StartPlanned { card, step, .. } => {
                    assert_eq!(card.0, "plan");
                    Some(step)
                }
                _ => None,
            });
        sent.collect()
    }

    /// The engine says yes to everything, or this.
    fn is_answered(&mut self, refuses: Option<&'static str>) {
        self.store.update(self.cx, |store, _| {
            store.stand_in = Some(std::rc::Rc::new(move |_| match refuses {
                None => Ok(loft_protocol::Response::Ok),
                Some(why) => {
                    let code = loft_protocol::ErrorCode::Conflict;
                    Err(loft_protocol::ErrorBody::new(code, why))
                }
            }))
        });
    }
}

#[gpui::test]
fn a_plan_starts_what_the_person_presses(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.is_answered(None);
    app.gets_card(planned(&[("Docs", None), ("Tests", None)]));
    app.started();
    // Not with a press that was meant for what was there before.
    app.clicks("start 1");
    assert_eq!(app.started(), []);
    app.waits(4_000);
    built::is_on_its_way();
    app.clicks("start 1");
    assert_eq!(app.started(), [Some(1)]);
    // Until the engine says, it can't be pressed again. The other one can.
    assert!(app.sees("starting 1") && !app.sees("start 1") && app.sees("start 0"));
    app.gets_card(planned(&[("Docs", None), ("Tests", Some("t1"))]));
    built::arrives();
    app.draws();
    assert!(app.sees("started 1") && app.sees("start 0") && app.sees("start all"));
    app.waits(4_000);
    app.clicks("start all");
    assert_eq!(app.started(), [None]);
    app.gets_card(planned(&[("Docs", Some("t2")), ("Tests", Some("t1"))]));
    app.draws();
    assert!(!app.sees("start all") && !app.sees("start 0"));
    // What it became is one press away.
    app.waits(4_000);
    app.clicks("started 1");
    assert_eq!(app.beside(), Some(id(HELPER)));
}

#[gpui::test]
fn a_whole_plan_is_started_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    app.is_answered(None);
    app.gets_card(planned(&[("Docs", None), ("Tests", None)]));
    app.waits(4_000);
    app.started();
    built::is_on_its_way();
    app.clicks("start all");
    assert_eq!(app.started(), [None]);
    assert!(!app.sees("start all") && app.sees("starting 0") && app.sees("starting 1"));
    built::arrives();
}

#[gpui::test]
fn a_step_that_couldnt_be_started_can_be_tried_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![]);
    app.opens(COORDINATOR);
    app.is_answered(Some("There are enough threads"));
    app.gets_card(planned(&[("Docs", None)]));
    // One alone needs no button for all.
    assert!(!app.sees("start all"));
    app.waits(4_000);
    app.clicks("start 0");
    app.started();
    assert!(app.sees("start 0") && !app.sees("starting 0"));
    app.waits(4_000);
    app.clicks("start 0");
    assert_eq!(app.started(), [Some(0)]);
}

/// The thread it names was deleted, or is of another project.
#[gpui::test]
fn a_plans_thread_that_is_gone_opens_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.gets_card(planned(&[("Docs", Some("t9"))]));
    app.waits(4_000);
    app.clicks("started 0");
    assert_eq!(app.selected(), Some(id(COORDINATOR)));
}

#[gpui::test]
fn a_conflicting_thread_offers_ask_to_fix_and_drafts_the_request(cx: &mut TestAppContext) {
    use crate::workspace::thread_safety::{Check, remember};
    let mut app = Shown::new(cx);
    let mut one = member("one", "One", json!({}));
    one.workspace = loft_protocol::ThreadWorkspace::Worktree {
        path: "/worktrees/one".into(),
        branch: "aere/one".into(),
        base: "main".into(),
    };
    one.cwd = "/worktrees/one".into();
    one.glance.has_work = true;
    app.shows_project(vec![one]);
    remember(
        &app.store,
        &id("one"),
        Check::Conflicts {
            base: "main".into(),
            files: vec!["README.md".into()],
        },
    );
    app.store.update(app.cx, |_, cx| cx.notify());
    app.draws();
    assert!(app.sees("ask fix conflicts"));
    built::sent();
    app.clicks("ask fix conflicts");
    let sent = built::sent();
    let draft = sent.iter().find_map(|request| match request {
        Request::SetDraft { thread_id, text } if *thread_id == id("one") => Some(text.clone()),
        _ => None,
    });
    assert_eq!(
        draft.as_deref(),
        Some(
            "Your branch aere/one conflicts with main in README.md. Merge main into your branch, \
             fix the conflicts, commit, and report when it merges cleanly."
        )
    );
    assert_eq!(app.beside(), Some(id("one")));
}
