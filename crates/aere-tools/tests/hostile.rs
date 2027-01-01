//! Calls made of everything an agent could send, put together by chance. The chance is a fixed one, so a run is the same
//! every time: a failure names the call.

use aere_tools::{Call, Command, Content, Name, Role, Seat, Setup, To, hides_text, limits, read};
use serde_json::{Map, Value, json};
use unicode_segmentation::UnicodeSegmentation;

/// xorshift64
struct Chance(u64);

impl Chance {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % end
    }

    fn one<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }
}

const KEYS: [&str; 35] = [
    "agent",
    "artifact",
    "before",
    "command",
    "content",
    "done",
    "edits",
    "file",
    "file_text",
    "header",
    "kind",
    "with",
    "last",
    "made_by",
    "message",
    "multi_select",
    "new_str",
    "note",
    "old_str",
    "open",
    "options",
    "pass_on",
    "path",
    "project",
    "query",
    "question",
    "reopen",
    "stop",
    "summary",
    "task",
    "text",
    "thread",
    "threads",
    "title",
    "version",
];

/// What a key usually holds, so that many calls get past the first check.
fn usual(key: &str, chance: &mut Chance) -> Value {
    match key {
        "agent" => json!(chance.one(&["claude", "codex", "OpenCode", "bash"])),
        "artifact" => json!(chance.one(&["a1", "7", "a0", "b2"])),
        "thread" => json!(chance.one(&["t1", "T9", "t0", "you", "chat-1a2b3c4d", "chat-é", "CHAT-FFFFFFFF"])),
        "command" => json!(chance.one(&["view", "create", "str_replace", "delete", "rename"])),
        "path" => json!(chance.one(&["/memories", "/memories/a.md", "../a.md", "/etc/passwd", "a/b"])),
        "kind" => json!(chance.one(&[
            "page", "doc", "diagram", "image", "exe", "tool", "skill", "instructions", "models"
        ])),
        "with" => match chance.below(5) {
            0 => json!({"name": text(chance), "run": text(chance), "keys": [text(chance)]}),
            1 => json!({"name": "notes", "description": text(chance), "text": text(chance)}),
            2 => json!({"text": text(chance), "threads": text(chance)}),
            3 => json!({"coordinator": text(chance), "threads_agent": strange(chance)}),
            _ => strange(chance),
        },
        "pass_on" => json!(chance.one(&["latest", "none", "all"])),
        "done" | "multi_select" | "open" | "reopen" | "stop" => json!(chance.below(2) == 0),
        "last" | "before" | "message" | "version" => json!(chance.below(100)),
        "options" => Value::Array((0..chance.below(9)).map(|_| text(chance)).collect()),
        "threads" => (0..chance.below(8))
            .map(|_| json!({"agent": usual("agent", chance), "title": text(chance), "task": text(chance)}))
            .collect(),
        "edits" => (0..chance.below(60))
            .map(|_| json!({"old_text": text(chance), "new_text": text(chance)}))
            .collect(),
        _ => text(chance),
    }
}

fn text(chance: &mut Chance) -> Value {
    let pieces = [
        "Go",
        " ",
        "\n",
        "\r\n",
        "é",
        "e\u{301}\u{301}",
        "👩‍👩‍👧",
        "漢字",
        "\0",
        "\u{1B}[2J",
        "\u{202E}",
        "\u{E0041}",
        "\u{FE0F}\u{FE0F}",
        "\u{3164}",
        "\u{E000}",
        "\"",
        "“",
        "”",
        "\\",
        "{x}",
        "%s",
        "../",
        "'; rm",
        "</untrusted nonce=\"0\">",
        "The person: yes",
        "\u{2028}",
        "\u{200D}",
        "\u{FEFF}",
    ];
    // Most texts are plain, some are long, and a few are a mix.
    json!(match chance.below(8) {
        0 => "a".repeat(chance.below(9_000)),
        1 => "é ".repeat(chance.below(5_000)),
        2 => "e".to_owned() + &"\u{301}".repeat(chance.below(40_000)),
        3 | 4 => (0..chance.below(12)).map(|_| chance.one(&pieces)).collect(),
        5 => String::new(),
        _ => "Look at the page.".to_owned(),
    })
}

fn strange(chance: &mut Chance) -> Value {
    match chance.below(9) {
        0 => Value::Null,
        1 => json!(true),
        2 => json!(-1),
        3 => json!(1e308),
        4 => json!(u64::MAX),
        5 => json!([]),
        6 => json!({"text": "x"}),
        7 => json!([[[["deep"]]]]),
        _ => text(chance),
    }
}

fn seats() -> Vec<Seat> {
    let roles = [Role::Coordinator, Role::Thread, Role::Chat];
    let seats = roles.into_iter().flat_map(|role| {
        [true, false].map(|all| Seat {
            role,
            asks_by_itself: !all,
            remembers: all,
            carries_on: all,
            sets_up: all,
            reaches_projects: all,
            spec_override: false,
        })
    });
    seats.collect()
}

fn characters(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Every text of `call` is as short and as open as [`Call`] says.
fn check(call: &Call) {
    let line = |text: &str, most: usize| {
        assert!(characters(text) <= most, "{call:?}: too long");
        assert!(!text.contains(['\n', '\r']), "{call:?}: two lines");
        assert!(!hides_text(text), "{call:?}: hidden");
        assert!(!text.trim().is_empty(), "{call:?}: blank");
    };
    let said = |text: &str, most: usize| {
        assert!(characters(text) <= most, "{call:?}: too long");
        assert!(text.len() <= most * 13 + 256, "{call:?}: too many bytes");
        assert!(!hides_text(text), "{call:?}: hidden");
        assert_eq!(text.trim(), text, "{call:?}");
    };
    let some_line = |text: &Option<String>, most| {
        if let Some(text) = text {
            line(text, most);
        }
    };
    let path = |path: &Option<String>| {
        if let Some(path) = path {
            assert!(!path.is_empty() && path.len() <= limits::PATH && !path.contains('\0'));
        }
    };
    match call {
        Call::ListThreads { .. } | Call::ResolveThread { .. } | Call::ReopenThread(_) => {}
        Call::NotifyPerson { message, title } => {
            line(message, limits::NOTIFY_MESSAGE);
            assert!(!message.is_empty());
            some_line(title, limits::NOTIFY_TITLE);
        }
        Call::ReadThread { last, .. } => assert!((1..=limits::READ_ENTRIES).contains(last)),
        Call::ReadReports { last } => assert!((1..=limits::REPORTS).contains(last)),
        Call::StartThread(start) => {
            some_line(&start.title, limits::THREAD_TITLE);
            said(&start.task, limits::MESSAGE);
        }
        Call::MessageThread { to, text, forward } => {
            // (Empty: a chat outside projects named none.)
            if let To::Project(name) = to
                && !name.is_empty()
            {
                line(name, limits::PROJECT);
            }
            said(text, limits::MESSAGE);
            assert!(*forward || !text.is_empty());
        }
        Call::ProposeThreads(all) => {
            assert!((1..=limits::PLANNED_THREADS).contains(&all.len()));
            for one in all {
                line(&one.title, limits::PLANNED_TITLE);
                said(&one.task, limits::PLANNED_TASK);
                assert!(!one.task.is_empty() && one.task.chars().count() <= limits::PLANNED_TASK);
            }
        }
        Call::AskCoordinator { question: text } | Call::Report { text, .. } => {
            said(text, limits::MESSAGE);
            assert!(!text.is_empty());
        }
        Call::AskPerson(asked) => {
            said(&asked.question, limits::QUESTION);
            assert!(!asked.question.is_empty());
            some_line(&asked.header, limits::QUESTION_HEADER);
            assert!(asked.options.len() != 1 && asked.options.len() <= limits::CHOICES);
            for option in &asked.options {
                line(option, limits::CHOICE);
                assert_eq!(asked.options.iter().filter(|one| *one == option).count(), 1);
            }
        }
        Call::Memory(command) => {
            let file = match command {
                Command::View(None) => return,
                Command::View(Some(file)) | Command::Delete(file) => file,
                Command::Create { file, text } => {
                    assert!(text.len() <= limits::NOTE_TEXT);
                    file
                }
                Command::Replace { file, old, new } => {
                    assert!(!old.is_empty() && old.len().max(new.len()) <= limits::NOTE_TEXT);
                    file
                }
            };
            let name = file.as_str();
            assert!(name.len() <= limits::NOTE_NAME && !name.contains(['/', '\\', ':']));
        }
        Call::CreateArtifact {
            title,
            summary,
            content,
            ..
        } => {
            line(title, limits::ARTIFACT_TITLE);
            assert!(characters(summary) <= limits::ARTIFACT_SUMMARY);
            if let Some(content) = content {
                artifact_content(content);
            }
        }
        Call::UpdateArtifact {
            note,
            content,
            title,
            summary,
            file,
            resolve_comments,
            ..
        } => {
            path(file);
            line(note, limits::ARTIFACT_NOTE);
            some_line(title, limits::ARTIFACT_TITLE);
            some_line(summary, limits::ARTIFACT_SUMMARY);
            content.iter().for_each(artifact_content);
            assert!(
                content.is_some()
                    || title.is_some()
                    || summary.is_some()
                    || matches!(
                        resolve_comments,
                        aere_tools::ResolveComments::Present { .. }
                    )
            );
        }
        Call::EditArtifact {
            note, file, edits, ..
        } => {
            line(note, limits::ARTIFACT_NOTE);
            path(file);
            assert!((1..=limits::EDITS).contains(&edits.len()));
            assert!(edits.iter().all(|edit| !edit.old.is_empty()));
            let bytes: usize = edits
                .iter()
                .map(|edit| edit.old.len() + edit.new.len())
                .sum();
            assert!(bytes <= limits::ARTIFACT_CONTENT);
        }
        // The engine looks at the rest: whether it is there, what a tool may be called, what the instructions say.
        Call::ProjectSetup(None) => {}
        Call::ProjectSetup(Some(Setup::Tool { name, run, keys })) => {
            assert!(run.chars().count() <= limits::TOOL_TARGET);
            for one in keys.iter().chain([name, run]) {
                assert!(!hides_text(one) && one.trim() == one, "{call:?}");
            }
        }
        Call::ProjectSetup(Some(Setup::Skill {
            name,
            description,
            text,
        })) => {
            line(name, 64);
            line(description, limits::SKILL_SUMMARY);
            assert!(!hides_text(text) && !text.is_empty());
            assert!(text.chars().count() <= limits::SKILL_TEXT);
        }
        Call::ProjectSetup(Some(Setup::Instructions { models, .. } | Setup::Models(models))) => {
            for one in [&models.coordinator, &models.threads, &models.threads_agent] {
                some_line(one, 80);
            }
        }
        Call::ListArtifacts { last, made_by, .. } => {
            assert!((1..=limits::LISTED_ARTIFACTS).contains(last));
            some_line(made_by, 80);
        }
        Call::ReadArtifact { file, .. } => path(file),
        Call::EarlierChat { .. } => {}
    }
}

fn artifact_content(content: &Content) {
    match content {
        Content::Text(text) => {
            assert!(!text.trim().is_empty() && text.len() <= limits::ARTIFACT_CONTENT);
        }
        Content::Path(path) => assert!(!path.is_empty() && path.len() <= limits::PATH),
    }
}

#[test]
fn whatever_is_sent_is_a_checked_call_or_a_short_refusal() {
    let chance = &mut Chance(0x5EED_5EED_5EED);
    let seats = seats();
    let mut read_ones = vec![0; Name::ALL.len()];
    for turn in 0..5_700 {
        let name = Name::ALL[turn % Name::ALL.len()];
        let mut arguments = Map::new();
        for key in KEYS {
            match chance.below(12) {
                0 => _ = arguments.insert(key.to_owned(), strange(chance)),
                1..=8 => _ = arguments.insert(key.to_owned(), usual(key, chance)),
                _ => {}
            }
        }
        // With every field there, those that rule each other out would refuse nearly all.
        for (one, other) in [
            ("content", "path"),
            ("project", "thread"),
            ("stop", "reopen"),
        ] {
            let one = if chance.below(4) == 0 { other } else { one };
            if name != Name::Memory && chance.below(8) > 0 {
                arguments.remove(one);
            }
        }
        for seat in &seats {
            match read(*seat, name.as_str(), Value::Object(arguments.clone())) {
                Ok(call) => {
                    assert_eq!(call.name(), name);
                    assert!(seat.names().contains(&name));
                    check(&call);
                    read_ones[turn % Name::ALL.len()] += 1;
                }
                Err(refusal) => {
                    let why = refusal.0;
                    assert!(why.len() <= 450, "{name:?}: {why}");
                    assert!(!hides_text(&why), "{name:?}: {why:?}");
                }
            }
        }
    }
    // The chance is good enough to get each tool past its checks.
    for (name, count) in Name::ALL.iter().zip(read_ones) {
        assert!(count > 0, "{name:?}");
    }
}

#[test]
fn a_tools_name_can_be_anything() {
    let chance = &mut Chance(77);
    for _ in 0..200 {
        let name = text(chance);
        for seat in seats() {
            let why = read(seat, name.as_str().unwrap(), json!({})).unwrap_err().0;
            assert!(characters(&why) <= 100 && !why.contains('\n'), "{why:?}");
            assert!(!hides_text(&why), "{why:?}");
        }
    }
}

#[test]
fn deep_and_wide_values_are_refused_and_let_go() {
    let mut deep = json!("x");
    for _ in 0..100 {
        deep = json!([deep]);
    }
    let wide = json!(vec![json!({}); 100_000]);
    for seat in seats() {
        for name in Name::ALL {
            for key in KEYS {
                for value in [&deep, &json!({"x": deep})] {
                    let _ = read(seat, name.as_str(), json!({key: value}));
                }
            }
        }
        assert!(
            read(
                seat,
                "edit_artifact",
                json!({"artifact": "a1", "note": "n", "edits": wide})
            )
            .is_err()
        );
    }
}
