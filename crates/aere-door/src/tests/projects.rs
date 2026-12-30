//! A project's own chat, its threads, and what the coordinator's cards do from a device.

use std::time::Duration;

use aere_inbox::{AwayLine, AwayPart, Standing};
use aere_wire::{
    Card, CardKind, Chat, Choice, DeviceKind, Entry, Event, Id, ONLY_ON_THE_HOST, PlanStep,
    Project as WireProject, Question,
};
use loft_protocol::{
    CardPress, ErrorBody, ErrorCode, Event as EngineEvent, HarnessId, ItemBody, ItemStatus,
    PermissionMode, Request, RequestKind, RuntimeRequest, Thread, ThreadId, ThreadStatus,
    TurnStatus,
};
use serde_json::{Value, json};

use super::devices::asked;
use super::fake::{
    CHAT, COORDINATOR, PROJECT, coordinator, item, numbered, project, request, thread, turn,
};
use super::room::{Phone, Room};
use crate::asks::NOT_WAITING;
use crate::jobs::CANT_DO;

const SECOND: Duration = Duration::from_secs(1);
const CARD: &str = "AB12CD34-0000-4000-8000-00000000000A";
const ASK: &str = "ab12cd34-0000-4000-8000-0000000000aa";
const OTHER: &str = "ab12cd34-0000-4000-8000-000000000004";

/// A project with a coordinator that was written to, and "t3".
fn with_coordinator() -> Room {
    let room = Room::new();
    {
        let mut state = room.engine.state();
        state.threads[0] = numbered(thread(CHAT, PROJECT), false);
        state.threads.push(coordinator(PROJECT));
    }
    room
}

/// As a phone that comes now sees it.
async fn listed(room: &mut Room) -> WireProject {
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.wait(SECOND).await;
    let mut lists = room
        .events(conn)
        .into_iter()
        .filter_map(|event| match event {
            Event::Projects { projects } => Some(projects.projects),
            _ => None,
        });
    lists.next_back().expect("a list").remove(0)
}

async fn seen(room: &mut Room, conn: u64, chat: &str) -> Chat {
    room.events(conn);
    let watch = asked(json!({ "watch": { "chat": chat } }));
    let mut events = room.ask(conn, &watch).await.into_iter();
    let chat = events.find_map(|event| match event {
        Event::Chat { chat } => Some(*chat),
        _ => None,
    });
    chat.expect("the chat")
}

/// Asked with Aere's own tool: its thread rests meanwhile.
fn question() -> RuntimeRequest {
    let detail = json!({
        "questions": [{ "id": "q", "question": "Which one?", "options": [{ "label": "A" }, { "label": "B" }] }],
        "asked_with": "ask_person",
    });
    request(ASK, RequestKind::Question, detail)
}

#[tokio::test]
async fn the_coordinator_stands_apart_from_its_threads() {
    let mut room = with_coordinator();
    let shown = listed(&mut room).await;
    let row = shown.coordinator.expect("the coordinator");
    assert_eq!((row.title.as_str(), row.label), ("Coordinator", None));
    let labels: Vec<_> = shown.threads.iter().map(|it| it.label.as_deref()).collect();
    assert_eq!((labels, shown.needs_you), (vec![Some("t3")], 0));

    // Its turns end all the time: nobody has to look at each.
    for id in [CHAT, COORDINATOR] {
        let mut ended = turn(1, TurnStatus::Completed);
        ended.id.0 = format!("turn of {id}");
        ended.thread_id = ThreadId(id.into());
        room.engine.happen(EngineEvent::TurnUpdated { turn: ended });
    }
    let shown = listed(&mut room).await;
    let row = shown.coordinator.expect("the coordinator");
    assert_eq!((row.group.as_str(), row.is_unseen), ("idle", None));
    assert_eq!(shown.threads[0].group, "review");

    // What went wrong there counts as what went wrong in a thread.
    let mut failed = coordinator(PROJECT);
    failed.status = ThreadStatus::Error;
    room.engine
        .happen(EngineEvent::ThreadUpdated { thread: failed });
    let shown = listed(&mut room).await;
    let group = shown.coordinator.map(|row| row.group);
    assert_eq!((group.as_deref(), shown.needs_you), (Some("needsYou"), 1));

    let conn = room.phone().await;
    assert!(
        seen(&mut room, conn, COORDINATOR)
            .await
            .state
            .is_coordinator
    );
    assert!(!seen(&mut room, conn, CHAT).await.state.is_coordinator);
}

/// Something of an earlier turn can change while the next one goes on.
#[tokio::test]
async fn only_the_end_of_its_last_turn_is_news() {
    let mut room = with_coordinator();
    let first = turn(1, TurnStatus::Completed);
    let mut second = turn(2, TurnStatus::Running);
    second.id.0 = "the second".into();
    let begins = EngineEvent::TurnStarted {
        turn: second.clone(),
    };
    room.engine.happen(begins);
    room.engine.happen(EngineEvent::TurnUpdated { turn: first });
    let row = listed(&mut room).await.threads.remove(0);
    assert_eq!(row.is_unseen, None);
    second.status = TurnStatus::Completed;
    room.engine
        .happen(EngineEvent::TurnUpdated { turn: second });
    let row = listed(&mut room).await.threads.remove(0);
    assert_eq!(row.is_unseen, Some(true));
}

/// The box that nobody wrote in yet is that window's own.
#[tokio::test]
async fn a_coordinator_that_was_only_opened_isnt_shown() {
    let mut room = with_coordinator();
    room.engine.state().threads[2].started_at_ms = None;
    assert_eq!(listed(&mut room).await.coordinator, None);
}

#[tokio::test]
async fn a_thread_that_is_done_says_so() {
    let mut room = with_coordinator();
    let mut done = numbered(thread(CHAT, PROJECT), true);
    // How its last turn ended doesn't matter any more.
    done.status = ThreadStatus::Error;
    room.engine.state().threads[0] = done;
    room.engine.state().turns = vec![turn(1, TurnStatus::Failed)];
    let row = listed(&mut room).await.threads.remove(0);
    assert_eq!(
        (row.group.as_str(), row.line.as_str()),
        ("resolved", "Resolved")
    );
    let conn = room.phone().await;
    let state = seen(&mut room, conn, CHAT).await.state;
    assert_eq!(
        (state.status.as_str(), state.line.as_str()),
        ("resting", "Resolved")
    );

    // It asks something all the same.
    let request = question();
    room.engine.happen(EngineEvent::RequestOpened { request });
    let shown = listed(&mut room).await;
    assert_eq!(shown.needs_you, 1);
    assert_eq!(shown.threads[0].group, "needsYou");
}

#[tokio::test]
async fn a_question_of_a_thread_that_rests_is_there_from_the_start() {
    let mut room = with_coordinator();
    room.engine.state().requests.push(question());
    let shown = listed(&mut room).await;
    assert_eq!(
        (shown.needs_you, shown.threads[0].group.as_str()),
        (1, "needsYou")
    );
    let conn = room.phone().await;
    room.engine.state().changes.push_back(crate::Change::Missed);
    room.wait(SECOND).await;
    let ask = seen(&mut room, conn, CHAT).await.state.ask;
    let ask = ask.expect("the question");
    assert_eq!(ask.holds_turn, Some(false));
    room.engine.told();
    let answer = json!({ "id": "a", "chat": CHAT, "request": ask.id, "option": "choice.1" });
    let answer = asked(json!({ "answer": answer }));
    assert_eq!(room.press(conn, &answer).await, None);
    assert!(matches!(
        &room.engine.told()[..],
        [Request::RespondRequest { .. }]
    ));

    // Answered while changes were lost.
    room.engine.state().requests.clear();
    room.engine.state().changes.push_back(crate::Change::Missed);
    room.wait(SECOND).await;
    assert_eq!(listed(&mut room).await.needs_you, 0);

    // Any other question holds the turn up.
    let mut others = question();
    others.detail["asked_with"] = Value::Null;
    room.engine
        .happen(EngineEvent::RequestOpened { request: others });
    room.settle().await;
    let ask = seen(&mut room, conn, CHAT).await.state.ask;
    assert_eq!(ask.expect("a question").holds_turn, None);
}

/// The phone says who held it back, and that nothing waits for it.
#[tokio::test]
async fn what_the_agents_reviewer_held_back_can_be_allowed_from_a_phone() {
    let mut room = with_coordinator();
    let detail = json!({
        "tool": "Shell", "input": { "command": "git push" },
        "decision_reason": "It sends your work away.", "held": { "event": {} },
    });
    let request = request(ASK, RequestKind::ToolApproval, detail);
    room.engine.state().requests.push(request);
    let conn = room.phone().await;
    let ask = seen(&mut room, conn, CHAT).await.state.ask;
    let ask = ask.expect("what was held back");
    assert_eq!((ask.is_held, ask.holds_turn), (Some(true), Some(false)));
    assert_eq!(ask.tool.title, "git push");
    let why = ask.tool.detail.expect("the reviewer's reason");
    assert!(why.contains("It sends your work away."), "{why}");
}

/// The project's own chat shows its threads' questions too: then a message there is one.
#[tokio::test]
async fn a_message_to_the_coordinator_answers_only_its_own_question() {
    let mut room = with_coordinator();
    let mut others = question();
    others.detail["questions"][0]["allow_other"] = json!(true);
    let mut own = others.clone();
    (own.id.0, own.thread_id.0) = ("own".into(), COORDINATOR.into());
    room.engine.state().requests = vec![own, others.clone()];
    let conn = room.phone().await;
    room.wait(2 * SECOND).await;
    let says = async |room: &mut Room, id: &str| {
        room.engine.told();
        let send = json!({ "id": id, "project": PROJECT, "text": "Neither" });
        let send = asked(json!({ "send": send }));
        assert_eq!(room.press(conn, &send).await, None);
        let told = room.engine.told().into_iter().find_map(|told| match told {
            Request::Enqueue { answers, .. } => Some(answers),
            _ => None,
        });
        told.expect("a message")
    };
    assert_eq!(says(&mut room, "s1").await, None);
    others.status = loft_protocol::RequestStatus::Resolved;
    room.engine
        .happen(EngineEvent::RequestUpdated { request: others });
    room.settle().await;
    let answered = says(&mut room, "s2").await;
    assert_eq!(answered.expect("its question").as_str(), "own");
}

/// It comes while everything is being looked up.
#[tokio::test]
async fn a_question_that_comes_and_goes_meanwhile_is_gone() {
    let mut room = with_coordinator();
    room.is_slow = true;
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    let request = question();
    let mut answered = request.clone();
    answered.status = loft_protocol::RequestStatus::Resolved;
    room.engine.happen(EngineEvent::RequestOpened { request });
    room.engine
        .happen(EngineEvent::RequestUpdated { request: answered });
    room.go_on().await;
    room.wait(SECOND).await;
    room.events(conn);
    assert_eq!(listed(&mut room).await.needs_you, 0);
}

/// Whichever of the two is looked at first, it isn't lost between them.
#[tokio::test]
async fn a_question_between_two_looks_is_there() {
    let mut room = with_coordinator();
    let request = question();
    room.engine.state().meanwhile = vec![EngineEvent::RequestOpened { request }];
    assert_eq!(listed(&mut room).await.needs_you, 1);
}

/// It came while its chat was looked up, and was answered while changes were lost.
#[tokio::test]
async fn a_lost_answer_doesnt_bring_its_question_back() {
    let mut room = with_coordinator();
    let conn = room.phone().await;
    room.is_slow = true;
    let watch = asked(json!({ "watch": { "chat": CHAT } }));
    room.line(conn, &aere_wire::line(&watch)).await;
    let request = question();
    room.engine.happen(EngineEvent::RequestOpened { request });
    room.settle().await;
    {
        let mut state = room.engine.state();
        state.requests.clear();
        state.changes.push_back(crate::Change::Missed);
    }
    room.settle().await;
    room.go_on().await;
    room.wait(SECOND).await;
    assert_eq!(listed(&mut room).await.needs_you, 0);
    assert_eq!(seen(&mut room, conn, CHAT).await.state.ask, None);
}

#[tokio::test]
async fn the_question_that_came_first_is_answered_first() {
    let mut room = with_coordinator();
    let mut later = question();
    (later.id.0, later.opened_at_ms) = (CARD.to_lowercase(), 2);
    room.engine.state().requests = vec![later, question()];
    let conn = room.phone().await;
    // Only the list has looked at them.
    let answer = json!({ "id": "a", "chat": CHAT, "request": ASK, "option": "choice.1" });
    room.engine.told();
    let problem = room.press(conn, &asked(json!({ "answer": answer }))).await;
    assert_eq!(problem, None);
    let told = room.engine.told();
    assert!(
        matches!(&told[..], [Request::RespondRequest { request_id, .. }] if request_id.as_str() == ASK),
        "{told:?}"
    );
}

/// Only so many that are done are listed. One that asks something is among the others.
#[tokio::test]
async fn an_old_thread_that_asks_is_listed() {
    let mut room = with_coordinator();
    {
        let mut state = room.engine.state();
        state.threads[0] = numbered(thread(CHAT, PROJECT), true);
        for n in 1..=51 {
            let id = format!("ab12cd34-0000-4000-9000-{n:012}");
            let mut done = numbered(thread(&id, PROJECT), true);
            done.created_at_ms += n;
            state.threads.push(done);
        }
        state.requests.push(question());
    }
    let shown = listed(&mut room).await;
    let ids: Vec<_> = shown.threads.iter().map(|it| it.id.to_string()).collect();
    assert_eq!((shown.needs_you, ids.len()), (1, 51));
    assert_eq!(ids[0].to_lowercase(), CHAT);
    // The newest of the others.
    assert!(ids[1].ends_with("02") && ids[50].ends_with("51"), "{ids:?}");
}

fn to_coordinator() -> aere_wire::Request {
    asked(json!({ "send": { "id": "a", "project": PROJECT, "text": "Hi" } }))
}

fn opens(request: &Request) -> bool {
    matches!(request, Request::OpenCoordinator { harness, .. } if harness.as_str() == "claude")
}

fn writes(request: &Request) -> bool {
    matches!(request, Request::Enqueue { thread_id, text, .. } if thread_id.as_str() == COORDINATOR && text == "Hi")
}

#[tokio::test]
async fn the_first_message_to_a_project_begins_its_coordinator() {
    for (kind, usual, asks_first) in [
        (DeviceKind::Phone, PermissionMode::AskAll, false),
        // A phone never begins a chat that doesn't ask.
        (DeviceKind::Phone, PermissionMode::FullAccess, true),
        (DeviceKind::Mac, PermissionMode::FullAccess, false),
    ] {
        let mut room = Room::new();
        room.engine.state().usual_mode = Some(Some(usual));
        let conn = room.come_in(&Phone::new(kind)).await;
        room.wait(SECOND).await;
        room.events(conn);
        room.engine.told();
        assert_eq!(room.press(conn, &to_coordinator()).await, None);
        let mut told = room.engine.told();
        assert!(opens(&told.remove(0)) && writes(&told.pop().expect("the message")));
        let ask = Request::SetPermissionMode {
            thread_id: ThreadId(COORDINATOR.into()),
            mode: Some(PermissionMode::AskAll),
            id: None,
            agent: Some(HarnessId("claude".into())),
        };
        let expected: Vec<_> = asks_first.then_some(ask).into_iter().collect();
        assert_eq!(told, expected, "{kind:?}, {usual:?}");
    }
}

/// As every other chat that is there: what the person picked in it stays.
#[tokio::test]
async fn one_that_was_written_to_stays_as_it_is() {
    let mut room = with_coordinator();
    room.engine.state().threads[2].permission_mode = Some(PermissionMode::FullAccess);
    let conn = room.phone().await;
    room.engine.told();
    assert_eq!(room.press(conn, &to_coordinator()).await, None);
    let told = room.engine.told();
    assert!(matches!(&told[..], [open, write] if opens(open) && writes(write)));
}

/// Opened on the computer and never written to: it is the phone that begins it.
#[tokio::test]
async fn one_that_was_only_opened_asks_first_too() {
    use PermissionMode::{AskAll, FullAccess};
    // A mode that somebody picked and nobody knows may never ask either.
    // Nor may an agent as it is by itself, unless that is the usual one here.
    for (mode, is_unsure, usual, asks_first) in [
        (Some(FullAccess), false, Some(AskAll), true),
        (Some(AskAll), true, Some(AskAll), true),
        (Some(AskAll), false, Some(FullAccess), false),
        (None, false, Some(AskAll), true),
        (None, false, None, false),
    ] {
        let mut room = with_coordinator();
        room.engine.state().usual_mode = Some(usual);
        {
            let own = &mut room.engine.state().threads[2];
            own.permission_mode = mode;
            own.mode_unsure = is_unsure;
            own.started_at_ms = None;
        }
        let conn = room.phone().await;
        room.engine.told();
        assert_eq!(room.press(conn, &to_coordinator()).await, None);
        let mut told = room.engine.told();
        assert!(opens(&told.remove(0)) && writes(&told.pop().expect("the message")));
        let is_told = matches!(
            &told[..],
            [Request::SetPermissionMode {
                mode: Some(AskAll),
                ..
            }]
        );
        assert!(is_told == asks_first && told.len() <= 1, "{told:?}");
    }
}

/// Each project has its own, with the agent it was begun with.
#[tokio::test]
async fn a_message_goes_to_the_coordinator_of_its_project() {
    let mut room = with_coordinator();
    let other = OTHER.replace("0004", "0005");
    {
        let mut state = room.engine.state();
        state.threads[2].harness = HarnessId("codex".into());
        state.projects.push(project(OTHER, "Other", "/other"));
        let mut own = coordinator(OTHER);
        own.id.0 = other;
        own.harness = HarnessId("opencode".into());
        state.threads.push(own);
    }
    let conn = room.phone().await;
    for (id, agent) in [(PROJECT, "codex"), (OTHER, "opencode")] {
        room.engine.told();
        let send = json!({ "send": { "id": id, "project": id, "text": "Hi" } });
        room.press(conn, &asked(send)).await;
        let told = room.engine.told();
        let Some(Request::OpenCoordinator {
            project_id,
            harness,
        }) = told.first()
        else {
            panic!("{told:?}");
        };
        assert_eq!((project_id.as_str(), harness.as_str()), (id, agent));
    }
}

#[tokio::test]
async fn files_go_to_a_coordinator_too() {
    let mut room = with_coordinator();
    let conn = room.phone().await;
    let file = Id::new();
    let part = json!({ "file": file, "name": "a.txt", "total": 2, "from": 0, "data": "SGk=" });
    room.ask(conn, &asked(json!({ "file": { "id": "f", "_1": part } })))
        .await;
    let send = |id: &str, files: &[Id]| {
        asked(json!({ "send": { "id": id, "project": PROJECT, "text": "Hi", "files": files } }))
    };
    room.engine.told();
    let problem = room.press(conn, &send("a", &[file, Id::new()])).await;
    assert_eq!(problem.as_deref(), Some(crate::files::NOT_THERE));
    assert_eq!(room.engine.told(), []);
    assert_eq!(room.press(conn, &send("b", &[file])).await, None);
    let told = room.engine.told();
    assert!(
        matches!(&told[..], [_, Request::Enqueue { attachments, .. }] if attachments.len() == 1),
        "{told:?}"
    );
}

#[tokio::test]
async fn what_the_coordinator_cant_be_told_is_said() {
    let mut room = Room::new();
    let conn = room.phone().await;
    for (part, code) in [
        ("OpenCoordinator", ErrorCode::Internal),
        ("SetPermissionMode", ErrorCode::Internal),
    ] {
        room.engine.state().usual_mode = Some(Some(PermissionMode::FullAccess));
        room.engine.state().refuses = Some((part, ErrorBody::new(code, "a secret place")));
        room.engine.told();
        let press = json!({ "send": { "id": part, "project": PROJECT, "text": "Hi" } });
        let problem = room.press(conn, &asked(press)).await;
        let problem = problem.expect("a problem");
        assert!(problem.contains("couldn't be started"), "{problem}");
        // Above all it isn't told in a chat that doesn't ask.
        assert!(!room.engine.told().iter().any(writes));
    }
    let nowhere = json!({ "send": { "id": "n", "project": CHAT, "text": "Hi" } });
    let problem = room.press(conn, &asked(nowhere)).await;
    assert_eq!(problem.as_deref(), Some(crate::jobs::NO_PROJECT));
}

/// The agents are still being looked for: which of them it will be isn't known.
#[tokio::test]
async fn a_message_that_begins_one_waits_for_the_agents() {
    let mut room = Room::new();
    room.is_slow = true;
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.line(conn, &aere_wire::line(&to_coordinator())).await;
    assert!(!room.engine.state().asked.iter().any(opens));
    room.go_on().await;
    room.wait(SECOND).await;
    let told = room.engine.told();
    assert_eq!(told.iter().filter(|it| opens(it)).count(), 1);
    assert_eq!(told.iter().filter(|it| writes(it)).count(), 1);
}

#[tokio::test]
async fn without_an_agent_there_is_no_coordinator() {
    let mut room = Room::new();
    room.engine.state().has_no_agents = true;
    let conn = room.phone().await;
    room.engine.told();
    let problem = room.press(conn, &to_coordinator()).await;
    assert_eq!(problem.as_deref(), Some(crate::jobs::NO_AGENT));
    assert_eq!(room.engine.told(), []);
}

fn shown(card: &Card) -> ItemBody {
    ItemBody::Card {
        card: serde_json::to_value(card).expect("JSON"),
        words: card.words(),
    }
}

fn asks(answer: Option<&str>) -> CardKind {
    CardKind::Permission {
        thread: CHAT.parse().expect("an id"),
        thread_title: "New grid".into(),
        request: ASK.to_uppercase(),
        tool: "Run: ls".into(),
        tool_kind: "execute".into(),
        offers_always: true,
        no_always: None,
        answer: answer.map(str::to_owned),
    }
}

fn asks_which(multi_select: bool) -> CardKind {
    let choices = ["A", "B"].map(|label| Choice {
        label: label.into(),
        detail: None,
    });
    let mut question = Question::new("Which one?", choices.into());
    question.multi_select = multi_select;
    CardKind::Question {
        thread: CHAT.parse().expect("an id"),
        thread_title: "New grid".into(),
        request: ASK.to_uppercase(),
        question,
        answer: None,
    }
}

fn put(room: &Room, chat: &str, ordinal: u64, body: ItemBody) {
    let mut new = item(
        &format!("card-{ordinal}"),
        ordinal,
        ItemStatus::Completed,
        body,
    );
    new.thread_id = ThreadId(chat.into());
    room.engine.happen(EngineEvent::ItemUpserted { item: new });
}

#[tokio::test]
async fn cards_are_drawn_where_a_device_knows_them() {
    let mut room = with_coordinator();
    let conn = room.phone().await;
    let id = CARD.parse().expect("an id");
    let mut card = Card {
        id,
        kind: asks(None),
    };
    put(&room, COORDINATOR, 1, shown(&card));
    // Nothing is allowed for good from there.
    if let CardKind::Permission { offers_always, .. } = &mut card.kind {
        *offers_always = false;
    }
    let part = |standing| AwayPart {
        thread: OTHER.parse().expect("an id"),
        label: "t4".into(),
        title: "Export".into(),
        phrase: None,
        standing,
    };
    let line = AwayLine::new(vec![part(Standing::Finished)], "2 h".into());
    let away = json!({ "id": CARD, "kind": { "away": line } });
    let body = |card: Value, words: &str| ItemBody::Card {
        card,
        words: words.into(),
    };
    put(&room, COORDINATOR, 2, body(away, "Finished: Export"));
    let newer = json!({ "id": CARD, "kind": { "weather": { "sky": "blue" } } });
    put(&room, COORDINATOR, 3, body(newer, "Blue sky"));
    // Its thread was deleted.
    put(&room, COORDINATOR, 4, body(Value::Null, ""));
    room.settle().await;

    let chat = seen(&mut room, conn, COORDINATOR).await;
    let kinds: Vec<_> = chat.entries.iter().map(|it| it.kind.as_str()).collect();
    assert_eq!(kinds, ["card", "card", "notice"]);
    assert_eq!(Card::read(&chat.entries[0]), Some(card));
    assert_eq!(chat.entries[1].text, "Finished: Export");
    let json = |entry: &Entry| -> Value {
        serde_json::from_str(entry.card.as_deref().expect("a card")).expect("JSON")
    };
    // As the iPhone app reads it (AwaySummary.swift).
    let part = json!({
        "thread": OTHER.to_uppercase(), "label": "t4", "title": "Export", "phrase": null, "state": "finished",
    });
    let line = json!({ "parts": [part], "away": "2 h" });
    let expected = json!({ "id": CARD, "kind": { "away": { "_0": line } } });
    assert_eq!(json(&chat.entries[1]), expected);
    assert_eq!(
        (chat.entries[2].text.as_str(), &chat.entries[2].card),
        ("Blue sky", &None)
    );

    // One that goes later goes there too.
    let mut chat = chat;
    put(&room, COORDINATOR, 1, body(Value::Null, ""));
    room.settle().await;
    room.wait(SECOND).await;
    for event in room.events(conn) {
        if let Event::Changed { change } = event {
            assert!(chat.apply(&change), "it fits");
        }
    }
    assert_eq!(chat.entries.len(), 2);
}

fn button(action: &str) -> Value {
    json!({ "action": action })
}

fn typed(words: &[&str]) -> Value {
    json!({ "words": words })
}

fn press(id: usize, chat: &str, how: Value) -> aere_wire::Request {
    let mut press = json!({ "id": format!("p{id}"), "chat": chat, "card": CARD });
    for (key, value) in how.as_object().expect("an object") {
        press[key] = value.clone();
    }
    asked(json!({ "card": press }))
}

#[tokio::test]
async fn a_press_on_a_card_is_the_persons_answer() {
    let choices = |picked: &[usize]| {
        let picked = picked.to_vec();
        Ok(CardPress::Choices { picked })
    };
    let words = |text: &str| {
        let text = text.into();
        Ok(CardPress::Words { text })
    };
    let that_way = Err("answered that way");
    let right_now = Err("right now");
    let (one, several) = (asks_which(false), asks_which(true));
    let cases = [
        (asks(None), button("allowOnce"), Ok(CardPress::AllowOnce)),
        (asks(None), button("deny"), Ok(CardPress::Deny)),
        // For good only here.
        (asks(None), button("allowAlways"), that_way.clone()),
        (asks(None), button("choice.0"), that_way.clone()),
        (asks(None), typed(&["yes"]), that_way),
        (
            asks(Some("Denied")),
            button("allowOnce"),
            Err("already answered"),
        ),
        (one.clone(), button("choice.1"), choices(&[1])),
        (one.clone(), button("skip"), Ok(CardPress::Skip)),
        (one.clone(), typed(&["Neither"]), words("Neither")),
        (one.clone(), typed(&["B"]), choices(&[1])),
        (several.clone(), typed(&["B", "A"]), choices(&[1, 0])),
        (several, typed(&["B", "And C"]), words("B, And C")),
        (one.clone(), button("allowOnce"), right_now.clone()),
        (one.clone(), button("choice.x"), right_now.clone()),
        (one, typed(&[]), right_now),
    ];
    for (n, (kind, how, expected)) in cases.into_iter().enumerate() {
        let mut room = with_coordinator();
        let id = CARD.parse().expect("an id");
        put(&room, COORDINATOR, 1, shown(&Card { id, kind }));
        let conn = room.come_in(&Phone::new(DeviceKind::Mac)).await;
        room.wait(SECOND).await;
        room.events(conn);
        room.engine.told();
        let problem = room.press(conn, &press(n, COORDINATOR, how)).await;
        let told = room.engine.told();
        match expected {
            Ok(press) => {
                let expected = Request::PressCard {
                    project_id: loft_protocol::ProjectId(PROJECT.into()),
                    thread_id: ThreadId(CHAT.into()),
                    request_id: loft_protocol::RequestId(ASK.into()),
                    press,
                };
                assert_eq!((problem, told), (None, vec![expected]), "case {n}");
            }
            Err(why) => {
                let problem = problem.expect("a problem");
                assert!(problem.contains(why), "case {n}: {problem}");
                assert_eq!(told, [], "case {n}");
            }
        }
    }
}

#[tokio::test]
async fn a_card_that_cant_be_pressed_does_nothing() {
    let mut room = with_coordinator();
    let id = CARD.parse().expect("an id");
    let card = shown(&Card {
        id,
        kind: asks(None),
    });
    put(&room, COORDINATOR, 1, card.clone());
    let conn = room.phone().await;
    room.engine.told();
    let always = press(1, COORDINATOR, button("allowAlways"));
    let problem = room.press(conn, &always).await;
    assert_eq!(problem.as_deref(), Some(ONLY_ON_THE_HOST));

    // The engine doesn't take it.
    use loft_protocol::RequestStatus::{Open, Resolved};
    for (n, code, status, why) in [
        // The card doesn't show all of it.
        (2, ErrorCode::Conflict, Open, "answer it there"),
        // It was answered meanwhile.
        (12, ErrorCode::Conflict, Resolved, NOT_WAITING),
        (13, ErrorCode::NotFound, Open, "answer it there"),
    ] {
        let mut waiting = request(ASK, RequestKind::ToolApproval, Value::Null);
        waiting.status = status;
        room.engine.state().requests = vec![waiting];
        let no = ErrorBody::new(code, "a secret place");
        room.engine.state().refuses = Some(("PressCard", no));
        let yes = press(n, COORDINATOR, button("allowOnce"));
        let problem = room.press(conn, &yes).await.expect("a problem");
        assert!(problem.contains(why), "{problem}");
    }
    // One of several questions, which the thread itself doesn't know by that name.
    room.engine.state().requests = Vec::new();
    let no = ErrorBody::new(ErrorCode::Conflict, "a secret place");
    room.engine.state().refuses = Some(("PressCard", no));
    let yes = press(14, COORDINATOR, button("allowOnce"));
    let problem = room.press(conn, &yes).await.expect("a problem");
    assert!(problem.contains("answer it there"), "{problem}");
    room.engine.told();

    // The same card in a thread's own chat is no coordinator's.
    put(&room, CHAT, 2, card);
    let there = press(3, CHAT, button("allowOnce"));
    assert!(room.press(conn, &there).await.is_some());
    // One that is only looked at.
    let kind = CardKind::ReportedBack { at: 1.0 };
    put(&room, COORDINATOR, 1, shown(&Card { id, kind }));
    let look = press(4, COORDINATOR, button("deny"));
    assert_eq!(room.press(conn, &look).await, None);
    assert_eq!(room.engine.told(), []);
}

#[tokio::test]
async fn a_plan_is_started_from_its_card() {
    let mut room = with_coordinator();
    let id = CARD.parse().expect("an id");
    let step = |title: &str| PlanStep {
        agent: "codex".into(),
        title: title.into(),
        task: "Look at it.".into(),
        started: None,
    };
    let items = vec![step("One"), step("Two")];
    let card = shown(&Card {
        id,
        kind: CardKind::Plan { items },
    });
    put(&room, COORDINATOR, 1, card.clone());
    let conn = room.phone().await;
    room.engine.told();
    for (n, action, step) in [(1, "startAll", None), (2, "start.1", Some(1))] {
        let start = press(n, COORDINATOR, button(action));
        assert_eq!(room.press(conn, &start).await, None);
        let expected = Request::StartPlanned {
            project_id: loft_protocol::ProjectId(PROJECT.into()),
            card: loft_protocol::ItemId(CARD.to_lowercase()),
            step,
        };
        assert_eq!(room.engine.told(), [expected]);
    }
    for (n, how) in [
        button("allowOnce"),
        button("deny"),
        button("choice.0"),
        typed(&["start.0"]),
    ]
    .into_iter()
    .enumerate()
    {
        let problem = room.press(conn, &press(10 + n, COORDINATOR, how)).await;
        assert_eq!(problem.as_deref(), Some(CANT_DO));
    }
    // Of a thread's own chat there is no plan.
    put(&room, CHAT, 2, card);
    let there = press(20, CHAT, button("startAll"));
    assert_eq!(room.press(conn, &there).await.as_deref(), Some(CANT_DO));
    assert_eq!(room.engine.told(), []);

    for (n, code, words) in [
        (30, ErrorCode::Conflict, "That is started already."),
        (31, ErrorCode::Unsupported, "That is started already."),
        (32, ErrorCode::Internal, CANT_DO),
    ] {
        let no = ErrorBody::new(code, "That is started already.");
        room.engine.state().refuses = Some(("StartPlanned", no));
        let start = press(n, COORDINATOR, button("start.0"));
        assert_eq!(room.press(conn, &start).await.as_deref(), Some(words));
    }
}

#[tokio::test]
async fn a_thread_at_work_says_what_it_is_at() {
    let mut room = with_coordinator();
    let mut line = async |status, text: &str| {
        let mut thread = numbered(thread(CHAT, PROJECT), false);
        thread.status = status;
        thread.doing = Some(loft_protocol::Doing {
            text: text.into(),
            since_ms: 1,
        });
        room.engine.happen(EngineEvent::ThreadUpdated { thread });
        listed(&mut room).await.threads.remove(0).line
    };
    let words = line(ThreadStatus::Running, "Reading\nthe tests").await;
    assert_eq!(words, "Reading the tests");
    assert_eq!(line(ThreadStatus::Running, "").await, "Working\u{2026}");
    let long = line(ThreadStatus::Running, &"a".repeat(500)).await;
    assert!(long.chars().count() <= 161, "{long}");
    // Once it rests that isn't so any more.
    assert_ne!(line(ThreadStatus::Idle, "Reading").await, "Reading");
}

fn edit(id: &str, chat: &str, edit: &str) -> aere_wire::Request {
    asked(json!({ "edit": { "id": id, "chat": chat, "_2": { edit: {} } } }))
}

#[tokio::test]
async fn threads_are_resolved_and_the_coordinator_stays() {
    let resolved = |resolved| Request::SetThreadResolved {
        thread_id: ThreadId(CHAT.into()),
        resolved,
    };
    let back = Request::UnarchiveThread {
        thread_id: ThreadId(CHAT.into()),
    };
    let one = |is_done, status| Thread {
        status,
        ..numbered(thread(CHAT, PROJECT), is_done)
    };
    use ThreadStatus::{Archived, Idle};
    for (now, what, expected) in [
        (one(false, Idle), "resolve", vec![resolved(true)]),
        (one(true, Idle), "resolve", vec![]),
        (one(false, Archived), "resolve", vec![]),
        (one(false, Idle), "reopen", vec![]),
        (one(true, Idle), "reopen", vec![resolved(false)]),
        (one(false, Archived), "reopen", vec![back.clone()]),
        (one(true, Archived), "reopen", vec![back, resolved(false)]),
    ] {
        let mut room = with_coordinator();
        room.engine.state().threads[0] = now;
        let conn = room.phone().await;
        room.engine.told();
        assert_eq!(room.press(conn, &edit("a", CHAT, what)).await, None);
        assert_eq!(room.engine.told(), expected, "{what}");
        let edits = ["resolve", "reopen", "close", "delete", "rename"];
        for (n, what) in edits.iter().enumerate() {
            let mut own =
                json!({ "id": format!("c{n}"), "chat": COORDINATOR, "_2": { *what: {} } });
            if *what == "rename" {
                own["_2"] = json!({ "rename": { "_0": "Mine" } });
            }
            let own = asked(json!({ "edit": own }));
            let problem = room.press(conn, &own).await.expect("a problem");
            assert!(problem.contains("goes with its project"), "{problem}");
        }
        assert_eq!(room.engine.told(), []);
    }

    // What to do about it depends on why it can't be.
    use ThreadStatus::{Error, Running};
    for (status, in_line, why) in [
        (Running, 1, "still working"),
        (Idle, 1, "message still waits there"),
        (Error, 1, "message still waits there"),
        // It is being looked up which agent goes on.
        (Idle, 0, "still working"),
    ] {
        let mut room = with_coordinator();
        room.engine.state().threads[0] = one(false, status);
        let waits = json!({ "id": 7, "text": "Then paint it", "queued_at_ms": 1 });
        let queue = vec![serde_json::from_value(waits).expect("a message"); in_line];
        room.engine.state().queues = vec![(ThreadId(CHAT.into()), queue)];
        let conn = room.phone().await;
        let at_work = ErrorBody::new(ErrorCode::Conflict, "the thread is still at work");
        room.engine.state().refuses = Some(("SetThreadResolved", at_work));
        let problem = room.press(conn, &edit("a", CHAT, "resolve")).await;
        let problem = problem.expect("a problem");
        assert!(problem.contains(why), "{status:?}: {problem}");
    }
}

/// A chat that is watched for long keeps more than the engine tells somebody new.
#[tokio::test]
async fn a_card_far_up_in_a_watched_chat_is_still_pressed() {
    let mut room = with_coordinator();
    let id = CARD.parse().expect("an id");
    let kind = asks(None);
    put(&room, COORDINATOR, 1, shown(&Card { id, kind }));
    let conn = room.phone().await;
    seen(&mut room, conn, COORDINATOR).await;
    room.engine.state().items.clear();
    room.engine.told();
    let yes = press(1, COORDINATOR, button("allowOnce"));
    assert_eq!(room.press(conn, &yes).await, None);
    assert!(matches!(
        &room.engine.told()[..],
        [Request::PressCard { .. }]
    ));
}

#[tokio::test]
async fn a_project_is_muted_from_a_phone_and_the_phone_hears_it() {
    let mut room = with_coordinator();
    let conn = room.phone().await;
    let mute = |id: &str, project: &str, is_muted: bool| {
        asked(json!({ "project": { "id": id, "_1": {
            "mute": { "project": project, "_1": is_muted } } } }))
    };
    for (id, is_muted) in [("a", true), ("b", false)] {
        room.engine.told();
        assert_eq!(room.press(conn, &mute(id, PROJECT, is_muted)).await, None);
        let project_id = loft_protocol::ProjectId(PROJECT.into());
        let asked = Request::MuteProject {
            project_id,
            is_muted,
        };
        assert_eq!(room.engine.told(), [asked]);
        let mut project = room.engine.state().projects[0].clone();
        project.is_muted = is_muted;
        room.engine.happen(EngineEvent::ProjectUpdated { project });
        let shown = listed(&mut room).await.is_muted;
        assert_eq!(shown, is_muted.then_some(true));
    }
    let gone = mute("c", "0198f0a0-0000-7000-8000-0000000000ff", true);
    assert!(room.press(conn, &gone).await.is_some());
}
