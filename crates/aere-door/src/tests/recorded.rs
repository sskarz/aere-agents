//! The lines that today's iPhone app sends (recorded/requests.jsonl), each answered as the Mac answers it.

use std::path::Path;

use aere_wire::{Event, Request as Asked};
use loft_protocol::{
    Event as EngineEvent, QueuedMessage, Request, RequestKind, Thread, ThreadId, ThreadStatus,
};
use serde_json::json;

use super::fake::{CHAT, PLAIN, numbered, request, thread};
use super::room::Room;

const EARLIER: &str = "ab12cd34-0000-4000-8000-000000000008";

fn lines() -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recorded/requests.jsonl");
    let text = std::fs::read_to_string(path).expect("the recorded lines");
    text.lines().map(str::to_owned).collect()
}

/// Everything the lines name is there: the chat with a question and a message in line, the file, and the folder.
async fn prepared(lines: &[String], line: &str) -> (Room, u64) {
    let mut room = Room::new();
    {
        let mut state = room.engine.state();
        let detail = json!({ "questions": [
            { "id": "q", "question": "Which one?", "multi_select": true, "allow_other": true,
              "options": [{ "label": "a" }, { "label": "b" }] },
        ] });
        let asks = request("ask-1", RequestKind::Question, detail);
        let asks = match line.contains("approve") {
            true => super::changes::asks_for("ask-1", &super::changes::parcels()),
            false => asks,
        };
        // Another agent goes on only with a chat at rest.
        let is_at_rest = line.contains("\"next\"");
        if !is_at_rest {
            state.requests.push(asks);
        }
        let mut chat: Thread = thread(CHAT, super::fake::PROJECT);
        chat = numbered(chat, line.contains("reopen"));
        if !chat.is_resolved() && !is_at_rest {
            chat.status = ThreadStatus::WaitingApproval;
        }
        state.threads[0] = chat;
        let waits = QueuedMessage {
            id: 7,
            text: "next".into(),
            attachments: Vec::new(),
            queued_at_ms: 1,
            from: None,
            most: None,
            is_held: false,
        };
        if !is_at_rest {
            state.queues.push((ThreadId(CHAT.into()), vec![waits]));
        }
        state.instructions = "Be kind".into();
        assert_eq!(PLAIN, EARLIER);
    }
    let conn = room.phone().await;
    if !line.starts_with("{\"file\"") {
        let file = lines.iter().find(|line| line.starts_with("{\"file\""));
        // The recorded line has all of the file.
        room.line(conn, file.expect("the file's line").as_bytes())
            .await;
    }
    room.events(conn);
    room.engine.told();
    (room, conn)
}

/// In a few words, so that all of them can be read at once.
fn words(event: &Event) -> String {
    match event {
        Event::Done { id, problem: None } => format!("{id} done"),
        Event::Done {
            id,
            problem: Some(why),
        } => format!("{id}: {why}"),
        Event::Chat { chat } => format!("chat, {} entries", chat.entries.len()),
        Event::Changed { change } => format!("changed {}", change.revision),
        Event::File { id, state } => format!("{id} has {} {:?}", state.have, state.problem),
        Event::Folders { id, folders } => {
            let names: Vec<_> = folders
                .folders
                .iter()
                .map(|one| one.name.as_str())
                .collect();
            let recent = folders.recent.as_ref().map(Vec::len);
            format!("{id} folders {} recent {recent:?}", names.join(","))
        }
        Event::ProjectSettings { id, settings } => match settings {
            Some(all) => {
                let models = all
                    .models
                    .iter()
                    .map(|one| format!("{}={}", one.id, one.value));
                let models = models.collect::<Vec<_>>().join(" ");
                format!("{id} {:?} of {} {models}", all.instructions, all.most)
            }
            None => format!("{id} no settings"),
        },
        Event::Settings { settings } => {
            let agents = settings.agents.iter().map(|one| {
                let options = one
                    .options
                    .iter()
                    .map(|it| format!("{}={}", it.id, it.value));
                let keys = if one.keys.is_some() { " keys" } else { "" };
                let options = options.collect::<Vec<_>>().join(" ");
                format!("{} {options}{keys}", one.kind)
            });
            let agents = agents.collect::<Vec<_>>().join(", ");
            format!("settings {agents}, {}", settings.answers_projects)
        }
        Event::KeyChanged { id, answer } => {
            format!("{id} key {:?} {:?}", answer.problem, answer.may_insist)
        }
        Event::Media { id, media } => format!("{id} media {:?}", media.state),
        Event::Artifact { id, artifact } => format!("{id} artifact {:?}", artifact.state),
        Event::Notes { notes } => format!("notes {}", notes.is_on),
        Event::Note { id, text } => format!("{id} note {}", text.is_some()),
        Event::Port { stream, message } => format!("port {stream} {message:?}"),
        other => format!("{other:?}"),
    }
}

/// All that the engine is asked, with what differs each time left out.
fn told(request: &Request, places: &[String]) -> String {
    let mut words = serde_json::to_string(request).expect("JSON");
    for place in places {
        words = words.replace(place, "..");
    }
    // Windows has others between its folders. And every file has a name of its own.
    let words = words.replace("\\\\", "/");
    match words.split_once("../received/") {
        Some((before, after)) => format!("{before}../received/..{}", &after[36..]),
        None => words,
    }
}

/// The answers stand in answers.txt, one line for each, with where the Mac app has the same (at cd617f7, the settings at 4f525c09) or why this is another one.
#[tokio::test]
async fn every_line_is_answered_as_the_mac_answers_it() {
    let lines = lines();
    let mut found = Vec::new();
    for line in &lines {
        let (mut room, conn) = prepared(&lines, line).await;
        let asked = aere_wire::read::<Asked>(line.as_bytes()).expect("a line this door knows");
        let events = room.ask(conn, &asked).await;
        // The lists that stand around an answer have tests of their own.
        let is_list = |event: &&Event| {
            use Event::*;
            matches!(
                event,
                Projects { .. }
                    | Options { .. }
                    | Commands { .. }
                    | Usage { .. }
                    | Artifacts { .. }
            )
        };
        let events = events.iter().filter(|event| !is_list(event));
        let mut said: Vec<_> = events.map(words).collect();
        let device = room.host.gate.devices()[0].id.clone();
        let folder = room.home.parent().expect("a folder");
        let folder = serde_json::to_string(folder).expect("JSON");
        let places = [folder.trim_matches('"').to_owned(), device];
        let asked = room.engine.told();
        said.extend(asked.iter().map(|asked| told(asked, &places)));
        said.append(&mut room.engine.state().did);
        assert!(room.ended.is_empty(), "{line}");
        let name = line.split('"').nth(1).expect("its name");
        found.push(format!("{name}: {}", said.join(" | ")));
    }
    let expected: Vec<_> = include_str!("answers.txt").lines().collect();
    for (n, line) in lines.iter().enumerate() {
        let (answer, why) = expected[n].split_once(" // ").expect("why it is so");
        assert_eq!(
            found[n].trim_end(),
            answer.trim_end(),
            "line {}: {line}",
            n + 1
        );
        assert!(why.starts_with("Mac: ") || why.starts_with("Ours: "));
    }
    assert_eq!(expected.len(), lines.len());
}

#[tokio::test]
async fn no_line_does_anything_for_one_that_nobody_allowed() {
    for line in lines() {
        let mut room = Room::new();
        room.host.share(true, room.now);
        let conn = room.open(aere_secure::Way::Ssh);
        for _ in 0..3 {
            room.line(conn, line.as_bytes()).await;
        }
        assert!(room.lines(conn).is_empty(), "{line}");
        assert!(!room.follows());
        assert!(room.engine.state().asked.is_empty(), "{line}");
        // A chat goes on while somebody stands outside.
        let thread = thread(CHAT, super::fake::PROJECT);
        room.engine.happen(EngineEvent::ThreadUpdated { thread });
        room.settle().await;
        assert!(room.lines(conn).is_empty(), "{line}");
        // It has only so many.
        for _ in 0..2 {
            room.line(conn, line.as_bytes()).await;
        }
        assert_eq!(room.ended, [conn], "{line}");
    }
}
