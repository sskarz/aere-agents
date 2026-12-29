// Changed for Aere Agents: new here.
//! A project's page in the whole window: its coordinator's chat, the cards in it, its threads beside it, and its row in the sidebar.
//! What takes work is counted, not timed.

mod made_tests;

use super::*;
use loft_protocol::{CardPress, EventEnvelope, Item, Request, RequestId, Thread};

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

fn question() -> Item {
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

    pub(super) fn hovers(&mut self, what: &'static str) -> gpui::Point<gpui::Pixels> {
        let bounds = self.cx.debug_bounds(what);
        let at = bounds.unwrap_or_else(|| panic!("no {what}")).center();
        self.cx
            .simulate_mouse_move(at, None, gpui::Modifiers::default());
        self.draws();
        at
    }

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
    // Not with a press that was meant for what was there before.
    app.clicks("choice 0");
    app.waits(1_000);
    app.clicks("send answers");
    assert_eq!(app.presses(), []);
    // It takes no keys: they are for the message to the coordinator.
    let within = app.cue().0 + gpui::point(px(-200.), px(40.));
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_input("1 or 2");
    app.waits(100);
    assert_eq!(app.message(COORDINATOR), "1 or 2");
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
    app.leaves_the_list();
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
        let shown = app.cx.debug_bounds("caught up").expect("it shows");
        shown.size.height
    };
    let folded = height(&mut app);
    assert!(folded < px(30.));
    app.clicks("caught up words");
    assert!(height(&mut app) > folded * 2.);
    app.clicks("caught up words");
    assert_eq!(height(&mut app), folded);
}

#[gpui::test]
fn a_press_that_wasnt_taken_can_be_made_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({"status": "waiting_approval"}))]);
    app.opens(COORDINATOR);
    app.gets_card(question());
    app.presses();
    app.waits(1_000);
    app.clicks("choice 1");
    // (No engine is there to take it.)
    for _ in 0..2 {
        app.waits(5_000);
        app.clicks("send answers");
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
        assert!(!app.sees("card Allow Once") && !app.sees("own words"));
        assert!(app.sees("card Open"));
    }
}

#[gpui::test]
fn the_list_says_what_a_threads_cards_say(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.plays(1_000);
    let asks = "status Has a question";
    assert!(!app.sees(asks));
    app.gets_card(question());
    assert!(app.sees(asks));
    app.gets_card(asked(false, Some("First")));
    assert!(!app.sees(asks));
    app.gets_card(report("It works.\nAll of it."));
    assert!(app.sees("status It works."));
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
    app.gets_card(place(report("Second."), 13));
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
fn a_press_into_the_chat_beside_moves_no_panel(cx: &mut TestAppContext) {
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
    assert!(app.sees("status Waits for your answer") && app.sees("status Working"));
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
fn a_double_click_resolves_one_thread(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, three());
    app.opens(COORDINATOR);
    app.plays(1_000);
    app.hovers(THREE[0]);
    let at = app.hovers("resolve One");
    built::sent();
    for click_count in [1, 2] {
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
        app.cx.simulate_event(gpui::MouseDownEvent {
            position: at,
            modifiers,
            button,
            click_count,
            first_mouse: false,
        });
        app.cx.simulate_event(gpui::MouseUpEvent {
            position: at,
            modifiers,
            button,
            click_count,
        });
        let role = json!({"kind": "thread", "number": 1, "started_by": "person", "resolved": true});
        app.hears_of("one", |t| {
            t.role = Some(serde_json::from_value(role).unwrap())
        });
        app.draws();
    }
    // (By now it is resolved, and the button is still the same.)
    let sent = built::sent();
    let resolved: Vec<_> = (sent.iter())
        .filter(|r| matches!(r, Request::SetThreadResolved { .. }))
        .collect();
    let one = Request::SetThreadResolved {
        thread_id: id("one"),
        resolved: true,
    };
    assert_eq!(resolved, [&one]);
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
    assert_eq!(app.selected(), Some(id("one")));
    assert!(!app.sees(THREE[0]));
    let away = gpui::point(px(5.), px(5.));
    (app.cx).simulate_mouse_move(away, None, gpui::Modifiers::default());
    app.draws();
    app.hears_of("three", |t| t.status = ThreadStatus::WaitingApproval);
    app.opens(COORDINATOR);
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
    assert!(app.sees("status Waits for you"));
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
    assert_eq!(app.selected(), Some(id(HELPER)));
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
