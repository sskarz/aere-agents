//! Rules that no recorded line shows.

use aere_wire::{
    AlertKey, Ask, AskOption, Chat, ChatChange, ChatState, DeviceKind, Entry, Id, KeyChange, Mark,
    OwnKey, Presses, Projects, Request, Stream, Thread, Tool, phone_may_answer, phone_may_press,
    read,
};

fn chat(entries: i64) -> Chat {
    Chat {
        id: Id::NO_PROJECT,
        project: Id::NO_PROJECT,
        stream: String::new(),
        revision: 1,
        state: ChatState::default(),
        entries: (0..entries)
            .map(|n| Entry::new(n, "agent", format!("Message {n}")))
            .collect(),
        is_cut: false,
        hidden: None,
        sizes: None,
    }
}

#[test]
fn numbers_from_the_other_side_never_break_a_chat() {
    let numbers = [i64::MIN, -1, 0, 1, 3, 4, 5, 7, 8, i64::MAX];
    for hidden in [
        None,
        Some(i64::MIN),
        Some(-1),
        Some(0),
        Some(4),
        Some(i64::MAX),
    ] {
        for dropped in numbers {
            for from in numbers {
                for grew in [None, Some("x".to_owned())] {
                    let mut chat = chat(4);
                    chat.hidden = hidden;
                    let before = chat.clone();
                    let mut change = ChatChange::new(chat.id, 2);
                    change.dropped = Some(dropped);
                    change.from = Some(from);
                    change.grew = grew;
                    if !chat.apply(&change) {
                        assert_eq!(chat, before);
                    }
                }
            }
        }
    }
    let mut last = chat(1);
    last.revision = i64::MAX;
    assert!(!last.apply(&ChatChange::new(last.id, i64::MIN)));
}

#[test]
fn a_change_fits_only_its_own_chat_and_the_revision_before() {
    let mut chat = chat(1);
    assert!(!chat.apply(&ChatChange::new(Id::new(), 2)));
    assert!(!chat.apply(&ChatChange::new(chat.id, 1)));
    assert!(!chat.apply(&ChatChange::new(chat.id, 3)));
    assert!(chat.apply(&ChatChange::new(chat.id, 2)));
}

#[test]
fn a_device_that_was_away_gets_what_it_missed() {
    let mut now = chat(1);
    let mut stream = Stream::new(now.clone());
    let mut device = stream.chat().clone();
    let mark = device.mark();
    for turn in 0..5 {
        now.entries[0].text.push('!');
        now.state.turn = Some(1);
        now.state.turn_seconds = Some(f64::from(turn));
        assert!(stream.update(now.clone()).is_some());
    }
    let missed = stream.missed(&mark).unwrap();
    assert_eq!(missed.len(), 5);
    assert!(missed.iter().all(|change| device.apply(change)));
    assert_eq!(&device, stream.chat());
    assert_eq!(stream.missed(&device.mark()), Some(vec![]));

    assert_eq!(
        stream.missed(&Mark {
            stream: "another".into(),
            revision: 1
        }),
        None
    );
    assert_eq!(
        stream.missed(&Mark {
            revision: 7,
            ..mark.clone()
        }),
        None
    );
    assert_eq!(
        stream.missed(&Mark {
            revision: i64::MIN,
            ..mark.clone()
        }),
        None
    );
    for _ in 0..Stream::MAX_MISSED {
        now.entries[0].text.push('!');
        stream.update(now.clone());
    }
    assert_eq!(stream.missed(&mark), None);
}

#[test]
fn a_turns_clock_alone_is_no_news() {
    let mut now = chat(1);
    now.state.turn = Some(1);
    now.state.turn_seconds = Some(1.0);
    let mut stream = Stream::new(now.clone());
    now.state.turn_seconds = Some(2.0);
    assert_eq!(stream.update(now.clone()), None);
    // But a device that opens it now is told the time of now.
    assert_eq!(stream.chat().state.turn_seconds, Some(2.0));
    now.state.turn = Some(2);
    now.state.turn_seconds = Some(0.0);
    assert_eq!(
        stream.update(now).unwrap().state.unwrap().turn_seconds,
        Some(0.0)
    );
}

#[test]
fn a_stream_forgets_what_is_too_much() {
    let mut now = chat(1);
    let mut stream = Stream::keeping(now.clone(), 1_000);
    let mark = stream.chat().mark();
    for _ in 0..3 {
        now.entries[0].text.push_str(&"a".repeat(600));
        stream.update(now.clone());
    }
    assert_eq!(stream.missed(&mark), None);
    assert_eq!(
        stream
            .missed(&Mark {
                revision: 3,
                ..mark
            })
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn what_is_asked_goes_whole_or_not_at_all() {
    let mut big = chat(1);
    let tool = Tool {
        input: Some("i".repeat(1_000_001)),
        ..Tool::default()
    };
    let yes = AskOption {
        id: "yes".into(),
        name: "Allow".into(),
        kind: "allow_once".into(),
    };
    big.state.ask = Some(Ask {
        id: "1".into(),
        tool,
        options: vec![yes],
        question: None,
        form: None,
        holds_turn: None,
        is_held: None,
    });
    let ask = big.fitted().state.ask.unwrap();
    assert!(ask.options.is_empty() && ask.tool.input.is_none() && ask.tool.is_cut == Some(true));

    big.state.ask.as_mut().unwrap().tool.input = Some("i".repeat(900_000));
    let ask = big.fitted().state.ask.unwrap();
    assert!(
        ask.options.len() == 1
            && ask.tool.input.unwrap().len() == 900_000
            && ask.tool.is_cut.is_none()
    );
}

#[test]
fn a_press_is_done_once_and_forgotten_late() {
    let mut presses = Presses::keeping(2);
    assert_eq!(presses.answer("a"), None);
    presses.note("a", None);
    presses.note("b", Some("No".into()));
    presses.note("b", Some("No".into()));
    assert_eq!(presses.answer("a"), Some(None));
    assert_eq!(presses.answer("b"), Some(Some("No")));
    presses.note("c", None);
    assert_eq!(presses.answer("a"), None);
}

#[test]
fn a_phone_hears_only_of_chats_that_changed() {
    let row = |title: &str, id| Thread {
        id,
        label: None,
        title: title.into(),
        agent: "claude".into(),
        agent_name: "Claude Code".into(),
        group: "idle".into(),
        line: String::new(),
        since: None,
        question: None,
        is_unseen: None,
        branch: None,
        pulls: None,
        merge: None,
    };
    let (a, b) = (Id::new(), Id::new());
    let known = vec![row("A", a), row("B", b)];
    let now = vec![row("A", a), row("New", b)];
    let mut said = Projects {
        chats: Some(now.clone()),
        ..Projects::default()
    };
    said.leave_out_chats(Some(&known));
    assert_eq!(
        (
            said.chats.as_ref(),
            said.changed_chats.as_ref().unwrap().len()
        ),
        (None, 1)
    );
    assert_eq!(said.chats_after(Some(&known)), Some(now.clone()));

    let mut moved = Projects {
        chats: Some(vec![now[1].clone(), now[0].clone()]),
        ..Projects::default()
    };
    moved.leave_out_chats(Some(&known));
    assert!(moved.chats.is_some() && moved.changed_chats.is_none());
}

#[test]
fn a_phone_makes_no_rule_for_a_project() {
    for kind in ["allow_once", "allow_always", "reject_once", "reject_always"] {
        assert!(phone_may_answer(kind), "{kind}");
    }
    assert!(!phone_may_answer("allow_for_a_year") && !phone_may_answer(""));
    for action in [
        "allowOnce",
        "deny",
        "decline",
        "undo",
        "skip",
        "choice.0",
        "startAll",
        "start.1234",
    ] {
        assert!(phone_may_press(Some(action)), "{action}");
    }
    assert!(phone_may_press(None));
    for action in [
        "allowAlways",
        "allow_always",
        "alwaysInProject",
        "use",
        "new",
        "",
        "start.",
        "start.x",
        "choice.12345",
        "start.+1",
    ] {
        assert!(!phone_may_press(Some(action)), "{action}");
    }
    assert_eq!(DeviceKind::from_said(None), DeviceKind::Mac);
    assert_eq!(DeviceKind::from_said(Some("mac")), DeviceKind::Mac);
    assert_eq!(DeviceKind::from_said(Some("fridge")), DeviceKind::Phone);
}

#[test]
fn a_key_is_never_printed() {
    let key: AlertKey = serde_json::from_str(r#"{"secret":"c2VjcmV0"}"#).unwrap();
    assert_eq!(key.secret.0, b"secret");
    assert_eq!(format!("{key:?}"), "AlertKey { secret: 6 bytes }");

    let put = KeyChange::Put {
        agent: "opencode".into(),
        service: "local".into(),
        key: Some(OwnKey::new("secret")),
        address: Some("http://sam:secret@box".into()),
        is_sure: None,
    };
    let typed = Request::Approve {
        id: "p2".into(),
        chat: Id::NO_PROJECT,
        request: "r".into(),
        keys: [("KEY".to_owned(), OwnKey::new("secret"))].into(),
    };
    assert_eq!(format!("{typed:?}"), "approve p2");
    let id = "p1".to_owned();
    let asked = format!(
        "{put:?} {:?}",
        Request::ChangeKey {
            id,
            change: put.clone()
        }
    );
    assert_eq!(asked, "put(opencode, local, hidden) changeKey p1");
    assert_eq!(format!("{:?}", OwnKey::new("secret")), "hidden");
}

#[test]
fn a_line_that_is_too_long_is_not_read() {
    let mut line = br#"{"ping":{}}"#.to_vec();
    assert!(read::<Request>(&line).is_some());
    line.resize(8 * 1024 * 1024, b' ');
    assert!(read::<Request>(&line).is_some());
    line.push(b' ');
    assert!(read::<Request>(&line).is_none());
}

#[test]
fn an_id_is_read_in_any_case_and_written_in_capitals() {
    let id: Id = serde_json::from_str(r#""ab12cd34-0000-4000-8000-00000000000a""#).unwrap();
    assert_eq!(
        serde_json::to_string(&id).unwrap(),
        r#""AB12CD34-0000-4000-8000-00000000000A""#
    );
    for other in [
        r#""ab12cd34000040008000000000000000""#,
        r#""{ab12cd34-0000-4000-8000-00000000000a}""#,
        r#""""#,
        "1",
    ] {
        assert!(serde_json::from_str::<Id>(other).is_err(), "{other}");
    }
}

/// The name that the apps read it by.
#[test]
fn news_says_that_its_answer_is_folded() {
    let mut entry = Entry::new(1, "user", "t1 is done.");
    let written = |entry: &Entry| serde_json::to_value(entry).unwrap();
    assert!(written(&entry).get("foldsAnswer").is_none());
    entry.folds_answer = Some(true);
    assert_eq!(written(&entry)["foldsAnswer"], true);
    let read: Entry = serde_json::from_value(written(&entry)).unwrap();
    assert_eq!(read.folds_answer, Some(true));
}
