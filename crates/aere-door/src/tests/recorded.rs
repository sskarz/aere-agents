//! The lines that today's iPhone app sends (recorded/requests.jsonl), each answered as the Mac answers it.

use std::path::Path;

use aere_wire::{Event, Request as Asked};
use loft_protocol::{
    Event as EngineEvent, QueuedMessage, Request, RequestKind, Thread, ThreadId, ThreadStatus,
};
use serde_json::json;

use super::fake::{CHAT, PLAIN, request, thread};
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
            { "id": "r", "question": "And then?", "options": [{ "label": "c" }] },
        ] });
        // Two questions together are shown as "….0" and "….1": the lines ask about a single one, unless they go back.
        let mut asks = request("ask-1", RequestKind::Question, detail);
        if let Some(questions) = asks.detail["questions"].as_array_mut() {
            questions.truncate(1);
        }
        state.requests.push(asks);
        let mut chat: Thread = thread(CHAT, super::fake::PROJECT);
        chat.status = match line {
            line if line.contains("reopen") => ThreadStatus::Archived,
            _ => ThreadStatus::WaitingApproval,
        };
        state.threads[0] = chat;
        let waits = QueuedMessage {
            id: 7,
            text: "next".into(),
            attachments: Vec::new(),
            queued_at_ms: 1,
        };
        state.queues.push((ThreadId(CHAT.into()), vec![waits]));
        assert_eq!(PLAIN, EARLIER);
    }
    let conn = room.phone().await;
    if !line.starts_with("{\"file\"") {
        let file = lines.iter().find(|line| line.starts_with("{\"file\""));
        for (from, id) in [(0, "f1")] {
            let mut part: serde_json::Value =
                serde_json::from_str(file.expect("the file's line")).expect("JSON");
            // All of it at once: the recorded one says as many bytes as it has.
            part["file"]["id"] = json!(id);
            part["file"]["_1"]["from"] = json!(from);
            room.line(conn, part.to_string().as_bytes()).await;
        }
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
        Event::ProjectSettings { id, settings } => format!("{id} settings {}", settings.is_some()),
        Event::Media { id, media } => format!("{id} media {:?}", media.state),
        Event::Artifact { id, artifact } => format!("{id} artifact {:?}", artifact.state),
        Event::Notes { notes } => format!("notes {}", notes.is_on),
        Event::Note { id, text } => format!("{id} note {}", text.is_some()),
        Event::Port { stream, message } => format!("port {stream} {message:?}"),
        other => format!("{other:?}"),
    }
}

fn told(request: &Request) -> String {
    let words = format!("{request:?}");
    let end = words.find([' ', '{']).unwrap_or(words.len());
    words[..end].to_owned()
}

#[tokio::test]
async fn every_line_is_answered_as_the_mac_answers_it() {
    let lines = lines();
    let mut found = Vec::new();
    for line in &lines {
        let (mut room, conn) = prepared(&lines, line).await;
        let asked = aere_wire::read::<Asked>(line.as_bytes()).expect("a line this door knows");
        let events = room.ask(conn, &asked).await;
        assert!(room.ended.is_empty() || line.contains("orgetMe") || line.contains("askAgain"));
        let mut said: Vec<_> = events
            .iter()
            // What stands around an answer, and has tests of its own.
            .filter(|event| {
                !matches!(
                    event,
                    Event::Projects { .. }
                        | Event::Options { .. }
                        | Event::Commands { .. }
                        | Event::Usage { .. }
                )
            })
            .map(words)
            .collect();
        said.extend(room.engine.told().iter().map(told));
        if room.ended.contains(&conn) {
            said.push("closed".into());
        }
        let name: String = line.chars().take_while(|it| *it != ':').collect();
        found.push(format!(
            "{} {}",
            name.trim_matches(['{', '"']),
            said.join(" | ")
        ));
    }
    let expected = include_str!("answers.txt");
    let found = found.join("\n") + "\n";
    if found != expected {
        println!("{found}");
    }
    for (n, (found, expected)) in found.lines().zip(expected.lines()).enumerate() {
        assert_eq!(found, expected, "line {}: {}", n + 1, lines[n]);
    }
    assert_eq!(expected.lines().count(), lines.len());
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
