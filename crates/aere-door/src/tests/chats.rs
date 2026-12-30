//! What a phone sees of a chat while its agent works.

use std::time::Duration;

use aere_wire::{Chat, Event, Stream};
use loft_protocol::{
    DecisionKind, Delta, DeltaChannel, Event as EngineEvent, Item, ItemBody, ItemId, ItemStatus,
    MessageFrom, NoticeLevel, QuestionAnswer, QueuedMessage, Request, RequestKind, RequestReply,
    RequestStatus, RuntimeRequest, ThreadId, ToolKind, TurnStatus,
};
use serde_json::json;

use super::devices::{asked, send, watch};
use super::fake::{CHAT, PROJECT, item, request, thread, turn};
use super::room::Room;

const REQUEST: &str = "a3b0c1d2-1111-4222-8333-444455556666";
const SECOND: std::time::Duration = std::time::Duration::from_secs(1);

fn tool(id: &str, ordinal: u64, kind: ToolKind, input: serde_json::Value) -> Item {
    let body = ItemBody::ToolCall {
        tool: "tool".into(),
        tool_kind: kind,
        title: "Does it".into(),
        input,
        output: None,
        is_error: false,
        images: Vec::new(),
    };
    item(id, ordinal, ItemStatus::Completed, body)
}

fn answer(id: &str, ordinal: u64, status: ItemStatus, text: &str) -> Item {
    let text = text.into();
    item(id, ordinal, status, ItemBody::AssistantMessage { text })
}

/// The whole chat, as a phone that comes now gets it.
async fn seen(room: &mut Room, conn: u64) -> Chat {
    let events = room.ask(conn, &watch()).await;
    let mut chats = events.into_iter().filter_map(|event| match event {
        Event::Chat { chat } => Some(*chat),
        _ => None,
    });
    chats.next().expect("the chat")
}

#[tokio::test]
async fn an_answer_grows_and_each_part_comes_once() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let mut chat = seen(&mut room, conn).await;
    room.engine.happen(EngineEvent::TurnStarted {
        turn: turn(1, TurnStatus::Running),
    });
    let new = answer("i1", 1, ItemStatus::InProgress, "");
    room.engine.happen(EngineEvent::ItemUpserted { item: new });
    room.settle().await;
    let delta = |offset, text: &str| Delta {
        thread_id: ThreadId(CHAT.into()),
        item_id: ItemId("i1".into()),
        channel: DeltaChannel::Text,
        offset,
        text: text.into(),
    };
    // The second comes again with more, the last leaves a gap.
    for delta in [
        delta(0, "Good "),
        delta(5, "mor"),
        delta(5, "morning"),
        delta(40, "?"),
    ] {
        room.host.changed(crate::Change::Delta(delta), room.now);
    }
    room.wait(Duration::from_secs(1)).await;
    for event in room.events(conn) {
        if let Event::Changed { change } = event {
            assert!(chat.apply(&change), "it fits");
        }
    }
    let [entry] = &chat.entries[..] else {
        panic!("{:?}", chat.entries);
    };
    assert_eq!(
        (entry.text.as_str(), entry.is_streaming),
        ("Good morning", Some(true))
    );
    assert_eq!(chat.state.status, "working");
    assert_eq!(chat.state.turn, Some(7));
    // One that comes later has the same.
    let whole = seen(&mut room, conn).await;
    assert_eq!(whole.entries, chat.entries);
    assert_eq!(Stream::new(whole).chat().state.status, "working");
}

/// The app says that whoever holds the phone wrote what waits.
#[tokio::test]
async fn only_what_the_person_wrote_waits() {
    let waits = |id, from: Option<MessageFrom>| QueuedMessage {
        id,
        text: format!("Number {id}"),
        attachments: Vec::new(),
        queued_at_ms: 1,
        most: None,
        is_held: from.is_some(),
        from,
    };
    let coordinator = Some(MessageFrom::Coordinator);
    for (queue, shown) in [
        (vec![waits(1, coordinator.clone())], None),
        (vec![waits(1, coordinator), waits(2, None)], Some(2)),
    ] {
        let mut room = Room::new();
        room.engine.state().queues = vec![(ThreadId(CHAT.into()), queue)];
        let conn = room.phone().await;
        let state = seen(&mut room, conn).await.state;
        let held = state
            .held
            .map(|held| held.iter().flatten().map(|one| one.id).collect());
        assert_eq!(held, shown.map(|id| vec![id]));
        let words = shown.map(|id| format!("Number {id}"));
        assert_eq!(state.waiting, Vec::from_iter(words));
    }
}

#[tokio::test]
async fn steps_stand_together_between_what_is_said() {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        let edit = json!({ "file_path": "/a/b.rs", "old_string": "x", "new_string": "y" });
        let mut helper = tool("i4", 4, ToolKind::Command, json!({}));
        helper.parent_id = Some(ItemId("i3".into()));
        let text = "Careful".into();
        let level = NoticeLevel::Warning;
        state.items = vec![
            answer("i1", 1, ItemStatus::Completed, "First"),
            tool(
                "i2",
                2,
                ToolKind::Command,
                json!({ "command": "ls", "description": "Looks" }),
            ),
            tool("i3", 3, ToolKind::FileChange, edit),
            helper,
            answer("i5", 5, ItemStatus::Completed, ""),
            answer("i6", 6, ItemStatus::Completed, "Last"),
            item(
                "i7",
                7,
                ItemStatus::Completed,
                ItemBody::Notice { level, text },
            ),
        ];
    }
    let conn = room.phone().await;
    let chat = seen(&mut room, conn).await;
    let kinds: Vec<_> = chat
        .entries
        .iter()
        .map(|one| (one.kind.as_str(), one.id))
        .collect();
    assert_eq!(
        kinds,
        [("agent", 1), ("activity", 2), ("agent", 6), ("notice", 7)]
    );
    assert_eq!(chat.entries[3].is_problem, Some(true));
    let activity = chat.entries[1].activity.as_ref().expect("the steps");
    let said = serde_json::to_value(activity).expect("JSON").to_string();
    for part in ["\"ls\"", "Looks", "/a/b.rs", "\"x\"", "\"y\""] {
        assert!(said.contains(part), "{part} in {said}");
    }
}

#[tokio::test]
async fn several_questions_are_asked_one_after_the_other_and_answered_together() {
    let mut room = Room::new();
    let detail = json!({ "questions": [
        { "id": "a", "question": "Which?", "options": [{ "label": "One" }, { "label": "Two" }] },
        { "id": "b", "question": "And?", "options": [{ "label": "Three" }], "allow_other": true },
    ] });
    room.engine.state().threads[0].status = loft_protocol::ThreadStatus::WaitingApproval;
    room.engine
        .state()
        .requests
        .push(request("r", RequestKind::Question, detail));
    let conn = room.phone().await;
    let chat = seen(&mut room, conn).await;
    let ask = chat.state.ask.expect("a question");
    assert_eq!(
        (ask.id.as_str(), chat.state.status.as_str()),
        ("r.0", "needsYou")
    );
    room.engine.told();

    let press = |id: &str, request: &str, how: (&str, serde_json::Value)| {
        let mut press = json!({ "id": id, "chat": CHAT, "request": request });
        press[how.0] = how.1;
        asked(json!({ "answer": press }))
    };
    let two = press("p1", "r.0", ("option", json!("choice.1")));
    assert_eq!(room.press(conn, &two).await, None);
    assert!(room.engine.told().is_empty());
    // All is looked up again, and what was answered stays.
    let missed = crate::Change::Missed;
    room.engine.state().changes.push_back(missed);
    room.settle().await;
    // A second press on what was shown before doesn't answer the next one.
    let again = press("p2", "r.0", ("option", json!("choice.0")));
    assert!(room.press(conn, &again).await.is_some());
    assert_eq!(
        seen(&mut room, conn).await.state.ask.map(|ask| ask.id),
        Some("r.1".into())
    );
    let words = press("p3", "r.1", ("words", json!(["My own"])));
    assert_eq!(room.press(conn, &words).await, None);
    let told = room.engine.told();
    let [
        Request::RespondRequest {
            reply: Some(RequestReply { answers, .. }),
            ..
        },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    let answers = serde_json::to_value(answers).expect("JSON").to_string();
    assert!(
        answers.contains("Two") && answers.contains("My own"),
        "{answers}"
    );

    // The person answered it on this machine: it goes away there too.
    let mut answered = request("r", RequestKind::Question, json!({}));
    answered.status = loft_protocol::RequestStatus::Resolved;
    room.engine
        .happen(EngineEvent::RequestUpdated { request: answered });
    room.settle().await;
    let late = press("p4", "r.1", ("words", json!(["Late"])));
    assert!(room.press(conn, &late).await.is_some());
    assert_eq!(seen(&mut room, conn).await.state.ask, None);
}

/// It is typed into a hidden field there, and stands nowhere afterwards.
#[tokio::test]
async fn a_secret_goes_to_the_engine_and_nowhere_else() {
    let mut room = Room::new();
    let detail = json!({ "secret": {
        "label": "Password", "reason": "To sign in", "target": { "kind": "ephemeral_file" }, "resolved_path": "/run/x",
    } });
    room.engine
        .state()
        .requests
        .push(request("r", RequestKind::Secret, detail));
    let conn = room.phone().await;
    let ask = seen(&mut room, conn).await.state.ask.expect("a question");
    let question = ask.question.expect("what it is about");
    assert!(question.is_secret);
    assert!(question.text.contains("/run/x"), "{}", question.text);
    room.engine.told();
    let press = json!({ "id": "p1", "chat": CHAT, "request": ask.id, "words": ["hunter2"] });
    room.line(conn, json!({ "answer": press }).to_string().as_bytes())
        .await;
    room.wait(Duration::from_secs(1)).await;
    let told = room.engine.told();
    let [
        Request::SubmitSecret {
            value: Some(value), ..
        },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(value.expose(), "hunter2");
    for line in room.lines(conn) {
        assert!(!String::from_utf8_lossy(&line).contains("hunter2"));
    }
}

#[tokio::test]
async fn a_phone_sees_what_can_be_picked_and_how_much_is_left() {
    let mut room = Room::new();
    let conn = room
        .come_in(&super::room::Phone::new(aere_wire::DeviceKind::Phone))
        .await;
    room.wait(Duration::from_secs(1)).await;
    let events = room.events(conn);
    let said = |events: &[Event]| {
        let all = events
            .iter()
            .map(|event| serde_json::to_string(event).expect("JSON"));
        all.collect::<Vec<_>>().join("\n")
    };
    let words = said(&events);
    for part in [
        "Sonnet",
        "Opus",
        "review",
        "Look at the changes",
        "\"used\":0.4",
        "Max",
    ] {
        assert!(words.contains(part), "{part} in {words}");
    }
    // The same isn't said again.
    let events = room.ask(conn, &asked(json!({ "usage": {} }))).await;
    assert_eq!(events, []);
}

#[tokio::test]
async fn a_phone_sees_what_a_chat_used_as_its_agent_says_it() {
    let mut room = Room::new();
    let conn = room
        .come_in(&super::room::Phone::new(aere_wire::DeviceKind::Phone))
        .await;
    room.wait(Duration::from_secs(1)).await;
    seen(&mut room, conn).await;
    let used = |events: Vec<Event>| {
        let mut all = events.into_iter().filter_map(|event| match event {
            Event::Usage { usage } if usage.chat.is_some() => Some(usage),
            _ => None,
        });
        let last = all.next_back();
        serde_json::to_value(last).expect("JSON")
    };
    let mut ended = turn(1, TurnStatus::Completed);
    // An agent that says nothing: there is nothing to show.
    room.engine.happen(EngineEvent::TurnUpdated {
        turn: ended.clone(),
    });
    room.settle().await;
    room.wait(Duration::from_secs(1)).await;
    assert_eq!(used(room.events(conn)), json!(null));

    let mut usage = json!({
        "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_write_tokens": 0,
        "cost_usd": 0.02, "duration_ms": 1, "at_rates": true,
        "reply": { "total": 100, "cache_read": 60, "new_input": 20, "answer": 15, "thinking": 5,
            "models": [{ "name": "one\u{202e}", "total": u64::MAX }] },
        "whole": { "tokens": { "total": 400 }, "cost_usd": 0.068 },
    });
    ended.usage = serde_json::from_value(usage.clone()).expect("usage");
    room.engine.happen(EngineEvent::TurnUpdated {
        turn: ended.clone(),
    });
    room.settle().await;
    room.wait(Duration::from_secs(1)).await;
    let days = json!([{ "date": "2026-12-25", "tokens": 7 }]);
    let chat = serde_json::from_value::<aere_wire::Id>(json!(CHAT)).expect("an id");
    let mut expected = json!({
        "agent": "claude", "chat": chat, "limits": [], "days": days,
        "reply": { "total": 100, "cacheRead": 60, "newInput": 20, "answer": 15, "thinking": 5,
            "models": [{ "name": "one", "total": i64::MAX }] },
        "whole": { "total": 400 }, "atRates": "$0.07",
    });
    assert_eq!(used(room.events(conn)), expected);

    // The next turn takes nothing of it away while it runs.
    let next = turn(2, TurnStatus::Running);
    room.engine.happen(EngineEvent::TurnStarted { turn: next });
    room.settle().await;
    room.wait(Duration::from_secs(1)).await;
    assert_eq!(used(room.events(conn)), json!(null));

    // One that pays for each token.
    let mut ended = turn(2, TurnStatus::Completed);
    ended.harness = Some(loft_protocol::HarnessId("claude".into()));
    usage["at_rates"] = json!(false);
    ended.usage = serde_json::from_value(usage).expect("usage");
    room.engine.happen(EngineEvent::TurnUpdated { turn: ended });
    room.settle().await;
    room.wait(Duration::from_secs(1)).await;
    let said = expected.as_object_mut().expect("an object");
    let price = said.remove("atRates").expect("a price");
    said.insert("spent".into(), price);
    assert_eq!(used(room.events(conn)), expected);

    // Another agent went on, and says nothing: what the first one said is over.
    let mut ended = turn(3, TurnStatus::Completed);
    ended.harness = Some(loft_protocol::HarnessId("kiro".into()));
    room.engine.happen(EngineEvent::TurnUpdated { turn: ended });
    room.settle().await;
    room.wait(Duration::from_secs(1)).await;
    let nothing = json!({ "agent": "claude", "chat": chat, "limits": [], "days": days });
    assert_eq!(used(room.events(conn)), nothing);
}

#[tokio::test]
async fn one_that_comes_back_gets_only_what_it_missed() {
    let mut room = Room::new();
    room.engine.state().items = (1..=5)
        .map(|n| answer(&format!("i{n}"), n, ItemStatus::Completed, "Words"))
        .collect();
    let conn = room.phone().await;
    let mut chat = seen(&mut room, conn).await;
    room.host.closed(conn, room.now);
    let item = answer("i6", 6, ItemStatus::Completed, "Meanwhile");
    room.engine.happen(EngineEvent::ItemUpserted { item });
    room.settle().await;

    let conn = room.phone().await;
    let have = json!({ "stream": chat.stream, "revision": chat.revision });
    let again = asked(json!({ "watch": { "chat": CHAT, "have": have } }));
    let mut changes = 0;
    for event in room.ask(conn, &again).await {
        match event {
            Event::Changed { change } => {
                assert!(chat.apply(&change), "it fits");
                changes += 1;
            }
            Event::Chat { .. } => panic!("it has all the rest"),
            _ => {}
        }
    }
    assert!(changes > 0);
    let last = chat.entries.last().map(|one| one.text.as_str());
    assert_eq!((last, chat.entries.len()), (Some("Meanwhile"), 6));

    // One that lost it asks for the end of it.
    let end = asked(json!({ "watch": { "chat": CHAT, "most": 2 } }));
    let events = room.ask(conn, &end).await;
    let end = events.iter().find_map(|event| match event {
        Event::Chat { chat } => Some(chat),
        _ => None,
    });
    let end = end.expect("the chat");
    let ids: Vec<_> = end.entries.iter().map(|one| one.id).collect();
    assert_eq!((ids, end.hidden), (vec![5, 6], Some(4)));
}

#[tokio::test]
async fn a_choice_with_hidden_characters_is_shown_and_answered_as_the_agent_wrote_it() {
    let mut room = Room::new();
    let detail = json!({ "questions": [
        { "id": "a", "question": "Which\u{202e}?", "multi_select": true,
          "options": [{ "label": "Yes\u{200b}" }, { "label": "No" }] },
    ] });
    let ask = request("r", RequestKind::Question, detail);
    room.engine.state().requests.push(ask);
    let conn = room.phone().await;
    let ask = seen(&mut room, conn).await.state.ask.expect("a question");
    let question = ask.question.expect("what is asked");
    assert_eq!(question.text, "Which\u{fffd}?");
    let shown = question.options[0].label.clone();
    assert_eq!(shown, "Yes\u{fffd}");
    room.engine.told();
    let press = json!({ "id": "p", "chat": CHAT, "request": ask.id, "words": [shown, "No"] });
    let press = asked(json!({ "answer": press }));
    assert_eq!(room.press(conn, &press).await, None);
    let told = room.engine.told();
    let [Request::RespondRequest { reply, .. }] = &told[..] else {
        panic!("{told:?}");
    };
    let answers = &reply.as_ref().expect("answers").answers;
    assert_eq!(answers[0].answers, ["Yes\u{200b}", "No"]);
}

/// The iPhone app has its Stop where a turn runs and where a chat is "waiting".
/// Without it nobody there could write to such a chat, however long that takes.
#[tokio::test]
async fn an_agent_that_has_to_start_again_can_be_stopped() {
    let mut room = Room::new();
    let conn = room.phone().await;
    assert_eq!(seen(&mut room, conn).await.state.status, "resting");
    let mut thread = thread(CHAT, PROJECT);
    thread.starts_again = true;
    room.engine.happen(EngineEvent::ThreadUpdated { thread });
    room.settle().await;
    assert_eq!(seen(&mut room, conn).await.state.status, "waiting");
}

/// They said it in the message box instead of on the question. (With one question the engine takes it for the answer.)
#[tokio::test]
async fn a_message_answers_the_question_that_is_shown() {
    let mut room = Room::new();
    let options = json!([{ "label": "One" }]);
    let detail = json!({ "questions": [
        { "id": "a", "question": "Which?", "options": options, "allow_other": true },
        { "id": "b", "question": "And?", "options": options, "allow_other": true },
    ] });
    let asks = request("r", RequestKind::Question, detail);
    room.engine.state().requests.push(asks.clone());
    let conn = room.phone().await;
    room.wait(2 * SECOND).await;
    room.engine.told();
    // What the agent's reviewer held back takes no words, and stands behind the question.
    let mut held = request(
        "held",
        RequestKind::ToolApproval,
        json!({ loft_protocol::HELD: true }),
    );
    held.opened_at_ms = 0;
    room.engine.state().requests = vec![held.clone(), asks.clone()];
    for request in [held, asks] {
        room.engine.happen(EngineEvent::RequestUpdated { request });
    }
    let mut over = request("new", RequestKind::Question, json!({}));
    over.status = loft_protocol::RequestStatus::Resolved;
    room.engine
        .happen(EngineEvent::RequestUpdated { request: over });
    room.settle().await;

    assert_eq!(room.press(conn, &send("s1", "Neither")).await, None);
    assert_eq!(room.engine.told(), []);
    assert_eq!(room.press(conn, &send("s2", "/compact")).await, None);
    let told = room.engine.told();
    assert!(matches!(&told[..], [Request::Enqueue { .. }]), "{told:?}");
    // Nobody can have read the second one yet.
    assert_eq!(room.press(conn, &send("s3", "And this")).await, None);
    let told = room.engine.told();
    assert!(
        matches!(&told[..], [Request::Enqueue { answers: None, .. }]),
        "{told:?}"
    );
    room.wait(2 * SECOND).await;
    room.engine.told();
    assert_eq!(room.press(conn, &send("s4", "Both")).await, None);
    let told = room.engine.told();
    let [
        Request::RespondRequest {
            reply: Some(RequestReply { answers, .. }),
            ..
        },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    let answers = answers.iter().map(|it| (&it.id[..], &it.answers[..]));
    let words = ["Neither", "Both"].map(|words| [words.to_owned()]);
    assert_eq!(
        answers.collect::<Vec<_>>(),
        [("a", &words[0][..]), ("b", &words[1][..])]
    );
}

/// Written before anybody can have read the question, a message is about something else.
#[tokio::test]
async fn a_message_answers_only_what_was_there_to_read() {
    let mut room = Room::new();
    let detail = json!({ "questions": [
        { "id": "a", "question": "Which?", "options": [{ "label": "One" }], "allow_other": true },
    ] });
    let asks = |id: &str, at: i64| {
        let mut asks = request(id, RequestKind::Question, detail.clone());
        asks.opened_at_ms = at * 1_000;
        asks
    };
    room.engine.state().requests.push(asks("r", 1));
    let said = |room: &Room| match &room.engine.told()[..] {
        [Request::Enqueue { answers, .. }] => answers.clone().map(|asked| asked.0),
        other => panic!("{other:?}"),
    };
    // Sent again as soon as the connection is back.
    let conn = room.phone().await;
    room.engine.told();
    assert_eq!(room.press(conn, &send("s0", "Early")).await, None);
    assert_eq!(said(&room), None);
    room.wait(2 * SECOND).await;
    room.engine.told();
    assert_eq!(room.press(conn, &send("s1", "Neither")).await, None);
    assert_eq!(said(&room).as_deref(), Some("r"));

    // The question has only just come.
    let mut over = asks("r", 1);
    over.status = loft_protocol::RequestStatus::Resolved;
    let new = asks("new", room.now.unix);
    room.engine.state().requests = vec![new.clone()];
    for request in [over, new] {
        room.engine.happen(EngineEvent::RequestUpdated { request });
    }
    room.settle().await;
    room.engine.told();
    assert_eq!(room.press(conn, &send("s2", "Other")).await, None);
    assert_eq!(said(&room), None);
    room.wait(3 * SECOND).await;
    room.engine.told();
    assert_eq!(room.press(conn, &send("s3", "Both")).await, None);
    assert_eq!(said(&room).as_deref(), Some("new"));
}

/// It waited behind another press while the question came and was there for long enough.
#[tokio::test]
async fn a_message_answers_what_was_there_when_it_was_written() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.wait(2 * SECOND).await;
    room.engine.told();
    room.is_slow = true;
    for (id, text) in [("s1", "Before"), ("s2", "Behind it")] {
        room.line(conn, &aere_wire::line(&send(id, text))).await;
    }
    let detail = json!({ "questions": [
        { "id": "a", "question": "Which?", "options": [{ "label": "One" }], "allow_other": true },
    ] });
    let mut request = request("r", RequestKind::Question, detail);
    request.opened_at_ms = room.now.unix * 1_000;
    room.engine.state().requests.push(request.clone());
    room.engine.happen(EngineEvent::RequestOpened { request });
    room.wait(5 * SECOND).await;
    room.go_on().await;
    let told: Vec<_> = (room.engine.told().into_iter())
        .filter_map(|told| match told {
            Request::Enqueue { text, answers, .. } => Some((text, answers)),
            _ => None,
        })
        .collect();
    let both = ["Before", "Behind it"].map(|text| (text.to_owned(), None));
    assert_eq!(told, both);
    // One that is written now is for it.
    assert_eq!(room.press(conn, &send("s3", "One")).await, None);
    let told = room.engine.told();
    assert!(
        told.iter().any(|told| matches!(
            told,
            Request::Enqueue {
                answers: Some(_),
                ..
            }
        )),
        "{told:?}"
    );
}

fn note(ordinal: u64, folds_answer: bool) -> Item {
    let body = ItemBody::UserMessage {
        text: "[Thread update from Aere] t2 works. t1 is done.".into(),
        attachments: Vec::new(),
        from: Some(MessageFrom::Updates { folds_answer }),
    };
    item("note", ordinal, ItemStatus::Completed, body)
}

/// A phone folds what the coordinator writes to such news. When nothing more was written, the mark is taken off and it shows.
#[tokio::test]
async fn news_whose_answer_is_folded_says_so_until_it_isnt() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let mut chat = seen(&mut room, conn).await;
    for item in [
        note(1, true),
        answer("i2", 2, ItemStatus::Completed, "t1 is done."),
    ] {
        room.engine.happen(EngineEvent::ItemUpserted { item });
    }
    let marks = |chat: &Chat| -> Vec<_> {
        let entries = chat.entries.iter();
        entries.map(|entry| entry.folds_answer).collect()
    };
    let mut hears = async |room: &mut Room| {
        follow(room, conn, &mut chat).await;
        marks(&chat)
    };
    assert_eq!(hears(&mut room).await, [Some(true), None]);
    let item = note(1, false);
    room.engine.happen(EngineEvent::ItemUpserted { item });
    assert_eq!(hears(&mut room).await, [None, None]);
    assert_eq!(marks(&seen(&mut room, conn).await), [None, None]);
}

/// What a phone that has the chat open makes of what it is sent.
async fn follow(room: &mut Room, conn: u64, chat: &mut Chat) {
    room.settle().await;
    room.wait(SECOND).await;
    for event in room.events(conn) {
        match event {
            Event::Changed { change } => assert!(chat.apply(&change), "it fits"),
            Event::Chat { chat: whole } => *chat = *whole,
            _ => {}
        }
    }
}

/// The step that asks, and what is asked with it.
fn asks(detail: serde_json::Value) -> (Item, RuntimeRequest) {
    let mut step = tool("asks", 2, ToolKind::Other, json!({}));
    if let ItemBody::ToolCall { tool, .. } = &mut step.body {
        *tool = "AskUserQuestion".into();
    }
    step.status = ItemStatus::InProgress;
    let mut asked = request(REQUEST, RequestKind::Question, detail);
    asked.item_id = Some(step.id.clone());
    (step, asked)
}

fn two_questions() -> serde_json::Value {
    json!({"questions": [
        {"id": "db", "question": "Which DB?", "header": "DB", "options": []},
        {"id": "more", "question": "Any extras?", "options": []},
        {"id": "key", "question": "The key?", "header": "Key", "options": [], "secret": true},
    ]})
}

fn resolved(asked: &RuntimeRequest, how: DecisionKind, answers: &[(&str, &[&str])]) -> EngineEvent {
    let answers = answers.iter().map(|(id, words)| QuestionAnswer {
        id: (*id).into(),
        answers: words.iter().map(|word| (*word).into()).collect(),
    });
    let reply = RequestReply {
        answers: answers.collect(),
        message: None,
    };
    let request = RuntimeRequest {
        status: RequestStatus::Resolved,
        decision: Some(how),
        reply: Some(reply),
        ..asked.clone()
    };
    EngineEvent::RequestUpdated { request }
}

/// What each entry is, and a card's words.
fn entries(chat: &Chat) -> Vec<String> {
    let words = |entry: &aere_wire::Entry| match aere_wire::Card::read(entry) {
        Some(card) => {
            assert_eq!(entry.text, card.words());
            let agent = "Claude Code";
            assert!(
                matches!(card.kind, aere_wire::CardKind::Answered { agent: ref of, .. } if of == agent)
            );
            entry.text.clone()
        }
        None => entry.kind.clone(),
    };
    chat.entries.iter().map(words).collect()
}

/// The step that asked becomes a card with what the person answered, in a chat that a phone has open too. A phone ends the fold there.
#[tokio::test]
async fn an_answered_question_is_a_card() {
    use DecisionKind::*;
    type Answers = &'static [(&'static str, &'static [&'static str])];
    let one: Answers = &[("db", &["SQLite", "Postgres"]), ("key", &["hunter2"])];
    for (how, answers, words) in [
        (
            AllowOnce,
            one,
            "DB: SQLite \u{B7} Postgres\nAny extras?: Skipped\nKey: Answered (not shown)",
        ),
        (Deny, &[], "DB: Skipped\nAny extras?: Skipped\nKey: Skipped"),
    ] {
        let mut room = Room::new();
        let conn = room.phone().await;
        let mut chat = seen(&mut room, conn).await;
        let read = |id, ordinal| tool(id, ordinal, ToolKind::FileRead, json!({}));
        let (step, asked) = asks(two_questions());
        for item in [read("i1", 1), step, read("i3", 3)] {
            room.engine.happen(EngineEvent::ItemUpserted { item });
        }
        follow(&mut room, conn, &mut chat).await;
        assert_eq!(entries(&chat), ["activity"]);
        room.engine.happen(resolved(&asked, how, answers));
        follow(&mut room, conn, &mut chat).await;
        assert_eq!(entries(&chat), ["activity", words, "activity"]);
        assert_eq!(seen(&mut room, conn).await.entries, chat.entries);
        // Its agent was gone before it got that.
        let request = RuntimeRequest {
            status: RequestStatus::Resolved,
            ..asked
        };
        let taken_back = EngineEvent::RequestUpdated { request };
        room.engine.happen(taken_back);
        follow(&mut room, conn, &mut chat).await;
        assert_eq!(entries(&chat), ["activity"]);
        assert_eq!(seen(&mut room, conn).await.entries, chat.entries);
    }
}

/// A phone leaves out a message whose questions are on the card, and shows what was answered in its place.
#[tokio::test]
async fn a_message_that_asks_in_passing_is_on_the_card_meanwhile() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let mut chat = seen(&mut room, conn).await;
    let mut detail = two_questions();
    detail[loft_protocol::ASKED_IN] = json!("call_1");
    let message = answer("asks", 1, ItemStatus::Completed, "Which DB?");
    let mut asked = request(REQUEST, RequestKind::Question, detail);
    asked.item_id = Some(message.id.clone());
    room.engine
        .happen(EngineEvent::ItemUpserted { item: message });
    let expired = RuntimeRequest {
        status: RequestStatus::Expired,
        ..asked.clone()
    };
    for (event, shown, is_on_card) in [
        (
            EngineEvent::RequestOpened {
                request: asked.clone(),
            },
            "agent",
            Some(true),
        ),
        (
            resolved(&asked, DecisionKind::AllowOnce, &[("db", &["SQLite"])]),
            "DB: SQLite\nAny extras?: Skipped\nKey: Skipped",
            None,
        ),
        (
            EngineEvent::RequestUpdated { request: expired },
            "agent",
            None,
        ),
        (
            resolved(&asked, DecisionKind::DenyAndStop, &[]),
            "agent",
            None,
        ),
    ] {
        room.engine.happen(event);
        follow(&mut room, conn, &mut chat).await;
        assert_eq!(entries(&chat), [shown]);
        assert_eq!(chat.entries[0].is_on_card, is_on_card);
        assert_eq!(seen(&mut room, conn).await.entries, chat.entries);
    }
}

/// Nobody answered: the agent only says so, or its turn was over first.
#[tokio::test]
async fn a_question_that_nobody_answered_is_a_step() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let (mut step, asked) = asks(two_questions());
    step.status = ItemStatus::Completed;
    if let ItemBody::ToolCall { input, output, .. } = &mut step.body {
        *input = two_questions();
        *output = Some(r#""Which DB?"="SQLite""#.into());
    }
    room.engine.happen(EngineEvent::ItemUpserted { item: step });
    let request = RuntimeRequest {
        status: RequestStatus::Expired,
        ..asked.clone()
    };
    room.engine.happen(EngineEvent::RequestUpdated { request });
    let stopped = resolved(&asked, DecisionKind::DenyAndStop, &[]);
    room.engine.happen(stopped);
    room.settle().await;
    assert_eq!(entries(&seen(&mut room, conn).await), ["activity"]);
}
