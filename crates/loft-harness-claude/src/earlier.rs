// Added for Aere Agents.
//! Claude Code's own earlier chats. It has no command that lists them; it
//! keeps each in a file, `~/.claude/projects/<folder>/<id>.jsonl`, an entry a
//! line. They are read here, and never changed: which there are, what they
//! are called and which of a chat's entries still count, as Claude Code's own
//! SDK does it (0.3.358).

use crate::translate::{Backwards, spoken};
use anyhow::{Context as _, Result};
use loft_harness::earlier::{Gone, LONGEST_TITLE, Past, chat, line, page};
use loft_protocol::{EarlierChat, EarlierPage};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

const ON_A_PAGE: usize = 50;
/// More folders and files than that aren't looked at.
const MOST_FOLDERS: usize = 20_000;
const MOST_FILES: usize = 200_000;
/// So much of a file's beginning and of its end is read for the list.
const HEAD: u64 = 128 * 1024;
const TAIL: u64 = 64 * 1024;
/// A longer entry is passed over: a picture of 20 MB fits.
const LONGEST_ENTRY: usize = 32 * 1024 * 1024;
/// Of a longer file, only so much of its end is read.
const LONGEST_FILE: u64 = 512 * 1024 * 1024;
/// So many entries are looked at, the last ones.
const MOST_ENTRIES: usize = if cfg!(test) { 1_000 } else { 500_000 };

/// Where Claude Code keeps them.
fn projects(env: &HashMap<String, String>) -> Option<PathBuf> {
    let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
    let own = set("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let home = || {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        Some(PathBuf::from(set(home)?).join(".claude"))
    };
    Some(own.or_else(home)?.join("projects")).filter(|path| path.is_absolute())
}

/// Claude Code's ids are UUIDs, and one goes into its arguments.
fn is_id(id: &str) -> bool {
    let shape = id
        .bytes()
        .map(|b| if b.is_ascii_hexdigit() { b'0' } else { b });
    shape.eq(*b"00000000-0000-0000-0000-000000000000")
}

struct Kept {
    at_ms: i64,
    id: String,
    path: PathBuf,
}

/// Every chat there is a file of, the last changed first.
fn all(projects: &Path) -> Vec<Kept> {
    let folders = std::fs::read_dir(projects).into_iter().flatten().flatten();
    let files = folders.take(MOST_FOLDERS).flat_map(|folder| {
        let files = std::fs::read_dir(folder.path()).into_iter().flatten();
        files.flatten()
    });
    let mut all: Vec<Kept> = files
        .take(MOST_FILES)
        .filter_map(|file| {
            let path = file.path();
            let id = file
                .file_name()
                .to_str()?
                .strip_suffix(".jsonl")?
                .to_owned();
            // (Through a link too, but only a real file: a pipe would wait.)
            let meta = is_id(&id).then(|| std::fs::metadata(&path).ok())??;
            let at = meta.is_file().then(|| meta.modified().ok())??;
            let at = at.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(Kept {
                at_ms: i64::try_from(at.as_millis()).ok()?,
                id,
                path,
            })
        })
        .collect();
    all.sort_by(|a, b| (b.at_ms, &b.id).cmp(&(a.at_ms, &a.id)));
    // A chat that is in two folders is the one that was used last.
    let mut seen = HashSet::new();
    all.retain(|kept| seen.insert(kept.id.clone()));
    all
}

pub(crate) fn list(env: &HashMap<String, String>, after: Option<&str>) -> Result<EarlierPage> {
    let projects = projects(env).context("no home folder")?;
    let after = after.and_then(|after| {
        let (at, id) = after.split_once(' ')?;
        Some((at.parse::<i64>().ok()?, id.to_owned()))
    });
    let mut chats = Vec::new();
    let mut next = Value::Null;
    for kept in all(&projects) {
        if after
            .as_ref()
            .is_some_and(|(at, id)| (kept.at_ms, &kept.id) >= (*at, id))
        {
            continue;
        }
        if chats.len() == ON_A_PAGE {
            break;
        }
        // One that can't be read is none.
        let Some(chat) = about(&kept) else {
            continue;
        };
        next = json!(format!("{} {}", kept.at_ms, kept.id));
        chats.push(chat);
    }
    if chats.len() < ON_A_PAGE {
        next = Value::Null;
    }
    Ok(page(chats, &next))
}

/// What the ends of a chat's file say about it.
#[derive(Default)]
struct About {
    folder: Option<String>,
    /// Moved to since.
    moved: Option<String>,
    named: Option<String>,
    by_claude: Option<String>,
    last_message: Option<String>,
    summary: Option<String>,
    first_message: Option<String>,
    is_part: bool,
}

impl About {
    fn entry(&mut self, entry: &Value, is_head: bool) {
        let text = |key: &str| {
            let text = entry[key].as_str().filter(|text| !text.trim().is_empty())?;
            Some(line(text, LONGEST_TITLE))
        };
        let path = |key: &str| Some(entry[key].as_str()?.to_owned());
        match entry["type"].as_str().unwrap_or_default() {
            "custom-title" => self.named = text("customTitle").or(self.named.take()),
            "ai-title" => self.by_claude = text("aiTitle").or(self.by_claude.take()),
            "last-prompt" => self.last_message = text("lastPrompt").or(self.last_message.take()),
            "summary" => self.summary = text("summary").or(self.summary.take()),
            "relocated" => self.moved = path("relocatedCwd").or(self.moved.take()),
            kind => {
                // A subagent's own file.
                self.is_part |= is_head && self.folder.is_none() && entry["isSidechain"] == true;
                if self.folder.is_none() {
                    self.folder = path("cwd");
                }
                if kind == "user" && self.first_message.is_none() {
                    self.first_message = first_words(entry);
                }
            }
        }
    }
}

fn first_words(entry: &Value) -> Option<String> {
    if entry["isMeta"] == true || entry["isCompactSummary"] == true {
        return None;
    }
    let content = &entry["message"]["content"];
    let blocks = content.as_array().into_iter().flatten();
    let texts = blocks.filter_map(|block| block["text"].as_str());
    let said = content.as_str().into_iter().chain(texts).find_map(spoken)?;
    Some(line(&said, LONGEST_TITLE))
}

fn about(kept: &Kept) -> Option<EarlierChat> {
    let mut file = loft_config::open_real_file(&kept.path).ok()?;
    let length = file.metadata().ok()?.len();
    let mut about = About::default();
    let mut read = |from: u64, most: u64, is_head: bool| -> Option<()> {
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut bytes = Vec::new();
        file.by_ref().take(most).read_to_end(&mut bytes).ok()?;
        // Whole lines only: the first and the last may be cut.
        let skip = if from == 0 { 0 } else { 1 };
        for line in bytes.split(|b| *b == b'\n').skip(skip) {
            if let Ok(entry) = serde_json::from_slice::<Value>(line) {
                about.entry(&entry, is_head);
            }
        }
        Some(())
    };
    read(0, HEAD, true)?;
    if length > HEAD {
        // From the byte before, so that a line that begins there is whole.
        read(length - TAIL - 1, TAIL + 1, false)?;
    }
    if about.is_part {
        return None;
    }
    let named = about.named.or(about.by_claude);
    let is_message = named.is_none();
    let title = named
        .or(about.last_message)
        .or(about.summary)
        .or(about.first_message)?;
    // Without a folder it can't be gone on with.
    let folder = about.moved.or(about.folder)?;
    let mut chat = chat(
        &json!(kept.id),
        &json!(title),
        &json!(folder),
        &json!(kept.at_ms),
    )?;
    chat.folder.as_ref()?;
    chat.is_message = is_message;
    Some(chat)
}

/// What says where an entry belongs.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    #[serde(rename = "type")]
    kind: String,
    uuid: Option<String>,
    parent_uuid: Option<String>,
    /// Before a compaction, which begins anew.
    logical_parent_uuid: Option<String>,
    is_sidechain: Option<bool>,
    message: Option<PlaceOfMessage>,
    /// What a step gave has one of these.
    tool_use_result: Option<IgnoredAny>,
    #[serde(rename = "sourceToolAssistantUUID")]
    source: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct PlaceOfMessage {
    id: Option<String>,
}

struct Entry {
    from: u64,
    length: usize,
    place: Place,
}

impl Entry {
    fn is_said(&self) -> bool {
        matches!(self.place.kind.as_str(), "user" | "assistant")
    }

    /// Something a subagent said or did.
    fn is_part(&self) -> bool {
        self.place.is_sidechain == Some(true)
    }

    fn is_result(&self) -> bool {
        self.place.kind == "user"
            && (self.place.tool_use_result.is_some() || self.place.source.is_some())
    }
}

pub(crate) fn read(env: &HashMap<String, String>, id: &str) -> Result<Past> {
    if !is_id(id) {
        return Err(Gone.into());
    }
    let projects = projects(env).context("no home folder")?;
    let kept = all(&projects).into_iter().find(|kept| kept.id == id);
    let Some(kept) = kept else {
        return Err(Gone.into());
    };
    let mut file =
        loft_config::open_real_file(&kept.path).context("the chat's file can't be read")?;
    let length = file.metadata()?.len();
    let begin = length.saturating_sub(LONGEST_FILE);
    file.seek(SeekFrom::Start(begin))?;
    // (Claude Code may be writing on.)
    let now = BufReader::with_capacity(1 << 16, (&file).take(length - begin));
    let (entries, are_all) = places(now, begin)?;
    let mut chat = Backwards::default();
    let mut is_cut = begin > 0 || !are_all;
    let counting = that_count(&entries);
    for at in counting.into_iter().rev() {
        if chat.is_full() {
            is_cut = true;
            break;
        }
        let entry = &entries[at];
        let mut bytes = vec![0; entry.length];
        file.seek(SeekFrom::Start(entry.from))?;
        file.read_exact(&mut bytes)?;
        if let Ok(entry) = serde_json::from_slice(&bytes) {
            chat.entry(&entry);
        }
    }
    let mut past = chat.into_past();
    if is_cut {
        past.set_cut();
    }
    Ok(past)
}

/// Where the entries of a chat are, from `at` on, in their order, and
/// whether that is all of them.
fn places(mut from: impl BufRead, mut at: u64) -> Result<(Vec<Entry>, bool)> {
    let mut are_all = true;
    let mut entries = Vec::new();
    let mut line = Vec::new();
    // Not from the beginning: the rest of a line that began before.
    let mut is_rest = at > 0;
    loop {
        line.clear();
        let mut length = 0;
        let ended = loop {
            let more = from.fill_buf()?;
            if more.is_empty() {
                break true;
            }
            let end = more.iter().position(|b| *b == b'\n');
            let part = &more[..end.unwrap_or(more.len())];
            if line.len() + part.len() <= LONGEST_ENTRY {
                line.extend_from_slice(part);
            }
            length += part.len();
            let used = part.len() + usize::from(end.is_some());
            from.consume(used);
            if end.is_some() {
                break false;
            }
        };
        let is_whole = !std::mem::take(&mut is_rest) && length == line.len();
        let place = is_whole.then(|| serde_json::from_slice::<Place>(&line));
        if let Some(Ok(place)) = place {
            let entry = Entry {
                from: at,
                length,
                place,
            };
            // (Others say nothing about where they belong.)
            if entry.is_said() || entry.place.uuid.is_some() {
                entries.push(entry);
            }
            if entries.len() >= 2 * MOST_ENTRIES {
                entries.drain(..MOST_ENTRIES);
                are_all = false;
            }
        }
        if ended {
            return Ok((entries, are_all));
        }
        at += length as u64 + 1;
    }
}

/// Which entries the chat consists of now, in their order. Going back in a
/// chat leaves the entries after that point in the file: only those count
/// that the last one follows from.
fn that_count(entries: &[Entry]) -> Vec<usize> {
    let by_id: HashMap<&str, usize> = (entries.iter().enumerate())
        .filter_map(|(at, entry)| Some((entry.place.uuid.as_deref()?, at)))
        .collect();
    let last = entries
        .iter()
        .rposition(|entry| entry.is_said() && !entry.is_part());
    let mut counts = vec![false; entries.len()];
    let mut next = last;
    while let Some(at) = next.filter(|at| !counts[*at]) {
        counts[at] = true;
        let place = &entries[at].place;
        let before = place
            .parent_uuid
            .as_ref()
            .or(place.logical_parent_uuid.as_ref());
        next = before.and_then(|id| {
            // One that isn't there (too long, or before what is read): the
            // one before it in the file.
            let known = by_id.get(id.as_str()).copied();
            known.or_else(|| {
                entries[..at]
                    .iter()
                    .rposition(|e| e.is_said() && !e.is_part())
            })
        });
    }
    // Steps made at once stand side by side, and only the last of them and
    // of what they gave is followed from.
    let messages: HashSet<&str> = (entries.iter().zip(&counts))
        .filter(|(entry, counts)| **counts && entry.place.kind == "assistant")
        .filter_map(|(entry, _)| entry.place.message.as_ref()?.id.as_deref())
        .collect();
    let mut beside: HashSet<&str> = HashSet::new();
    for (at, entry) in entries.iter().enumerate() {
        let place = &entry.place;
        let message = place.message.as_ref().and_then(|m| m.id.as_deref());
        if place.kind == "assistant"
            && !entry.is_part()
            && message.is_some_and(|id| messages.contains(id))
        {
            counts[at] = true;
            beside.extend(place.uuid.as_deref());
        }
    }
    (0..entries.len())
        .filter(|at| {
            let entry = &entries[*at];
            let parent = entry.place.parent_uuid.as_deref();
            // What a step gave follows from the step itself.
            counts[*at]
                || (!entry.is_part()
                    && entry.is_result()
                    && parent.is_some_and(|p| beside.contains(p)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_harness::earlier::Said;
    use loft_protocol::ItemBody;
    use std::fs::File;
    use std::io::Write as _;
    use std::time::{Duration, SystemTime};

    const A: &str = "0dc08428-62b9-4d96-9aa8-38e22071deda";
    const B: &str = "1dc08428-62b9-4d96-9aa8-38e22071deda";

    /// A person's home with chats in it.
    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn env(&self) -> HashMap<String, String> {
            let home = self.0.path().to_str().unwrap().to_owned();
            HashMap::from(["HOME", "USERPROFILE"].map(|name| (name.to_owned(), home.clone())))
        }

        /// Last used `at` seconds after some moment.
        fn chat(&self, id: &str, at: u64, entries: &[Value]) -> PathBuf {
            let folder = self.0.path().join(".claude/projects/-code-site");
            std::fs::create_dir_all(&folder).unwrap();
            let path = folder.join(format!("{id}.jsonl"));
            let mut file = File::create(&path).unwrap();
            for entry in entries {
                writeln!(file, "{entry}").unwrap();
            }
            let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_000_000 + at);
            file.set_modified(when).unwrap();
            path
        }

        fn list(&self) -> Vec<EarlierChat> {
            list(&self.env(), None).unwrap().chats
        }

        fn read(&self, id: &str) -> Vec<String> {
            let past = read(&self.env(), id).unwrap();
            past.into_said().map(|said| words(&said)).collect()
        }
    }

    fn words(said: &Said) -> String {
        match &said.body {
            ItemBody::UserMessage { text, .. } => format!("> {text}"),
            ItemBody::AssistantMessage { text } | ItemBody::Notice { text, .. } => text.clone(),
            ItemBody::ToolCall { title, .. } => {
                let gave = said.result.as_ref().map(|r| r.output.as_str());
                format!("{title}: {}", gave.unwrap_or("nothing"))
            }
            other => panic!("{other:?}"),
        }
    }

    fn entry(kind: &str, id: &str, before: Option<&str>, content: Value) -> Value {
        json!({ "type": kind, "uuid": id, "parentUuid": before, "isSidechain": false,
            "cwd": "/code/site", "message": { "role": kind, "id": id, "content": content } })
    }

    fn user(id: &str, before: Option<&str>, text: &str) -> Value {
        entry("user", id, before, json!(text))
    }

    fn reply(id: &str, before: &str, text: &str) -> Value {
        entry(
            "assistant",
            id,
            Some(before),
            json!([{ "type": "text", "text": text }]),
        )
    }

    #[test]
    fn the_last_used_comes_first_with_its_folder_and_name() {
        let home = Home::new();
        home.chat(
            A,
            1,
            &[
                user("1", None, "Fix the login page"),
                json!({ "type": "ai-title", "aiTitle": "Login page", "sessionId": A }),
            ],
        );
        home.chat(B, 2, &[user("1", None, "Hello <b>you</b>")]);
        let chats = home.list();
        let ids: Vec<_> = chats.iter().map(|chat| chat.id.as_str()).collect();
        assert_eq!(ids, [B, A]);
        assert_eq!(
            (chats[0].title.as_str(), chats[0].is_message),
            ("Hello <b>you</b>", true)
        );
        assert_eq!(
            (chats[1].title.as_str(), chats[1].is_message),
            ("Login page", false)
        );
        assert_eq!(chats[1].folder.as_deref(), Some("/code/site"));
        assert_eq!(chats[1].updated_at_ms, Some(1_798_000_001_000));
    }

    #[test]
    fn the_persons_name_for_it_wins_over_claudes() {
        let home = Home::new();
        home.chat(
            A,
            1,
            &[
                user("1", None, "Hi"),
                json!({ "type": "custom-title", "customTitle": "Mine" }),
                json!({ "type": "custom-title", "customTitle": "Mine too" }),
                json!({ "type": "ai-title", "aiTitle": "Claude's" }),
                json!({ "type": "relocated", "relocatedCwd": "/code/moved" }),
            ],
        );
        let chat = &home.list()[0];
        assert_eq!(chat.title, "Mine too");
        assert_eq!(chat.folder.as_deref(), Some("/code/moved"));
    }

    #[test]
    fn a_long_file_is_read_at_its_ends() {
        let home = Home::new();
        let middle = json!({ "type": "attachment", "text": "x".repeat(300_000) });
        let end = json!({ "type": "ai-title", "aiTitle": "Named late" });
        home.chat(A, 1, &[user("1", None, "Hi"), middle, end]);
        assert_eq!(home.list()[0].title, "Named late");
    }

    #[test]
    fn what_is_no_chat_is_left_out() {
        let home = Home::new();
        let mut part = user("1", None, "Dig");
        part["isSidechain"] = true.into();
        home.chat(A, 1, &[part]);
        home.chat(B, 1, &[json!({ "type": "attachment", "cwd": "/a" })]);
        home.chat("agent-7", 1, &[user("1", None, "Hi")]);
        home.chat("notes", 1, &[user("1", None, "Hi")]);
        assert_eq!(home.list(), []);
        // Nothing there at all.
        assert_eq!(Home::new().list(), []);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_in_a_chats_place_holds_nothing_up() {
        let home = Home::new();
        let path = home.chat(A, 1, &[]);
        std::fs::remove_file(&path).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        assert_eq!(home.list(), []);
        assert!(read(&home.env(), A).unwrap_err().is::<Gone>());
    }

    #[test]
    fn pages_go_on_where_the_last_one_ended() {
        let home = Home::new();
        let id = |n: u64| format!("{n:08x}-62b9-4d96-9aa8-38e22071deda");
        for n in 0..120 {
            // Two at each moment.
            home.chat(&id(n), n / 2, &[user("1", None, &n.to_string())]);
        }
        let (mut after, mut all, mut pages) = (None, Vec::new(), 0);
        loop {
            let page = list(&home.env(), after.as_deref()).unwrap();
            all.extend(page.chats.into_iter().map(|chat| chat.title));
            pages += 1;
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        let expected: Vec<_> = (0..120).rev().map(|n| n.to_string()).collect();
        assert_eq!((pages, all), (3, expected));
        // Words that aren't ours are the first page.
        assert_eq!(list(&home.env(), Some("x")).unwrap().chats.len(), ON_A_PAGE);
    }

    #[test]
    fn only_what_the_chat_consists_of_now_is_read() {
        let home = Home::new();
        let mut part = user("s", Some("2"), "a subagent's");
        part["isSidechain"] = true.into();
        home.chat(
            A,
            1,
            &[
                user("1", None, "one"),
                json!({ "type": "attachment", "uuid": "a", "parentUuid": "1" }),
                reply("2", "a", "two"),
                user("3", Some("2"), "taken back"),
                reply("4", "3", "for nothing"),
                // Back to after the second.
                user("5", Some("2"), "instead"),
                reply("6", "5", "six"),
                part,
            ],
        );
        assert_eq!(home.read(A), ["> one", "two", "> instead", "six"]);
    }

    #[test]
    fn steps_made_at_once_all_count() {
        let home = Home::new();
        let call = |id: &str, before: &str, tool: &str| {
            let mut call = entry(
                "assistant",
                id,
                Some(before),
                json!([{ "type": "tool_use",
                "id": tool, "name": "Bash", "input": { "command": tool } }]),
            );
            call["message"]["id"] = "m".into();
            call
        };
        let gave = |id: &str, before: &str, tool: &str| {
            let mut gave = entry(
                "user",
                id,
                Some(before),
                json!([{ "type": "tool_result",
                "tool_use_id": tool, "content": format!("{tool} done") }]),
            );
            gave["sourceToolAssistantUUID"] = before.into();
            gave
        };
        home.chat(
            A,
            1,
            &[
                user("1", None, "go"),
                call("2", "1", "a"),
                call("3", "2", "b"),
                gave("4", "2", "a"),
                gave("5", "3", "b"),
                reply("6", "5", "ok"),
            ],
        );
        assert_eq!(home.read(A), ["> go", "a: a done", "b: b done", "ok"]);
    }

    #[test]
    fn a_chat_goes_on_across_a_compaction_and_a_missing_entry() {
        let home = Home::new();
        let mut cut = json!({ "type": "system", "subtype": "compact_boundary", "uuid": "c",
            "parentUuid": null, "logicalParentUuid": "2" });
        home.chat(
            A,
            1,
            &[
                user("1", None, "one"),
                reply("2", "1", "two"),
                cut.clone(),
                user("3", Some("c"), "three"),
            ],
        );
        let all = ["> one", "two", "Compacted the conversation", "> three"];
        assert_eq!(home.read(A), all);
        cut["logicalParentUuid"] = "lost".into();
        home.chat(
            A,
            1,
            &[
                user("1", None, "one"),
                reply("2", "1", "two"),
                cut,
                user("3", Some("c"), "three"),
            ],
        );
        assert_eq!(home.read(A), all);
    }

    #[test]
    fn entries_that_go_round_in_a_ring_end() {
        let home = Home::new();
        home.chat(A, 1, &[user("1", Some("2"), "one"), reply("2", "1", "two")]);
        assert_eq!(home.read(A), ["> one", "two"]);
    }

    #[test]
    fn broken_and_too_long_lines_are_passed_over() {
        let long = format!(
            r#"{{"type":"user","uuid":"9","x":"{}"}}"#,
            "x".repeat(LONGEST_ENTRY)
        );
        let good = user("1", None, "one").to_string();
        let text = format!("{{\"type\n\n{long}\n{good}\n{{\"type\":\"us");
        let (entries, _) = places(text.as_bytes(), 0).unwrap();
        assert_eq!(entries.len(), 1);
        let from = entries[0].from as usize;
        assert_eq!(&text[from..from + entries[0].length], good);
        // From the middle of a line on.
        let (entries, _) = places(&text.as_bytes()[from - 3..], from as u64 - 3).unwrap();
        assert_eq!((entries.len(), entries[0].from as usize), (1, from));
    }

    #[test]
    fn the_end_of_a_chat_with_very_many_entries_is_read() {
        let home = Home::new();
        let mut entries = vec![user("0", None, "first")];
        for n in 1..2 * MOST_ENTRIES + 5 {
            let (id, before) = (n.to_string(), (n - 1).to_string());
            entries.push(reply(&id, &before, &id));
        }
        // (They say nothing about where they belong.)
        entries.extend((0..MOST_ENTRIES).map(|_| json!({ "type": "mode" })));
        home.chat(A, 1, &entries);
        let past = read(&home.env(), A).unwrap();
        assert!(past.is_cut());
        let said: Vec<_> = past.into_said().map(|said| words(&said)).collect();
        assert_eq!(said.last().unwrap(), &(2 * MOST_ENTRIES + 4).to_string());
        assert!(!said.contains(&"> first".to_owned()));

        // Never more of them at once than twice as many.
        let lines = |entries: &[Value]| -> String {
            let line = |entry: &Value| format!("{entry}\n");
            entries.iter().map(line).collect()
        };
        let (kept, are_all) = places(lines(&entries).as_bytes(), 0).unwrap();
        assert!(!are_all && kept.len() < 2 * MOST_ENTRIES);
        assert!(kept.len() >= MOST_ENTRIES);
        // What says nothing about where it belongs doesn't count.
        entries.drain(10..2 * MOST_ENTRIES + 5);
        let (kept, are_all) = places(lines(&entries).as_bytes(), 0).unwrap();
        assert_eq!((kept.len(), are_all), (10, true));
    }

    #[test]
    fn an_id_is_one_of_claudes_and_nothing_else() {
        let home = Home::new();
        home.chat(A, 1, &[user("1", None, "Hi")]);
        for id in [
            "--dangerously-skip-permissions",
            "../x",
            "",
            B,
            &format!("{A}\n"),
        ] {
            assert!(read(&home.env(), id).unwrap_err().is::<Gone>(), "{id}");
        }
    }

    #[test]
    fn reading_changes_nothing() {
        let home = Home::new();
        let path = home.chat(A, 1, &[user("1", None, "Hi")]);
        let before = (
            std::fs::read(&path).unwrap(),
            std::fs::metadata(&path).unwrap().modified().unwrap(),
        );
        home.list();
        home.read(A);
        let after = (
            std::fs::read(&path).unwrap(),
            std::fs::metadata(&path).unwrap().modified().unwrap(),
        );
        assert_eq!(before, after);
        let there = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(there, 1);
    }

    #[test]
    fn claudes_own_folder_can_be_elsewhere() {
        let home = Home::new();
        home.chat(A, 1, &[user("1", None, "Hi")]);
        let elsewhere = Home::new();
        let mut env = elsewhere.env();
        assert_eq!(list(&env, None).unwrap().chats.len(), 0);
        let own = home.0.path().join(".claude").to_str().unwrap().to_owned();
        env.insert("CLAUDE_CONFIG_DIR".into(), own);
        assert_eq!(list(&env, None).unwrap().chats.len(), 1);
    }
}
