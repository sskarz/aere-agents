// Added for Aere Agents.
//! What agents remember and what they made, on a phone.

use std::time::Duration;

use aere_wire::{
    ArtifactAsk, ArtifactCard, ArtifactItem, ArtifactState, CHANGED_MEANWHILE, Card, CardKind,
    DeviceKind, Event, Id, MAX_PART_BYTES, NoteGroup, Notes,
};
use loft_protocol::{
    ArtifactId, ArtifactKind, ErrorBody, ErrorCode, Event as EngineEvent, ItemBody, ItemStatus,
    ProjectId, Request,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::devices::asked;
use super::fake::{CHAT, CHATS, PLAIN, PROJECT, item, note};
use super::room::{Phone, Room};
use crate::engine::{Change, MadeThing, MadeVersion};
use crate::host::Out;
use crate::notes::{GONE, NOT_OPEN};

const SECOND: Duration = Duration::from_secs(1);
const MADE: &str = "ab12cd34-0000-4000-8000-0000000000f1";
const OTHER: &str = "ab12cd34-0000-4000-8000-0000000000f2";
const NOBODYS: &str = "ab12cd34-0000-4000-8000-0000000000ff";

fn change_note(id: &str, change: Value) -> aere_wire::Request {
    asked(json!({ "changeNote": { "id": id, "_1": change } }))
}

fn notes_in(events: Vec<Event>) -> Vec<Notes> {
    let notes = events.into_iter().filter_map(|event| match event {
        Event::Notes { notes } => Some(notes),
        _ => None,
    });
    notes.collect()
}

async fn follow_notes(room: &mut Room, conn: u64) -> Notes {
    let ask = asked(json!({ "notes": { "_0": true } }));
    let mut said = notes_in(room.ask(conn, &ask).await);
    assert_eq!(said.len(), 1);
    said.remove(0)
}

async fn text_of(room: &mut Room, conn: u64, owner: &str, file: &str) -> Option<String> {
    let ask = asked(json!({ "note": { "id": "r", "owner": owner, "file": file } }));
    let mut events = room.ask(conn, &ask).await.into_iter();
    let text = events.find_map(|event| match event {
        Event::Note { id, text } if id == "r" => Some(text),
        _ => None,
    });
    text.expect("an answer")
}

fn lines(group: &NoteGroup) -> Vec<(&str, &str)> {
    let notes = group.notes.iter();
    notes
        .map(|note| (note.name.as_str(), note.by.as_str()))
        .collect()
}

fn saves(room: &Room) -> usize {
    let state = room.engine.state();
    let saves = |request: &&Request| matches!(request, Request::SaveNote { .. });
    state.asked.iter().filter(saves).count()
}

#[tokio::test]
async fn a_phone_that_follows_notes_hears_of_each_change_once() {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        let mut rule = note(PROJECT, "units.md", "Kelvin");
        (rule.info.is_rule, rule.info.by) = (true, Some("the person".into()));
        let mut plain = note(CHATS, "tea.md", "Green");
        plain.info.by = Some("chat (Codex)".into());
        let mut outside = note(PROJECT, "hand.md", "By hand");
        outside.info.by = None;
        state.notes = vec![
            rule,
            note(PROJECT, "grid.md", "Twelve wide"),
            outside,
            plain,
        ];
    }
    let conn = room.phone().await;
    // Nobody asked yet.
    let is_list = |request: &Request| matches!(request, Request::ListNotes { .. });
    assert!(!room.engine.state().asked.iter().any(is_list));

    let notes = follow_notes(&mut room, conn).await;
    assert!(notes.is_on);
    assert_eq!(notes.groups.len(), 1);
    assert_eq!(notes.groups[0].id, Id::NO_PROJECT);
    assert_eq!(lines(&notes.groups[0]), [("tea", "Saved by Codex")]);
    let projects = notes.projects.expect("the projects'");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, PROJECT.parse().unwrap());
    let expected = [
        ("units", "Your rule"),
        ("grid", "Saved by t3 (Codex)"),
        ("hand", "Changed outside Aere"),
    ];
    assert_eq!(lines(&projects[0]), expected);
    let grid = &projects[0].notes[1];
    assert_eq!(
        (grid.line.as_str(), grid.changed),
        ("Twelve wide", Some(2.5))
    );
    assert_eq!(
        (projects[0].notes[0].is_rule, grid.is_rule),
        (Some(true), None)
    );

    let project_id = ProjectId(PROJECT.into());
    let changed = EngineEvent::NotesChanged { project_id };
    room.engine.happen(changed.clone());
    room.settle().await;
    room.wait(SECOND).await;
    // It is as it was.
    assert_eq!(notes_in(room.events(conn)), []);
    room.engine.state().notes[1].info.description = "Ten wide".into();
    room.engine.happen(changed.clone());
    room.engine.happen(changed.clone());
    room.settle().await;
    room.wait(SECOND).await;
    let said = notes_in(room.events(conn));
    assert_eq!(said.len(), 1);
    let line = &said[0].projects.as_ref().unwrap()[0].notes[1].line;
    assert_eq!(line, "Ten wide");

    room.ask(conn, &asked(json!({ "notes": { "_0": false } })))
        .await;
    room.engine.state().asked.clear();
    room.engine.happen(changed);
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(notes_in(room.events(conn)), []);
    assert!(!room.engine.state().asked.iter().any(is_list));
}

/// Some projects could be said, one couldn't.
#[tokio::test]
async fn notes_that_couldnt_be_read_are_asked_for_again() {
    let mut room = Room::new();
    room.engine.state().notes = vec![note(PROJECT, "grid.md", "Twelve wide")];
    let conn = room.phone().await;
    let busy = ErrorBody::new(ErrorCode::Internal, "the disk is busy");
    room.engine.state().refuses = Some((PROJECT, busy));
    let notes = follow_notes(&mut room, conn).await;
    // Not said as one that has none.
    assert_eq!(notes.projects.map(|all| all.len()), Some(0));
    room.wait(Duration::from_secs(6)).await;
    let said = notes_in(room.events(conn));
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].projects.as_ref().unwrap()[0].notes.len(), 1);
}

#[tokio::test]
async fn a_phone_reads_and_writes_a_note() {
    let mut room = Room::new();
    let long = note(PROJECT, "grid.md", "Twelve wide");
    room.engine.state().notes = vec![long];
    let conn = room.phone().await;
    follow_notes(&mut room, conn).await;
    let text = text_of(&mut room, conn, PROJECT, "grid.md").await;
    assert_eq!(text.as_deref(), Some("Twelve wide"));
    for (owner, file) in [
        (PROJECT, "none.md"),
        (NOBODYS, "grid.md"),
        (PROJECT, aere_notes::INDEX),
    ] {
        assert_eq!(text_of(&mut room, conn, owner, file).await, None);
    }

    let save = json!({ "save": {
        "owner": PROJECT, "file": "grid.md", "name": " Grid ", "text": "Ten wide\n", "was": "Twelve wide",
    } });
    let events = room.ask(conn, &change_note("a", save)).await;
    // The list is there before the answer: until then the phone shows what it wants it to be.
    let (list, done) = (
        events
            .iter()
            .position(|it| matches!(it, Event::Notes { .. })),
        events
            .iter()
            .position(|it| matches!(it, Event::Done { .. })),
    );
    assert!(list.is_some() && list < done, "{events:?}");
    let problem = None;
    let id = "a".to_owned();
    assert_eq!(events[done.unwrap()], Event::Done { id, problem });
    let said = notes_in(events);
    let grid = &said[0].projects.as_ref().unwrap()[0].notes[0];
    let shown = (grid.name.as_str(), grid.line.as_str(), grid.by.as_str());
    assert_eq!(shown, ("Grid", "Ten wide", "Saved by you"));

    // An agent wrote meanwhile: the person is asked, and says that theirs counts.
    room.engine.state().notes[0].body = "Nine wide".into();
    let save = |was: Option<&str>, text: &str| {
        let mut save = json!({ "owner": PROJECT, "file": "grid.md", "name": "Grid", "text": text });
        if let Some(was) = was {
            save["was"] = was.into();
        }
        json!({ "save": save })
    };
    let problem = room
        .press(conn, &change_note("b", save(Some("Ten wide"), "Eight")))
        .await;
    assert_eq!(problem.as_deref(), Some(CHANGED_MEANWHILE));
    assert_eq!(room.engine.state().notes[0].body, "Nine wide");
    // In the very moment between the look and the saving.
    room.engine.state().overtaken_by = Some("Seven wide");
    let problem = room
        .press(conn, &change_note("c", save(Some("Nine wide"), "Eight")))
        .await;
    assert_eq!(problem.as_deref(), Some(CHANGED_MEANWHILE));
    assert_eq!(room.engine.state().notes[0].body, "Seven wide");
    room.engine.state().overtaken_by = Some("Six wide");
    let problem = room
        .press(conn, &change_note("d", save(None, "Eight")))
        .await;
    assert_eq!(problem, None);
    assert_eq!(room.engine.state().notes[0].body, "Eight");
}

/// The phone has no field for either.
#[tokio::test]
async fn what_a_phone_doesnt_show_of_a_note_stays_as_it_was() {
    let mut room = Room::new();
    let mut rule = note(PROJECT, "units.md", "Kelvin");
    rule.info.is_rule = true;
    rule.info.description = "For temperatures".into();
    room.engine.state().notes = vec![rule];
    let conn = room.phone().await;
    let save = json!({ "save": {
        "owner": PROJECT, "file": "units.md", "name": "Units", "text": "Celsius", "was": "Kelvin",
    } });
    assert_eq!(room.press(conn, &change_note("a", save)).await, None);
    let state = room.engine.state();
    let info = &state.notes[0].info;
    assert!(info.is_rule);
    assert_eq!(info.description, "For temperatures");
}

#[tokio::test]
async fn a_new_note_is_saved_once_and_needs_words() {
    let mut room = Room::new();
    // No chat was begun outside projects yet.
    room.engine
        .state()
        .projects
        .retain(|one| one.id.as_str() != CHATS);
    room.engine
        .state()
        .threads
        .retain(|one| one.id.as_str() != PLAIN);
    let conn = room.phone().await;
    let notes = follow_notes(&mut room, conn).await;
    assert_eq!(notes.groups[0].id, Id::NO_PROJECT);
    assert_eq!(notes.groups[0].notes, []);

    let new = |name: &str, text: &str| json!({ "save": { "owner": Id::NO_PROJECT, "name": name, "text": text } });
    let events = room
        .ask(conn, &change_note("a", new("", "Green tea\nNever black")))
        .await;
    let said = notes_in(events);
    let last = said.last().expect("the notes");
    assert_eq!(lines(&last.groups[0]), [("Green tea", "Saved by you")]);
    assert_eq!(room.engine.state().notes[0].project, CHATS);
    // Asked again, as the answer was lost with the connection and the machine started anew.
    let again = change_note("b", new("Green tea", "Green tea\nNever black"));
    assert_eq!(room.press(conn, &again).await, None);
    assert_eq!(saves(&room), 1);
    // Only a name says something too.
    assert_eq!(
        room.press(conn, &change_note("c", new("Kelvin", " ")))
            .await,
        None
    );
    assert_eq!(room.engine.state().notes[0].body, "Kelvin");

    let long = "x".repeat(aere_notes::MAX_NOTE_BYTES + 1);
    for (id, name, text) in [("d", " ", "\n"), ("e", "Long", long.as_str())] {
        let problem = room.press(conn, &change_note(id, new(name, text))).await;
        assert!(problem.is_some(), "{id}");
    }
    assert_eq!(saves(&room), 2);
}

#[tokio::test]
async fn a_phone_deletes_a_note_and_takes_it_back() {
    let mut room = Room::new();
    room.engine.state().notes = vec![note(PROJECT, "grid.md", "Twelve wide")];
    let conn = room.phone().await;
    let of = |what: &str| json!({ (what): { "owner": PROJECT, "file": "grid.md" } });
    for id in ["a", "b"] {
        // The second time there is nothing left to do.
        let problem = room.press(conn, &change_note(id, of("delete"))).await;
        assert_eq!(problem, None);
        assert!(room.engine.state().notes[0].is_gone);
    }
    for id in ["c", "d"] {
        let problem = room.press(conn, &change_note(id, of("putBack"))).await;
        assert_eq!(problem, None);
        assert!(!room.engine.state().notes[0].is_gone);
    }
    let none = json!({ "putBack": { "owner": PROJECT, "file": "never.md" } });
    let problem = room.press(conn, &change_note("e", none)).await;
    assert_eq!(problem.as_deref(), Some(GONE));
}

/// A phone doesn't show it.
#[tokio::test]
async fn the_index_isnt_a_note() {
    let mut room = Room::new();
    let index = note(PROJECT, aere_notes::INDEX, "All of them");
    let mut gone = index.clone();
    gone.is_gone = true;
    room.engine.state().notes = vec![index, gone];
    let conn = room.phone().await;
    for file in [aere_notes::INDEX, "memory.md"] {
        assert_eq!(text_of(&mut room, conn, PROJECT, file).await, None);
    }
    let file = aere_notes::INDEX;
    let save = json!({ "save": { "owner": PROJECT, "file": file, "name": "x", "text": "y" } });
    let put = json!({ "putBack": { "owner": PROJECT, "file": file } });
    let delete = json!({ "delete": { "owner": PROJECT, "file": file } });
    for (id, change, problem) in [
        ("a", save, Some(GONE)),
        ("b", put, Some(GONE)),
        ("c", delete, None),
    ] {
        let said = room.press(conn, &change_note(id, change)).await;
        assert_eq!(said.as_deref(), problem);
    }
    let state = room.engine.state();
    assert_eq!(
        (state.notes[0].body.as_str(), state.notes[0].is_gone),
        ("All of them", false)
    );
}

#[tokio::test]
async fn a_phone_turns_remembering_off_and_on() {
    let mut room = Room::new();
    let conn = room.phone().await;
    assert!(follow_notes(&mut room, conn).await.is_on);
    for (id, on) in [("a", false), ("b", true)] {
        let remember = json!({ "remember": { "_0": on } });
        let events = room.ask(conn, &change_note(id, remember)).await;
        assert!(events.contains(&Event::Done {
            id: id.into(),
            problem: None
        }));
        assert_eq!(room.engine.state().forgets, !on);
        let said = notes_in(events);
        assert_eq!(said.iter().map(|it| it.is_on).collect::<Vec<_>>(), [on]);
    }
}

fn made(project: &str, title: &str, versions: u32) -> MadeThing {
    let stamp = format!("v{versions}");
    let versions = (1..=versions).rev().map(|version| MadeVersion {
        version,
        by: "t3".into(),
        note: "Dearer".into(),
        at_ms: 1_500 * i64::from(version),
        file: "index.html".into(),
        view: "index.html".into(),
        stamp: format!("v{version}"),
    });
    MadeThing {
        project: ProjectId(project.into()),
        title: title.into(),
        kind: ArtifactKind::Page,
        versions: versions.collect(),
        is_alone: false,
        picture: None,
        stamp,
        change: None,
        comments: Vec::new(),
        is_working: false,
    }
}

fn uuid(id: &str) -> Uuid {
    id.parse().expect("an id")
}

fn with_artifacts() -> Room {
    let room = Room::new();
    let big = vec![7; MAX_PART_BYTES + 10];
    let files = vec![("index.html", b"<p>Ten</p>".to_vec()), ("big.js", big)];
    let mut prices = made(PROJECT, "Prices", 2);
    prices.picture = Some(vec![1, 2, 3]);
    room.engine.state().made = vec![
        (uuid(MADE), prices, files),
        (uuid(OTHER), made(CHATS, "Tea", 1), Vec::new()),
    ];
    room
}

fn with_kind(kind: ArtifactKind) -> Room {
    let room = with_artifacts();
    room.engine.state().made[0].1.kind = kind;
    room
}

fn design_part() -> Value {
    json!({
        "name": "Button on Home", "frame": "f1", "frameName": "Home", "file": "home.html",
        "kind": "Button", "words": "Pay", "selector": "a.cta", "at": [0.5, 0.5], "on": [0.1, 0.2],
    })
}

fn design_edit(edit: Value) -> Value {
    json!({ "design": { "_0": edit } })
}

fn change_edit(id: &str, kind: &str, on: &str) -> Value {
    let design = match kind {
        "doc" => "# Plan\n\nOne.\n",
        "slides" => r#"{"slides":true,"frames":[{"file":"page.html"}]}"#,
        _ => r#"{"frames":[{"file":"page.html"}]}"#,
    };
    design_edit(json!({ "change": { "_0": {
        "id": id, "design": design,
        "files": { "page.html": "<p>Hi</p>", "../evil.html": "<p>evil</p>", "/abs.html": "x" },
        "gone": ["old.html", "../gone.html", ".hidden.html"], "steps": 4, "base": "{}", "on": on,
    } } }))
}

fn lists_in(events: &[Event]) -> Vec<(Id, &[ArtifactItem])> {
    let lists = events.iter().filter_map(|event| match event {
        Event::Artifacts { project, items } => Some((*project, items.as_slice())),
        _ => None,
    });
    lists.collect()
}

fn part(file: &str, from: i64) -> Value {
    json!({ "version": 2, "file": file, "from": from })
}

/// `of`: the chat or the project that names it.
async fn look(
    room: &mut Room,
    conn: u64,
    of: &str,
    artifact: &str,
    part: Option<Value>,
) -> aere_wire::Artifact {
    let mut ask = json!({ "artifact": artifact });
    if let Some(part) = part {
        ask["part"] = part;
    }
    serde_json::from_value::<ArtifactAsk>(ask.clone()).expect("an ask");
    let ask = asked(json!({ "artifact": { "id": "l", "chat": of, "_2": ask } }));
    let mut events = room.ask(conn, &ask).await.into_iter();
    let artifact = events.find_map(|event| match event {
        Event::Artifact { artifact, .. } => Some(artifact),
        _ => None,
    });
    artifact.expect("an answer")
}

fn edit(id: &str, project: &str, artifact: &str, edit: Value) -> aere_wire::Request {
    let edit = json!({ "id": id, "project": project, "artifact": artifact, "_3": edit });
    asked(json!({ "artifactEdit": edit }))
}

#[tokio::test]
async fn a_phone_is_told_what_was_made_and_again_what_changed() {
    let mut room = with_artifacts();
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    let mut lists = lists_in(&events);
    lists.sort_by_key(|(project, _)| *project != Id::NO_PROJECT);
    let [(none, tea), (project, prices)] = lists[..] else {
        panic!("{lists:?}");
    };
    assert_eq!((none, project), (Id::NO_PROJECT, PROJECT.parse().unwrap()));
    assert_eq!((tea.len(), prices.len()), (1, 1));
    let first = &prices[0];
    assert_eq!(first.id, MADE.parse().unwrap());
    let shown = (first.number, first.title.as_str(), first.kind.as_str());
    assert_eq!(shown, (4, "Prices", "page"));
    // Its picture is another one with the next version.
    assert_eq!((first.version, first.picture, first.changed), (2, 2, 3.0));
    assert_eq!(
        (first.by.as_str(), first.chat),
        ("t3", CHAT.parse().unwrap())
    );
    assert_eq!(tea[0].picture, 0);

    room.engine.state().made[0].1.title = "New prices".into();
    let changed = EngineEvent::ArtifactsChanged {
        project_id: ProjectId(PROJECT.into()),
        artifact_id: ArtifactId(MADE.into()),
        open_in: None,
        by_itself: false,
    };
    room.engine.happen(changed);
    room.settle().await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    let lists = lists_in(&events);
    assert_eq!(lists.len(), 1);
    assert_eq!(
        (lists[0].0, lists[0].1[0].title.as_str()),
        (project, "New prices")
    );
}

#[tokio::test]
async fn a_phone_opens_one_from_its_project() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    let shown = look(&mut room, conn, PROJECT, MADE, None).await;
    assert_eq!(shown.state, ArtifactState::Here);
    assert_eq!(
        (shown.title.as_deref(), shown.version),
        (Some("Prices"), Some(2))
    );
    assert_eq!(shown.view.as_deref(), Some("index.html"));
    assert_eq!(shown.picture.map(|picture| picture.0), Some(vec![1, 2, 3]));
    let versions = shown.versions.expect("the versions");
    let of = |it: &aere_wire::ArtifactVersion| (it.version, it.made);
    assert_eq!(
        versions.iter().map(of).collect::<Vec<_>>(),
        [(2, 3.0), (1, 1.5)]
    );

    let page = look(&mut room, conn, PROJECT, MADE, Some(part("index.html", 0))).await;
    let page = page.part.expect("the file");
    assert_eq!(
        (page.data.0.as_slice(), page.total),
        (&b"<p>Ten</p>"[..], 10)
    );
    assert_eq!(page.kind, "text/html");

    // A large one comes in parts, and is read once for all of them.
    let mut all = Vec::new();
    for from in [0, MAX_PART_BYTES as i64] {
        let part = look(&mut room, conn, PROJECT, MADE, Some(part("big.js", from))).await;
        let part = part.part.expect("a part");
        assert_eq!((part.from, part.total), (from, MAX_PART_BYTES as i64 + 10));
        all.extend(part.data.0);
    }
    assert_eq!(all, vec![7; MAX_PART_BYTES + 10]);
    assert_eq!(
        room.engine.state().served,
        ["index.html of v2", "big.js of v2"]
    );

    let past = [
        part("none.html", 0),
        part("index.html", 11),
        part("index.html", -1),
        json!({ "version": -1, "file": "index.html", "from": 0 }),
        json!({ "version": i64::MAX, "file": "index.html", "from": 0 }),
        part(&"x".repeat(1_025), 0),
    ];
    for past in past {
        let shown = look(&mut room, conn, PROJECT, MADE, Some(past)).await;
        assert_eq!((shown.state, shown.part), (ArtifactState::Missing, None));
    }
    room.engine.state().made.clear();
    for part in [None, Some(part("style.css", 0))] {
        let shown = look(&mut room, conn, PROJECT, MADE, part).await;
        assert_eq!(shown.state, ArtifactState::Gone);
    }
}

/// Nor through a chat that says nothing of it.
#[tokio::test]
async fn one_that_isnt_named_there_isnt_shown() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    for ask in [None, Some(part("index.html", 0))] {
        for of in [NOBODYS, &Id::NO_PROJECT.to_string()] {
            let shown = look(&mut room, conn, of, MADE, ask.clone()).await;
            assert_eq!(shown.state, ArtifactState::Missing, "{of}");
        }
        // The chat isn't opened.
        let shown = look(&mut room, conn, CHAT, MADE, ask).await;
        assert_eq!(shown.state, ArtifactState::Later);
    }

    let card = |artifact: &str, id: &str| {
        let artifact = ArtifactCard {
            state: "saved".into(),
            artifact: Some(artifact.parse().unwrap()),
            handle: "a4".into(),
            title: "Prices".into(),
            kind: Some("page".into()),
            version: 1,
            by: "t3".into(),
            note: String::new(),
            is_from_thread: false,
            is_storage_full: false,
        };
        let kind = CardKind::Artifact { artifact };
        let card = serde_json::to_value(Card {
            id: Id::new(),
            kind,
        })
        .unwrap();
        let words = "Prices".into();
        item(id, 1, ItemStatus::Completed, ItemBody::Card { card, words })
    };
    room.engine.state().items.push(card(OTHER, "one"));
    room.ask(conn, &asked(json!({ "watch": { "chat": CHAT } })))
        .await;
    for ask in [None, Some(part("index.html", 0))] {
        let shown = look(&mut room, conn, CHAT, MADE, ask).await;
        assert_eq!(shown.state, ArtifactState::Missing);
    }
    // One of another project, that this chat names.
    let shown = look(&mut room, conn, CHAT, OTHER, None).await;
    assert_eq!(shown.title.as_deref(), Some("Tea"));

    // It is told of a change to that one, and to no other.
    for (project, artifact) in [(CHATS, OTHER), (PROJECT, MADE)] {
        room.engine.happen(EngineEvent::ArtifactsChanged {
            project_id: ProjectId(project.into()),
            artifact_id: ArtifactId(artifact.into()),
            open_in: None,
            by_itself: false,
        });
    }
    room.settle().await;
    let events = room.events(conn).into_iter();
    let changed = events.filter_map(|event| match event {
        Event::ArtifactChanged { artifact } => Some(artifact),
        _ => None,
    });
    assert_eq!(changed.collect::<Vec<_>>(), [OTHER.parse::<Id>().unwrap()]);
}

#[tokio::test]
async fn a_phone_changes_what_was_made() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    let rename = |title: &str| json!({ "rename": { "_0": title } });
    let events = room
        .ask(conn, &edit("a", PROJECT, MADE, rename(" New\nprices ")))
        .await;
    let done = events.iter().position(|event| {
        let problem = None;
        *event
            == Event::Done {
                id: "a".into(),
                problem,
            }
    });
    let list = events
        .iter()
        .position(|it| matches!(it, Event::Artifacts { .. }));
    assert!(list.is_some() && list < done, "{events:?}");
    assert_eq!(lists_in(&events)[0].1[0].title, "New prices");

    let latest = |version: i64| json!({ "makeLatest": { "version": version } });
    for (id, version, versions) in [("b", 1, 3), ("c", 3, 3)] {
        let problem = room
            .press(conn, &edit(id, PROJECT, MADE, latest(version)))
            .await;
        assert_eq!(problem, None);
        assert_eq!(room.engine.state().made[0].1.versions.len(), versions);
    }
    for (id, project, artifact, change) in [
        ("d", PROJECT, MADE, latest(9)),
        ("e", PROJECT, MADE, rename("  ")),
        ("f", PROJECT, OTHER, rename("Not of this project")),
        ("g", PROJECT, OTHER, json!({ "delete": {} })),
        ("h", NOBODYS, MADE, json!({ "delete": {} })),
        (
            "i",
            PROJECT,
            MADE,
            json!({ "duplicate": { "as": NOBODYS } }),
        ),
    ] {
        let problem = room.press(conn, &edit(id, project, artifact, change)).await;
        assert!(problem.is_some(), "{id}");
    }
    assert_eq!(room.engine.state().made.len(), 2);
    for id in ["j", "k"] {
        // The second time there is nothing left to do.
        let delete = edit(id, PROJECT, MADE, json!({ "delete": {} }));
        assert_eq!(room.press(conn, &delete).await, None);
    }
    assert_eq!(room.engine.state().made.len(), 1);
}

/// Its person has them there.
#[tokio::test]
async fn another_machine_gets_neither() {
    let mut room = with_artifacts();
    room.engine.state().notes = vec![note(PROJECT, "grid.md", "Twelve wide")];
    let conn = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    room.engine.state().asked.clear();
    let asks = [
        json!({ "notes": { "_0": true } }),
        json!({ "note": { "id": "a", "owner": PROJECT, "file": "grid.md" } }),
        json!({ "artifact": { "id": "b", "chat": PROJECT, "_2": { "artifact": MADE } } }),
    ];
    for ask in asks {
        room.line(conn, &aere_wire::line(&asked(ask))).await;
    }
    // One that gets them is beside it.
    let phone = room.phone().await;
    follow_notes(&mut room, phone).await;
    room.wait(SECOND).await;
    let mut events = room.events(conn);
    let delete = json!({ "delete": { "owner": PROJECT, "file": "grid.md" } });
    assert!(room.press(conn, &change_note("c", delete)).await.is_some());
    let delete = edit("d", PROJECT, MADE, json!({ "delete": {} }));
    assert!(room.press(conn, &delete).await.is_some());
    room.wait(SECOND).await;
    events.extend(room.events(conn));
    for event in events {
        let told = matches!(
            event,
            Event::Notes { .. }
                | Event::Note { .. }
                | Event::Artifact { .. }
                | Event::Artifacts { .. }
        );
        assert!(!told, "{event:?}");
    }
    let state = room.engine.state();
    assert!(!state.notes[0].is_gone && state.made.len() == 2);
}

#[tokio::test]
async fn what_belongs_to_a_project_that_was_removed_says_so() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let save = json!({ "save": { "owner": NOBODYS, "name": "x", "text": "y" } });
    let problem = room.press(conn, &change_note("a", save)).await;
    assert_eq!(problem.as_deref(), Some(NOT_OPEN));
    assert_eq!(saves(&room), 0);
}

fn note_of(owner: &str, text: &str, was: &str) -> Value {
    json!({ "save": { "owner": owner, "file": "grid.md", "name": "Grid", "text": text, "was": was } })
}

/// What is told of the one note there is, and what was done.
fn told(events: Vec<Event>) -> Vec<String> {
    let told = events.into_iter().filter_map(|event| match event {
        Event::Notes { notes } => {
            let groups = notes.projects.into_iter().flatten();
            let lines = groups.flat_map(|group| group.notes).map(|note| note.line);
            Some(lines.collect::<Vec<_>>().join(", "))
        }
        Event::Done { id, .. } => Some(format!("{id} done")),
        _ => None,
    });
    told.collect()
}

/// It read the notes before the person saved, and is heard after it.
#[tokio::test]
async fn a_saved_note_doesnt_jump_back() {
    let mut room = Room::new();
    room.engine.state().notes = vec![note(PROJECT, "grid.md", "Twelve wide")];
    let conn = room.phone().await;
    follow_notes(&mut room, conn).await;
    let project_id = ProjectId(PROJECT.into());
    room.engine.happen(EngineEvent::NotesChanged { project_id });
    room.settle().await;
    room.now.steady += SECOND;
    room.host.tick(room.now);
    let mut before = Vec::new();
    for out in room.host.take_out(room.now) {
        if let Out::Start(job) = out {
            before.push(job.await);
        }
    }
    assert_eq!(before.len(), 1);
    let save = change_note("a", note_of(PROJECT, "Ten wide", "Twelve wide"));
    room.line(conn, &aere_wire::line(&save)).await;
    for done in before {
        room.host.done(done, room.now);
    }
    room.settle().await;
    room.wait(SECOND).await;
    assert_eq!(told(room.events(conn)), ["Ten wide", "a done"]);
}

#[tokio::test]
async fn a_note_that_was_deleted_meanwhile_is_made_again() {
    let mut room = Room::new();
    let mut gone = note(PROJECT, "grid.md", "Twelve wide");
    gone.is_gone = true;
    room.engine.state().notes = vec![gone];
    let conn = room.phone().await;
    let save = change_note("a", note_of(PROJECT, "Ten wide", "Twelve wide"));
    assert_eq!(room.press(conn, &save).await, None);
    // The same words once more, though they were read before that.
    let save = change_note("b", note_of(PROJECT, "Ten wide", "Twelve wide"));
    assert_eq!(room.press(conn, &save).await, None);
    let state = room.engine.state();
    assert_eq!(state.notes.len(), 1);
    assert_eq!(
        (state.notes[0].body.as_str(), state.notes[0].is_gone),
        ("Ten wide", false)
    );
}

#[tokio::test]
async fn what_is_far_too_long_isnt_even_kept_in_line() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    room.is_slow = true;
    let long = "x".repeat(1 << 20);
    let file = |what: &str| json!({ (what): { "owner": PROJECT, "file": long } });
    let presses = [
        change_note("a", note_of(PROJECT, &long, "")),
        change_note("b", note_of(PROJECT, "", &long)),
        change_note("c", file("delete")),
        change_note("d", file("putBack")),
        edit("e", PROJECT, MADE, json!({ "rename": { "_0": long } })),
    ];
    for press in presses {
        // While the engine takes its time nothing else would be answered.
        assert!(room.press(conn, &press).await.is_some());
    }
}

/// A machine that is new has nothing to look up.
#[tokio::test]
async fn a_phone_hears_that_there_is_nothing() {
    let mut room = Room::new();
    room.engine.state().projects.clear();
    room.engine.state().threads.clear();
    let conn = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    let follow = asked(json!({ "notes": { "_0": true } }));
    room.line(conn, &aere_wire::line(&follow)).await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    assert_eq!(lists_in(&events), [(Id::NO_PROJECT, &[][..])]);
    let said = notes_in(events);
    assert_eq!(said.len(), 1);
    assert_eq!(
        (&said[0].groups[0].notes[..], said[0].groups.len()),
        (&[][..], 1)
    );
    assert_eq!(said[0].projects.as_deref(), Some(&[][..]));

    // Asked again, as by a screen that was opened again.
    room.line(conn, &aere_wire::line(&follow)).await;
    assert_eq!(notes_in(room.events(conn)).len(), 1);
}

#[tokio::test]
async fn a_project_that_was_removed_takes_its_notes_along() {
    let mut room = with_artifacts();
    room.engine.state().notes = vec![note(PROJECT, "grid.md", "Twelve wide")];
    let conn = room.phone().await;
    follow_notes(&mut room, conn).await;
    let project_id = ProjectId(PROJECT.into());
    room.engine
        .happen(EngineEvent::ProjectRemoved { project_id });
    room.settle().await;
    room.wait(SECOND).await;
    let said = notes_in(room.events(conn));
    assert_eq!(
        said.last().and_then(|it| it.projects.as_deref()),
        Some(&[][..])
    );
    let shown = look(&mut room, conn, PROJECT, MADE, None).await;
    assert_eq!(shown.state, ArtifactState::Missing);
}

/// The person did it on the machine itself.
#[tokio::test]
async fn a_phone_hears_that_remembering_was_turned_off() {
    let mut room = Room::new();
    let conn = room.phone().await;
    follow_notes(&mut room, conn).await;
    room.engine.state().forgets = true;
    room.engine.state().changes.push_back(Change::Settings);
    room.settle().await;
    let said = notes_in(room.events(conn));
    assert_eq!(said.iter().map(|it| it.is_on).collect::<Vec<_>>(), [false]);
}

#[tokio::test]
async fn a_setting_that_cant_be_changed_says_so() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.engine.state().cant_set = true;
    let remember = change_note("a", json!({ "remember": { "_0": false } }));
    assert!(room.press(conn, &remember).await.is_some());
}

/// Some changes were lost: any of it may be different.
#[tokio::test]
async fn after_missed_changes_all_is_looked_at_again() {
    let mut room = with_artifacts();
    room.engine.state().notes = vec![note(PROJECT, "grid.md", "Twelve wide")];
    let conn = room.phone().await;
    follow_notes(&mut room, conn).await;
    let of_big = |from: usize| Some(part("big.js", from as i64));
    look(&mut room, conn, PROJECT, MADE, of_big(0)).await;
    {
        let mut state = room.engine.state();
        state.notes[0].info.description = "Ten wide".into();
        state.made.remove(0);
        state.changes.push_back(Change::Missed);
    }
    room.settle().await;
    let rest = look(&mut room, conn, PROJECT, MADE, of_big(MAX_PART_BYTES)).await;
    assert_eq!(rest.state, ArtifactState::Gone);
    room.wait(SECOND).await;
    assert_eq!(told(room.events(conn)), Vec::<String>::new());
    let conn = room.phone().await;
    let notes = follow_notes(&mut room, conn).await;
    assert_eq!(notes.projects.unwrap()[0].notes[0].line, "Ten wide");
}

/// The phone has the first part of a file and asks for the rest.
#[tokio::test]
async fn a_deleted_one_isnt_given_any_more() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    let of_big = |from: usize| Some(part("big.js", from as i64));
    look(&mut room, conn, PROJECT, MADE, of_big(0)).await;
    room.engine.state().made.remove(0);
    room.engine.happen(EngineEvent::ArtifactsChanged {
        project_id: ProjectId(PROJECT.into()),
        artifact_id: ArtifactId(MADE.into()),
        open_in: None,
        by_itself: false,
    });
    room.settle().await;
    let rest = look(&mut room, conn, PROJECT, MADE, of_big(MAX_PART_BYTES)).await;
    assert_eq!(rest.state, ArtifactState::Gone);
}

/// Whether it is of that project can't be known then.
#[tokio::test]
async fn while_the_engine_cant_say_what_one_is_nothing_of_it_is_given() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    room.engine.state().cant_say_what = true;
    let of = Id::NO_PROJECT.to_string();
    for ask in [None, Some(part("index.html", 0))] {
        let shown = look(&mut room, conn, &of, MADE, ask).await;
        assert_eq!((shown.state, shown.part), (ArtifactState::Later, None));
    }
    assert!(room.engine.state().served.is_empty());
}

#[tokio::test]
async fn a_phone_changes_designs_slides_and_documents() {
    let change_id = Uuid::from_u128(7);
    let id = change_id.to_string().to_uppercase();
    for (kind, design) in [
        (ArtifactKind::Design, "design"),
        (ArtifactKind::Slides, "slides"),
        (ArtifactKind::Doc, "doc"),
    ] {
        let mut room = with_kind(kind);
        let conn = room.phone().await;
        room.engine.state().asked.clear();
        let change = match design {
            "doc" => design_edit(json!({ "change": { "_0": {
                "id": id.clone(), "design": "# Plan\n\nOne.\n", "files": { "page.html": "<p>Hi</p>" },
                "gone": ["old.html"], "steps": 4, "base": "# Plan\n\nOld.\n", "on": "v2",
            } } })),
            other => change_edit(&id, other, "v2"),
        };
        let problem = room.press(conn, &edit("a", PROJECT, MADE, change)).await;
        assert_eq!(problem, None, "{kind:?}");
        let asked = room.engine.state().asked.clone();
        let draw = asked.iter().rev().find_map(|request| match request {
            Request::DrawArtifact {
                change_id: drawn,
                files,
                gone,
                steps,
                base,
                on,
                ..
            } => Some((drawn, files, gone, steps, base, on)),
            _ => None,
        });
        let (drawn, files, gone, steps, base, on) = draw.expect("a draw");
        assert_eq!(drawn.to_string(), id);
        assert_eq!(
            files.get("page.html").map(String::as_str),
            Some("<p>Hi</p>")
        );
        assert_eq!(files.len(), 1);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].as_str(), "old.html");
        assert_eq!((*steps, on.as_str()), (4, "v2"));
        assert!(base.is_some());

        let shown = look(&mut room, conn, PROJECT, MADE, None).await;
        assert_eq!(shown.state, ArtifactState::Here);
        assert_eq!(shown.stamp.as_deref(), Some("v3"));
        assert_eq!(shown.change.map(Uuid::from), Some(change_id));
        assert_eq!(
            shown.is_typed_in,
            (kind == ArtifactKind::Doc).then_some(true)
        );
        assert_eq!(shown.is_working.is_some(), kind != ArtifactKind::Doc);
        assert_eq!(shown.comments.is_some(), kind != ArtifactKind::Doc);
    }
}

#[tokio::test]
async fn a_phone_comments_on_a_design_and_resolves_them() {
    let mut room = with_kind(ArtifactKind::Design);
    let conn = room.phone().await;
    room.engine.state().asked.clear();
    let comment = design_edit(json!({ "comment": { "_0": "Make it red", "_1": design_part() } }));
    assert_eq!(
        room.press(conn, &edit("a", PROJECT, MADE, comment)).await,
        None
    );
    let asked = room.engine.state().asked.clone();
    let add = asked.iter().find_map(|request| match request {
        Request::AddArtifactComment {
            version,
            anchor,
            body,
            ..
        } => Some((*version, anchor.clone(), body.clone())),
        _ => None,
    });
    let (version, anchor, body) = add.expect("an add");
    assert_eq!((version, body.as_str()), (2, "Make it red"));
    assert_eq!(anchor["design"]["frame"], "f1");
    assert_eq!(anchor["design"]["at"], json!([0.5, 0.5]));
    let sent = asked.iter().any(|request| {
        matches!(request, Request::SendArtifactComments { comment_ids, .. } if comment_ids.len() == 1)
    });
    assert!(sent, "{asked:?}");
    let comments = room.engine.state().made[0].1.comments.clone();
    assert_eq!(comments.len(), 1);
    let comment_id = comments[0].id;
    assert_eq!(comments[0].state, "sent");

    let shown = look(&mut room, conn, PROJECT, MADE, None).await;
    let shown_comments = shown.comments.expect("comments");
    assert_eq!(shown_comments.len(), 1);
    assert_eq!(
        (shown_comments[0].text.as_str(), shown_comments[0].number),
        ("Make it red", 1)
    );

    room.engine.state().asked.clear();
    let again = design_edit(json!({ "sendComment": { "_0": comment_id.to_string() } }));
    assert_eq!(
        room.press(conn, &edit("b", PROJECT, MADE, again)).await,
        None
    );
    let asked = room.engine.state().asked.clone();
    assert!(asked.iter().any(|request| matches!(
        request,
        Request::SendArtifactComments { comment_ids, .. }
            if comment_ids[0].to_string().eq_ignore_ascii_case(&comment_id.to_string())
    )));

    room.engine.state().asked.clear();
    let resolve = design_edit(json!({ "resolveComment": { "_0": comment_id.to_string() } }));
    assert_eq!(
        room.press(conn, &edit("c", PROJECT, MADE, resolve)).await,
        None
    );
    let asked = room.engine.state().asked.clone();
    assert!(asked.iter().any(|request| matches!(
        request,
        Request::RemoveArtifactComments { comment_ids, .. }
            if comment_ids[0].to_string().eq_ignore_ascii_case(&comment_id.to_string())
    )));
    assert!(room.engine.state().made[0].1.comments.is_empty());
    let shown = look(&mut room, conn, PROJECT, MADE, None).await;
    assert!(shown.comments.expect("comments").is_empty());

    // Not a place, not a design, and building aren't taken.
    room.engine.state().asked.clear();
    let nowhere =
        design_edit(json!({ "comment": { "_0": "x", "_1": { "name": " ", "frame": "f1" } } }));
    let problem = room.press(conn, &edit("d", PROJECT, MADE, nowhere)).await;
    assert_eq!(
        problem.as_deref(),
        Some("That isn’t on the design any more.")
    );
    let no_frame = design_edit(json!({ "comment": { "_0": "x", "_1": { "name": "Thing" } } }));
    let problem = room.press(conn, &edit("d2", PROJECT, MADE, no_frame)).await;
    assert_eq!(
        problem.as_deref(),
        Some("That isn’t on the design any more.")
    );
    let build = design_edit(json!({ "build": { "frames": ["page.html"], "version": 2 } }));
    assert!(
        room.press(conn, &edit("e", PROJECT, MADE, build))
            .await
            .is_some()
    );
    assert!(!room.engine.state().asked.iter().any(|request| {
        matches!(
            request,
            Request::AddArtifactComment { .. } | Request::SendArtifactComments { .. }
        )
    }));

    let mut doc = with_kind(ArtifactKind::Doc);
    let conn = doc.phone().await;
    doc.engine.state().asked.clear();
    for (id, what) in [
        (
            "f",
            design_edit(json!({ "comment": { "_0": "x", "_1": design_part() } })),
        ),
        (
            "g",
            design_edit(json!({ "sendComment": { "_0": comment_id.to_string() } })),
        ),
        (
            "h",
            design_edit(json!({ "resolveComment": { "_0": comment_id.to_string() } })),
        ),
    ] {
        let problem = doc.press(conn, &edit(id, PROJECT, MADE, what)).await;
        assert_eq!(problem.as_deref(), Some("That isn’t a design."));
    }
    assert!(doc.engine.state().asked.is_empty());
}

#[tokio::test]
async fn a_phone_says_words_about_picked_parts() {
    for kind in [ArtifactKind::Design, ArtifactKind::Doc] {
        let mut room = with_kind(kind);
        let conn = room.phone().await;
        room.engine.state().asked.clear();
        let say =
            design_edit(json!({ "say": { "_0": "  Make it red  ", "about": design_part() } }));
        assert_eq!(room.press(conn, &edit("a", PROJECT, MADE, say)).await, None);
        let asked = room.engine.state().asked.clone();
        let said = asked.iter().find_map(|request| match request {
            Request::AskAboutArtifact { text, part, to, .. } => {
                Some((text.clone(), part.clone(), to.clone()))
            }
            _ => None,
        });
        let (text, part, to) = said.expect("said");
        assert_eq!(text, "Make it red");
        assert!(to.is_none());
        assert_eq!(part.expect("a part")["name"], "Button on Home");

        room.engine.state().asked.clear();
        let empty = design_edit(json!({ "say": { "_0": " \n " }, }));
        assert_eq!(
            room.press(conn, &edit("b", PROJECT, MADE, empty)).await,
            None
        );
        assert!(room.engine.state().asked.is_empty());

        let long = "x".repeat(100_001);
        let too_long = design_edit(json!({ "say": { "_0": long } }));
        let problem = room.press(conn, &edit("c", PROJECT, MADE, too_long)).await;
        assert_eq!(problem.as_deref(), Some("That message is too long."));
        assert!(room.engine.state().asked.is_empty());
    }

    let mut room = with_kind(ArtifactKind::Page);
    let conn = room.phone().await;
    room.engine.state().asked.clear();
    let say = design_edit(json!({ "say": { "_0": "Hello" } }));
    let problem = room.press(conn, &edit("d", PROJECT, MADE, say)).await;
    assert_eq!(problem.as_deref(), Some("That isn’t a design."));
    let change = change_edit(&Uuid::new_v4().to_string().to_uppercase(), "design", "v2");
    let problem = room.press(conn, &edit("e", PROJECT, MADE, change)).await;
    assert_eq!(problem.as_deref(), Some("That isn’t a design."));
    assert!(room.engine.state().asked.is_empty());
}

#[tokio::test]
async fn a_phone_that_may_not_change_one_is_refused() {
    let mut room = with_kind(ArtifactKind::Design);
    let conn = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    room.wait(SECOND).await;
    room.engine.state().asked.clear();
    let change = change_edit(&Uuid::new_v4().to_string().to_uppercase(), "design", "v2");
    let problem = room
        .press(conn, &edit("a", PROJECT, MADE, change.clone()))
        .await;
    assert_eq!(problem.as_deref(), Some("That machine can't do that."));
    let problem = room.press(conn, &edit("b", PROJECT, OTHER, change)).await;
    assert!(problem.is_some());
    assert!(room.engine.state().asked.is_empty());
}

#[tokio::test]
async fn a_phone_cannot_change_an_artifact_of_another_project() {
    let mut room = with_kind(ArtifactKind::Design);
    let conn = room.phone().await;
    room.engine.state().asked.clear();
    let change = change_edit(&Uuid::new_v4().to_string().to_uppercase(), "design", "v2");
    let problem = room.press(conn, &edit("a", PROJECT, OTHER, change)).await;
    assert_eq!(problem.as_deref(), Some("That artifact was deleted."));
    assert!(room.engine.state().asked.is_empty());
}

#[tokio::test]
async fn a_line_nobody_allowed_changes_no_design() {
    let mut room = with_kind(ArtifactKind::Design);
    room.engine.state().asked.clear();
    room.host.share(true, room.now);
    let conn = room.open(aere_secure::Way::Ssh);
    let change = change_edit(&Uuid::new_v4().to_string().to_uppercase(), "design", "v2");
    let line = aere_wire::line(&edit("a", PROJECT, MADE, change));
    for _ in 0..3 {
        room.line(conn, &line).await;
    }
    assert!(room.lines(conn).is_empty());
    assert!(room.engine.state().asked.is_empty());
}

/// A change bigger than a phone may send is answered before the engine is asked.
#[tokio::test]
async fn what_is_too_large_to_change_isnt_sent() {
    let mut room = with_kind(ArtifactKind::Design);
    let conn = room.phone().await;
    room.engine.state().asked.clear();
    let huge = "a".repeat(5 * 1024 * 1024 + 1);
    let change = design_edit(json!({ "change": { "_0": {
        "id": Uuid::new_v4().to_string().to_uppercase(), "design": huge,
        "files": {}, "gone": [], "steps": 1, "on": "",
    } } }));
    let problem = room.press(conn, &edit("a", PROJECT, MADE, change)).await;
    assert_eq!(problem.as_deref(), Some("That message is too long."));
    assert!(room.engine.state().asked.is_empty());
    assert_eq!(room.engine.state().made[0].1.versions.len(), 2);
}

#[tokio::test]
async fn a_picture_that_is_no_small_one_is_left_out() {
    let mut room = with_artifacts();
    let conn = room.phone().await;
    room.engine.state().made[0].1.picture = Some(vec![0; 200 * 1_024 + 1]);
    let shown = look(&mut room, conn, PROJECT, MADE, None).await;
    assert_eq!((shown.state, shown.picture), (ArtifactState::Here, None));
}

/// A line may be 8 MB. A longer one would be dropped, and the phone get none.
#[tokio::test]
async fn so_many_notes_that_they_dont_fit_are_said_as_far_as_they_do() {
    let mut room = Room::new();
    let words = "\"".repeat(1_000);
    let many = (0..20_000).map(|n| note(PROJECT, &format!("{n}.md"), &words));
    room.engine.state().notes = many.collect();
    let conn = room.phone().await;
    let notes = follow_notes(&mut room, conn).await;
    let said = notes.projects.unwrap()[0].notes.len();
    assert!((1_000..20_000).contains(&said), "{said}");
}

/// The host is only woken when it says so.
#[tokio::test]
async fn it_says_when_it_wants_to_look_again() {
    let mut room = Room::new();
    let conn = room.phone().await;
    follow_notes(&mut room, conn).await;
    room.wait(Duration::from_secs(700)).await;
    let is_soon = |room: &Room| {
        let soon = room.now.steady + SECOND;
        room.host.deadline().is_some_and(|at| at <= soon)
    };
    assert!(!is_soon(&room));
    let project_id = ProjectId(PROJECT.into());
    room.engine.happen(EngineEvent::NotesChanged { project_id });
    room.settle().await;
    assert!(is_soon(&room));
}

#[tokio::test]
async fn a_phone_receives_video_artifact_metadata_thumbnail_and_chunks() {
    let mut room = with_kind(ArtifactKind::Video);
    let clip = vec![0x2A; MAX_PART_BYTES + 24];
    {
        let mut state = room.engine.state();
        let (_, ref mut thing, ref mut files) = state.made[0];
        thing.is_alone = true;
        thing.picture = Some(vec![0x89, b'P', b'N', b'G']);
        for version in &mut thing.versions {
            version.file = "video.mp4".into();
            version.view = ".aere-view.html".into();
        }
        files.push(("video.mp4", clip.clone()));
    }
    let conn = room.phone().await;
    let shown = look(&mut room, conn, PROJECT, MADE, None).await;
    assert_eq!(shown.state, ArtifactState::Here);
    assert_eq!(shown.kind.as_deref(), Some("video"));
    assert_eq!(shown.file.as_deref(), Some("video.mp4"));
    assert_eq!(shown.view.as_deref(), Some(".aere-view.html"));
    assert_eq!(
        shown.picture,
        Some(aere_wire::Bytes(vec![0x89, b'P', b'N', b'G']))
    );
    assert_eq!(shown.comments, None);
    assert_eq!(shown.is_working, None);
    assert_eq!(shown.is_typed_in, None);

    let mut received = Vec::new();
    for from in [0, MAX_PART_BYTES as i64] {
        let chunk = look(
            &mut room,
            conn,
            PROJECT,
            MADE,
            Some(part("video.mp4", from)),
        )
        .await;
        assert_eq!(chunk.stamp.as_deref(), Some("v2"));
        let p = chunk.part.expect("video part");
        assert_eq!((p.from, p.total), (from, clip.len() as i64));
        received.extend_from_slice(&p.data.0);
    }
    assert_eq!(received, clip);
    // Past-end offset on a video returns Missing.
    let past = look(
        &mut room,
        conn,
        PROJECT,
        MADE,
        Some(part("video.mp4", clip.len() as i64 + 1)),
    )
    .await;
    assert_eq!((past.state, past.part), (ArtifactState::Missing, None));

    // Design edits are refused on video artifacts.
    let change = change_edit(&Uuid::new_v4().to_string().to_uppercase(), "design", "v2");
    let problem = room.press(conn, &edit("a", PROJECT, MADE, change)).await;
    assert_eq!(problem.as_deref(), Some("That isn\u{2019}t a design."));
}
