//! What the agents have for all of their chats, on a phone: what it is told, and what it may do with it.

use std::sync::atomic::Ordering;
use std::time::Duration;

use aere_wire::{
    DeviceKind, Event, KitDrawing, KitGroup, KitPicture, PluginItem, Plugins, ProjectSettings,
    Removal, SmallPicture,
};
use loft_protocol::agent_rows::Items;
use loft_protocol::{
    AgentBusy, AgentExtra, AgentHas, AgentItem, AgentPhase, AgentPlugin, AgentRead, AgentServer,
    AgentSkill, ErrorBody, ErrorCode, Event as EngineEvent, ExtraKind, HarnessId, LeftOut,
    ServerState,
};
use serde_json::{Value, json};

use super::devices::asked;
use super::fake::PROJECT;
use super::room::{Phone, Room};
use crate::engine::Change;

const SECOND: Duration = Duration::from_secs(1);

fn claude() -> HarnessId {
    HarnessId("claude".into())
}

fn codex() -> HarnessId {
    HarnessId("codex".into())
}

fn maps() -> AgentPlugin {
    AgentPlugin {
        id: "maps@acme".into(),
        slug: "maps".into(),
        title: "Maps".into(),
        summary: "Finds the way. Use it always.".into(),
        is_on: true,
        logo: Some("/home/sam/.secret/logo.svg".into()),
        update: Some("2".into()),
        ..AgentPlugin::default()
    }
}

fn has() -> AgentHas {
    AgentHas {
        phase: AgentPhase::Ready,
        plugins: vec![maps()],
        servers: vec![AgentServer {
            name: "mail".into(),
            title: "Mail".into(),
            state: ServerState::NeedsSignIn,
            is_own: true,
            is_on: true,
            ..AgentServer::default()
        }],
        skills: vec![AgentSkill {
            name: "letters".into(),
            summary: "Writes letters".into(),
            folder: "/home/sam/.agents/skills/letters".into(),
            shared_with: vec![codex()],
            is_on: None,
        }],
        extras: vec![
            AgentExtra {
                kind: ExtraKind::Helper,
                key: "scout".into(),
                name: "scout".into(),
                line: "Looks around".into(),
                is_on: None,
                file: Some("/home/sam/.claude/agents/scout.md".into()),
            },
            AgentExtra {
                kind: ExtraKind::Instructions,
                name: "CLAUDE.md".into(),
                line: "Be nice to Sam".into(),
                file: Some("/home/sam/.claude/CLAUDE.md".into()),
                ..AgentExtra::default()
            },
        ],
        ..AgentHas::of(claude())
    }
}

/// A room in which Claude Code has [`has`], and Codex nothing.
fn room() -> Room {
    let room = Room::new();
    let empty = AgentHas {
        phase: AgentPhase::Ready,
        ..AgentHas::of(codex())
    };
    room.engine.state().agents = vec![has(), empty];
    room
}

fn open(agent: Option<&str>) -> aere_wire::Request {
    asked(match agent {
        Some(agent) => json!({ "plugins": { "agent": agent } }),
        None => json!({ "plugins": {} }),
    })
}

fn change(id: &str, agent: &str, item: &str, change: Value) -> aere_wire::Request {
    asked(json!({ "changePlugin": { "id": id, "agent": agent, "item": item, "_3": change } }))
}

fn plugins(events: &[Event]) -> Vec<Plugins> {
    let said = events.iter().filter_map(|event| match event {
        Event::Plugins { plugins } => Some(plugins.clone()),
        _ => None,
    });
    said.collect()
}

fn pictures(events: &[Event]) -> Vec<String> {
    let said = events.iter().filter_map(|event| match event {
        Event::KitPicture { key, .. } => Some(key.clone()),
        _ => None,
    });
    said.collect()
}

/// Opens the page of Claude Code, and gives what it has.
async fn page(room: &mut Room, conn: u64) -> Vec<PluginItem> {
    let events = room.ask(conn, &open(Some("claude"))).await;
    let [page] = &plugins(&events)[..] else {
        panic!("{events:?}")
    };
    page.items.clone()
}

fn id_of(items: &[PluginItem], name: &str) -> String {
    let found = items.iter().find(|item| item.name == name);
    found.expect("it is there").id.clone()
}

impl Room {
    /// Somebody changed something of an agent's there.
    async fn it_has(&mut self, agent: HarnessId, change: impl FnOnce(&mut AgentHas)) {
        {
            let mut state = self.engine.state();
            let has = state.agents.iter_mut().find(|has| has.agent == agent);
            change(has.expect("an agent"));
        }
        self.engine.happen(EngineEvent::AgentHasChanged { agent });
        self.settle().await;
        self.wait(SECOND).await;
    }
}

#[tokio::test]
async fn a_phone_sees_what_an_agent_has() {
    let mut room = room();
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.wait(SECOND).await;
    let agents = room.events(conn).into_iter().find_map(|event| match event {
        Event::Projects { projects } => projects.plugin_agents,
        _ => None,
    });
    let agents = agents.expect("whose it may see").into_iter();
    let agents: Vec<_> = agents.map(|agent| (agent.kind, agent.name)).collect();
    assert_eq!(
        agents,
        [
            ("claude".to_owned(), "Claude Code".to_owned()),
            ("codex".to_owned(), "Codex".to_owned())
        ]
    );

    let items = page(&mut room, conn).await;
    // (It is read again when somebody opens it.)
    let reads = std::mem::take(&mut room.engine.state().agent_reads);
    assert_eq!(reads, [(claude(), AgentRead::Again)]);
    let [plugin, server, skill, helper] = &items[..] else {
        panic!("{items:?}")
    };
    let expected = PluginItem {
        id: plugin.id.clone(),
        group: KitGroup::Plugin,
        name: "Maps".into(),
        line: "Finds the way".into(),
        picture: KitPicture {
            key: plugin.picture.key.clone(),
            drawing: KitDrawing::Letter,
        },
        is_on: Some(true),
        is_problem: None,
        is_busy: None,
        newer: Some("2".into()),
        needs_sign_in: None,
        removal: Some(Removal::default()),
    };
    assert_eq!(*plugin, expected);
    assert!(plugin.picture.key.is_some());
    assert_eq!(
        (server.name.as_str(), server.needs_sign_in),
        ("Mail", Some(true))
    );
    assert_eq!((skill.group, skill.is_on), (KitGroup::Skill, None));
    assert_eq!((&*skill.name, &*skill.line), ("letters", "Writes letters"));
    assert_eq!((&*helper.name, &*helper.line), ("scout", "Looks around"));
    let trash = |others: &[&str]| {
        Some(Removal {
            is_to_trash: true,
            others: others.iter().map(|&other| other.to_owned()).collect(),
        })
    };
    assert_eq!(skill.removal, trash(&["Codex"]));
    assert_eq!(
        (helper.group, &helper.removal),
        (KitGroup::Helper, &trash(&[]))
    );
    // Where something is on that machine is nothing for a phone, nor what the agent is told there.
    let said = format!("{items:?}");
    assert!(
        !said.contains("/home") && !said.contains("Be nice"),
        "{said}"
    );
}

#[tokio::test]
async fn it_hears_what_changes_while_it_looks() {
    let mut room = room();
    let conn = room.phone().await;
    let turned = |is_on| move |has: &mut AgentHas| has.plugins[0].is_on = is_on;
    room.it_has(claude(), turned(false)).await;
    assert_eq!(plugins(&room.events(conn)), []);
    assert_eq!(page(&mut room, conn).await[0].is_on, Some(false));
    room.it_has(claude(), turned(true)).await;
    let [now] = &plugins(&room.events(conn))[..] else {
        panic!("once")
    };
    assert_eq!(now.items[0].is_on, Some(true));
    // Its marketplace was read, something was missed, or the person changed their settings there.
    for count in 0..3 {
        room.engine.state().agents[0].plugins[0].update = Some(format!("3.{count}"));
        match count {
            0 => room.engine.happen(EngineEvent::MarketplacesChanged),
            1 => room.engine.state().changes.push_back(Change::Missed),
            _ => room.engine.state().changes.push_back(Change::Settings),
        }
        room.settle().await;
        room.wait(SECOND).await;
        let now = plugins(&room.events(conn)).pop().expect("the page");
        assert_eq!(now.items[0].newer, Some(format!("3.{count}")));
    }
    // The same again, and another agent's.
    room.it_has(claude(), turned(true)).await;
    room.it_has(codex(), |has| has.plugins.push(maps())).await;
    assert_eq!(plugins(&room.events(conn)), []);
    // It looks at another one, then at none.
    let events = room.ask(conn, &open(Some("codex"))).await;
    assert_eq!(plugins(&events)[0].agent, "codex");
    room.it_has(claude(), turned(false)).await;
    let events = room.ask(conn, &open(None)).await;
    assert_eq!(plugins(&events), []);
    room.it_has(codex(), |has| has.plugins.clear()).await;
    assert_eq!(plugins(&room.events(conn)), []);
}

/// What was read before a change doesn't stand for what is there after it.
#[tokio::test]
async fn an_answer_from_before_a_change_is_not_the_last() {
    let mut room = room();
    let conn = room.phone().await;
    room.is_slow = true;
    room.line(conn, &aere_wire::line(&open(Some("claude"))))
        .await;
    room.it_has(claude(), |has| has.plugins[0].is_on = false)
        .await;
    assert_eq!(room.waits.len(), 1, "one look at a time");
    room.engine.state().agent_reads.clear();
    room.go_on().await;
    let reads = std::mem::take(&mut room.engine.state().agent_reads);
    assert_eq!(reads.last(), Some(&(claude(), AgentRead::No)));
    let last = plugins(&room.events(conn)).pop().expect("the page");
    assert_eq!(last.items[0].is_on, Some(false));
}

#[tokio::test]
async fn an_agent_that_has_nothing_to_show_says_why() {
    let mut room = room();
    let conn = room.phone().await;
    let cases = [
        (AgentPhase::Loading, Some(true), None),
        (
            AgentPhase::Missing,
            None,
            Some("Claude Code isn\u{2019}t on that machine."),
        ),
        (
            AgentPhase::Off,
            None,
            Some("Claude Code is off on that machine."),
        ),
        (
            AgentPhase::Failed {
                why: "Its settings\ncan\u{2019}t be read.".into(),
            },
            None,
            Some("Its settings can\u{2019}t be read."),
        ),
        (
            AgentPhase::Failed {
                why: "no /home/sam/.claude.json".into(),
            },
            None,
            Some("Claude Code can\u{2019}t be read on that machine."),
        ),
    ];
    room.ask(conn, &open(Some("claude"))).await;
    for (phase, is_loading, problem) in cases {
        room.it_has(claude(), |has| has.phase = phase).await;
        let events = room.events(conn);
        let page = &plugins(&events)[0];
        assert_eq!(
            (page.is_loading, page.problem.as_deref()),
            (is_loading, problem)
        );
        assert_eq!(page.items, []);
    }
}

/// What a server said may have an address in it, or a key.
#[tokio::test]
async fn why_a_server_failed_is_told_without_its_address() {
    let mut room = room();
    let conn = room.phone().await;
    room.ask(conn, &open(Some("claude"))).await;
    for (why, line) in [
        ("timed out", "Couldn\u{2019}t connect: timed out"),
        ("connect 10.0.0.5:8080", "Couldn\u{2019}t connect"),
        ("spawn /home/sam/tool", "Couldn\u{2019}t connect"),
        ("bad key abcdef0123456789", "Couldn\u{2019}t connect"),
        ("", "Couldn\u{2019}t connect"),
    ] {
        let state = ServerState::Failed { why: why.into() };
        room.it_has(claude(), |has| {
            has.servers[0].state = state;
            // (So that something is different each time.)
            has.plugins[0].update = Some(why.len().to_string());
        })
        .await;
        let now = plugins(&room.events(conn)).pop().expect("the page");
        assert_eq!(
            (&*now.items[1].line, now.items[1].is_problem),
            (line, Some(true))
        );
    }
}

#[tokio::test]
async fn pictures_come_a_few_at_a_time() {
    let mut room = room();
    let of = |count: usize| AgentPlugin {
        id: format!("p{count}@acme"),
        logo: Some(format!("logo {count}")),
        ..maps()
    };
    let small = |count: usize| SmallPicture {
        png: vec![count as u8].into(),
        is_whole: false,
    };
    {
        let mut state = room.engine.state();
        state.agents[0].plugins = (0..6).map(of).collect();
        state.small_pictures = (0..6).map(|n| (format!("logo {n}"), small(n))).collect();
    }
    let conn = room.phone().await;
    room.is_slow = true;
    room.line(conn, &aere_wire::line(&open(Some("claude"))))
        .await;
    let look = room.waits.pop().expect("the look").await;
    room.host.done(look, room.now);
    room.settle().await;
    assert_eq!(room.waits.len(), 4);
    room.go_on().await;
    assert_eq!(pictures(&room.events(conn)).len(), 6);
}

#[tokio::test]
async fn each_picture_is_sent_once() {
    let mut room = room();
    let logo = || "/home/sam/.secret/logo.svg".to_owned();
    let small = SmallPicture {
        png: vec![1, 2].into(),
        is_whole: true,
    };
    room.engine.state().small_pictures = vec![(logo(), small)];
    let conn = room.phone().await;
    let events = room.ask(conn, &open(Some("claude"))).await;
    let key = plugins(&events)[0].items[0]
        .picture
        .key
        .clone()
        .expect("one");
    assert_eq!(pictures(&events), std::slice::from_ref(&key));
    let sent = events.iter().any(
        |event| matches!(event, Event::KitPicture { png, is_whole: true, .. } if png.0 == [1, 2]),
    );
    assert!(sent);
    room.it_has(claude(), |has| has.plugins[0].is_on = false)
        .await;
    let events = room.events(conn);
    assert_eq!((plugins(&events).len(), pictures(&events).len()), (1, 0));
    let asked = std::mem::take(&mut room.engine.state().asked_pictures);
    assert_eq!(asked, [(None, logo())]);

    // One that can't be had is asked for again, but not at once.
    room.it_has(claude(), |has| has.plugins[0].logo = Some("b".into()))
        .await;
    room.it_has(claude(), |has| has.plugins[0].is_on = true)
        .await;
    assert_eq!(room.engine.state().asked_pictures.len(), 1);
    room.wait(60 * SECOND).await;
    room.it_has(claude(), |has| has.plugins[0].is_on = false)
        .await;
    assert_eq!(room.engine.state().asked_pictures.len(), 2);
}

#[tokio::test]
async fn a_phone_switches_updates_and_removes() {
    let mut room = room();
    let conn = room.phone().await;
    let items = page(&mut room, conn).await;
    let (maps, letters) = (id_of(&items, "Maps"), id_of(&items, "letters"));
    let off = |id| change(id, "claude", &maps, json!({ "turn": { "on": false } }));
    // (The page is as it is now before that is answered.)
    let events = room.ask(conn, &off("a")).await;
    let [
        Event::Plugins { plugins: now },
        Event::Done { problem: None, .. },
    ] = &events[..]
    else {
        panic!("{events:?}")
    };
    assert_eq!(now.items[0].is_on, Some(false));
    // The same press again is answered, not done.
    assert_eq!(room.press(conn, &off("a")).await, None);
    let remove = change("b", "claude", &letters, json!({ "remove": {} }));
    assert_eq!(room.press(conn, &remove).await, None);
    let did = std::mem::take(&mut room.engine.state().did);
    assert_eq!(
        did,
        [
            r#"claude Plugin { id: "maps@acme" } Turn(false)"#,
            r#"claude Skill { folder: "/home/sam/.agents/skills/letters" } Remove"#
        ]
    );

    // An update that does more by itself is asked about, in the words the phone knows.
    room.engine.state().agent_answers = [Ok(Some("Runs a script".into()))].into();
    let update = |id, knows| {
        let update = json!({ "update": { "to": "2", "knows": knows } });
        change(id, "claude", &maps, update)
    };
    let asks = room.press(conn, &update("c", Value::Null)).await;
    let asks = asks.expect("it is asked about");
    assert_eq!(asks, "The new version does more by itself.\nRuns a script");
    assert_eq!(
        room.press(conn, &update("d", "Runs a script".into())).await,
        None
    );
    let did = std::mem::take(&mut room.engine.state().did);
    assert!(
        did[0].ends_with(r#"Update { to: "2", knows: None }"#),
        "{did:?}"
    );
    assert!(did[1].ends_with(r#"Update { to: "2", knows: Some("Runs a script") }"#));
}

#[tokio::test]
async fn what_is_not_there_any_more_is_not_changed() {
    let mut room = room();
    let conn = room.phone().await;
    let maps = id_of(&page(&mut room, conn).await, "Maps");
    room.it_has(claude(), |has| has.plugins.clear()).await;
    let off = change("a", "claude", &maps, json!({ "turn": { "on": false } }));
    let why = room.press(conn, &off).await;
    let gone = "Claude Code doesn\u{2019}t have that any more.";
    assert_eq!(why.as_deref(), Some(gone));
    // (That is what was asked.)
    let remove = change("b", "claude", &maps, json!({ "remove": {} }));
    assert_eq!(room.press(conn, &remove).await, None);
    let other = change("c", "nobody", &maps, json!({ "remove": {} }));
    assert!(room.press(conn, &other).await.is_some());
    assert_eq!(room.engine.state().did, [""; 0]);

    // While nothing is known of the agent, nothing is done.
    for phase in [
        AgentPhase::Loading,
        AgentPhase::Off,
        AgentPhase::Failed { why: "No.".into() },
    ] {
        room.it_has(claude(), |has| has.phase = phase.clone()).await;
        let id = format!("x {phase:?}");
        let remove = change(&id, "claude", &maps, json!({ "remove": {} }));
        assert!(room.press(conn, &remove).await.is_some(), "{phase:?}");
    }
    room.it_has(claude(), |has| has.phase = AgentPhase::Ready)
        .await;

    // Why it can't be is said in the engine's words, but nothing that is only for its log.
    room.it_has(claude(), |has| has.plugins.push(self::maps()))
        .await;
    let no = |code, why: &str| Err(ErrorBody::new(code, why));
    let answers = [
        no(ErrorCode::Conflict, "It is being changed."),
        no(ErrorCode::Internal, "/home/sam/.claude: os error 13"),
        no(
            ErrorCode::BadRequest,
            "git: https://key@example.com said no",
        ),
    ];
    room.engine.state().agent_answers = answers.into();
    let off = |id| change(id, "claude", &maps, json!({ "turn": { "on": false } }));
    let why = room.press(conn, &off("d")).await;
    assert_eq!(why.as_deref(), Some("It is being changed."));
    let why = room.press(conn, &off("e")).await.expect("why");
    assert!(!why.contains("/home"), "{why}");
    let why = room.press(conn, &off("f")).await;
    let said = "Claude Code couldn\u{2019}t do that. Look on that machine.";
    assert_eq!(why.as_deref(), Some(said));
    // Aere's own words are said, whatever the plugin is called.
    room.engine.state().agents[0].plugins[0].title = "CI/CD Maps2024".into();
    let own = "CI/CD Maps2024 is off: it does more by itself than its page said.";
    room.engine.state().agent_answers = [no(ErrorCode::BadRequest, own)].into();
    let why = room.press(conn, &off("g")).await;
    assert_eq!(why.as_deref(), Some(own));
    for harmful in [
        "connect 10.0.0.5",
        "getaddrinfo ENOTFOUND tools.internal",
        "Bearer abcdefghijklmnopqrstuvwx",
        "sk-ant-abcdefgh",
        "it said aGVsbG9Xb3JsZA",
        "no such file: secrets.toml",
    ] {
        room.engine.state().agent_answers = [no(ErrorCode::BadRequest, harmful)].into();
        let why = room.press(conn, &off(harmful)).await;
        assert_eq!(why.as_deref(), Some(said), "{harmful}");
    }
}

/// A long update of one agent holds up neither another agent's nor anything else that the phone asks for.
#[tokio::test]
async fn changes_go_one_after_the_other_only_for_one_agent() {
    let mut room = room();
    let conn = room.phone().await;
    room.it_has(codex(), |has| has.plugins.push(maps())).await;
    let maps = id_of(&page(&mut room, conn).await, "Maps");
    room.is_slow = true;
    let turn = |id, agent, on| {
        let press = change(id, agent, &maps, json!({ "turn": { "on": on } }));
        aere_wire::line(&press)
    };
    room.line(conn, &turn("a", "claude", false)).await;
    room.line(conn, &turn("b", "claude", true)).await;
    room.line(conn, &turn("c", "codex", false)).await;
    assert_eq!(room.waits.len(), 2, "one of each agent's");
    room.go_on().await;
    let did = std::mem::take(&mut room.engine.state().did);
    let did: Vec<_> = did
        .iter()
        .map(|it| (&it[..5], it.contains("(true)")))
        .collect();
    assert_eq!(did, [("claud", false), ("codex", false), ("claud", true)]);
    let done = room
        .events(conn)
        .into_iter()
        .filter_map(|event| match event {
            Event::Done { id, problem: None } => Some(id),
            _ => None,
        });
    assert_eq!(done.collect::<Vec<_>>(), ["a", "c", "b"]);
}

/// What it asked for and isn't begun goes with a phone that is taken out.
#[tokio::test]
async fn a_phone_that_is_taken_out_changes_nothing_more() {
    let mut room = room();
    let conn = room.phone().await;
    let maps = id_of(&page(&mut room, conn).await, "Maps");
    room.is_slow = true;
    for id in ["a", "b"] {
        let press = change(id, "claude", &maps, json!({ "remove": {} }));
        room.line(conn, &aere_wire::line(&press)).await;
    }
    let phone = room.host.gate.devices()[0].id.clone();
    room.host.remove(&phone, room.now);
    room.go_on().await;
    // (The engine hears it too, for the one that is on its way.)
    let state = room.engine.state();
    let over: Vec<_> = state
        .changes_over
        .iter()
        .map(|it| it.load(Ordering::SeqCst))
        .collect();
    assert_eq!(over, [true]);
}

#[tokio::test]
async fn a_change_that_waits_is_dropped_when_nobody_may_come_in() {
    let mut room = room();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    let maps = id_of(&page(&mut room, conn).await, "Maps");
    room.is_slow = true;
    let press = |id| change(id, "claude", &maps, json!({ "turn": { "on": false } }));
    for id in ["a", "b"] {
        room.line(conn, &aere_wire::line(&press(id))).await;
    }
    room.host.share(false, room.now);
    // (The first is on its way to the engine, which doesn't begin it.)
    room.go_on().await;
    assert_eq!(room.engine.state().did, [""; 0]);
    // The same presses are done once it may come in again.
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    room.events(conn);
    for (count, id) in ["a", "b"].into_iter().enumerate() {
        assert_eq!(room.press(conn, &press(id)).await, None);
        assert_eq!(room.engine.state().did.len(), count + 1);
    }
}

#[tokio::test]
async fn another_machine_gets_and_changes_none_of_it() {
    let mut room = room();
    let conn = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    let lists = events.iter().filter_map(|event| match event {
        Event::Projects { projects } => Some(projects.plugin_agents.is_none()),
        _ => None,
    });
    let lists: Vec<_> = lists.collect();
    assert!(!lists.is_empty() && lists.iter().all(|is_none| *is_none));
    let events = room.ask(conn, &open(Some("claude"))).await;
    assert_eq!(plugins(&events), []);
    let remove = change("a", "claude", "x", json!({ "remove": {} }));
    assert!(room.press(conn, &remove).await.is_some());
    let item = json!({ "agentItem": { "project": PROJECT, "item": "plugin/maps", "on": false } });
    let item = asked(json!({ "project": { "id": "b", "_1": item } }));
    assert!(room.press(conn, &item).await.is_some());
    let state = room.engine.state();
    assert!(state.did.is_empty() && state.agent_reads.is_empty());
}

fn settings(events: &[Event]) -> Vec<ProjectSettings> {
    let said = events.iter().filter_map(|event| match event {
        Event::ProjectSettings { settings, .. } => settings.clone(),
        Event::ProjectSetup { settings, .. } => Some(settings.clone()),
        _ => None,
    });
    said.collect()
}

#[tokio::test]
async fn a_projects_settings_have_what_its_agents_bring() {
    let mut room = room();
    let of_claude = |has: AgentHas| Items::of(|agent| (*agent == has.agent).then_some(&has));
    let mut has = has();
    let maps = || AgentItem::Plugin {
        id: "maps@acme".into(),
    };
    has.parts = vec![(maps(), LeftOut::of_plugins(["maps@acme"]))];
    room.engine.state().setup.agents = of_claude(has.clone());
    let conn = room.phone().await;
    let open = asked(json!({ "projectSettings": { "id": "a", "project": PROJECT } }));
    let shown = settings(&room.ask(conn, &open).await);
    let items = shown[0].agent_items.as_deref().expect("they are said");
    let seen: Vec<_> = items
        .iter()
        .map(|it| (&*it.id, it.is_on, &*it.agents))
        .collect();
    let its = ["claude".to_owned()];
    assert!(
        seen.contains(&("plugin/maps", Some(true), &its[..])),
        "{seen:?}"
    );
    assert!(
        seen.contains(&("skill/letters", None, &its[..])),
        "{seen:?}"
    );
    // Each agent is asked first if that wasn't done lately.
    let reads = std::mem::take(&mut room.engine.state().agent_reads);
    assert_eq!(
        reads,
        [(claude(), AgentRead::Lately), (codex(), AgentRead::Lately)]
    );

    let turn = |id: &str, item: &str| {
        let item = json!({ "agentItem": { "project": PROJECT, "item": item, "on": false } });
        asked(json!({ "project": { "id": id, "_1": item } }))
    };
    assert_eq!(room.press(conn, &turn("b", "plugin/maps")).await, None);
    assert_eq!(
        room.engine.state().did,
        [r#"TurnOfAgents(Plugin, "maps", false)"#]
    );
    assert!(room.press(conn, &turn("c", "theme/maps")).await.is_some());

    // It is off in the project, and a plugin of the project's own has a picture.
    {
        let mut state = room.engine.state();
        let off = [(claude(), LeftOut::of_plugins(["maps@acme"]))];
        state.setup.context.agents_off = off.into_iter().collect();
        state.setup.context.plugins = vec![loft_protocol::ProjectPlugin {
            id: "acme".into(),
            name: "Acme".into(),
            logo: Some("its logo".into()),
            ..Default::default()
        }];
        state.asked_pictures.clear();
        let small = SmallPicture {
            png: vec![7].into(),
            is_whole: false,
        };
        state.small_pictures = vec![("its logo".into(), small)];
    }
    room.events(conn);
    room.it_has(claude(), |_| {}).await;
    room.wait(5 * SECOND).await;
    let events = room.events(conn);
    let shown = settings(&events).pop().expect("said again");
    let items = shown.agent_items.expect("they are said");
    let maps = items.iter().find(|it| it.id == "plugin/maps").expect("it");
    assert_eq!((maps.is_on, &maps.without[..]), (Some(false), &its[..]));
    let key = shown.parts.expect("its parts")[0].picture.clone();
    let key = key.and_then(|picture| picture.key).expect("a picture");
    assert_eq!(pictures(&events), [key]);
    let of = PROJECT
        .parse()
        .map(loft_protocol::ProjectId)
        .expect("an id");
    let asked = room.engine.state().asked_pictures.clone();
    assert!(asked.contains(&(Some(of), "its logo".into())), "{asked:?}");

    // It changed, at the agent.
    has.plugins[0].slug = "roads".into();
    has.plugins[0].title = "Roads".into();
    room.engine.state().setup.agents = of_claude(has);
    room.events(conn);
    room.it_has(claude(), |_| {}).await;
    room.wait(5 * SECOND).await;
    let shown = settings(&room.events(conn));
    let items = shown.last().expect("said again").agent_items.as_deref();
    assert!(
        items
            .expect("they are said")
            .iter()
            .any(|it| it.name == "Roads")
    );
}

#[tokio::test]
async fn what_is_being_done_is_seen() {
    let mut room = room();
    let conn = room.phone().await;
    page(&mut room, conn).await;
    let item = AgentItem::Plugin {
        id: "maps@acme".into(),
    };
    room.it_has(claude(), |has| {
        has.busy = vec![AgentBusy::Updating { item }]
    })
    .await;
    let now = plugins(&room.events(conn)).pop().expect("the page");
    assert_eq!(now.items[0].is_busy, Some(true));
}
