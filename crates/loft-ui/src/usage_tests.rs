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

/// These lines of the card are drawn, and none of `others`.
fn shows(app: &mut Shown, lines: &[&'static str], others: &[&'static str]) {
    for line in lines {
        assert!(app.sees(line), "{line}");
    }
    for other in others {
        assert!(!app.sees(other), "{other}");
    }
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
    let project = json!({"id": "p", "name": "Garden", "root_path": "/", "created_at_ms": 0});
    app.store.update(app.cx, |store, _| {
        store.workspace.projects = vec![serde_json::from_value(project).unwrap()];
    });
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
    let parts = ["Read from cache 900", "New input 40", "Answer 60", "one 1k"];
    shows(&mut app, &["Tokens 1k"], &parts);
    app.clicks("usage-tokens");
    shows(&mut app, &parts, &["Written to cache 0", "Thinking 0"]);
    assert!(!app.sees("Whole chat"), "the agent doesn't count that");

    // Now it does, and has a price for it.
    let whole = json!({ "tokens": { "total": 84_000 }, "cost_usd": 1.5 });
    said(&mut app, usage(json!({ "reply": reply, "whole": whole })));
    app.clicks("Whole chat");
    shows(&mut app, &["Tokens 84k", "Spent $1.50"], &parts);
    app.clicks("Last reply");
    shows(&mut app, &["Tokens 1k", "Spent $1.50"], &[]);
    shows(&mut app, &parts, &[]);

    // On a plan nothing was spent.
    let on_a_plan = json!({ "reply": reply, "whole": whole, "at_rates": true });
    said(&mut app, usage(on_a_plan));
    let at_rates = "This chat at API rates $1.50";
    shows(&mut app, &[at_rates], &["Spent $1.50"]);
    app.clicks("usage-tokens");
    shows(&mut app, &["Tokens 1k"], &parts);
    shows(&mut app, &[], &[at_rates]);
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
    shows(&mut app, &["This chat at API rates $0.004"], &[]);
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
    shows(&mut app, &["Tokens 10"], &[]);
    assert_eq!(asked.get(), 0);
    app.clicks("usage");

    app.state("chat").update(app.cx, |state, cx| {
        let model = state.model.as_mut().unwrap();
        model.thread.harness = HarnessId(HarnessId::CODEX.into());
        cx.notify();
    });
    app.store.update(app.cx, |store, _| {
        store.workspace.threads[0].harness = HarnessId(HarnessId::CODEX.into());
    });
    app.draws();
    assert_eq!(asked.get(), 0, "nobody looks");
    app.clicks("usage");
    assert_eq!(asked.get(), 1);
    app.clicks("usage-tokens");
    shows(&mut app, &["All chats, by day Nov 3, 7k"], &[]);

    // One that is turned off isn't started for that.
    app.clicks("usage");
    app.store.update(app.cx, |store, _| {
        store.disabled_agents.insert(HarnessId::CODEX.into());
    });
    app.clicks("usage");
    assert_eq!(asked.get(), 1);
}
