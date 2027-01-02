// Changed for Aere Agents: new here.
//! The sheet of a question in a whole window: where it stands, its keys, and going back and on.

use super::*;

#[path = "change_tests.rs"]
mod change_tests;

fn asked(id: &str, options: &[&str], more: Value) -> Value {
    let options: Vec<Value> = (options.iter())
        .map(|label| json!({"label": label, "description": ""}))
        .collect();
    let mut asked = json!({"id": id, "question": format!("{id}?"), "header": id, "options": options, "allow_other": true});
    let more = more.as_object().unwrap().clone();
    asked.as_object_mut().unwrap().extend(more);
    asked
}

/// Three questions: one of two, any of two, and one for words alone.
fn three() -> Value {
    json!({"questions": [
        asked("one", &["Red", "Blue"], json!({})),
        asked("any", &["Tests", "Docs"], json!({"multi_select": true})),
        asked("words", &[], json!({"secret": true})),
    ]})
}

impl Shown<'_> {
    /// A chat with an empty message box that has the keys.
    fn with_box(cx: &mut TestAppContext) -> Shown<'_> {
        let mut app = Shown::new(cx);
        app.gets("chat", 30);
        app.opens("chat");
        let within = app.in_the_box();
        app.cx.simulate_click(within, gpui::Modifiers::default());
        app
    }

    fn is_there(&mut self, what: &'static str) -> bool {
        let bounds = self.cx.debug_bounds(what);
        bounds.is_some_and(|bounds| bounds.size.height > px(0.))
    }

    fn presses_on(&mut self, what: &'static str) {
        let at = self.cx.debug_bounds(what).expect(what).center();
        self.cx.simulate_click(at, gpui::Modifiers::default());
        self.draws();
    }

    /// Keys, after there was time to see what is there.
    fn keys_later(&mut self, keys: &str) {
        self.waits(1_000);
        self.cx.simulate_keystrokes(keys);
        self.draws();
    }

    /// What the agent was answered since it was asked last: each question's name and its answers; or that it was skipped.
    fn told(&mut self) -> Vec<String> {
        self.cx.run_until_parked();
        let told = |request| match request {
            Request::RespondRequest {
                decision, reply, ..
            } => {
                let answers = reply.into_iter().flat_map(|reply| reply.answers);
                let answers = answers.map(|a| format!("{}={}", a.id, a.answers.join("+")));
                let answers: Vec<_> = answers.collect();
                Some(format!("{decision:?} {}", answers.join(" ")))
            }
            Request::Interrupt { .. } => Some("stop".into()),
            _ => None,
        };
        built::sent().into_iter().filter_map(told).collect()
    }
}

#[gpui::test]
fn a_question_takes_the_place_of_an_empty_message_box(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    assert!(app.is_there("message box"));
    app.asks_for("chat", "q", "question", three());
    assert!(app.is_there("own words") && app.is_there("question stop"));
    assert!(!app.is_there("message box"));
    // It has the keys, though the box had them.
    app.keys_later("1 enter");
    app.keys_later("1 2 enter");
    app.hears("chat", "q");
    assert!(app.is_there("message box") && !app.is_there("own words"));
    // And the box has them again.
    app.waits(2_000);
    app.cx.simulate_input("Go on");
    assert_eq!(app.message("chat"), "Go on");
}

#[gpui::test]
fn a_message_that_is_being_written_keeps_its_box(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.cx.simulate_input("Take ");
    app.asks_for("chat", "q", "question", three());
    assert!(app.is_there("message box") && app.is_there("own words"));
    assert!(!app.is_there("question stop"), "the box has its own");
    // Emptied, it stays until the next question comes.
    app.keys_later("secondary-a backspace");
    assert!(app.is_there("message box"));
    app.waits(5_000);
    app.presses_on("choice 0");
    assert!(!app.is_there("message box") && app.is_there("question stop"));
}

#[gpui::test]
fn a_low_window_cuts_off_no_question(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.cx.simulate_resize(gpui::size(px(1_000.), px(480.)));
    app.draws();
    let many = [
        "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
    ];
    let asks = json!({"questions": [asked("one", &many, json!({}))]});
    app.asks_for("chat", "q", "question", asks);
    let ends = |app: &mut Shown, what: &'static str| {
        f32::from(app.cx.debug_bounds(what).expect(what).bottom())
    };
    let skip = ends(&mut app, "skip");
    assert!(skip < 480., "{skip}");
    let first = app.cx.debug_bounds("choice 0").unwrap();
    assert!(first.top() > px(56.), "{first:?}");
    // With a message that is being written under it.
    app.hears("chat", "q");
    app.waits(2_000);
    app.cx.simulate_input("Take ");
    let asks = json!({"questions": [asked("two", &many, json!({}))]});
    app.asks_for("chat", "q2", "question", asks);
    let (skip, all) = (ends(&mut app, "skip"), ends(&mut app, "message box"));
    assert!(skip < all && all < 480., "{skip} {all}");
    let first = app.cx.debug_bounds("choice 0").unwrap();
    assert!(first.top() > px(56.), "{first:?}");
}

#[gpui::test]
fn what_an_agent_asks_in_passing_leaves_the_box_alone(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    let mut asks = three();
    asks[loft_protocol::ASKED_WITH] = json!(loft_protocol::ASK_PERSON);
    app.asks_for("chat", "q", "question", asks);
    app.waits(1_000);
    assert!(app.is_there("message box") && app.is_there("own words"));
    // What the turn waits for comes before it.
    app.asks("chat", "may");
    assert!(app.is_there("AllowOnce") && !app.is_there("own words"));
}

#[gpui::test]
fn the_numbers_and_arrows_only_mark_and_return_picks(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    let asks = json!({"questions": [asked("one", &["Red", "Blue", "Green"], json!({}))]});
    app.asks_for("chat", "q", "question", asks);
    app.told();
    // (Any other key takes the mark away, and a number right after one is typing.)
    for keys in ["2 x", "enter", "down x enter", "2 x 1 enter"] {
        app.keys_later(keys);
        assert_eq!(app.told(), [""; 0], "{keys}");
    }
    // The last is 3; past it is the field.
    app.keys_later("down down enter");
    assert_eq!(app.told(), ["AllowOnce one=Blue"]);
    app.keys_later("up up up enter");
    assert_eq!(app.told(), ["AllowOnce one=Red"]);
    app.keys_later("3 down");
    app.cx.simulate_input("Pink");
    app.keys_later("enter");
    assert_eq!(app.told(), ["AllowOnce one=Pink"]);
    // And up leads back out of it.
    app.keys_later("up enter");
    assert_eq!(app.told(), ["AllowOnce one=Green"]);
}

#[gpui::test]
fn several_questions_go_back_and_on_and_are_sent_together(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.asks_for("chat", "q", "question", three());
    app.told();
    app.keys_later("right");
    app.keys_later("2 enter");
    assert!(app.is_there("send answers"), "the second one is there");
    app.keys_later("1 enter");
    app.keys_later("left");
    assert!(!app.is_there("send answers"));
    app.keys_later("1 enter");
    // The tick is still there.
    app.keys_later("secondary-enter");
    // The last one takes words alone, so the keys are in its field.
    app.waits(1_000);
    app.cx.simulate_input("hunter2");
    assert_eq!(app.told(), [""; 0]);
    app.keys_later("enter");
    assert_eq!(app.told(), ["AllowOnce one=Red any=Tests words=hunter2"]);
    assert_eq!(app.message("chat"), "");
}

#[gpui::test]
fn a_question_is_skipped_alone_and_escape_stops_the_turn(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.asks_for("chat", "q", "question", three());
    app.told();
    app.waits(1_000);
    app.presses_on("skip");
    app.waits(1_000);
    app.presses_on("choice 1");
    app.keys_later("secondary-enter");
    app.waits(5_000);
    app.presses_on("skip");
    assert_eq!(app.told(), ["AllowOnce any=Docs"]);
    app.hears("chat", "q");
    app.asks_for("chat", "q2", "question", three());
    for _ in 0..3 {
        app.waits(5_000);
        app.presses_on("skip");
    }
    assert_eq!(app.told(), ["Deny "]);
    app.keys_later("escape");
    app.waits(1_000);
    app.presses_on("question stop");
    assert_eq!(app.told(), ["stop", "stop"]);
}

/// One press answers now, so a second one mustn't fall on the next question.
#[gpui::test]
fn the_second_press_of_a_double_click_is_not_for_the_next_question(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    let two = |id| asked(id, &["Red", "Blue"], json!({}));
    app.asks_for(
        "chat",
        "q",
        "question",
        json!({"questions": [two("a"), two("b")]}),
    );
    app.told();
    app.waits(5_000);
    app.presses_on("choice 0");
    app.presses_on("choice 0");
    app.waits(600);
    app.presses_on("choice 0");
    assert_eq!(app.told(), [""; 0]);
    app.waits(1_000);
    app.presses_on("choice 1");
    assert_eq!(app.told(), ["AllowOnce a=Red b=Blue"]);
}

#[gpui::test]
fn what_was_typed_on_a_question_that_goes_away_stands_in_the_box(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.asks_for("chat", "q", "question", three());
    app.waits(1_000);
    app.presses_on("own words");
    app.cx.simulate_input("The green one");
    app.hears("chat", "q");
    assert_eq!(app.message("chat"), "The green one");
    // A secret doesn't.
    app.cx.simulate_keystrokes("secondary-a backspace");
    let secret = asked("key", &[], json!({"secret": true}));
    app.asks_for("chat", "s", "question", json!({ "questions": [secret] }));
    app.waits(5_000);
    app.cx.simulate_input("hunter2");
    app.hears("chat", "s");
    assert_eq!(app.message("chat"), "");
}

/// No key says yes to a permission or a plan. Esc says no to it, and stops.
#[gpui::test]
fn escape_stops_a_turn_that_asks_for_a_permission_or_a_plan(cx: &mut TestAppContext) {
    for (kind, detail) in [
        ("tool_approval", json!({"command": "ls"})),
        ("plan", json!({"plan": "1. Look"})),
    ] {
        let mut app = Shown::with_box(cx);
        app.told();
        app.asks_for("chat", "q", kind, detail);
        assert!(app.is_there("message box") && app.is_there("AllowOnce"));
        for keys in ["enter", "secondary-enter", "1 enter", "y enter"] {
            app.keys_later(keys);
            app.keys_later("secondary-a backspace");
        }
        assert_eq!(app.told(), [""; 0], "{kind}");
        app.keys_later("escape");
        assert_eq!(app.told(), ["stop"], "{kind}");
        app.presses_on("AllowOnce");
        assert_eq!(app.told(), ["AllowOnce "], "{kind}");
    }
}

/// With the keys nowhere in particular, Esc is still for the chat that asks, and for no other.
#[gpui::test]
fn escape_stops_it_wherever_the_keys_were(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.told();
    app.cx.update(|window, cx| window.blur(cx));
    app.draws();
    app.asks_for("chat", "q", "tool_approval", json!({"command": "ls"}));
    app.keys_later("escape");
    assert_eq!(app.told(), ["stop"]);
}

/// Of two that are asked at once, each is answered for itself.
#[gpui::test]
fn an_answer_goes_to_what_was_asked(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.told();
    for request in ["first", "second"] {
        app.asks_for(
            "chat",
            request,
            "tool_approval",
            json!({"command": request}),
        );
    }
    let answered = |app: &mut Shown| {
        app.cx.run_until_parked();
        let sent = built::sent()
            .into_iter()
            .filter_map(|request| match request {
                Request::RespondRequest {
                    thread_id,
                    request_id,
                    ..
                } => Some(format!("{} {}", thread_id.as_str(), request_id.as_str())),
                _ => None,
            });
        sent.collect::<Vec<_>>()
    };
    app.waits(5_000);
    app.presses_on("AllowOnce");
    assert_eq!(answered(&mut app), ["chat first"]);
    app.hears("chat", "first");
    app.waits(5_000);
    app.presses_on("AllowOnce");
    assert_eq!(answered(&mut app), ["chat second"]);
}

/// Whatever button comes under the pointer, a press just then isn't for it.
#[gpui::test]
fn no_button_is_pressed_as_it_comes(cx: &mut TestAppContext) {
    let secret = || json!({"questions": [asked("key", &[], json!({"secret": true}))]});
    for (kind, detail, button) in [
        ("plan", json!({"plan": "1. Look"}), "AllowOnce"),
        ("tool_approval", json!({"command": "ls"}), "Deny"),
        ("question", three(), "skip"),
        ("question", secret(), "skip"),
    ] {
        let mut app = Shown::with_box(cx);
        app.told();
        app.asks_for("chat", "q", kind, detail);
        app.presses_on(button);
        assert_eq!(app.told(), [""; 0], "{kind} {button}");
        app.waits(5_000);
        app.presses_on(button);
        let is_first_of_three = button == "skip" && app.is_there("choice 1");
        assert_eq!(app.told().is_empty(), is_first_of_three, "{kind} {button}");
    }
}

/// An in-chat permission card carrying `ALLOW_HERE` offers "Always allow in this project"
/// when disclosure is complete, and withholds it when disclosure is incomplete.
#[gpui::test]
fn permission_card_offers_and_sends_allow_here_when_complete(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.store.update(app.cx, |store, _| {
        store.stand_in = Some(std::rc::Rc::new(|_| Ok(loft_protocol::Response::Ok)));
    });
    app.told();
    app.asks_for(
        "chat",
        "perm-ok",
        "tool_approval",
        json!({
            "tool": "mcp__agentloft__notify_person",
            "input": { "message": "Done" },
            loft_protocol::ALLOW_HERE: loft_protocol::Allowed::ProjectTools,
        }),
    );
    assert!(app.is_there("AllowOnce"));
    assert!(app.is_there("AllowHere"));
    app.waits(5_000);
    app.presses_on("AllowHere");
    app.cx.run_until_parked();
    let sent = built::sent();
    assert!(
        sent.iter().any(|req| matches!(
            req,
            Request::PressCard {
                thread_id,
                request_id,
                press: loft_protocol::CardPress::AllowHere,
                ..
            } if thread_id.as_str() == "chat" && request_id.as_str() == "perm-ok"
        )),
        "expected request-scoped CardPress::AllowHere in {sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|req| matches!(req, Request::PutBackAllowed { .. })),
        "in-chat AllowHere must not use terminal-gated PutBackAllowed: {sent:?}"
    );

    // Oversized payload triggers incomplete-disclosure safety guard: no AllowOnce or AllowHere.
    app.hears("chat", "perm-ok");
    app.asks_for(
        "chat",
        "perm-huge",
        "tool_approval",
        json!({
            "tool": "mcp__agentloft__notify_person",
            "input": { "message": "x".repeat(40_000) },
            loft_protocol::ALLOW_HERE: loft_protocol::Allowed::ProjectTools,
        }),
    );
    assert!(!app.is_there("AllowOnce"));
    assert!(!app.is_there("AllowHere"));
    assert!(app.is_there("Deny"));
}
