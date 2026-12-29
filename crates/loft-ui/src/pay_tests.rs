// Changed for Aere Agents: new here.
//! What pays for a chat, as the person sees it. A stand-in answers for the engine.

use super::*;
use loft_protocol::{HarnessId, ModelInfo, Pay};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// What the engine knows.
#[derive(Default)]
struct Engine {
    models: HashMap<String, Vec<ModelInfo>>,
    chats: BTreeMap<ThreadId, Option<Pay>>,
    asked: usize,
}

/// How the store knows what it follows.
const WORKSPACE: u64 = 1;

fn model(id: &str, name: &str, group: Option<&str>, pay: Option<Pay>) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        display_name: name.into(),
        group: group.map(Into::into),
        pay,
        ..Default::default()
    }
}

/// A chat with OpenCode, which has models of three companies, and Claude Code, which has a plan.
fn with_a_chat(cx: &mut TestAppContext) -> (Shown<'_>, Rc<RefCell<Engine>>) {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    let key = Pay::api_key().from_shell("ANTHROPIC_API_KEY");
    let go = Some("OpenCode Go");
    let company = Some("Anthropic");
    let engine = Rc::new(RefCell::new(Engine {
        models: [
            (
                "opencode".into(),
                vec![
                    model(
                        "go/glm",
                        "OpenCode Go / GLM",
                        go,
                        Some(Pay::named_plan("Go plan")),
                    ),
                    model("a/opus", "Anthropic / Opus", company, Some(key)),
                    model("go/free", "OpenCode Go / Tiny", go, Some(Pay::free())),
                    model("odd/one", "Odd / One", Some("Odd"), None),
                ],
            ),
            (
                "claude".into(),
                vec![
                    ModelInfo {
                        is_default: true,
                        ..model("opus", "Opus", None, Pay::plan("max"))
                    },
                    model("haiku", "Haiku", None, Pay::plan("max")),
                ],
            ),
        ]
        .into(),
        ..Default::default()
    }));
    let answers = engine.clone();
    app.store.update(app.cx, |store, _| {
        store.ws_sub = Some(WORKSPACE);
        store.stand_in = Some(Rc::new(move |body| {
            let Request::ListModels { harness, .. } = body else {
                return Ok(Response::Ok);
            };
            let mut engine = answers.borrow_mut();
            engine.asked += 1;
            Ok(Response::Models {
                models: engine
                    .models
                    .get(harness.as_str())
                    .cloned()
                    .unwrap_or_default(),
                modes: vec![],
                chats: engine.chats.clone(),
            })
        }));
    });
    app.gets("chat", 3);
    app.opens("chat");
    (app, engine)
}

/// The chat is on this model of this agent now.
fn is_on(app: &mut Shown, agent: &str, model: Option<&str>) {
    let agent = HarnessId(agent.into());
    app.state("chat").update(app.cx, |state, cx| {
        let thread = &mut state.model.as_mut().unwrap().thread;
        thread.harness = agent.clone();
        thread.model = model.map(Into::into);
        cx.notify();
    });
    app.store
        .update(app.cx, |store, cx| store.ensure_models(agent, cx));
    app.draws();
}

/// What the engine says when something else pays.
fn hears_of_a_change(app: &mut Shown, agent: &str) {
    let harness = HarnessId(agent.into());
    let event = loft_protocol::EventEnvelope {
        at_ms: 0,
        seq: 0,
        event: Event::ModelsChanged { harness },
    };
    let sub_id = WORKSPACE;
    app.store.update(app.cx, |store, cx| {
        store.on_client_event(ClientEvent::Event { sub_id, event }, cx)
    });
    app.draws();
}

/// The chat's model has this tag, and none of the others.
fn has_tag(app: &mut Shown, tag: Option<&str>) {
    for name in [
        "chat chat pays Go plan",
        "chat chat pays API key",
        "chat chat pays Free",
        "chat chat pays Max plan",
        "chat chat pays Balance",
    ] {
        let is_it = tag.is_some_and(|tag| name.strip_prefix("chat chat pays ") == Some(tag));
        assert_eq!(app.sees(name), is_it, "{name}, not {tag:?}");
    }
}

#[gpui::test]
fn the_tag_goes_with_the_model_and_the_agent(cx: &mut TestAppContext) {
    let (mut app, engine) = with_a_chat(cx);
    has_tag(&mut app, None);
    for (agent, model, tag) in [
        ("opencode", Some("go/glm"), Some("Go plan")),
        ("opencode", Some("a/opus"), Some("API key")),
        ("opencode", Some("go/free"), Some("Free")),
        ("opencode", Some("odd/one"), None),
        // Not in the list, and it could be anybody's.
        ("opencode", Some("a/new"), None),
        ("claude", None, Some("Max plan")),
        ("claude", Some("haiku"), Some("Max plan")),
        // All of this agent's go over one account.
        ("claude", Some("claude-new"), Some("Max plan")),
        ("codex", None, None),
    ] {
        is_on(&mut app, agent, model);
        has_tag(&mut app, tag);
    }

    // The engine hears of something else: a balance now, for this chat alone.
    is_on(&mut app, "claude", None);
    engine.borrow_mut().chats = [(id("chat"), Some(Pay::balance("Balance")))].into();
    hears_of_a_change(&mut app, "claude");
    has_tag(&mut app, Some("Balance"));
    engine.borrow_mut().chats = [(id("another"), None)].into();
    hears_of_a_change(&mut app, "claude");
    has_tag(&mut app, Some("Max plan"));
    engine.borrow_mut().chats = [(id("chat"), None)].into();
    hears_of_a_change(&mut app, "claude");
    has_tag(&mut app, None);

    // One whose models nobody looked at isn't asked for them.
    let asked = engine.borrow().asked;
    hears_of_a_change(&mut app, "copilot");
    assert_eq!(engine.borrow().asked, asked);
}

/// An answer that comes late doesn't undo a newer one, and after the engine was away it is asked again.
#[gpui::test]
fn the_newest_answer_counts(cx: &mut TestAppContext) {
    use crate::items::built;
    let (mut app, engine) = with_a_chat(cx);
    is_on(&mut app, "claude", None);
    let says = |pay| engine.borrow_mut().chats = [(id("chat"), pay)].into();
    built::is_on_its_way();
    says(Some(Pay::free()));
    hears_of_a_change(&mut app, "claude");
    built::but_no_more();
    says(Some(Pay::balance("Balance")));
    hears_of_a_change(&mut app, "claude");
    has_tag(&mut app, Some("Balance"));
    built::arrives();
    app.draws();
    has_tag(&mut app, Some("Balance"));

    says(None);
    let asked = engine.borrow().asked;
    is_on(&mut app, "claude", None);
    assert_eq!(engine.borrow().asked, asked);
    app.store.update(app.cx, |store, _| {
        store.models_old = store.models.keys().cloned().collect();
    });
    is_on(&mut app, "claude", None);
    has_tag(&mut app, None);
    is_on(&mut app, "claude", None);
    assert_eq!(engine.borrow().asked, asked + 1);
}

#[gpui::test]
fn the_list_stands_under_who_they_come_from(cx: &mut TestAppContext) {
    let (mut app, _engine) = with_a_chat(cx);
    is_on(&mut app, "opencode", Some("a/opus"));
    app.clicks("choice-model");
    let headings = [
        "models of OpenCode Go",
        "models of Anthropic",
        "models of Odd",
    ];
    let mut tops = vec![];
    for heading in headings {
        let bounds = app.cx.debug_bounds(heading);
        tops.push(bounds.unwrap_or_else(|| panic!("no {heading}")).top());
    }
    assert!(tops.is_sorted(), "{tops:?}");
    for (there, what) in [
        (true, "OpenCode Go pays Go plan"),
        (true, "Anthropic pays API key"),
        // The free one says so itself, the others only by their heading.
        (true, "go/free pays Free"),
        (false, "go/glm pays Go plan"),
        (false, "a/opus pays API key"),
        // Several companies: nothing pays for all.
        (false, "picker pays Go plan"),
        (false, "picker pays API key"),
    ] {
        assert_eq!(app.sees(what), there, "{what}");
    }
    // It is between its heading and the next one.
    let free = app.cx.debug_bounds("go/free pays Free").unwrap().top();
    assert!(tops[0] < free && free < tops[1]);
    app.clicks("choice-model");

    // Of an agent with one account it stands over all of them, once.
    is_on(&mut app, "claude", None);
    app.clicks("choice-model");
    assert!(app.sees("picker pays Max plan"));
    assert!(!app.sees("opus pays Max plan"));
}

/// However long the name and narrow the window, the tag can be read.
#[gpui::test]
fn the_name_gives_way_and_the_tag_stays_whole(cx: &mut TestAppContext) {
    let (mut app, engine) = with_a_chat(cx);
    let long = "A model with a very long name that no box has room for, not even a wide one";
    engine.borrow_mut().models.insert(
        "opencode".into(),
        vec![
            model("long", long, None, Some(Pay::api_key())),
            model("short", "B", None, Some(Pay::api_key())),
        ],
    );
    let tag = "chat chat pays API key";
    is_on(&mut app, "opencode", Some("short"));
    let whole = app.cx.debug_bounds(tag).unwrap().size;
    is_on(&mut app, "opencode", Some("long"));
    app.state("chat").update(app.cx, |state, _| {
        let thread = &mut state.model.as_mut().unwrap().thread;
        thread.effort = Some("high".into());
        thread.permission_mode = Some(loft_protocol::PermissionMode::AcceptEdits);
    });
    for width in [1600., 1200., 900., 700., 480., 380.] {
        app.cx.simulate_resize(size(px(width), px(800.)));
        app.draws();
        let button = app.cx.debug_bounds("choice-model").unwrap();
        let tag = app.cx.debug_bounds(tag).unwrap();
        assert_eq!(tag.size, whole, "at {width}");
        assert!(
            tag.right() <= button.right() && button.right() <= px(width),
            "at {width}: {tag:?} in {button:?}"
        );
    }
}
