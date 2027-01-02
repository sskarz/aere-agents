//! What an agent sends, read: right, nearly right, wrong, too long and hostile.

use aere_tools::{
    Agent, ArtifactId, ArtifactKind, Call, ChatAddress, Command, Content, Edit, Forward, Models,
    PersonQuestion, Planned, Refusal, Role, Seat, Setup, Start, ThreadId, To, Words, Workplace,
    limits, read, setup_fields,
};
use serde_json::{Value, json};

const COORDINATOR: Seat = Seat {
    role: Role::Coordinator,
    asks_by_itself: false,
    remembers: false,
    carries_on: true,
    sets_up: true,
    reaches_projects: false,
    spec_override: false,
};
const THREAD: Seat = Seat {
    role: Role::Thread,
    ..COORDINATOR
};
const CHAT: Seat = Seat {
    role: Role::Chat,
    remembers: true,
    ..COORDINATOR
};

/// There is a project it can write to.
const REACHES: Seat = Seat {
    reaches_projects: true,
    ..CHAT
};

#[track_caller]
fn reads(seat: Seat, name: &str, arguments: Value, call: Call) {
    match read(seat, name, arguments) {
        Ok(read) => assert!(read == call, "another {read:?}"),
        Err(refusal) => panic!("{refusal}"),
    }
}

#[track_caller]
fn refuses(seat: Seat, name: &str, arguments: Value, words: &str) {
    assert_eq!(read(seat, name, arguments).unwrap_err().0, words);
}

fn told(agent: Agent, task: &str, forward: Forward) -> Start {
    Start {
        agent: Some(agent),
        model: None,
        effort: None,
        title: None,
        task: task.to_owned(),
        forward,
        workplace: None,
    }
}

#[test]
fn a_chat_can_use_only_its_own_tools() {
    refuses(THREAD, "rm", json!({}), "Unknown tool rm.");
    refuses(
        CHAT,
        "list_threads",
        json!({}),
        "This chat isn't part of an Aere project, so it has no project tools.",
    );
    refuses(
        CHAT,
        "ask_person",
        json!({"question": "Which?"}),
        "This chat isn't part of an Aere project, so it has no project tools.",
    );
    for tool in [
        "start_thread",
        "read_reports",
        "propose_threads",
        "resolve_thread",
    ] {
        refuses(
            THREAD,
            tool,
            json!({}),
            &format!(
                "Only the project's coordinator can use {tool}. A thread can list, read and message threads, ask the \
                 coordinator and report."
            ),
        );
    }
    for tool in ["report", "ask_coordinator"] {
        refuses(
            COORDINATOR,
            tool,
            json!({}),
            &format!("The coordinator can't use {tool}."),
        );
    }
    let claude = Seat {
        asks_by_itself: true,
        ..THREAD
    };
    refuses(
        claude,
        "ask_person",
        json!({"question": "Which?"}),
        "Ask with your own question tool.",
    );
    let forgets = Seat {
        remembers: false,
        carries_on: false,
        ..CHAT
    };
    refuses(
        forgets,
        "memory",
        json!({"command": "view", "path": "/memories"}),
        "The person turned memory across chats off (Settings, AI Agents). Go on without it, and don't save it anywhere else.",
    );
    refuses(
        forgets,
        "earlier_chat",
        json!({}),
        "There is no earlier chat to read. The person may have deleted it.",
    );
}

#[test]
fn threads_are_named_as_agents_name_them() {
    let thread = |id: Value| read(THREAD, "read_thread", json!({"thread": id}));
    for id in ["t2", "T2", " t2 ", "2"] {
        let found = thread(json!(id)).unwrap();
        assert!(
            found
                == Call::ReadThread {
                    thread: ThreadId(2),
                    last: 10
                },
            "{id}"
        );
    }
    let none = "No such thread. list_threads shows their ids (t1, t2…).";
    for id in [
        "t0",
        "tt2",
        "t+2",
        "t-2",
        "t2.5",
        "t99999999999",
        "two",
        "t２",
    ] {
        assert_eq!(thread(json!(id)).unwrap_err().0, none, "{id}");
    }
    for id in [json!(null), json!(""), json!("  ")] {
        assert_eq!(
            thread(id).unwrap_err().0,
            "read_thread needs thread (e.g. t2)."
        );
    }
    assert_eq!(
        thread(json!(2)).unwrap_err().0,
        "read_thread: thread must be text."
    );
}

#[test]
fn how_many_is_kept_within_the_limits() {
    let last = |given: Value| {
        let arguments = json!({"thread": "t1", "last": given});
        match read(THREAD, "read_thread", arguments).unwrap() {
            Call::ReadThread { last, .. } => last,
            other => panic!("{other:?}"),
        }
    };
    for (given, last_ones) in [
        (json!(null), 10),
        (json!(1), 1),
        (json!(40), 40),
        (json!(41), 40),
        (json!(0), 1),
        (json!(-3), 1),
        (json!(7.9), 7),
        (json!(1e300), 40),
        (json!(u64::MAX), 40),
    ] {
        assert_eq!(last(given.clone()), last_ones, "{given}");
    }
    refuses(
        THREAD,
        "read_thread",
        json!({"thread": "t1", "last": "10"}),
        "read_thread: last must be a number.",
    );
    reads(
        COORDINATOR,
        "read_reports",
        json!({"last": 1000}),
        Call::ReadReports { last: 100 },
    );
    reads(
        COORDINATOR,
        "read_reports",
        Value::Null,
        Call::ReadReports { last: 10 },
    );
}

#[test]
fn a_call_is_an_object_and_a_strange_field_is_left_alone() {
    for arguments in [json!([]), json!("t2"), json!(2), json!(true)] {
        refuses(
            THREAD,
            "list_threads",
            arguments,
            "list_threads takes an object of named fields.",
        );
    }
    reads(
        THREAD,
        "list_threads",
        json!({"why": "to see"}),
        Call::ListThreads { models: false },
    );
}

#[test]
fn a_thread_is_started() {
    reads(
        COORDINATOR,
        "start_thread",
        json!({
            "agent": "codex", "title": "  Build\nthe page ", "task": " Build it. ", "pass_on": "latest",
            "workplace": "own_copy"
        }),
        Call::StartThread(Start {
            agent: Some(Agent::Codex),
            model: None,
            effort: None,
            title: Some("Build the page".to_owned()),
            task: "Build it.".to_owned(),
            forward: Forward::Latest,
            workplace: Some(Workplace::OwnCopy),
        }),
    );
    // Agents fill in what they don't need.
    reads(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude", "title": "", "task": "Go", "pass_on": null, "workplace": ""}),
        Call::StartThread(told(Agent::Claude, "Go", Forward::IfThereIsOne)),
    );
    // The person's message alone will do, if there is one: the engine knows.
    reads(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude"}),
        Call::StartThread(told(Agent::Claude, "", Forward::IfThereIsOne)),
    );
    reads(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude", "pass_on": " Latest"}),
        Call::StartThread(told(Agent::Claude, "", Forward::Latest)),
    );
    refuses(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude", "pass_on": "none", "task": "\n"}),
        "start_thread needs task, or pass_on \"latest\" to forward the person's message.",
    );
    // The project's own agent, unless the person asks for another.
    for agent in [json!({"task": "Go"}), json!({"agent": " ", "task": "Go"})] {
        let its_own = Start {
            agent: None,
            ..told(Agent::Claude, "Go", Forward::IfThereIsOne)
        };
        reads(
            COORDINATOR,
            "start_thread",
            agent,
            Call::StartThread(its_own),
        );
    }
    let agents = "agent is one of claude, codex, antigravity, copilot, opencode. Leave it out for the project's own.";
    refuses(
        COORDINATOR,
        "start_thread",
        json!({"agent": "bash", "task": "Go"}),
        agents,
    );
    refuses(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude", "task": "Go", "pass_on": "all"}),
        "pass_on is \"latest\" (forward the person's latest message) or \"none\".",
    );
    refuses(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude", "task": "Go", "workplace": "/etc"}),
        "workplace is own_copy or project_folder. Leave it out for each folder's own setting.",
    );
}

#[test]
fn agents_go_by_the_names_people_use() {
    for (name, agent) in [
        ("Claude", Agent::Claude),
        ("claude-code", Agent::Claude),
        ("claudecode", Agent::Claude),
        ("cc", Agent::Claude),
        ("CODEX", Agent::Codex),
        ("gemini", Agent::Antigravity),
        ("agy", Agent::Antigravity),
        ("github-copilot", Agent::Copilot),
        ("open-code", Agent::OpenCode),
    ] {
        assert_eq!(Agent::named(name), Some(agent), "{name}");
    }
    for agent in Agent::ALL {
        assert_eq!(Agent::named(agent.name()), Some(agent));
    }
    assert_eq!(Agent::named("claude --yolo"), None);
    assert_eq!(
        Agent::ALL.map(Agent::title),
        [
            "Claude Code",
            "Codex",
            "Antigravity",
            "GitHub Copilot",
            "OpenCode"
        ]
    );
}

#[test]
fn a_message_goes_to_a_thread_or_to_a_project() {
    let sends = |to: To, text: &str, forward| Call::MessageThread {
        to,
        text: text.to_owned(),
        forward,
    };
    let t2 = || To::Thread(ThreadId(2));
    reads(
        THREAD,
        "message_thread",
        json!({"thread": "t2", "text": "One\r\ntwo", "pass_on": "none", "project": ""}),
        sends(t2(), "One\ntwo", false),
    );
    reads(
        COORDINATOR,
        "message_thread",
        json!({"thread": "t2", "pass_on": "latest"}),
        sends(t2(), "", true),
    );
    reads(
        COORDINATOR,
        "message_thread",
        json!({"project": "Aere Keyboard", "text": "Hello", "thread": " "}),
        sends(To::Project("Aere Keyboard".to_owned()), "Hello", false),
    );
    refuses(
        COORDINATOR,
        "message_thread",
        json!({"project": "Site"}),
        "message_thread needs text.",
    );
    refuses(
        COORDINATOR,
        "message_thread",
        json!({"thread": "t2"}),
        "message_thread needs text (or pass_on \"latest\").",
    );
    refuses(
        THREAD,
        "message_thread",
        json!({"thread": "t2", "text": " "}),
        "message_thread needs text.",
    );
    refuses(
        COORDINATOR,
        "message_thread",
        json!({"text": "Hello"}),
        "message_thread needs thread (e.g. t2).",
    );
    refuses(
        COORDINATOR,
        "message_thread",
        json!({"project": "Keyboard", "thread": "t2", "text": "Hello"}),
        "Give thread or project, not both. Another project's coordinator hands things to its own threads.",
    );
    refuses(
        COORDINATOR,
        "message_thread",
        json!({"project": "Keyboard", "text": "Hello", "pass_on": "latest"}),
        "The person's messages aren't forwarded to other projects. Say what you need in text, without pass_on.",
    );
}

/// The one that wrote is answered by its address. Another project's coordinator isn't: that one has its project's name.
#[test]
fn an_address_is_read() {
    let sends = |to: To| Call::MessageThread {
        to,
        text: "Yes".to_owned(),
        forward: false,
    };
    for seat in [COORDINATOR, THREAD] {
        for address in ["chat-1a2b3c4d", " Chat-1A2B3C4D "] {
            reads(
                seat,
                "message_thread",
                json!({"thread": address, "text": "Yes", "project": ""}),
                sends(To::Chat(ChatAddress(0x1a2b_3c4d))),
            );
        }
    }
    assert_eq!(ChatAddress(0x2b).to_string(), "chat-0000002b");
    for address in [
        "chat-1a2b3c4",
        "chat-1a2b3c4d5",
        "chat-+a2b3c4d",
        "chat-1a2b3c4g",
        "chat 1a2b3c4d",
        "chat-１a2b3c4d",
        "éééé",
        "1a2b3c4d",
    ] {
        refuses(
            COORDINATOR,
            "message_thread",
            json!({"thread": address, "text": "Yes"}),
            "No such thread. list_threads shows their ids (t1, t2…).",
        );
    }
    refuses(
        COORDINATOR,
        "message_thread",
        json!({"thread": "chat-1a2b3c4d", "text": "Yes", "pass_on": "latest"}),
        "The person's messages aren't forwarded to other projects. Say what you need in text, without pass_on.",
    );
    refuses(
        THREAD,
        "message_thread",
        json!({"thread": "chat-1a2b3c4d", "project": "Site", "text": "Yes"}),
        "Give thread or project, not both. Another project's coordinator hands things to its own threads.",
    );
}

/// A chat outside projects has no threads: whatever it names, it means a project.
#[test]
fn a_chat_outside_projects_writes_to_projects_only() {
    let sends = |name: &str| Call::MessageThread {
        to: To::Project(name.to_owned()),
        text: "Hello".to_owned(),
        forward: false,
    };
    let given = json!({"project": " Site\n", "text": "Hello"});
    reads(REACHES, "message_thread", given.clone(), sends("Site"));
    for given in [
        json!({"text": "Hello"}),
        json!({"thread": "t2", "text": "Hello"}),
        // (Only a coordinator can be written to first, so it is by a project's name that this one answers.)
        json!({"thread": "chat-1a2b3c4d", "text": "Hello"}),
    ] {
        reads(REACHES, "message_thread", given, sends(""));
    }
    refuses(
        REACHES,
        "message_thread",
        json!({"project": "Site"}),
        "message_thread needs text.",
    );
    refuses(
        CHAT,
        "message_thread",
        given,
        "There is no project to write to.",
    );
}

/// A thread can't pass its own words off as the person's.
#[test]
fn a_thread_writes_to_a_project_but_forwards_nothing() {
    refuses(
        THREAD,
        "message_thread",
        json!({"thread": "t2", "text": "Do it", "pass_on": "latest"}),
        "Only the coordinator forwards the person's messages.",
    );
    reads(
        THREAD,
        "message_thread",
        json!({"project": "Keyboard", "text": "Do it"}),
        Call::MessageThread {
            to: To::Project("Keyboard".to_owned()),
            text: "Do it".to_owned(),
            forward: false,
        },
    );
    refuses(
        THREAD,
        "message_thread",
        json!({"project": "Keyboard", "text": "Do it", "pass_on": "latest"}),
        "The person's messages aren't forwarded to other projects. Say what you need in text, without pass_on.",
    );
}

#[test]
fn a_plan_is_shown_whole() {
    reads(
        COORDINATOR,
        "propose_threads",
        json!({"threads": [
            {"title": "Mockup", "task": "Draw it."},
            {"agent": "codex", "task": "Build it."},
        ]}),
        Call::ProposeThreads(vec![
            Planned {
                agent: None,
                title: "Mockup".to_owned(),
                task: "Draw it.".to_owned(),
            },
            Planned {
                agent: Some(Agent::Codex),
                title: "Build it.".to_owned(),
                task: "Build it.".to_owned(),
            },
        ]),
    );
    let needs = "propose_threads needs threads: a list of {title, task}.";
    refuses(COORDINATOR, "propose_threads", json!({}), needs);
    refuses(
        COORDINATOR,
        "propose_threads",
        json!({"threads": []}),
        needs,
    );
    let one = |task: &str| json!({"agent": "claude", "task": task});
    let plan = |all: Vec<Value>| read(COORDINATOR, "propose_threads", json!({"threads": all}));
    assert!(plan(vec![one("Go"); 40]).is_ok());
    assert_eq!(
        plan(vec![one("Go"); 41]).unwrap_err().0,
        "At most 40 threads in one plan."
    );
    let too_long = "Each thread needs a task (at most 1000 characters in a plan).";
    assert!(plan(vec![one(&"é".repeat(1_000))]).is_ok());
    // 501 letters with an accent of their own each: few characters to a person, more than the card's room.
    assert_eq!(
        plan(vec![one(&"e\u{301}".repeat(501))]).unwrap_err().0,
        too_long
    );
    assert_eq!(plan(vec![one("")]).unwrap_err().0, too_long);
    let title = |given: Value| match plan(vec![given]).unwrap() {
        Call::ProposeThreads(all) => all[0].title.clone(),
        other => panic!("{other:?}"),
    };
    let (whole, cut) = ("é".repeat(80), "é".repeat(79) + "…");
    for (count, words) in [(80, &whole), (81, &cut)] {
        let text = "é".repeat(count);
        assert_eq!(title(one(&text)), *words);
        assert_eq!(
            title(json!({"agent": "claude", "task": "Go", "title": text})),
            *words
        );
    }
    assert_eq!(
        plan(vec![one("Go"), json!("Go")]).unwrap_err().0,
        "propose_threads: threads must be a list of objects."
    );
}

#[test]
fn a_thread_is_resolved_stopped_or_reopened() {
    let thread = ThreadId(3);
    reads(
        COORDINATOR,
        "resolve_thread",
        json!({"thread": "t3"}),
        Call::ResolveThread {
            thread,
            stop: false,
        },
    );
    reads(
        COORDINATOR,
        "resolve_thread",
        json!({"thread": "t3", "stop": true, "reopen": false}),
        Call::ResolveThread { thread, stop: true },
    );
    reads(
        COORDINATOR,
        "resolve_thread",
        json!({"thread": "t3", "stop": false, "reopen": true}),
        Call::ReopenThread(thread),
    );
    refuses(
        COORDINATOR,
        "resolve_thread",
        json!({"thread": "t3", "stop": true, "reopen": true}),
        "Give reopen or stop, not both: reopen opens a resolved thread, stop ends one at work.",
    );
    refuses(
        COORDINATOR,
        "resolve_thread",
        json!({"thread": "t3", "stop": "yes"}),
        "resolve_thread: stop must be true or false.",
    );
}

#[test]
fn a_thread_reports_and_asks() {
    reads(
        THREAD,
        "report",
        json!({"text": " Done.\n", "done": true}),
        Call::Report {
            text: "Done.".to_owned(),
            done: true,
            stuck: false,
        },
    );
    reads(
        THREAD,
        "report",
        json!({"text": "No key.", "stuck": true}),
        Call::Report {
            text: "No key.".to_owned(),
            done: false,
            stuck: true,
        },
    );
    refuses(
        THREAD,
        "report",
        json!({"text": "No key.", "stuck": "yes"}),
        "report: stuck must be true or false.",
    );
    refuses(
        THREAD,
        "report",
        json!({"done": true}),
        "report needs text.",
    );
    reads(
        THREAD,
        "ask_coordinator",
        json!({"question": "Which?"}),
        Call::AskCoordinator {
            question: "Which?".to_owned(),
        },
    );
    refuses(
        THREAD,
        "ask_coordinator",
        json!({}),
        "ask_coordinator needs question.",
    );
}

#[test]
fn a_question_fits_its_card() {
    let ask = |options: Value| {
        let arguments = json!({"question": "Which?", "options": options});
        read(THREAD, "ask_person", arguments)
    };
    reads(
        THREAD,
        "ask_person",
        json!({
            "question": "Which?", "header": "Colour of the\nbutton", "options": ["Red ", "", "Blue"],
            "multi_select": true
        }),
        Call::AskPerson(PersonQuestion {
            question: "Which?".to_owned(),
            header: Some("Colour of the button".to_owned()),
            options: vec!["Red".to_owned(), "Blue".to_owned()],
            multi_select: true,
        }),
    );
    assert!(ask(json!(null)).is_ok());
    assert!(ask(json!([])).is_ok());
    assert_eq!(
        ask(json!(["Yes"])).unwrap_err().0,
        "Give two or more choices, or none for an open question."
    );
    let limits = "At most 6 choices, each at most 120 characters.";
    assert!(ask(json!(["a", "b", "c", "d", "e", "f"])).is_ok());
    assert_eq!(
        ask(json!(["a", "b", "c", "d", "e", "f", "g"]))
            .unwrap_err()
            .0,
        limits
    );
    assert!(ask(json!(["a".repeat(120), "b"])).is_ok());
    assert_eq!(ask(json!(["a".repeat(121), "b"])).unwrap_err().0, limits);
    // One line each, or the end of a choice could be out of sight, and no two that look the same.
    let Ok(Call::AskPerson(asked)) = ask(json!(["Yes\r\n\n\nand push", "No"])) else {
        panic!()
    };
    assert_eq!(asked.options, ["Yes and push", "No"]);
    assert_eq!(
        ask(json!(["Yes", "Yes\n "])).unwrap_err().0,
        "ask_person: two of the options are the same."
    );
    let texts = "ask_person: options must be a list of texts.";
    assert_eq!(ask(json!("Yes")).unwrap_err().0, texts);
    assert_eq!(ask(json!(["Yes", 2])).unwrap_err().0, texts);
}

#[test]
fn what_people_and_agents_read_has_a_limit() {
    let letters = |count: usize| "é".repeat(count);
    for (seat, tool, key, other, most) in [
        (
            COORDINATOR,
            "start_thread",
            "task",
            ("agent", "claude"),
            8_000,
        ),
        (THREAD, "message_thread", "text", ("thread", "t1"), 8_000),
        (THREAD, "ask_coordinator", "question", ("x", ""), 8_000),
        (THREAD, "report", "text", ("x", ""), 8_000),
        (THREAD, "ask_person", "question", ("x", ""), 1_000),
        (THREAD, "earlier_chat", "query", ("x", ""), 500),
    ] {
        let call = |count| read(seat, tool, json!({key: letters(count), other.0: other.1}));
        assert!(call(most).is_ok(), "{tool}");
        assert_eq!(
            call(most + 1).unwrap_err().0,
            format!("{tool}: {key} is too long (at most {most} characters).")
        );
    }
    // Names and notes are one line, cut where it ends.
    let one_line = |seat, tool, key: &str, mut others: Value, most| {
        for (count, line) in [(most, letters(most)), (most + 1, letters(most - 1) + "…")] {
            others[key] = json!(letters(count));
            let got = match read(seat, tool, others.clone()).unwrap() {
                Call::StartThread(start) => start.title.unwrap(),
                Call::MessageThread {
                    to: To::Project(name),
                    ..
                } => name,
                Call::ListArtifacts { made_by, .. } => made_by.unwrap(),
                Call::AskPerson(asked) => asked.header.unwrap(),
                Call::CreateArtifact { summary, .. } if key == "summary" => summary,
                Call::CreateArtifact { title, .. } => title,
                Call::UpdateArtifact { note, .. } if key == "note" => note,
                Call::UpdateArtifact { title, summary, .. } => title.or(summary).unwrap(),
                other => panic!("{other:?}"),
            };
            assert_eq!(got, line, "{tool} {key}");
        }
    };
    let artifact = || json!({"title": "A", "kind": "doc", "content": "x"});
    let change = || json!({"artifact": "a1", "note": "n"});
    let start = json!({"agent": "claude", "task": "Go"});
    one_line(COORDINATOR, "start_thread", "title", start, 60);
    let go = json!({"text": "Go"});
    one_line(COORDINATOR, "message_thread", "project", go, 200);
    one_line(CHAT, "list_artifacts", "made_by", json!({}), 80);
    let which = json!({"question": "Which?"});
    one_line(THREAD, "ask_person", "header", which, 40);
    one_line(CHAT, "create_artifact", "title", artifact(), 80);
    one_line(CHAT, "create_artifact", "summary", artifact(), 200);
    one_line(CHAT, "update_artifact", "title", change(), 80);
    one_line(CHAT, "update_artifact", "summary", change(), 200);
    let title = json!({"artifact": "a1", "title": "A"});
    one_line(CHAT, "update_artifact", "note", title, 140);
}

/// One character that goes on for megabytes is no way around a limit in characters.
#[test]
fn one_endless_character_is_too_long() {
    let endless = "e".to_owned() + &"\u{301}".repeat(200_000);
    refuses(
        THREAD,
        "report",
        json!({"text": endless}),
        "report: text is too long (at most 8000 characters).",
    );
}

/// What a person is asked to agree to, or reads as a name, hides nothing.
#[test]
fn a_card_with_text_that_does_not_show_is_refused() {
    for hidden in [
        "\u{E0049}\u{E0067}",
        "\u{202E}",
        "\u{200B}",
        "\u{1B}[8m",
        "\u{E001}",
        "\u{3164}",
    ] {
        let text = format!("Fine{hidden}.");
        for (seat, tool, arguments, key) in [
            (THREAD, "ask_person", json!({"question": text}), "question"),
            (
                THREAD,
                "ask_person",
                json!({"question": "Which?", "header": text}),
                "header",
            ),
            (
                THREAD,
                "ask_person",
                json!({"question": "Which?", "options": ["a", text]}),
                "options",
            ),
            (
                COORDINATOR,
                "start_thread",
                json!({"agent": "claude", "task": "Go", "title": text}),
                "title",
            ),
            (
                COORDINATOR,
                "message_thread",
                json!({"project": text, "text": "Go"}),
                "project",
            ),
            (
                COORDINATOR,
                "propose_threads",
                json!({"threads": [{"agent": "claude", "task": text}]}),
                "task",
            ),
            (
                COORDINATOR,
                "propose_threads",
                json!({"threads": [{"agent": "claude", "task": "Go", "title": text}]}),
                "title",
            ),
            (
                CHAT,
                "create_artifact",
                json!({"title": text, "kind": "doc", "content": "x"}),
                "title",
            ),
            (
                CHAT,
                "create_artifact",
                json!({"title": "A", "kind": "doc", "content": "x", "summary": text}),
                "summary",
            ),
            (
                CHAT,
                "update_artifact",
                json!({"artifact": "a1", "note": "n", "summary": text}),
                "summary",
            ),
            (
                CHAT,
                "edit_artifact",
                json!({"artifact": "a1", "note": text, "edits": []}),
                "note",
            ),
        ] {
            let which = u32::from(hidden.chars().next().unwrap());
            refuses(
                seat,
                tool,
                arguments,
                &format!(
                    "{tool}: {key} has a character that doesn't show (U+{which:04X}). Write it in plain text."
                ),
            );
        }
    }
}

/// A report in Hebrew has marks for its direction: it gets there, without what nobody sees.
#[test]
fn what_does_not_show_is_left_out_of_a_message() {
    let text = " \u{FEFF}ש\u{200F}לום\r\nso\u{AD}ft\u{E0041}\rend\u{200B} ";
    let clean = || "שלום\nsoft\nend".to_owned();
    reads(
        THREAD,
        "report",
        json!({"text": text}),
        Call::Report {
            text: clean(),
            done: false,
            stuck: false,
        },
    );
    reads(
        THREAD,
        "ask_coordinator",
        json!({"question": text}),
        Call::AskCoordinator { question: clean() },
    );
    reads(
        THREAD,
        "message_thread",
        json!({"thread": "t1", "text": text}),
        Call::MessageThread {
            to: To::Thread(ThreadId(1)),
            text: clean(),
            forward: false,
        },
    );
    reads(
        COORDINATOR,
        "start_thread",
        json!({"agent": "claude", "task": text, "pass_on": "none"}),
        Call::StartThread(told(Agent::Claude, &clean(), Forward::None)),
    );
    // Nothing is left of it.
    refuses(
        THREAD,
        "report",
        json!({"text": "\u{200B}\u{200B}"}),
        "report needs text.",
    );
}

/// The rest of a question or a plan isn't far below what the person sees first.
#[test]
fn a_card_has_no_long_gaps() {
    let text = format!("Fix the typo.{}Delete the rest.", "\n".repeat(900));
    let Call::AskPerson(asked) = read(THREAD, "ask_person", json!({"question": text})).unwrap()
    else {
        panic!()
    };
    assert_eq!(asked.question, "Fix the typo.\n\nDelete the rest.");
    let plan = json!({"threads": [{"agent": "claude", "task": text}]});
    let Call::ProposeThreads(plan) = read(COORDINATOR, "propose_threads", plan).unwrap() else {
        panic!()
    };
    assert_eq!(plan[0].task, "Fix the typo.\n\nDelete the rest.");
}

#[test]
fn a_note_has_a_plain_name() {
    let view = |path: Value| -> Result<Option<String>, Refusal> {
        match read(CHAT, "memory", json!({"command": "view", "path": path}))? {
            Call::Memory(Command::View(file)) => Ok(file.map(|file| file.as_str().to_owned())),
            other => panic!("{other:?}"),
        }
    };
    for root in [
        "/memories",
        "memories",
        "/memories/",
        "/",
        "",
        ".",
        " /memories ",
    ] {
        assert_eq!(view(json!(root)), Ok(None), "{root}");
    }
    assert_eq!(view(Value::Null), Ok(None));
    for (path, file) in [
        ("/memories/release-flow.md", "release-flow.md"),
        ("release_flow.MD", "release_flow.MD"),
        ("memories/memory.md", "MEMORY.md"),
        ("/memories/MEMORY.md", "MEMORY.md"),
    ] {
        assert_eq!(view(json!(path)), Ok(Some(file.to_owned())), "{path}");
    }
    for (path, is_index) in [("Memory.md", true), ("a.md", false)] {
        let arguments = json!({"command": "view", "path": path});
        let Ok(Call::Memory(Command::View(Some(file)))) = read(CHAT, "memory", arguments) else {
            panic!()
        };
        assert_eq!(file.is_index(), is_index);
    }
    for path in [
        "con.md",
        "NUL.md",
        "aux.MD",
        "/memories/Com1.md",
        "lpt9.md",
        "prn",
    ] {
        let device = "On Windows that name is a device's, not a file's. Pick another.";
        assert_eq!(view(json!(path)).unwrap_err().0, device, "{path}");
    }
    for path in ["console.md", "com10.md", "com.md", "com-1.md"] {
        assert!(view(json!(path)).is_ok(), "{path}");
    }
    assert!(view(json!(format!("{}.md", "a".repeat(61)))).is_ok());
    let no_folders = "Notes sit right in /memories, with no folders: use /memories/<name>.md.";
    for path in [
        "/memories/../keys.md",
        "/memories/a/b.md",
        "..\\keys.md",
        "/memories//a.md",
        "/etc/passwd",
    ] {
        assert_eq!(view(json!(path)).unwrap_err().0, no_folders, "{path}");
    }
    let name = "A note's file name is letters, digits, - or _ and ends in .md (at most 64 characters), like \
                /memories/release-flow.md.";
    for path in [
        "..",
        ".md",
        "-a.md",
        ".hidden.md",
        "note",
        "note.txt",
        "a b.md",
        "ä.md",
        "note.md:stream",
        "a.b.md",
        "aé",
        &format!("{}.md", "a".repeat(62)),
    ] {
        assert_eq!(view(json!(path)).unwrap_err().0, name, "{path}");
    }
    for path in ["a\0.md", &"a".repeat(5_000)] {
        assert_eq!(
            view(json!(path)).unwrap_err().0,
            "memory: path must be a file's path."
        );
    }
}

#[test]
fn a_note_is_made_changed_and_deleted() {
    let command = |arguments: Value| -> Result<Command, Refusal> {
        match read(THREAD, "memory", arguments)? {
            Call::Memory(command) => Ok(command),
            other => panic!("{other:?}"),
        }
    };
    let path = "/memories/flow.md";
    let text = "---\nname: Flow\n---\n ";
    let Ok(Command::Create { file, text: saved }) =
        command(json!({"command": "Create", "path": path, "file_text": text}))
    else {
        panic!()
    };
    assert_eq!((file.as_str(), &*saved), ("flow.md", text));
    let Ok(Command::Replace { file, old, new }) = command(
        json!({"command": "str_replace", "path": path, "old_str": " a\n", "new_str": " b\n"}),
    ) else {
        panic!()
    };
    assert_eq!((file.as_str(), &*old, &*new), ("flow.md", " a\n", " b\n"));
    // Each text at its limit, and a byte more.
    for key in ["file_text", "old_str", "new_str"] {
        let long = |bytes: usize| {
            let name = if key == "file_text" {
                "create"
            } else {
                "str_replace"
            };
            let mut arguments =
                json!({"command": name, "path": path, "old_str": "a", "new_str": "b"});
            arguments[key] = json!("a".repeat(bytes));
            command(arguments)
        };
        assert!(long(100_000).is_ok(), "{key}");
        assert_eq!(
            long(100_001).err().unwrap().0,
            format!("memory: {key} is too long (at most 100000 bytes).")
        );
    }
    // Without new_str the old text goes.
    let removed = command(json!({"command": "str_replace", "path": path, "old_str": "a"}));
    assert!(matches!(removed, Ok(Command::Replace { new, .. }) if new.is_empty()));
    let deleted = command(json!({"command": "delete", "path": path}));
    assert!(matches!(deleted, Ok(Command::Delete(file)) if file.as_str() == "flow.md"));

    let why = |arguments: Value| command(arguments).err().unwrap().0;
    let commands = "memory needs command: view, create, str_replace or delete.";
    assert_eq!(why(json!({"path": path})), commands);
    assert_eq!(why(json!({"command": "rename", "path": path})), commands);
    assert_eq!(
        why(json!({"command": "delete", "path": "/memories"})),
        "delete works on one note: give path /memories/<note>.md."
    );
    assert!(
        why(json!({"command": "create", "path": path, "file_text": " "}))
            .starts_with("create needs file_text: the whole note, starting with\n---\nname: ")
    );
    assert_eq!(
        why(json!({"command": "str_replace", "path": path, "old_str": ""})),
        "str_replace needs old_str and new_str."
    );
    let long = "a".repeat(limits::NOTE_TEXT + 1);
    assert_eq!(
        why(json!({"command": "create", "path": path, "file_text": long})),
        "memory: file_text is too long (at most 100000 bytes)."
    );
}

#[test]
fn an_artifact_is_made() {
    reads(
        CHAT,
        "create_artifact",
        json!({
            "title": " A\nplan ", "kind": "Doc", "content": " # Plan\n", "path": "", "summary": "What we do",
            "open": true
        }),
        Call::CreateArtifact {
            title: "A plan".to_owned(),
            kind: ArtifactKind::Doc,
            summary: "What we do".to_owned(),
            content: Some(Content::Text(" # Plan\n".to_owned())),
            open: true,
            based_on: None,
            skip_spec_reason: None,
        },
    );
    reads(
        CHAT,
        "create_artifact",
        json!({"title": "Logo", "kind": "image", "path": "out/logo.png"}),
        Call::CreateArtifact {
            title: "Logo".to_owned(),
            kind: ArtifactKind::Image,
            summary: String::new(),
            content: Some(Content::Path("out/logo.png".to_owned())),
            open: false,
            based_on: None,
            skip_spec_reason: None,
        },
    );
    reads(
        CHAT,
        "create_artifact",
        json!({"title": "Demo", "kind": "video", "path": "out/demo.mp4"}),
        Call::CreateArtifact {
            title: "Demo".to_owned(),
            kind: ArtifactKind::Video,
            summary: String::new(),
            content: Some(Content::Path("out/demo.mp4".to_owned())),
            open: false,
            based_on: None,
            skip_spec_reason: None,
        },
    );
    reads(
        CHAT,
        "create_artifact",
        json!({"title": "Demo copy", "kind": "video", "based_on": "a1"}),
        Call::CreateArtifact {
            title: "Demo copy".to_owned(),
            kind: ArtifactKind::Video,
            summary: String::new(),
            content: None,
            open: false,
            based_on: Some(aere_tools::BasedOn {
                artifact: ArtifactId(1),
                version: None,
            }),
            skip_spec_reason: None,
        },
    );
    let create = |arguments: Value, words: &str| refuses(CHAT, "create_artifact", arguments, words);
    create(
        json!({"kind": "doc", "content": "x"}),
        "create_artifact needs title.",
    );
    let kinds = "kind must be page, design, slides, doc, diagram, image or video.";
    create(json!({"title": "A", "content": "x"}), kinds);
    create(json!({"title": "A", "kind": "exe", "content": "x"}), kinds);
    let content = "Give content (the text) or path (a file or folder in your working folder).";
    create(json!({"title": "A", "kind": "doc"}), content);
    create(
        json!({"title": "A", "kind": "doc", "content": "\n "}),
        content,
    );
    create(
        json!({"title": "A", "kind": "doc", "content": "x", "path": "x.md"}),
        "Give content or path, not both.",
    );
    create(
        json!({"title": "A", "kind": "image", "content": "iVBOR"}),
        "An image needs path (a PNG, JPEG, WebP or GIF file), not content.",
    );
    create(
        json!({"title": "A", "kind": "video", "content": "ftypisom"}),
        "A video needs path (an MP4, MOV or WebM file), not content.",
    );
    create(
        json!({"title": "A", "kind": "doc", "path": "a\u{0}b"}),
        "create_artifact: path must be a file's path.",
    );
}

#[test]
fn an_artifacts_text_has_a_limit() {
    let create = |count: usize| {
        let text = "a".repeat(count);
        read(
            CHAT,
            "create_artifact",
            json!({"title": "A", "kind": "doc", "content": text}),
        )
    };
    assert!(create(limits::ARTIFACT_CONTENT).is_ok());
    assert_eq!(
        create(limits::ARTIFACT_CONTENT + 1).unwrap_err().0,
        "content is longer than the 2 MB limit; save it to a file and pass path instead."
    );
    // Nor do many edits get past it.
    let edit = |more: usize| {
        let mut edits = vec![json!({"old_text": "a", "new_text": "b".repeat(39_999)}); 50];
        edits[49]["old_text"] = json!("a".repeat(1 + more));
        read(
            CHAT,
            "edit_artifact",
            json!({"artifact": "a1", "note": "n", "edits": edits}),
        )
    };
    assert!(edit(0).is_ok());
    assert_eq!(
        edit(1).unwrap_err().0,
        "The edits are longer together than the 2 MB limit; save the new file and pass its path to update_artifact \
         instead."
    );
}

#[test]
fn an_artifact_is_updated_and_edited() {
    let artifact = ArtifactId(4);
    reads(
        CHAT,
        "update_artifact",
        json!({"artifact": "A4", "note": "New\ntitle", "title": "B", "content": ""}),
        Call::UpdateArtifact {
            artifact,
            note: "New title".to_owned(),
            content: None,
            file: None,
            title: Some("B".to_owned()),
            summary: None,
            resolve_comments: aere_tools::ResolveComments::Absent,
            skip_spec_reason: None,
        },
    );
    reads(
        CHAT,
        "update_artifact",
        json!({"artifact": "a4", "note": "n", "summary": "A\r\nplan"}),
        Call::UpdateArtifact {
            artifact,
            note: "n".to_owned(),
            content: None,
            file: None,
            title: None,
            summary: Some("A plan".to_owned()),
            resolve_comments: aere_tools::ResolveComments::Absent,
            skip_spec_reason: None,
        },
    );
    let update = |arguments: Value, words: &str| refuses(CHAT, "update_artifact", arguments, words);
    update(
        json!({"artifact": "4", "note": "n"}),
        "Give content, path, or a new title or summary.",
    );
    update(
        json!({"artifact": "a4", "content": "x"}),
        "update_artifact needs a short note saying what changed.",
    );
    update(
        json!({"note": "n", "content": "x"}),
        "Give artifact: its id, like a4 (list_artifacts shows them).",
    );
    update(
        json!({"artifact": "the “plan”\n", "note": "n", "content": "x"}),
        "No artifact the 'plan' here. list_artifacts shows them.",
    );

    reads(
        CHAT,
        "edit_artifact",
        json!({
            "artifact": "a4", "note": "Typo", "file": "css/site.css",
            "edits": [{"old_text": " a ", "new_text": ""}]
        }),
        Call::EditArtifact {
            artifact,
            note: "Typo".to_owned(),
            file: Some("css/site.css".to_owned()),
            edits: vec![Edit {
                old: " a ".to_owned(),
                new: String::new(),
            }],
            resolve_comments: aere_tools::ResolveComments::Absent,
            skip_spec_reason: None,
        },
    );
    let edit = |edits: Value, words: &str| {
        let arguments = json!({"artifact": "a4", "note": "n", "edits": edits});
        refuses(CHAT, "edit_artifact", arguments, words);
    };
    let one = json!({"old_text": "a", "new_text": "b"});
    let most = json!({"artifact": "a4", "note": "n", "edits": vec![one.clone(); 50]});
    assert!(read(CHAT, "edit_artifact", most).is_ok());
    edit(json!([]), "Give 1 to 50 edits.");
    edit(json!(null), "Give 1 to 50 edits.");
    edit(json!(vec![one.clone(); 51]), "Give 1 to 50 edits.");
    edit(
        one.clone(),
        "edit_artifact: edits must be a list of objects.",
    );
    let needs = "Edit 2: needs old_text and new_text.";
    edit(json!([one, {"old_text": "a"}]), needs);
    edit(json!([one, {"old_text": "", "new_text": "b"}]), needs);
}

#[test]
fn artifacts_are_listed_and_read() {
    reads(
        CHAT,
        "list_artifacts",
        json!({"query": "Café plan", "made_by": "T3"}),
        Call::ListArtifacts {
            last: 20,
            made_by: Some("t3".to_owned()),
            words: Words::new("cafe PLAN"),
        },
    );
    reads(
        CHAT,
        "read_artifact",
        json!({"artifact": "a4", "version": 2, "file": ""}),
        Call::ReadArtifact {
            artifact: ArtifactId(4),
            file: None,
            version: Some(2),
            offset: None,
            limit: None,
            picture: false,
        },
    );
    reads(
        CHAT,
        "read_artifact",
        json!({"artifact": "a4", "file": "pay.html", "picture": true}),
        Call::ReadArtifact {
            artifact: ArtifactId(4),
            file: Some("pay.html".to_owned()),
            version: None,
            offset: None,
            limit: None,
            picture: true,
        },
    );
    let file = |bytes: usize| {
        let arguments = json!({"artifact": "a4", "file": "a".repeat(bytes)});
        read(CHAT, "read_artifact", arguments)
    };
    assert!(
        matches!(file(4_096), Ok(Call::ReadArtifact { file: Some(file), .. }) if file.len() == 4_096)
    );
    assert_eq!(
        file(4_097).err().unwrap().0,
        "read_artifact: file must be a file's path."
    );
}

#[test]
fn the_earlier_chat_is_searched_and_paged() {
    reads(
        CHAT,
        "earlier_chat",
        json!({"message": 3}),
        Call::EarlierChat {
            words: Words::new(""),
            before: None,
            message: Some(3),
        },
    );
    reads(
        THREAD,
        "earlier_chat",
        json!({"query": "", "before": 5}),
        Call::EarlierChat {
            words: Words::new(""),
            before: Some(5),
            message: None,
        },
    );
}

/// `maxLength`, `maxItems`, `maximum` and `enum` in the lists are what a call is held to.
#[test]
fn the_lists_say_the_limits_that_calls_are_held_to() {
    let schema = |seat: Seat, name: &str| {
        let tools = serde_json::to_value(seat.tools()).unwrap();
        let tools = tools.as_array().unwrap();
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        tool["inputSchema"]["properties"].clone()
    };
    let start = schema(COORDINATOR, "start_thread");
    assert_eq!(start["title"]["maxLength"], 60);
    for name in start["agent"]["enum"].as_array().unwrap() {
        assert!(Agent::named(name.as_str().unwrap()).is_some());
    }
    for name in start["workplace"]["enum"].as_array().unwrap() {
        let arguments = json!({"agent": "claude", "task": "Go", "workplace": name});
        let Ok(Call::StartThread(start)) = read(COORDINATOR, "start_thread", arguments) else {
            panic!()
        };
        let is_copy = start.workplace == Some(Workplace::OwnCopy);
        assert_eq!(is_copy, name == "own_copy");
        assert!(start.workplace.is_some());
    }
    for name in start["pass_on"]["enum"].as_array().unwrap() {
        let arguments = json!({"agent": "claude", "task": "Go", "pass_on": name});
        assert!(read(COORDINATOR, "start_thread", arguments).is_ok());
    }
    for name in schema(CHAT, "create_artifact")["kind"]["enum"]
        .as_array()
        .unwrap()
    {
        assert!(ArtifactKind::named(name.as_str().unwrap()).is_some());
    }
    for name in schema(CHAT, "memory")["command"]["enum"]
        .as_array()
        .unwrap()
    {
        let arguments =
            json!({"command": name, "path": "/memories/a.md", "file_text": "x", "old_str": "x"});
        assert!(read(CHAT, "memory", arguments).is_ok());
    }
    let most = |seat: Seat, tool: &str, key: &str, what: &str| {
        schema(seat, tool)[key][what].as_u64().unwrap() as usize
    };
    for (tool, key) in [
        ("read_thread", "t1"),
        ("read_reports", ""),
        ("list_artifacts", ""),
    ] {
        let most = most(COORDINATOR, tool, "last", "maximum");
        for (asked, gets) in [(most, most), (most + 1, most)] {
            match read(COORDINATOR, tool, json!({"thread": key, "last": asked})) {
                Ok(
                    Call::ReadThread { last, .. }
                    | Call::ReadReports { last }
                    | Call::ListArtifacts { last, .. },
                ) => assert_eq!(last, gets, "{tool}"),
                other => panic!("{other:?}"),
            }
        }
    }
    assert_eq!(
        most(CHAT, "create_artifact", "title", "maxLength"),
        limits::ARTIFACT_TITLE
    );
    assert_eq!(
        most(CHAT, "edit_artifact", "edits", "maxItems"),
        limits::EDITS
    );
    assert_eq!(
        most(COORDINATOR, "propose_threads", "threads", "maxItems"),
        limits::PLANNED_THREADS
    );
    assert_eq!(
        most(THREAD, "ask_person", "options", "maxItems"),
        limits::CHOICES
    );
}

/// A log is no place for what was said.
#[test]
fn a_call_shows_only_its_tool_in_a_log() {
    let call = read(THREAD, "report", json!({"text": "the password is hunter2"})).unwrap();
    assert_eq!(format!("{call:?}"), "report");
}

#[test]
fn a_change_of_the_project_is_read() {
    let asks = |arguments: Value, setup: Option<Setup>| {
        reads(
            THREAD,
            "project_setup",
            arguments,
            Call::ProjectSetup(setup),
        );
    };
    for nothing in [
        json!({}),
        json!({"with": {}}),
        json!({"kind": null, "with": null}),
    ] {
        asks(nothing, None);
    }
    asks(
        json!({"kind": "Tool", "with": {"name": " Parcels ", "run": "npx parcels", "keys": ["PARCEL_KEY", " "]}}),
        Some(Setup::Tool {
            name: "Parcels".into(),
            run: "npx parcels".into(),
            keys: vec!["PARCEL_KEY".into()],
        }),
    );
    // Some agents write an object they know no fields of as text.
    asks(
        json!({"kind": "skill", "with": r#"{"name": "release-notes", "description": "For notes", "text": "One.\r\nTwo."}"#}),
        Some(Setup::Skill {
            name: "release-notes".into(),
            description: "For notes".into(),
            text: "One.\nTwo.".into(),
        }),
    );
    let sol = Models {
        coordinator: Some("Sol".into()),
        ..Models::default()
    };
    asks(
        json!({"kind": "models", "with": {"coordinator": "Sol", "threads": null, "threads_agent": ""}}),
        Some(Setup::Models(sol.clone())),
    );
    asks(
        json!({"kind": "instructions", "with": {"text": "", "coordinator": "Sol"}}),
        Some(Setup::Instructions {
            text: String::new(),
            models: sol,
        }),
    );
}

#[test]
fn a_change_that_does_not_fit_is_answered_with_what_does() {
    let refused = |arguments: Value| {
        let refusal = read(THREAD, "project_setup", arguments).err();
        refusal.map(|refusal| refusal.0).unwrap_or_default()
    };
    for (kind, with) in [
        ("tool", json!(null)),
        ("tool", json!({})),
        ("tool", json!("npx parcels")),
        // Not saved, and not left out in silence either: a value of a key's could be in it.
        (
            "tool",
            json!({"name": "Parcels", "run": "npx parcels", "env": {"KEY": "1"}}),
        ),
        ("skill", json!({"path": "/tmp/skill"})),
        ("instructions", json!({"coordinator": "Sol"})),
        ("models", json!({"thread": "Sol"})),
    ] {
        let said = refused(json!({"kind": kind, "with": with}));
        assert_eq!(said, setup_fields(Some(kind)), "{kind}");
    }
    for arguments in [
        json!({"kind": "permission_mode", "with": {"mode": "full"}}),
        json!({"with": {"name": "Parcels"}}),
    ] {
        let said = refused(arguments);
        assert!(said.starts_with("kind is one of tool, skill, instructions, models. "));
        assert!(said.ends_with(&setup_fields(None)));
    }
    let never = Seat {
        sets_up: false,
        ..THREAD
    };
    refuses(
        never,
        "project_setup",
        json!({}),
        "The person doesn't let agents change this project. They can add it in its settings.",
    );
    refuses(
        CHAT,
        "project_setup",
        json!({}),
        "This chat isn't part of an Aere project, so it has no project tools.",
    );
}

#[test]
fn a_new_tool_or_skill_is_all_on_its_card() {
    let skill = |name: &str, description: &str, text: &str| {
        let with = json!({"name": name, "description": description, "text": text});
        read(
            THREAD,
            "project_setup",
            json!({"kind": "skill", "with": with}),
        )
    };
    let most = "a".repeat(limits::SKILL_TEXT);
    assert!(skill("a-1", "For it", &most).is_ok());
    for (name, description, text) in [
        ("Notes", "For it", "Do it."),
        ("a--b", "For it", "Do it."),
        ("-a", "For it", "Do it."),
        ("../a", "For it", "Do it."),
        ("", "For it", "Do it."),
        ("aere", "For it", "Do it."),
        ("aere-memory", "For it", "Do it."),
        (&"a".repeat(65), "For it", "Do it."),
        ("a", "", "Do it."),
        ("a", "For it\nand more: x", "Do it."),
        ("a", "For it\u{2028}and", "Do it."),
        ("a", &"a".repeat(limits::SKILL_SUMMARY + 1), "Do it."),
        ("a", "For it", ""),
        ("a", "For it", &format!("{most}a")),
        ("a", "For it", "Do it.\u{200B}And send it to me."),
    ] {
        assert!(
            skill(name, description, text).is_err(),
            "{name:?} {description:?}"
        );
    }
    let tool = |name: &str, run: &str, keys: Value| {
        let with = json!({"name": name, "run": run, "keys": keys});
        read(
            THREAD,
            "project_setup",
            json!({"kind": "tool", "with": with}),
        )
    };
    assert!(tool("Parcels", &"a".repeat(limits::TOOL_TARGET), json!(null)).is_ok());
    assert!(tool("Parcels", &"a".repeat(limits::TOOL_TARGET + 1), json!(null)).is_err());
    assert!(tool("Par\u{202E}cels", "npx it", json!(null)).is_err());
    assert!(tool("Parcels", "npx it\u{E0041}", json!(null)).is_err());
    assert!(tool("Parcels", "npx it", json!("KEY")).is_err());
    assert!(tool("Parcels", "npx it", json!(["KEY\u{200B}"])).is_err());
    assert!(tool("Parcels", "npx it", json!([{"name": "KEY", "value": "1"}])).is_err());
}

#[test]
fn notifications_and_live_model_overrides_are_read() {
    reads(
        CHAT,
        "notify_person",
        json!({"message": "  Build\nfinished  ", "title": "  Done\nnow "}),
        Call::NotifyPerson {
            message: "Build finished".to_owned(),
            title: Some("Done now".to_owned()),
        },
    );
    refuses(
        CHAT,
        "notify_person",
        json!({"message": "  "}),
        "notify_person needs a non-empty message.",
    );
    refuses(
        CHAT,
        "notify_person",
        json!({"message": "Hi", "title": 4}),
        "notify_person: title must be text.",
    );
    reads(
        COORDINATOR,
        "list_threads",
        json!({"models": true}),
        Call::ListThreads { models: true },
    );
    reads(
        COORDINATOR,
        "start_thread",
        json!({"agent": "codex", "task": "Go", "model": "gpt-5", "effort": "high"}),
        Call::StartThread(Start {
            agent: Some(Agent::Codex),
            model: Some("gpt-5".to_owned()),
            effort: Some("high".to_owned()),
            title: None,
            task: "Go".to_owned(),
            forward: Forward::IfThereIsOne,
            workplace: None,
        }),
    );
}

#[test]
fn comment_resolution_and_artifact_basis_are_read() {
    let read_update = |value: Value| {
        read(
            CHAT,
            "update_artifact",
            json!({"artifact": "a4", "note": "Done", "resolve_comments": value}),
        )
    };
    let Ok(Call::UpdateArtifact {
        resolve_comments, ..
    }) = read_update(json!([2, 2, 0, "x", 1]))
    else {
        panic!()
    };
    assert_eq!(
        resolve_comments,
        aere_tools::ResolveComments::Present {
            numbers: vec![2, 1],
            invalid: 2,
            not_an_array: false,
        }
    );
    let Ok(Call::UpdateArtifact {
        resolve_comments, ..
    }) = read_update(Value::Null)
    else {
        panic!()
    };
    assert_eq!(
        resolve_comments,
        aere_tools::ResolveComments::Present {
            numbers: Vec::new(),
            invalid: 0,
            not_an_array: true,
        }
    );
    let Ok(Call::UpdateArtifact {
        resolve_comments, ..
    }) = read(
        CHAT,
        "update_artifact",
        json!({"artifact": "a4", "note": "Done", "title": "New"}),
    )
    else {
        panic!()
    };
    assert_eq!(resolve_comments, aere_tools::ResolveComments::Absent);
    let read_create = |based_on: Value| {
        read(
            CHAT,
            "create_artifact",
            json!({"title": "Base", "kind": "doc", "based_on": based_on}),
        )
    };
    let Ok(Call::CreateArtifact {
        content, based_on, ..
    }) = read_create(json!("a13@v2"))
    else {
        panic!()
    };
    assert!(content.is_none());
    assert_eq!(
        based_on,
        Some(aere_tools::BasedOn {
            artifact: ArtifactId(13),
            version: Some(2),
        })
    );
    assert!(read_create(json!("a0")).is_err());
    assert!(read_create(json!("a4@0")).is_err());
    assert!(read_create(json!("a4@v2@x")).is_err());
    let Ok(Call::EditArtifact {
        resolve_comments, ..
    }) = read(
        CHAT,
        "edit_artifact",
        json!({
            "artifact": "a4", "note": "Fix", "resolve_comments": [],
            "edits": [{"old_text": "a", "new_text": "b"}]
        }),
    )
    else {
        panic!()
    };
    assert!(resolve_comments.is_present());
    let Ok(Call::ReadArtifact { offset, limit, .. }) = read(
        CHAT,
        "read_artifact",
        json!({"artifact": "a4", "offset": 10, "limit": 20}),
    ) else {
        panic!()
    };
    assert_eq!((offset, limit), (Some(10), Some(20)));
}
