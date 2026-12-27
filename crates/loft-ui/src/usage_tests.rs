// Changed for Aere Agents: new here.
//! What a chat used, as the person looks at it. A stand-in answers for the engine.

use super::*;
use loft_protocol::{HarnessId, Usage};
use std::cell::Cell;
use std::rc::Rc;

/// The agent ended its turn in "chat" and said this of it.
fn said(app: &mut Shown, usage: Value) {
    let usage: Usage = serde_json::from_value(usage).unwrap();
    app.state("chat").update(app.cx, |state, cx| {
        let model = state.model.as_mut().unwrap();
        model.turns.last_mut().unwrap().usage = Some(usage);
        cx.notify();
    });
    app.draws();
}

fn words(app: &Shown) -> Vec<String> {
    app.cx
        .read(|cx| app.view.read(cx).usage_card.read(cx).words(cx))
}

fn usage(more: Value) -> Value {
    let mut usage = json!({
        "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_write_tokens": 0,
        "cost_usd": null, "duration_ms": null,
    });
    let more = more.as_object().unwrap().clone();
    usage.as_object_mut().unwrap().extend(more);
    usage
}

fn with_a_chat(cx: &mut TestAppContext) -> Shown<'_> {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.gets("chat", 3);
    app.opens("chat");
    app
}

#[gpui::test]
fn a_chat_says_only_what_its_agent_said_it_used(cx: &mut TestAppContext) {
    let mut app = with_a_chat(cx);
    assert!(!app.sees("usage"), "nothing was said");
    said(&mut app, usage(json!({})));
    assert!(!app.sees("usage"), "nor by an agent that counts nothing");

    let reply = json!({ "total": 1_000, "cache_read": 900, "cache_write": 0, "new_input": 40,
        "answer": 60, "models": [{ "name": "one", "total": 1_000 }] });
    said(&mut app, usage(json!({ "reply": reply })));
    app.clicks("usage");
    assert_eq!(words(&app), ["Tokens 1k"]);
    app.clicks("usage-tokens");
    let unfolded = [
        "Tokens 1k",
        "Read from cache 900",
        "New input 40",
        "Answer 60",
        "one 1k",
    ];
    assert_eq!(words(&app), unfolded);
    assert!(!app.sees("Whole chat"), "the agent doesn't count that");

    // Now it does, and has a price for it.
    let whole = json!({ "tokens": { "total": 84_000 }, "cost_usd": 1.5 });
    said(&mut app, usage(json!({ "reply": reply, "whole": whole })));
    app.clicks("Whole chat");
    assert_eq!(words(&app), ["Tokens 84k", "Spent $1.50"]);
    app.clicks("Last reply");
    app.clicks("usage-tokens");
    assert_eq!(words(&app), ["Tokens 1k", "Spent $1.50"]);

    // On a plan nothing was spent.
    let on_a_plan = json!({ "reply": reply, "whole": whole, "at_rates": true });
    said(&mut app, usage(on_a_plan));
    assert_eq!(words(&app), ["Tokens 1k", "This chat at API rates $1.50"]);
}

/// Only the price, as an agent without counts may say it.
#[gpui::test]
fn a_price_alone_is_shown_too(cx: &mut TestAppContext) {
    let mut app = with_a_chat(cx);
    said(
        &mut app,
        usage(json!({ "whole": { "cost_usd": 0.004 }, "at_rates": true })),
    );
    app.clicks("usage");
    assert_eq!(words(&app), ["This chat at API rates $0.004"]);
    assert!(!app.sees("usage-tokens"));
}

#[gpui::test]
fn only_codex_is_asked_for_the_days(cx: &mut TestAppContext) {
    let mut app = with_a_chat(cx);
    let asked = Rc::new(Cell::new(0));
    let counts = asked.clone();
    app.store.update(app.cx, |store, _| {
        store.stand_in = Some(Rc::new(move |body| {
            let Request::PlanLimits { harness, refresh } = body else {
                return Ok(Response::Ok);
            };
            assert_eq!((harness.as_str(), *refresh), (HarnessId::CODEX, false));
            counts.set(counts.get() + 1);
            let days = json!([{ "date": "2026-11-02", "tokens": 5_000 }, { "date": "2026-11-03", "tokens": 7_000 }]);
            Ok(Response::AgentInfo {
                info: json!({ "days": days }),
            })
        }));
    });
    let reply = json!({ "reply": { "total": 10 } });
    said(&mut app, usage(reply.clone()));
    app.clicks("usage");
    assert_eq!((asked.get(), words(&app)), (0, vec!["Tokens 10".into()]));
    app.clicks("usage");

    app.state("chat").update(app.cx, |state, cx| {
        let model = state.model.as_mut().unwrap();
        model.thread.harness = HarnessId(HarnessId::CODEX.into());
        cx.notify();
    });
    app.draws();
    assert_eq!(asked.get(), 0, "nobody looks");
    app.clicks("usage");
    assert_eq!(asked.get(), 1);
    let expected = ["Tokens 10", "All chats, by day: Nov 3, 7k"];
    assert_eq!(words(&app), expected);
}
