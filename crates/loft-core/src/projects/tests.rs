// Added for Aere Agents.

use super::*;

/// The line on a card, for a request that a thread in "/work" made.
fn on_card(kind: RequestKind, detail: serde_json::Value) -> String {
    let request = RuntimeRequest {
        id: RequestId::new(),
        thread_id: ThreadId::new(),
        turn_id: None,
        item_id: None,
        kind,
        title: "Something harmless".into(),
        detail,
        options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        status: RequestStatus::Open,
        decision: None,
        opened_at_ms: 0,
        reply: None,
    };
    match permission(&request, "/work") {
        Wants::Permission {
            tool,
            offers_always,
            ..
        } => {
            assert!(!offers_always);
            tool
        }
        Wants::Question(_) => panic!("a question"),
    }
}

/// A yes on the card allows what the card says. Whatever it leaves out, it
/// says that there is more, and then nothing is allowed there.
#[test]
fn a_card_says_all_or_that_there_is_more() {
    use serde_json::json;
    let shows = |detail| on_card(RequestKind::ToolApproval, detail);
    let bash = |input| json!({ "tool": "Bash", "input": input });
    for detail in [
        bash(json!({ "command": "ls" })),
        bash(json!({ "command": "ls", "description": "Look", "timeout": 9 })),
        bash(json!({ "command": "ls", "cwd": "/work", "with": null })),
        json!({ "tool": "Shell", "input": { "command": "ls" }, "covers": "ls *",
                "decision_reason": "why", "path": null }),
    ] {
        assert_eq!(shows(detail.clone()), "Run: ls", "{detail}");
    }
    for detail in [
        bash(json!({ "command": "ls", "cwd": "/" })),
        bash(json!({ "command": "ls", "run_in_background": true })),
        bash(json!({ "command": "ls", "dangerouslyDisableSandbox": true })),
        json!({ "tool": "Bash", "input": { "command": "ls" }, "blocked_path": "/etc" }),
    ] {
        assert_eq!(shows(detail.clone()), "Run: ls\n(more)", "{detail}");
    }
    // What its reviewer refused is allowed where it says why.
    for held in [json!({ "threadId": "T" }), json!(true)] {
        let detail = json!({ "tool": "Shell", "input": { "command": "ls" },
                             "decision_reason": "Too risky.", loft_protocol::HELD: held });
        assert_eq!(shows(detail), "Held back: ls\n(more)");
    }
    let title = "Something harmless";
    assert_eq!(shows(json!({ "tool": "look", "input": {} })), title);
    let more = format!("{title}\n(more)");
    for detail in [
        json!(null),
        json!({}),
        json!({ "tool": "look" }),
        json!({ "tool": "look", "input": "rm" }),
        json!({ "tool": "Bash", "input": { "command": ["rm"] } }),
        json!({ "tool": "bash_like", "input": { "command": "rm" } }),
        json!({ "tool": "look", "input": { "description": "rm" } }),
        json!({ "tool": "look", "input": {}, "decision_reason": "rm" }),
        json!({ "input": { "command": "rm" } }),
        // A yes to it begins the download, which only the chat's own card does.
        json!({ "decision_reason": "why", "ask": "Set up a browser?", "sets_up_browser": true }),
    ] {
        assert_eq!(shows(detail.clone()), more, "{detail}");
    }
    for kind in [
        RequestKind::Plan,
        RequestKind::Secret,
        RequestKind::FileChangeApproval,
    ] {
        let detail = json!({ "tool": "look", "input": {} });
        assert_eq!(on_card(kind, detail), more, "{kind:?}");
    }
}

/// Cut off again and again, a message begins later each time.
#[test]
fn a_message_that_was_cut_off_waits_longer_each_time() {
    let turn = |error: Option<&str>| Turn {
        id: TurnId::new(),
        thread_id: ThreadId::new(),
        ordinal: 1,
        status: TurnStatus::Interrupted,
        started_at_ms: 0,
        ended_at_ms: Some(1),
        usage: None,
        error: error.map(str::to_owned),
        checkpoint_before: None,
        checkpoint_after: None,
        native_turn: None,
        acted: false,
        most: None,
        changes: None,
        context: None,
        model: None,
        harness: None,
    };
    let mut turns = vec![turn(Some(RESTARTED)), turn(None)];
    let mut waits = vec![cut_off_wait(&turns).as_secs()];
    for _ in 0..5 {
        turns.push(turn(Some(RESTARTED)));
        waits.push(cut_off_wait(&turns).as_secs());
    }
    assert_eq!(waits, [0, 0, 0, 60, 300, 1800]);
}
