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

/// Three hours from now, as OpenCode says a time.
fn soon() -> i64 {
    chrono::Utc::now().timestamp_millis() + 3 * 3_600_000
}

/// What OpenCode's service answers, as the engine passes it on.
fn go_plan(percent: f64, limited: bool) -> Value {
    let window = |percent: f64, limited: bool| json!({ "percent": percent, "limited": limited, "resetsAt": soon() });
    let go = json!({
        "rolling": window(percent, limited), "weekly": window(12., false), "monthly": window(7., false),
    });
    aere_limits::opencode::report(&json!({ "go": go }), true)
}

#[gpui::test]
fn a_chat_on_the_go_plan_shows_its_limits_and_another_doesnt(cx: &mut TestAppContext) {
    let mut app = with_a_chat(cx);
    let asked = Rc::new(Cell::new(0));
    let answer = Rc::new(std::cell::RefCell::new(None));
    let (counts, says) = (asked.clone(), answer.clone());
    app.store.update(app.cx, |store, _| {
        store.stand_in = Some(Rc::new(move |body| {
            let Request::PlanLimits { harness, refresh } = body else {
                return Ok(Response::Ok);
            };
            assert_eq!((harness.as_str(), *refresh), (HarnessId::OPENCODE, false));
            counts.set(counts.get() + 1);
            let says: Option<Value> = says.borrow().clone();
            says.map(|info| Response::AgentInfo { info })
                .ok_or_else(|| {
                    loft_protocol::ErrorBody::new(loft_protocol::ErrorCode::Harness, "no internet")
                })
        }));
    });
    let runs = |app: &mut Shown, model: &str| {
        app.state("chat").update(app.cx, |state, cx| {
            let state = state.model.as_mut().unwrap();
            state.thread.harness = HarnessId(HarnessId::OPENCODE.into());
            state.thread.model = Some(model.into());
            cx.notify();
        });
        app.store.update(app.cx, |store, _| {
            store.workspace.threads[0].harness = HarnessId(HarnessId::OPENCODE.into());
        });
        app.draws();
    };
    let reopens = |app: &mut Shown| {
        app.clicks("usage");
        app.clicks("usage");
    };
    // (OpenCode's price of what the plan covers.)
    let of_plan =
        json!({ "reply": { "total": 10 }, "whole": { "cost_usd": 0.0 }, "at_rates": true });
    said(&mut app, usage(of_plan));
    let sign_in = "Sign in to OpenCode to see its limits. ";
    let none = "OpenCode doesn't report plan limits. ";

    // Paid from its balance: it is not asked, and nothing is missing.
    runs(&mut app, "opencode/glm-5.3");
    app.clicks("usage");
    shows(&mut app, &["Tokens 10"], &[none, sign_in, "Go plan "]);
    assert_eq!(asked.get(), 0);

    // On the plan, but nobody is signed in to the account that says it.
    runs(&mut app, "opencode-go/glm-5.3");
    let without = aere_limits::opencode::report(&Value::Null, false);
    *answer.borrow_mut() = Some(without);
    reopens(&mut app);
    assert_eq!(asked.get(), 1);
    shows(&mut app, &["Go plan ", sign_in], &[none]);

    let used = go_plan(42., false);
    let resets = crate::info_cards::limits(&used)[0].resets.clone().unwrap();
    *answer.borrow_mut() = Some(used);
    reopens(&mut app);
    let line: &'static str = format!("5-hour limit 42% used · resets {resets}").leak();
    let prices = ["Spent $0.00", "This chat at API rates $0.00"];
    shows(
        &mut app,
        &["Go plan ", line],
        &[sign_in, none, prices[0], prices[1]],
    );

    // Settings has the same three.
    let (plan, rows) = app.cx.update(|_, cx| {
        let p = crate::theme::Palette::of(cx);
        let (plan, rows) = crate::info_cards::plan_limits(&go_plan(100., true), &p);
        (plan, rows.len())
    });
    assert_eq!((plan.as_deref(), rows), (Some("Go plan"), 3));

    // Another model: they are not this chat's any more.
    runs(&mut app, "opencode/glm-5.3");
    shows(&mut app, &["Tokens 10"], &["Go plan ", line, none]);
    runs(&mut app, "opencode-go/glm-5.3");
    shows(&mut app, &["Go plan ", line], &[]);

    // It can't say it, and never did for this account.
    *answer.borrow_mut() = None;
    let toasts = Rc::new(Cell::new(0));
    let counts = toasts.clone();
    let _told = app.store.update(app.cx, |_, cx| {
        cx.subscribe(&cx.entity(), move |_, _, event, _| {
            let is_one = matches!(event, crate::store::StoreEvent::Notify { .. });
            counts.set(counts.get() + usize::from(is_one));
        })
    });
    reopens(&mut app);
    shows(&mut app, &["Tokens 10"], &["Go plan ", line, none]);
    assert_eq!(toasts.get(), 0);
}

/// Today's words, and its button. Once it is updated it is asked again.
#[gpui::test]
fn an_antigravity_too_old_to_tell_its_limits_can_be_updated(cx: &mut TestAppContext) {
    let mut app = with_a_chat(cx);
    let agent = HarnessId(HarnessId::ANTIGRAVITY.into());
    let is_new = Rc::new(Cell::new(false));
    let says = is_new.clone();
    let status = |version: &str| -> loft_protocol::HarnessStatus {
        serde_json::from_value(json!({ "installed": true, "version": version })).unwrap()
    };
    app.store.update(app.cx, |store, _| {
        (store.harness_status).insert(agent.clone(), status("agy 1.5.16"));
        store.workspace.threads[0].harness = agent.clone();
        store.stand_in = Some(Rc::new(move |body| match body {
            Request::PlanLimits { .. } if says.get() => Ok(Response::AgentInfo {
                info: json!({ "command": { "name": "usage", "data": { "groups": [] } } }),
            }),
            Request::PlanLimits { .. } => Err(loft_protocol::ErrorBody::new(
                loft_protocol::ErrorCode::Unsupported,
                "Update Antigravity to see its limits.",
            )),
            Request::UpdateHarness { .. } => {
                says.set(true);
                Ok(Response::HarnessStatus {
                    status: status("agy 1.6.5"),
                })
            }
            _ => Ok(Response::Ok),
        }));
    });
    app.state("chat").update(app.cx, |state, cx| {
        state.model.as_mut().unwrap().thread.harness = agent.clone();
        cx.notify();
    });
    said(&mut app, usage(json!({ "reply": { "total": 10 } })));
    app.clicks("usage");
    let old = "Antigravity 1.5.16 doesn't report plan limits. A newer one does. ";
    let none = "Antigravity doesn't report plan limits. ";
    shows(&mut app, &[old], &[none]);
    app.clicks("usage-update");
    app.draws();
    assert!(is_new.get());
    shows(&mut app, &[none], &[old, "Updating Antigravity… "]);
}
