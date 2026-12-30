// Changed for Aere Agents: new here.
//! What agents changed about their project: the line in the chat with its Undo, and the project's settings.

use super::*;
use crate::settings::project_card::Page;
use loft_protocol::{AgentChange, AgentsMay};

const RECORD: &str = "0f0e0d0c-1111-4222-8333-444455556666";

/// As the engine writes it in the chat.
fn line(state: &str) -> Item {
    let mut kind = json!({"project": REQUEST.to_uppercase(), "words": "Parcels added to Shop", "state": state});
    if state != "working" && state != "failed" {
        kind["record"] = json!(RECORD.to_uppercase());
    }
    card(json!({ "projectChange": kind }))
}

fn made(id: &str, is_undone: bool) -> AgentChange {
    AgentChange {
        id: id.into(),
        title: "Parcels, a tool".into(),
        by: "Fake in t1".into(),
        at_ms: 1_000,
        is_undone,
    }
}

fn changed(changes: Vec<AgentChange>) -> Kept {
    let mut kept = Kept::default();
    kept.context.changes = changes;
    kept
}

/// The changes that were taken back or made again since it was asked last.
fn turned(engine: &Engine) -> Vec<(String, bool)> {
    let asked = std::mem::take(&mut engine.borrow_mut().asked).into_iter();
    let turned = asked.filter_map(|request| match request {
        Request::SetChangeUndone {
            project_id,
            id,
            is_undone,
        } => {
            assert_eq!(project_id.as_str(), "p");
            Some((id, is_undone))
        }
        _ => None,
    });
    turned.collect()
}

#[gpui::test]
fn a_change_is_undone_on_its_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(changed(vec![made(RECORD, false)]));
    for (state, has_undo) in [
        ("working", false),
        ("done", true),
        ("failed", false),
        ("undone", false),
        // (One that this app doesn't know.)
        ("paused", false),
        ("done", true),
    ] {
        app.gets_card(line(state));
        app.draws();
        assert!(app.sees("change line"), "{state}");
        assert_eq!(app.sees("undo change"), has_undo, "{state}");
    }
    built::is_on_its_way();
    app.clicks("undo change");
    app.clicks("undo change");
    built::arrives();
    app.draws();
    assert_eq!(turned(&engine), [(RECORD.to_owned(), true)], "once");
    // It couldn't be: that is said, and it can be tried again.
    engine.borrow_mut().is_away = true;
    app.clicks("undo change");
    app.draws();
    assert_eq!(turned(&engine).len(), 1);
    app.clicks("undo change");
    assert_eq!(turned(&engine).len(), 1);
}

#[gpui::test]
fn the_person_says_what_agents_may(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(Kept::default());
    app.sets_up(Page::Allowed);
    assert!(app.sees("agents may") && !app.sees("turn change 0"));
    for (keys, may) in [
        ("down down down enter", AgentsMay::Never),
        ("down enter", AgentsMay::Ask),
        ("down down enter", AgentsMay::Alone),
    ] {
        app.clicks("agents may");
        app.plays(1_000);
        app.leaves_the_list();
        app.cx.simulate_keystrokes(keys);
        app.draws();
        assert_eq!(engine.borrow().context.agents_may, may, "{keys}");
        app.is_given();
    }
    engine.borrow_mut().refuses = true;
    app.clicks("agents may");
    app.plays(1_000);
    app.leaves_the_list();
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert!(app.sees("said of a change"));
    assert_eq!(engine.borrow().context.agents_may, AgentsMay::Alone);
}

#[gpui::test]
fn a_change_is_undone_and_put_back_in_the_settings(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(changed(vec![made("two", true), made("one", false)]));
    app.sets_up(Page::Allowed);
    app.clicks("turn change 0");
    assert_eq!(turned(&engine), [("two".to_owned(), false)], "Put Back");
    assert!(!app.sees("said of a change"));
    app.clicks("turn change 1");
    assert_eq!(turned(&engine), [("one".to_owned(), true)], "Undo");
    // What is left to do is said, and so is why it couldn't be.
    engine.borrow_mut().left = Some("Type its key in Tools.");
    app.clicks("turn change 0");
    assert!(app.sees("said of a change"));
    engine.borrow_mut().left = None;
    app.clicks("turn change 0");
    assert!(!app.sees("said of a change"));
    engine.borrow_mut().is_away = true;
    app.clicks("turn change 0");
    assert!(app.sees("said of a change"));
}
