// Added for Aere Agents.
//! A project's own tools as its agents have them: the agent starts the program it was given, and talks to it as to any MCP server.
#![cfg(unix)]

mod agents;

use agents::Agents;
use loft_client::Client;
use loft_config::Paths;
use loft_core::SESSION_PASS_ENV;
use loft_harness::McpServer;
use loft_protocol::*;
use loftd::{Daemon, DaemonOptions};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

/// Long enough for a busy machine; only a hung test waits for it.
const HUNG: Duration = Duration::from_secs(30);
const KEY: &str = "very-secret";
/// Says which key it has, and in its folder's `runs` which process it is.
const SERVER: &str = r#"#!/bin/sh
echo $$ > "$1.new" && mv "$1.new" "$1"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}' ;;
    *'"tools/list"'*) printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"%s"}]}}\n' "$TOKEN" ;;
  esac
done
"#;

struct Env {
    dir: tempfile::TempDir,
    paths: Paths,
    agents: Agents,
    daemon: Daemon,
    app: Client,
    tool: (ProjectId, String),
    thread: ThreadId,
}

impl Env {
    /// A project with one tool, and a chat in it.
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().join("home"));
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        // No browser is started.
        let missing = dir.path().join("no-such-browser");
        let config = format!("[browser]\nexecutable = {:?}\n", missing.to_string_lossy());
        std::fs::write(paths.config_file(), config).unwrap();
        let agents = Agents::default();
        let daemon = Daemon::start(DaemonOptions {
            paths: paths.clone(),
            harnesses: vec![Arc::new(agents.clone())],
            capture_login_env: false,
            check_agent_updates: false,
            mcp_bridge: Agents::bridge(&paths),
            web_bundle: None,
            door: None,
            device_backends: Some(Vec::new()),
        });
        let daemon = daemon.await.unwrap();
        let (app, _rx) = Client::connect(&paths, ClientKind::Test, "app")
            .await
            .unwrap();
        let folder = dir.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.to_string_lossy().into_owned();
        let add = Request::AddProject { path, name: None };
        let Response::Project { project } = app.request(add).await.unwrap() else {
            panic!()
        };
        let server = dir.path().join("server");
        loft_config::write_program(&server, SERVER).unwrap();
        let runs = dir.path().join("runs");
        let draft = ToolDraft {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Discord".into(),
            target: format!("'{}' '{}'", server.display(), runs.display()),
            keys: vec![ToolKey {
                name: "TOKEN".into(),
                value: Some(SecretString::new(KEY)),
            }],
        };
        let tool = (project.id.clone(), draft.id.clone());
        let save = Request::ChangeProjectContext {
            project_id: project.id.clone(),
            change: ContextChange::SaveTool { draft },
        };
        app.request(save).await.unwrap();
        let create = Request::CreateThread {
            project_id: project.id,
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        };
        let Response::Thread { thread } = app.request(create).await.unwrap() else {
            panic!()
        };
        Self {
            dir,
            paths,
            agents,
            daemon,
            app,
            tool,
            thread: thread.id,
        }
    }

    /// What the agent was told to start for the tool, and its own key.
    async fn given(&self) -> (McpServer, String) {
        let key = self.agents.key(&self.paths, &self.thread).await;
        let session = self.agents.session(&self.thread).unwrap();
        let mut servers = session.mcp_servers.into_iter();
        let tool = servers.find(|server| server.name.starts_with("discord"));
        (tool.expect("the tool"), key.expose().to_owned())
    }

    fn runs(&self) -> PathBuf {
        self.dir.path().join("runs")
    }

    /// Until what the engine started for it is gone.
    async fn is_over(&self) {
        let pid = std::fs::read_to_string(self.runs()).unwrap();
        let is_there = async || {
            let mut kill = tokio::process::Command::new("kill");
            let asks = kill.args(["-0", pid.trim()]).stderr(Stdio::null());
            asks.status().await.unwrap().success()
        };
        let over = async {
            while is_there().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(HUNG, over).await.expect("it runs on");
    }
}

struct Running {
    program: Child,
    says: Option<ChildStdin>,
    hears: Lines<BufReader<ChildStdout>>,
}

impl Running {
    fn start(tool: &McpServer, key: &str) -> Self {
        let mut program = tokio::process::Command::new(&tool.command)
            .args(&tool.args)
            .env(SESSION_PASS_ENV, key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let hears = BufReader::new(program.stdout.take().unwrap()).lines();
        Self {
            says: program.stdin.take(),
            program,
            hears,
        }
    }

    async fn asks(&mut self, id: u32, method: &str) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} });
        let says = self.says.as_mut().unwrap();
        says.write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(HUNG, self.hears.next_line()).await;
        let line = line.expect("no answer").unwrap().expect("it is over");
        serde_json::from_str(&line).unwrap()
    }

    /// The agent has no more to say.
    async fn ends(&mut self) {
        self.says = None;
        let end = tokio::time::timeout(HUNG, self.program.wait()).await;
        assert!(end.expect("it goes on").unwrap().success());
    }
}

#[tokio::test]
async fn an_agent_uses_a_tool_whose_key_it_never_has() {
    let env = Env::start().await;
    let (tool, key) = env.given().await;
    assert!(!format!("{tool:?}").contains(KEY));
    let mut running = Running::start(&tool, &key);
    let hello = running.asks(1, "initialize").await;
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    // (The stand-in says it, for this test.)
    let tools = running.asks(2, "tools/list").await;
    assert_eq!(tools["result"]["tools"][0]["name"], KEY);
    running.ends().await;
    env.is_over().await;
    env.daemon.shutdown().await;
}

/// The person turns it off while an agent has it.
#[tokio::test]
async fn a_tool_that_is_turned_off_ends_for_its_agent() {
    let env = Env::start().await;
    let (tool, key) = env.given().await;
    let mut running = Running::start(&tool, &key);
    running.asks(1, "initialize").await;
    let (project_id, id) = env.tool.clone();
    let off = Request::ChangeProjectContext {
        project_id,
        change: ContextChange::TurnTool { id, is_on: false },
    };
    env.app.request(off).await.unwrap();
    let end = tokio::time::timeout(HUNG, running.program.wait()).await;
    assert!(end.expect("it goes on").unwrap().success());
    env.is_over().await;
    env.daemon.shutdown().await;
}

/// An agent may not start at all when one of its tools ends at once.
#[tokio::test]
async fn a_tool_that_cant_be_had_answers_without_tools() {
    let env = Env::start().await;
    let (tool, key) = env.given().await;
    let has_none = async |key: &str| {
        let mut running = Running::start(&tool, key);
        let hello = running.asks(1, "initialize").await;
        assert!(hello["result"]["protocolVersion"].is_string(), "{hello}");
        let tools = running.asks(2, "tools/list").await;
        assert_eq!(tools["result"]["tools"], json!([]));
        running.ends().await;
    };
    has_none("not a key").await;
    let runs = env.runs();
    env.daemon.shutdown().await;
    has_none(&key).await;
    assert!(!runs.exists(), "it was started");
}
