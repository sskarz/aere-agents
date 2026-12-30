// Added for Aere Agents.
//! Recordings of the real OpenCode, as in `helpers::tests`: what it was sent
//! while they were made has to be what is sent here.

use super::super::helpers::tests::{
    Shown, asks, at_work, begins, call, its, says, sent, status, update,
};
use super::super::*;
use super::*;
use loft_protocol::DecisionKind;

const WOKEN: &str = include_str!("../../../fixtures/opencode-2.7.0-goes-on-by-itself.jsonl");
const ALONE: &str = include_str!("../../../fixtures/opencode-2.7.0-helper-stopped-alone.jsonl");
const WITH: &str =
    include_str!("../../../fixtures/opencode-2.7.0-helpers-stopped-with-the-answer.jsonl");
const AFTER: &str =
    include_str!("../../../fixtures/opencode-2.7.0-helpers-stopped-after-the-answer.jsonl");

const DONE: TurnStatus = TurnStatus::Completed;
const STOPPED: TurnStatus = TurnStatus::Interrupted;
const RUNS: TurnStatus = TurnStatus::Running;

/// The methods sent, each with the session it is for.
fn asked(out: &[Out]) -> Vec<String> {
    let all = sent(out).into_iter().filter(|v| v.get("method").is_some());
    all.map(|v| {
        let session = str_at(&v["params"], "sessionId");
        format!("{} {session}", str_at(v, "method"))
    })
    .collect()
}

/// Says the lines until `stop` is in one, and gives what is sent by then.
fn hears(
    t: &mut Translator,
    shown: &mut Shown,
    lines: &mut std::str::Lines,
    stop: &str,
) -> Vec<Out> {
    let mut all = Vec::new();
    for line in lines.by_ref() {
        let out = t.on_line(line);
        shown.hears(&out);
        all.extend(out);
        if !stop.is_empty() && line.contains(stop) {
            return all;
        }
    }
    assert!(stop.is_empty(), "{stop} wasn't said");
    all
}

/// The sessions of the helpers in a recording, in the order they began.
fn helpers_of(recording: &str) -> Vec<String> {
    let created = recording.lines().filter_map(|line| {
        let v: Value = serde_json::from_str(line).unwrap();
        (v["params"]["status"] == "created").then(|| str_at(&v["params"], "childSessionId"))
    });
    created.collect()
}

fn words(text: &str) -> Value {
    update(
        json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m",
        "content": { "type": "text", "text": text } }),
    )
}

fn ends_its_turn(t: &mut Translator, shown: &mut Shown) -> Vec<Out> {
    let out = t.on_value(&json!({ "id": 3, "result": { "stopReason": "end_turn" } }));
    shown.hears(&out);
    out
}

#[test]
fn what_it_writes_when_a_helper_ends_is_a_turn() {
    let (mut t, mut shown) = begins();
    let mut lines = WOKEN.lines();
    says(&mut t, &mut shown, &mut lines, r#""stopReason""#);
    assert_eq!(shown.turns, [DONE]);
    // Its helpers' words and steps are no turn.
    says(&mut t, &mut shown, &mut lines, r#""text":"woken.""#);
    assert_eq!(shown.turns, [DONE]);
    assert_eq!(t.settles(), None);
    says(&mut t, &mut shown, &mut lines, r#""text":"Wo""#);
    assert_eq!(shown.turns, [DONE, RUNS]);
    let (said, quiet) = t.settles().unwrap();
    assert_eq!(quiet, AFTER_WORDS);
    says(&mut t, &mut shown, &mut lines, "");
    // Each word begins the time again.
    assert!(t.settles().unwrap().0 > said);
    assert_eq!(shown.all().last().unwrap(), "Woken again. …");
    shown.hears(&t.finish_autonomous_turn());
    assert_eq!(shown.turns, [DONE, DONE]);
    assert_eq!(
        shown.all(),
        [
            "Agent: Read the notes",
            "  Going.",
            "  Agent: Look deeper",
            "    Deep.",
            "    Shell: sleep 5; echo x",
            "    Deep done.",
            "  One waits.",
            "  One woken.",
            "Main first.",
            "Woken again.",
        ]
    );
    assert!(shown.waits_for.last().unwrap().is_empty());
}

#[test]
fn its_own_turn_isnt_over_while_a_step_runs() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    ends_its_turn(&mut t, &mut shown);
    let step = |kind: &str, status: &str| {
        update(
            json!({ "sessionUpdate": kind, "toolCallId": "b", "name": "shell",
            "kind": "execute", "status": status, "rawInput": { "command": "make" } }),
        )
    };
    shown.hears(&t.on_value(&step("tool_call", "pending")));
    assert_eq!(shown.turns, [DONE, RUNS]);
    assert_eq!(t.settles(), None);
    shown.hears(&t.on_value(&step("tool_call_update", "in_progress")));
    assert_eq!(t.settles(), None);
    shown.hears(&t.on_value(&step("tool_call_update", "completed")));
    let (said, quiet) = t.settles().unwrap();
    assert_eq!(quiet, AFTER_A_STEP);
    // What a helper does meanwhile doesn't count.
    let look = json!({ "messageId": "h", "content": { "type": "text", "text": "Hm" } });
    shown.hears(&t.on_value(&its("agent_message_chunk", look)));
    assert_eq!(t.settles(), Some((said, AFTER_A_STEP)));
    shown.hears(&t.on_value(&words("Made.")));
    assert_eq!(t.settles().unwrap().1, AFTER_WORDS);
    // A message into it has it think again.
    t.steering = true;
    shown.hears(&t.steer_with("and now?", Vec::new()));
    assert_eq!(t.settles().unwrap().1, AFTER_A_STEP);
}

/// Another agent's words outside a turn stay what they were.
#[test]
fn only_these_two_begin_a_turn_by_themselves() {
    let (mut t, mut shown) = at_work();
    ends_its_turn(&mut t, &mut shown);
    t.id = HarnessId::KIRO.into();
    shown.hears(&t.on_value(&words("Late")));
    assert_eq!(shown.turns, [DONE]);
}

#[test]
fn a_stop_ends_the_helpers_and_then_the_answer() {
    let (mut t, mut shown) = begins();
    let mut lines = WITH.lines();
    says(&mut t, &mut shown, &mut lines, r#""text":"is ""#);
    let [outer, inner] = &helpers_of(WITH)[..] else {
        panic!("two helpers")
    };
    // The one no other works for goes first.
    assert_eq!(asked(&t.interrupt()), [format!("session/close {inner}")]);
    assert!(t.waits_for_helpers());
    let out = hears(&mut t, &mut shown, &mut lines, r#""status":"interrupted""#);
    assert_eq!(asked(&out), [format!("session/close {outer}")]);
    let out = hears(&mut t, &mut shown, &mut lines, r#""status":"interrupted""#);
    let main = str_at(
        &serde_json::from_str::<Value>(WITH.lines().nth(1).unwrap()).unwrap()["result"],
        "sessionId",
    );
    assert_eq!(asked(&out), [format!("session/cancel {main}")]);
    assert!(!t.waits_for_helpers());
    says(&mut t, &mut shown, &mut lines, r#""stopReason""#);
    assert_eq!(shown.turns, [STOPPED]);
    assert!(shown.waits_for.last().unwrap().is_empty());
    assert_eq!(
        shown.all(),
        [
            "Agent: Read the notes ✗",
            "  Going.",
            "  Agent: Look deeper ✗",
            "    Deep.",
            "    Shell: sleep 6; echo x ✗",
            "  I wait for the deep ",
            "While they work, here is ",
        ]
    );
    // The next message is answered as ever.
    shown.hears(&t.start_turn("and now?"));
    says(&mut t, &mut shown, &mut lines, "");
    assert_eq!(shown.turns, [STOPPED, DONE]);
    assert_eq!(shown.all().last().unwrap(), "Woken again.");
}

/// The outer helper had said its last and waited for its own.
#[test]
fn a_stop_ends_helpers_that_only_wait() {
    let (mut t, mut shown) = begins();
    let mut lines = AFTER.lines();
    for _ in 0..2 {
        says(&mut t, &mut shown, &mut lines, "sleep 5");
    }
    assert_eq!(shown.turns, [DONE]);
    let [outer, inner] = &helpers_of(AFTER)[..] else {
        panic!("two helpers")
    };
    assert_eq!(asked(&t.interrupt()), [format!("session/close {inner}")]);
    // Woken by that, or not yet: it has to go too.
    let out = hears(&mut t, &mut shown, &mut lines, r#""status":"interrupted""#);
    assert_eq!(asked(&out), [format!("session/close {outer}")]);
    let out = hears(&mut t, &mut shown, &mut lines, r#""status":"running""#);
    assert_eq!(asked(&out), [format!("session/close {outer}")]);
    let main = t.session_id.clone().unwrap();
    let out = hears(&mut t, &mut shown, &mut lines, r#""status":"interrupted""#);
    // No prompt is open: only this keeps the agent from going on.
    assert_eq!(asked(&out), [format!("session/close {main}")]);
    // A message sent now waits until the conversation is open again.
    assert!(asked(&t.start_turn("and now?")).is_empty());
    let out = hears(&mut t, &mut shown, &mut lines, r#""id":7"#);
    assert_eq!(asked(&out), [format!("session/resume {main}")]);
    let out = hears(&mut t, &mut shown, &mut lines, r#""id":8"#);
    assert_eq!(
        asked(&out).last().unwrap(),
        &format!("session/prompt {main}")
    );
    shown.turns.push(RUNS);
    says(&mut t, &mut shown, &mut lines, "");
    assert_eq!(shown.turns, [DONE, DONE]);
    let all = shown.all();
    assert_eq!(all[0], "Agent: Read the notes ✗");
    // Nothing of what it began to write as it was stopped.
    assert_eq!(all[all.len() - 2..], ["Main first.", "Later."]);
    assert!(shown.waits_for.last().unwrap().is_empty());
}

/// The agent goes on without it.
#[test]
fn one_helper_is_stopped_alone() {
    let (mut t, mut shown) = begins();
    let mut lines = ALONE.lines();
    says(&mut t, &mut shown, &mut lines, r#""text":"I ""#);
    let step = shown.row_of("Agent: Read the notes");
    assert!(t.stop_helper("another").is_empty());
    let helper = &helpers_of(ALONE)[0];
    let out = t.stop_helper(&step);
    assert_eq!(asked(&out), [format!("session/close {helper}")]);
    assert_eq!(sent(&out).len(), 1);
    let out = hears(&mut t, &mut shown, &mut lines, "");
    assert!(asked(&out).is_empty());
    assert_eq!(shown.turns, [DONE]);
    assert_eq!(
        shown.all(),
        [
            "Agent: Read the notes ✗",
            "  Going.",
            "  Shell: sleep 5; echo x ✗",
            "While they work, here is what I know.",
            "Woken and long and on.",
        ]
    );
    assert!(shown.notices.is_empty());
}

/// A status of the helper `D`, which `C` began.
fn inner(t: &mut Translator, how: &str) -> Vec<Out> {
    status(
        t,
        how,
        json!({ "childSessionId": "D", "parentSessionId": "C" }),
    )
}

#[test]
fn a_helper_that_doesnt_end_is_said_to_work() {
    let still = "The subagent “Look” couldn’t be stopped and still works.";
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    assert_eq!(asked(&t.interrupt()), ["session/close C"]);
    shown.hears(&t.on_value(&json!({ "id": 4, "error": { "message": "no" } })));
    assert!(t.stops().is_some());
    let out = t.give_up_stopping();
    shown.hears(&out);
    // The answer is stopped without it.
    assert_eq!(asked(&out), ["session/cancel S"]);
    assert_eq!(t.stops(), None);
    assert!(!t.is_lost());
    assert_eq!(shown.notices, [still]);
    assert_eq!(shown.all(), ["Agent: Look …"]);
    assert_eq!(shown.waits_for.last().unwrap(), &["Look"]);

    // One that can't close anything says it at once, and shows the step as
    // open again.
    t.can_close = false;
    let out = t.stop_helper("a");
    assert!(matches!(&out[0],
        Out::Event(HarnessEvent::ItemReopened { native_id }) if native_id == "a"));
    shown.hears(&out);
    assert_eq!(shown.notices, [still, still]);
}

/// Where nothing but it goes on, another process is to go on with the
/// conversation, also if that can't be opened again.
#[test]
fn a_stop_that_fails_ends_the_process() {
    let begin = || {
        let (mut t, mut shown) = at_work();
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        ends_its_turn(&mut t, &mut shown);
        assert_eq!(asked(&t.interrupt()), ["session/close C"]);
        (t, shown)
    };
    let (mut t, mut shown) = begin();
    let out = t.give_up_stopping();
    assert!(asked(&out).is_empty());
    assert!(t.is_lost());
    shown.hears(&out);
    assert_eq!((&shown.turns[..], shown.notices.len()), (&[DONE][..], 0));

    // A message sent meanwhile is said not to have arrived.
    let (mut t, mut shown) = begin();
    let out = t.start_turn("more");
    assert!(asked(&out).is_empty());
    shown.hears(&out);
    let out = t.give_up_stopping();
    shown.hears(&out);
    assert!(t.is_lost());
    assert_eq!(shown.turns.last(), Some(&TurnStatus::Failed));
    let unsent = |out: &Out| matches!(out, Out::Event(HarnessEvent::Unsent));
    assert!(out.iter().any(unsent));

    let closed = || {
        let (mut t, mut shown) = begin();
        let out = status(&mut t, "interrupted", json!({}));
        shown.hears(&out);
        assert_eq!(asked(&out), ["session/close S"]);
        assert_eq!(t.stops().unwrap().1, OPEN_WAIT);
        t
    };
    // Closing takes for ever.
    let mut t = closed();
    t.give_up_stopping();
    assert!(t.is_lost());
    // It can't be opened again.
    let mut t = closed();
    let out = t.on_value(&json!({ "id": 5, "result": {} }));
    assert_eq!(asked(&out), ["session/resume S"]);
    t.on_value(&json!({ "id": 6, "error": { "message": "no" } }));
    assert!(t.is_lost());
    // It can.
    let mut t = closed();
    t.on_value(&json!({ "id": 5, "result": {} }));
    t.on_value(&json!({ "id": 6, "result": {} }));
    assert!(!t.is_lost());
    assert_eq!(t.stops(), None);
}

/// Sent while the helpers end, and stopped as well.
#[test]
fn a_message_sent_during_a_stop_waits_or_is_stopped() {
    for is_stopped in [false, true] {
        let (mut t, mut shown) = at_work();
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        ends_its_turn(&mut t, &mut shown);
        t.interrupt();
        shown.hears(&t.start_turn("more"));
        if is_stopped {
            shown.hears(&t.interrupt());
            assert_eq!(shown.turns, [DONE, STOPPED]);
        }
        shown.hears(&status(&mut t, "interrupted", json!({})));
        shown.hears(&t.on_value(&json!({ "id": 5, "result": {} })));
        let out = t.on_value(&json!({ "id": 6, "result": {} }));
        let sent: &[&str] = match is_stopped {
            true => &[],
            false => &["session/prompt S"],
        };
        assert_eq!(asked(&out), sent);
    }
}

/// Whoever begins while all is being stopped, or works for one that is.
#[test]
fn a_helper_that_begins_during_a_stop_is_stopped() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    assert_eq!(asked(&t.interrupt()), ["session/close C"]);
    let before = t.stops().unwrap().0;
    assert_eq!(asked(&inner(&mut t, "created")), ["session/close D"]);
    assert!(t.stops().unwrap().0 > before, "it has its own time to end");
    assert!(asked(&status(&mut t, "interrupted", json!({}))).is_empty());
    let out = inner(&mut t, "interrupted");
    assert_eq!(asked(&out), ["session/cancel S"]);

    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    assert_eq!(asked(&t.stop_helper("a")), ["session/close C"]);
    assert_eq!(asked(&inner(&mut t, "created")), ["session/close D"]);
    // Nobody else is.
    let other = json!({ "childSessionId": "E" });
    assert!(asked(&status(&mut t, "created", other)).is_empty());

    // Once the conversation is closed nothing more is told of it.
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    ends_its_turn(&mut t, &mut shown);
    t.interrupt();
    let out = status(&mut t, "interrupted", json!({}));
    assert_eq!(asked(&out), ["session/close S"]);
    assert_eq!(asked(&inner(&mut t, "created")), ["session/close D"]);
}

/// Nobody is asked for what they stopped.
#[test]
fn a_question_that_comes_after_a_stop_is_answered_for_them() {
    let make = |from: &str| {
        let mut call = json!({ "toolCallId": "x", "title": "make", "name": "shell",
            "kind": "execute", "rawInput": { "command": "make" } });
        if !from.is_empty() {
            call["_meta"] = json!({ "opencode/child-session": { "id": from } });
        }
        json!({ "id": 10, "method": "session/request_permission", "params": {
            "sessionId": "S", "toolCall": call, "options": [
                { "optionId": "once", "kind": "allow_once", "name": "Allow once" }] } })
    };
    let which = json!({ "id": 10, "method": "elicitation/create", "params": {
        "sessionId": "S", "mode": "form", "message": "Which one?",
        "requestedSchema": { "type": "object", "properties": {
            "q0": { "type": "string", "title": "Which one?" } } } } });
    let is_asked = |out: &[Out]| {
        let opens = |out: &Out| matches!(out, Out::Event(HarnessEvent::RequestOpened { .. }));
        out.iter().any(opens)
    };
    let no = json!({ "outcome": { "outcome": "cancelled" } });

    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    t.stop_helper("a");
    let out = t.on_value(&make("C"));
    assert!(!is_asked(&out));
    assert_eq!(sent(&out)[0]["result"], no);
    // The agent itself goes on.
    assert!(is_asked(&t.on_value(&make(""))));
    t.interrupt();
    let out = t.on_value(&make(""));
    assert!(!is_asked(&out));
    assert_eq!(sent(&out)[0]["result"], no);
    let out = t.on_value(&which);
    assert!(!is_asked(&out));
    assert_eq!(sent(&out)[0]["result"], json!({ "action": "cancel" }));
}

/// More to do was given to it, and it hasn't begun with that.
#[test]
fn a_helper_that_hasnt_begun_again_is_stopped() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    shown.hears(&status(&mut t, "completed", json!({})));
    let more = json!({ "description": "More", "sessionID": "C" });
    shown.hears(&call(&mut t, "b", more));
    assert_eq!(shown.waits_for.last().unwrap(), &["More"]);
    assert_eq!(asked(&t.stop_helper("b")), ["session/close C"]);
    shown.hears(&t.on_value(&json!({ "id": 4, "result": {} })));
    assert_eq!(shown.all(), ["Agent: Look", "Agent: More ✗"]);
    assert!(shown.waits_for.last().unwrap().is_empty());
    assert_eq!(t.stops(), None);
}

/// What the person is asked for a helper at work stays when the answer ends.
#[test]
fn a_helpers_question_outlives_the_answer_but_no_stop() {
    let make = json!({ "toolCallId": "C:1", "title": "make", "name": "shell",
        "kind": "execute", "rawInput": { "command": "make" } });
    let which = json!({ "id": 10, "method": "elicitation/create", "params": {
        "sessionId": "S", "mode": "form", "message": "Look: Which one?",
        "requestedSchema": { "type": "object", "required": ["q0"], "properties": {
            "q0": { "type": "string", "title": "Which one?", "enum": ["A", "B"] } } } } });
    let begin = || {
        let (mut t, mut shown) = at_work();
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        let mut names = Vec::new();
        for ask in [asks(make.clone()), which.clone()] {
            let out = t.on_value(&ask);
            names.extend(out.iter().find_map(|out| match out {
                Out::Event(HarnessEvent::RequestOpened { native_id, .. }) => {
                    Some(native_id.clone())
                }
                _ => None,
            }));
            shown.hears(&out);
        }
        (t, shown, names)
    };
    let resolved = |out: &[Out]| {
        let is_it = |out: &&Out| matches!(out, Out::Event(HarnessEvent::RequestResolved { .. }));
        out.iter().filter(is_it).count()
    };

    let (mut t, mut shown, names) = begin();
    let out = ends_its_turn(&mut t, &mut shown);
    assert_eq!((resolved(&out), sent(&out).len()), (0, 0));
    let yes = t.respond(&names[0], DecisionKind::AllowOnce);
    let once = json!({ "outcome": { "outcome": "selected", "optionId": "once" } });
    assert_eq!(sent(&yes)[0]["result"], once);
    // Nobody hears the answer to the other once the helper has ended.
    let out = status(&mut t, "completed", json!({}));
    assert_eq!(resolved(&out), 1);
    assert_eq!(sent(&out)[0]["result"], json!({ "action": "cancel" }));

    let (mut t, mut shown, _) = begin();
    let out = t.interrupt();
    assert_eq!(resolved(&out), 2);
    assert_eq!(asked(&out), ["session/close C"]);
    let out = ends_its_turn(&mut t, &mut shown);
    assert_eq!(shown.turns, [STOPPED]);
    assert_eq!(resolved(&out), 0);

    // An agent that failed has no answer to give any more.
    let (mut t, mut shown, _) = begin();
    let out = t.on_value(&json!({ "id": 3, "error": { "message": "no" } }));
    shown.hears(&out);
    assert_eq!(
        (resolved(&out), &shown.turns[..]),
        (2, &[TurnStatus::Failed][..])
    );
}

/// From a helper's end to the agent's first words nothing is said. It isn't
/// done in between, so that helper is waited for until then.
#[test]
fn a_helper_is_waited_for_until_the_agent_goes_on() {
    let ended = || {
        let (mut t, mut shown) = at_work();
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        ends_its_turn(&mut t, &mut shown);
        shown.hears(&status(&mut t, "completed", json!({})));
        // Its step is over at once.
        assert_eq!(shown.all(), ["Agent: Look"]);
        assert_eq!(shown.waits_for, [["Look"]]);
        assert_eq!(t.settles().unwrap().1, AFTER_A_STEP);
        (t, shown)
    };
    let waits_for_none = |shown: &Shown| {
        assert_eq!(shown.waits_for, [vec!["Look".to_owned()], vec![]]);
    };

    // It goes on.
    let (mut t, mut shown) = ended();
    shown.hears(&t.on_value(&words("Wo")));
    waits_for_none(&shown);
    assert_eq!(shown.turns, [DONE, RUNS]);
    assert_eq!(t.settles().unwrap().1, AFTER_WORDS);

    // It doesn't.
    let (mut t, mut shown) = ended();
    shown.hears(&t.finish_autonomous_turn());
    waits_for_none(&shown);
    assert_eq!((t.settles(), &shown.turns[..]), (None, &[DONE][..]));

    // The person writes first.
    let (mut t, mut shown) = ended();
    let out = t.start_turn("more");
    assert_eq!(asked(&out), ["session/prompt S"]);
    shown.hears(&out);
    waits_for_none(&shown);
    assert_eq!(t.settles(), None);

    // They stop it: it would go on otherwise.
    let (mut t, mut shown) = ended();
    let out = t.interrupt();
    assert_eq!(asked(&out), ["session/close S"]);
    shown.hears(&out);
    waits_for_none(&shown);
    shown.hears(&t.on_value(&words("Wo")));
    assert_eq!(shown.turns, [DONE]);
    let out = t.on_value(&json!({ "id": 4, "result": {} }));
    assert_eq!(asked(&out), ["session/resume S"]);
    shown.hears(&t.on_value(&json!({ "id": 5, "result": {} })));
    // The next message isn't taken for the one that was stopped.
    shown.hears(&t.start_turn("more"));
    shown.hears(&t.on_value(&json!({ "id": 6, "result": { "stopReason": "end_turn" } })));
    assert_eq!(shown.turns, [DONE, DONE]);

    // One that can't close anything can only be left alone.
    let (mut t, mut shown) = ended();
    t.can_close = false;
    let out = t.interrupt();
    assert!(sent(&out).is_empty());
    shown.hears(&out);
    waits_for_none(&shown);

    // The helper is at it again, and then its end counts anew.
    let (mut t, mut shown) = ended();
    let before = t.settles().unwrap().0;
    shown.hears(&status(&mut t, "running", json!({})));
    assert_eq!(t.settles(), None);
    shown.hears(&status(&mut t, "completed", json!({})));
    assert!(t.settles().unwrap().0 > before);
    assert_eq!(shown.waits_for, [["Look"]]);
}

/// A helper that ends while the agent goes on has it go on once more.
#[test]
fn its_own_turn_lasts_until_it_has_heard_of_every_helper() {
    for (of, lasts) in [("S", AFTER_A_STEP), ("D", AFTER_WORDS)] {
        let (mut t, mut shown) = at_work();
        shown.hears(&inner(&mut t, "running"));
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        ends_its_turn(&mut t, &mut shown);
        shown.hears(&t.on_value(&words("One is there.")));
        let (said, quiet) = t.settles().unwrap();
        assert_eq!(quiet, AFTER_WORDS);
        // (One that works for another helper has that one go on.)
        let ends = json!({ "parentSessionId": of });
        shown.hears(&status(&mut t, "completed", ends));
        let (now, quiet) = t.settles().unwrap();
        assert_eq!((now > said, quiet), (of == "S", lasts));
        assert!(shown.waits_for.last().unwrap().is_empty());
    }
}

/// Its own turn is stopped by closing the conversation, which goes on after.
#[test]
fn what_it_began_by_itself_is_stopped() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    ends_its_turn(&mut t, &mut shown);
    shown.hears(&status(&mut t, "completed", json!({})));
    shown.hears(&t.on_value(&words("Wo")));
    let out = t.interrupt();
    shown.hears(&out);
    assert_eq!(asked(&out), ["session/close S"]);
    assert_eq!(shown.turns, [DONE, STOPPED]);
    // Pressed again, or said late, nothing comes of it.
    assert!(t.interrupt().is_empty());
    shown.hears(&t.on_value(&words("ken")));
    assert_eq!(shown.turns, [DONE, STOPPED]);
    let out = t.on_value(&json!({ "id": 4, "result": {} }));
    assert_eq!(asked(&out), ["session/resume S"]);
    shown.hears(&t.on_value(&json!({ "id": 5, "result": {} })));
    assert_eq!(asked(&t.start_turn("more")), ["session/prompt S"]);
    assert_eq!(shown.all(), ["Agent: Look", "Wo"]);
}

/// Pressed twice in a row it is one stop: the helper isn't given up for that.
#[test]
fn a_second_press_changes_nothing() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    assert_eq!(asked(&t.interrupt()), ["session/close C"]);
    assert!(t.interrupt().is_empty());
    let out = status(&mut t, "interrupted", json!({}));
    assert_eq!(asked(&out), ["session/cancel S"]);
    shown.hears(&out);
    shown.hears(&t.on_value(&json!({ "id": 3, "result": { "stopReason": "cancelled" } })));
    assert_eq!(shown.turns, [STOPPED]);
    assert!(shown.notices.is_empty());
    assert_eq!(shown.all(), ["Agent: Look ✗"]);
}

/// A call that was to give a helper more to do is cut off: the helper's next
/// end is that of the work it had.
#[test]
fn a_helper_that_gets_no_more_ends_as_ever() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    let more = json!({ "sessionUpdate": "tool_call", "toolCallId": "b", "name": "subagent",
        "kind": "think", "title": "subagent", "status": "in_progress",
        "rawInput": { "description": "More", "sessionID": "C" } });
    shown.hears(&t.on_value(&update(more)));
    shown.hears(&t.on_value(&json!({ "id": 3, "error": { "message": "no" } })));
    shown.hears(&status(
        &mut t,
        "failed",
        json!({ "error": { "message": "Why" } }),
    ));
    assert_eq!(shown.all(), ["Agent: Look ✗", "Agent: More ✗"]);
}

#[test]
fn only_steps_that_were_cut_off_are_waited_for() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    for (id, how) in [("C:1", "completed"), ("C:2", "in_progress")] {
        let step = json!({ "toolCallId": id, "title": "Look", "name": "read", "kind": "read",
            "status": how, "rawInput": { "path": id } });
        shown.hears(&t.on_value(&its("tool_call", step)));
    }
    shown.hears(&status(&mut t, "failed", json!({})));
    assert_eq!(t.retired_tools, HashSet::from(["C:2".to_owned()]));
}
