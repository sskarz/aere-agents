//! What a bad agent, app or host can do with a chat: nothing beyond the limits.

use aere_wire::{
    Activity, Ask, AskOption, Bytes, Chat, ChatChange, ChatState, Choice, Entry, FileChange, FilePart, Greeting, Held, Id,
    MAX_LINE_BYTES, MAX_TOOLS, MediaName, PickOption, PortMessage, Question, Request, Step, Stream, Tool, clipped, line,
    may_open, phone_may_pick, read, read_from_stranger,
};
use serde_json::json;

fn chat(entries: Vec<Entry>) -> Chat {
    Chat {
        id: Id::NO_PROJECT,
        project: Id::NO_PROJECT,
        stream: String::new(),
        revision: 1,
        state: ChatState::default(),
        entries,
        is_cut: false,
        hidden: None,
        sizes: None,
    }
}

fn answers(count: i64, text: &str) -> Vec<Entry> {
    (0..count).map(|n| Entry::new(n, "agent", text)).collect()
}

fn a(count: usize) -> String {
    "a".repeat(count)
}

fn permission(tool: Tool) -> Ask {
    let yes = AskOption { id: "yes".into(), name: "Allow".into(), kind: "allow_once".into() };
    Ask { id: "1".into(), tool, options: vec![yes], question: None, form: None, holds_turn: None }
}

/// Texts that are short to count and long to send.
fn nasty() -> [String; 4] {
    [a(9_000_000), format!("a{}", "\u{301}".repeat(4_500_000)), "\u{1}".repeat(3_000_000), "\"\n".repeat(3_000_000)]
}

#[test]
fn whatever_an_agent_says_the_chat_still_arrives() {
    type Put = fn(&mut Chat, &str);
    let puts: [(&str, Put); 12] = [
        ("text", |chat, text| chat.entries = answers(60, &text[..text.floor_char_boundary(200_000)])),
        ("one text", |chat, text| chat.entries[0].text = text.into()),
        ("context", |chat, text| chat.entries[0].context = Some(text.into())),
        ("from", |chat, text| chat.entries[0].from = Some(text.into())),
        ("files", |chat, text| chat.entries[0].files = Some(vec![text.into(); 3])),
        ("card", |chat, text| chat.entries[0].card = Some(text.into())),
        ("media", |chat, text| chat.entries[0].media = Some(vec![MediaName { target: text.into(), words: text.into() }; 3])),
        ("title and steps", |chat, text| {
            chat.state.title = text.into();
            chat.state.steps = Some(vec![Step { text: text.into(), state: None }; 3]);
        }),
        ("waiting", |chat, text| chat.state.waiting = vec![text.into(); 3]),
        ("question", |chat, text| {
            let choice = Choice { label: text.into(), detail: Some(text.into()) };
            let mut ask = permission(Tool::default());
            ask.question = Some(Question::new(text, vec![choice]));
            chat.state.ask = Some(ask);
        }),
        ("permission", |chat, text| {
            chat.state.ask = Some(permission(Tool {
                id: text.into(),
                title: text.into(),
                summary: Some(text.into()),
                paths: Some(vec![text.into()]),
                ..Tool::default()
            }));
        }),
        ("tool", |chat, text| {
            let text = text.to_owned();
            let change = FileChange { path: text.clone(), old: Some(text.clone()), new: text.clone(), is_patch: None };
            let tool = Tool {
                id: text.clone(),
                title: text.clone(),
                output: Some(text.clone()),
                summary: Some(text.clone()),
                input: Some(text.clone()),
                plan: Some(text.clone()),
                paths: Some(vec![text]),
                changes: Some(vec![change]),
                ..Tool::default()
            };
            chat.entries[0].activity = Some(Activity { tools: vec![tool], ..Activity::default() });
        }),
    ];
    for text in nasty() {
        for (name, put) in puts {
            let mut chat = chat(answers(1, "Hi"));
            put(&mut chat, &text);
            let line = line(&chat.fitted());
            assert!(line.len() < MAX_LINE_BYTES, "{name}: {} bytes", line.len());
            assert!(read::<Chat>(&line).is_some_and(|there| !there.entries.is_empty()), "{name}");
        }
    }
}

#[test]
fn of_many_steps_the_newest_travel() {
    let tools = |count: usize, output: usize| {
        let tool = |n: usize| Tool { id: n.to_string(), output: Some(a(output)), detail: Some(a(output)), ..Tool::default() };
        let activity = Activity { tools: (0..count).map(tool).collect(), dropped: 5, ..Activity::default() };
        let mut chat = chat(answers(1, ""));
        chat.entries[0].activity = Some(activity);
        chat.fitted().entries.remove(0).activity.unwrap()
    };
    let all = tools(MAX_TOOLS, 10);
    assert_eq!((all.tools.len(), all.dropped), (MAX_TOOLS, 5));
    let many = tools(MAX_TOOLS + 3, 10);
    assert_eq!((many.tools.len(), many.dropped, many.tools[0].id.as_str()), (MAX_TOOLS, 8, "3"));
    let wide = tools(MAX_TOOLS, 4_000);
    assert!(wide.tools.len() < MAX_TOOLS || line(&wide).len() < 2 * 1024 * 1024 + 1_000);
}

#[test]
fn a_character_that_never_ends_is_cut_too() {
    let cut = |text: &str, limit| clipped(text, limit).len();
    assert!(cut(&format!("a{}", "\u{301}".repeat(100_000)), 100) < 2_000);
    assert!(cut(&format!("abc{}", "\u{301}".repeat(100_000)), 3) < 2_000);
    // Real text isn't, however long its characters are.
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    assert_eq!(clipped(&family.repeat(10), 10), family.repeat(10));
    assert_eq!(clipped("\u{915}\u{93E}\u{915}\u{93E}", 1), "\u{915}\u{93E}\n\u{2026} (cut here, the rest is on that Mac)");
}

#[test]
fn long_texts_are_cut_where_the_limit_says() {
    let mut long = chat(answers(1, &a(60_001)));
    let media = |n: usize| MediaName { target: if n < 2 { a(4_097 - n) } else { n.to_string() }, words: String::new() };
    long.entries[0].media = Some((0..42).map(media).collect());
    let change = FileChange { path: "p".into(), old: None, new: a(4_001), is_patch: None };
    let tool = Tool { plan: Some(a(60_001)), changes: Some(vec![change]), ..Tool::default() };
    long.entries[0].activity = Some(Activity { tools: vec![tool], ..Activity::default() });

    let entry = long.fitted().entries.remove(0);
    let tool = &entry.activity.as_ref().unwrap().tools[0];
    assert_eq!(entry.text, clipped(&a(60_001), 60_000));
    assert!(entry.text.starts_with(&a(60_000)) && entry.text.len() > 60_000);
    assert_eq!(tool.plan.as_ref(), Some(&entry.text));
    assert_eq!(tool.changes.as_ref().unwrap()[0].new, clipped(&a(4_001), 4_000));
    let media = entry.media.unwrap();
    assert_eq!((media.len(), media[0].target.len()), (40, 4_096));

    assert_eq!(chat(answers(1, &a(60_000))).fitted().entries[0].text, a(60_000));
}

#[test]
fn a_question_too_big_to_send_can_only_be_answered_there() {
    let big = a(1_000_001);
    let change = FileChange { path: "p".into(), old: Some(big.clone()), new: "n".into(), is_patch: None };
    let fitted = |tool: Tool| {
        let mut chat = chat(vec![]);
        chat.state.ask = Some(permission(tool));
        chat.fitted().state.ask.unwrap()
    };
    let ask = fitted(Tool {
        title: big.clone(),
        input: Some("i".into()),
        plan: Some("p".into()),
        detail: Some("d".into()),
        paths: Some(vec!["p".into()]),
        changes: Some(vec![change.clone()]),
        ..Tool::default()
    });
    assert_eq!(ask.tool.title, clipped(&big, 1_000));
    assert_eq!((&ask.tool.input, &ask.tool.plan, &ask.tool.changes, &ask.tool.paths), (&None, &None, &None, &None));
    assert_eq!((ask.options.len(), ask.tool.is_cut), (0, Some(true)));
    assert_eq!(ask.tool.detail.unwrap(), "This is too long to show here. Read and answer it on that Mac.");

    // Its long output isn't part of the question.
    let ask = fitted(Tool { output: Some(big.clone()), ..Tool::default() });
    assert_eq!((ask.options.len(), ask.tool.output), (1, Some(clipped(&big, 4_000))));
    assert!(fitted(Tool { output: Some(big), changes: Some(vec![change]), ..Tool::default() }).options.is_empty());
    assert_eq!(fitted(Tool { input: Some(a(999_000)), ..Tool::default() }).options.len(), 1);
}

#[test]
fn a_waiting_message_says_that_there_is_more_of_it() {
    let mut now = chat(vec![]);
    now.state.waiting = vec!["a".into(), a(4_001)];
    let held = |id, has_more| Some(Held { id, has_more, files: Some(vec![Id::NO_PROJECT]) });
    now.state.held = Some(vec![held(1, Some(true)), held(2, None)]);
    assert_eq!(now.fitted().state.held, Some(vec![held(1, Some(true)), held(2, Some(true))]));
}

#[test]
fn a_long_chat_is_fitted_from_its_end() {
    let long = Chat { is_cut: true, ..chat(answers(1, "a")) };
    assert!(long.fitted().is_cut);
    let long = chat(answers(200, &a(20_000))).fitted();
    // As many as go into 3 MB: 20,080 bytes each.
    assert_eq!((long.entries.len(), long.is_cut), (156, true));
    assert_eq!([177, 178].map(|bytes| chat(answers(2, "Message 1")).fitted_to(bytes).entries.len()), [1, 2]);
    let mut pictures = answers(10, "");
    pictures.iter_mut().for_each(|entry| entry.media = Some(vec![MediaName { target: a(4_000), words: String::new() }; 40]));
    assert_eq!(chat(pictures).fitted_to(400_000).entries.len(), 2);
}

#[test]
fn a_phone_gets_more_the_more_it_asks_for() {
    let mut long = chat(answers(400, "a"));
    long.sizes = Some([("a".to_owned(), vec![1.0, 2.0])].into());
    assert_eq!([0, i64::MIN, 1, 399, 400, i64::MAX].map(|most| long.ending(most).entries.len()), [1, 1, 1, 399, 400, 400]);
    assert_eq!(long.ending(1).sizes, long.sizes);
    long.entries = answers(400, &a(20_000));
    assert_eq!([1, 40, 79, 80, 10_000].map(|most| long.ending(most).entries.len()), [1, 20, 20, 40, 156]);
    // One that is too long for all is still sent.
    long.entries = answers(2, &a(500_000));
    assert_eq!(long.ending(2).entries.len(), 1);
}

#[test]
fn a_host_cannot_fill_this_machines_memory() {
    let mut here = chat(answers(1, "a"));
    let mut taken = 0;
    for _ in 0..40 {
        let mut change = ChatChange::new(here.id, here.revision + 1);
        change.grew = Some(a(1_000_000));
        taken += usize::from(here.apply(&change));
    }
    assert!((1..5).contains(&taken), "{taken}");

    let mut here = chat(answers(1, "a"));
    let mut add = |count: i64, text: &str| {
        let mut change = ChatChange::new(here.id, here.revision + 1);
        change.from = Some(here.entries.len() as i64);
        change.entries = Some(answers(count, text));
        here.apply(&change)
    };
    assert!(add(199, "a"));
    assert!(!add(1, "a"));
    let mut here = chat(vec![]);
    let mut change = ChatChange::new(here.id, 2);
    change.from = Some(0);
    change.entries = Some(answers(13, &a(1_000_000)));
    assert!(!here.apply(&change));
    change.entries = Some(answers(12, &a(1_000_000)));
    assert!(here.apply(&change));
}

#[test]
fn a_change_after_the_last_number_is_refused_not_a_crash() {
    let mut last = Chat { revision: i64::MAX, ..chat(answers(1, "a")) };
    let next = chat(answers(1, "b"));
    let change = last.change(&next).unwrap();
    assert!(!last.apply(&change));
}

#[test]
fn growth_is_only_growth_when_nothing_else_changed() {
    let before = chat(answers(1, "a"));
    let sets: [fn(&mut Entry); 11] = [
        |entry| entry.id = 7,
        |entry| entry.kind = "user".into(),
        |entry| entry.from = Some("x".into()),
        |entry| entry.context = Some("x".into()),
        |entry| entry.files = Some(vec![]),
        |entry| entry.media = Some(vec![]),
        |entry| entry.is_streaming = Some(true),
        |entry| entry.is_problem = Some(true),
        |entry| entry.is_on_card = Some(true),
        |entry| entry.activity = Some(Activity::default()),
        |entry| entry.card = Some("{}".into()),
    ];
    for (n, set) in sets.into_iter().enumerate() {
        let mut after = before.clone();
        after.entries[0].text.push('!');
        set(&mut after.entries[0]);
        let mut there = before.clone();
        assert!(there.apply(&before.change(&after).unwrap()));
        assert!(there.entries == after.entries, "{n}");
    }
}

#[test]
fn a_change_that_does_not_fit_leaves_the_chat_alone() {
    let mut empty = chat(vec![]);
    let mut change = ChatChange::new(empty.id, 2);
    change.grew = Some("x".into());
    assert!(!empty.apply(&change));
    assert_eq!(empty, chat(vec![]));

    let mut odd = Chat { hidden: Some(-1), ..chat(answers(4, "a")) };
    let mut change = ChatChange::new(odd.id, 2);
    change.dropped = Some(1);
    assert!(odd.apply(&change));
    assert_eq!((odd.entries.len(), odd.hidden), (3, None));
}

#[test]
fn a_stream_keeps_fifty_changes_and_half_a_megabyte() {
    let mut now = chat(answers(1, "a"));
    let mut stream = Stream::new(Chat { revision: 9, ..now.clone() });
    let mark = stream.chat().mark();
    assert_eq!(mark.revision, 1);
    assert_ne!(mark.stream, Stream::new(now.clone()).chat().stream);
    for n in 1..=51 {
        now.entries[0].text.push('!');
        stream.update(now.clone());
        assert_eq!(stream.missed(&mark).is_some(), n <= 50, "{n}");
    }

    let kept = |change: fn(&mut Chat, String)| {
        let mut now = chat(vec![]);
        let mut stream = Stream::new(now.clone());
        let mark = stream.chat().mark();
        ["a", "b"].map(|letter| {
            change(&mut now, letter.repeat(300_000));
            stream.update(now.clone());
            stream.missed(&mark).is_some()
        })
    };
    assert_eq!(kept(|chat, text| chat.entries = vec![Entry::new(1, "agent", text)]), [true, false]);
    assert_eq!(kept(|chat, text| chat.state.steps = Some(vec![Step { text, state: None }])), [true, false]);
    assert_eq!(kept(|chat, text| chat.state.waiting = vec![text]), [true, false]);
    assert_eq!(
        kept(|chat, text| chat.state.ask = Some(permission(Tool { input: Some(text), ..Tool::default() }))),
        [true, false]
    );
}

#[test]
fn a_new_turn_does_not_get_the_old_ones_clock() {
    let mut now = chat(answers(1, "a"));
    let mut stream = Stream::new(now.clone());
    let mark = stream.chat().mark();
    for (turn, status, seconds) in [(1, "a", 1.0), (2, "b", 1.0), (2, "c", 9.0)] {
        now.state.turn = Some(turn);
        now.state.status = status.into();
        now.state.turn_seconds = Some(seconds);
        stream.update(now.clone());
    }
    let seconds = stream.missed(&mark).unwrap().into_iter().map(|change| change.state.unwrap().turn_seconds.unwrap());
    assert_eq!(seconds.collect::<Vec<_>>(), [1.0, 9.0, 9.0]);
}

#[test]
fn a_request_beyond_the_limits_is_seen() {
    let id = Id::new();
    let send = |press: &str, text: String, files: Vec<Id>| Request::Send {
        id: press.into(),
        project: id,
        chat: None,
        text,
        files: Some(files),
    };
    assert!(send(&a(100), a(100_000), (0..10).map(|_| Id::new()).collect()).is_within_limits());
    assert!(!send(&a(101), a(1), vec![]).is_within_limits());
    assert!(!send("p", a(100_001), vec![]).is_within_limits());
    assert!(!send("p", a(1), vec![id, id]).is_within_limits());
    assert!(!send("p", a(1), (0..11).map(|_| Id::new()).collect()).is_within_limits());

    // Also an id that is no press: it is sent back.
    assert!(!Request::Folders { id: a(101), path: None }.is_within_limits());
    assert!(!Request::Browsed { id: a(101), result: None, error: None, may_read: false }.is_within_limits());
    let answer = |words| Request::Answer { id: "p".into(), chat: id, request: "r".into(), option: None, words: Some(words) };
    assert!(answer(vec![a(100_000)]).is_within_limits());
    assert!(!answer(vec![a(100_001)]).is_within_limits() && !answer(vec![a(1); 101]).is_within_limits());

    let part = |total, from, data| Request::File {
        id: "p".into(),
        part: FilePart { file: id, name: "a".into(), total, from, data: Bytes(vec![0; data]) },
    };
    assert!(part(9, 0, 9).is_within_limits() && part(50 * 1024 * 1024, 0, 256 * 1024).is_within_limits());
    for (total, from, data) in [(9, 1, 9), (-1, 0, 0), (9, -1, 1), (i64::MAX, 0, 1), (1 << 20, 0, 256 * 1024 + 1)] {
        assert!(!part(total, from, data).is_within_limits(), "{total} {from} {data}");
    }

    let port = |message| Request::Port { stream: 1, message }.is_within_limits();
    assert!(port(PortMessage::Open { port: 3_000 }) && !port(PortMessage::Open { port: 22 }));
    assert!(!port(PortMessage::Took { count: -1 }) && !port(PortMessage::Bytes { bytes: Bytes(vec![0; 64 * 1024 + 1]) }));
    let open = [-1, 22, 1_023, 1_024, 42_999, 43_000, 43_999, 44_000, 65_535, 65_536, i64::MAX];
    assert_eq!(open.map(may_open), [false, false, false, true, true, false, false, true, true, false, false]);
}

#[test]
fn every_recorded_request_is_within_the_limits() {
    for text in include_str!("../../../recorded/requests.jsonl").lines() {
        let request: Request = read(text.as_bytes()).unwrap();
        assert!(request.is_within_limits(), "{text}");
    }
}

#[test]
fn a_stranger_may_say_little() {
    let mut line = br#"{"waiting":{"code":"1"}}"#.to_vec();
    line.resize(64 * 1024, b' ');
    assert!(read_from_stranger::<Greeting>(&line).is_some());
    line.push(b' ');
    assert!(read_from_stranger::<Greeting>(&line).is_none());
}

#[test]
fn a_phone_picks_only_what_it_may() {
    let choice = |value: &str, only_there: Option<bool>| json!({"value": value, "name": "N", "onlyThere": only_there});
    let choices = [
        choice("a", None),
        choice("b", Some(true)),
        choice("c", Some(false)),
        choice("twice", None),
        choice("twice", Some(true)),
    ];
    let option: PickOption =
        serde_json::from_value(json!({"id": "m", "name": "M", "kind": "mode", "value": "a", "choices": choices})).unwrap();
    assert_eq!(["a", "b", "c", "twice", "?"].map(|value| phone_may_pick(value, &option)), [true, false, true, false, false]);
}
