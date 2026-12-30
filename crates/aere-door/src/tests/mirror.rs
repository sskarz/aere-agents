//! A chat of another machine's, as this machine's app hears of it.

use std::collections::BTreeMap;

use aere_wire::{Activity, Chat, ChatMachine, ChatState, Entry, FileChange, Id, Tool};
use loft_protocol::{
    Event, Item, ItemBody, ItemStatus, MachineChatState, MessageFrom, NoticeLevel, Snapshot,
    Thread, ThreadId, ThreadStatus, Turn, TurnStatus,
};
use serde_json::{Value, json};

use crate::Told;
use crate::reach::Mirror;

/// What the app has of it.
#[derive(Default)]
struct App {
    seq: u64,
    thread: Option<Thread>,
    turns: Vec<Turn>,
    items: BTreeMap<u64, Item>,
    state: Option<MachineChatState>,
    /// So often all of it came.
    whole: usize,
}

impl App {
    fn hear(&mut self, told: Vec<Told>) {
        for one in told {
            match one {
                Told::Snapshot(Snapshot::Thread {
                    seq,
                    thread,
                    turns,
                    items,
                    ..
                }) => {
                    self.whole += 1;
                    (self.seq, self.thread, self.turns) = (seq, Some(thread), turns);
                    self.items = items.into_iter().map(|it| (it.ordinal, it)).collect();
                }
                Told::Snapshot(Snapshot::MachineChat { state, .. }) => self.state = Some(state),
                Told::Snapshot(other) => panic!("no business of a chat: {other:?}"),
                Told::Event(event) => {
                    assert!(event.seq > self.seq, "else the app passes it over");
                    self.seq = event.seq;
                    match event.event {
                        Event::ThreadUpdated { thread } => self.thread = Some(thread),
                        Event::TurnStarted { turn } => self.turns.push(turn),
                        Event::TurnUpdated { turn } => {
                            let old = self.turns.iter_mut().find(|old| old.id == turn.id);
                            *old.expect("it began") = turn;
                        }
                        Event::ItemUpserted { item } => {
                            self.items.insert(item.ordinal, item);
                        }
                        other => panic!("no business of a chat: {other:?}"),
                    }
                }
                Told::Delta(delta) => {
                    let mut items = self.items.values_mut();
                    let item = items.find(|item| item.id == delta.item_id);
                    let item = item.expect("it is there");
                    let text = item.body.stream_text_mut(delta.channel).expect("a text");
                    assert_eq!(text.len(), delta.offset);
                    text.push_str(&delta.text);
                }
            }
        }
    }

    fn running(&self) -> Option<&Turn> {
        let mut turns = self.turns.iter().rev();
        turns.find(|turn| turn.status == TurnStatus::Running)
    }

    /// Without the ids, which are another window's.
    fn seen(&self) -> Vec<(ItemBody, ItemStatus, i64, bool)> {
        let running = self.running().map(|turn| turn.id.clone());
        let seen = |item: &Item| {
            let is_of_turn = item.turn_id.is_some();
            assert_eq!(item.turn_id, running.clone().filter(|_| is_of_turn));
            // What goes on began when each heard of it first.
            let is_over = item.status != ItemStatus::InProgress;
            let at = is_over.then_some(item.updated_at_ms);
            (item.body.clone(), item.status, at.unwrap_or(0), is_of_turn)
        };
        self.items.values().map(seen).collect()
    }
}

fn chat(entries: Vec<Entry>) -> Chat {
    Chat {
        id: Id::new(),
        project: Id::new(),
        stream: "s".into(),
        revision: 1,
        state: ChatState {
            title: "New grid".into(),
            agent: "claude".into(),
            agent_name: "Claude Code".into(),
            status: "resting".into(),
            ..ChatState::default()
        },
        entries,
        is_cut: false,
        hidden: None,
        sizes: None,
    }
}

fn told(chat: &Chat) -> App {
    let mut app = App::default();
    app.hear(Mirror::new("a key", "Mac mini", chat.id).tell(Some(chat), 5_000));
    app
}

fn bodies(chat: &Chat) -> Vec<ItemBody> {
    let seen = told(chat).seen().into_iter();
    seen.map(|(body, ..)| body).collect()
}

fn tool(kind: &str, status: &str) -> Tool {
    Tool {
        id: "x".into(),
        title: "Does it".into(),
        kind: kind.into(),
        status: status.into(),
        ..Tool::default()
    }
}

fn steps(id: i64, tools: Vec<Tool>, is_running: bool) -> Entry {
    let mut entry = Entry::new(id, "activity", "");
    entry.activity = Some(Activity {
        tools,
        is_running,
        ..Activity::default()
    });
    entry
}

/// Whatever happens there: who has heard each change sees what one sees that comes now.
#[test]
fn every_change_leads_to_the_same_chat() {
    for seed in 1..200_u64 {
        let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut up_to = |most: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random as usize % most
        };
        let mut now = chat(Vec::new());
        let mut mirror = Mirror::new("a key", "Mac mini", now.id);
        let mut app = App::default();
        let mut next = 1;
        for step in 0..60 {
            for _ in 0..=up_to(2) {
                let count = now.entries.len();
                match up_to(9) {
                    0 => now.entries.push(Entry::new(next, "user", "Go on")),
                    1 => {
                        let mut answer = Entry::new(next, "agent", "Good ");
                        answer.is_streaming = Some(true);
                        now.entries.push(answer);
                    }
                    2 => {
                        let all = vec![tool("execute", "inProgress")];
                        now.entries.push(steps(next, all, true));
                    }
                    3 | 4 => match now.entries.last_mut() {
                        Some(last) if last.kind == "agent" => last.text.push_str("m\u{F6}rning "),
                        Some(Entry {
                            activity: Some(steps),
                            ..
                        }) => {
                            for tool in &mut steps.tools {
                                tool.status = "completed".into();
                                tool.output = Some("done".into());
                            }
                            steps.tools.push(tool("read", "inProgress"));
                        }
                        _ => {}
                    },
                    5 => {
                        if let Some(last) = now.entries.last_mut() {
                            last.is_streaming = None;
                        }
                    }
                    6 => {
                        now.state.turn = Some(step);
                        now.state.turn_seconds = Some(2.0);
                        now.state.status = "working".into();
                    }
                    7 => {
                        now.state.turn_seconds = None;
                        now.state.status = "resting".into();
                    }
                    // Rare: a message that is taken back.
                    _ if up_to(4) == 0 && count > 0 => {
                        // Not the first of many: that one was only trimmed.
                        let first = usize::from(count > 1);
                        now.entries.remove(first + up_to(count - first));
                    }
                    _ => {}
                }
                next += 1;
            }
            app.hear(mirror.tell(Some(&now), 5_000));
            let whole = told(&now);
            assert_eq!(app.seen(), whole.seen(), "seed {seed}, step {step}");
            assert_eq!(app.state, whole.state);
            let status = |app: &App| app.thread.as_ref().map(|thread| thread.status);
            assert_eq!(status(&app), status(&whole));
        }
        assert_eq!(mirror.tell(Some(&now), 9_000), [], "nothing new");
        assert!(app.whole <= 1 + 60, "{}", app.whole);
    }
}

#[test]
fn an_answer_that_comes_in_costs_only_its_new_words() {
    let mut now = chat(vec![
        Entry::new(1, "user", "Hi"),
        Entry::new(2, "agent", "G"),
    ]);
    now.state.turn_seconds = Some(1.0);
    let mut mirror = Mirror::new("a key", "Mac mini", now.id);
    let mut app = App::default();
    app.hear(mirror.tell(Some(&now), 5_000));
    for _ in 0..3 {
        now.entries[1].text.push_str("ood");
        // The seconds go on there, and are no news.
        now.state.turn_seconds = now.state.turn_seconds.map(|seconds| seconds + 1.0);
        let told = mirror.tell(Some(&now), 9_000);
        assert!(matches!(&told[..], [Told::Delta(_)]), "{told:?}");
        app.hear(told);
    }
    assert_eq!(app.items.len(), 2);
    assert_eq!(app.running().map(|turn| turn.started_at_ms), Some(4_000));
}

#[test]
fn a_step_goes_on_since_it_was_first_heard_of() {
    let mut now = chat(vec![Entry::new(1, "user", "Hi")]);
    now.state.turn_seconds = Some(1.0);
    let mut mirror = Mirror::new("a key", "Mac mini", now.id);
    let mut app = App::default();
    app.hear(mirror.tell(Some(&now), 1_000));
    let first = tool("execute", "inProgress");
    now.entries.push(steps(2, vec![first.clone()], true));
    app.hear(mirror.tell(Some(&now), 5_000));
    now.entries[1] = steps(2, vec![first, tool("read", "inProgress")], true);
    app.hear(mirror.tell(Some(&now), 9_000));
    let since = |app: &App| {
        let steps = app.items.values().skip(1);
        let since = steps.map(|item| (item.status, item.started_at_ms));
        since.collect::<Vec<_>>()
    };
    let is_on = ItemStatus::InProgress;
    assert_eq!(since(&app), [(is_on, Some(5_000)), (is_on, Some(9_000))]);
    let over = vec![tool("execute", "completed"), tool("read", "inProgress")];
    now.entries[1] = steps(2, over, true);
    app.hear(mirror.tell(Some(&now), 12_000));
    let is_over = (ItemStatus::Completed, Some(0));
    assert_eq!(since(&app), [is_over, (is_on, Some(9_000))]);
}

/// A long chat loses its oldest entries there with each new one. Here they stay, and nothing is told anew.
#[test]
fn what_went_from_the_front_stays() {
    let entry = |n| Entry::new(n, "agent", format!("Number {n}"));
    let mut now = chat((1..=5).map(entry).collect());
    let mut mirror = Mirror::new("a key", "Mac mini", now.id);
    let mut app = App::default();
    app.hear(mirror.tell(Some(&now), 5_000));
    for n in 6..20 {
        now.entries.remove(0);
        now.entries.push(entry(n));
        now.is_cut = true;
        app.hear(mirror.tell(Some(&now), 5_000));
    }
    assert_eq!((app.items.len(), app.whole), (19, 1));
    // Who comes later is told that there was more.
    let late = told(&now);
    assert_eq!(late.items.len(), 6);
    let note = late.items.values().next().map(|item| &item.body);
    let words = "Earlier messages are on Mac mini.";
    assert!(matches!(note, Some(ItemBody::Notice { text, .. }) if text == words));
    // The oldest steps of many, too.
    let tools = |count: usize| (0..count).map(|_| tool("read", "completed")).collect();
    now = chat(vec![steps(1, tools(3), true)]);
    let mut mirror = Mirror::new("a key", "Mac mini", now.id);
    let mut app = App::default();
    app.hear(mirror.tell(Some(&now), 5_000));
    let activity = now.entries[0].activity.as_mut().expect("steps");
    activity.tools.push(tool("edit", "completed"));
    activity.tools.remove(0);
    activity.dropped = 1;
    let told = mirror.tell(Some(&now), 5_000);
    assert_eq!(told.len(), 1, "only the new one: {told:?}");
    app.hear(told);
    assert_eq!((app.items.len(), app.whole), (4, 1));
}

/// Nothing of it may lead the app to something here.
#[test]
fn what_it_names_is_nothing_here() {
    let mut edit = tool("edit", "completed");
    edit.paths = Some(vec!["/etc/hosts".into()]);
    edit.changes = Some(vec![FileChange {
        path: "/etc/hosts".into(),
        old: Some("a\nb".into()),
        new: "c".into(),
        is_patch: None,
    }]);
    let mut read = tool("read", "failed");
    read.paths = Some(vec!["/tmp/a.png".into()]);
    read.detail = Some(r#"{"file_path":"/tmp/a.png"}"#.into());
    let mut run = tool("execute", "completed");
    run.detail = Some("ls /tmp".into());
    run.output = Some("a.png".into());
    let mut message = Entry::new(2, "user", "Look");
    message.context = Some("This tab".into());
    message.files = Some(vec!["/tmp/a\u{202E}.png".into()]);
    let all = chat(vec![steps(1, vec![edit, read, run], false), message]);
    let app = told(&all);
    let thread = app.thread.as_ref().expect("a thread");
    assert_eq!(thread.cwd, "there:");
    assert!(thread.project_id.0.starts_with("there:"));
    let said = app.seen();
    let call = |n: usize| match &said[n].0 {
        ItemBody::ToolCall { input, output, .. } => {
            (input.clone(), output.clone().unwrap_or_default())
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(call(0), (json!({}), "/etc/hosts\n-a\n-b\n+c".into()));
    assert_eq!(call(1), (json!({}), r#"{"file_path":"/tmp/a.png"}"#.into()));
    assert_eq!(call(2), (json!({ "command": "ls /tmp" }), "a.png".into()));
    assert_eq!(said[1].1, ItemStatus::Failed);
    let ItemBody::UserMessage { attachments, .. } = &said[3].0 else {
        panic!("{:?}", said[3]);
    };
    let names: Vec<_> = attachments.iter().map(|one| &*one.name).collect();
    assert_eq!(names, ["This tab", "/tmp/a.png"]);
    assert!(attachments.iter().all(|one| one.path.is_empty()));
    assert!(attachments.iter().all(|one| !one.is_image()));
}

#[test]
fn who_wrote_a_message_is_said_as_there() {
    let from = |from: &str| {
        let mut entry = Entry::new(1, "user", "Look");
        entry.from = Some(from.into());
        match &bodies(&chat(vec![entry]))[..] {
            [ItemBody::UserMessage { from, .. }] => from.clone().expect("somebody"),
            other => panic!("{other:?}"),
        }
    };
    let other = |name: &str, may_answer| MessageFrom::OtherProject {
        name: name.into(),
        thread: None,
        answers: false,
        may_answer,
    };
    let thread = |project: &str, may_answer| MessageFrom::OtherThread {
        number: 3,
        project: project.into(),
        thread: ThreadId("chat-1a2b3c4d".into()),
        may_answer,
    };
    let chat_there = |title: &str| MessageFrom::OtherChat {
        title: title.into(),
        thread: ThreadId("chat-1a2b3c4d".into()),
    };
    let note = Some("Be quick".to_owned());
    for (there, here) in [
        ("the coordinator", MessageFrom::Coordinator),
        ("the coordinator's plan", MessageFrom::Coordinator),
        ("thread t12", MessageFrom::Thread { number: 12 }),
        (
            "the coordinator of \u{201C}Site\u{201D}",
            other("Site", false),
        ),
        (
            "the coordinator of \u{201C}Site\u{201D} (answers allowed)",
            other("Site", true),
        ),
        ("the coordinator of Site", other("Site", false)),
        (
            "the coordinator of Site (answers allowed)",
            other("Site (answers allowed)", false),
        ),
        (
            "the chat \u{201C}Taxes\u{201D} (chat-1a2b3c4)",
            other("the chat \u{201C}Taxes\u{201D} (chat-1a2b3c4)", false),
        ),
        (
            "the chat \u{201C}Taxes\u{201D} (chat-1a2b3c4x)",
            other("the chat \u{201C}Taxes\u{201D} (chat-1a2b3c4x)", false),
        ),
        ("thread pool fix", other("thread pool fix", false)),
        (
            "thread t3 of \u{201C}Site\u{201D} (chat-1a2b3c4d)",
            thread("Site", false),
        ),
        (
            "thread t3 of \u{201C}Site\u{201D} (chat-1a2b3c4d) (answers allowed)",
            thread("Site", true),
        ),
        (
            "the chat \u{201C}A \u{201D} (b)\u{201D} (chat-1a2b3c4d)",
            chat_there("A \u{201D} (b)"),
        ),
        ("the chat \u{201C}\u{201D} (chat-1a2b3c4d)", chat_there("")),
        (
            "thread tx of \u{201C}Site\u{201D} (chat-1a2b3c4d)",
            other("thread tx of \u{201C}Site\u{201D} (chat-1a2b3c4d)", false),
        ),
        (
            Entry::THREAD_UPDATES,
            MessageFrom::Updates {
                folds_answer: false,
            },
        ),
        (Entry::CARD_ANSWERS, MessageFrom::answer()),
        (
            "the coordinator, forwarding your message",
            MessageFrom::Forwarded {
                note: None,
                also_in: Vec::new(),
            },
        ),
        (
            "you, passed on by the coordinator",
            MessageFrom::Forwarded {
                note: None,
                also_in: Vec::new(),
            },
        ),
        (
            "you, passed on by the coordinator, which adds: Be quick",
            MessageFrom::Forwarded {
                note,
                also_in: Vec::new(),
            },
        ),
    ] {
        assert_eq!(from(there), here, "{there}");
    }
}

#[test]
fn news_whose_answer_is_folded_there_is_folded_here() {
    let folds = |mark: Option<bool>| {
        let mut entry = Entry::new(1, "user", "t1 is done.");
        entry.from = Some(Entry::THREAD_UPDATES.into());
        entry.folds_answer = mark;
        match &bodies(&chat(vec![entry]))[..] {
            [
                ItemBody::UserMessage {
                    from: Some(MessageFrom::Updates { folds_answer }),
                    ..
                },
            ] => *folds_answer,
            other => panic!("{other:?}"),
        }
    };
    assert!(folds(Some(true)));
    assert!(!folds(None));
}

/// From a newer Aere, or no Aere at all.
#[test]
fn what_cant_be_drawn_is_shown_in_words() {
    let mut card = Entry::new(1, "card", "t3 asks something");
    card.card = Some("not json".into());
    let mut fine = Entry::new(2, "card", "t3 started");
    fine.card = Some(r#"{"id":"x","kind":{}}"#.into());
    let new = Entry::new(3, "a new kind", "Something new");
    let mut on_card = Entry::new(4, "agent", "Which one?");
    on_card.is_on_card = Some(true);
    let mut empty = Entry::new(5, "activity", "3 steps");
    empty.activity = None;
    let bodies = bodies(&chat(vec![card, fine, new, on_card, empty]));
    let words = |body: &ItemBody| match body {
        ItemBody::Notice {
            level: NoticeLevel::Info,
            text,
        } => text.clone(),
        ItemBody::Card { card, .. } => card["id"].as_str().unwrap_or_default().to_owned(),
        other => panic!("{other:?}"),
    };
    let words: Vec<_> = bodies.iter().map(words).collect();
    assert_eq!(
        words,
        ["t3 asks something", "x", "Something new", "3 steps"]
    );
}

#[test]
fn one_that_is_gone_leaves_nothing_that_works() {
    let mut now = chat(vec![Entry::new(1, "agent", "Hello")]);
    now.state.turn = Some(1);
    now.state.turn_seconds = Some(3.0);
    let mut mirror = Mirror::new("a key", "Mac mini", now.id);
    let mut app = App::default();
    app.hear(mirror.tell(Some(&now), 5_000));
    assert!(app.running().is_some());
    app.hear(mirror.tell(None, 5_000));
    assert!(app.running().is_none());
    let state = app.state.as_ref().expect("a state");
    assert_eq!((state.is_gone, &*state.title), (true, "New grid"));
    assert_eq!(app.items.len(), 0);
    assert_eq!(mirror.tell(None, 5_000), []);
    // Never there at all.
    let told = Mirror::new("a key", "Mac mini", now.id).tell(None, 5_000);
    assert!(matches!(
        &told[..],
        [Told::Snapshot(Snapshot::MachineChat { state, .. })] if state.is_gone
    ));
}

#[test]
fn a_card_as_deep_as_a_well_is_words() {
    let deep = |levels: usize| {
        let mut card = Entry::new(1, "card", "t3 asks something");
        let inner = "[".repeat(levels) + &"]".repeat(levels);
        card.card = Some(format!(r#"{{"id":"x","kind":{inner}}}"#));
        bodies(&chat(vec![card])).remove(0)
    };
    assert!(matches!(deep(20), ItemBody::Card { .. }));
    assert!(matches!(deep(100), ItemBody::Notice { .. }));
}

/// Thousands of entries with hundreds of steps each: the newest are told, and never too many.
#[test]
fn no_chat_is_too_long_to_be_told() {
    let tools = || vec![tool("read", "completed"); aere_wire::MAX_TOOLS];
    let entries: Vec<_> = (0..300).map(|n| steps(n, tools(), false)).collect();
    let app = told(&chat(entries));
    assert!(
        (5_000..=10_001).contains(&app.items.len()),
        "{}",
        app.items.len()
    );
}

/// What is told from its middle on isn't told anew with each step.
#[test]
fn a_huge_chat_goes_on_with_what_is_new() {
    let tools = || vec![tool("read", "completed"); aere_wire::MAX_TOOLS];
    let mut now = chat((0..300).map(|n| steps(n, tools(), false)).collect());
    let mut mirror = Mirror::new("a key", "Mac mini", now.id);
    let mut app = App::default();
    app.hear(mirror.tell(Some(&now), 5_000));
    for id in 300..303 {
        now.entries.push(Entry::new(id, "agent", "Good"));
        let told = mirror.tell(Some(&now), 5_000);
        assert!(matches!(&told[..], [Told::Event(_)]), "{told:?}");
        app.hear(told);
    }
    // Not for ever: at some point the oldest go.
    now.entries
        .extend((303..500).map(|n| steps(n, tools(), false)));
    app.hear(mirror.tell(Some(&now), 5_000));
    assert!(app.items.len() <= 10_001, "{}", app.items.len());
}

/// Numbers and counts that no machine of ours would send.
#[test]
fn wild_numbers_do_no_harm() {
    for wild in [i64::MIN, -1, i64::MAX] {
        let mut entry = steps(wild, vec![tool("other", "?")], true);
        if let Some(activity) = &mut entry.activity {
            (activity.dropped, activity.thought_seconds) = (wild, Some(wild));
            activity.thought = "Hm".into();
        }
        let mut one = chat(vec![entry.clone(), entry]);
        one.state.asks_more = wild;
        for seconds in [f64::NAN, f64::INFINITY, -1.0, f64::MAX] {
            one.state.turn_seconds = Some(seconds);
            one.state.turn = Some(wild);
            let app = told(&one);
            assert_eq!(app.items.len(), 4);
            let status = app.thread.as_ref().map(|thread| thread.status);
            assert_eq!(status, Some(ThreadStatus::Idle));
        }
    }
    let many = (0..2_000).map(|n| Entry::new(n, "agent", "x")).collect();
    let app = told(&chat(many));
    assert_eq!(app.items.len(), 801);
    assert!(app.state.is_some_and(|state| state.is_cut));
    let mut asks = chat(Vec::new());
    let ask = json!({ "id": "r", "tool": tool("execute", "pending"), "options": [] });
    asks.state.ask = serde_json::from_value(ask).expect("a question");
    let state = told(&asks).state.expect("a state");
    assert_eq!(
        state.ask.as_ref().map(|ask| &ask["id"]),
        Some(&Value::from("r"))
    );
}

#[test]
fn it_says_where_its_agent_works() {
    let id = Id::new();
    let mut one = chat(Vec::new());
    let on = ChatMachine {
        id,
        name: "Studio\n".into(),
        kind: None,
    };
    one.state.machines = Some(vec![on; 300]);
    let on = told(&one).state.expect("a state").on_machines;
    assert_eq!((on.len(), &*on[0].name), (20, "Studio"));
    assert_eq!(on[0].id, id.to_string());
}
