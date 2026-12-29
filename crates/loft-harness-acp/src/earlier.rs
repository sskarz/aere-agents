// Added for Aere Agents.
//! An ACP agent's own earlier chats, asked of a short-lived agent:
//! `session/list`, and `session/load` for what was said in one.

use crate::translate::{self, Replay};
use crate::{AcpHarness, AcpProbe};
use anyhow::Result;
use loft_harness::ProjectFiles;
use loft_harness::earlier::{Gone, ListsNone, Past, chat, page};
use loft_protocol::{EarlierPage, HarnessId};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Pages asked for at once to find one with a chat on it.
const MOST_PAGES: u64 = 20;

pub(crate) fn list(
    agent: &AcpHarness,
    env: &HashMap<String, String>,
    binary: Option<PathBuf>,
    after: Option<&str>,
) -> Result<EarlierPage> {
    let binary = binary.map_or_else(|| agent.which(env), Ok)?;
    let args = agent.agent_args(&binary, env);
    let mut probe = AcpProbe::spawn(
        &binary,
        &args,
        env,
        &loft_config::ask_dir()?,
        agent.auth_hint,
    )?;
    let init = probe.call(0, "initialize", translate::initialize_params(), |_| {})?;
    let can = |what: &str| init.pointer(what).is_some_and(|can| !can.is_null());
    if !can("/agentCapabilities/sessionCapabilities/list") {
        return Err(ListsNone.into());
    }
    let mut after = after.map(str::to_owned);
    let mut asked = 0;
    // (OpenCode's helpers have sessions too, which may fill a page.)
    let (sessions, next) = loop {
        asked += 1;
        let params = after.map_or(json!({}), |after| json!({ "cursor": after }));
        let mut answer = probe.call(asked, "session/list", params, |_| {})?;
        let listed = answer["sessions"].as_array_mut().map(std::mem::take);
        let listed = listed.unwrap_or_default();
        let is_empty = listed.is_empty();
        let own = |s: &Value| !translate::is_helpers(s);
        let sessions: Vec<Value> = listed.into_iter().filter(own).collect();
        let next = answer["nextCursor"].take();
        after = next.as_str().map(str::to_owned);
        if !sessions.is_empty() || is_empty || after.is_none() || asked >= MOST_PAGES {
            break (sessions, next);
        }
    };
    let chats = sessions.iter().filter_map(|s| {
        let mut chat = chat(&s["sessionId"], &s["title"], &s["cwd"], &s["updatedAt"])?;
        // ("New session - 2026-12-29T…": it says nothing.)
        if loft_harness::earlier::is_placeholder(&chat.title) {
            chat.title.clear();
        }
        Some(chat)
    });
    let mut page = page(chats, &next);
    page.deletes_copies = deletes(&init);
    Ok(page)
}

/// Whether it says that it deletes chats. Not only named: `false` and `null`
/// are a no.
pub(crate) fn deletes(init: &Value) -> bool {
    let can = init.pointer("/agentCapabilities/sessionCapabilities/delete");
    can.is_some_and(Value::is_object)
}

pub(crate) fn read(
    agent: &AcpHarness,
    env: &HashMap<String, String>,
    binary: Option<PathBuf>,
    id: &str,
    cwd: &Path,
    files: ProjectFiles,
) -> Result<Past> {
    let ran_in = cwd.to_string_lossy();
    // OpenCode finds a chat by its id alone (checked with 1.19.6), so it is
    // started where no project's files are.
    let is_opencode = agent.id == HarnessId::OPENCODE;
    let cwd = if is_opencode {
        loft_config::ask_dir()?
    } else {
        cwd.to_owned()
    };
    let env = &agent.session_env(env, files);
    let binary = binary.map_or_else(|| agent.which(env), Ok)?;
    let args = agent.agent_args(&binary, env);
    let mut probe = AcpProbe::spawn(&binary, &args, env, &cwd, agent.auth_hint)?;
    let init = probe.call(0, "initialize", translate::initialize_params(), |_| {})?;
    if init.pointer("/agentCapabilities/loadSession") != Some(&Value::Bool(true)) {
        anyhow::bail!("{} can't reopen its earlier chats", agent.display);
    }
    let folder = cwd.to_string_lossy();
    let mut replay = Replay::new(&agent.id, id, &ran_in);
    let params = json!({ "sessionId": id, "cwd": folder, "mcpServers": [] });
    let loaded = probe.call_for(READ_WAIT, 1, "session/load", params, |message| {
        replay.on_message(message);
    });
    if let Err(err) = loaded {
        return Err(if is_gone(&err, is_opencode) {
            Gone.into()
        } else {
            err
        });
    }
    // The last of it may come right after the answer.
    #[allow(clippy::disallowed_methods)]
    let settled = std::time::Instant::now() + SETTLE;
    while let Some(message) = probe.next(settled) {
        replay.on_message(&message);
    }
    // Not `session/delete`: the chat is the person's.
    Ok(replay.into_past())
}

/// How long what comes after the answer to `session/load` is waited for.
/// (The agents of the tests end when they have said all.)
const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 300 });
/// The person waits for it.
const READ_WAIT: Duration = Duration::from_secs(60);

/// Whether the agent says that it has no such session.
fn is_gone(err: &anyhow::Error, is_opencode: bool) -> bool {
    let said = err.to_string().to_lowercase();
    // ACP's code for something that isn't there.
    said.contains("-32002")
        || ["session not found", "no such session", "unknown session", "not found: ses_"]
            .iter()
            .any(|words| said.contains(words))
        // OpenCode's whole answer for it.
        || (is_opencode && said.contains(r#""service":"session""#))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    /// An agent that answers in turn: each of `answers` is what it says after
    /// one more request.
    fn stand_in(dir: &Path, answers: &[Vec<Value>]) -> PathBuf {
        let mut script = String::from("#!/bin/sh\n");
        for answer in answers {
            script.push_str("read -r asked\nprintf '%s\\n' \"$asked\" >> \"$0.asked\"\n");
            for said in answer {
                let said = said.to_string().replace('\'', "'\\''");
                script.push_str(&format!("printf '%s\\n' '{said}'\n"));
            }
        }
        // Whatever else it is asked, once it has no more to say.
        script.push_str("exec >&-\ncat >> \"$0.asked\"\n");
        let path = dir.join("agent");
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
        HashMap::from([("PATH".to_owned(), std::env::var("PATH").unwrap())])
    }

    fn hello(can: Value) -> Vec<Value> {
        vec![json!({ "jsonrpc": "2.0", "id": 0, "result": { "agentCapabilities": can } })]
    }

    #[test]
    fn lists_what_the_agent_lists() {
        let dir = tempfile::tempdir().unwrap();
        let answer = json!({ "id": 1, "result": { "nextCursor": "n", "sessions": [
            { "sessionId": "ses_a", "cwd": "/code/site", "title": "Login page",
              "updatedAt": "2026-12-29T12:42:22.048Z" },
            { "sessionId": "ses_b", "cwd": "/code/site", "title": "New session - 2026-12-29T12:42:22.048Z" },
            // As OpenCode 2.7.0 lists what one of its helpers did.
            { "sessionId": "ses_c", "cwd": "/code/site", "title": "Read the notes",
              "_meta": { "opencode/child-session": { "id": "ses_c", "parentID": "ses_a",
                  "title": "Read the notes" } } },
        ]}});
        let can = json!({ "sessionCapabilities": { "list": {} } });
        let program = stand_in(dir.path(), &[hello(can), vec![answer]]);
        let page = list(
            &AcpHarness::opencode(),
            &env(),
            Some(program.clone()),
            Some("m"),
        )
        .unwrap();
        assert_eq!(page.next.as_deref(), Some("n"));
        assert_eq!(page.chats[0].title, "Login page");
        assert_eq!(page.chats[0].updated_at_ms, Some(1_798_548_142_048));
        assert_eq!(page.chats[1].title, "");
        assert_eq!(page.chats.len(), 2);
        // Of every folder, and nothing is begun.
        let asked = asked(&program);
        assert_eq!(asked[1]["method"], "session/list");
        assert_eq!(asked[1]["params"], json!({ "cursor": "m" }));
        assert_eq!(asked.len(), 2);
        assert!(!page.deletes_copies);
    }

    #[test]
    fn a_page_of_helpers_isnt_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let helper = json!({ "sessionId": "ses_c", "cwd": "/code/site", "title": "Look",
            "_meta": { "opencode/child-session": { "id": "ses_c", "parentID": "ses_a" } } });
        let chat = json!({ "sessionId": "ses_a", "cwd": "/code/site", "title": "Login page" });
        let answers = [
            json!({ "id": 1, "result": { "nextCursor": "n", "sessions": [helper] } }),
            json!({ "id": 2, "result": { "nextCursor": "o", "sessions": [helper, chat] } }),
        ];
        let can = json!({ "sessionCapabilities": { "list": {} } });
        let answers = answers.map(|answer| vec![answer]);
        let program = stand_in(dir.path(), &[&[hello(can)], &answers[..]].concat());
        let agent = AcpHarness::opencode();
        let page = list(&agent, &env(), Some(program.clone()), None).unwrap();
        assert_eq!(page.chats.len(), 1);
        assert_eq!(page.next.as_deref(), Some("o"));
        let asked = asked(&program);
        assert_eq!(asked[1]["params"], json!({}));
        assert_eq!(asked[2]["params"], json!({ "cursor": "n" }));
    }

    #[test]
    fn it_says_whether_it_deletes_one() {
        let dir = tempfile::tempdir().unwrap();
        for (delete, does) in [
            (json!({}), true),
            (json!(null), false),
            (json!(false), false),
        ] {
            let can = json!({ "sessionCapabilities": { "list": {}, "delete": delete } });
            let answer = json!({ "id": 1, "result": { "sessions": [] } });
            let program = stand_in(dir.path(), &[hello(can), vec![answer]]);
            let page = list(&AcpHarness::opencode(), &env(), Some(program), None).unwrap();
            assert_eq!(page.deletes_copies, does, "{delete}");
        }
    }

    #[test]
    fn one_that_can_not_says_so() {
        let dir = tempfile::tempdir().unwrap();
        for can in [
            json!({}),
            json!({ "sessionCapabilities": { "list": null } }),
        ] {
            let program = stand_in(dir.path(), &[hello(can)]);
            let err = list(&AcpHarness::copilot(), &env(), Some(program), None).unwrap_err();
            assert!(err.is::<ListsNone>(), "{err:#}");
        }
    }

    #[test]
    fn one_that_ends_without_a_word_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent");
        loft_config::write_program(&path, "#!/bin/sh\n").unwrap();
        let err = list(&AcpHarness::opencode(), &env(), Some(path), None).unwrap_err();
        assert!(!err.is::<ListsNone>(), "{err:#}");
        // Not as one that is slow.
        let timeout = std::sync::mpsc::RecvTimeoutError::Timeout;
        let is_slow = err.chain().any(|e| e.downcast_ref() == Some(&timeout));
        assert!(!is_slow, "{err:#}");
    }

    fn update(text: &str) -> Value {
        json!({ "method": "session/update", "params": { "sessionId": "ses_a", "update": {
            "sessionUpdate": "agent_message_chunk", "messageId": text,
            "content": { "type": "text", "text": text } } } })
    }

    #[test]
    fn a_chat_is_loaded_and_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let can =
            json!({ "loadSession": true, "sessionCapabilities": { "delete": {}, "close": {} } });
        let load = vec![
            update("one"),
            json!({ "id": 1, "result": {} }),
            update("two"),
        ];
        let program = stand_in(dir.path(), &[hello(can), load]);
        let project = Path::new("/not/there");
        let files = ProjectFiles::BringNothing;
        let agent = AcpHarness::opencode();
        let past = read(
            &agent,
            &env(),
            Some(program.clone()),
            "ses_a",
            project,
            files,
        )
        .unwrap();
        assert_eq!(past.len(), 2);
        let asked = asked(&program);
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert_eq!(asked[1]["method"], "session/load");
        // Not where the project's files are.
        assert_ne!(asked[1]["params"]["cwd"], "/not/there");
    }

    #[test]
    fn another_agent_loads_it_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let can = json!({ "loadSession": true });
        let program = stand_in(
            dir.path(),
            &[hello(can), vec![json!({ "id": 1, "result": {} })]],
        );
        let agent = AcpHarness::antigravity();
        let files = ProjectFiles::BringNothing;
        read(
            &agent,
            &env(),
            Some(program.clone()),
            "ses_a",
            dir.path(),
            files,
        )
        .unwrap();
        let cwd = asked(&program)[1]["params"]["cwd"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(Path::new(&cwd), dir.path());
    }

    #[test]
    fn one_that_is_gone_is_told_from_other_mistakes() {
        for (error, gone) in [
            (
                json!({ "code": -32603, "message": "Internal error: OpenCode service failure",
                "data": { "service": "session" } }),
                true,
            ),
            (
                json!({ "code": -32002, "message": "Resource not found" }),
                true,
            ),
            (json!({ "code": -32603, "message": "busy" }), false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let can = json!({ "loadSession": true });
            let program = stand_in(
                dir.path(),
                &[hello(can), vec![json!({ "id": 1, "error": error })]],
            );
            let agent = AcpHarness::opencode();
            let files = ProjectFiles::BringNothing;
            let err = read(&agent, &env(), Some(program), "x", dir.path(), files).unwrap_err();
            assert_eq!(err.is::<Gone>(), gone, "{err:#}");
        }
    }
}
