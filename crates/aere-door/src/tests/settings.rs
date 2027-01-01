//! What a phone shows and changes of how agents work here: how new chats begin, another agent for a chat, a project's own words and models,
//! and the person's own keys, which only come in.

use std::time::Duration;

use aere_wire::{
    AgentSetting, AgentSettings, DeviceKind, Event, KeyAnswer, Numbered, ONLY_ON_THE_HOST,
    PickOption, ProjectSettings, Projects,
};
use loft_protocol::{
    AccountState, ErrorBody, ErrorCode, HarnessId, KeyCheck, KeyService, LocalServer,
    PermissionMode, Request, RequestKind, ServiceKey, ThreadId, ThreadStatus,
};
use serde_json::{Value, json};

use super::devices::{asked, new_chat};
use super::fake::{CHAT, PLAIN, PROJECT, coordinator, request};
use super::room::{Phone, Room};
use crate::engine::{Change, NotKept, UsualChange};

const SECOND: Duration = Duration::from_secs(1);
const NEW: &str = "ab12cd34-0000-4000-8000-0000000000ee";

fn follow(on: bool) -> aere_wire::Request {
    asked(json!({ "settings": { "_0": on } }))
}

fn usual(id: &str, option: &str, value: Option<&str>, is_sure: bool) -> aere_wire::Request {
    let mut change = json!({ "agent": "claude", "option": option });
    if let Some(value) = value {
        change["value"] = json!(value);
    }
    if is_sure {
        change["isSure"] = json!(true);
    }
    asked(json!({ "changeSetting": { "id": id, "_1": { "usual": change } } }))
}

fn change_key(id: &str, change: Value) -> aere_wire::Request {
    asked(json!({ "changeKey": { "id": id, "_1": change } }))
}

fn change_project(id: &str, change: Value) -> aere_wire::Request {
    asked(json!({ "project": { "id": id, "_1": change } }))
}

fn go_on(id: &str, chat: Option<&str>, next: Value) -> aere_wire::Request {
    let mut send = json!({ "id": id, "project": PROJECT, "text": "Go on", "next": next });
    if let Some(chat) = chat {
        send["chat"] = json!(chat);
    }
    asked(json!({ "send": send }))
}

fn settings_in(events: &[Event]) -> Vec<AgentSettings> {
    let settings = events.iter().filter_map(|event| match event {
        Event::Settings { settings } => Some(settings.clone()),
        _ => None,
    });
    settings.collect()
}

fn of<'a>(settings: &'a AgentSettings, kind: &str) -> &'a AgentSetting {
    let mut agents = settings.agents.iter();
    agents.find(|one| one.kind == kind).expect("the agent")
}

fn option<'a>(options: &'a [PickOption], id: &str) -> &'a PickOption {
    options.iter().find(|one| one.id == id).expect("the option")
}

/// "!" before those that take a person who was warned.
fn choices(option: &PickOption) -> String {
    let choices = option.choices.iter().map(|choice| {
        let only = if choice.only_there.is_some() { "!" } else { "" };
        format!("{only}{}={}", choice.value, choice.name)
    });
    choices.collect::<Vec<_>>().join(" ")
}

async fn answer(room: &mut Room, conn: u64, ask: &aere_wire::Request) -> KeyAnswer {
    let events = room.ask(conn, ask).await;
    let answers = events.into_iter().filter_map(|event| match event {
        Event::KeyChanged { answer, .. } => Some(answer),
        _ => None,
    });
    let mut answers = answers.collect::<Vec<_>>();
    assert_eq!(answers.len(), 1, "{ask:?}");
    answers.remove(0)
}

async fn of_project(room: &mut Room, conn: u64) -> Option<ProjectSettings> {
    let ask = asked(json!({ "projectSettings": { "id": "s", "project": PROJECT } }));
    let events = room.ask(conn, &ask).await.into_iter();
    let mut found = events.filter_map(|event| match event {
        Event::ProjectSettings { settings, .. } => Some(settings),
        _ => None,
    });
    found.next().expect("an answer")
}

async fn projects(room: &mut Room, kind: DeviceKind) -> Projects {
    let conn = room.come_in(&Phone::new(kind)).await;
    room.wait(SECOND).await;
    let mut events = room.events(conn).into_iter().rev();
    let list = events.find_map(|event| match event {
        Event::Projects { projects } => Some(*projects),
        _ => None,
    });
    list.expect("the list")
}

/// Each thing is offered only where it is said, so that an app of another day asks for nothing that isn't there.
#[tokio::test]
async fn only_a_phone_hears_that_it_may_change_these() {
    for (kind, is) in [(DeviceKind::Phone, Some(true)), (DeviceKind::Mac, None)] {
        let mut room = Room::new();
        let list = projects(&mut room, kind).await;
        let said = [
            list.changes_projects,
            list.changes_designs,
            list.switches_agents,
            list.switches_project_agents,
            list.makes_folders,
            list.takes_free_modes,
            list.takes_settings,
        ];
        assert_eq!(said, [is; 7]);
    }
}

#[tokio::test]
async fn a_phone_hears_the_settings_only_while_it_has_them_open() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let change = |room: &mut Room| {
        let mut state = room.engine.state();
        state.answers_projects = !state.answers_projects;
        state.changes.push_back(Change::Settings);
    };
    change(&mut room);
    room.wait(SECOND).await;
    assert_eq!(settings_in(&room.events(conn)), []);

    let said = settings_in(&room.ask(conn, &follow(true)).await);
    assert_eq!(said.len(), 1);
    assert!(said[0].answers_projects);
    let kinds: Vec<_> = said[0].agents.iter().map(|it| &*it.kind).collect();
    // The one that isn't installed isn't there.
    assert_eq!(kinds, ["claude", "codex"]);

    change(&mut room);
    room.wait(SECOND).await;
    let said = settings_in(&room.events(conn));
    assert!(said.len() == 1 && !said[0].answers_projects);
    // Nothing is said twice.
    room.engine.state().changes.push_back(Change::Settings);
    room.wait(SECOND).await;
    assert_eq!(settings_in(&room.events(conn)), []);

    room.ask(conn, &follow(false)).await;
    change(&mut room);
    room.wait(SECOND).await;
    assert_eq!(settings_in(&room.events(conn)), []);
}

#[tokio::test]
async fn how_new_chats_begin_is_shown_as_the_settings_here_have_it() {
    use PermissionMode::*;
    let asks = "plan=Plan default=Manual auto=Auto";
    for (mode, value, all, is_left) in [
        (Some(AskAll), "default", asks.to_owned(), None),
        (Some(Auto), "auto", asks.to_owned(), None),
        (None, "aere.own", asks.to_owned(), Some(true)),
        (Some(FullAccess), "aere.full-access", asks.to_owned(), None),
        // The agent has none for that: it is said all the same.
        (
            Some(AcceptEdits),
            "aere.accept-edits",
            format!("{asks} !aere.full-access=Bypass (full access) aere.accept-edits=Accept edits"),
            None,
        ),
    ] {
        let mut room = Room::new();
        {
            let mut state = room.engine.state();
            state.usual_mode = Some(mode);
            state.usual_model = Some("claude-opus-5-6".into());
            // Opus has none.
            state.usual_effort = Some("high".into());
        }
        let conn = room.phone().await;
        let said = settings_in(&room.ask(conn, &follow(true)).await);
        let claude = of(&said[0], "claude");
        let ids: Vec<_> = claude.options.iter().map(|it| &*it.id).collect();
        assert_eq!(ids, ["model", "mode"]);
        assert_eq!(option(&claude.options, "model").value, "opus");
        let modes = option(&claude.options, "mode");
        let want = if mode == Some(AcceptEdits) {
            all
        } else {
            format!("{all} !aere.full-access=Bypass (full access)")
        };
        assert_eq!((&*modes.value, choices(modes)), (value, want));
        assert_eq!(claude.keeps_own_mode, is_left);
        assert_eq!(modes.usual, None);
    }
}

#[tokio::test]
async fn a_phone_sets_how_new_chats_begin() {
    let mut room = Room::new();
    room.engine.state().usual_effort = Some("high".into());
    let conn = room.phone().await;
    room.ask(conn, &follow(true)).await;
    let model = |name: Option<&str>| UsualChange::Model(name.map(str::to_owned));
    let effort = |name: Option<&str>| UsualChange::Effort(name.map(str::to_owned));
    let mode = UsualChange::Mode;
    use PermissionMode::*;
    for (n, (option, value, is_sure, does)) in [
        (
            "model",
            Some("opus"),
            false,
            vec![model(Some("opus")), effort(None)],
        ),
        // The agent's own default stays that, whatever it is called some day.
        ("model", Some("sonnet"), false, vec![model(None)]),
        (
            "thought_level",
            Some("low"),
            false,
            vec![effort(Some("low"))],
        ),
        ("mode", Some("plan"), false, vec![mode(Some(ReadOnly))]),
        ("mode", Some("auto"), false, vec![mode(Some(Auto))]),
        (
            "mode",
            Some("aere.full-access"),
            true,
            vec![mode(Some(FullAccess))],
        ),
        ("mode", None, false, vec![mode(None)]),
    ]
    .into_iter()
    .enumerate()
    {
        let press = usual(&format!("{n}"), option, value, is_sure);
        let events = room.ask(conn, &press).await;
        let does: Vec<_> = does
            .iter()
            .map(|change| format!("claude begins with {change:?}"))
            .collect();
        assert_eq!(std::mem::take(&mut room.engine.state().did), does);
        // How it is now comes before the answer: until that the phone shows what it wants.
        let at = |is: fn(&Event) -> bool| events.iter().position(is);
        let done = at(|event| matches!(event, Event::Done { problem: None, .. }));
        let said = at(|event| matches!(event, Event::Settings { .. }));
        let offers = at(|event| matches!(event, Event::Options { .. }));
        assert!(said.is_some() && said < done, "{events:?}");
        assert!(offers.is_some() && offers < done, "{events:?}");
    }
}

#[tokio::test]
async fn what_cant_be_set_is_said_and_nothing_is_changed() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let not = "That can\u{2019}t be set there.";
    let gone = "Claude Code doesn\u{2019}t offer that any more.";
    let of = |agent: &str| {
        let change = json!({ "agent": agent, "option": "mode", "value": "default" });
        asked(json!({ "changeSetting": { "id": agent, "_1": { "usual": change } } }))
    };
    for (press, why) in [
        (
            usual("a", "mode", Some("aere.full-access"), false),
            ONLY_ON_THE_HOST,
        ),
        // No setting says those: one may do more, of the other nobody knows.
        (usual("b", "mode", Some("build"), true), gone),
        (usual("c", "mode", Some("mine"), true), gone),
        (usual("d", "mode", Some("aere.own"), true), gone),
        (usual("e", "mode", Some("aere.accept-edits"), true), gone),
        (usual("f", "model", Some("gone"), true), gone),
        (usual("g", "model", None, true), not),
        (usual("h", "harness.claude.path", Some("/tmp/x"), true), not),
        (of("opencode"), not),
        (of("somebody"), not),
    ] {
        assert_eq!(
            room.press(conn, &press).await.as_deref(),
            Some(why),
            "{press:?}"
        );
    }
    assert!(room.engine.state().did.is_empty());
    room.engine.state().cant_set = true;
    let press = usual("z", "mode", Some("plan"), false);
    assert_eq!(
        room.press(conn, &press).await.as_deref(),
        Some(crate::jobs::CANT_DO)
    );
}

/// Its chats ask first, and the usual mode is marked: the person here chose it, and may choose it there as well once they were warned.
#[tokio::test]
async fn where_chats_never_ask_a_phones_do_unless_its_person_is_sure() {
    let mut room = Room::new();
    room.engine.state().usual_mode = Some(Some(PermissionMode::FullAccess));
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    let offered = events.iter().rev().find_map(|event| match event {
        Event::Options { options } if options.agent == "claude" && options.chat.is_none() => {
            Some(option(&options.options, "mode").clone())
        }
        _ => None,
    });
    let offered = offered.expect("the modes of a new chat");
    assert_eq!(offered.value, "default");
    assert_eq!(offered.usual.as_deref(), Some("aere.full-access"));
    room.engine.told();

    let free = json!({ "picks": { "mode": "aere.full-access" } });
    let press = new_chat("a", json!({ "setup": free }));
    assert_eq!(
        room.press(conn, &press).await.as_deref(),
        Some(ONLY_ON_THE_HOST)
    );
    assert_eq!(room.engine.told(), []);
    assert_eq!(room.engine.state().threads.len(), 2);
    let free = json!({ "picks": { "mode": "aere.full-access" }, "isSure": true });
    let press = new_chat("b", json!({ "setup": free }));
    assert_eq!(room.press(conn, &press).await, None);
    let told = room.engine.told();
    let mode = told.iter().find_map(|one| match one {
        Request::SetPermissionMode { mode, .. } => Some(*mode),
        _ => None,
    });
    assert_eq!(mode, Some(Some(PermissionMode::FullAccess)));
}

// Another agent

fn harness(kind: &str) -> HarnessId {
    HarnessId(kind.into())
}

#[tokio::test]
async fn another_agent_goes_on_with_a_threads_next_message() {
    use PermissionMode::*;
    for (usual, next, set) in [
        (Some(AskAll), json!({ "agent": "codex", "picks": {} }), None),
        // As with every chat that a phone begins.
        (
            Some(FullAccess),
            json!({ "agent": "codex", "picks": {} }),
            Some(Some(AskAll)),
        ),
        (
            Some(AskAll),
            json!({ "agent": "codex", "picks": { "mode": "aere.full-access" }, "isSure": true }),
            Some(Some(FullAccess)),
        ),
    ] {
        let mut room = Room::new();
        room.engine.state().usual_mode = Some(usual);
        room.engine.state().threads[0].status = ThreadStatus::Archived;
        let conn = room.phone().await;
        room.engine.told();
        assert_eq!(room.press(conn, &go_on("a", Some(CHAT), next)).await, None);
        let told = room.engine.told();
        let kinds = told.iter().map(|one| match one {
            Request::SetThreadHarness { harness, .. } => harness.to_string(),
            Request::SetPermissionMode { mode, .. } => format!("{mode:?}"),
            Request::Enqueue { text, .. } => text.clone(),
            Request::UnarchiveThread { .. } => "wakes".into(),
            other => panic!("{other:?}"),
        });
        let set = set.map(|mode| format!("{mode:?}"));
        let want = [
            Some("codex".into()),
            set,
            Some("wakes".into()),
            Some("Go on".into()),
        ];
        let want: Vec<String> = want.into_iter().flatten().collect();
        assert_eq!(kinds.collect::<Vec<_>>(), want);
    }
}

#[tokio::test]
async fn one_that_cant_go_on_leaves_the_chat_as_it_was() {
    let next = |more: Value| {
        let mut next = json!({ "agent": "codex", "picks": {} });
        for (key, value) in more.as_object().expect("some more") {
            next[key] = value.clone();
        }
        next
    };
    let at_work =
        "Claude Code is still at work in that chat. Stop it first, or wait until it is done.";
    // While its agent is at work, or asks, or a message waits.
    for (n, why) in [
        (0, at_work),
        (1, at_work),
        (2, "A message still waits there"),
    ] {
        let mut room = Room::new();
        {
            let mut state = room.engine.state();
            match n {
                0 => state.threads[0].status = ThreadStatus::Running,
                1 => {
                    let ask = request("r1", RequestKind::ToolApproval, json!({}));
                    state.requests.push(ask);
                }
                _ => {
                    let waits = json!({ "id": 7, "text": "before", "queued_at_ms": 1 });
                    let waits = serde_json::from_value(waits).expect("a message");
                    state.queues.push((ThreadId(CHAT.into()), vec![waits]));
                }
            }
        }
        let conn = room.phone().await;
        room.engine.told();
        let problem = room
            .press(conn, &go_on("a", Some(CHAT), next(json!({}))))
            .await;
        assert!(problem.is_some_and(|it| it.starts_with(why)), "{n}");
        assert_eq!(room.engine.told(), []);
    }

    let mut room = Room::new();
    room.engine.state().threads.push(coordinator(PROJECT));
    let conn = room.phone().await;
    room.engine.told();
    let free = json!({ "picks": { "mode": "aere.full-access" } });
    let not_there = "OpenCode isn\u{2019}t set up on that machine any more.";
    let to_plain = asked(
        json!({ "send": { "id": "e", "project": aere_wire::Id::NO_PROJECT, "chat": PLAIN,
        "text": "Go on", "next": { "agent": "codex", "picks": {} } } }),
    );
    for (press, why) in [
        (go_on("a", Some(CHAT), next(free)), ONLY_ON_THE_HOST),
        (
            go_on("b", Some(CHAT), next(json!({ "agent": "opencode" }))),
            not_there,
        ),
        (go_on("c", None, next(json!({}))), crate::jobs::GONE),
        (go_on("d", Some(NEW), next(json!({}))), crate::jobs::GONE),
        (to_plain, "That machine can't do that."),
    ] {
        assert_eq!(
            room.press(conn, &press).await.as_deref(),
            Some(why),
            "{press:?}"
        );
    }
    assert_eq!(room.engine.told(), []);

    // All is as before when the message, or its mode, isn't taken.
    room.engine.state().threads[0].model = Some("opus".into());
    let before = room.engine.state().threads[0].clone();
    for part in ["Enqueue", "SetPermissionMode"] {
        let error = ErrorBody::new(ErrorCode::Internal, "no");
        room.engine.state().refuses = Some((part, error));
        let picks = next(json!({ "picks": { "mode": "plan" } }));
        assert!(
            room.press(conn, &go_on(part, Some(CHAT), picks))
                .await
                .is_some()
        );
        let mut state = room.engine.state();
        let back = "back to claude, had None";
        assert_eq!(std::mem::take(&mut state.did), [back]);
        assert_eq!(state.threads[0], before);
    }
}

/// Picked there meanwhile, or the message before this one brought it: it may be at work.
#[tokio::test]
async fn an_agent_that_has_the_chat_already_gets_the_message() {
    let mut room = Room::new();
    room.engine.state().threads[0].status = ThreadStatus::Running;
    let conn = room.phone().await;
    room.engine.told();
    let next = json!({ "agent": "claude", "picks": { "mode": "plan" } });
    assert_eq!(room.press(conn, &go_on("a", Some(CHAT), next)).await, None);
    let told = room.engine.told();
    assert!(
        matches!(
            &told[..],
            [Request::SetPermissionMode { id: Some(id), .. }, Request::Enqueue { .. }] if id == "plan"
        ),
        "{told:?}"
    );
}

#[tokio::test]
async fn a_chat_outside_projects_goes_on_as_one_of_its_own() {
    let from = |id: &str, from: &str, more: Value| {
        let mut setup = json!({ "goesOnFrom": from, "picks": {} });
        for (key, value) in more.as_object().expect("some more") {
            setup[key] = value.clone();
        }
        new_chat(id, json!({ "agent": "codex", "setup": setup }))
    };
    let mut room = Room::new();
    // Its mode goes along.
    room.engine.state().threads[1].permission_mode = Some(PermissionMode::FullAccess);
    let conn = room.phone().await;
    room.engine.told();
    // A project's thread stays its own.
    let of_project = from("a", CHAT, json!({}));
    assert_eq!(
        room.press(conn, &of_project).await.as_deref(),
        Some(crate::jobs::GONE)
    );
    room.engine.state().threads[1].status = ThreadStatus::Running;
    let busy = room.press(conn, &from("b", PLAIN, json!({}))).await;
    assert!(busy.is_some_and(|why| why.contains("still at work")));
    room.engine.state().threads[1].status = ThreadStatus::Idle;
    assert!(room.engine.state().did.is_empty() && room.engine.told().is_empty());

    // One that didn't get its message isn't left behind, and the one before stays.
    let error = ErrorBody::new(ErrorCode::Internal, "no");
    room.engine.state().refuses = Some(("Enqueue", error));
    assert!(
        room.press(conn, &from("c", PLAIN, json!({})))
            .await
            .is_some()
    );
    let told = room.engine.told();
    assert!(
        matches!(told.last(), Some(Request::DeleteThread { thread_id }) if thread_id.as_str() == NEW)
    );

    assert_eq!(room.press(conn, &from("d", PLAIN, json!({}))).await, None);
    let told = room.engine.told();
    let [
        Request::SetPermissionMode {
            mode: Some(PermissionMode::AskAll),
            ..
        },
        Request::Enqueue { thread_id, .. },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(thread_id.as_str(), NEW);
    let did = std::mem::take(&mut room.engine.state().did);
    let (goes, went) = (
        format!("codex goes on from {PLAIN}"),
        format!("{PLAIN} went on as {NEW}"),
    );
    assert_eq!(did[did.len() - 2..], [goes, went]);
    // Its answer got lost, and the one before is gone since.
    let gone = ThreadId(PLAIN.into());
    let gone = loft_protocol::Event::ThreadDeleted { thread_id: gone };
    room.engine.happen(gone);
    room.wait(SECOND).await;
    assert_eq!(room.press(conn, &from("d2", PLAIN, json!({}))).await, None);
    assert_eq!(room.engine.told(), []);
    assert!(room.engine.state().did.is_empty());

    let mut room = Room::new();
    let mac = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    room.lines(mac);
    for press in [
        from("e", PLAIN, json!({})),
        go_on("f", Some(CHAT), json!({ "agent": "codex", "picks": {} })),
    ] {
        let why = room.press(mac, &press).await;
        assert_eq!(why.as_deref(), Some("That machine can't do that."));
    }
    assert!(room.engine.state().did.is_empty());
}

/// The mode of the one before goes along, however new chats begin here.
#[tokio::test]
async fn as_its_agent_is_by_itself_is_said_to_a_chat_that_goes_on() {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        state.usual_mode = Some(None);
        state.threads[1].permission_mode = Some(PermissionMode::FullAccess);
    }
    let conn = room.phone().await;
    room.engine.told();
    let setup = json!({ "goesOnFrom": PLAIN, "picks": { "mode": "aere.own" } });
    let press = new_chat("a", json!({ "agent": "codex", "setup": setup }));
    assert_eq!(room.press(conn, &press).await, None);
    let told = room.engine.told();
    let first = Request::SetPermissionMode {
        thread_id: ThreadId(NEW.into()),
        mode: None,
        id: None,
        agent: Some(harness("codex")),
    };
    assert_eq!(told[0], first);
}

#[tokio::test]
async fn a_chat_that_was_put_away_doesnt_go_on() {
    let mut room = Room::new();
    room.engine.state().threads[1].status = ThreadStatus::Archived;
    let conn = room.phone().await;
    room.engine.told();
    let setup = json!({ "goesOnFrom": PLAIN, "picks": {} });
    let press = new_chat("a", json!({ "agent": "codex", "setup": setup }));
    let why = room.press(conn, &press).await;
    assert_eq!(why.as_deref(), Some(crate::jobs::GONE));
    assert!(room.engine.state().did.is_empty() && room.engine.told().is_empty());
}

/// Whoever wrote there meanwhile keeps the chat.
#[tokio::test]
async fn the_one_before_isnt_put_away_while_it_is_at_work() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.told();
    room.engine.state().works_after = Some(ThreadId(PLAIN.into()));
    let setup = json!({ "goesOnFrom": PLAIN, "picks": {} });
    let press = new_chat("a", json!({ "agent": "codex", "setup": setup }));
    assert_eq!(room.press(conn, &press).await, None);
    let told = room.engine.told();
    assert!(matches!(&told[..], [Request::Enqueue { .. }]), "{told:?}");
    let state = room.engine.state();
    assert!(!state.did.iter().any(|did| did.contains("went on as")));
}

/// What agents wrote and still waits there isn't shown on a phone, and nobody there could take it out: it keeps no other agent away.
#[tokio::test]
async fn what_agents_wrote_doesnt_keep_another_agent_away() {
    let mut room = Room::new();
    for chat in [CHAT, PLAIN] {
        let waits = json!({ "id": 7, "text": "Done.", "queued_at_ms": 1, "from": { "who": "coordinator" } });
        let waits = serde_json::from_value(waits).expect("a message");
        let mut state = room.engine.state();
        state.queues.push((ThreadId(chat.into()), vec![waits]));
    }
    let conn = room.phone().await;
    room.engine.told();
    let next = json!({ "agent": "codex", "picks": {} });
    assert_eq!(room.press(conn, &go_on("a", Some(CHAT), next)).await, None);
    let told = room.engine.told();
    assert!(matches!(told[0], Request::SetThreadHarness { .. }));
    let setup = json!({ "goesOnFrom": PLAIN, "picks": {} });
    let press = new_chat("b", json!({ "agent": "codex", "setup": setup }));
    assert_eq!(room.press(conn, &press).await, None);
    let went = format!("{PLAIN} went on as {NEW}");
    assert_eq!(room.engine.state().did.last(), Some(&went));
}

/// Behind what agents wrote a message goes into the line first. If the new agent can't take it then, it doesn't stay there, and all is as
/// before. To the agent that has the chat it is said in line as ever.
#[tokio::test]
async fn a_message_that_cant_leave_the_line_goes_back_too() {
    let mut room = Room::new();
    let agents =
        json!({ "id": 7, "text": "Done.", "queued_at_ms": 1, "from": { "who": "coordinator" } });
    let agents: loft_protocol::QueuedMessage = serde_json::from_value(agents).expect("a message");
    {
        let mut state = room.engine.state();
        state.is_queueing = true;
        state
            .queues
            .push((ThreadId(CHAT.into()), vec![agents.clone()]));
    }
    let conn = room.phone().await;
    let before = room.engine.state().threads[0].clone();
    let sends = |kind: &str| go_on(kind, Some(CHAT), json!({ "agent": kind, "picks": {} }));
    let fails = || {
        let why = "Codex doesn't start.";
        Some(("SendQueued", ErrorBody::new(ErrorCode::Harness, why)))
    };
    room.engine.state().refuses = fails();
    let problem = room.press(conn, &sends("codex")).await;
    assert!(problem.is_some());
    {
        let mut state = room.engine.state();
        assert_eq!(std::mem::take(&mut state.did), ["back to claude, had None"]);
        assert_eq!(state.threads[0], before);
        assert_eq!(state.queues[0].1, [agents]);
    }

    room.engine.state().refuses = fails();
    assert_eq!(room.press(conn, &sends("claude")).await, None);
    let state = room.engine.state();
    assert_eq!(state.did, [""; 0]);
    let line: Vec<_> = state.queues[0].1.iter().map(|one| &*one.text).collect();
    assert_eq!(line, ["Done.", "Go on"]);
}

/// Another agent couldn't hear it, and the card is gone.
#[tokio::test]
async fn a_yes_that_wasnt_heard_yet_keeps_another_agent_away() {
    let mut room = Room::new();
    for chat in [CHAT, PLAIN] {
        let yes = json!({ "id": 7, "text": "Go ahead.", "queued_at_ms": 1, "from": { "who": "allowed" } });
        let yes = serde_json::from_value(yes).expect("a message");
        let mut state = room.engine.state();
        state.queues.push((ThreadId(chat.into()), vec![yes]));
    }
    let conn = room.phone().await;
    room.engine.told();
    let setup = json!({ "goesOnFrom": PLAIN, "picks": {} });
    for press in [
        go_on("a", Some(CHAT), json!({ "agent": "codex", "picks": {} })),
        new_chat("b", json!({ "agent": "codex", "setup": setup })),
    ] {
        let problem = room.press(conn, &press).await.expect("a problem");
        let why = "Claude Code hasn\u{2019}t heard yet what you allowed there. Write to it first.";
        assert_eq!(problem, why);
    }
    assert_eq!(room.engine.told(), []);
    assert_eq!(room.engine.state().did, [""; 0]);
}

/// One that was taken out of the archive for a message that isn't taken goes back there.
#[tokio::test]
async fn a_message_that_isnt_taken_leaves_a_chat_put_away() {
    let mut room = Room::new();
    room.engine.state().threads[1].status = ThreadStatus::Archived;
    let conn = room.phone().await;
    room.engine.told();
    let error = ErrorBody::new(ErrorCode::Internal, "no");
    room.engine.state().refuses = Some(("Enqueue", error));
    let press = asked(
        json!({ "send": { "id": "a", "project": aere_wire::Id::NO_PROJECT, "chat": PLAIN, "text": "Hi" } }),
    );
    assert!(room.press(conn, &press).await.is_some());
    let told = room.engine.told();
    assert!(
        matches!(
            &told[..],
            [
                Request::UnarchiveThread { .. },
                Request::Enqueue { .. },
                Request::ArchiveThread { force: false, .. }
            ]
        ),
        "{told:?}"
    );
}

/// The engine stopped before the message was sent, or somebody picked something else there meanwhile.
#[tokio::test]
async fn what_was_picked_with_a_message_is_picked_again() {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        state.threads[0].model = Some("sonnet".into());
        state.threads[0].effort = Some("low".into());
    }
    let conn = room.phone().await;
    room.engine.told();
    let next = |picks: Value| json!({ "agent": "claude", "picks": picks });
    let picks = next(json!({ "model": "opus", "thought_level": "low" }));
    // (Without a word of the thinking where the model has none.)
    let _ = room.press(conn, &go_on("a", Some(CHAT), picks)).await;
    let told = room.engine.told();
    let model = Request::SetModel {
        thread_id: ThreadId(CHAT.into()),
        model: Some("opus".into()),
        agent: Some(harness("claude")),
    };
    assert_eq!(told.first(), Some(&model), "{told:?}");
    let same = next(json!({ "model": "sonnet", "thought_level": "high" }));
    assert_eq!(room.press(conn, &go_on("b", Some(CHAT), same)).await, None);
    let told = room.engine.told();
    assert!(
        matches!(&told[..], [Request::SetEffort { effort: Some(effort), .. }, Request::Enqueue { .. }] if effort == "high"),
        "{told:?}"
    );
}

#[tokio::test]
async fn an_agent_without_settings_here_offers_none() {
    let mut room = Room::new();
    room.engine.state().by_hand = Some(harness("claude"));
    let conn = room.phone().await;
    let events = room.ask(conn, &follow(true)).await;
    let settings = settings_in(&events);
    let settings = settings.last().expect("the settings");
    let claude = settings.agents.iter().find(|one| one.kind == "claude");
    let claude = claude.expect("it is listed");
    assert!(claude.options.is_empty() && claude.keeps_own_mode.is_none());
    let press = usual("a", "mode", Some("plan"), false);
    let why = room.press(conn, &press).await;
    assert_eq!(why.as_deref(), Some("That can\u{2019}t be set there."));
    assert!(room.engine.state().did.is_empty());
}

/// The engine stopped after it had made it: it goes on in the mode of the one before, which nobody was told of yet.
#[tokio::test]
async fn a_chat_that_was_only_made_asks_first_too() {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        let mut made = state.threads[1].clone();
        made.id = ThreadId(NEW.into());
        made.started_at_ms = None;
        made.native_session_id = None;
        made.permission_mode = Some(PermissionMode::FullAccess);
        state.threads.push(made);
    }
    let conn = room.phone().await;
    room.engine.told();
    // (Made with Claude Code here, whose models and modes are known.)
    let press = |id: &str, picks: Value| {
        let setup = json!({ "goesOnFrom": PLAIN, "picks": picks });
        new_chat(id, json!({ "agent": "claude", "setup": setup }))
    };
    // Not set up as it was meant to be, it gets no message, and stays for the next try.
    let error = ErrorBody::new(ErrorCode::Internal, "no");
    room.engine.state().refuses = Some(("SetModel", error));
    let model = json!({ "model": "opus" });
    assert!(room.press(conn, &press("a", model.clone())).await.is_some());
    let told = room.engine.told();
    assert!(matches!(&told[..], [Request::SetModel { .. }]), "{told:?}");
    assert_eq!(room.press(conn, &press("b", model.clone())).await, None);
    let told = room.engine.told();
    let [
        Request::SetModel {
            model: Some(picked),
            ..
        },
        Request::SetPermissionMode {
            mode: Some(PermissionMode::AskAll),
            ..
        },
        Request::Enqueue { .. },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(picked, "opus");
    // The one before is put away now, also when that is all that was left to do.
    let went = format!("{PLAIN} went on as {NEW}");
    assert_eq!(std::mem::take(&mut room.engine.state().did), [&*went]);
    room.engine.state().threads[1].status = ThreadStatus::Idle;
    assert_eq!(room.press(conn, &press("c", model)).await, None);
    assert_eq!(room.engine.told(), []);
    assert_eq!(room.engine.state().did, [went]);
}

/// The phone shows it as one line, and the way back to that chat.
#[tokio::test]
async fn a_chat_says_which_one_it_goes_on_from() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let setup = json!({ "goesOnFrom": PLAIN, "picks": {} });
    let press = new_chat("a", json!({ "agent": "codex", "setup": setup }));
    assert_eq!(room.press(conn, &press).await, None);
    let item = loft_protocol::ItemBody::ContextSummary {
        text: "What only the agent is told".into(),
    };
    let done = loft_protocol::ItemStatus::Completed;
    let mut item = super::fake::item("summary", 0, done, item);
    item.thread_id = ThreadId(NEW.into());
    room.engine
        .happen(loft_protocol::Event::ItemUpserted { item });
    let watch = asked(json!({ "watch": { "chat": NEW } }));
    let events = room.ask(conn, &watch).await;
    let chat = events.iter().find_map(|event| match event {
        Event::Chat { chat, .. } => Some(chat),
        _ => None,
    });
    let chat = chat.expect("the chat");
    let before = chat.state.earlier.map(|id| id.to_string().to_lowercase());
    assert_eq!(before.as_deref(), Some(PLAIN));
    let first = &chat.entries[0];
    assert_eq!(first.kind, "user");
    assert_eq!(first.from.as_deref(), Some("your chat with Claude Code"));
    assert!(
        first.text.starts_with("Picking up from \"") && first.text.ends_with("\" (Claude Code).")
    );
}

// A project

#[tokio::test]
async fn a_phone_writes_what_a_projects_agents_are_told() {
    let mut room = Room::new();
    room.engine.state().instructions = "Be kind".into();
    let conn = room.phone().await;
    let write = |id: &str, text: &str, before: &str| {
        let change = json!({ "project": PROJECT, "_1": text, "before": before });
        change_project(id, json!({ "instruct": change }))
    };
    let settings = of_project(&mut room, conn).await.expect("they are there");
    assert_eq!((&*settings.instructions, settings.most), ("Be kind", 4_000));
    let changed =
        "The instructions were changed on that machine meanwhile. Save again to replace them.";
    let old = room.press(conn, &write("a", "Be brief", "Be bold")).await;
    assert_eq!(old.as_deref(), Some(changed));
    // It stands there already.
    assert_eq!(
        room.press(conn, &write("b", "Be kind", "Be bold")).await,
        None
    );
    // Between the look and the change.
    room.engine.state().overtaken_by = Some("Be quick");
    let old = room.press(conn, &write("c", "Be brief", "Be kind")).await;
    assert_eq!(old.as_deref(), Some(changed));
    assert!(room.engine.state().did.is_empty());
    assert_eq!(
        room.press(conn, &write("d", "Be brief", "Be quick")).await,
        None
    );
    assert_eq!(room.engine.state().instructions, "Be brief");
    // Nothing but blanks is none.
    assert_eq!(room.press(conn, &write("e", " \n", "Be brief")).await, None);
    assert_eq!(room.engine.state().instructions, "");
    assert_eq!(room.press(conn, &write("f", "Be brief", " ")).await, None);
    assert_eq!(room.engine.state().instructions, "Be brief");
}

#[tokio::test]
async fn a_phone_picks_the_models_of_a_project() {
    let mut room = Room::new();
    room.engine.state().threads.push(coordinator(PROJECT));
    let conn = room.phone().await;
    let pick = |id: &str, option: &str, value: &str| {
        let change = json!({ "project": PROJECT, "option": option, "value": value });
        change_project(id, json!({ "model": change }))
    };
    let shown = |settings: Option<ProjectSettings>| {
        let models = settings.expect("they are there").models.into_iter();
        let line = |one: PickOption| format!("{} {}={}", one.name, one.id, one.value);
        models.map(line).collect::<Vec<_>>()
    };
    let settings = of_project(&mut room, conn).await.expect("they are there");
    let first = &option(&settings.models, "coordinator.claude").choices;
    // What it is by itself now.
    assert_eq!(
        (&*first[0].value, &*first[0].name),
        ("", "Automatic (Opus)")
    );
    assert_eq!(first[1].value, "sonnet");
    assert_eq!(
        shown(Some(settings)),
        [
            "Coordinator coordinator.claude=",
            "Threads thread.claude=",
            "Codex threads thread.codex="
        ]
    );
    for (n, option, value, does) in [
        ("a", "coordinator.claude", "", None),
        (
            "b",
            "coordinator.claude",
            "opus",
            Some("Coordinator of claude: Some(\"opus\")"),
        ),
        ("c", "thread.claude", "", None),
        // A model of another agent makes that one the threads' own.
        ("d", "thread.codex", "", Some("Threads of codex: None")),
        (
            "e",
            "thread.codex",
            "opus",
            Some("Threads of codex: Some(\"opus\")"),
        ),
        ("f", "thread.codex", "opus", None),
    ] {
        assert_eq!(room.press(conn, &pick(n, option, value)).await, None);
        let did = std::mem::take(&mut room.engine.state().did);
        assert_eq!(did, does.into_iter().collect::<Vec<_>>(), "{n}");
        room.wait(SECOND).await;
    }
    assert_eq!(
        shown(of_project(&mut room, conn).await),
        [
            "Coordinator coordinator.claude=opus",
            "Threads thread.codex=opus",
            "Claude Code threads thread.claude="
        ]
    );
    for (n, option, value) in [
        ("g", "thread.codex", "gone"),
        ("h", "thread.opencode", ""),
        ("i", "coordinator.codex", ""),
        ("j", "thread", ""),
    ] {
        let why = room.press(conn, &pick(n, option, value)).await;
        assert_eq!(
            why.as_deref(),
            Some("That model isn\u{2019}t offered any more.")
        );
    }
    // The list says it too, for the box of a new thread.
    let list = projects(&mut room, DeviceKind::Phone).await;
    let project = &list.projects[0];
    assert_eq!(project.thread_agent.as_deref(), Some("codex"));
    let model = |all: &Option<std::collections::BTreeMap<String, String>>, kind: &str| {
        all.as_ref().and_then(|all| all.get(kind)).cloned()
    };
    assert_eq!(
        model(&project.thread_models, "codex").as_deref(),
        Some("opus")
    );
    assert_eq!(
        model(&project.thread_models, "claude").as_deref(),
        Some("sonnet")
    );
    assert_eq!(
        model(&project.coordinator_models, "claude").as_deref(),
        Some("opus")
    );
}

#[tokio::test]
async fn of_a_project_that_isnt_there_nothing_is_said_or_changed() {
    let mut room = Room::new();
    room.engine.state().projects[0].is_archived = true;
    let conn = room.phone().await;
    assert_eq!(of_project(&mut room, conn).await, None);
    let words = json!({ "project": PROJECT, "_1": "Be brief", "before": "" });
    let model = json!({ "project": PROJECT, "option": "thread.claude", "value": "opus" });
    for (id, change) in [
        ("a", json!({ "instruct": words })),
        ("b", json!({ "model": model })),
    ] {
        let why = room.press(conn, &change_project(id, change)).await;
        assert!(why.is_some_and(|why| why.contains("isn\u{2019}t open")));
    }
    assert!(room.engine.state().did.is_empty());
}

// Keys

/// Nobody's: only so that it can be looked for in all that is said.
const KEY: &str = "made-up-and-no-key-4f2a";

fn kept(service: KeyService, check: KeyCheck) -> ServiceKey {
    ServiceKey {
        service,
        agent: None,
        server: None,
        shown: "sk-\u{2026}4f2a".into(),
        is_connected: false,
        has_key: false,
        check,
    }
}

fn changed(agent: &str) -> Change {
    Change::Agent(HarnessId(agent.into()))
}

fn with_opencode() -> Room {
    let room = Room::new();
    room.engine.state().has_opencode = true;
    room
}

#[tokio::test]
async fn a_phone_sees_of_a_key_what_the_settings_here_show() {
    let mut room = with_opencode();
    {
        let mut state = room.engine.state();
        let server = ServiceKey {
            server: Some(LocalServer::Ollama),
            shown: "http://127.0.0.1:11434".into(),
            ..kept(KeyService::Local, KeyCheck::NotRunning)
        };
        let connected = ServiceKey {
            is_connected: true,
            ..kept(KeyService::OpenRouter, KeyCheck::Works)
        };
        let refused = kept(KeyService::OpenAi, KeyCheck::Refused);
        state.keys = vec![server, connected, refused];
    }
    let conn = room.phone().await;
    let said = settings_in(&room.ask(conn, &follow(true)).await);
    let keys = of(&said[0], "opencode").keys.clone().expect("it has some");
    let shown = keys.services.iter().map(|one| {
        let only = if one.is_only_there.is_some() {
            " there"
        } else {
            ""
        };
        let address = if one.is_address.is_some() {
            " address"
        } else {
            ""
        };
        let (shown, problem) = (one.shown.as_deref(), one.problem.as_deref());
        format!(
            "{} {} {shown:?} {problem:?}{only}{address}",
            one.id, one.name
        )
    });
    assert_eq!(
        shown.collect::<Vec<_>>(),
        [
            "openrouter OpenRouter Some(\"sk-\u{2026}4f2a\") None there",
            "anthropic Anthropic None None",
            "openai OpenAI Some(\"sk-\u{2026}4f2a\") Some(\"Refused\")",
            "gemini Google Gemini None None",
            "local Ollama Some(\"http://127.0.0.1:11434\") Some(\"Not running\") address",
        ]
    );
    // It can be taken away, but not replaced.
    let put = json!({ "agent": "opencode", "service": "openrouter", "key": KEY });
    let put = answer(&mut room, conn, &change_key("a", json!({ "put": put }))).await;
    assert_eq!(
        put.problem.as_deref(),
        Some("That can\u{2019}t be set there.")
    );
    let remove = json!({ "agent": "opencode", "service": "openrouter" });
    let remove = change_key("b", json!({ "remove": remove }));
    assert_eq!(answer(&mut room, conn, &remove).await, KeyAnswer::default());
    assert_eq!(room.engine.state().did, ["no key of OpenRouter"]);
}

fn own(settings: &AgentSettings, kind: &str) -> Option<String> {
    let keys = of(settings, kind).keys.clone()?;
    assert!(keys.is_sign_in == Some(true) && keys.services.len() == 1);
    let one = &keys.services[0];
    let (shown, problem) = (one.shown.as_deref(), one.problem.as_deref());
    let ends = one.ends_sign_in.as_deref();
    Some(format!(
        "{} {} {shown:?} {problem:?} {ends:?}",
        one.id, one.name
    ))
}

#[tokio::test]
async fn an_agents_own_key_is_shown_apart_from_opencodes() {
    let mut room = with_opencode();
    let mut its = kept(KeyService::Anthropic, KeyCheck::Refused);
    its.agent = Some(HarnessId(HarnessId::CLAUDE.into()));
    room.engine.state().keys = vec![its];
    room.engine.state().codex = Some(AccountState::SignedIn);
    let conn = room.phone().await;
    // Its program is started for that, so only for who looks.
    room.engine.state().changes.push_back(changed("codex"));
    room.wait(SECOND).await;
    assert_eq!(room.engine.state().asked_codex, 0);

    let said = settings_in(&room.ask(conn, &follow(true)).await);
    // First what is known, then what Codex says.
    let last = said.last().expect("the settings");
    assert_eq!(own(&said[0], "codex"), None);
    assert_eq!(
        own(last, "codex").as_deref(),
        Some("openai OpenAI None None Some(\"ChatGPT\")")
    );
    assert_eq!(
        own(last, "claude").as_deref(),
        Some("anthropic Anthropic Some(\"sk-\u{2026}4f2a\") Some(\"Refused\") None")
    );
    let opencode = of(last, "opencode").keys.clone().expect("it has some");
    assert!(opencode.is_sign_in.is_none() && opencode.services.len() == 5);
    assert!(opencode.services.iter().all(|one| one.shown.is_none()));

    let none = "openai OpenAI None None None";
    for (is, shown) in [
        (
            Some(AccountState::Key),
            Some("openai OpenAI Some(\"Kept by Codex\") None None"),
        ),
        (Some(AccountState::SignedOut), Some(none)),
        // It doesn't answer any more.
        (None, None),
        (Some(AccountState::Other), Some(none)),
    ] {
        room.engine.state().codex = is;
        room.engine.state().changes.push_back(changed("codex"));
        room.wait(SECOND).await;
        let said = settings_in(&room.events(conn));
        let last = said.last().expect("the settings");
        assert_eq!(own(last, "codex").as_deref(), shown, "{is:?}");
    }
    assert_eq!(room.engine.state().asked_codex, 5);
}

/// What comes while it is asked makes that answer an old one.
#[tokio::test]
async fn codex_is_asked_once_at_a_time_and_again_when_it_changed_meanwhile() {
    let mut room = Room::new();
    room.engine.state().codex = Some(AccountState::Key);
    let conn = room.phone().await;
    room.ask(conn, &follow(true)).await;
    room.is_slow = true;
    for _ in 0..3 {
        room.engine.state().changes.push_back(changed("codex"));
        room.wait(SECOND).await;
    }
    room.is_slow = false;
    room.go_on().await;
    room.wait(SECOND).await;
    // The first look, the one that was too early, and one for all that came meanwhile.
    assert_eq!(room.engine.state().asked_codex, 3);

    // The page opened again and again waits for one answer.
    room.is_slow = true;
    for _ in 0..3 {
        room.line(conn, &aere_wire::line(&follow(true))).await;
    }
    room.lines(conn);
    room.engine.state().codex = Some(AccountState::SignedOut);
    room.go_on().await;
    assert_eq!(room.engine.state().asked_codex, 4);
    let said = settings_in(&room.events(conn));
    let shown = own(said.last().expect("the settings"), "codex");
    assert_eq!(shown.as_deref(), Some("openai OpenAI None None None"));
    // It may have been among what was missed.
    room.engine.state().changes.push_back(Change::Missed);
    room.wait(SECOND).await;
    assert_eq!(room.engine.state().asked_codex, 5);
}

#[tokio::test]
async fn an_agent_is_signed_in_with_a_key_from_a_phone() {
    let mut room = Room::new();
    room.engine.state().is_claude_signed_out = true;
    room.engine.state().codex = Some(AccountState::SignedIn);
    let conn = room.phone().await;
    let said = settings_in(&room.ask(conn, &follow(true)).await);
    assert!(of(said.last().expect("them"), "claude").options.is_empty());

    let put = |id: &str, agent: &str, service: &str, is_sure: bool| {
        let mut put = json!({ "agent": agent, "service": service, "key": format!(" {KEY}\n") });
        if is_sure {
            put["isSure"] = json!(true);
        }
        change_key(id, json!({ "put": put }))
    };
    let why = "Anthropic couldn\u{2019}t be asked.";
    room.engine.state().key_trouble = Some(NotKept {
        why: why.into(),
        may_insist: true,
    });
    let not = answer(&mut room, conn, &put("a", "claude", "anthropic", false)).await;
    assert_eq!(
        (not.problem.as_deref(), not.may_insist),
        (Some(why), Some(true))
    );

    let last = |room: &mut Room| {
        let lines = room.lines(conn);
        let text = String::from_utf8_lossy(&lines.concat()).into_owned();
        assert!(!text.contains("made-up"), "{text}");
        let events = lines.iter().map(|line| aere_wire::read::<Numbered>(line));
        let events: Vec<Event> = events.filter_map(|one| one?.event).collect();
        settings_in(&events).pop().expect("the settings")
    };
    room.line(
        conn,
        &aere_wire::line(&put("b", "claude", "anthropic", true)),
    )
    .await;
    room.wait(SECOND).await;
    // Signed in now, it can be told how new chats begin.
    let now = last(&mut room);
    assert!(!of(&now, "claude").options.is_empty());
    let shown = "anthropic Anthropic Some(\"sk-\u{2026}4f2a\") None None";
    assert_eq!(own(&now, "claude").as_deref(), Some(shown));

    room.line(conn, &aere_wire::line(&put("c", "codex", "openai", false)))
        .await;
    room.wait(SECOND).await;
    let shown = "openai OpenAI Some(\"Kept by Codex\") None None";
    assert_eq!(own(&last(&mut room), "codex").as_deref(), Some(shown));

    for (id, agent, service) in [("d", "claude", "anthropic"), ("e", "codex", "openai")] {
        let remove = json!({ "remove": { "agent": agent, "service": service } });
        room.line(conn, &aere_wire::line(&change_key(id, remove)))
            .await;
        room.wait(SECOND).await;
        let shown = own(&last(&mut room), agent).expect("a row to add one");
        assert!(shown.ends_with("None None None"), "{shown}");
    }
    let mut did = std::mem::take(&mut room.engine.state().did);
    assert_eq!(
        did.split_off(1),
        [
            "Own(claude, Anthropic, [REDACTED]), anyway: true",
            "Own(codex, OpenAi, [REDACTED]), anyway: false",
            "no key of Anthropic for claude",
            "no key of OpenAi for codex",
        ]
    );

    // Why not, as the engine says it: a key of theirs is in none of that.
    room.engine.state().cant_set = true;
    let remove = json!({ "remove": { "agent": "claude", "service": "anthropic" } });
    let not = answer(&mut room, conn, &change_key("f", remove)).await;
    assert!(not.problem.is_some());
}

#[tokio::test]
async fn a_key_only_comes_in() {
    let mut room = with_opencode();
    let conn = room.phone().await;
    room.ask(conn, &follow(true)).await;
    let put = |id: &str, is_sure: bool| {
        let mut put =
            json!({ "agent": "opencode", "service": "anthropic", "key": format!(" {KEY}\n") });
        if is_sure {
            put["isSure"] = json!(true);
        }
        change_key(id, json!({ "put": put }))
    };
    // Whatever it is asked, it isn't in what can be written down.
    assert!(!format!("{:?}", put("x", true)).contains("4f2a"));
    room.engine.state().key_trouble = Some(NotKept {
        why: "Anthropic couldn\u{2019}t be asked.".into(),
        may_insist: true,
    });
    let mut said = Vec::new();
    for (id, is_sure) in [("a", false), ("b", true)] {
        room.line(conn, &aere_wire::line(&put(id, is_sure))).await;
        room.wait(SECOND).await;
        said.extend(room.lines(conn));
        if id == "a" {
            assert!(room.engine.state().keys.is_empty());
        }
    }
    assert_eq!(room.engine.state().keys.len(), 1);
    let all: Vec<_> = said
        .iter()
        .map(|line| String::from_utf8_lossy(line))
        .collect();
    assert!(all.iter().all(|line| !line.contains("made-up")), "{all:?}");
    let at = |what: &str| all.iter().position(|line| line.contains(what));
    assert!(all[at("keyChanged").expect("an answer")].contains("mayInsist"));
    // As it is now, and then that it is done.
    let shown = at("sk-").expect("what is shown of it");
    let done = all.iter().rposition(|line| line.contains("keyChanged"));
    assert!(Some(shown) < done, "{all:?}");
    assert!(!format!("{:?}", room.engine.state().did).contains("4f2a"));
    assert_eq!(room.engine.told(), []);
}

#[tokio::test]
async fn a_server_of_the_persons_is_kept_by_its_address() {
    let mut room = with_opencode();
    let conn = room.phone().await;
    let put = |id: &str, address: &str, key: Option<&str>| {
        let mut put = json!({ "agent": "opencode", "service": "local", "address": address });
        if let Some(key) = key {
            put["key"] = json!(key);
        }
        change_key(id, json!({ "put": put }))
    };
    for (n, (address, key, does)) in [
        (
            "http://127.0.0.1:11434",
            None,
            "Server(Ollama, \"http://127.0.0.1:11434\", None)",
        ),
        (
            "http://127.0.0.1:1234/v1",
            Some(" "),
            "Server(LmStudio, \"http://127.0.0.1:1234/v1\", None)",
        ),
        (
            "https://example.com",
            Some(KEY),
            "Server(Other, \"https://example.com\", Some([REDACTED]))",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let put = put(&format!("{n}"), address, key);
        assert_eq!(answer(&mut room, conn, &put).await, KeyAnswer::default());
        let did = std::mem::take(&mut room.engine.state().did);
        assert_eq!(did, [format!("{does}, anyway: false")]);
    }
    // Its key goes along with no other address unasked.
    for (id, key) in [("a", None), ("b", Some(""))] {
        let answer = answer(&mut room, conn, &put(id, "https://example.org", key)).await;
        let why = "This server has a key. Paste it again too.";
        assert_eq!(answer.problem.as_deref(), Some(why));
    }
    assert!(room.engine.state().did.is_empty());
}

#[tokio::test]
async fn keys_are_only_a_phones_and_only_for_who_can_have_them() {
    let mut room = with_opencode();
    let conn = room.phone().await;
    for (n, (agent, service)) in [
        ("claude", "openai"),
        ("codex", "anthropic"),
        ("antigravity", "local"),
        ("copilot", "openai"),
        ("opencode", "somebody"),
        ("opencode", "OpenAi"),
        ("", ""),
    ]
    .into_iter()
    .enumerate()
    {
        for what in ["put", "remove"] {
            let change = json!({ what: { "agent": agent, "service": service } });
            let ask = change_key(&format!("{what}{n}"), change);
            let not = answer(&mut room, conn, &ask).await;
            assert_eq!(
                not.problem.as_deref(),
                Some("That can\u{2019}t be set there.")
            );
        }
    }
    // Too long to be one: only a short name of the question comes back.
    let put = |id: &str| {
        let put = json!({ "agent": "opencode", "service": "openai", "key": KEY.repeat(400) });
        change_key(id, json!({ "put": put }))
    };
    let not = answer(&mut room, conn, &put("long")).await;
    assert_eq!(
        not.problem.as_deref(),
        Some("That\u{2019}s too long for a key.")
    );
    room.line(conn, &aere_wire::line(&put(&"i".repeat(10_000))))
        .await;
    room.wait(SECOND).await;
    assert!(room.lines(conn).is_empty());

    // One is tried at a time, over all lines. Taking one away doesn't wait for that.
    let put = |id: &str| {
        let put = json!({ "agent": "opencode", "service": "openai", "key": KEY });
        change_key(id, json!({ "put": put }))
    };
    let other = room.phone().await;
    room.is_slow = true;
    room.line(conn, &aere_wire::line(&put("one"))).await;
    room.is_slow = false;
    let not = answer(&mut room, other, &put("two")).await;
    assert_eq!(
        not.problem.as_deref(),
        Some("That machine is busy. Try again.")
    );
    let remove = json!({ "remove": { "agent": "opencode", "service": "openai" } });
    let gone = answer(&mut room, other, &change_key("three", remove)).await;
    assert_eq!(gone, KeyAnswer::default());
    room.go_on().await;
    room.lines(conn);
    let done = answer(&mut room, other, &put("four")).await;
    assert_eq!(done, KeyAnswer::default());
    room.engine.state().did.clear();

    // One that couldn't be removed says so.
    room.engine.state().keys = vec![kept(KeyService::OpenAi, KeyCheck::Works)];
    room.engine.state().cant_set = true;
    let remove = json!({ "remove": { "agent": "opencode", "service": "openai" } });
    let not = answer(&mut room, conn, &change_key("r", remove.clone())).await;
    assert_eq!(
        not.problem.as_deref(),
        Some("It couldn\u{2019}t be removed.")
    );

    // Another machine's person is there, at its own settings.
    room.engine.state().cant_set = false;
    let mac = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    room.lines(mac);
    for ask in [follow(true), change_key("m", remove)] {
        room.line(mac, &aere_wire::line(&ask)).await;
    }
    room.wait(SECOND).await;
    assert!(room.lines(mac).is_empty());
    for press in [
        usual("n", "mode", Some("plan"), true),
        change_project(
            "o",
            json!({ "instruct": { "project": PROJECT, "_1": "a", "before": "" } }),
        ),
        change_project(
            "p",
            json!({ "model": { "project": PROJECT, "option": "thread.claude", "value": "" } }),
        ),
    ] {
        let why = room.press(mac, &press).await;
        assert_eq!(why.as_deref(), Some("That machine can't do that."));
    }
    assert_eq!(of_project(&mut room, mac).await, None);
    assert!(room.engine.state().did.is_empty());
    assert_eq!(room.engine.state().keys.len(), 1);
}
