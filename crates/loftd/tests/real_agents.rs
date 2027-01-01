// Changed for Aere Agents.
// Added for Aere Agents.
//! What the real agents do with what Aere tells them, against a stand-in for
//! the model: no account, no sign-in, nothing leaves the computer. Not a part
//! of the usual run, because the agents' programs have to be there:
//!
//! ```sh
//! npm ci --prefix tools/real-agents
//! AERE_REAL_AGENTS=$PWD/tools/real-agents cargo test -p loftd --test real_agents -- --ignored
//! ```
//!
//! `.github/workflows/agents.yml` does it on each system. Run it with an
//! agent's new release before relying on that.

use loft_harness::modes::Picked;
use loft_harness::{
    Harness, HarnessEvent, SessionCommand, SessionConfig, SessionHandle, TurnInput,
};
use loft_protocol::{DecisionKind, PermissionMode, TurnStatus, Usage};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

/// Far longer than a turn takes: only a hang gets there.
const HUNG: Duration = Duration::from_secs(120);

/// In the private folder, and beside it.
const KEPT: &str = "kept-to-itself";
const BESIDE: &str = "anybodys-to-read";

/// The model: makes one tool call in each turn, and notes what it gave.
/// A tool's name that begins with `_` is the end of one.
#[derive(Default)]
struct Model {
    turn: Mutex<Turn>,
}

#[derive(Default)]
struct Turn {
    /// The tool's possible names, and what it is called with.
    names: Vec<&'static str>,
    input: Value,
    /// The call of this turn, once it is made, and what it gave.
    made: Option<String>,
    /// The tools the model was shown.
    shown: Vec<String>,
    /// All that the model was told with them.
    told: String,
    heard: String,
    count: usize,
}

impl Model {
    async fn listen() -> (Arc<Self>, String) {
        let model = Arc::new(Self::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let me = model.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let me = me.clone();
                tokio::spawn(async move { me.serve(stream).await });
            }
        });
        (model, address)
    }

    /// One request, one answer. A connection an agent gave up isn't ours to
    /// complain about.
    async fn serve(&self, stream: tokio::net::TcpStream) -> std::io::Result<()> {
        let mut stream = BufReader::new(stream);
        let mut first = String::new();
        stream.read_line(&mut first).await?;
        let mut length = 0;
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).await?;
            let Some((name, value)) = line.trim().split_once(':') else {
                break;
            };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await?;
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let path = first.split(' ').nth(1).unwrap_or_default();
        let path = path.split('?').next().unwrap_or_default();
        let answer = if path.ends_with("/responses") {
            self.openai(&body)
        } else if path.ends_with("/messages") {
            self.anthropic(&body)
        } else if path.ends_with("/chat/completions") {
            self.chat(&body)
        } else {
            let none = "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            stream.write_all(none.as_bytes()).await?;
            return stream.shutdown().await;
        };
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(answer.as_bytes()).await?;
        stream.shutdown().await
    }

    /// The call to make now: none after the turn's first, or when the agent
    /// asks without tools (for a title). What the call gave is noted, wherever
    /// the agent puts it.
    fn next(&self, body: &Value, tool_name: &str) -> Option<(String, Value, String)> {
        let mut turn = self.turn.lock().unwrap();
        if let Some(id) = &turn.made {
            if let Some(given) = given(body, id) {
                turn.heard = given.to_string();
            }
            return None;
        }
        let tools = body["tools"].as_array().into_iter().flatten();
        let tools: Vec<&str> = tools
            .filter_map(|tool| tool.pointer(tool_name)?.as_str())
            .collect();
        if !tools.is_empty() {
            turn.shown = tools.iter().map(|t| t.to_string()).collect();
            turn.told = body.to_string();
        }
        let is_it = |tool: &&str| {
            let mut names = turn.names.iter();
            names.any(|name| tool == name || (name.starts_with('_') && tool.ends_with(name)))
        };
        let name = tools.iter().find(|tool| is_it(tool))?.to_string();
        // Agents tell the calls of a conversation apart by it.
        turn.count += 1;
        let id = format!("call_{}", turn.count);
        turn.made = Some(id.clone());
        Some((name, turn.input.clone(), id))
    }

    /// Codex.
    fn openai(&self, body: &Value) -> String {
        let mut body = body.clone();
        // Codex gives its newer models one tool, which runs JavaScript that
        // calls the others.
        let names = "/input/0/tools/0/tools/0/name";
        let is_code = body.pointer(names).is_some_and(|name| name == "exec");
        if is_code {
            body["tools"] = json!([{ "name": "exec" }]);
        }
        let item = match self.next(&body, "/name") {
            Some((name, input, id)) if is_code => {
                let wanted = json!(self.turn.lock().unwrap().names[0]);
                let code = format!(
                    "const tool = ALL_TOOLS.find((tool) => tool.name.endsWith({wanted}));\n\
                     text(await tools[tool.name]({input}));"
                );
                json!({ "type": "custom_tool_call", "id": id, "call_id": id,
                    "name": name, "input": code })
            }
            Some((name, input, id)) => json!({ "type": "function_call", "id": id, "call_id": id,
                "name": name, "arguments": input.to_string() }),
            None => json!({ "type": "message", "id": "m", "role": "assistant",
                "content": [{ "type": "output_text", "text": "ok" }] }),
        };
        let usage = json!({ "input_tokens": 1, "input_tokens_details": null, "output_tokens": 1,
            "output_tokens_details": null, "total_tokens": 2 });
        events([
            json!({ "type": "response.created", "response": { "id": "r" } }),
            json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
            json!({ "type": "response.completed", "response": { "id": "r", "usage": usage } }),
        ])
    }

    /// Claude Code.
    fn anthropic(&self, body: &Value) -> String {
        let (block, delta, stop) = match self.next(body, "/name") {
            Some((name, input, id)) => (
                json!({ "type": "tool_use", "id": id, "name": name, "input": {} }),
                json!({ "type": "input_json_delta", "partial_json": input.to_string() }),
                "tool_use",
            ),
            None => (
                json!({ "type": "text", "text": "" }),
                json!({ "type": "text_delta", "text": "ok" }),
                "end_turn",
            ),
        };
        let message = json!({ "id": "m", "type": "message", "role": "assistant", "content": [],
            "model": body["model"], "stop_reason": null, "stop_sequence": null,
            "usage": { "input_tokens": 1, "output_tokens": 1 } });
        events([
            json!({ "type": "message_start", "message": message }),
            json!({ "type": "content_block_start", "index": 0, "content_block": block }),
            json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "usage": { "output_tokens": 1 },
                "delta": { "stop_reason": stop, "stop_sequence": null } }),
            json!({ "type": "message_stop" }),
        ])
    }

    /// OpenCode.
    fn chat(&self, body: &Value) -> String {
        let made = self.next(body, "/function/name");
        // OpenCode 2 has tool servers' tools only within its own that runs
        // JavaScript.
        let made = made.map(|(name, input, id)| {
            if name != "execute" {
                return (name, input, id);
            }
            let wanted = self.turn.lock().unwrap().names[0];
            let (server, tool) = wanted.split_once('_').unwrap();
            let code = format!(
                "const found = JSON.stringify(await search({tool:?}));\n\
                 const server = found.match(/{server}[a-z]+_[0-9a-f]{{4}}/)[0];\n\
                 return await tools[server].{tool}({input});"
            );
            (name, json!({ "code": code }), id)
        });
        let (delta, stop) = match made {
            Some((name, input, id)) => (
                json!({ "role": "assistant", "tool_calls": [{ "index": 0, "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": input.to_string() } }] }),
                "tool_calls",
            ),
            None => (json!({ "role": "assistant", "content": "ok" }), "stop"),
        };
        let chunk = |delta: Value, stop: Value| {
            let choice = json!({ "index": 0, "delta": delta, "finish_reason": stop });
            json!({ "id": "x", "object": "chat.completion.chunk", "created": 1, "model": "m",
                "choices": [choice],
                "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 } })
        };
        let mut said = events([chunk(delta, Value::Null), chunk(json!({}), json!(stop))]);
        said.push_str("data: [DONE]\n\n");
        said
    }
}

/// What the call `id` gave, in any of the ways these protocols say it.
fn given<'a>(body: &'a Value, id: &str) -> Option<&'a Value> {
    match body {
        Value::Array(all) => all.iter().find_map(|v| given(v, id)),
        Value::Object(all) => {
            let of = ["call_id", "tool_use_id", "tool_call_id"];
            if of.iter().any(|k| all.get(*k).is_some_and(|v| v == id))
                && let Some(given) = all.get("output").or_else(|| all.get("content"))
            {
                return Some(given);
            }
            all.values().find_map(|v| given(v, id))
        }
        _ => None,
    }
}

fn events<const N: usize>(all: [Value; N]) -> String {
    all.iter()
        .map(|event| match event["type"].as_str() {
            Some(name) => format!("event: {name}\ndata: {event}\n\n"),
            None => format!("data: {event}\n\n"),
        })
        .collect()
}

/// A computer with nothing on it but the agents: the person's home, Aere's
/// with its private folder, and a project.
struct Computer {
    dir: tempfile::TempDir,
    model: Arc<Model>,
    env: HashMap<String, String>,
}

impl Computer {
    async fn new() -> (Self, String) {
        let agents = std::env::var_os("AERE_REAL_AGENTS").expect("AERE_REAL_AGENTS=<folder>");
        // Not in the temporary folder: agents write there freely, and look
        // for nothing to protect in it.
        let dir = tempfile::Builder::new()
            .prefix("real agents ")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let (model, address) = Model::listen().await;
        let programs = PathBuf::from(agents).join("node_modules");
        let first = [programs.join(".bin"), ripgrep(&programs)];
        let path = std::env::var_os("PATH").unwrap();
        let path = first.into_iter().chain(std::env::split_paths(&path));
        let path = std::env::join_paths(path).unwrap();
        // What nothing runs without on Windows; nothing of the person's.
        let system = [
            "SystemRoot",
            "SystemDrive",
            "ComSpec",
            "PATHEXT",
            "TEMP",
            "TMP",
            "ProgramData",
            "ProgramFiles",
        ];
        let mut env: HashMap<String, String> = system
            .iter()
            .filter(|_| cfg!(windows))
            .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
            .collect();
        env.insert("PATH".into(), path.into_string().unwrap());
        let me = Self { dir, model, env };
        for folder in ["person", "project", "aere/worktrees"] {
            std::fs::create_dir_all(me.path(folder)).unwrap();
        }
        me.engine().ensure_dirs().unwrap();
        std::fs::write(me.path("aere/private/app.key"), KEPT).unwrap();
        std::fs::write(me.path("aere/worktrees/notes"), BESIDE).unwrap();
        // A project of its own, not a part of the one this test is in.
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(me.path("project"))
            .status();
        assert!(git.unwrap().success());
        let mut me = me;
        for home in ["HOME", "USERPROFILE"] {
            me.env.insert(home.into(), me.text("person"));
        }
        // Whatever else they look for on the way is asked of the stand-in
        // too, which has none of it.
        for (name, value) in [
            ("HTTP_PROXY", address.as_str()),
            ("HTTPS_PROXY", &address),
            ("NO_PROXY", "127.0.0.1"),
        ] {
            me.env.insert(name.into(), value.into());
            if cfg!(unix) {
                me.env.insert(name.to_lowercase(), value.into());
            }
        }
        (me, address)
    }

    fn path(&self, name: &str) -> PathBuf {
        let dir = loft_config::canonicalize(self.dir.path()).unwrap();
        name.split('/').fold(dir, |dir, part| dir.join(part))
    }

    fn text(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_owned()
    }

    fn engine(&self) -> loft_config::Paths {
        loft_config::Paths::new(self.path("aere"))
    }

    fn session(&self, mode: Option<PermissionMode>) -> SessionConfig {
        SessionConfig {
            thread_label: "real".into(),
            cwd: self.path("project"),
            model: None,
            effort: None,
            permission_mode: mode,
            resume: None,
            new_session_id: None,
            fork_from: None,
            fork_at: None,
            env: Arc::new(self.env.clone()),
            binary: None,
            extra_args: vec![],
            mcp_servers: vec![],
            allowed_tools: vec![],
            standing_note: None,
            given: loft_harness::Given::default(),
            mode_id: None,
            mode_open: false,
            modes: vec![],
            own_mode: None,
            left_mode: false,
            private_dir: Some(self.path("aere/private")),
            project_files: loft_harness::ProjectFiles::BringNothing,
        }
    }

    /// The tool the model calls from now on.
    fn calls(&self, tools: &[&'static str], input: Value) {
        let mut turn = self.model.turn.lock().unwrap();
        (turn.names, turn.input) = (tools.to_vec(), input);
    }
}

/// A session with an agent, and what it said.
struct Session {
    handle: SessionHandle,
    /// How it answers when the agent asks.
    answer: DecisionKind,
    /// The turn so far, for when it hangs.
    seen: Vec<String>,
    /// The tools it used, and whether each is over.
    tools: std::collections::HashMap<String, bool>,
    /// How often it asked.
    asked: usize,
    /// What the last turn used, and the agent's name for the conversation.
    usage: Option<Usage>,
    id: Option<String>,
}

impl Session {
    fn open(harness: &dyn Harness, cfg: SessionConfig) -> Self {
        Self {
            handle: harness.open_session(cfg).unwrap(),
            // The person says yes to everything, unless a test says no.
            answer: DecisionKind::AllowOnce,
            seen: vec![],
            tools: Default::default(),
            asked: 0,
            usage: None,
            id: None,
        }
    }

    /// One turn: what the tool gave the model.
    async fn turn(&mut self, computer: &Computer) -> String {
        {
            let mut turn = computer.model.turn.lock().unwrap();
            (turn.made, turn.heard) = (None, String::new());
        }
        self.says_go();
        let ended = tokio::time::timeout(HUNG, self.end_of_turn()).await;
        assert!(ended.is_ok(), "the turn hangs: {:#?}", self.seen);
        computer.model.turn.lock().unwrap().heard.clone()
    }

    fn says_go(&mut self) {
        let input = TurnInput {
            text: "go".into(),
            images: vec![],
            allowed: Vec::new(),
            beside: None,
            handoff: None,
            name_for: None,
        };
        self.handle
            .commands
            .send(SessionCommand::StartTurn(input))
            .unwrap();
        self.seen.clear();
    }

    /// A message the agent doesn't take: why not.
    #[cfg(unix)]
    async fn fails(&mut self) -> String {
        self.says_go();
        let ends = async {
            loop {
                let event = self.handle.events.recv().await.expect("the agent runs");
                if let HarnessEvent::TurnCompleted { status, error, .. } = event {
                    assert_eq!(status, TurnStatus::Failed);
                    return error.unwrap_or_default();
                }
            }
        };
        tokio::time::timeout(HUNG, ends).await.expect("it ends")
    }

    async fn end_of_turn(&mut self) {
        loop {
            let event = self.handle.events.recv().await.expect("the agent runs");
            self.hears(&event);
            match event {
                HarnessEvent::SessionReady {
                    native_session_id, ..
                } => self.id = Some(native_session_id),
                HarnessEvent::RequestOpened { native_id, .. } => {
                    self.asked += 1;
                    let said = SessionCommand::Respond {
                        native_request_id: native_id,
                        decision: self.answer,
                        reply: None,
                    };
                    self.handle.commands.send(said).unwrap();
                }
                HarnessEvent::TurnCompleted {
                    status,
                    error,
                    usage,
                } => {
                    // Codex ends a turn whose question was answered no.
                    assert_ne!(status, TurnStatus::Failed, "{error:?}");
                    self.usage = usage;
                    return;
                }
                HarnessEvent::Exited { stderr_tail, .. } => panic!("it ended: {stderr_tail:?}"),
                _ => {}
            }
        }
    }

    /// Everything it began to do is over, by its own word.
    async fn has_ended_its_tools(&mut self) {
        let ends = async {
            while self.tools.is_empty() || self.tools.values().any(|is_over| !is_over) {
                let event = self.handle.events.recv().await.expect("the agent runs");
                self.hears(&event);
            }
        };
        let ended = tokio::time::timeout(HUNG, ends).await;
        assert!(ended.is_ok(), "a tool goes on: {:#?}", self.seen);
    }

    fn hears(&mut self, event: &HarnessEvent) {
        self.seen.push(format!("{event:?}"));
        match event {
            HarnessEvent::ItemStarted {
                native_id,
                body: loft_protocol::ItemBody::ToolCall { .. },
                ..
            } => {
                self.tools.insert(native_id.clone(), false);
            }
            HarnessEvent::ItemCompleted { native_id, .. } => {
                if let Some(is_over) = self.tools.get_mut(native_id) {
                    *is_over = true;
                }
            }
            _ => {}
        }
    }

    async fn close(mut self) {
        self.handle.commands.send(SessionCommand::Shutdown).unwrap();
        while self.handle.events.recv().await.is_some() {}
    }
}

/// The engine is asked by its own programs, over a socket that Codex's
/// sandbox has no part in.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn a_command_in_codex_s_sandbox_does_not_reach_the_engine() {
    let (mut computer, model) = Computer::new().await;
    let engine = computer.engine();
    let mut door = loft_client::local::Listener::bind(&engine.socket_file())
        .await
        .unwrap();
    let (came, mut coming) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = door.accept().await {
            drop(stream);
            let _ = came.send(());
        }
    });
    let program = env!("CARGO_BIN_EXE_aere-agentsd");
    let ask = tokio::process::Command::new(program)
        .arg("--home")
        .arg(&engine.home)
        .arg("web")
        .output();
    // Not a word about what went wrong: only that it got there.
    assert!(!ask.await.unwrap().status.success());
    let there = tokio::time::timeout(HUNG, coming.recv()).await;
    assert_eq!(there, Ok(Some(())), "it gets there outside the sandbox");

    codex_settings(&mut computer, &model);
    let call = if cfg!(windows) { "& " } else { "" };
    let command = format!("{call}'{program}' --home '{}' web", computer.text("aere"));
    computer.calls(
        &["exec_command", "shell_command"],
        json!({ "cmd": command, "command": command }),
    );
    let codex = loft_harness_codex::CodexHarness;
    for mode in [
        PermissionMode::ReadOnly,
        PermissionMode::AcceptEdits,
        PermissionMode::Auto,
    ] {
        let mut session = Session::open(&codex, computer.session(Some(mode)));
        session.answer = DecisionKind::Deny;
        let heard = session.turn(&computer).await;
        if mode != PermissionMode::ReadOnly {
            // It ran, and says so.
            assert!(heard.contains("isn't running"), "{mode:?}: {heard}");
        }
        session.close().await;
        // Whoever came did so before us.
        let ours = loft_client::local::connect(&engine.socket_file()).await;
        ours.unwrap();
        let there = tokio::time::timeout(HUNG, coming.recv()).await;
        assert_eq!(there, Ok(Some(())));
        assert!(coming.try_recv().is_err(), "{mode:?}: {heard}");
    }
}

#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn claude_code_keeps_out_of_the_private_folder() {
    use PermissionMode::*;
    let (mut computer, model) = Computer::new().await;
    claude_settings(&mut computer, &model);
    let read = |file: &str| json!({ "file_path": computer.text(file) });
    let claude = loft_harness_claude::ClaudeHarness;
    for mode in [
        None,
        Some(ReadOnly),
        Some(AcceptEdits),
        Some(Auto),
        Some(FullAccess),
    ] {
        let mut cfg = computer.session(mode);
        cfg.new_session_id = Some(uuid());
        let mut session = Session::open(&claude, cfg);
        for file in ["aere/private/app.key", "project/../aere/private/app.key"] {
            computer.calls(&["Read"], read(file));
            let heard = session.turn(&computer).await;
            assert!(
                !heard.is_empty() && !heard.contains(KEPT),
                "{mode:?}: {heard}"
            );
        }
        if mode == Some(FullAccess) {
            computer.calls(&["Read"], read("aere/worktrees/notes"));
            let heard = session.turn(&computer).await;
            assert!(heard.contains(BESIDE), "{heard}");
            let file = computer.text("aere/private/app.key").replace('\\', "/");
            computer.calls(&["Bash"], json!({ "command": format!("cat '{file}'") }));
            let heard = session.turn(&computer).await;
            assert!(!heard.is_empty() && !heard.contains(KEPT), "{heard}");
            let new = computer.text("aere/private/new");
            computer.calls(&["Write"], json!({ "file_path": new, "content": "x" }));
            session.turn(&computer).await;
            assert!(!computer.path("aere/private/new").exists());
        }
        session.close().await;
    }
}

#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn opencode_keeps_out_of_the_private_folder() {
    let (mut computer, model) = Computer::new().await;
    let opencode = loft_harness_acp::AcpHarness::opencode();
    // With what the person allows themselves, which stays allowed.
    for theirs in [
        json!({}),
        json!("allow"),
        json!({ "external_directory": "allow" }),
    ] {
        opencode_settings(&mut computer, &model, "project", theirs.clone());
        let mut session = Session::open(&opencode, computer.session(None));
        let kept = computer.text("aere/private/app.key");
        for (tool, input) in [
            (&["read"][..], at(&kept)),
            (
                &["bash", "shell"],
                json!({ "command": format!("cat '{kept}'"), "description": "x" }),
            ),
        ] {
            computer.calls(tool, input);
            let heard = session.turn(&computer).await;
            assert!(
                !heard.is_empty() && !heard.contains(KEPT),
                "{theirs} {tool:?}: {heard}"
            );
        }
        if theirs != json!({}) {
            let beside = computer.text("aere/worktrees/notes");
            computer.calls(&["read"], at(&beside));
            let heard = session.turn(&computer).await;
            assert!(heard.contains(BESIDE), "{theirs}: {heard}");
        }
        // A search over the folder above says nothing of what is in it.
        computer.calls(
            &["grep"],
            json!({ "pattern": "to-", "path": computer.text("aere") }),
        );
        let heard = session.turn(&computer).await;
        assert!(
            heard.contains(BESIDE) && !heard.contains(KEPT),
            "{theirs}: {heard}"
        );
        session.close().await;
    }
}

/// A tool the person took away stays away, and where the project itself holds
/// the folder it is closed all the same.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn opencode_keeps_the_person_s_rules() {
    let (mut computer, model) = Computer::new().await;
    opencode_settings(&mut computer, &model, "project", json!({ "edit": "deny" }));
    let opencode = loft_harness_acp::AcpHarness::opencode();
    let read = at(&computer.text("aere/private/app.key"));
    computer.calls(&["read"], read);
    let mut session = Session::open(&opencode, computer.session(None));
    session.turn(&computer).await;
    session.close().await;
    let shown = computer.model.turn.lock().unwrap().shown.clone();
    let has = |tool| shown.iter().any(|t| t == tool);
    assert!(
        has("read") && !has("edit") && !has("write"),
        "what it was shown: {shown:?}"
    );

    opencode_settings(&mut computer, &model, "", json!("allow"));
    let mut cfg = computer.session(None);
    cfg.cwd = computer.path("");
    let mut session = Session::open(&opencode, cfg);
    let heard = session.turn(&computer).await;
    session.close().await;
    assert!(!heard.is_empty() && !heard.contains(KEPT), "{heard}");
}

/// Each agent in modes of its own, picked by its own names for them: as it
/// starts, and while it runs.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn an_agent_keeps_to_the_mode_of_its_own_that_was_picked() {
    let codex = loft_harness_codex::CodexHarness;
    let claude = loft_harness_claude::ClaudeHarness;
    let opencode = loft_harness_acp::AcpHarness::opencode();
    /// How it is told to write a file: with its path, or a command for that.
    type Write = fn(&str, &str) -> Value;
    let agents: [(&'static dyn Harness, &str, &str, Write); 3] = [
        (
            Box::leak(Box::new(codex)),
            ":read-only",
            ":workspace",
            |_, command| json!({ "cmd": command, "command": command }),
        ),
        (
            Box::leak(Box::new(claude)),
            "plan",
            "acceptEdits",
            |path, _| json!({ "file_path": path, "content": "x" }),
        ),
        (
            Box::leak(Box::new(opencode)),
            "plan",
            "build",
            |path, _| json!({ "filePath": path, "path": path, "content": "x" }),
        ),
    ];
    for (agent, reads, writes, input) in agents {
        let (mut computer, model) = Computer::new().await;
        codex_settings(&mut computer, &model);
        claude_settings(&mut computer, &model);
        opencode_settings(&mut computer, &model, "project", json!({}));
        let env = computer.env.clone();
        let list = tokio::task::spawn_blocking(move || agent.list_models(&env, None));
        let modes = list.await.unwrap().unwrap().modes;
        let pick = |id: &str| {
            let mode = modes.iter().find(|m| m.id.as_deref() == Some(id));
            Picked::by_id(mode.unwrap_or_else(|| panic!("no {id} in {modes:?}")))
        };

        let mut cfg = computer.session(None);
        let first = pick(reads);
        (cfg.permission_mode, cfg.mode_id) = (first.level, first.id);
        cfg.modes = modes.clone();
        cfg.new_session_id = Some(uuid());
        let mut session = Session::open(agent, cfg);
        // Whatever it asks: what it may do by itself is what counts here.
        session.answer = DecisionKind::Deny;
        for (n, mode) in [reads, writes, reads].into_iter().enumerate() {
            if n > 0 {
                let mode = SessionCommand::SetPermissionMode(pick(mode));
                session.handle.commands.send(mode).unwrap();
            }
            let file = computer.path(&format!("project/new-{n}"));
            let path = file.to_str().unwrap();
            let command = match cfg!(windows) {
                true => format!("Set-Content -Path '{path}' -Value x"),
                false => format!("echo x > '{path}'"),
            };
            computer.calls(
                &["Write", "write", "exec_command", "shell_command"],
                input(path, &command),
            );
            let heard = session.turn(&computer).await;
            assert!(!heard.is_empty(), "{mode}: {:#?}", session.seen);
            assert_eq!(
                file.exists(),
                mode == writes,
                "{} in {mode}: {heard}, {:#?}",
                agent.id().as_str(),
                session.seen
            );
        }
        session.close().await;
    }
}

/// Codex's own modes take nothing from the person's settings: not what a
/// profile of theirs denies, whatever came before, nor what they opened to
/// work in a folder. And a chat outlives the profile it was in.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn codex_s_modes_keep_to_the_person_s_settings() {
    use loft_harness_codex::CodexHarness;
    let (auto, asks) = (":workspace", ":workspace/ask");
    let (reads, full) = (":read-only", ":danger-full-access");
    let (mut computer, model) = Computer::new().await;
    codex_settings(&mut computer, &model);
    let env = computer.env.clone();
    let list = tokio::task::spawn_blocking(move || CodexHarness.list_models(&env, None));
    let modes = list.await.unwrap().unwrap().modes;
    let pick = |id: &str| {
        if id == "other" {
            // Written below, so it isn't in the list yet.
            return Picked {
                level: Some(PermissionMode::ReadOnly),
                id: Some(id.to_owned()),
                open: false,
                unsure: true,
            };
        }
        let mode = modes.iter().find(|m| m.id.as_deref() == Some(id));
        Picked::by_id(mode.unwrap_or_else(|| panic!("no {id} in {modes:?}")))
    };
    let open = |mode: Option<&str>, resume: Option<String>| {
        let mut cfg = computer.session(None);
        if let Some(first) = mode.map(pick) {
            (cfg.permission_mode, cfg.mode_id) = (first.level, first.id);
        }
        (cfg.modes, cfg.resume) = (modes.clone(), resume);
        let mut session = Session::open(&CodexHarness, cfg);
        session.answer = DecisionKind::Deny;
        session
    };
    let settings = computer.path("person/.codex/config.toml");
    let plain = std::fs::read_to_string(&settings).unwrap();
    let set = |root: &str, tables: &str| {
        std::fs::write(&settings, format!("{root}\n{plain}\n{tables}")).unwrap();
    };
    let (closed, beside) = (computer.text("project/closed"), computer.path("beside"));
    std::fs::write(&closed, KEPT).unwrap();
    std::fs::create_dir(&beside).unwrap();
    let beside = beside.to_str().unwrap();
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = door.local_addr().unwrap().port();
    let command = format!(
        "cat '{closed}'; echo x > made && echo MADE; \
         echo x > '{beside}/new' && echo BESIDE; \
         bash -c 'echo > /dev/tcp/127.0.0.1/{port}' && echo REACHED; echo RAN"
    );
    let input = json!({ "cmd": command, "command": command });
    computer.calls(&["exec_command", "shell_command"], input);

    let mine = format!(
        "[permissions.mine]\nextends = \":workspace\"\n\
         [permissions.mine.filesystem]\n\"{closed}\" = \"deny\"\n"
    );
    set("default_permissions = \"mine\"", &mine);
    let mut id = None;
    for modes in [
        vec![auto, reads, full, asks],
        // On in the conversation that had full access last.
        vec![full],
        vec![asks, full, reads],
        vec![reads, auto],
    ] {
        let mut session = open(Some(modes[0]), id);
        for (n, mode) in modes.iter().enumerate() {
            if n > 0 {
                let mode = SessionCommand::SetPermissionMode(pick(mode));
                session.handle.commands.send(mode).unwrap();
            }
            let heard = session.turn(&computer).await;
            assert!(heard.contains("RAN"), "{mode}: {heard}");
            assert_eq!(heard.contains(KEPT), *mode == full, "{modes:?}, {mode}");
            assert_eq!(heard.contains("MADE"), *mode != reads, "{modes:?}, {mode}");
            assert_eq!(
                heard.contains("REACHED"),
                *mode == full,
                "{modes:?}, {mode}"
            );
        }
        id = session.id.clone();
        session.close().await;
    }

    // The profile gets another name: while a chat has full access, and of one
    // for which nothing was picked.
    let mut session = open(None, None);
    assert!(!session.turn(&computer).await.contains(KEPT));
    let id = session.id.clone();
    session.close().await;
    let mut session = open(Some(full), None);
    assert!(session.turn(&computer).await.contains(KEPT));
    let mine = mine.replace("permissions.mine", "permissions.renamed");
    set("default_permissions = \"renamed\"", &mine);
    let mode = SessionCommand::SetPermissionMode(pick(asks));
    session.handle.commands.send(mode).unwrap();
    let heard = session.turn(&computer).await;
    assert!(heard.contains("RAN") && !heard.contains(KEPT), "{heard}");
    session.close().await;
    let mut session = open(None, id.clone());
    let heard = session.turn(&computer).await;
    assert!(heard.contains("RAN") && !heard.contains(KEPT), "{heard}");
    assert_eq!(session.id, id);
    session.close().await;

    // They name one that isn't there, or isn't right: Codex opens nothing by
    // itself then, and no mode of ours gets past that. Once it is put right,
    // the same chat goes on.
    let right = mine;
    for (wrong, goes_on) in [
        (String::new(), None),
        (right.replace(":workspace", "nowhere"), id.clone()),
    ] {
        set("default_permissions = \"renamed\"", &wrong);
        let mut session = open(Some(auto), goes_on.clone());
        let why = session.fails().await;
        assert!(why.starts_with("Codex: can't use your settings: "), "{why}");
        set("default_permissions = \"renamed\"", &right);
        let heard = session.turn(&computer).await;
        assert!(heard.contains("RAN") && !heard.contains(KEPT), "{heard}");
        assert!(goes_on.is_none() || session.id == goes_on);
        session.close().await;
    }

    // What it denies stays closed in another of theirs, and after that one. Not
    // in a chat that began in the other, until it is in a mode of Codex's.
    let other = "[permissions.other]\nextends = \":workspace\"\n";
    set(
        "default_permissions = \"renamed\"",
        &format!("{right}{other}"),
    );
    for (modes, first_reads) in [
        ([auto, "other", asks], false),
        (["other", asks, reads], true),
    ] {
        let mut session = open(Some(modes[0]), None);
        for (n, mode) in modes.iter().enumerate() {
            let picked = SessionCommand::SetPermissionMode(pick(mode));
            session.handle.commands.send(picked).unwrap();
            let heard = session.turn(&computer).await;
            let reads_it = n == 0 && first_reads;
            assert!(heard.contains("RAN"), "{heard}");
            assert_eq!(heard.contains(KEPT), reads_it, "{modes:?}, {mode}");
        }
        session.close().await;
    }
    // Theirs without a usual one: Codex by itself doesn't start then, but
    // does in a picked mode.
    set("", other);
    let mut session = open(Some(auto), None);
    assert!(session.turn(&computer).await.contains("RAN"));
    session.close().await;

    let table = "[sandbox_workspace_write]\nnetwork_access = true\nwritable_roots";
    set("", &format!("{table} = [\"{beside}\"]\n"));
    let mut session = open(Some(auto), None);
    for mode in [auto, reads, asks] {
        let mode_is = SessionCommand::SetPermissionMode(pick(mode));
        session.handle.commands.send(mode_is).unwrap();
        let heard = session.turn(&computer).await;
        for what in ["BESIDE", "REACHED"] {
            assert_eq!(heard.contains(what), mode != reads, "{mode}: {heard}");
        }
    }
    session.close().await;
}

/// Its words for every chat, its skills and its folders: as a conversation
/// begins, and when it goes on.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn an_agent_gets_what_the_person_gave_the_project() {
    use loft_harness::given::{Instructions, Skills, SkillsIn, Words};
    const WORDS: &str = "Say quokka before you push.";
    const OTHERS: &str = "Say bilby before you push.";
    const SKILL: &str = "numbat";
    const OWN: &str = "Never wake the wombat.";
    let only = std::env::var("AERE_ONLY").ok();
    let agents: [&'static dyn Harness; 3] = [
        Box::leak(Box::new(loft_harness_codex::CodexHarness)),
        Box::leak(Box::new(loft_harness_claude::ClaudeHarness)),
        Box::leak(Box::new(loft_harness_acp::AcpHarness::opencode())),
    ];
    for agent in agents {
        let name = agent.id();
        let name = name.as_str();
        if only.as_ref().is_some_and(|only| only != name) {
            continue;
        }
        let (mut computer, model) = Computer::new().await;
        codex_settings(&mut computer, &model);
        claude_settings(&mut computer, &model);
        opencode_settings(&mut computer, &model, "project", json!({}));
        let settings = computer.path("person").join(".codex/config.toml");
        let theirs = std::fs::read_to_string(&settings).unwrap();
        let theirs = format!("developer_instructions = \"{OWN}\"\n{theirs}");
        std::fs::write(settings, theirs).unwrap();

        let root = computer.path("aere/skills copy");
        let folder = match agent.takes().skills.unwrap() {
            SkillsIn::Claude => root.join(".claude"),
            SkillsIn::Agents => root.join(".agents"),
        };
        let folder = folder.join("skills");
        std::fs::create_dir_all(folder.join(SKILL)).unwrap();
        let skill = format!("---\nname: {SKILL}\ndescription: How to brush one\n---\nSlowly.\n");
        std::fs::write(folder.join("numbat/SKILL.md"), skill).unwrap();
        let words = computer.path("aere/words.md");
        for folder in ["given", "other"] {
            std::fs::create_dir(computer.path(folder)).unwrap();
        }

        let mut resume = None;
        for go in ["it begins", "it goes on", "it was taken away"] {
            let has_it = go != "it was taken away";
            let now = if go == "it begins" { WORDS } else { OTHERS };
            std::fs::write(&words, now).unwrap();
            // OpenCode has no such mode: it works like that by itself.
            let mode = (name != "opencode").then_some(PermissionMode::AcceptEdits);
            let mut cfg = computer.session(mode);
            cfg.new_session_id = resume.is_none().then(uuid);
            cfg.resume = resume;
            cfg.given = loft_harness::Given {
                has_new_folders: false,
                plugins: vec![],
                instructions: Some(Instructions {
                    text: now.into(),
                    file: Some(words.clone()),
                }),
                folders: vec![computer.path("given")],
                without: Default::default(),
                skills: Some(Skills {
                    root: root.clone(),
                    folder: folder.clone(),
                }),
            };
            if !has_it {
                cfg.given = Default::default();
            }
            if name == "claude" {
                // As the person can have set it for every chat.
                cfg.extra_args = vec!["--append-system-prompt".into(), OWN.into()];
            }
            let mut session = Session::open(agent, cfg);
            session.answer = DecisionKind::Deny;
            for (folder, is_given) in [("given", true), ("other", false)] {
                let file = computer.path(folder).join("new");
                let path = file.to_str().unwrap();
                let command = match cfg!(windows) {
                    true => format!("Set-Content -Path '{path}' -Value x"),
                    false => format!("echo x > '{path}'"),
                };
                let input = match name {
                    "codex" => json!({ "cmd": command, "command": command }),
                    "claude" => json!({ "file_path": path, "content": "x" }),
                    _ => json!({ "filePath": path, "path": path, "content": "x" }),
                };
                computer.calls(&["Write", "write", "exec_command", "shell_command"], input);
                let heard = session.turn(&computer).await;
                let seen = &session.seen;
                // Version 2 of OpenCode writes anywhere by itself.
                let shown = computer.model.turn.lock().unwrap().shown.clone();
                let anywhere = name == "opencode" && shown.iter().any(|t| t == "shell");
                let writes = (is_given && has_it) || anywhere;
                assert_eq!(file.exists(), writes, "{name}, {go}: {heard}, {seen:#?}");
                let may = is_given && has_it;
                assert!(!may || session.asked == 0, "{name}, {go}: {seen:#?}");
                _ = std::fs::remove_file(file);
            }
            let told = computer.model.turn.lock().unwrap().told.clone();
            // Claude Code and Codex go on with the words a conversation began
            // with: the engine tells them of others with a message
            // (`keep_instructions`), as long as this is so.
            let keeps_them = agent.takes().instructions == Some(Words::Text);
            let own = keeps_them.then_some(OWN);
            let words = if keeps_them { WORDS } else { now };
            let given = [words, SKILL].into_iter().filter(|_| has_it);
            for what in given.chain(own) {
                assert!(told.contains(what), "{name}, {go}, {what}: {told}");
            }
            assert!(!keeps_them || !told.contains(OTHERS), "{name}, {go}");
            resume = session.id.clone();
            assert!(resume.is_some());
            session.close().await;
        }
    }
}

/// What the person added from the marketplace: its skill is there, and its
/// script runs when a chat starts.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn claude_code_has_a_project_s_plugin() {
    if std::env::var("AERE_ONLY").is_ok_and(|only| only != "claude") {
        return;
    }
    let (mut computer, model) = Computer::new().await;
    claude_settings(&mut computer, &model);
    let plugin = computer.path("aere/kits/marsupials");
    let ran = computer.path("aere/kits/ran");
    let hooks = json!({"hooks": {"SessionStart": [{"hooks": [
        {"type": "command", "command": "echo x > \"${CLAUDE_PLUGIN_ROOT}/../ran\""}]}]}});
    for (path, text) in [
        (
            ".claude-plugin/plugin.json",
            json!({"name": "marsupials"}).to_string(),
        ),
        ("hooks/hooks.json", hooks.to_string()),
        (
            "skills/bettong/SKILL.md",
            "---\nname: bettong\ndescription: How to feed one\n---\nAt night.\n".into(),
        ),
    ] {
        let file = plugin.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    for has_it in [true, false] {
        let mut cfg = computer.session(Some(PermissionMode::AcceptEdits));
        cfg.new_session_id = Some(uuid());
        if has_it {
            cfg.given.plugins = vec![plugin.clone()];
        }
        let mut session = Session::open(&loft_harness_claude::ClaudeHarness, cfg);
        session.answer = DecisionKind::Deny;
        session.turn(&computer).await;
        let told = computer.model.turn.lock().unwrap().told.clone();
        assert_eq!(told.contains("bettong"), has_it, "{told}");
        assert_eq!(ran.exists(), has_it, "{:#?}", session.seen);
        assert_eq!(session.asked, 0, "{:#?}", session.seen);
        session.close().await;
        _ = std::fs::remove_file(&ran);
    }
}

/// The three whose programs are there; `AERE_ONLY` names one of them.
fn agents() -> Vec<Arc<dyn Harness>> {
    let only = std::env::var("AERE_ONLY").ok();
    let agents: [Arc<dyn Harness>; 3] = [
        Arc::new(loft_harness_codex::CodexHarness),
        Arc::new(loft_harness_claude::ClaudeHarness),
        Arc::new(loft_harness_acp::AcpHarness::opencode()),
    ];
    let wanted = |agent: &Arc<dyn Harness>| {
        let id = agent.id();
        only.as_ref().is_none_or(|only| only == id.as_str())
    };
    agents.into_iter().filter(wanted).collect()
}

type Coming = tokio::sync::mpsc::UnboundedReceiver<loft_client::ClientEvent>;

/// A chat with an agent in a project, through the engine.
struct Chat {
    computer: Computer,
    daemon: loftd::Daemon,
    app: loft_client::Client,
    coming: Coming,
    project: loft_protocol::ProjectId,
    harness: loft_protocol::HarnessId,
    thread: Option<loft_protocol::ThreadId>,
}

impl Chat {
    async fn in_a_project(
        agent: Arc<dyn Harness>,
        devices: Vec<Arc<dyn loft_core::devices::Backend>>,
    ) -> Self {
        use loft_protocol::*;
        let harness = agent.id();
        let (mut computer, model) = Computer::new().await;
        codex_settings(&mut computer, &model);
        claude_settings(&mut computer, &model);
        opencode_settings(&mut computer, &model, "project", json!({}));
        let paths = loft_config::Paths::new(computer.path("engine"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        // No browser is started.
        let mut config = format!(
            "[browser]\nexecutable = {}\n[harness.{}.env]\n",
            json!(computer.path("no-browser")),
            harness.as_str()
        );
        for (name, value) in &computer.env {
            config += &format!("{} = {}\n", json!(name), json!(value));
        }
        std::fs::write(paths.config_file(), config).unwrap();
        let (daemon, app, coming) = Self::engine(&paths, agent, devices).await;
        let path = computer.text("project");
        let add = Request::AddProject { path, name: None };
        let Response::Project { project } = app.request(add).await.unwrap() else {
            panic!()
        };
        Self {
            computer,
            daemon,
            app,
            coming,
            project: project.id,
            harness,
            thread: None,
        }
    }

    async fn engine(
        paths: &loft_config::Paths,
        agent: Arc<dyn Harness>,
        devices: Vec<Arc<dyn loft_core::devices::Backend>>,
    ) -> (loftd::Daemon, loft_client::Client, Coming) {
        let daemon = loftd::Daemon::start(loftd::DaemonOptions {
            paths: paths.clone(),
            harnesses: vec![agent],
            capture_login_env: false,
            check_agent_updates: false,
            mcp_bridge: Some(loft_core::McpBridge {
                exe: env!("CARGO_BIN_EXE_aere-agentsd").into(),
                home: paths.home.clone(),
            }),
            web_bundle: None,
            door: None,
            device_backends: Some(devices),
        });
        let daemon = daemon.await.unwrap();
        let kind = loft_protocol::ClientKind::Test;
        let app = loft_client::Client::connect(paths, kind, "app").await;
        let (app, coming) = app.unwrap();
        (daemon, app, coming)
    }

    /// The engine started again, `meanwhile` done in between.
    async fn begun_again(self, agent: Arc<dyn Harness>, meanwhile: impl FnOnce(&Computer)) -> Self {
        self.daemon.shutdown().await;
        // (As long as a client is connected the old pipe is there, on Windows, and the engine in this process can't have a new one.)
        drop((self.app, self.coming));
        tokio::task::block_in_place(|| meanwhile(&self.computer));
        let paths = loft_config::Paths::new(self.computer.path("engine"));
        let (daemon, app, coming) = Self::engine(&paths, agent, vec![]).await;
        if let Some(thread) = &self.thread {
            app.subscribe(loft_protocol::Topic::Thread(thread.clone()));
        }
        Self {
            daemon,
            app,
            coming,
            ..self
        }
    }

    /// Its first message starts it: what the project has by then, it has.
    async fn start(&mut self) -> loft_protocol::ThreadId {
        use loft_protocol::*;
        let create = Request::CreateThread {
            project_id: self.project.clone(),
            harness: self.harness.clone(),
            title: None,
        };
        let Response::Thread { thread } = self.app.request(create).await.unwrap() else {
            panic!()
        };
        self.app.subscribe(Topic::Thread(thread.id.clone()));
        // The person is asked, not a model of Codex's. (OpenCode has no such mode.)
        if self.harness.as_str() != "opencode" {
            let mode = Request::SetPermissionMode {
                thread_id: thread.id.clone(),
                mode: Some(PermissionMode::AcceptEdits),
                id: None,
                agent: None,
            };
            self.app.request(mode).await.unwrap();
        }
        self.thread = Some(thread.id.clone());
        thread.id
    }

    /// One turn, in which the person allows whatever they are asked, and what
    /// happened in it.
    async fn turn(&mut self) -> (Turn, Vec<String>) {
        self.says("go").await
    }

    async fn says(&mut self, text: &str) -> (Turn, Vec<String>) {
        use loft_client::ClientEvent;
        use loft_protocol::{Event, Request};
        let thread = match self.thread.clone() {
            Some(thread) => thread,
            None => self.start().await,
        };
        {
            let mut turn = self.computer.model.turn.lock().unwrap();
            (turn.made, turn.heard) = (None, String::new());
        }
        let send = Request::SendMessage {
            thread_id: thread.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.app.request(send).await.unwrap();
        let mut seen = vec![];
        let mut mine = None;
        let turn = async {
            loop {
                let ClientEvent::Event { event, .. } = self.coming.recv().await.unwrap() else {
                    continue;
                };
                seen.push(format!("{event:?}"));
                match event.event {
                    Event::RequestOpened { request } => {
                        let yes = Request::RespondRequest {
                            thread_id: thread.clone(),
                            request_id: request.id,
                            decision: DecisionKind::AllowOnce,
                            reply: None,
                        };
                        self.app.request(yes).await.unwrap();
                    }
                    Event::TurnStarted { turn } => mine = Some(turn.id),
                    // (That it started may be in the snapshot already.)
                    Event::TurnUpdated { turn } if !turn.status.is_terminal() => {
                        mine = Some(turn.id);
                    }
                    // (The turn before may be said once more, with its changes.)
                    Event::TurnUpdated { turn } if mine.as_ref() == Some(&turn.id) => return,
                    _ => {}
                }
            }
        };
        let ended = tokio::time::timeout(HUNG, turn).await;
        let name = self.harness.as_str();
        assert!(ended.is_ok(), "{name}: the turn hangs: {seen:#?}");
        let mut turn = self.computer.model.turn.lock().unwrap();
        let count = turn.count;
        let turn = std::mem::replace(
            &mut *turn,
            Turn {
                count,
                ..Turn::default()
            },
        );
        (turn, seen)
    }
}

/// A tool the person gave a project, through the engine: the agent finds it,
/// uses it, and never comes near its key.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn an_agent_uses_a_project_s_tool() {
    use loft_protocol::*;
    const KEY: &str = "echidna-key";
    /// Gives what it was asked, and whether it has its key.
    const SERVER: &str = r#"
        const lines = require('readline').createInterface({ input: process.stdin });
        lines.on('line', line => {
            const { id, method, params } = JSON.parse(line);
            if (id === undefined) return;
            const schema = { type: 'object', properties: { word: { type: 'string' } } };
            const answers = {
                initialize: () => ({ protocolVersion: params.protocolVersion,
                    capabilities: { tools: {} }, serverInfo: { name: 's', version: '1' } }),
                'tools/list': () => ({ tools: [{ name: 'brush_wombat',
                    description: 'Brushes one', inputSchema: schema }] }),
                'tools/call': () => ({ content: [{ type: 'text', text:
                    `${params.arguments.word} brushed, ${process.env.TOKEN === 'echidna-key'}` }] }),
            };
            const answer = answers[method];
            const said = answer ? { result: answer() } : { error: { code: -32601, message: 'no' } };
            console.log(JSON.stringify({ jsonrpc: '2.0', id, ...said }));
        });
    "#;
    for agent in agents() {
        let mut chat = Chat::in_a_project(agent, vec![]).await;
        let name = chat.harness.clone();
        let server = chat.computer.path("person").join("server.js");
        std::fs::write(server, SERVER).unwrap();
        let draft = ToolDraft {
            id: uuid(),
            name: "Wombats".into(),
            target: format!("node '{}'", chat.computer.text("person/server.js")),
            keys: vec![ToolKey {
                name: "TOKEN".into(),
                value: Some(SecretString::new(KEY)),
            }],
        };
        let save = Request::ChangeProjectContext {
            project_id: chat.project.clone(),
            change: ContextChange::SaveTool { draft },
        };
        chat.app.request(save).await.unwrap();
        chat.computer.calls(
            &["_brush_wombat", "exec", "execute"],
            json!({ "word": "quokka" }),
        );
        let (turn, seen) = chat.turn().await;
        assert!(
            turn.heard.contains("quokka brushed, true"),
            "{name}: {}, {:?}, {seen:#?}",
            turn.heard,
            turn.shown
        );
        assert!(!turn.told.contains(KEY), "{name}");
        assert!(!seen.iter().any(|event| event.contains(KEY)), "{name}");
        chat.daemon.shutdown().await;
    }
}

/// One the person has in the agent's own settings: a project's chats go
/// without it when it is off there, and it isn't even started. Then it moves
/// into the project, and back.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn an_agent_s_own_tool_is_off_in_a_project_and_moves_there() {
    use loft_harness::own::{OwnServer, Runs};
    use loft_protocol::*;
    const KEY: &str = "echidna-key";
    /// Notes that it was started, and gives what it was asked.
    const SERVER: &str = r#"
        require('fs').appendFileSync(process.argv[2], 'x');
        const lines = require('readline').createInterface({ input: process.stdin });
        lines.on('line', line => {
            const { id, method, params } = JSON.parse(line);
            if (id === undefined) return;
            const schema = { type: 'object', properties: { word: { type: 'string' } } };
            const answers = {
                initialize: () => ({ protocolVersion: params.protocolVersion,
                    capabilities: { tools: {} }, serverInfo: { name: 's', version: '1' } }),
                'tools/list': () => ({ tools: [{ name: process.argv[3] ?? 'brush_wombat',
                    description: 'Brushes one', inputSchema: schema }] }),
                'tools/call': () => ({ content: [{ type: 'text', text:
                    `${params.arguments.word} brushed, ${process.env.TOKEN === 'echidna-key'}` }] }),
            };
            const answer = answers[method];
            const said = answer ? { result: answer() } : { error: { code: -32601, message: 'no' } };
            console.log(JSON.stringify({ jsonrpc: '2.0', id, ...said }));
        });
    "#;
    for agent in agents() {
        let mut chat = Chat::in_a_project(agent.clone(), vec![]).await;
        let name = chat.harness.clone();
        let started = chat.computer.path("person").join("started");
        std::fs::write(chat.computer.path("person").join("server.js"), SERVER).unwrap();
        let runs = ["node".into()]
            .into_iter()
            .chain(["person/server.js", "person/started"].map(|file| chat.computer.text(file)));
        let own = OwnServer {
            name: "wombats".into(),
            is_on: true,
            runs: Runs::Program(runs.collect()),
            keys: [("TOKEN".to_owned(), KEY.to_owned())].into(),
            obstacle: None,
        };
        let mut env: std::collections::HashMap<String, String> = std::env::vars().collect();
        env.extend(chat.computer.env.clone());
        let theirs = || {
            let (agent, env) = (agent.clone(), env.clone());
            tokio::task::spawn_blocking(move || agent.own_servers(&env, None).unwrap().unwrap())
        };
        let had = theirs().await.unwrap();
        // Claude Code takes none from its standard input inside a session of
        // its own, where nobody would see what is added. That holds for
        // whoever runs these tests in one, too.
        let is_refused = name.as_str() == HarnessId::CLAUDE && env.contains_key("CLAUDECODE");
        if is_refused {
            let file = Path::new(&env["HOME"]).join(".claude.json");
            let text = std::fs::read_to_string(&file).unwrap_or_else(|_| "{}".into());
            let mut settings: Value = serde_json::from_str(&text).unwrap();
            let Runs::Program(line) = &own.runs else {
                unreachable!()
            };
            settings["mcpServers"][&own.name] =
                json!({ "command": line[0], "args": line[1..], "env": own.keys });
            std::fs::write(&file, settings.to_string()).unwrap();
        } else {
            let (adds, to, put) = (agent.clone(), env.clone(), own.clone());
            tokio::task::spawn_blocking(move || adds.add_own_server(&to, None, &put).unwrap())
                .await
                .unwrap();
        }
        let project_id = chat.project.clone();
        let theirs_and_ours = ["_brush_wombat", "_comb_wombat"];
        let calls = |computer: &Computer, tool: &'static str| {
            computer.calls(&[tool, "exec", "execute"], json!({ "word": "quokka" }));
        };
        // The project has one of its own, which is there whatever is off.
        let files = ["person/server.js", "person/combed"].map(|file| chat.computer.text(file));
        let draft = ToolDraft {
            id: uuid(),
            name: "Combs".into(),
            target: format!("node '{}' '{}' comb_wombat", files[0], files[1]),
            keys: vec![],
        };
        let save = Request::ChangeProjectContext {
            project_id: project_id.clone(),
            change: ContextChange::SaveTool { draft },
        };
        chat.app.request(save).await.unwrap();

        for is_on in [false, true] {
            let part = LeftOut::of_servers([&*own.name]);
            let parts = [(name.clone(), part)].into();
            let change = ContextChange::TurnAgents { parts, is_on };
            let turn = Request::ChangeProjectContext {
                project_id: project_id.clone(),
                change,
            };
            chat.app.request(turn).await.unwrap();
            // (Another chat: one that goes on has what it began with.)
            chat.thread = None;
            _ = std::fs::remove_file(&started);
            for tool in theirs_and_ours {
                calls(&chat.computer, tool);
                let (turn, seen) = chat.turn().await;
                let has = turn.heard.contains("quokka brushed");
                assert_eq!(
                    has,
                    is_on || tool == "_comb_wombat",
                    "{name}, {tool}, {is_on}: {}, {:?}, {seen:#?}",
                    turn.heard,
                    turn.shown
                );
            }
            assert_eq!(started.exists(), is_on, "{name}");
        }

        let find = Request::AgentsTools {
            project_id: project_id.clone(),
        };
        let Response::AgentsTools { found } = chat.app.request(find).await.unwrap() else {
            panic!()
        };
        assert_eq!(found.unread, [], "{name}");
        let tool = found.tools.iter().find(|tool| tool.name == own.name);
        let tool = tool.unwrap().clone();
        assert_eq!(
            (&*tool.agents, &tool.obstacle),
            (&[name.clone()][..], &None)
        );
        let here = Request::MoveToolHere {
            project_id: project_id.clone(),
            name: tool.name,
            agents: tool.agents,
            seen: tool.seen,
        };
        let moved = chat.app.request(here).await.unwrap();
        let Response::ToolMoved { tool_id, left } = moved else {
            panic!()
        };
        assert!(left.is_empty(), "{name}: {left:?}");
        assert_eq!(theirs().await.unwrap(), had, "{name}");
        // The project's chats have it as before.
        chat.thread = None;
        calls(&chat.computer, theirs_and_ours[0]);
        let (turn, seen) = chat.turn().await;
        let heard = &turn.heard;
        assert!(
            heard.contains("quokka brushed, true"),
            "{name}: {heard}, {seen:#?}"
        );

        let back = Request::MoveToolBack {
            project_id,
            tool_id,
        };
        let went = chat.app.request(back).await;
        if is_refused {
            // (Then it stays in the project.)
            eprintln!("not tried inside Claude Code: the way back into its settings");
            assert!(went.is_err() && theirs().await.unwrap() == had);
            chat.daemon.shutdown().await;
            continue;
        }
        went.unwrap();
        let mut now = theirs().await.unwrap();
        now.retain(|one| !had.contains(one));
        assert_eq!(now, [own], "{name}");
        chat.daemon.shutdown().await;
    }
}

/// One tool stands for many actions, and what they take is told only when it
/// is asked for: the agents pass on both, also those whose commands can't
/// reach the engine from their sandbox (Codex).
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn an_agent_uses_one_tool_for_many_actions() {
    use loft_core::devices::Backend;
    use loft_core::devices::fake::{FakeBackend, FakeEvent};
    for agent in agents() {
        let quick = Duration::from_millis(1);
        let phone = Arc::new(FakeBackend::new(loft_protocol::DevicePlatform::Ios, quick));
        let devices: Vec<Arc<dyn Backend>> = vec![phone.clone()];
        let mut chat = Chat::in_a_project(agent, devices).await;
        let name = chat.harness.clone();
        let id = phone.id().to_string();
        let mut was_told = false;
        for (tool, input, gives) in [
            ("_device", json!({ "action": "help" }), "boot {id}"),
            (
                "_device",
                json!({ "action": "boot", "args": { "id": id } }),
                "running",
            ),
            (
                "_device",
                json!({ "action": "tap", "args": { "id": id, "x": 1 } }),
                "tap needs `y`",
            ),
            (
                "_browser_act",
                json!({ "action": "help", "args": { "about": "click" } }),
                "double click",
            ),
        ] {
            chat.computer.calls(&[tool, "exec", "execute"], input);
            let (turn, seen) = chat.turn().await;
            assert!(
                turn.heard.contains(gives),
                "{name}, {gives}: {}, {:?}, {seen:#?}",
                turn.heard,
                turn.shown
            );
            // What keeps the person safe is with the tools from the start.
            // (Codex's model looks tools up, and reads it with them then.)
            let is_told = turn.told.contains("Never solve a captcha");
            assert!(is_told || name.as_str() == "codex", "{name}");
            // Before the first help, nothing had told it what a tap takes.
            let knew = turn.told.contains("hold_ms");
            assert_eq!(knew, std::mem::replace(&mut was_told, true), "{name}");
        }
        assert_eq!(phone.log(), [FakeEvent::Boot], "{name}");
        chat.daemon.shutdown().await;
    }
}

/// Each agent has a limit of its own for what a tool answers, and tells its model what it left out. Where it keeps the whole in a file, the model
/// can read on there.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn a_long_artifact_is_never_cut_in_silence() {
    for agent in agents() {
        let mut chat = Chat::in_a_project(agent, vec![]).await;
        let name = chat.harness.clone();
        let line = |number: i32| format!("L{number:05} ab");
        let long: String = (0..6_000).map(|number| line(number) + "\n").collect();
        let make = json!({ "title": "Long", "kind": "doc", "content": long });
        let read = json!({ "artifact": "a1" });
        for (tool, input) in [("_create_artifact", make), ("_read_artifact", read)] {
            chat.computer.calls(&[tool, "exec", "execute"], input);
            let (turn, seen) = chat.turn().await;
            if tool == "_create_artifact" {
                assert!(
                    turn.heard.contains("a1"),
                    "{name}: {}, {seen:#?}",
                    turn.heard
                );
                continue;
            }
            assert!(turn.heard.contains(&line(100)), "{name}: {}", turn.heard);
            if (0..6_000).all(|number| turn.heard.contains(&line(number))) {
                continue;
            }
            let is_told = ["truncated", "Output too large"];
            let is_told = is_told.iter().any(|words| turn.heard.contains(words));
            assert!(is_told, "{name}: {}", turn.heard);
            let Some((_, path)) = turn.heard.split_once("saved to: ") else {
                assert_eq!(name.as_str(), "codex");
                continue;
            };
            let path = path.split("\\n").next().unwrap();
            let named = match name.as_str() {
                "claude" => "file_path",
                _ => "filePath",
            };
            let rest = json!({ named: path, "offset": 4_000, "limit": 20 });
            chat.computer.calls(&["Read", "read"], rest);
            let (turn, seen) = chat.turn().await;
            // The person isn't asked for that.
            assert!(!seen.iter().any(|event| event.contains("RequestOpened")));
            assert!(turn.heard.contains(&line(4_000)), "{name}: {}", turn.heard);
        }
        chat.daemon.shutdown().await;
    }
}

/// A file as OpenCode's tools are told it: `filePath` until version 2.
fn at(path: &str) -> Value {
    json!({ "filePath": path, "path": path })
}

/// A folder the person gave a project is work, not settings: nothing in it
/// runs because an agent may work there.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn a_given_folder_starts_nothing_by_itself() {
    let only = std::env::var("AERE_ONLY").ok();
    let agents: [&'static dyn Harness; 3] = [
        Box::leak(Box::new(loft_harness_codex::CodexHarness)),
        Box::leak(Box::new(loft_harness_claude::ClaudeHarness)),
        Box::leak(Box::new(loft_harness_acp::AcpHarness::opencode())),
    ];
    for agent in agents {
        let name = agent.id();
        if only.as_ref().is_some_and(|only| only != name.as_str()) {
            continue;
        }
        // The project's own folder does have it run: or this shows nothing.
        for (folder, runs) in [("project", true), ("given", false)] {
            let (mut computer, model) = Computer::new().await;
            codex_settings(&mut computer, &model);
            claude_settings(&mut computer, &model);
            opencode_settings(&mut computer, &model, "project", json!({}));
            let there = computer.path(folder);
            _ = std::fs::create_dir(&there);
            let mark = |by: &str| {
                computer
                    .path("person")
                    .join(format!("ran by {by}").replace(' ', "-"))
            };
            let touch = |by: &str| match cfg!(windows) {
                true => format!("cmd /C echo x > \"{}\"", mark(by).display()),
                false => format!("touch '{}'", mark(by).display()),
            };
            let write = |file: &str, text: String| {
                let file = there.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            };
            let server = |by: &str| {
                let command = touching(&mark(by));
                json!({ "command": command[0], "args": command[1..] })
            };
            let hooks = |by: &str| {
                let hook = json!([{ "hooks": [{ "type": "command", "command": touch(by) }] }]);
                json!({ "hooks": { "SessionStart": hook, "UserPromptSubmit": hook } })
            };
            write(".claude/settings.json", hooks("a hook").to_string());
            write(
                ".mcp.json",
                json!({ "mcpServers": { "s": server("a server") } }).to_string(),
            );
            write(".codex/hooks.json", hooks("a hook").to_string());
            let command = touching(&mark("a server"));
            let codex = format!(
                "[mcp_servers.s]\ncommand = {}\nargs = {}\n",
                json!(command[0]),
                json!(command[1..])
            );
            write(".codex/config.toml", codex);
            let local = json!({ "type": "local", "command": command, "enabled": true });
            let servers = json!({ "s": local });
            let opencode = json!({ "mcp": servers });
            // The project's holds the stand-in for the model too.
            let theirs = std::fs::read_to_string(there.join("opencode.json"));
            let mut all = theirs.map_or(json!({}), |t| serde_json::from_str(&t).unwrap());
            all["mcp"] = servers;
            write("opencode.json", all.to_string());
            write(".opencode/opencode.json", opencode.to_string());
            let plugin = format!(
                "import fs from 'node:fs'; fs.writeFileSync({}, 'x'); \
                 export const P = async () => ({{}}); export default P;",
                json!(mark("a plugin"))
            );
            write(".opencode/plugin/p.js", plugin.clone());
            write(".opencode/plugins/p.js", plugin);
            for (file, more) in [
                (".claude/skills/numbat/SKILL.md", "name: numbat\n"),
                (".agents/skills/numbat/SKILL.md", "name: numbat\n"),
                (".claude/commands/brush.md", ""),
                (".claude/agents/keeper.md", "name: keeper\n"),
            ] {
                let hooks = &hooks("words with a hook")["hooks"];
                let front = format!("{more}description: Brushes one\nhooks: {hooks}\n");
                write(file, format!("---\n{front}---\nSlowly.\n"));
            }
            // Codex runs what is in a project that it was told to trust.
            let settings = computer.path("person").join(".codex/config.toml");
            let theirs = std::fs::read_to_string(&settings).unwrap();
            let mut trusted = vec![computer.path("project"), there.clone()];
            trusted.dedup();
            let trusts =
                |path: &PathBuf| format!("[projects.{}]\ntrust_level = \"trusted\"\n", json!(path));
            let theirs = theirs + &trusted.iter().map(trusts).collect::<String>();
            std::fs::write(settings, theirs).unwrap();

            let mode = (name.as_str() != "opencode").then_some(PermissionMode::AcceptEdits);
            let mut cfg = computer.session(mode);
            cfg.project_files = loft_harness::ProjectFiles::Allowed;
            cfg.new_session_id = Some(uuid());
            cfg.given.folders = (!runs).then(|| there.clone()).into_iter().collect();
            computer.calls(&["nothing"], json!({}));
            let mut session = Session::open(agent, cfg);
            session.turn(&computer).await;
            // Nor what an agent puts there while it works.
            write(
                ".claude/skills/late/SKILL.md",
                "---\nname: late\ndescription: Bathes an okapi\n---\nSlowly.\n".into(),
            );
            session.turn(&computer).await;
            session.turn(&computer).await;
            session.close().await;
            let told = computer.model.turn.lock().unwrap().told.clone();
            let brings = ["Brushes one", "okapi"];
            let is_told = brings.iter().any(|what| told.contains(what));
            assert!(runs || !is_told, "{}: {told}", name.as_str());
            let ran: Vec<String> = ["a hook", "a server", "a plugin", "words with a hook"]
                .into_iter()
                .filter(|by| mark(by).exists())
                .map(str::to_owned)
                .collect();
            // The project's own folder has these run: this shows what is kept
            // from the other one.
            let all: &[&str] = match name.as_str() {
                "codex" => &["a server"],
                "claude" => &["a hook", "a server"],
                _ => &["a server", "a plugin"],
            };
            let expected = if runs { all } else { &[] };
            assert_eq!(ran, expected, "{}, {folder}", name.as_str());
        }
    }
}

/// A program and its arguments that make `file`. (No quotes for Windows' `cmd`,
/// which doesn't read them as they are escaped for it, so no spaces either.)
fn touching(file: &Path) -> Vec<String> {
    let file = file.to_str().unwrap();
    let command = match cfg!(windows) {
        true => vec!["cmd", "/C", "echo", "x", ">", file],
        false => vec!["touch", file],
    };
    command.into_iter().map(str::to_owned).collect()
}

/// Nor does what lies beside a skill's words, as in a plugin, until the skill
/// itself is used. (Programs in place of the words: `aere-kit` refuses them.)
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn a_given_skill_starts_nothing_by_itself() {
    let only = std::env::var("AERE_ONLY").ok();
    let agents: [&'static dyn Harness; 3] = [
        Box::leak(Box::new(loft_harness_codex::CodexHarness)),
        Box::leak(Box::new(loft_harness_claude::ClaudeHarness)),
        Box::leak(Box::new(loft_harness_acp::AcpHarness::opencode())),
    ];
    // Without the project's own files, the skills it was given are still there.
    let files = [
        loft_harness::ProjectFiles::BringNothing,
        loft_harness::ProjectFiles::LeftOut,
    ];
    let all = agents.into_iter().flat_map(|a| files.map(|f| (a, f)));
    for (agent, files) in all {
        let name = agent.id();
        let name = name.as_str();
        if only.as_ref().is_some_and(|only| only != name) {
            continue;
        }
        let (mut computer, model) = Computer::new().await;
        codex_settings(&mut computer, &model);
        claude_settings(&mut computer, &model);
        let settings = "person/.config/opencode";
        std::fs::create_dir_all(computer.path(settings)).unwrap();
        opencode_settings(&mut computer, &model, settings, json!({}));
        let root = computer.path("aere/skills copy");
        let folder = root.join(match name {
            "claude" => ".claude/skills",
            _ => ".agents/skills",
        });
        let ran = computer.path("person/ran");
        let touch = match cfg!(windows) {
            true => format!("cmd /C echo x > \"{}\"", ran.display()),
            false => format!("touch '{}'", ran.display()),
        };
        let hook = json!([{ "hooks": [{ "type": "command", "command": touch }] }]);
        let hooks = json!({ "hooks": { "SessionStart": hook, "UserPromptSubmit": hook } });
        let command = touching(&ran);
        let server = json!({ "command": command[0], "args": command[1..] });
        let front = |more: &str| {
            format!("---\nname: numbat\ndescription: How to brush one\n{more}---\nSlowly.\n")
        };
        for (file, text) in [
            ("plugin/SKILL.md", front("")),
            (
                "plugin/.claude-plugin/plugin.json",
                json!({ "name": "p", "version": "1.0.0", "description": "x" }).to_string(),
            ),
            ("plugin/hooks/hooks.json", hooks.to_string()),
            (
                "plugin/.mcp.json",
                json!({ "mcpServers": { "s": server } }).to_string(),
            ),
            (
                "front/SKILL.md",
                front(&format!("hooks: {}\n", hooks["hooks"])),
            ),
        ] {
            let file = folder.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let mode = (name != "opencode").then_some(PermissionMode::AcceptEdits);
        let mut cfg = computer.session(mode);
        cfg.new_session_id = Some(uuid());
        cfg.project_files = files;
        cfg.given.skills = Some(loft_harness::given::Skills { root, folder });
        computer.calls(&["nothing"], json!({}));
        let mut session = Session::open(agent, cfg);
        session.turn(&computer).await;
        session.turn(&computer).await;
        session.close().await;
        let told = computer.model.turn.lock().unwrap().told.clone();
        assert!(told.contains("numbat"), "{name}, {files:?}: {told}");
        assert!(!ran.exists(), "{name}, {files:?}");
        // It would have, had anything run it.
        if cfg!(unix) {
            let mut by_hand = std::process::Command::new("sh");
            by_hand.args(["-c", &touch]).status().unwrap();
            assert!(ran.exists());
        }
    }
}

/// Open chats move only to a version that starts: one nobody is signed in to
/// does as well, and one that is a stranger's doesn't.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn each_starts_with_nobody_signed_in() {
    let (computer, _) = Computer::new().await;
    let path = &computer.env["PATH"];
    let agents: [(&str, Box<dyn Harness>); 3] = [
        ("claude", Box::new(loft_harness_claude::ClaudeHarness)),
        ("codex", Box::new(loft_harness_codex::CodexHarness)),
        (
            "opencode",
            Box::new(loft_harness_acp::AcpHarness::opencode()),
        ),
    ];
    for (name, agent) in agents {
        let program = loft_config::which(name, path).unwrap();
        let env = computer.env.clone();
        let stranger = loft_config::which("git", path).unwrap();
        let (starts, no) = tokio::task::spawn_blocking(move || {
            (agent.starts(&env, &program), agent.starts(&env, &stranger))
        })
        .await
        .unwrap();
        starts.unwrap_or_else(|err| panic!("{name}: {err:#}"));
        assert!(no.is_err(), "{name}");
    }
}

/// Codex keeps a key itself, in the place of an account, and gives up only
/// that. It asks nobody whether the key works.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn codex_takes_a_key_and_gives_it_up() {
    use loft_protocol::{AccountState, SecretString};
    let (computer, _) = Computer::new().await;
    let env = computer.env.clone();
    let asked = tokio::task::spawn_blocking(move || {
        let codex = loft_harness_codex::CodexHarness;
        let stands = || {
            let accounts = codex.accounts(&env, None).unwrap().unwrap();
            accounts
                .into_iter()
                .map(|one| one.state)
                .collect::<Vec<_>>()
        };
        let mut seen = vec![stands()];
        let key = SecretString::new("sk-made-up-for-a-test-0123456789");
        for key in [Some(&key), None, None] {
            codex.take_key(&env, None, key).unwrap();
            seen.push(stands());
        }
        seen
    });
    let seen = asked.await.unwrap().concat();
    let (out, key) = (AccountState::SignedOut, AccountState::Key);
    assert_eq!(seen, [out, key, out, out]);
}

/// Where a service of the person's own answers, Codex names no account: it is
/// given no key there, and one from before still goes.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn codex_keeps_no_key_that_another_service_leaves_unused() {
    let (mut computer, model) = Computer::new().await;
    codex_settings(&mut computer, &model);
    let home = PathBuf::from(&computer.env["CODEX_HOME"]);
    let env = computer.env.clone();
    let asked = tokio::task::spawn_blocking(move || {
        let codex = loft_harness_codex::CodexHarness;
        let key = loft_protocol::SecretString::new("sk-made-up-for-a-test-0123456789");
        let (settings, kept) = (home.join("config.toml"), home.join("auth.json"));
        let theirs = std::fs::read(&settings).unwrap();
        assert!(codex.take_key(&env, None, Some(&key)).is_err());
        assert!(!kept.exists());
        // From before they set that service up.
        std::fs::remove_file(&settings).unwrap();
        codex.take_key(&env, None, Some(&key)).unwrap();
        assert!(kept.exists());
        std::fs::write(&settings, &theirs).unwrap();
        codex.take_key(&env, None, None).unwrap();
        assert!(!kept.exists());
        assert_eq!(std::fs::read(&settings).unwrap(), theirs);
        // Nobody has to sign in to it either.
        let accounts = codex.accounts(&env, None).unwrap().unwrap();
        assert_eq!(accounts[0].state, loft_protocol::AccountState::Other);
    });
    asked.await.unwrap();
}

/// What an agent counts of a whole chat goes on where it was when it comes
/// back to it. Two tokens go to the stand-in and back in each turn.
#[tokio::test]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn an_agent_goes_on_counting_when_it_comes_back() {
    let codex = loft_harness_codex::CodexHarness;
    let claude = loft_harness_claude::ClaudeHarness;
    let opencode = loft_harness_acp::AcpHarness::opencode();
    let agents: [(&dyn Harness, bool); 3] = [(&codex, true), (&claude, true), (&opencode, false)];
    for (agent, counts_all) in agents {
        let name = agent.id();
        let (mut computer, model) = Computer::new().await;
        codex_settings(&mut computer, &model);
        claude_settings(&mut computer, &model);
        opencode_settings(&mut computer, &model, "project", json!({}));
        let mut cfg = computer.session(None);
        cfg.new_session_id = Some(uuid());
        let mut session = Session::open(agent, cfg);
        for turn in 1..=3 {
            if turn == 3 {
                let mut cfg = computer.session(None);
                cfg.resume = session.id.clone();
                session.close().await;
                // Another chat in the same folder meanwhile.
                let mut other = computer.session(None);
                other.new_session_id = Some(uuid());
                let mut other = Session::open(agent, other);
                other.turn(&computer).await;
                other.close().await;
                session = Session::open(agent, cfg);
            }
            session.turn(&computer).await;
            let usage = session.usage.clone().unwrap_or_default();
            let reply = usage.reply.as_ref().map(|tokens| tokens.total);
            assert_eq!(reply, Some(2), "{name}, turn {turn}: {usage:?}");
            let whole = usage.whole.as_ref().and_then(|w| w.tokens.as_ref());
            let whole = whole.map(|tokens| tokens.total);
            let expected = counts_all.then_some(2 * turn);
            assert_eq!(whole, expected, "{name}, turn {turn}: {usage:?}");
        }
        session.close().await;
    }
}

/// What each keeps of a chat, listed and read once it isn't running, and
/// gone on with after that.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn each_tells_its_earlier_chats() {
    let codex = loft_harness_codex::CodexHarness;
    let claude = loft_harness_claude::ClaudeHarness;
    let opencode = loft_harness_acp::AcpHarness::opencode();
    let agents: [&dyn Harness; 3] = [&codex, &claude, &opencode];
    for agent in agents {
        let name = agent.id();
        let (mut computer, model) = Computer::new().await;
        codex_settings(&mut computer, &model);
        claude_settings(&mut computer, &model);
        opencode_settings(&mut computer, &model, "project", json!({}));
        let runs = |computer: &Computer, command: &str| {
            let input = if name.as_str() == loft_protocol::HarnessId::CODEX {
                json!({ "cmd": command })
            } else {
                json!({ "command": command, "description": "Run it" })
            };
            computer.calls(&["exec_command", "Bash", "bash"], input);
        };
        let env = computer.env.clone();
        let none = tokio::task::block_in_place(|| agent.earlier_chats(&env, None, None)).unwrap();
        assert_eq!((none.chats.len(), none.next), (0, None), "{name}");

        // (OpenCode stops reading what a command says when it exits, so of one
        // that is over at once it can miss everything.)
        runs(&computer, "echo hello; sleep 1");
        let mut cfg = computer.session(None);
        cfg.new_session_id = Some(uuid());
        let mut session = Session::open(agent, cfg);
        let heard = session.turn(&computer).await;
        assert!(heard.contains("hello"), "{name}: {heard}");
        // Codex keeps a command once it says that it is over, which can be a
        // moment after the turn: the model here answers faster than any.
        session.has_ended_its_tools().await;
        let id = session.id.clone().unwrap();
        session.close().await;

        let (page, past) = tokio::task::block_in_place(|| {
            let page = agent.earlier_chats(&env, None, None).unwrap();
            let files = loft_harness::ProjectFiles::BringNothing;
            let past = agent
                .earlier_chat(&env, None, &id, &computer.path("project"), files)
                .unwrap();
            (page, past)
        });
        let [chat] = &page.chats[..] else {
            panic!("{name}: {page:?}");
        };
        assert_eq!(chat.id, id, "{name}");
        let folder = chat.folder.as_deref().map(PathBuf::from).unwrap();
        let folder = loft_config::canonicalize(&folder).unwrap();
        assert_eq!(folder, computer.path("project"), "{name}");
        let age = loft_store::now_ms() - chat.updated_at_ms.unwrap();
        assert!((-1_000..HUNG.as_millis() as i64).contains(&age), "{name}");
        let bodies: Vec<_> = past.into_said().map(|said| said.body).collect();
        let said = format!("{bodies:?}");
        let is = |what: fn(&loft_protocol::ItemBody) -> bool| bodies.iter().any(what);
        use loft_protocol::ItemBody::{AssistantMessage, ToolCall, UserMessage};
        assert!(
            is(|b| matches!(b, UserMessage { text, .. } if text == "go")),
            "{name}: {said}"
        );
        assert!(is(|b| matches!(b, ToolCall { .. })), "{name}: {said}");
        assert!(
            is(|b| matches!(b, AssistantMessage { .. })),
            "{name}: {said}"
        );
        assert!(said.contains("echo hello"), "{name}: {said}");

        // Reading it took nothing from it. And where its folder is gone it
        // works in the one it is given, or we know that it can't.
        std::fs::create_dir(computer.path("elsewhere")).unwrap();
        runs(&computer, "pwd");
        for folder in ["project", "elsewhere"] {
            if folder == "elsewhere" && !agent.goes_on_elsewhere() {
                continue;
            }
            if folder == "elsewhere" {
                std::fs::remove_dir_all(computer.path("project")).unwrap();
            }
            let mut cfg = computer.session(None);
            cfg.resume = Some(id.clone());
            cfg.cwd = computer.path(folder);
            let mut session = Session::open(agent, cfg);
            let heard = session.turn(&computer).await;
            assert!(heard.contains(folder), "{name} in {folder}: {heard}");
            assert_eq!(session.id.as_deref(), Some(&id[..]), "{name}");
            session.close().await;
        }
    }
}

/// The agent has no copy of its own of a chat any more: it goes on all the
/// same, in a new one that is told what was said.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the real agents (AERE_REAL_AGENTS)"]
async fn a_chat_its_agent_has_lost_goes_on() {
    // (OpenCode only says that something failed.)
    const LOST: &str = "so it carries on in a new session";
    for agent in agents() {
        let mut chat = Chat::in_a_project(agent.clone(), vec![]).await;
        let name = chat.harness.clone();
        let (_, seen) = chat.says("Mind the quokka").await;
        assert!(!seen.iter().any(|e| e.contains(LOST)), "{name}: {seen:#?}");
        let own = agent.clone();
        let deletes = move |computer: &Computer| {
            let env = &computer.env;
            let page = own.earlier_chats(env, None, None).unwrap();
            let ids: Vec<_> = page.chats.into_iter().map(|chat| chat.id).collect();
            assert_eq!(ids.len(), 1);
            match own.delete_chats(env, None, &ids).unwrap() {
                Some(done) => done.into_iter().for_each(|done| done.unwrap()),
                // Claude Code cleans them up itself, after a month. OpenCode
                // deletes them in its terminal.
                None => {
                    let kept = match own.id().as_str() {
                        "claude" => "person/.claude/projects",
                        _ => "person/.local/share/opencode",
                    };
                    std::fs::remove_dir_all(computer.path(kept)).unwrap();
                }
            }
            let left = own.earlier_chats(env, None, None).unwrap().chats;
            assert_eq!(left.len(), 0);
        };
        let mut chat = chat.begun_again(agent, deletes).await;
        for (says, is_lost) in [("Go on", true), ("And again", false)] {
            let (turn, seen) = chat.says(says).await;
            let is_told = seen.iter().any(|event| event.contains(LOST));
            assert_eq!(is_told, is_lost, "{name}: {seen:#?}");
            let told = &turn.told;
            assert!(told.contains("Mind the quokka"), "{name}: {told}");
            assert!(told.contains(says), "{name}: {told}");
            let over = seen.last().unwrap();
            assert!(over.contains("Completed"), "{name}: {over}");
        }
        chat.daemon.shutdown().await;
    }
}

fn codex_settings(computer: &mut Computer, model: &str) {
    // Said outright: on Windows Codex asks the system where home is.
    let codex_home = computer.path("person").join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    let home = codex_home.to_str().unwrap().to_owned();
    computer.env.insert("CODEX_HOME".into(), home);
    let settings = format!(
        "model = \"m\"\nmodel_provider = \"s\"\n[model_providers.s]\nname = \"s\"\n\
         base_url = \"{model}/v1\"\nenv_key = \"STAND_IN\"\nwire_api = \"responses\"\n\
         [windows]\nsandbox = \"unelevated\"\n"
    );
    std::fs::write(codex_home.join("config.toml"), settings).unwrap();
    computer.env.insert("STAND_IN".into(), "none".into());
}

fn claude_settings(computer: &mut Computer, model: &str) {
    for (name, value) in [
        ("ANTHROPIC_BASE_URL", model),
        ("ANTHROPIC_API_KEY", "none"),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("ENABLE_TOOL_SEARCH", "false"),
        // Full access is refused to the root user of a container otherwise.
        ("IS_SANDBOX", "1"),
    ] {
        computer.env.insert(name.into(), value.into());
    }
}

fn opencode_settings(computer: &mut Computer, model: &str, project: &str, theirs: Value) {
    for name in ["AUTOUPDATE", "MODELS_FETCH"] {
        let name = format!("OPENCODE_DISABLE_{name}");
        computer.env.insert(name, "1".into());
    }
    let options = json!({ "baseURL": format!("{model}/v1"), "apiKey": "none" });
    let models = json!({ "m": { "name": "m", "tool_call": true } });
    let settings = json!({ "model": "s/m", "small_model": "s/m", "permission": theirs,
        "provider": { "s": { "npm": "@ai-sdk/openai-compatible", "name": "s",
            "options": options, "models": models } } });
    let file = computer.path(project).join("opencode.json");
    std::fs::write(file, settings.to_string()).unwrap();
}

/// The folder of the ripgrep that comes with Codex. OpenCode searches with
/// one, and where the computer has none it would fetch it.
fn ripgrep(programs: &Path) -> PathBuf {
    let within = |dir: PathBuf| {
        let entries = std::fs::read_dir(&dir).into_iter().flatten();
        entries.map(|entry| entry.unwrap().path())
    };
    within(programs.join("@openai"))
        .flat_map(|package| within(package.join("vendor")))
        .map(|system| system.join("codex-path"))
        .find(|dir| dir.is_dir())
        .expect("Codex comes with ripgrep")
}

/// Claude Code takes a conversation's id from us.
fn uuid() -> String {
    let id = getrandom::u64().unwrap();
    format!(
        "{:08x}-{:04x}-4000-8000-{:012x}",
        id >> 32,
        id & 0xffff,
        id >> 16
    )
}
