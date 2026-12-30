//! How a project is set up, as a phone shows and changes it, and the projects that were put away.

use std::time::Duration;

use aere_wire::{
    AllowedRule, DeviceKind, Event, KitDrawing, Project as WireProject, ProjectPart,
    ProjectSettings,
};
use loft_protocol::project_kit::{Setup, SetupFolder};
use loft_protocol::{
    Allowed, ErrorBody, ErrorCode, Event as EngineEvent, ProjectId, ProjectPlugin, ProjectSkill,
    ProjectTool, Request, ToolSignIn, WorkFolder,
};
use serde_json::{Value, json};

use super::devices::asked;
use super::fake::{CHATS, COORDINATOR, PROJECT, coordinator, project};
use super::room::{Phone, Room};

const SECOND: Duration = Duration::from_secs(1);
const OTHER: &str = "ab12cd34-0000-4000-8000-0000000000dd";
const NONE: &str = "00000000-0000-0000-0000-000000000000";

fn change(id: &str, change: Value) -> aere_wire::Request {
    asked(json!({ "project": { "id": id, "_1": change } }))
}

fn part(id: &str, change: Value) -> aere_wire::Request {
    let change = json!({ "project": PROJECT, "part": id, "_2": change });
    self::change(id, json!({ "part": change }))
}

fn open(id: &str, project: &str) -> aere_wire::Request {
    asked(json!({ "projectSettings": { "id": id, "project": project } }))
}

/// What is said of how that project is set up, in answer or by itself.
fn setups(events: Vec<Event>) -> (Vec<Option<ProjectSettings>>, Vec<ProjectSettings>) {
    let (mut answers, mut news) = (Vec::new(), Vec::new());
    for event in events {
        match event {
            Event::ProjectSettings { settings, .. } => answers.push(settings),
            Event::ProjectSetup { project, settings } => {
                assert_eq!(project, PROJECT.parse().expect("an id"));
                news.push(settings);
            }
            _ => {}
        }
    }
    (answers, news)
}

fn tool(id: &str, name: &str) -> ProjectTool {
    ProjectTool {
        id: id.into(),
        name: name.into(),
        target: "npx maps --key-file /secret/place".into(),
        is_web: false,
        plugin: None,
        key_names: vec!["MAPS_KEY".into()],
        is_on: true,
        tool_count: Some(2),
        problem: None,
        sign_in: ToolSignIn::default(),
        moved_from: Vec::new(),
    }
}

fn setup(room: &Room) -> Setup {
    let folder = |path: std::path::PathBuf, is_git| WorkFolder {
        path: path.to_string_lossy().into_owned(),
        own_copy: is_git,
        is_git,
    };
    let folders = [
        (folder(room.home.join("code/app"), true), false),
        (folder("/disk/old".into(), false), true),
    ];
    let mut setup = Setup {
        folders: folders
            .map(|(folder, is_missing)| SetupFolder { folder, is_missing })
            .into(),
        allowed: vec![
            Allowed::Edit,
            Allowed::Command {
                command: "make \u{202E}all".into(),
                folder: "/code/app".into(),
            },
        ],
        ..Setup::default()
    };
    setup.context.plugins = vec![ProjectPlugin {
        id: "acme".into(),
        name: "Acme".into(),
        description: String::new(),
        logo: None,
        from: "Claude Code".into(),
        is_on: true,
        brings: "Tools and 4 skills".into(),
        has_update: false,
    }];
    let its = ProjectTool {
        plugin: Some("acme".into()),
        ..tool("t0", "Its own")
    };
    let broken = ProjectTool {
        problem: Some("no\nsuch program".into()),
        ..tool("t1", "Maps")
    };
    setup.context.tools = vec![its, broken];
    setup.context.skills = vec![ProjectSkill {
        also_in: Vec::new(),
        id: "letters".into(),
        name: "letters".into(),
        description: "About letters".into(),
        is_on: false,
        problem: None,
        path: "/secret/place".into(),
    }];
    setup
}

#[tokio::test]
async fn a_phone_sees_how_a_project_is_set_up() {
    let mut room = Room::new();
    let setup = setup(&room);
    room.engine.state().setup = setup;
    let conn = room.phone().await;
    let (answers, news) = setups(room.ask(conn, &open("a", PROJECT)).await);
    assert!(news.is_empty(), "that is what it was told");
    let [Some(shown)] = &answers[..] else {
        panic!("{answers:?}")
    };
    let folders = shown.folders.as_ref().expect("the folders").iter();
    let code = format!("~{}code", std::path::MAIN_SEPARATOR);
    let folders = folders.map(|one| (&*one.name, &*one.line, one.own_copy, one.is_missing));
    assert_eq!(
        folders.collect::<Vec<_>>(),
        [
            ("app", &*code, Some(true), None),
            ("old", "/disk", None, Some(true))
        ]
    );
    let drawing = |kind: &str| match kind {
        "plugin" => KitDrawing::Letter,
        "tool" => KitDrawing::Plug,
        _ => KitDrawing::Skill,
    };
    let part = |id: &str, kind: &str, name: &str, line: &str, is_on, is_problem| ProjectPart {
        id: id.into(),
        kind: kind.into(),
        name: name.into(),
        line: line.into(),
        is_on,
        is_problem,
        picture: Some(drawing(kind).into()),
    };
    assert_eq!(
        shown.parts.as_deref().expect("its parts"),
        [
            part(
                "plugin.acme",
                "plugin",
                "Acme",
                "2 tools and 4 skills",
                true,
                None
            ),
            part(
                "tool.t1",
                "tool",
                "Maps",
                "Couldn\u{2019}t start: no such program",
                true,
                Some(true)
            ),
            part(
                "skill.letters",
                "skill",
                "letters",
                "About letters",
                false,
                None
            ),
        ]
    );
    let names: Vec<_> = shown.allowed.iter().flatten().map(|it| &*it.name).collect();
    assert_eq!(names[0], "Edit files");
    assert!(names[1].starts_with("Run make ") && names[1].ends_with(" in /code/app"));
    assert!(!names[1].contains('\u{202E}'));
    assert!(!format!("{shown:?}").contains("secret"), "{shown:?}");
}

#[tokio::test]
async fn a_phone_hears_what_changes_of_the_project_it_has_open() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let project_id = || ProjectId(PROJECT.into());
    let change = |room: &Room, words: &str| {
        room.engine.state().instructions = words.into();
        let project_id = project_id();
        room.engine
            .happen(EngineEvent::ProjectContextChanged { project_id });
    };
    // It didn't ask.
    change(&room, "Be brief");
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(setups(room.events(conn)), Default::default());

    let (answers, _) = setups(room.ask(conn, &open("a", PROJECT)).await);
    assert_eq!(answers[0].as_ref().expect("it").instructions, "Be brief");
    change(&room, "Be kind");
    room.engine.state().setup.allowed = vec![Allowed::Read];
    let project_id = project_id();
    room.engine
        .happen(EngineEvent::AllowedChanged { project_id });
    room.settle().await;
    room.wait(SECOND).await;
    let (_, news) = setups(room.events(conn));
    let [new] = &news[..] else {
        panic!("once: {news:?}")
    };
    assert_eq!(new.instructions, "Be kind");
    assert_eq!(new.allowed.as_ref().map(Vec::len), Some(1));
    // Said once more, it is nothing new.
    change(&room, "Be kind");
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(setups(room.events(conn)).1, []);

    // Its page was closed there.
    let (answers, _) = setups(room.ask(conn, &open("", NONE)).await);
    assert_eq!(answers, [None]);
    change(&room, "Be quick");
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(setups(room.events(conn)), Default::default());
}

#[tokio::test]
async fn a_phone_changes_how_a_project_is_set_up() {
    let mut room = Room::new();
    let (setup, home) = (setup(&room), room.home.clone());
    room.engine.state().setup = setup;
    room.engine.state().threads.push(coordinator(PROJECT));
    let conn = room.phone().await;
    let app = home.join("code/app").to_string_lossy().into_owned();
    let folder = |path: &str, does: Value| {
        let change = json!({ "project": PROJECT, "path": path, "_2": does });
        self::change("f", json!({ "folder": change }))
    };
    let icon = |icon: &str| change("i", json!({ "icon": { "project": PROJECT, "_1": icon } }));
    // (On a Mac the way to the temporary folder goes through a link.)
    let other = loft_config::canonicalize(home.join("code/other")).expect("it is there");
    let other = other.to_string_lossy().into_owned();
    let over = json!({ "newCoordinator": { "project": PROJECT, "chat": COORDINATOR } });
    let turn = |on: bool| json!({ "turn": { "on": on } });
    let remove = || json!({ "remove": {} });
    let mut asks = vec![
        (
            icon("stamp:star:red"),
            "Icon(Stamp { shape: Star, ink: Red })".to_owned(),
        ),
        (
            folder("~/code/other", json!({ "add": {} })),
            format!("AddFolder({other:?})"),
        ),
        (
            folder(&app, json!({ "ownCopy": { "_0": false } })),
            format!("OwnCopy({app:?}, false)"),
        ),
        (folder(&app, remove()), format!("RemoveFolder({app:?})")),
        (
            part("tool.t1", turn(false)),
            "Turn(Tool(\"t1\"), false)".into(),
        ),
        (
            part("plugin.acme", turn(true)),
            "Turn(Plugin(\"acme\"), true)".into(),
        ),
        (
            part("skill.letters", remove()),
            "Remove(Skill(\"letters\"))".into(),
        ),
        (
            change("n", over),
            format!("NewCoordinator(ThreadId({COORDINATOR:?}))"),
        ),
    ];
    for (at, (ask, does)) in asks.drain(..).enumerate() {
        // (Each press has an id of its own.)
        let mut ask = serde_json::to_value(&ask).expect("it travels");
        ask["project"]["id"] = json!(format!("press {at}"));
        assert_eq!(room.press(conn, &asked(ask)).await, None, "{does}");
        assert_eq!(std::mem::take(&mut room.engine.state().did), [does]);
    }

    // What can't be done is said, and nothing is changed.
    let picture = icon("picture\nAAAA");
    assert_eq!(
        room.press(conn, &picture).await.as_deref(),
        Some("Pick that icon on that machine itself.")
    );
    let hidden = folder("~/.ssh", json!({ "add": {} }));
    std::fs::create_dir_all(home.join(".ssh")).expect("a folder");
    assert_eq!(
        room.press(conn, &hidden).await.as_deref(),
        Some(crate::folders::NOT_OFFERED)
    );
    let why = room.press(conn, &part("mystery.x", turn(true))).await;
    assert!(why.is_some());
    assert_eq!(room.press(conn, &part("mystery.y", remove())).await, None);
    let no = ErrorBody::new(ErrorCode::Conflict, "It moved here from your agents.");
    room.engine.state().refuses = Some(("Remove", no));
    assert_eq!(
        room.press(conn, &part("tool.t2", remove()))
            .await
            .as_deref(),
        Some("It moved here from your agents.")
    );
    let broke = ErrorBody::new(ErrorCode::Internal, "disk /secret/place is full");
    room.engine.state().refuses = Some(("Remove", broke));
    assert_eq!(
        room.press(conn, &part("tool.t3", remove()))
            .await
            .as_deref(),
        Some(crate::jobs::CANT_DO)
    );
    assert!(room.engine.state().did.is_empty());
}

/// It shows what it wants the project to be until the answer is there: what it is by then comes before that.
#[tokio::test]
async fn what_is_allowed_is_taken_back_from_a_phone() {
    let mut room = Room::new();
    let setup = setup(&room);
    room.engine.state().setup = setup;
    let conn = room.phone().await;
    let (answers, _) = setups(room.ask(conn, &open("a", PROJECT)).await);
    let allowed = answers
        .into_iter()
        .flatten()
        .next()
        .and_then(|it| it.allowed);
    let [edit, make]: [AllowedRule; 2] = allowed.expect("a list").try_into().expect("two");
    assert_ne!(edit.id, make.id);
    let ask = |id: &str, rule: &str| {
        change(
            id,
            json!({ "disallow": { "project": PROJECT, "rule": rule } }),
        )
    };
    let events = room.ask(conn, &ask("d", &make.id)).await;
    let done = events
        .iter()
        .position(|it| matches!(it, Event::Done { .. }));
    let new = events.iter().position(|event| match event {
        Event::ProjectSetup { settings, .. } => settings.allowed == Some(vec![edit.clone()]),
        _ => false,
    });
    assert!(new.is_some() && new < done, "{events:?}");
    // Nor twice.
    assert_eq!(room.press(conn, &ask("e", &make.id)).await, None);
    let did = room.engine.state().did.clone();
    assert_eq!(did.len(), 1, "{did:?}");
}

#[tokio::test]
async fn another_machine_sets_no_project_up() {
    let mut room = Room::new();
    let conn = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    room.events(conn);
    let (answers, _) = setups(room.ask(conn, &open("a", PROJECT)).await);
    assert_eq!(answers, [None]);
    for (id, what) in [
        ("a", json!({ "unarchive": { "project": PROJECT } })),
        (
            "b",
            json!({ "icon": { "project": PROJECT, "_1": "stamp:star:red" } }),
        ),
        (
            "c",
            json!({ "newCoordinator": { "project": PROJECT, "chat": COORDINATOR } }),
        ),
        (
            "d",
            json!({ "folder": { "project": PROJECT, "path": "~/code", "_2": { "add": {} } } }),
        ),
        (
            "e",
            json!({ "part": { "project": PROJECT, "part": "tool.a", "_2": { "remove": {} } } }),
        ),
        (
            "f",
            json!({ "disallow": { "project": PROJECT, "rule": "a" } }),
        ),
    ] {
        let why = room.press(conn, &change(id, what)).await;
        assert!(why.is_some(), "{id}");
    }
    assert!(room.engine.state().did.is_empty() && room.engine.told().is_empty());
}

fn away(events: Vec<Event>) -> Vec<Option<Vec<WireProject>>> {
    let lists = events.into_iter().filter_map(|event| match event {
        Event::Projects { projects } => Some(projects.archived),
        _ => None,
    });
    lists.collect()
}

#[tokio::test]
async fn projects_that_were_put_away_are_listed_brought_back_and_removed() {
    let mut room = Room::new();
    let put_away = |id: &str, name: &str| {
        let mut one = project(id, name, "/code/old");
        one.is_archived = true;
        one
    };
    room.engine.state().projects.push(put_away(OTHER, "Shed"));
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    let said = away(room.events(conn)).into_iter().flatten().next();
    let said = said.expect("they are said");
    let [shed] = &said[..] else {
        panic!("{said:?}")
    };
    assert_eq!((&*shed.name, &*shed.folder_line), ("Shed", ""));
    assert!(shed.icon.is_some() && shed.threads.is_empty());

    // Another change of the list doesn't say them again.
    let mut named = room.engine.state().projects[0].clone();
    named.name = "Another".into();
    let project = named.clone();
    room.engine.happen(EngineEvent::ProjectUpdated { project });
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(away(room.events(conn)), [None]);

    // Such a one is only brought back or removed.
    let project_id = ProjectId(OTHER.into());
    room.engine.told();
    let icon = json!({ "icon": { "project": OTHER, "_1": "stamp:star:red" } });
    assert!(room.press(conn, &change("a", icon)).await.is_some());
    let back = |id: &str, project: &str| change(id, json!({ "unarchive": { "project": project } }));
    assert_eq!(room.press(conn, &back("b", OTHER)).await, None);
    let remove = json!({ "remove": { "project": OTHER } });
    assert_eq!(room.press(conn, &change("c", remove)).await, None);
    assert_eq!(
        room.engine.told(),
        [
            Request::ArchiveProject {
                project_id: project_id.clone(),
                archived: false
            },
            Request::RemoveProject { project_id }
        ]
    );
    // One that is open is so already, and the chats' own is none.
    assert_eq!(room.press(conn, &back("d", PROJECT)).await, None);
    for (id, gone) in [("e", CHATS), ("f", "ab12cd34-0000-4000-8000-0000000000ff")] {
        assert!(room.press(conn, &back(id, gone)).await.is_some());
    }
    assert!(room.engine.told().is_empty());

    // The last one is back.
    named.id = ProjectId(OTHER.into());
    let project = named;
    room.engine.happen(EngineEvent::ProjectUpdated { project });
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(away(room.events(conn)), [Some(Vec::new())]);
}
