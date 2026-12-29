// Added for Aere Agents.
//! Codex's own earlier chats, asked of a short-lived `codex app-server`:
//! `thread/list`, and `thread/turns/list` for what was said in one. Neither
//! loads a thread or changes one (checked with Codex 0.180.0).

use crate::{Call, Limit, translate, with_app_server};
use anyhow::Result;
use loft_harness::earlier::{Gone, MOST_BYTES, MOST_ITEMS, Past, Said, chat, page};
use loft_protocol::EarlierPage;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

const ON_A_PAGE: usize = 50;
const TURNS_ON_A_PAGE: usize = 50;
/// The person waits for these.
const LIST_WAIT: Duration = Duration::from_secs(15);
const READ_WAIT: Duration = Duration::from_secs(60);

pub(crate) fn list(
    binary: &Path,
    env: &HashMap<String, String>,
    after: Option<&str>,
) -> Result<EarlierPage> {
    let mut params = json!({ "limit": ON_A_PAGE, "sortKey": "updated_at" });
    if let Some(after) = after {
        params["cursor"] = after.into();
    }
    let answer = with_app_server(binary, env, Limit::All(LIST_WAIT), |server| {
        server("thread/list", params)
    })??;
    let threads = answer["data"].as_array().into_iter().flatten();
    let chats = threads.filter_map(|thread| {
        let name = &thread["name"];
        let is_named = name.as_str().is_some_and(|name| !name.trim().is_empty());
        let title = if is_named { name } else { &thread["preview"] };
        let mut chat = chat(&thread["id"], title, &thread["cwd"], &thread["updatedAt"])?;
        chat.is_message = !is_named;
        Some(chat)
    });
    Ok(page(chats, &answer["nextCursor"]))
}

pub(crate) fn read(binary: &Path, env: &HashMap<String, String>, id: &str) -> Result<Past> {
    with_app_server(binary, env, Limit::All(READ_WAIT), |server| {
        talk(server, id)
    })
}

fn talk(server: &mut Call, id: &str) -> Result<Past> {
    // The newest first, and no more than are kept.
    let (mut turns, mut count, mut bytes, mut cut) = (Vec::new(), 0, 0, false);
    let mut params = json!({ "threadId": id, "limit": TURNS_ON_A_PAGE, "itemsView": "full",
        "sortDirection": "desc" });
    loop {
        let mut answer = match server("thread/turns/list", params.clone())? {
            Ok(answer) => answer,
            Err(err) if is_gone(&err) => return Err(Gone.into()),
            // One too old to give them in parts.
            Err(_) if turns.is_empty() => return whole(server, id),
            Err(err) => return Err(err),
        };
        let Value::Array(some) = answer["data"].take() else {
            break;
        };
        let is_last = some.is_empty();
        for turn in some {
            let mut said = translate::said_in(&turn);
            count += said.len();
            bytes += said.iter_mut().map(Said::fit).sum::<usize>();
            turns.push(said);
        }
        let next = answer["nextCursor"].take();
        if is_last || !next.is_string() || next == params["cursor"] {
            break;
        }
        if count >= MOST_ITEMS || bytes >= MOST_BYTES {
            cut = true;
            break;
        }
        params["cursor"] = next;
    }
    let mut past = Past::default();
    if cut {
        past.set_cut();
    }
    turns.into_iter().rev().flatten().for_each(|s| past.push(s));
    Ok(past)
}

fn whole(server: &mut Call, id: &str) -> Result<Past> {
    let params = json!({ "threadId": id, "includeTurns": true });
    let answer = server("thread/read", params)?;
    let answer = answer.map_err(|err| if is_gone(&err) { Gone.into() } else { err })?;
    let turns = answer.pointer("/thread/turns").and_then(Value::as_array);
    let mut past = Past::default();
    for turn in turns.into_iter().flatten() {
        translate::said_in(turn)
            .into_iter()
            .for_each(|s| past.push(s));
    }
    Ok(past)
}

/// How Codex says that it has no such thread.
fn is_gone(err: &anyhow::Error) -> bool {
    let said = err.to_string().to_lowercase();
    ["no rollout found", "thread not loaded", "thread not found"]
        .iter()
        .any(|words| said.contains(words))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use loft_harness::earlier::ListsNone;
    use loft_protocol::ItemBody;

    /// A program that gives `answers`, one to each request after the
    /// greeting, and writes down what it was asked.
    fn stand_in(dir: &Path, answers: &[Value]) -> std::path::PathBuf {
        let mut script = String::from(
            "#!/bin/sh\nread -r hello\necho '{\"id\":1,\"result\":{}}'\nread -r ready\n",
        );
        for (id, answer) in (2..).zip(answers) {
            let mut answer = answer.clone();
            answer["id"] = id.into();
            let answer = answer.to_string().replace('\'', "'\\''");
            script.push_str(&format!(
                "read -r asked\nprintf '%s\\n' \"$asked\" >> \"$0.asked\"\nprintf '%s\\n' '{answer}'\n"
            ));
        }
        script.push_str("cat > /dev/null\n");
        let path = dir.join("codex");
        loft_config::write_program(&path, &script).unwrap();
        path
    }

    fn asked(program: &Path) -> Vec<Value> {
        let all = std::fs::read_to_string(program.with_extension("asked")).unwrap();
        all.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn env() -> HashMap<String, String> {
        let path = std::env::var("PATH").unwrap();
        HashMap::from([("PATH".to_owned(), path)])
    }

    #[test]
    fn lists_what_codex_names_and_what_it_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let program = stand_in(
            dir.path(),
            &[json!({ "result": { "nextCursor": "n2", "data": [
                { "id": "a", "name": "Login page", "preview": "fix it", "cwd": "/code/site",
                  "updatedAt": 1_798_548_137 },
                { "id": "b", "name": "  ", "preview": "Fix the\nfooter", "cwd": "/code/site" },
                { "id": 7 },
            ]}})],
        );
        let page = list(&program, &env(), Some("n1")).unwrap();
        assert_eq!(page.next.as_deref(), Some("n2"));
        let [a, b] = &page.chats[..] else {
            panic!("{page:?}");
        };
        assert_eq!((a.title.as_str(), a.is_message), ("Login page", false));
        assert_eq!(a.updated_at_ms, Some(1_798_548_137_000));
        assert_eq!((b.title.as_str(), b.is_message), ("Fix the footer", true));
        let asked = &asked(&program)[0];
        assert_eq!(asked["method"], "thread/list");
        assert_eq!(
            asked["params"],
            json!({ "limit": 50, "sortKey": "updated_at", "cursor": "n1" })
        );
    }

    fn turn(text: &str) -> Value {
        json!({ "items": [{ "type": "agentMessage", "id": text, "text": text }] })
    }

    fn texts(past: Past) -> Vec<String> {
        past.into_said()
            .map(|said| match said.body {
                ItemBody::AssistantMessage { text } => text,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_chat_is_read_from_its_end_in_parts() {
        let dir = tempfile::tempdir().unwrap();
        let program = stand_in(
            dir.path(),
            &[
                json!({ "result": { "data": [turn("4"), turn("3")], "nextCursor": "c" } }),
                json!({ "result": { "data": [turn("2"), turn("1")], "nextCursor": null } }),
            ],
        );
        let past = read(&program, &env(), "id").unwrap();
        assert!(!past.is_cut());
        assert_eq!(texts(past), ["1", "2", "3", "4"]);
        let asked = asked(&program);
        let mut params = asked[0]["params"].clone();
        assert_eq!(
            (&params["threadId"], &params["cursor"]),
            (&json!("id"), &Value::Null)
        );
        assert_eq!(params["sortDirection"], "desc");
        params["cursor"] = "c".into();
        assert_eq!(asked[1]["params"], params);
        assert_eq!(asked.len(), 2);
    }

    #[test]
    fn a_chat_that_says_the_same_place_again_ends() {
        let dir = tempfile::tempdir().unwrap();
        let part = json!({ "result": { "data": [turn("1")], "nextCursor": "c" } });
        let program = stand_in(dir.path(), &[part.clone(), part.clone(), part]);
        read(&program, &env(), "id").unwrap();
        assert_eq!(asked(&program).len(), 2);
    }

    #[test]
    fn no_more_of_a_long_chat_is_asked_for_than_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let turns: Vec<Value> = (0..MOST_ITEMS + 1).map(|n| turn(&n.to_string())).collect();
        let part = json!({ "result": { "data": turns, "nextCursor": "c" } });
        let program = stand_in(dir.path(), &[part.clone(), part]);
        let past = read(&program, &env(), "id").unwrap();
        assert!(past.is_cut());
        assert_eq!(texts(past).last().unwrap(), "0");
        assert_eq!(asked(&program).len(), 1);
    }

    #[test]
    fn an_older_codex_gives_it_whole() {
        let dir = tempfile::tempdir().unwrap();
        let program = stand_in(
            dir.path(),
            &[
                json!({ "error": { "code": -32600, "message": "unknown variant" } }),
                json!({ "result": { "thread": { "turns": [turn("1"), turn("2")] } } }),
            ],
        );
        assert_eq!(texts(read(&program, &env(), "id").unwrap()), ["1", "2"]);
    }

    #[test]
    fn one_that_is_gone_is_told_from_other_mistakes() {
        for (said, gone) in [
            ("thread not loaded: x", true),
            ("no rollout found for x", true),
            ("busy", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let error = json!({ "error": { "code": -32600, "message": said } });
            let program = stand_in(dir.path(), &[error.clone(), error]);
            let err = read(&program, &env(), "x").unwrap_err();
            assert_eq!(err.is::<Gone>(), gone, "{err:#}");
            assert!(!err.is::<ListsNone>());
        }
    }
}
