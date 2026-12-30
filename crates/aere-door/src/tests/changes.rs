//! What an agent asks to change about its project, as a device shows and answers it, and what agents changed.

use std::time::Duration;

use aere_wire::{Ask, AskedChange, Card, CardKind, DeviceKind, Event, Id, ONLY_ON_THE_HOST};
use loft_protocol::project_change::{NewInstructions, NewModel, NewSkill, NewTool, Role};
use loft_protocol::{
    ASKED_WITH, AgentsMay, CHANGE, DecisionKind, ErrorBody, ErrorCode, Event as EngineEvent,
    ItemBody, ItemStatus, MadeChange, MessageFrom, ON_MACHINE, OnMachine, PROJECT_SETUP,
    ProjectChange, ProjectId, Request, RequestId, RequestKind, RuntimeRequest, SecretString,
    ThreadId,
};
use serde_json::{Value, json};

use super::devices::{asked, watch};
use super::fake::{CHAT, PROJECT, item, request};
use super::room::{Phone, Room};

const CARD: &str = "ab12cd34-0000-4000-8000-000000000014";
const RECORD: &str = "ab12cd34-0000-4000-8000-000000000015";
/// Nobody's: only so that it can be looked for in all that is said.
const KEY: &str = "made-up-and-no-key-4f2a";

pub(super) fn parcels() -> ProjectChange {
    ProjectChange {
        project: "App".into(),
        tool: Some(NewTool {
            name: "Parcels".into(),
            target: "npx parcels-mcp".into(),
            is_program: true,
            keys: vec!["PARCELS_KEY".into()],
        }),
        ..ProjectChange::default()
    }
}

pub(super) fn asks_for(id: &str, change: &ProjectChange) -> RuntimeRequest {
    let detail = json!({ ASKED_WITH: PROJECT_SETUP, CHANGE: change });
    RuntimeRequest {
        title: change.question(),
        options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        ..request(id, RequestKind::Question, detail)
    }
}

async fn asked_for(change: &ProjectChange, kind: DeviceKind) -> (Room, u64, Ask) {
    phone_hears(asks_for("r", change), kind).await
}

async fn phone_hears(asks: RuntimeRequest, kind: DeviceKind) -> (Room, u64, Ask) {
    let mut room = Room::new();
    room.engine.state().requests.push(asks);
    let conn = room.come_in(&Phone::new(kind)).await;
    room.wait(Duration::from_secs(1)).await;
    let ask = shown(&mut room, conn).await.expect("a question");
    room.engine.told();
    (room, conn, ask)
}

async fn shown(room: &mut Room, conn: u64) -> Option<Ask> {
    let events = room.ask(conn, &watch()).await;
    let mut chats = events.into_iter().filter_map(|event| match event {
        Event::Chat { chat } => Some(chat),
        _ => None,
    });
    chats.next().expect("the chat").state.ask
}

fn approve(id: &str, request: &str, keys: Value) -> aere_wire::Request {
    let yes = json!({ "id": id, "chat": CHAT, "request": request, "keys": keys });
    asked(json!({ "approve": yes }))
}

fn answer(id: &str, how: (&str, Value)) -> aere_wire::Request {
    let mut press = json!({ "id": id, "chat": CHAT, "request": "r" });
    press[how.0] = how.1;
    asked(json!({ "answer": press }))
}

fn change_project(id: &str, change: Value) -> aere_wire::Request {
    asked(json!({ "project": { "id": id, "_1": change } }))
}

#[tokio::test]
async fn a_device_shows_all_of_a_change_and_its_yes_is_told_with_the_keys() {
    for kind in [DeviceKind::Phone, DeviceKind::Mac] {
        let (mut room, conn, ask) = asked_for(&parcels(), kind).await;
        let options: Vec<_> = ask.options.iter().map(|it| (&*it.id, &*it.name)).collect();
        let no = ("skip", "Don\u{2019}t add");
        assert_eq!(options, [("choice.0", "Add"), no]);
        assert_eq!((ask.tool.is_cut, ask.holds_turn), (None, Some(false)));
        let question = ask.question.expect("what it is about");
        assert_eq!(question.text, "Add Parcels to App?");
        let same: AskedChange =
            serde_json::from_value(serde_json::to_value(parcels()).expect("JSON")).expect("JSON");
        assert_eq!(question.change, Some(Box::new(same)));

        // An app that knows no such card has the same buttons. Its yes isn't one.
        for (id, how) in [
            ("a", ("option", json!("choice.0"))),
            ("b", ("words", json!(["Add"]))),
        ] {
            let why = room.press(conn, &answer(id, how)).await;
            assert!(why.is_some_and(|why| why.contains("can't show all of that change")));
        }
        for (id, keys, expected) in [
            ("c", json!({}), "Paste the key for PARCELS_KEY."),
            (
                "d",
                json!({ "PARCELS_KEY": " " }),
                "Paste the key for PARCELS_KEY.",
            ),
            (
                "e",
                json!({ "PARCELS_KEY": KEY, "PATH": "/x" }),
                crate::asks::NOT_WAITING,
            ),
        ] {
            let why = room.press(conn, &approve(id, "r", keys)).await;
            assert_eq!(why.as_deref(), Some(expected));
        }
        let keys = json!({ "PARCELS_KEY": KEY });
        let why = room
            .press(conn, &approve("f", "another", keys.clone()))
            .await;
        assert_eq!(why.as_deref(), Some(crate::asks::NOT_WAITING));
        assert_eq!(room.engine.told(), []);

        assert_eq!(room.press(conn, &approve("g", "r", keys)).await, None);
        let told = room.engine.told();
        let yes = Request::AllowChange {
            thread_id: ThreadId(CHAT.into()),
            request_id: RequestId("r".into()),
            keys: [("PARCELS_KEY".to_owned(), SecretString::new(KEY))].into(),
        };
        assert_eq!(told, [yes]);
        assert!(!format!("{told:?}").contains(KEY));
        for line in room.lines(conn) {
            assert!(!String::from_utf8_lossy(&line).contains(KEY));
        }
    }
}

#[tokio::test]
async fn a_no_is_one_and_what_the_engine_says_is_heard() {
    let (mut room, conn, _) = asked_for(&parcels(), DeviceKind::Phone).await;
    let taken = "Parcels is in the project already.";
    let conflict = ErrorBody::new(ErrorCode::Conflict, taken);
    room.engine.state().refuses = Some(("AllowChange", conflict));
    let yes = |id| approve(id, "r", json!({ "PARCELS_KEY": KEY }));
    assert_eq!(room.press(conn, &yes("a")).await.as_deref(), Some(taken));
    let gone = ErrorBody::new(ErrorCode::NotFound, "request is not open");
    room.engine.state().refuses = Some(("AllowChange", gone));
    let why = room.press(conn, &yes("b")).await;
    assert_eq!(why.as_deref(), Some(crate::asks::NOT_WAITING));
    room.engine.told();
    let no = answer("c", ("option", json!("skip")));
    assert_eq!(room.press(conn, &no).await, None);
    let told = room.engine.told();
    let is_no = |it: &Request| {
        matches!(
            it,
            Request::RespondRequest {
                decision: DecisionKind::Deny,
                reply: None,
                ..
            }
        )
    };
    assert!(told.len() == 1 && is_no(&told[0]), "{told:?}");
}

/// Nobody says yes to what they don't see all of.
#[tokio::test]
async fn what_hides_in_a_change_is_seen_and_one_too_long_is_answered_here() {
    let change = ProjectChange {
        project: "App".into(),
        skill: Some(NewSkill {
            name: "notes".into(),
            summary: "Writing\u{200B} notes".into(),
            text: "Short.\u{202E}".into(),
        }),
        instructions: Some(NewInstructions {
            old: String::new(),
            new: "Be\u{E0041} kind".into(),
        }),
        models: vec![NewModel {
            role: Role::Thread,
            agent: "codex".into(),
            value: Some("gpt-6".into()),
            old: "Automatic".into(),
            new: "GPT-6".into(),
        }],
        ..ProjectChange::default()
    };
    let (_, _, ask) = asked_for(&change, DeviceKind::Phone).await;
    let shown = ask.question.and_then(|it| it.change).expect("the change");
    let skill = shown.skill.expect("a skill");
    assert_eq!(
        (&*skill.summary, &*skill.text),
        ("Writing\u{FFFD} notes", "Short.\u{FFFD}")
    );
    let instructions = shown.instructions.expect("instructions");
    assert_eq!(instructions.new, "Be\u{FFFD} kind");
    let models = shown.models.expect("models");
    assert_eq!(
        (&*models[0].role, models[0].value.as_deref()),
        ("thread", Some("gpt-6"))
    );

    let mut long = parcels();
    long.tool.as_mut().expect("a tool").target = "x".repeat(1_000_001);
    let (mut room, conn, ask) = asked_for(&long, DeviceKind::Mac).await;
    assert_eq!((ask.tool.is_cut, ask.question), (Some(true), None));
    let yes = approve("a", "r", json!({ "PARCELS_KEY": KEY }));
    let why = room.press(conn, &yes).await;
    assert!(why.is_some_and(|why| why.contains("Not all of it")));
    assert_eq!(room.engine.told(), []);
}

/// One that another version wrote down in another way.
#[tokio::test]
async fn a_change_that_cant_be_read_can_only_be_refused() {
    let mut room = Room::new();
    let mut asks = asks_for("r", &parcels());
    asks.detail[CHANGE] = json!({ "weather": "blue" });
    room.engine.state().requests.push(asks);
    let conn = room.phone().await;
    let ask = shown(&mut room, conn).await.expect("a question");
    assert_eq!((ask.tool.is_cut, ask.question), (Some(true), None));
    assert_eq!(ask.options.len(), 1);
    room.engine.told();
    let yes = approve("a", "r", json!({}));
    assert!(room.press(conn, &yes).await.is_some());
    assert_eq!(room.engine.told(), []);
    let no = answer("b", ("option", json!("skip")));
    assert_eq!(room.press(conn, &no).await, None);
}

#[tokio::test]
async fn undo_on_the_line_in_the_chat() {
    let card = |project: &str, record: Option<&str>| {
        let card = Card {
            id: CARD.parse().expect("an id"),
            kind: CardKind::ProjectChange {
                project: project.parse().expect("an id"),
                record: record.map(|id| id.parse().expect("an id")),
                words: "Parcels added to App".into(),
                state: "done".into(),
            },
        };
        ItemBody::Card {
            card: serde_json::to_value(&card).expect("JSON"),
            words: card.words(),
        }
    };
    let press = |action: &str| {
        let press = json!({ "id": "p", "chat": CHAT, "card": CARD, "action": action });
        asked(json!({ "card": press }))
    };
    let undo = Request::SetChangeUndone {
        project_id: ProjectId(PROJECT.into()),
        id: RECORD.into(),
        is_undone: true,
    };
    let other = "ab12cd34-0000-4000-8000-0000000000ff";
    for (project, record, action, expected) in [
        (PROJECT, Some(RECORD), "undo", vec![undo]),
        (PROJECT, None, "undo", vec![]),
        (PROJECT, Some(RECORD), "allowOnce", vec![]),
        (other, Some(RECORD), "undo", vec![]),
    ] {
        let mut room = Room::new();
        let conn = room.phone().await;
        let mut new = item("card", 1, ItemStatus::Completed, card(project, record));
        new.thread_id = ThreadId(CHAT.into());
        room.engine.happen(EngineEvent::ItemUpserted { item: new });
        room.settle().await;
        room.engine.told();
        room.press(conn, &press(action)).await;
        let mut told = room.engine.told();
        told.retain(|it| matches!(it, Request::SetChangeUndone { .. }));
        assert_eq!(told, expected, "{action} on {record:?} of {project}");
    }
}

/// Then agents may change nothing, and the person still gets to the rest.
#[tokio::test]
async fn a_damaged_list_of_changes_hides_no_settings() {
    let mut room = Room::new();
    room.engine.state().has_damaged_changes = true;
    let conn = room.phone().await;
    let ask = asked(json!({ "projectSettings": { "id": "s", "project": PROJECT } }));
    let events = room.ask(conn, &ask).await;
    let may = events.into_iter().filter_map(|event| match event {
        Event::ProjectSettings { settings, .. } => settings?.agents_may,
        _ => None,
    });
    assert_eq!(may.collect::<Vec<_>>(), ["never"]);
}

/// The line of a change says it already.
#[tokio::test]
async fn what_the_agent_is_told_of_a_change_isnt_in_the_chat_there() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let news = [
        ("told", "The person said yes.", Some(MessageFrom::Change)),
        ("mine", "Go on.", None),
    ];
    for (ordinal, (id, text, from)) in (5..).zip(news) {
        let body = ItemBody::UserMessage {
            text: text.into(),
            attachments: vec![],
            from,
        };
        let mut new = item(id, ordinal, ItemStatus::Completed, body);
        new.thread_id = ThreadId(CHAT.into());
        room.engine.happen(EngineEvent::ItemUpserted { item: new });
    }
    room.settle().await;
    let events = room.ask(conn, &watch()).await;
    let events = serde_json::to_string(&events).expect("JSON");
    assert!(events.contains("Go on.") && !events.contains("The person said yes."));
}

/// What agents may change, and what they did, in a project's settings. A phone's alone, as the rest of them.
#[tokio::test]
async fn a_phone_says_what_agents_may_change_and_undoes_it() {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        state.agents_may = AgentsMay::Never;
        state.agents_changes = vec![MadeChange {
            id: RECORD.into(),
            title: "Parcels, a tool".into(),
            by: "Claude Code in t3".into(),
            at_ms: 1_798_300_800_250,
            is_undone: true,
        }];
    }
    let conn = room.phone().await;
    let ask = asked(json!({ "projectSettings": { "id": "s", "project": PROJECT } }));
    let events = room.ask(conn, &ask).await;
    let mut settings = events.into_iter().filter_map(|event| match event {
        Event::ProjectSettings { settings, .. } => settings,
        _ => None,
    });
    let settings = settings.next().expect("the settings");
    assert_eq!(settings.agents_may.as_deref(), Some("never"));
    let changes = serde_json::to_value(&settings.changes).expect("JSON");
    let expected = json!([{ "id": RECORD.to_uppercase(), "title": "Parcels, a tool", "by": "Claude Code in t3",
        "date": 1_798_300_800.25, "isUndone": true }]);
    assert_eq!(changes, expected);

    let may = |id: &str, may: &str| {
        change_project(
            id,
            json!({ "agentsMay": { "project": PROJECT, "_1": may } }),
        )
    };
    assert_eq!(room.press(conn, &may("a", "alone")).await, None);
    let why = room.press(conn, &may("b", "whenever")).await;
    assert_eq!(why.as_deref(), Some(ONLY_ON_THE_HOST));
    assert_eq!(room.engine.state().did, ["agents may: alone"]);
    let set = |id: &str, is_undone: bool| {
        let change = json!({ "project": PROJECT, "change": RECORD, "isUndone": is_undone });
        change_project(id, json!({ "agentChange": change }))
    };
    room.engine.told();
    // What it still needs then is said.
    let left = "Parcels is back without its key.";
    room.engine.state().left = Some(left.into());
    let why = room.press(conn, &set("c", false)).await;
    assert_eq!(why.as_deref(), Some(left));
    assert_eq!(room.press(conn, &set("d", true)).await, None);
    let told = room.engine.told();
    let how = told.iter().filter_map(|it| match it {
        Request::SetChangeUndone { is_undone, .. } => Some(*is_undone),
        _ => None,
    });
    assert_eq!(how.collect::<Vec<_>>(), [false, true]);

    let mac = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.engine.state().did.clear();
    for change in [may("e", "alone"), set("f", true)] {
        assert!(room.press(mac, &change).await.is_some());
    }
    let is_undone = |it: &Request| matches!(it, Request::SetChangeUndone { .. });
    assert!(!room.engine.told().iter().any(is_undone));
    assert!(room.engine.state().did.is_empty());
}

/// As the Mac app says it: the phone warns before "Always allow".
#[tokio::test]
async fn a_chat_asks_to_work_on_another_machine() {
    let detail = json!({
        ON_MACHINE: OnMachine { id: "k".into(), name: "Mac mini".into() },
        "ask": "Let this chat work on Mac mini?",
        "decision_reason": "Commands there run as you, without asking.\nThe first one: npm test",
        "always": true,
        "covers": "Mac mini for every chat on this computer, until you change it in Settings",
    });
    let asks = RuntimeRequest {
        title: "Let this chat work on Mac mini?".into(),
        options: vec![
            DecisionKind::AllowOnce,
            DecisionKind::AllowSession,
            DecisionKind::Deny,
        ],
        ..request("r", RequestKind::ToolApproval, detail)
    };
    let (_, _, ask) = phone_hears(asks, DeviceKind::Phone).await;
    let options: Vec<_> = (ask.options.iter())
        .map(|it| (&*it.name, &*it.kind))
        .collect();
    let expected = [
        ("Allow in this chat", "allow_once"),
        ("Always allow", "allow_always"),
        ("Deny", "reject_once"),
    ];
    assert_eq!(options, expected);
    let said = serde_json::to_string(&ask).unwrap();
    for words in ["Let this chat work on Mac mini?", "The first one: npm test"] {
        assert!(said.contains(words), "{said}");
    }
}

/// "Works on Mac mini", and Stop Working There.
#[tokio::test]
async fn a_phone_sees_where_a_chat_works_and_stops_it() {
    let mut room = Room::new();
    let on = |id: &str, name: &str| OnMachine {
        id: id.into(),
        name: name.into(),
    };
    let its = vec![on("a+b/c=", "Mac mini"), on("d", "Studio\u{202e}\n")];
    (room.engine.state().threads[0]).on_machines = its;
    let conn = room.phone().await;
    room.wait(Duration::from_secs(1)).await;
    let events = room.ask(conn, &watch()).await;
    let chat = events.into_iter().find_map(|event| match event {
        Event::Chat { chat } => Some(chat),
        _ => None,
    });
    let machines = chat.unwrap().state.machines.expect("where it works");
    let names: Vec<_> = machines.iter().map(|on| &*on.name).collect();
    assert_eq!((names[0], names.len()), ("Mac mini", 2));
    assert!(!names[1].contains(['\n', '\u{202e}']), "{names:?}");
    assert_ne!(machines[0].id, machines[1].id);

    room.engine.told();
    let stop = |press: &str, machine: Id| {
        let stop = json!({ "id": press, "chat": CHAT, "machine": machine });
        asked(json!({ "stopWork": stop }))
    };
    assert_eq!(room.press(conn, &stop("a", machines[0].id)).await, None);
    let told = room.engine.told();
    assert!(
        matches!(&told[..], [Request::StopMachineWork { thread_id, machine }]
            if thread_id.as_str() == CHAT.to_lowercase() && machine == "a+b/c="),
        "{told:?}"
    );
    // One where it doesn't work any more.
    assert_eq!(room.press(conn, &stop("b", Id::new())).await, None);
    assert_eq!(room.engine.told(), []);
}
