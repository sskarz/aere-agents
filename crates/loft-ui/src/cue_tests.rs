// Changed for Aere Agents: new here.

use super::*;
use loft_protocol::{Snapshot, Thread, Turn};
use serde_json::{Value, json};

/// A chat as the engine sends it: its turns' states, what is under way in it, and what it asked.
fn chat(turns: &[&str], under_way: &[Value], requests: &[(&str, Option<&str>)]) -> ThreadModel {
    let thread: Thread = serde_json::from_value(json!({
        "id": "chat", "project_id": "p", "title": "t", "harness": "fake", "model": null,
        "interaction_mode": "ask", "cwd": "/", "status": "idle", "created_at_ms": 0, "updated_at_ms": 0,
    }))
    .unwrap();
    let turn = |(n, status): (usize, &&str)| {
        json!({
            "id": format!("turn{n}"), "thread_id": "chat", "ordinal": n, "status": status,
            "started_at_ms": 1_000, "ended_at_ms": (*status != "running").then_some(9_000),
        })
    };
    let turns: Vec<Turn> = (turns.iter().enumerate())
        .map(|t| serde_json::from_value(turn(t)).unwrap())
        .collect();
    let items = (under_way.iter().enumerate())
        .map(|(n, body)| {
            let item = json!({
                "id": format!("item{n}"), "thread_id": "chat", "turn_id": null, "ordinal": n,
                "status": "in_progress", "body": body, "updated_at_ms": 0,
            });
            serde_json::from_value(item).unwrap()
        })
        .collect();
    let requests = (requests.iter().enumerate())
        .map(|(n, (status, decision))| {
            let request = json!({
                "id": format!("request{n}"), "thread_id": "chat", "turn_id": null, "item_id": null,
                "kind": "tool_approval", "title": "", "detail": {}, "options": [], "status": status,
                "decision": decision, "opened_at_ms": 0,
            });
            serde_json::from_value(request).unwrap()
        })
        .collect();
    ThreadModel::from_snapshot(Snapshot::Thread {
        seq: 1,
        thread,
        turns,
        items,
        requests,
        queue: vec![],
        older: false,
        outline: vec![],
    })
    .unwrap()
}

fn tool(kind: &str) -> Value {
    json!({
        "kind": "tool_call", "tool": "x", "tool_kind": kind, "title": "x", "input": {}, "output": null,
        "is_error": false,
    })
}

fn job(model: &ThreadModel) -> Job {
    news(model, false, true, 0, 5_000).job
}

#[test]
fn he_does_what_the_agent_does() {
    let words = json!({"kind": "assistant_message", "text": "…"});
    let thought = json!({"kind": "reasoning", "text": "…"});
    for (under_way, doing, many) in [
        (vec![], Doing::Think, false),
        (vec![thought.clone()], Doing::Think, false),
        (vec![thought, words.clone()], Doing::Write, false),
        (vec![tool("file_change")], Doing::Write, false),
        (vec![tool("file_read")], Doing::Read, false),
        (vec![tool("command"), tool("search")], Doing::Read, true),
        (vec![tool("command")], Doing::Other, false),
    ] {
        let model = chat(&["completed", "running"], &under_way, &[]);
        assert_eq!(job(&model), Job::Work { doing, many }, "{under_way:?}");
    }
    // What was left open by a turn that is over is no work.
    assert_eq!(job(&chat(&["completed"], &[words], &[])), Job::Rest);
}

#[test]
fn a_question_comes_before_work_and_no_engine_before_all() {
    let model = chat(&["running"], &[tool("command")], &[("open", None)]);
    assert_eq!(job(&model), Job::Ask);
    assert_eq!(news(&model, false, false, 0, 0).job, Job::Away);
}

#[test]
fn he_is_told_how_a_turn_ended() {
    for (status, how, after) in [
        ("completed", Ended::Well, Job::Rest),
        ("interrupted", Ended::Stopped, Job::Rest),
        ("failed", Ended::Badly, Job::Stuck),
    ] {
        let told = news(&chat(&[status], &[], &[]), false, true, 0, 0);
        assert_eq!(told.ended, Some(("turn0".into(), how, 8.)));
        assert_eq!(told.job, after);
    }
    let running = news(&chat(&["running"], &[], &[]), false, true, 0, 0);
    assert_eq!(running.ended, None);
}

#[test]
fn he_is_out_of_ink_until_the_limit_resets() {
    let mut model = chat(&["failed"], &[], &[]);
    for (resets_at_ms, then) in [
        (None, Job::Spent),
        (Some(5_001), Job::Spent),
        (Some(5_000), Job::Rest),
    ] {
        model.thread.limit = Some(loft_protocol::LimitStop {
            resets_at_ms,
            resume: false,
        });
        assert_eq!(job(&model), then);
    }
}

/// The agent goes on without what its reviewer held back.
#[test]
fn he_works_on_beside_a_step_held_back() {
    let with = |status, held: bool| {
        let mut model = chat(&[status], &[], &[("open", None)]);
        if held {
            model.requests[0].detail = json!({ loft_protocol::HELD: {} });
        }
        job(&model)
    };
    assert_eq!(with("running", false), Job::Ask);
    assert!(matches!(with("running", true), Job::Work { .. }));
    assert_eq!(with("completed", true), Job::Ask);
}

#[test]
fn the_last_answer_is_a_yes_or_a_no() {
    let answer =
        |requests: &[_]| news(&chat(&["running"], &[], requests), false, true, 0, 0).answer;
    let (yes, no) = (Some("allow_once"), Some("deny"));
    assert_eq!(answer(&[("open", None)]), None);
    assert_eq!(
        answer(&[("resolved", yes)]),
        Some(("request0".into(), true))
    );
    assert_eq!(
        answer(&[("resolved", yes), ("resolved", no), ("open", None)]),
        Some(("request1".into(), false))
    );
    let stop = Some("deny_and_stop");
    assert_eq!(
        answer(&[("resolved", stop)]),
        Some(("request0".into(), false))
    );
    // One that ran out was answered by nobody.
    assert_eq!(answer(&[("expired", None)]), None);
}

#[test]
fn loop_frame_key_quantizes_and_distinguishes_poses() {
    let base = Seen {
        eyes: at(-0.4, -0.1),
        lids: 1.,
        written: 0.5,
        lean: 0.0,
        dots: [0.0, 0.5, 1.0],
    };
    let same = Seen {
        eyes: at(-0.401, -0.099),
        lids: 0.9,
        written: 0.501,
        lean: 0.02,
        dots: [0.01, 0.502, 0.99],
    };
    assert_eq!(SeenKey::of(base), SeenKey::of(same));

    let blinked = Seen { lids: 0., ..base };
    assert_ne!(SeenKey::of(base), SeenKey::of(blinked));

    let moved_dots = Seen {
        dots: [0.5, 0.5, 1.0],
        ..base
    };
    assert_ne!(SeenKey::of(base), SeenKey::of(moved_dots));
}

#[test]
fn transition_cadence_caps_automatic_frames_at_30hz() {
    assert!((FRAME - 1. / 30.).abs() < 1e-9);
    assert!(INTERACTIVE_FRAME < FRAME);
    assert!(FRAME < LOOP);
}
