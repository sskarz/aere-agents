// Added for Aere Agents.

use super::*;

/// The line on a card, for a request that a thread in "/work" made.
fn on_card(kind: RequestKind, title: &str, detail: serde_json::Value) -> String {
    let request = RuntimeRequest {
        id: RequestId::new(),
        thread_id: ThreadId::new(),
        turn_id: None,
        item_id: None,
        kind,
        title: title.into(),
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
    let title = "look at something";
    let shows = |detail| on_card(RequestKind::ToolApproval, title, detail);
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
    assert_eq!(
        shows(json!({ "tool": "look", "input": {} })),
        format!("look: {title}")
    );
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
        let shown = shows(detail.clone());
        assert!(shown.ends_with(&more), "{detail}: {shown}");
    }
    for kind in [
        RequestKind::Plan,
        RequestKind::Secret,
        RequestKind::FileChangeApproval,
    ] {
        let detail = json!({ "tool": "look", "input": {} });
        assert_eq!(on_card(kind, title, detail), more, "{kind:?}");
    }
}

/// A step about files says which ones, and when that isn't all of it.
#[test]
fn a_card_about_files_names_them() {
    use serde_json::json;
    let of = |tool: &str, input| {
        let detail = json!({ "tool": tool, "input": input });
        on_card(RequestKind::ToolApproval, "look at something", detail)
    };
    for (tool, input, words) in [
        (
            "Read",
            json!({ "file_path": "/work/src/a.rs" }),
            "Read files: src/a.rs",
        ),
        (
            "Read",
            json!({ "file_path": "/etc/hosts", "limit": 9 }),
            "Read files: /etc/hosts",
        ),
        (
            "Read",
            json!({ "file_path": "/work/a", "pages": "1" }),
            "Read files: a\n(more)",
        ),
        (
            "Grep",
            json!({ "pattern": "key", "path": "/work/src" }),
            "Search files: key in src",
        ),
        (
            "Grep",
            json!({ "pattern": "key", "path": "/work", "glob": "*.rs" }),
            "Search files: key in /work\n(more)",
        ),
    ] {
        assert_eq!(of(tool, input.clone()), words, "{input}");
    }
    let edit = json!({ "tool": "Edit", "input": { "file_path": "/work/a", "new_string": "x" } });
    let words = on_card(RequestKind::FileChangeApproval, "Edit", edit);
    assert_eq!(words, "Edit files: a\n(more)");
    let far =
        json!({ "tool": "Read", "input": { "file_path": "/work/a" }, "blocked_path": "/etc" });
    let words = on_card(RequestKind::ToolApproval, "Read", far);
    assert_eq!(words, "Read files: a, /etc");
}

/// The card says which tool it is, and only the agent's own shell runs a
/// command.
#[test]
fn a_card_names_the_tool() {
    use serde_json::json;
    let shows = |tool: &str, title: &str| {
        let detail = json!({ "tool": tool, "input": {} });
        on_card(RequestKind::ToolApproval, title, detail)
    };
    for (tool, title, shown) in [
        ("mcp__box__open", "box \u{b7} open", "box \u{b7} open"),
        ("mcp__box__open", "box__open", "box__open"),
        ("mcp__box__open", "Look around", "box__open: Look around"),
        ("open", "It opens", "open: It opens"),
        ("open", "Do open it", "open: Do open it"),
        (
            "mcp__box__open",
            "MCP: box \u{b7} open",
            "MCP: box \u{b7} open",
        ),
        ("open", "Shell: ls # open", "open: Shell: ls # open"),
        ("shell", "ls", "shell: ls\n(more)"),
        ("Run\u{ff1a} ls", "Run\u{ff1a} ls", "Run\u{ff1a} ls\n(more)"),
        ("Run", "Run", "Run"),
        ("Run", "Run: ls", "Run: Run: ls\n(more)"),
        ("run", " run : ls", "run:  run : ls\n(more)"),
        ("run", "ls", "run: ls\n(more)"),
        ("mcp__run", "ls", "run: ls\n(more)"),
        ("look", "Run: look", "look: Run: look"),
        ("Bash", "Run: ls", "Bash: Run: ls\n(more)"),
    ] {
        assert_eq!(shows(tool, title), shown, "{tool}, {title}");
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

/// Words of the person's from before they stopped a thread wait for them,
/// and all that is in line with them.
#[test]
fn what_is_the_persons_in_a_line() {
    use MessageFrom::{Allowed, Coordinator};
    let said = |from, queued_at_ms| QueuedMessage {
        id: 1,
        text: "Oak".into(),
        attachments: vec![],
        queued_at_ms,
        from,
        most: None,
        is_held: false,
    };
    for (from, before, since, running) in [
        (None, true, true, true),
        (Some(MessageFrom::answer()), true, false, false),
        (Some(Allowed), true, false, false),
        (Some(Coordinator), false, false, false),
    ] {
        let line = |at| [said(Some(Coordinator), 1), said(from.clone(), at)];
        assert_eq!(has_persons(Some(5), &line(5)), before, "{from:?}");
        assert_eq!(has_persons(Some(5), &line(6)), since, "{from:?}");
        assert_eq!(has_persons(None, &line(5)), running, "{from:?}");
    }
}

/// What waits since the person stopped the thread stays: all of it that is
/// theirs, else all that agents wrote.
#[test]
fn what_waits_since_a_stop_stays() {
    let line = |of: &[(Option<MessageFrom>, i64)]| -> Vec<QueuedMessage> {
        let messages = of.iter().enumerate();
        let messages = messages.map(|(id, (from, at))| QueuedMessage {
            id: id as u64,
            text: "More.".into(),
            attachments: Vec::new(),
            queued_at_ms: *at,
            from: from.clone(),
            most: None,
            is_held: false,
        });
        messages.collect()
    };
    let (yes, news) = (
        Some(MessageFrom::Allowed),
        Some(MessageFrom::Updates {
            folds_answer: false,
        }),
    );
    for (of, stays) in [
        (vec![], false),
        (vec![(None, 5)], true),
        (vec![(None, 6)], false),
        (vec![(yes.clone(), 5), (news.clone(), 6)], true),
        (vec![(yes.clone(), 5), (yes, 6)], false),
        (vec![(news.clone(), 5)], true),
        (vec![(news.clone(), 5), (news, 6)], false),
    ] {
        assert_eq!(stays_stopped(Some(5), &line(&of)), stays, "{of:?}");
        assert!(!stays_stopped(None, &line(&of)), "{of:?}");
    }
}

#[test]
fn the_uncommitted_work_warning_fires_once_per_turn() {
    let mut turn = TurnPhase::idle();
    assert!(turn.first_uncommitted());
    assert!(!turn.first_uncommitted());
    turn.start(TurnId::new(), true, TurnKind::Message);
    assert!(turn.first_uncommitted());
    assert!(!turn.first_uncommitted());
    turn.end();
    assert!(!turn.first_uncommitted());
    turn.start(TurnId::new(), false, TurnKind::Message);
    assert!(turn.first_uncommitted());
}
