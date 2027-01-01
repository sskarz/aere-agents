//! Who comes in, what they hear then, and what they may do.

use std::time::Duration;

use aere_secure::Way;
use aere_wire::{About, DeviceKind, Ending, Event, Greeting, Id, Refusal, Request as Asked};
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, Event as EngineEvent, ModelInfo, Pay, PermissionMode,
    Request, RequestKind, ThreadId, ThreadStatus, TurnStatus,
};
use serde_json::json;

use super::fake::{CHAT, CHATS, PROJECT, request, thread};
use super::room::{Phone, Room, directly};
use crate::host::{Done, Out};

const SECOND: Duration = Duration::from_secs(1);

pub fn asked(json: serde_json::Value) -> Asked {
    serde_json::from_value(json).expect("a line of a device")
}

pub fn watch() -> Asked {
    asked(json!({ "watch": { "chat": CHAT } }))
}

pub fn send(id: &str, text: &str) -> Asked {
    asked(json!({ "send": { "id": id, "project": PROJECT, "chat": CHAT, "text": text } }))
}

pub fn new_chat(id: &str, more: serde_json::Value) -> Asked {
    let mut new = json!({ "id": id, "chat": "AB12CD34-0000-4000-8000-0000000000EE", "text": "Hi" });
    for (key, value) in more.as_object().expect("an object") {
        new[key] = value.clone();
    }
    asked(json!({ "newChat": new }))
}

fn done(id: &str, problem: Option<&str>) -> Event {
    Event::Done {
        id: id.into(),
        problem: problem.map(str::to_owned),
    }
}

#[tokio::test]
async fn one_that_was_allowed_hears_what_is_here_and_comes_back_without_a_question() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    let events = room.events(conn);
    assert!(matches!(&events[0], Event::Alerts { offer } if !offer.is_possible));
    room.wait(SECOND).await;
    let events = room.events(conn);
    let Some(Event::Projects { projects }) = events.first() else {
        panic!("{events:?}");
    };
    // The one that holds the chats outside projects isn't shown.
    let names: Vec<_> = projects
        .projects
        .iter()
        .map(|one| one.name.as_str())
        .collect();
    assert_eq!(names, ["App"]);
    assert_eq!(projects.projects[0].threads.len(), 1);
    assert_eq!(projects.chats.as_ref().map(Vec::len), Some(1));
    let agents: Vec<_> = projects
        .agents
        .iter()
        .flatten()
        .map(|one| one.kind.as_str())
        .collect();
    assert_eq!(agents, ["claude", "codex"]);
    assert_eq!(projects.takes_edits, Some(true));
    assert_eq!(projects.opens_ports, None);

    room.host.closed(conn, room.now);
    let conn = room.open(Way::Ssh);
    assert_eq!(room.greet(conn, &phone).await, Ok(None));
    assert!(room.host.is_here(phone.identity.id()));
}

#[tokio::test]
async fn dont_allow_and_no_answer_let_nobody_in() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    room.host.share(true, room.now);
    let refused = |line: &Vec<u8>| match aere_wire::read::<Greeting>(line) {
        Some(Greeting::Refused { why }) => Some(why),
        _ => None,
    };

    let conn = room.open(Way::Ssh);
    let code = room
        .greet(conn, &phone)
        .await
        .expect("asked")
        .expect("digits");
    // The digits of somebody else.
    assert!(!room.host.answer(true, "000000x", room.now));
    assert!(room.host.answer(false, &code, room.now));
    room.settle().await;
    let said: Vec<_> = room.lines(conn).iter().filter_map(refused).collect();
    assert_eq!(said, [Refusal::Denied]);

    room.wait(Duration::from_secs(301)).await;
    let conn = room.open(Way::Ssh);
    room.greet(conn, &phone)
        .await
        .expect("asked")
        .expect("digits");
    room.wait(Duration::from_secs(299)).await;
    assert!(!room.ended.contains(&conn));
    room.wait(Duration::from_secs(2)).await;
    assert!(room.ended.contains(&conn));
    assert!(!room.follows());
    assert!(room.host.gate.devices().is_empty());
}

#[tokio::test]
async fn a_greeting_that_comes_to_nothing_ends() {
    let mut room = Room::new();
    room.host.share(true, room.now);
    let conn = room.open(Way::Ssh);
    room.wait(Duration::from_secs(19)).await;
    assert!(room.ended.is_empty());
    room.wait(SECOND).await;
    assert_eq!(room.ended, [conn]);
}

#[tokio::test]
async fn nobody_comes_in_while_sharing_is_off() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.events(conn);
    room.host.share(false, room.now);
    room.settle().await;
    let events = room.events(conn);
    let why = Ending::SharingOff;
    assert_eq!(events.last(), Some(&Event::Ended { why }));
    let conn = room.open(Way::Ssh);
    room.settle().await;
    assert_eq!(room.ended.last(), Some(&conn));
    // It is still one the person allowed.
    assert_eq!(room.host.gate.devices().len(), 1);
}

#[tokio::test]
async fn one_that_is_asked_about_waits_and_does_nothing_yet() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    room.host.share(true, room.now);
    let conn = room.open(Way::Ssh);
    let code = room.greet(conn, &phone).await.expect("asked");
    let code = code.expect("digits");
    room.line(conn, &aere_wire::line(&new_chat("a", json!({}))))
        .await;
    // Longer than a greeting may take.
    room.wait(Duration::from_secs(120)).await;
    assert!(room.engine.state().asked.is_empty() && room.ended.is_empty());

    assert!(room.host.answer(true, &code, room.now));
    room.settle().await;
    room.wait(SECOND).await;
    assert!(room.host.is_here(phone.identity.id()));
    assert_eq!(room.engine.told(), []);
    assert_eq!(room.engine.state().threads.len(), 2);
    room.lines(conn);
    assert_eq!(room.press(conn, &new_chat("a", json!({}))).await, None);
}

#[tokio::test]
async fn directly_somebody_new_comes_only_while_the_page_is_open() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    room.host.share(true, room.now);
    let conn = room.open(directly());
    let refused = room.greet(conn, &phone).await;
    assert_eq!(refused, Err(Refusal::NotLooking));
    assert_eq!(room.ended, [conn]);

    room.host.gate.set_looking(true);
    let conn = room.come_in_by(directly(), &phone).await;
    assert!(room.host.is_here(phone.identity.id()));
    room.host.closed(conn, room.now);
    // It is known now.
    room.host.gate.set_looking(false);
    let conn = room.open(directly());
    assert_eq!(room.greet(conn, &phone).await, Ok(None));
    assert!(room.host.is_here(phone.identity.id()));
}

#[tokio::test]
async fn a_line_that_is_somebody_elses_lets_nobody_in() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    room.host.gate.set_looking(true);
    room.is_its_line = false;
    let conn = room.come_in_by(directly(), &phone).await;
    assert_eq!(room.ended, [conn]);
    assert!(room.lines(conn).is_empty() && !room.follows());
}

#[tokio::test]
async fn a_direct_device_leaves_or_asks_again_and_one_over_ssh_cant() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    for asked in [Asked::ForgetMe {}, Asked::AskAgain {}] {
        room.line(conn, &aere_wire::line(&asked)).await;
    }
    assert!(room.ended.is_empty());
    assert_eq!(room.host.gate.devices().len(), 1);

    let direct = Phone::new(DeviceKind::Phone);
    room.host.gate.set_looking(true);
    let conn = room.come_in_by(directly(), &direct).await;
    room.line(conn, &aere_wire::line(&Asked::AskAgain {})).await;
    assert_eq!(room.ended, [conn]);
    let conn = room.open(directly());
    let code = room.greet(conn, &direct).await.expect("not refused");
    let code = code.expect("digits, though it is known");
    assert!(room.host.answer(true, &code, room.now));
    room.settle().await;
    // Over SSH this time.
    let conn = room.come_in(&direct).await;
    room.line(conn, &aere_wire::line(&Asked::ForgetMe {})).await;
    let left: Vec<_> = room.host.gate.devices().iter().map(|one| &one.id).collect();
    assert_eq!(left, [phone.identity.id()]);
    assert!(!room.host.is_here(direct.identity.id()));
}

/// A phone has nothing to open.
#[tokio::test]
async fn only_another_machine_is_opened_from_here() {
    for (kind, is_opened) in [(DeviceKind::Mac, true), (DeviceKind::Phone, false)] {
        let mut room = Room::new();
        room.host.gate.set_looking(true);
        let conn = room.come_in_by(directly(), &Phone::new(kind)).await;
        room.for_others.clear();
        let about = About {
            kind: "macMini".into(),
            route: None,
        };
        room.ask(conn, &Asked::Mutual { about }).await;
        assert_eq!(!room.for_others.is_empty(), is_opened, "{kind:?}");
    }
}

#[tokio::test]
async fn a_device_has_only_so_many_connections() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let first = room.come_in(&phone).await;
    for _ in 0..3 {
        room.come_in(&phone).await;
    }
    assert!(room.ended.is_empty());
    let another = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.come_in(&phone).await;
    assert_eq!(room.ended, [first]);
    assert!(another > first);
}

#[tokio::test]
async fn one_that_was_removed_is_sent_away_and_what_it_asked_for_last_isnt_done() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    room.engine.told();
    // Its message is being sent when it is removed, and another waits behind it.
    room.host
        .heard(conn, &aere_wire::line(&send("a", "one")), None, room.now);
    room.host
        .heard(conn, &aere_wire::line(&send("b", "two")), None, room.now);
    room.host.remove(phone.identity.id(), room.now);
    room.settle().await;
    let events = room.events(conn);
    let why = Ending::Removed;
    assert_eq!(events.last(), Some(&Event::Ended { why }));
    assert_eq!(room.ended, [conn]);
    room.line(conn, &aere_wire::line(&send("c", "three"))).await;
    assert_eq!(room.engine.told().len(), 1);

    let conn = room.open(Way::Ssh);
    assert!(
        matches!(room.greet(conn, &phone).await, Ok(Some(_))),
        "it is asked about again"
    );
}

#[tokio::test]
async fn a_press_is_done_once_however_often_it_comes() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    room.lines(conn);
    room.engine.told();
    assert_eq!(room.press(conn, &send("a", "Hi")).await, None);
    assert_eq!(room.press(conn, &send("a", "Hi")).await, None);
    // It lost its connection before it heard the answer.
    let again = room.come_in(&phone).await;
    room.wait(SECOND).await;
    room.lines(again);
    assert_eq!(room.press(again, &send("a", "Hi")).await, None);
    assert_eq!(room.engine.told().len(), 1);
    // Another one is a new message, with the same words.
    assert_eq!(room.press(again, &send("b", "Hi")).await, None);
    assert_eq!(room.engine.told().len(), 1);
}

#[tokio::test]
async fn one_that_comes_again_while_it_is_being_done_isnt_done_twice() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    room.is_slow = true;
    for _ in 0..2 {
        room.line(conn, &aere_wire::line(&send("a", "Hi"))).await;
    }
    room.go_on().await;
    assert_eq!(room.events(conn), [done("a", None)]);
    assert_eq!(room.engine.told().len(), 1);
}

/// Its first message may still wait behind others there.
#[tokio::test]
async fn a_new_chat_asked_for_again_finds_its_message_in_line() {
    let mut room = Room::new();
    let conn = room.phone().await;
    assert_eq!(room.press(conn, &new_chat("a", json!({}))).await, None);
    {
        let mut state = room.engine.state();
        let id = state.threads.last().expect("the chat").id.clone();
        state.items.clear();
        let waits = loft_protocol::QueuedMessage {
            id: 1,
            text: "Hi".into(),
            attachments: Vec::new(),
            queued_at_ms: 1,
            from: None,
            most: None,
            is_held: false,
        };
        state.queues.push((id, vec![waits]));
    }
    room.engine.told();
    assert_eq!(room.press(conn, &new_chat("b", json!({}))).await, None);
    assert_eq!(room.engine.told(), []);
}

#[tokio::test]
async fn a_message_goes_to_a_chat_of_its_project() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    for project in [
        "00000000-0000-0000-0000-000000000000",
        "ab12cd34-0000-4000-8000-0000000000ff",
    ] {
        let send = json!({ "id": project, "project": project, "chat": CHAT, "text": "Hi" });
        let why = room.press(conn, &asked(json!({ "send": send }))).await;
        assert!(why.is_some(), "{project}");
    }
    assert_eq!(room.engine.told(), []);
}

/// They are kept for as long as it takes, and for nobody else.
#[tokio::test]
async fn files_go_with_a_message_or_with_the_device() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    room.lines(conn);
    room.engine.told();
    let received = room.home.parent().expect("a folder").join("received");
    let kept = || {
        let mut folders = vec![received.clone()];
        let mut files = 0;
        while let Some(folder) = folders.pop() {
            for one in std::fs::read_dir(folder).into_iter().flatten() {
                let path = one.expect("a file").path();
                match path.is_dir() {
                    true => folders.push(path),
                    false => files += 1,
                }
            }
        }
        files
    };
    let file = |id: Id| {
        let part = json!({ "file": id, "name": "a.txt", "total": 2, "from": 0, "data": "SGk=" });
        asked(json!({ "file": { "id": "f", "_1": part } }))
    };
    let send = |id: &str, files: &[Id]| {
        let send =
            json!({ "id": id, "project": PROJECT, "chat": CHAT, "text": "Hi", "files": files });
        asked(json!({ "send": send }))
    };
    let (first, second) = (Id::new(), Id::new());
    for one in [first, second] {
        room.ask(conn, &file(one)).await;
    }
    assert_eq!(kept(), 2);
    let missing = send("a", &[first, Id::new()]);
    assert!(room.press(conn, &missing).await.is_some());
    assert_eq!(room.engine.told(), []);

    assert_eq!(room.press(conn, &send("b", &[first])).await, None);
    let told = room.engine.told();
    let [Request::Enqueue { attachments, .. }] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!((attachments.len(), kept()), (1, 1));
    room.host.remove(phone.identity.id(), room.now);
    room.settle().await;
    assert_eq!(kept(), 0);
}

/// One after the other there may be any number of them.
#[tokio::test]
async fn a_look_that_was_answered_makes_room_for_the_next() {
    let mut room = Room::new();
    let conn = room.phone().await;
    for n in 0..20 {
        let look = asked(json!({ "folders": { "id": format!("f{n}") } }));
        let events = room.ask(conn, &look).await;
        let [Event::Folders { folders, .. }] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(folders.problem, None, "{n}");
    }
}

#[tokio::test]
async fn whoever_is_in_hears_that_the_engine_ends() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.host.quit(room.now);
    room.settle().await;
    let why = Ending::Quitting;
    assert_eq!(room.events(conn), [Event::Ended { why }]);
    assert_eq!(room.ended, [conn]);
}

/// The list and a chat are on their way while something happens.
#[tokio::test]
async fn what_changes_while_all_is_looked_up_isnt_lost() {
    let mut room = Room::new();
    let mut changed = thread(CHAT, PROJECT);
    changed.title = "Another name".into();
    let event = loft_protocol::EventEnvelope {
        seq: 99,
        at_ms: 1,
        event: EngineEvent::ThreadUpdated { thread: changed },
    };
    let change = crate::Change::Event(std::sync::Arc::new(event));
    room.is_slow = true;
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.host.changed(change.clone(), room.now);
    room.go_on().await;
    room.wait(SECOND).await;
    let title = |events: &[Event]| {
        let mut titles = events.iter().filter_map(|event| match event {
            Event::Projects { projects } => Some(projects.projects[0].threads[0].title.clone()),
            _ => None,
        });
        titles.next_back()
    };
    let events = room.events(conn);
    assert_eq!(title(&events).as_deref(), Some("Another name"));

    // The same of a chat that is opened: a new answer comes behind it.
    room.is_slow = true;
    room.line(conn, &aere_wire::line(&watch())).await;
    let body = loft_protocol::ItemBody::AssistantMessage {
        text: "Meanwhile".into(),
    };
    let item = super::fake::item("i1", 1, loft_protocol::ItemStatus::Completed, body);
    let event = loft_protocol::EventEnvelope {
        seq: 100,
        at_ms: 1,
        event: EngineEvent::ItemUpserted { item },
    };
    let change = crate::Change::Event(std::sync::Arc::new(event));
    room.host.changed(change, room.now);
    room.go_on().await;
    room.wait(SECOND).await;
    let mut chat = None;
    for event in room.events(conn) {
        match event {
            Event::Chat { chat: whole } => chat = Some(whole),
            Event::Changed { change } => {
                assert!(chat.as_mut().is_some_and(|chat| chat.apply(&change)));
            }
            _ => {}
        }
    }
    let chat = chat.expect("the chat");
    let said: Vec<_> = chat.entries.iter().map(|one| one.text.as_str()).collect();
    assert_eq!(said, ["Meanwhile"]);
}

#[tokio::test]
async fn presses_are_done_in_their_order_and_stop_waits_for_none() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    for asked in [
        send("a", "one"),
        send("b", "two"),
        asked(json!({ "stop": { "id": "c", "chat": CHAT } })),
    ] {
        room.host
            .heard(conn, &aere_wire::line(&asked), None, room.now);
    }
    room.settle().await;
    let told = room.engine.told();
    let words = |request: &Request| match request {
        Request::Enqueue { text, .. } => text.clone(),
        Request::Interrupt { .. } => "stop".into(),
        other => panic!("{other:?}"),
    };
    let told: Vec<_> = told.iter().map(words).collect();
    assert_eq!(told, ["one", "stop", "two"]);
}

#[tokio::test]
async fn stop_waits_for_the_chat_that_it_is_about() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    let chat = "AB12CD34-0000-4000-8000-0000000000EE";
    for asked in [
        new_chat("a", json!({})),
        asked(json!({ "stop": { "id": "b", "chat": chat } })),
    ] {
        room.host
            .heard(conn, &aere_wire::line(&asked), None, room.now);
    }
    room.settle().await;
    let told = room.engine.told();
    assert!(
        matches!(&told[..], [Request::Enqueue { .. }, Request::Interrupt { thread_id }]
            if thread_id.as_str() == chat.to_lowercase()),
        "{told:?}"
    );
    // One that isn't there has nothing to stop.
    let nowhere = asked(json!({ "stop": { "id": "c", "chat": PROJECT } }));
    assert_eq!(room.press(conn, &nowhere).await, None);
    assert_eq!(room.engine.told(), []);
}

#[tokio::test]
async fn only_so_much_waits_for_the_engine() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    room.is_slow = true;
    for n in 0..102 {
        let send = send(&format!("p{n}"), "Hi");
        room.host
            .heard(conn, &aere_wire::line(&send), None, room.now);
    }
    for n in 0..9 {
        let look = asked(json!({ "folders": { "id": format!("f{n}") } }));
        room.host
            .heard(conn, &aere_wire::line(&look), None, room.now);
    }
    room.settle().await;
    let busy = room.events(conn);
    let [
        Event::Done {
            id,
            problem: Some(_),
        },
        Event::Folders { id: look, folders },
    ] = &busy[..]
    else {
        panic!("{busy:?}");
    };
    // One is being sent and a hundred wait.
    assert_eq!((id.as_str(), look.as_str()), ("p101", "f8"));
    assert!(folders.problem.is_some());
    room.go_on().await;
    assert_eq!(room.engine.told().len(), 101);
    assert_eq!(room.events(conn).len(), 101 + 8);
}

/// A Stop waits for nothing, and so is counted as well.
#[tokio::test]
async fn only_so_many_stops_are_done_at_once() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    room.is_slow = true;
    for n in 0..102 {
        let stop = asked(json!({ "stop": { "id": format!("s{n}"), "chat": CHAT } }));
        room.host
            .heard(conn, &aere_wire::line(&stop), None, room.now);
    }
    room.settle().await;
    let busy = room.events(conn);
    let [
        Event::Done {
            id,
            problem: Some(_),
        },
    ] = &busy[..]
    else {
        panic!("{busy:?}");
    };
    assert_eq!(id, "s101");
    room.go_on().await;
    assert_eq!(room.engine.told().len(), 101);
}

#[tokio::test]
async fn what_was_asked_for_is_done_though_the_device_left() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    room.is_slow = true;
    for asked in [send("a", "one"), send("b", "two")] {
        room.host
            .heard(conn, &aere_wire::line(&asked), None, room.now);
    }
    room.settle().await;
    room.host.closed(conn, room.now);
    room.wait(Duration::from_secs(700)).await;
    assert!(room.follows());
    room.go_on().await;
    assert_eq!(room.engine.told().len(), 2);
    assert!(!room.follows());
}

#[tokio::test]
async fn a_message_wakes_a_chat() {
    let mut room = Room::new();
    room.engine.state().threads[0].status = ThreadStatus::Archived;
    let conn = room.phone().await;
    room.engine.told();
    assert_eq!(room.press(conn, &send("a", "Go on")).await, None);
    let told = room.engine.told();
    assert!(
        matches!(
            &told[..],
            [Request::UnarchiveThread { .. }, Request::Enqueue { .. }]
        ),
        "{told:?}"
    );
}

/// After a turn that failed they wait for the person.
#[tokio::test]
async fn a_message_takes_those_along_that_waited_before_it() {
    let waits = |id: u64, text: &str| loft_protocol::QueuedMessage {
        id,
        text: text.into(),
        attachments: Vec::new(),
        queued_at_ms: 1,
        from: None,
        most: None,
        is_held: false,
    };
    let agents = |id: u64, text: &str| loft_protocol::QueuedMessage {
        from: Some(loft_protocol::MessageFrom::Coordinator),
        is_held: true,
        ..waits(id, text)
    };
    for (status, goes) in [(TurnStatus::Failed, true), (TurnStatus::Running, false)] {
        let mut room = Room::new();
        {
            let mut state = room.engine.state();
            state.is_queueing = true;
            state.turns = vec![super::fake::turn(1, status)];
            // What an agent wrote stays, or it would have the person's word.
            let queue = vec![agents(6, "Do it"), waits(7, "before")];
            state.queues.push((ThreadId(CHAT.into()), queue));
        }
        let conn = room.phone().await;
        room.engine.told();
        assert_eq!(room.press(conn, &send("a", "Go on")).await, None);
        let told = room.engine.told();
        let first = told.iter().find_map(|one| match one {
            Request::SendQueued { id, .. } => Some(*id),
            _ => None,
        });
        assert_eq!(first, goes.then_some(7), "{told:?}");
    }
}

#[tokio::test]
async fn a_phone_and_another_machine_answer_as_the_person_here_does() {
    use DecisionKind::*;
    for kind in [DeviceKind::Phone, DeviceKind::Mac] {
        let options = [
            ("allow", AllowOnce),
            ("allowSession", AllowSession),
            ("deny", Deny),
            ("denyAndStop", DenyAndStop),
        ];
        for (option, means) in options {
            let mut room = Room::new();
            // As the engine has it of an agent that wants to run something.
            let detail = json!({
                "input": { "command": "git push\nrm x\u{202e}y", "description": "Looks around" },
                "decision_reason": "It leaves\u{200b} the folder",
            });
            let ask = request("r1", RequestKind::ToolApproval, detail);
            room.engine.state().requests.push(ask);
            room.engine.state().threads[0].status = ThreadStatus::WaitingApproval;
            let conn = room.come_in(&Phone::new(kind)).await;
            room.wait(SECOND).await;
            room.lines(conn);
            let shown = room.ask(conn, &watch()).await;
            let ask = shown.iter().find_map(|event| match event {
                Event::Chat { chat } => chat.state.ask.clone(),
                _ => None,
            });
            let ask = ask.expect("a question");
            // What runs, not what the agent calls it, and nothing in it is hidden.
            assert_eq!(ask.tool.title, "git push \u{23ce} rm x\u{fffd}y");
            let why = ask.tool.detail.as_deref();
            assert_eq!(why, Some("It leaves\u{fffd} the folder"));
            let offered: Vec<_> = ask.options.iter().map(|one| one.id.as_str()).collect();
            assert_eq!(offered, options.map(|(id, _)| id));

            room.engine.told();
            let press = asked(json!({ "answer":
                { "id": "a", "chat": CHAT, "request": "r1", "option": option } }));
            let problem = room.press(conn, &press).await;
            let told = room.engine.told();
            assert_eq!(problem, None);
            let [Request::RespondRequest { decision, .. }] = &told[..] else {
                panic!("{told:?}");
            };
            assert_eq!(*decision, means);
        }
    }
}

/// Nor one that nobody knows, unless that is what new chats begin with there.
#[tokio::test]
async fn a_phone_picks_a_mode_that_may_not_ask_only_when_its_person_is_sure() {
    use PermissionMode::*;
    let pick = |value: &str, is_sure: Option<bool>| {
        let id = format!("{value}{is_sure:?}");
        let mut pick = json!({ "id": id, "chat": CHAT, "option": "mode", "value": value });
        if let Some(is_sure) = is_sure {
            pick["isSure"] = json!(is_sure);
        }
        asked(json!({ "option": pick }))
    };
    let known = [
        ("plan", None, Some("plan")),
        ("default", None, Some("default")),
        ("auto", None, Some("auto")),
    ];
    let others = [
        ("aere.full-access", Some(FullAccess), None),
        ("build", None, Some("build")),
        ("mine", None, Some("mine")),
    ];
    for (kind, usual) in [
        (DeviceKind::Phone, Some(AskAll)),
        (DeviceKind::Phone, Some(Auto)),
        (DeviceKind::Phone, Some(FullAccess)),
        (DeviceKind::Phone, None),
        (DeviceKind::Mac, Some(AskAll)),
    ] {
        let mut room = Room::new();
        room.engine.state().usual_mode = Some(usual);
        let conn = room.come_in(&Phone::new(kind)).await;
        room.wait(SECOND).await;
        room.lines(conn);
        room.engine.told();
        let is_phone = kind == DeviceKind::Phone;
        // As the agent is by itself, by settings that nobody here has read.
        let own = ("aere.own", None, None);
        let begins_so = usual.is_none();
        let known = known.into_iter().map(|one| (one, true));
        let others = others.into_iter().map(|one| (one, !is_phone));
        let all = known.chain(others).chain([(own, !is_phone || begins_so)]);
        let all = all.flat_map(|(one, may)| {
            // The third time the person was warned.
            [(None, may), (Some(false), may), (Some(true), true)]
                .map(|(is_sure, may)| (one, is_sure, may))
        });
        for ((value, level, name), is_sure, may) in all {
            let problem = room.press(conn, &pick(value, is_sure)).await;
            let never = (!may).then_some(aere_wire::ONLY_ON_THE_HOST);
            assert_eq!(problem.as_deref(), never, "{value} {usual:?} {is_sure:?}");
            let told = room.engine.told();
            match &told[..] {
                [] => assert!(!may, "{value}"),
                [Request::SetPermissionMode { mode, id, .. }] => {
                    assert!(may, "{value}");
                    assert_eq!((*mode, id.as_deref()), (level, name));
                }
                _ => panic!("{told:?}"),
            }
        }
        let gone = room
            .press(conn, &pick("bypassPermissions", Some(true)))
            .await;
        assert!(gone.is_some_and(|why| why.contains("any more")));
        assert!(room.engine.told().is_empty());
    }
}

#[tokio::test]
async fn a_phone_adds_only_folders_it_was_offered() {
    let add = |id: &str, folder: &str| {
        asked(json!({ "project": { "id": id, "_1": { "add": { "folder": folder } } } }))
    };
    let mut room = Room::new();
    std::fs::create_dir_all(room.home.join(".ssh")).expect("a folder");
    let conn = room.phone().await;
    room.engine.told();
    for (id, folder) in [
        ("a", "/etc"),
        ("b", "~/.ssh"),
        ("c", "~/code/../.ssh"),
        ("d", "/"),
        ("f", "/nowhere"),
    ] {
        assert!(
            room.press(conn, &add(id, folder)).await.is_some(),
            "{folder}"
        );
        let new = new_chat(&format!("n{id}"), json!({ "folder": folder }));
        assert!(room.press(conn, &new).await.is_some(), "{folder}");
    }
    assert_eq!(room.engine.state().projects.len(), 2);
    assert_eq!(room.press(conn, &add("e", "~/code/other")).await, None);
    let made = room.engine.state().projects[2].root_path.clone();
    // Nor does it look into others.
    let mac = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    let look = asked(json!({ "folders": { "id": "look", "path": "~/.ssh" } }));
    for (conn, is_refused) in [(conn, true), (mac, false)] {
        room.lines(conn);
        let events = room.ask(conn, &look).await;
        let [Event::Folders { folders, .. }] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(folders.problem.is_some(), is_refused, "{folders:?}");
    }
    let other = loft_config::canonicalize(room.home.join("code/other")).expect("it is there");
    assert_eq!(std::path::Path::new(&made), other);
}

#[tokio::test]
async fn a_new_chat_is_there_once_with_what_was_picked_for_it() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    let picks = json!({ "project": PROJECT, "agent": "codex",
        "setup": { "ownCopy": true, "picks": { "thought_level": "high", "model": "sonnet", "mode": "plan" } } });
    assert_eq!(room.press(conn, &new_chat("a", picks.clone())).await, None);
    let made = room.engine.state().threads.last().cloned().expect("a chat");
    assert_eq!(made.id.as_str(), "ab12cd34-0000-4000-8000-0000000000ee");
    assert_eq!(
        (made.harness.as_str(), made.project_id.as_str()),
        ("codex", PROJECT)
    );
    let told = room.engine.told();
    assert!(matches!(
        told[0],
        Request::SetThreadWorkspace { worktree: true, .. }
    ));
    assert!(matches!(told.last(), Some(Request::Enqueue { .. })));
    let at = |is: fn(&Request) -> bool| told.iter().position(is).expect("it was set");
    let model = at(|it| matches!(it, Request::SetModel { .. }));
    let effort = at(|it| matches!(it, Request::SetEffort { .. }));
    assert!(model < effort);
    at(
        |it| matches!(it, Request::SetPermissionMode { mode: None, id: Some(id), .. } if id == "plan"),
    );

    // Its answer got lost, and the device asks with a new press.
    assert_eq!(room.press(conn, &new_chat("b", picks)).await, None);
    assert!(room.engine.told().is_empty());
    let other = json!({ "text": "And this" });
    assert_eq!(room.press(conn, &new_chat("c", other)).await, None);
    assert!(
        matches!(&room.engine.told()[..], [Request::Enqueue { text, .. }] if text == "And this")
    );
}

/// The person's usual mode here may be one that never asks. A phone's chat starts with one that does.
#[tokio::test]
async fn a_new_chat_from_a_phone_asks_first() {
    use PermissionMode::*;
    for (kind, usual, picks, asks) in [
        (DeviceKind::Phone, Some(FullAccess), json!({}), true),
        (DeviceKind::Phone, Some(Auto), json!({}), false),
        (DeviceKind::Mac, Some(FullAccess), json!({}), false),
        // It says the mode it sees. A chat that begins in it isn't told.
        (
            DeviceKind::Phone,
            None,
            json!({ "mode": "aere.own" }),
            false,
        ),
    ] {
        let mut room = Room::new();
        room.engine.state().usual_mode = Some(usual);
        let conn = room.come_in(&Phone::new(kind)).await;
        room.wait(SECOND).await;
        room.lines(conn);
        room.engine.told();
        let setup = json!({ "setup": { "picks": picks } });
        assert_eq!(room.press(conn, &new_chat("a", setup)).await, None);
        let told = room.engine.told();
        let mode = told.iter().find_map(|one| match one {
            Request::SetPermissionMode { mode, .. } => Some(*mode),
            _ => None,
        });
        assert_eq!(mode, asks.then_some(Some(AskAll)), "{told:?}");
        assert!(matches!(told.last(), Some(Request::Enqueue { .. })));
    }
}

#[tokio::test]
async fn a_new_chat_that_cant_be_as_picked_isnt_left_behind() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let full = json!({ "setup": { "picks": { "mode": "aere.full-access" } } });
    let count = room.engine.state().threads.len();
    let why = room.press(conn, &new_chat("a", full)).await;
    assert_eq!(why.as_deref(), Some(aere_wire::ONLY_ON_THE_HOST));
    let gone = json!({ "setup": { "picks": { "mode": "gone" } } });
    let why = room.press(conn, &new_chat("d", gone)).await;
    assert!(why.is_some());
    assert_eq!(room.engine.state().threads.len(), count);

    let no = ErrorBody::new(ErrorCode::Harness, "Not signed in");
    room.engine.state().refuses = Some(("Enqueue", no));
    let why = room.press(conn, &new_chat("b", json!({}))).await;
    assert_eq!(why.as_deref(), Some("Not signed in"));
    assert_eq!(room.engine.state().threads.len(), count);

    let nobody = json!({ "agent": "opencode" });
    let why = room.press(conn, &new_chat("c", nobody)).await;
    assert!(why.is_some_and(|why| why.starts_with("No agent is ready")));
}

#[tokio::test]
async fn too_much_is_refused_in_words() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    let text = "x".repeat(2_000_000);
    let events = room.ask(conn, &send("a", &text)).await;
    assert_eq!(events, [done("a", Some("That message is too long."))]);
    // It isn't even said which.
    let events = room.ask(conn, &send(&"i".repeat(101), "Hi")).await;
    assert_eq!(events, []);
    assert!(room.engine.told().is_empty());
    room.line(conn, b"{\"send\":").await;
    room.line(conn, b"").await;
    room.line(conn, &[0xff, 0xfe]).await;
    room.line(conn, b"{\"somethingNew\":{}}").await;
    assert!(
        room.ended.is_empty(),
        "a line it doesn't know is passed over"
    );
}

#[tokio::test]
async fn of_many_chats_the_newest_eight_are_watched() {
    let mut room = Room::new();
    let ids: Vec<_> = (0..10)
        .map(|n| format!("ab12cd34-0000-4000-8000-0000000001{n:02}"))
        .collect();
    for id in &ids {
        room.engine.state().threads.push(thread(id, PROJECT));
    }
    let conn = room.phone().await;
    for id in &ids {
        let events = room
            .ask(conn, &asked(json!({ "watch": { "chat": id } })))
            .await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Chat { .. })),
            "{id}"
        );
    }
    for (n, id) in ids.iter().enumerate() {
        let mut thread = thread(id, PROJECT);
        thread.title = "Changed".into();
        room.engine.happen(EngineEvent::ThreadUpdated { thread });
        room.settle().await;
        room.wait(SECOND).await;
        let events = room.events(conn);
        let is_told = events
            .iter()
            .any(|event| matches!(event, Event::Changed { .. }));
        assert_eq!(is_told, n >= 2, "{n}: {events:?}");
    }
}

#[tokio::test]
async fn nothing_is_followed_once_the_last_one_was_gone_for_a_while() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.ask(conn, &watch()).await;
    assert!(room.follows());
    room.host.closed(conn, room.now);
    room.settle().await;
    room.wait(Duration::from_secs(599)).await;
    assert!(room.follows(), "it may come back");
    room.wait(SECOND).await;
    assert!(!room.follows());
    assert_eq!(room.host.deadline(), None, "nothing is on a timer");
}

#[tokio::test]
async fn changes_that_got_lost_are_looked_up() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.ask(conn, &watch()).await;
    let mut changed = thread(CHAT, PROJECT);
    changed.title = "Another name".into();
    {
        let mut state = room.engine.state();
        state.happen(EngineEvent::ThreadUpdated { thread: changed });
        state.changes.clear();
        state.changes.push_back(crate::Change::Missed);
    }
    room.settle().await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    let is_told = |event: &Event| match event {
        Event::Changed { change } => format!("{change:?}").len() > 1,
        _ => false,
    };
    assert!(events.iter().any(is_told), "{events:?}");
    let row = |event: &Event| match event {
        Event::Projects { projects } => Some(projects.projects[0].threads.clone()),
        _ => None,
    };
    let rows: Vec<_> = events.iter().filter_map(row).flatten().collect();
    assert_eq!(
        rows.iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        ["Another name"]
    );
}

#[tokio::test]
async fn a_chat_that_was_deleted_is_gone_for_those_who_watch_it() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.ask(conn, &watch()).await;
    let thread_id = ThreadId(CHAT.into());
    room.engine.happen(EngineEvent::ThreadDeleted { thread_id });
    room.settle().await;
    let chat: Id = serde_json::from_value(json!(CHAT)).expect("an id");
    assert_eq!(room.events(conn), [Event::Gone { chat }]);
    let events = room.ask(conn, &watch()).await;
    assert!(events.contains(&Event::Gone { chat }));
}

/// With its project too, and the person of the computer can take it back.
#[tokio::test]
async fn a_chat_that_comes_back_is_there_for_those_who_watch_it() {
    for is_project in [false, true] {
        let mut room = Room::new();
        let conn = room.phone().await;
        room.ask(conn, &watch()).await;
        room.events(conn);
        let thread_id = ThreadId(CHAT.into());
        let (thread, project) = {
            let state = room.engine.state();
            let mut threads = state.threads.iter();
            let thread = threads.find(|one| one.id == thread_id).cloned();
            let thread = thread.expect("the chat");
            let mut projects = state.projects.iter();
            let project = projects.find(|one| one.id == thread.project_id).cloned();
            (thread, project.expect("its project"))
        };
        room.engine.happen(if is_project {
            EngineEvent::ProjectAside {
                project_id: project.id.clone(),
            }
        } else {
            EngineEvent::ThreadAside { thread_id }
        });
        room.settle().await;
        room.wait(SECOND).await;
        let chat: Id = serde_json::from_value(json!(CHAT)).expect("an id");
        let events = room.events(conn);
        assert!(events.contains(&Event::Gone { chat }));
        let rows = |events: &[Event]| {
            let last = events.iter().rev().find_map(|event| match event {
                Event::Projects { projects } => Some(projects),
                _ => None,
            });
            let last = last.expect("the list");
            let threads = last.projects.iter().map(|one| one.threads.len());
            threads.sum::<usize>()
        };
        assert_eq!(rows(&events), 0);

        if is_project {
            room.engine.happen(EngineEvent::ProjectBack { project });
        }
        room.engine.happen(EngineEvent::ThreadBack { thread });
        room.settle().await;
        room.wait(SECOND).await;
        assert_eq!(rows(&room.events(conn)), 1);
        let events = room.ask(conn, &watch()).await;
        assert!(!events.contains(&Event::Gone { chat }), "{events:?}");
    }
}

#[tokio::test]
async fn events_are_numbered_from_one_without_a_gap() {
    let mut room = Room::new();
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.wait(SECOND).await;
    room.line(conn, &aere_wire::line(&watch())).await;
    room.line(conn, &aere_wire::line(&Asked::Ping {})).await;
    let lines = room.lines(conn);
    let numbers = lines
        .iter()
        .filter_map(|line| aere_wire::read::<aere_wire::Numbered>(line));
    let numbers: Vec<_> = numbers.map(|one| one.n).collect();
    assert_eq!(numbers, (1..=numbers.len() as i64).collect::<Vec<_>>());
}

/// Which one it would be isn't clear before the first choice has answered.
#[tokio::test]
async fn a_chat_without_a_wish_waits_for_the_usual_agent() {
    for (usual, is_there) in [("codex", true), ("opencode", false)] {
        let mut room = Room::new();
        let kind = loft_protocol::HarnessId(usual.into());
        room.engine.state().projects[0].defaults.agent = Some(kind.clone());
        room.host.share(true, room.now);
        room.is_slow = true;
        let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
        let new = json!({ "agent": null, "project": PROJECT });
        let new = aere_wire::line(&new_chat("a", new));
        room.host.heard(conn, &new, None, room.now);
        room.go_on().await;
        let threads = room.engine.state().threads.clone();
        let made = threads.iter().any(|thread| thread.harness == kind);
        assert_eq!(made, is_there);
        // Another one never does the work unasked: the person hears why.
        let said = room.events(conn).into_iter().find_map(|event| match event {
            Event::Done { problem, .. } => problem,
            _ => None,
        });
        assert_eq!(said.is_none(), is_there);
        let is_named = said.is_none_or(|said| said.starts_with("OpenCode is this project"));
        assert!(is_named);
    }
}

/// It knows the agents from last time, and what the person wrote meanwhile waits for the connection.
#[tokio::test]
async fn a_chat_asked_for_in_the_first_moment_waits_for_the_agents() {
    for (agent, is_there) in [("claude", true), ("opencode", false)] {
        let mut room = Room::new();
        room.host.share(true, room.now);
        let conn = room.open(Way::Ssh);
        let code = room.greet(conn, &Phone::new(DeviceKind::Phone)).await;
        let code = code.expect("not refused").expect("the person is asked");
        assert!(room.host.answer(true, &code, room.now));
        let chat = Id::new();
        let new = json!({ "newChat": { "id": "p1", "chat": chat, "agent": agent, "text": "Hi" } });
        // Before the host heard anything from the engine. It is opened at once, too.
        for line in [new, json!({ "watch": { "chat": chat } })] {
            let line = line.to_string();
            room.host.heard(conn, line.as_bytes(), None, room.now);
        }
        room.settle().await;
        let answers: Vec<_> = room
            .events(conn)
            .into_iter()
            .filter_map(|event| match event {
                Event::Done { problem, .. } => Some(("done", problem.is_none())),
                Event::Chat { chat: it } => Some(("shown", it.id == chat)),
                Event::Gone { chat: it } => Some(("shown", it != chat)),
                _ => None,
            })
            .collect();
        assert_eq!(
            answers,
            [("done", is_there), ("shown", is_there)],
            "{agent}"
        );
    }
}

/// It lost its connection and asks again for what it heard no answer to.
#[tokio::test]
async fn a_press_from_before_sharing_was_off_is_done_once() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    let said = |room: &Room, text: &str| {
        let state = room.engine.state();
        let is_it =
            |request: &&Request| matches!(request, Request::Enqueue { text: it, .. } if it == text);
        state.asked.iter().filter(is_it).count()
    };
    assert_eq!(room.press(conn, &send("a", "One")).await, None);
    // The second is under way when sharing ends, the third waits behind it.
    room.is_slow = true;
    room.line(conn, &aere_wire::line(&send("b", "Two"))).await;
    room.line(conn, &aere_wire::line(&send("c", "Three"))).await;
    room.host.share(false, room.now);
    room.settle().await;
    // It is back before that one is done, and asks for it again.
    let conn = room.come_in(&phone).await;
    room.line(conn, &aere_wire::line(&send("b", "Two"))).await;
    room.go_on().await;
    assert_eq!((said(&room, "Two"), said(&room, "Three")), (1, 0));
    room.wait(SECOND).await;
    room.lines(conn);
    for (id, text) in [("a", "One"), ("b", "Two"), ("c", "Three")] {
        assert_eq!(room.press(conn, &send(id, text)).await, None);
        assert_eq!(said(&room, text), 1, "{text}");
    }
}

#[tokio::test]
async fn a_press_is_waited_for_while_the_engine_cant_say_its_chats() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    room.engine.state().cant_look = 2;
    let conn = room.come_in(&phone).await;
    room.line(conn, &aere_wire::line(&send("a", "One"))).await;
    room.wait(SECOND).await;
    // An empty list would say that all chats are gone.
    let events = room.events(conn);
    let told = |events: &[Event]| {
        let is_told = |it: &Event| matches!(it, Event::Projects { .. } | Event::Done { .. });
        events.iter().filter(|it| is_told(it)).count()
    };
    assert_eq!(told(&events), 0, "{events:?}");
    let next = room.host.deadline().expect("another look");
    assert!(next <= room.now.steady + Duration::from_secs(5));
    room.wait(Duration::from_secs(5)).await;
    assert_eq!(told(&room.events(conn)), 0);
    room.wait(Duration::from_secs(5)).await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    assert!(events.contains(&done("a", None)), "{events:?}");
    let lists = events.iter().filter_map(|event| match event {
        Event::Projects { projects } => Some(projects.projects.len()),
        _ => None,
    });
    assert!(lists.eq([1]), "{events:?}");
}

#[tokio::test]
async fn an_engine_that_says_nothing_isnt_asked_for_nobody() {
    let mut room = Room::new();
    room.engine.state().cant_look = usize::MAX;
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.host.closed(conn, room.now);
    room.wait(Duration::from_secs(6)).await;
    assert!(!room.follows());
    let left = room.engine.state().cant_look;
    room.wait(Duration::from_secs(60)).await;
    assert_eq!(room.engine.state().cant_look, left);
}

/// The phone hears that it took too long, and asks again while the first try still goes on.
#[tokio::test]
async fn a_slow_first_message_goes_once() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let (go_on, is_held_up) = tokio::sync::oneshot::channel();
    room.engine.state().is_held_up = Some(is_held_up);
    let mut under_way = Vec::new();
    for id in ["a", "b"] {
        let line = aere_wire::line(&new_chat(id, json!({})));
        room.host.heard(conn, &line, None, room.now);
        for out in room.host.take_out(room.now) {
            if let Out::Start(job) = out {
                // As far as it goes now.
                let mut job = tokio::spawn(job);
                tokio::time::timeout(Duration::from_millis(50), &mut job)
                    .await
                    .ok();
                under_way.push(job);
            }
        }
        // What the host does with one that takes longer than a press may.
        let device = room.host.gate.devices()[0].id.clone();
        let took_too_long = Done::Press {
            device,
            id: id.into(),
            problem: Some("That took too long.".into()),
            fresh: None,
        };
        room.host.done(took_too_long, room.now);
    }
    assert_eq!(under_way.len(), 2);
    go_on.send(()).unwrap();
    for job in under_way {
        let Done::Press { problem, .. } = job.await.unwrap() else {
            panic!("a press");
        };
        assert_eq!(problem, None);
    }
    let state = room.engine.state();
    let sent = |request: &&Request| matches!(request, Request::Enqueue { .. });
    assert_eq!(state.asked.iter().filter(sent).count(), 1);
}

/// The chat is there. Whether it has the first message can't be known then.
#[tokio::test]
async fn a_first_message_isnt_sent_again_on_a_guess() {
    let mut room = Room::new();
    let conn = room.phone().await;
    assert_eq!(room.press(conn, &new_chat("a", json!({}))).await, None);
    {
        let mut state = room.engine.state();
        (state.cant_look, state.cant_look_at_chats) = (1, true);
        state.asked.clear();
    }
    let problem = room.press(conn, &new_chat("b", json!({}))).await;
    assert!(problem.is_some());
    assert_eq!(room.engine.told(), []);
}

/// The models a phone was last told: under which heading, by what name, and what pays for it.
fn models(events: &[Event], of_chat: bool) -> Option<Vec<[String; 4]>> {
    let options = events.iter().rev().find_map(|event| match event {
        Event::Options { options } if options.agent == "claude" => {
            (options.chat.is_some() == of_chat).then_some(options)
        }
        _ => None,
    })?;
    let model = options.options.iter().find(|it| it.kind == "model")?;
    let words = |it: &aere_wire::OptionChoice| {
        let pay = it.pay.as_ref();
        [
            it.group.clone().unwrap_or_default(),
            it.name.clone(),
            pay.map(|pay| format!("{} {}", pay.kind, pay.name))
                .unwrap_or_default(),
            pay.and_then(|pay| pay.source.clone()).unwrap_or_default(),
        ]
    };
    Some(model.choices.iter().map(words).collect())
}

#[tokio::test]
async fn a_phone_sees_what_pays_for_each_model() {
    let mut room = Room::new();
    let model = |id: &str, group: &str, pay| ModelInfo {
        id: id.into(),
        display_name: format!("{group}/{id}"),
        group: Some(group.into()),
        pay,
        ..Default::default()
    };
    room.engine.state().more_models = vec![
        model("glm", "Go", Some(Pay::named_plan("Go plan"))),
        model("k", "Router", Some(Pay::api_key().from_shell("K_API_KEY"))),
        model("kimi", "Go", Some(Pay::free())),
    ];
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.wait(SECOND).await;
    let mut events = room.events(conn);
    events.extend(room.ask(conn, &watch()).await);
    let row = |words: [&str; 4]| words.map(str::to_owned);
    let mut rows = vec![
        row(["", "Sonnet", "", ""]),
        row(["", "Opus", "", ""]),
        row(["Go", "glm", "plan Go plan", ""]),
        row(["Go", "kimi", "free Free", ""]),
        row(["Router", "k", "key API key", "From your shell"]),
    ];
    assert_eq!(models(&events, false).as_ref(), Some(&rows));
    assert_eq!(models(&events, true).as_ref(), Some(&rows));

    // One chat's own session says something else. Only that chat's models do then.
    let changed = || EngineEvent::ModelsChanged {
        harness: loft_protocol::HarnessId("claude".into()),
    };
    let pay = Pay::plan("max");
    room.engine.state().pays = [(ThreadId(CHAT.into()), pay)].into();
    room.engine.happen(changed());
    room.settle().await;
    let events = room.events(conn);
    assert_eq!(models(&events, false), None);
    for row in &mut rows {
        row[2..].clone_from_slice(&["plan Max plan".into(), String::new()]);
    }
    assert_eq!(models(&events, true).as_ref(), Some(&rows));

    // Nothing new isn't said again.
    room.engine.happen(changed());
    room.settle().await;
    let events = room.events(conn);
    assert_eq!(
        (models(&events, false), models(&events, true)),
        (None, None)
    );

    // An answer that comes late doesn't undo a newer one.
    room.is_slow = true;
    room.engine.happen(changed());
    room.settle().await;
    room.engine.happen(changed());
    room.settle().await;
    let said = |pay| [(ThreadId(CHAT.into()), pay)].into();
    room.engine.state().pays = said(Pay::plan("pro"));
    room.go_on_backwards(|engine| engine.pays = said(None))
        .await;
    let events = room.events(conn);
    for row in &mut rows {
        row[2] = "plan Pro plan".into();
    }
    assert_eq!(models(&events, true).as_ref(), Some(&rows));

    // An agent that nobody asked for its models isn't asked because of this.
    room.engine.state().asked.clear();
    room.engine.happen(EngineEvent::ModelsChanged {
        harness: loft_protocol::HarnessId("opencode".into()),
    });
    room.settle().await;
    assert!(room.engine.state().asked.is_empty());
}

/// The last list that was told.
#[track_caller]
fn list(events: Vec<Event>) -> aere_wire::Projects {
    let mut lists = events.into_iter().rev().filter_map(|event| match event {
        Event::Projects { projects } => Some(*projects),
        _ => None,
    });
    lists.next().expect("a list")
}

#[tokio::test]
async fn a_project_needs_only_a_name_and_a_phone_hears_its_icon_once() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let project = "0198f0a0-0000-7000-8000-0000000000a1";
    let add = |id: &str, name: &str| {
        let new = json!({ "folder": " ", "name": name, "icon": "stamp:moon:moss", "id": project });
        asked(json!({ "project": { "id": id, "_1": { "add": new } } }))
    };
    let nameless = room.press(conn, &add("a", " \n ")).await;
    assert_eq!(nameless.as_deref(), Some("A project needs a name."));
    let events = room.ask(conn, &add("b", "Garden")).await;
    assert!(events.contains(&done("b", None)), "{events:?}");
    let told = |all: &aere_wire::Projects| {
        let mut its = all.projects.iter();
        let one = its.find(|one| one.id.to_string().to_lowercase() == project);
        one.map(|one| (one.name.clone(), one.icon.clone(), one.folder_line.clone()))
    };
    room.wait(SECOND).await;
    let mut events = events;
    events.extend(room.events(conn));
    let line = "No folder \u{00B7} a scratch folder".to_owned();
    let icon = Some("stamp:moon:moss".to_owned());
    let all = list(events);
    assert_eq!(told(&all), Some(("Garden".into(), icon, line.clone())));

    // The next list says nothing of icons that are the same.
    let rename = |id: &str| {
        asked(
            json!({ "project": { "id": id, "_1": { "rename": { "project": project, "name": "Shed" } } } }),
        )
    };
    room.engine.told();
    assert_eq!(room.press(conn, &rename("c")).await, None);
    let mut now = room
        .engine
        .state()
        .projects
        .last()
        .cloned()
        .expect("it is there");
    now.name = "Shed".into();
    room.engine.happen(loft_protocol::Event::ProjectUpdated {
        project: now.clone(),
    });
    // (It hears it, and then says it.)
    room.wait(Duration::ZERO).await;
    room.wait(SECOND).await;
    let all = list(room.events(conn));
    assert_eq!(told(&all), Some(("Shed".into(), None, line)));

    // Put away, it is out of the list, and nothing is done in it.
    let archive =
        asked(json!({ "project": { "id": "d", "_1": { "archive": { "project": project } } } }));
    room.engine.told();
    assert_eq!(room.press(conn, &archive).await, None);
    let told_engine = room.engine.told();
    assert!(
        matches!(
            &told_engine[..],
            [Request::ArchiveProject { archived: true, .. }]
        ),
        "{told_engine:?}"
    );
    now.is_archived = true;
    room.engine
        .happen(loft_protocol::Event::ProjectUpdated { project: now });
    // (It hears it, and then says it.)
    room.wait(Duration::ZERO).await;
    room.wait(SECOND).await;
    let all = list(room.events(conn));
    assert_eq!(told(&all), None);
    assert!(room.press(conn, &rename("e")).await.is_some());
}

/// A project's picture goes to the phone, and nothing that is none: then its stamp does.
#[tokio::test]
async fn only_a_small_picture_stands_in_for_a_stamp() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let png = |size: usize| {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(size, 7);
        bytes
    };
    let mut now = room.engine.state().projects[0].clone();
    let id = now.id.to_string();
    let stamp = now.stamp.name();
    for (name, bytes, is_shown) in [
        ("small.png", png(100), true),
        ("large.png", png(100_001), false),
        ("notes.png", b"a secret".to_vec(), false),
        ("empty.png", Vec::new(), false),
    ] {
        let file = room.home.join(name);
        std::fs::write(&file, bytes).expect("written");
        now.icon = Some(file.to_string_lossy().into_owned());
        let project = now.clone();
        room.engine
            .happen(loft_protocol::Event::ProjectUpdated { project });
        // (It hears it, and then says it.)
        room.wait(Duration::ZERO).await;
        room.wait(SECOND).await;
        // (Nothing is said again that is the same.)
        let lists = room
            .events(conn)
            .into_iter()
            .filter_map(|event| match event {
                Event::Projects { projects } => Some(*projects),
                _ => None,
            });
        let mut its = lists.flat_map(|all| all.projects);
        let icon = its
            .find(|one| one.id.to_string().eq_ignore_ascii_case(&id))
            .and_then(|one| one.icon);
        match icon {
            Some(icon) if is_shown => assert!(icon.starts_with("picture\niVBOR"), "{icon}"),
            Some(icon) => assert_eq!(icon, stamp, "{name}"),
            None => assert!(name != "small.png" && name != "large.png", "{name}"),
        }
    }
}

#[tokio::test]
async fn a_chat_in_a_folder_is_outside_projects() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let new = new_chat(
        "a",
        json!({ "folder": "~/code/other", "setup": { "ownCopy": false, "picks": {} } }),
    );
    assert_eq!(room.press(conn, &new).await, None);
    let made = room.engine.state().threads.last().cloned().expect("a chat");
    assert_eq!(made.project_id.as_str(), CHATS);
    let other = loft_config::canonicalize(room.home.join("code/other")).expect("it is there");
    assert_eq!(made.folder.map(std::path::PathBuf::from), Some(other));
    assert_eq!(
        room.engine.state().projects.len(),
        2,
        "no project was made for it"
    );
    assert!(!made.workspace.is_apart(), "it was to be the files");

    // A copy, unless the person said otherwise.
    let ways = [
        json!({ "ownCopy": true, "picks": {} }),
        json!({ "picks": {} }),
    ];
    for (n, setup) in ways.into_iter().enumerate() {
        let new = new_chat(
            &format!("b{n}"),
            json!({ "chat": format!("AB12CD34-0000-4000-8000-0000000000F{n}"), "folder": "~/code/other", "setup": setup }),
        );
        assert_eq!(room.press(conn, &new).await, None);
        let made = room.engine.state().threads.last().cloned().expect("a chat");
        assert!(made.workspace.is_apart(), "{:?}", made.workspace);
    }
}

#[tokio::test]
async fn a_phone_never_gets_this_machines_ports() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let asked = Asked::Port {
        stream: 1,
        message: aere_wire::PortMessage::Open { port: 3000 },
    };
    let events = room.ask(conn, &asked).await;
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Port {
            stream: 1,
            message: aere_wire::PortMessage::Shut {
                problem: Some(aere_wire::PortProblem::Refused)
            }
        }
    )));
}
