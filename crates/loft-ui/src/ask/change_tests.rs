// Changed for Aere Agents: new here.
//! What an agent wants to change about its project, in a whole window: its card, what says yes to it, and what is left of it in the chat.

use super::*;
use crate::ask::change::{read, shown_words};
use loft_protocol::{ErrorBody, ErrorCode, Response};
use std::cell::Cell;
use std::rc::Rc;

fn tool(keys: &[&str]) -> Value {
    json!({"project": "Shop", "tool": {"name": "Parcels", "target": "npx parcels", "isProgram": true, "keys": keys}})
}

fn rules(old: &str, new: &str) -> Value {
    json!({"project": "Shop", "instructions": {"old": old, "new": new}})
}

/// What the engine was told of the change since it was asked last.
#[derive(Debug, PartialEq)]
enum Said {
    Yes(Vec<(String, String)>),
    No,
}

impl Shown<'_> {
    fn wants(&mut self, request: &str, change: Value) {
        let detail = json!({"asked_with": loft_protocol::PROJECT_SETUP, "change": change});
        self.asks_for("chat", request, "question", detail);
    }

    fn said(&mut self) -> Vec<Said> {
        self.cx.run_until_parked();
        let said = |request| match request {
            Request::AllowChange {
                thread_id, keys, ..
            } => {
                assert_eq!(thread_id, id("chat"));
                let keys = keys.into_iter();
                let keys = keys.map(|(name, key)| (name, key.expose().to_owned()));
                Some(Said::Yes(keys.collect()))
            }
            Request::RespondRequest {
                decision, reply, ..
            } => {
                assert_eq!(decision, loft_protocol::DecisionKind::Deny);
                assert!(reply.is_none());
                Some(Said::No)
            }
            _ => None,
        };
        built::sent().into_iter().filter_map(said).collect()
    }

    /// The engine takes what it is told, or not.
    fn engine_takes(&mut self) -> Rc<Cell<bool>> {
        let takes = Rc::new(Cell::new(true));
        let own = takes.clone();
        self.store.update(self.cx, |store, _| {
            store.stand_in = Some(Rc::new(move |_| match own.get() {
                true => Ok(Response::Ok),
                false => Err(ErrorBody::new(ErrorCode::Conflict, "Not now.")),
            }));
        });
        takes
    }

    fn types_key(&mut self, field: &'static str, key: &str) {
        self.presses_on(field);
        self.cx.simulate_input(key);
        self.draws();
    }
}

#[gpui::test]
fn a_change_is_allowed_on_its_card_and_only_once(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.engine_takes();
    app.wants("q", tool(&[]));
    app.said();
    assert!(app.is_there("change card") && app.is_there("message box"));
    assert!(!app.is_there("own words"), "no form of a question");
    app.presses_on("change yes");
    app.presses_on("change no");
    assert_eq!(app.said(), [], "a press meant for what was there before");
    app.waits(1_000);
    app.presses_on("change yes");
    assert_eq!(app.said(), [Said::Yes(vec![])]);
    app.waits(5_000);
    app.presses_on("change yes");
    app.presses_on("change no");
    assert_eq!(app.said(), []);
    app.hears("chat", "q");
    assert!(!app.is_there("change card") && app.is_there("message box"));
}

#[gpui::test]
fn a_no_is_a_plain_no(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.wants("q", tool(&["PARCELS_KEY"]));
    app.waits(1_000);
    app.said();
    app.presses_on("change no");
    assert_eq!(app.said(), [Said::No]);
}

/// Whoever writes a message goes on with it, and their Return sends that.
#[gpui::test]
fn no_key_answers_a_change(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.cx.simulate_input("Take ");
    app.wants("q", tool(&[]));
    app.said();
    app.cx.simulate_input("two");
    assert_eq!(app.message("chat"), "Take two");
    app.keys_later("secondary-a backspace");
    for keys in ["1", "tab enter", "tab space", "enter", "y"] {
        app.keys_later(keys);
        assert_eq!(app.said(), [], "{keys}");
    }
    assert!(app.is_there("change card"));
    // Nor does one with a field take the keys.
    app.hears("chat", "q");
    // (Tab went on from the message box.)
    let place = app.in_the_box();
    app.cx.simulate_click(place, Default::default());
    app.keys_later("secondary-a backspace");
    app.cx.simulate_input("Take ");
    app.wants("r", tool(&["PARCELS_KEY"]));
    app.waits(2_000);
    app.cx.simulate_input("three");
    assert_eq!(app.message("chat"), "Take three");
}

#[gpui::test]
fn a_yes_takes_every_key_the_tool_needs(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.engine_takes();
    app.wants("q", tool(&["PARCELS_KEY", "PARCELS_SHOP"]));
    app.waits(1_000);
    app.said();
    app.presses_on("change yes");
    app.types_key("change key 0", " one ");
    app.presses_on("change yes");
    assert_eq!(app.said(), [], "one is missing");
    // Return leads to the one that is missing, and from there says yes.
    app.presses_on("change key 0");
    app.keys_later("enter");
    assert_eq!(app.said(), []);
    app.cx.simulate_input("two");
    app.keys_later("enter");
    let keys = [("PARCELS_KEY", "one"), ("PARCELS_SHOP", "two")];
    let keys = keys.map(|(name, key)| (name.to_owned(), key.to_owned()));
    assert_eq!(app.said(), [Said::Yes(keys.to_vec())]);
    assert_eq!(app.message("chat"), "", "no key gets into a message");
}

#[gpui::test]
fn one_that_couldnt_be_made_can_be_allowed_again(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    let takes = app.engine_takes();
    takes.set(false);
    app.wants("q", tool(&["PARCELS_KEY"]));
    app.waits(1_000);
    app.types_key("change key 0", "one");
    app.said();
    let yes = Said::Yes(vec![("PARCELS_KEY".into(), "one".into())]);
    app.presses_on("change yes");
    assert_eq!(app.said(), [yes]);
    assert!(app.is_there("change problem"));
    // What was typed is still there.
    takes.set(true);
    app.waits(1_000);
    app.presses_on("change yes");
    let yes = Said::Yes(vec![("PARCELS_KEY".into(), "one".into())]);
    assert_eq!(app.said(), [yes]);
    assert!(!app.is_there("change problem"));
}

/// Then a yes would be to something the person can't see.
#[gpui::test]
fn what_cant_be_read_has_no_yes(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.wants("q", json!({"project": 3}));
    app.waits(1_000);
    app.said();
    assert!(app.is_there("change card") && !app.is_there("change yes"));
    app.presses_on("change no");
    assert_eq!(app.said(), [Said::No]);
}

#[gpui::test]
fn a_long_change_keeps_its_buttons_and_the_box_on_the_screen(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    let old: Vec<_> = (0..900).map(|n| format!("Old {n}")).collect();
    let new: Vec<_> = (0..900).map(|n| format!("New {n}")).collect();
    app.wants("q", rules(&old.join("\n"), &new.join("\n")));
    let parts = app.cx.debug_bounds("change parts").unwrap();
    assert!(parts.size.height <= px(320.), "{parts:?}");
    for what in ["change yes", "change no", "message box"] {
        let at = app.cx.debug_bounds(what).unwrap();
        assert!(at.top() >= px(0.) && at.bottom() <= px(800.), "{what}");
    }
}

/// The turn stands still for a command, not for this.
#[gpui::test]
fn what_the_turn_waits_for_comes_first(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    app.wants("q", tool(&[]));
    app.asks("chat", "may");
    assert!(app.is_there("AllowOnce") && !app.is_there("change card"));
    app.hears("chat", "may");
    assert!(app.is_there("change card"));
}

/// All of what a yes does stands on the card, and what can't be seen is spelled out.
#[test]
fn a_card_says_all_of_a_change() {
    let says = |change: Value| {
        let change = serde_json::from_value(change).unwrap();
        shown_words(&change, "this computer")
    };
    let runs = "A program that runs on this computer";
    assert_eq!(says(tool(&[])), ["npx parcels", runs]);
    let mut web = tool(&[]);
    web["tool"]["isProgram"] = json!(false);
    web["tool"]["target"] = json!("https://example.com/mcp");
    assert_eq!(says(web), ["https://example.com/mcp"]);
    let skill = json!({"project": "Shop", "skill": {"name": "parcels", "summary": "For them", "text": "One\n\nTwo"}});
    assert_eq!(says(skill), ["For them", "One\n\nTwo"]);
    let words = says(rules("Be\u{202E} kind\nStay", "Be brief\nBe quick\nStay"));
    assert_eq!(words[0], "Instructions");
    assert!(
        words[1].starts_with("\u{2212} Be") && !words[1].contains('\u{202E}'),
        "{words:?}"
    );
    assert_eq!(words[2..], ["+ Be brief\n+ Be quick", "Stay"]);
    let model = json!({"project": "Shop", "models": [
        {"role": "thread", "agent": "codex", "value": "g", "old": "Automatic", "new": "GPT-6"},
    ]});
    assert_eq!(says(model), ["New threads use Automatic \u{2192} GPT-6"]);
}

fn asked_there(change: Value) -> Option<loft_protocol::ProjectChange> {
    read(&serde_json::from_value(change).unwrap())
}

#[test]
fn a_change_from_another_machine_is_read_whole_or_not_at_all() {
    let change = asked_there(tool(&["PARCELS_KEY"])).unwrap();
    assert_eq!(change.question(), "Add Parcels to Shop?");
    assert_eq!(change.keys(), ["PARCELS_KEY"]);
    assert!(asked_there(rules("Old", "New")).is_some());
    let model = |role: &str, new: &str| json!({"project": "Shop", "models": [{"role": role, "agent": "codex", "old": "Automatic", "new": new}]});
    assert!(asked_there(model("thread", "GPT-6")).is_some());
    let long = "x".repeat(201);
    let mut named = tool(&[]);
    named["tool"]["name"] = json!(long);
    let mut skill = tool(&[]);
    skill["tool"] = json!(null);
    for (what, change) in [
        ("a role this app doesn't know", model("reviewer", "GPT-6")),
        ("a model without a name", model("thread", " ")),
        ("a long name of a model", model("thread", &long)),
        ("a long name", named),
        ("a long name of a key", tool(&[&long])),
        ("nothing", skill),
    ] {
        assert!(asked_there(change).is_none(), "{what}");
    }
}

/// What the agent is told of the answer is on the card already.
#[gpui::test]
fn what_an_agent_is_told_of_a_change_isnt_in_the_chat(cx: &mut TestAppContext) {
    let mut app = Shown::with_box(cx);
    let has = |app: &Shown| {
        let state = app.state("chat");
        app.cx.read(|cx| state.read(cx).rows.len())
    };
    let before = has(&app);
    let mut says = |name: &str, from: Value| {
        let item = json!({
            "id": name, "thread_id": "chat", "turn_id": null, "ordinal": 2_000 + name.len(), "status": "completed",
            "updated_at_ms": 0, "body": {"kind": "user_message", "text": "Parcels was added.", "from": from},
        });
        app.state("chat").update(app.cx, |state, cx| {
            let seq = state.model.as_ref().unwrap().seq + 1;
            let item = serde_json::from_value(item).unwrap();
            let event = loft_protocol::Event::ItemUpserted { item };
            let event = loft_protocol::EventEnvelope {
                seq,
                at_ms: 0,
                event,
            };
            state.apply_event(&event, cx);
        });
        app.draws();
        has(&app)
    };
    assert_eq!(says("of-it", json!({"who": "change"})), before);
    assert!(says("mine", json!(null)) > before);
}

/// A reader's press on the field of a key brings the keys there, and one on Add takes what was typed along.
#[gpui::test]
fn a_reader_gets_to_the_key_that_is_asked_for(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.opens("chat");
    app.wants("r1", tool(&["PARCELS_KEY"]));
    app.waits(1_000);
    app.said();
    app.reader_presses("PARCELS_KEY");
    app.cx.simulate_input("tulip");
    app.draws();
    app.reader_presses("Add");
    app.waits(1_000);
    let keys = vec![("PARCELS_KEY".into(), "tulip".into())];
    assert_eq!(app.said(), [Said::Yes(keys)]);
}
