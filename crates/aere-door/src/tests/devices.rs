//! Who comes in, what they hear then, and what they may do.

use std::time::Duration;

use aere_secure::Way;
use aere_wire::{DeviceKind, Ending, Event, Greeting, Id, Refusal, Request as Asked};
use loft_protocol::{ErrorBody, ErrorCode, Event as EngineEvent, Request, RequestKind, ThreadId};
use serde_json::json;

use super::fake::{CHAT, PROJECT, request, thread};
use super::room::{Phone, Room};

const SECOND: Duration = Duration::from_secs(1);

pub fn asked(json: serde_json::Value) -> Asked {
    serde_json::from_value(json).expect("a line of a device")
}

pub fn watch() -> Asked {
    asked(json!({ "watch": { "chat": CHAT } }))
}

fn send(id: &str, text: &str) -> Asked {
    asked(json!({ "send": { "id": id, "project": PROJECT, "chat": CHAT, "text": text } }))
}

fn new_chat(id: &str, more: serde_json::Value) -> Asked {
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
async fn a_phone_never_allows_for_good_and_another_machine_may() {
    for (kind, may) in [(DeviceKind::Phone, false), (DeviceKind::Mac, true)] {
        let mut room = Room::new();
        let ask = request(
            "r1",
            RequestKind::ToolApproval,
            json!({ "command": "git push" }),
        );
        room.engine.state().requests.push(ask);
        room.engine.state().threads[0].status = loft_protocol::ThreadStatus::WaitingApproval;
        let conn = room.come_in(&Phone::new(kind)).await;
        room.wait(SECOND).await;
        room.lines(conn);
        room.engine.told();
        let answer = |id: &str, option: &str| {
            asked(
                json!({ "answer": { "id": id, "chat": CHAT, "request": "r1", "option": option } }),
            )
        };
        let always = room.press(conn, &answer("a", "allowSession")).await;
        assert_eq!(always.is_none(), may, "{kind:?}: {always:?}");
        assert_eq!(room.engine.told().len(), usize::from(may));
        if !may {
            assert_eq!(room.press(conn, &answer("b", "allow")).await, None);
            assert_eq!(room.engine.told().len(), 1);
        }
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
    let other = std::fs::canonicalize(room.home.join("code/other")).expect("it is there");
    assert_eq!(std::path::Path::new(&made), other);
}

#[tokio::test]
async fn a_new_chat_is_there_once_with_what_was_picked_for_it() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    let picks = json!({ "project": PROJECT, "agent": "codex",
        "setup": { "ownCopy": true, "picks": { "thought_level": "high", "model": "sonnet", "mode": "read-only" } } });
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
    at(|it| matches!(it, Request::SetPermissionMode { .. }));

    // Its answer got lost, and the device asks with a new press.
    assert_eq!(room.press(conn, &new_chat("b", picks)).await, None);
    assert!(room.engine.told().is_empty());
    let other = json!({ "text": "And this" });
    assert_eq!(room.press(conn, &new_chat("c", other)).await, None);
    assert!(
        matches!(&room.engine.told()[..], [Request::Enqueue { text, .. }] if text == "And this")
    );
}

#[tokio::test]
async fn a_new_chat_that_cant_be_as_picked_isnt_left_behind() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let full = json!({ "setup": { "picks": { "mode": "full-access" } } });
    let count = room.engine.state().threads.len();
    let why = room.press(conn, &new_chat("a", full)).await;
    assert_eq!(why.as_deref(), Some(aere_wire::ONLY_ON_THE_HOST));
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
