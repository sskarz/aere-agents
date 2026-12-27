// Changed for Aere Agents.
//! Codex harness (ADR-0004): one `codex app-server` child per active thread,
//! JSON-RPC over stdio. The Agentloft MCP server is attached through
//! `-c mcp_servers.agentloft.*` overrides.

pub mod translate;

use anyhow::{Context as _, Result};
use loft_harness::events::Input;
use loft_harness::process::{
    Asked, Lines, MAX_LINE, StderrTail, answers, configure_group, stop_child,
};
use loft_harness::{
    Capabilities, Harness, HarnessEvent, SessionCommand, SessionConfig, SessionEnds, SessionHandle,
};
use loft_protocol::HarnessId;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{ChildStdin, Command};
use translate::{Out, Translator};

#[derive(Debug, Default, Clone)]
pub struct CodexHarness;

impl Harness for CodexHarness {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::CODEX.into())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            client_session_id: false,
            steer: true,
            live_model_switch: true,
            live_mode_switch: true,
            live_effort_switch: true,
            native_fork: true,
            compact: true,
            inject_history: true,
        }
    }

    fn list_models(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Vec<loft_protocol::ModelInfo>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("codex", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context("`codex` not found on PATH")?,
        };
        probe_models(&binary, env)
    }

    fn list_commands(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        cwd: &str,
    ) -> Result<Vec<loft_protocol::SlashCommandInfo>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("codex", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context("`codex` not found on PATH")?,
        };
        let reply = app_server_call(
            &binary,
            env,
            "skills/list",
            serde_json::json!({ "cwds": [cwd] }),
        )?;
        Ok(translate::codex_commands(&translate::skills_from(&reply)))
    }

    fn plan_limits(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<serde_json::Value>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("codex", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context("`codex` not found on PATH")?,
        };
        probe_plan_limits(&binary, env).map(Some)
    }

    fn open_session(&self, cfg: SessionConfig) -> Result<SessionHandle> {
        let binary = resolve_binary(&cfg)?;
        let mut cmd = Command::new(&binary);
        cmd.args(build_args(&cfg))
            .current_dir(&cfg.cwd)
            .env_clear()
            .envs(cfg.env.iter())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn {}", binary.display()))?;
        tracing::info!(thread = %cfg.thread_label, pid = ?child.id(), "codex app-server started");
        let stdin = child.stdin.take().context("codex stdin")?;
        let stdout = child.stdout.take().context("codex stdout")?;
        let tail = StderrTail::default();
        if let Some(stderr) = child.stderr.take() {
            tail.collect(stderr, cfg.thread_label.clone());
        }
        let translator = translator_for(&cfg);
        let (mut handle, ends) = SessionHandle::pair();
        handle.pid = child.id();
        tokio::spawn(async move {
            let events = ends.events.clone();
            match run(ends, translator, stdin, stdout).await {
                RunEnd::Shutdown(stdin) => {
                    drop(stdin);
                    stop_child(&mut child, Duration::from_secs(2), Duration::from_secs(5)).await;
                    tracing::info!("codex app-server stopped");
                }
                RunEnd::Eof => {
                    // It may only have closed its output.
                    stop_child(&mut child, Duration::from_secs(30), Duration::from_secs(5)).await;
                    let status = child.wait().await.ok();
                    events.send(HarnessEvent::Exited {
                        code: status.and_then(|s| s.code()),
                        stderr_tail: tail.snapshot(),
                    });
                }
            }
        });
        Ok(handle)
    }
}

enum RunEnd {
    Shutdown(Input),
    Eof,
}

/// What `cfg` says, in Codex's words.
fn translator_for(cfg: &SessionConfig) -> Translator {
    let mut translator = Translator::new(
        cfg.cwd.to_string_lossy().into_owned(),
        cfg.model.clone(),
        cfg.permission_mode,
        cfg.resume.clone(),
    );
    translator.effort = cfg.effort.clone();
    translator.left_mode = cfg.left_mode;
    translator.fork_from = cfg.fork_from.clone();
    translator.fork_at = cfg.fork_at.clone();
    translator.standing_note = cfg.standing_note.clone();
    translator.auto_allow_mcp = cfg
        .mcp_servers
        .iter()
        .filter(|s| allowed(cfg, s))
        .map(|s| s.name.clone())
        .collect();
    translator
}

async fn run(
    mut ends: SessionEnds,
    mut t: Translator,
    stdin: ChildStdin,
    stdout: tokio::process::ChildStdout,
) -> RunEnd {
    let stdin = Input::new(stdin);
    let events = ends.events.clone();
    let mut lines = Lines::new(stdout, MAX_LINE);
    let mut waiting: std::collections::HashMap<
        u64,
        tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    > = std::collections::HashMap::new();
    let init = t.initialize();
    if write_json(&stdin, &init).is_err() {
        return RunEnd::Eof;
    }
    loop {
        tokio::select! {
            line = events.next_line(&mut lines) => {
                let line = match line {
                    Ok(Some(line)) => line,
                    Ok(None) => return RunEnd::Eof,
                    Err(err) => {
                        tracing::warn!(%err, "couldn't read what the agent said; ending it");
                        return RunEnd::Eof;
                    }
                };
                if line.trim().is_empty() {
                    continue;
                }
                if dispatch(&events, &stdin, &mut waiting, t.on_line(&line)).is_err() {
                    return RunEnd::Eof;
                }
                events.end_of_line(line.len());
            }
            cmd = ends.commands.recv() => {
                let outs = match cmd {
                    Some(SessionCommand::StartTurn(input)) => {
                        let images: Vec<String> = input
                            .images
                            .iter()
                            .map(|i| i.path.to_string_lossy().into_owned())
                            .collect();
                        t.start_turn_with_handoff(&input.text, &images, input.handoff)
                    }
                    Some(SessionCommand::Steer(input)) => {
                        let images: Vec<String> = input
                            .images
                            .iter()
                            .map(|i| i.path.to_string_lossy().into_owned())
                            .collect();
                        t.steer_with(&input.text, &images)
                    }
                    Some(SessionCommand::Interrupt) => t.interrupt(),
                    Some(SessionCommand::StopSubagent(_)) => vec![],
                    Some(SessionCommand::Query { reply, .. }) => {
                        let (query, outs) = t.query();
                        waiting.insert(query, reply);
                        outs
                    }
                    Some(SessionCommand::Limits { reply }) => {
                        let (query, outs) = t.limits();
                        waiting.insert(query, reply);
                        outs
                    }
                    Some(SessionCommand::Respond { native_request_id, decision, reply }) => {
                        t.respond(&native_request_id, decision, reply)
                    }
                    Some(SessionCommand::SetModel(model)) => t.set_model(model),
                    Some(SessionCommand::SetEffort(effort)) => t.set_effort(effort),
                    Some(SessionCommand::SetPermissionMode(mode)) => t.set_permission_mode(mode),
                    Some(SessionCommand::Shutdown) | None => return RunEnd::Shutdown(stdin),
                };
                if dispatch(&events, &stdin, &mut waiting, outs).is_err() {
                    return RunEnd::Eof;
                }
            }
        }
    }
}

fn dispatch(
    events: &loft_harness::events::EventSender,
    stdin: &Input,
    waiting: &mut std::collections::HashMap<
        u64,
        tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    >,
    outs: Vec<Out>,
) -> std::io::Result<()> {
    for out in outs {
        match out {
            Out::Event(e) => {
                events.send(e);
            }
            Out::Send(v) => write_json(stdin, &v)?,
            Out::Reply { query, result } => {
                if let Some(reply) = waiting.remove(&query) {
                    let _ = reply.send(result);
                }
            }
        }
    }
    Ok(())
}

fn write_json(stdin: &Input, v: &serde_json::Value) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(v).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stdin.send(line)
}

/// Ask a short-lived `codex app-server` for `model/list`.
fn probe_models(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<Vec<loft_protocol::ModelInfo>> {
    let list = app_server_call(binary, env, "model/list", serde_json::json!({}))?;
    Ok(translate::models(&list))
}

/// One request to a short-lived `codex app-server`: its `result`.
fn app_server_call(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    use std::io::Write as _;
    let mut cmd = std::process::Command::new(binary);
    cmd.arg("app-server")
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", binary.display()))?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    // Read on a thread so a stuck CLI can't hang us past the deadline.
    let rx = answers(stdout);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let wait_for = |id: u64| -> Result<serde_json::Value> {
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let v = rx
                .recv_timeout(left)
                .context("codex app-server didn't answer")?;
            if v["id"] == id {
                return Ok(v);
            }
        }
    };
    let mut send = |v: serde_json::Value| -> Result<()> {
        writeln!(stdin, "{v}")?;
        Ok(stdin.flush()?)
    };
    let result = (|| {
        send(
            serde_json::json!({"id": 1, "method": "initialize", "params": {
                "clientInfo": {"name": "agentloft", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true}
            }}),
        )?;
        wait_for(1)?;
        send(serde_json::json!({"method": "initialized"}))?;
        send(serde_json::json!({"id": 2, "method": method, "params": params}))?;
        let reply = wait_for(2)?;
        if let Some(err) = reply.get("error") {
            anyhow::bail!("{method}: {err}");
        }
        Ok(reply["result"].clone())
    })();
    drop(child);
    result
}

/// Ask a short-lived `codex app-server` for account and plan rate limits,
/// without opening a thread session or reading lifetime usage history.
fn probe_plan_limits(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<serde_json::Value> {
    use std::io::Write as _;
    let mut cmd = std::process::Command::new(binary);
    cmd.arg("app-server")
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", binary.display()))?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    let rx = answers(stdout);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let recv = || -> Result<serde_json::Value> {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        rx.recv_timeout(left)
            .context("codex app-server didn't answer")
    };
    let mut send = |v: serde_json::Value| -> Result<()> {
        writeln!(stdin, "{v}")?;
        Ok(stdin.flush()?)
    };
    let result = (|| {
        send(
            serde_json::json!({"id": 1, "method": "initialize", "params": {
                "clientInfo": {"name": "agentloft", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true}
            }}),
        )?;
        loop {
            let v = recv()?;
            if v["id"] == 1 {
                if let Some(err) = v.get("error") {
                    anyhow::bail!("initialize: {err}");
                }
                break;
            }
        }
        send(serde_json::json!({"method": "initialized"}))?;
        send(serde_json::json!({"id": 2, "method": "account/read", "params": {}}))?;
        send(serde_json::json!({"id": 3, "method": "account/rateLimits/read", "params": {}}))?;
        let mut account = None;
        let mut rate_limits = None;
        while account.is_none() || rate_limits.is_none() {
            let v = recv()?;
            match v["id"].as_u64() {
                Some(2) => {
                    account = Some(v.get("result").cloned().unwrap_or(serde_json::Value::Null))
                }
                Some(3) => {
                    rate_limits = Some(v.get("result").cloned().unwrap_or(serde_json::Value::Null))
                }
                _ => {}
            }
        }
        let rate_limits = rate_limits.filter(|limits| !limits.is_null());
        Ok(serde_json::json!({
            "account": account.unwrap_or(serde_json::Value::Null),
            "rateLimits": rate_limits.context("codex didn't say what is left of the plan")?,
        }))
    })();
    drop(stdin);
    drop(child);
    result
}

/// How long Codex waits on one of our MCP tools (its own default is 60 s).
const MCP_TOOL_TIMEOUT_SECS: u32 = 3600;

/// Whether all tools of this server may run without asking
/// (`mcp__<server>` in `allowed_tools`).
fn allowed(cfg: &SessionConfig, server: &loft_harness::McpServer) -> bool {
    cfg.allowed_tools
        .iter()
        .any(|t| t.strip_prefix("mcp__") == Some(server.name.as_str()))
}

/// `codex app-server` plus config overrides attaching MCP servers.
pub fn build_args(cfg: &SessionConfig) -> Vec<String> {
    let mut args = vec!["app-server".to_owned()];
    for server in &cfg.mcp_servers {
        // Values are parsed as TOML; JSON strings/arrays are valid TOML.
        let key = format!("mcp_servers.{}", server.name);
        args.push("-c".into());
        args.push(format!(
            "{key}.command={}",
            serde_json::to_string(&server.command).unwrap_or_default()
        ));
        args.push("-c".into());
        args.push(format!(
            "{key}.args={}",
            serde_json::to_string(&server.args).unwrap_or_default()
        ));
        // Codex starts servers with a few variables of its own choosing,
        // and those named here.
        if !server.env.is_empty() {
            args.push("-c".into());
            args.push(format!(
                "{key}.env_vars={}",
                serde_json::to_string(&server.env).unwrap_or_default()
            ));
        }
        // Some calls wait on the person (an approval, a handoff) or on
        // other threads for minutes; Codex gives up on a tool after 60 s.
        args.push("-c".into());
        args.push(format!("{key}.tool_timeout_sec={MCP_TOOL_TIMEOUT_SECS}"));
        // Codex goes by the server it started, not by what a call is named.
        // One too old to know the option asks the person.
        if allowed(cfg, server) {
            args.push("-c".into());
            args.push(format!("{key}.default_tools_approval_mode=\"approve\""));
        }
    }
    args.extend(cfg.extra_args.iter().cloned());
    args
}

fn resolve_binary(cfg: &SessionConfig) -> Result<PathBuf> {
    if let Some(bin) = &cfg.binary {
        return Ok(bin.clone());
    }
    let path = cfg.env.get("PATH").map(String::as_str).unwrap_or_default();
    loft_config::which("codex", path)
        .context("`codex` not found on PATH — install the Codex CLI or set harness.codex.path")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn cfg() -> SessionConfig {
        SessionConfig {
            thread_label: "t".into(),
            cwd: ".".into(),
            model: None,
            permission_mode: None,
            effort: None,
            resume: None,
            new_session_id: None,
            fork_from: None,
            fork_at: None,
            env: Arc::new(HashMap::from([("OUR_PASS".into(), "worth-hiding".into())])),
            binary: None,
            extra_args: vec![],
            mcp_servers: vec![loft_harness::McpServer {
                name: "agentloft".into(),
                command: "/Apps/Agent loft/agentloftd".into(),
                args: vec!["mcp".into(), "--thread".into(), "T".into()],
                env: vec!["OUR_PASS".into()],
            }],
            allowed_tools: vec![],
            standing_note: None,
            left_mode: false,
            private_dir: None,
        }
    }

    #[test]
    fn mcp_servers_become_config_overrides() {
        let mut cfg = cfg();
        let args = build_args(&cfg);
        assert_eq!(args[0], "app-server");
        assert!(args.contains(
            &r#"mcp_servers.agentloft.command="/Apps/Agent loft/agentloftd""#.to_owned()
        ));
        assert!(args.contains(&r#"mcp_servers.agentloft.args=["mcp","--thread","T"]"#.to_owned()));
        assert!(args.contains(&r#"mcp_servers.agentloft.env_vars=["OUR_PASS"]"#.to_owned()));
        // By name: anyone on the computer can read a program's arguments.
        assert!(!args.iter().any(|a| a.contains("worth-hiding")), "{args:?}");
        assert!(args.contains(&"mcp_servers.agentloft.tool_timeout_sec=3600".to_owned()));
        // Asks about our own tools too, unless told that they may run.
        let approve = r#"mcp_servers.agentloft.default_tools_approval_mode="approve""#;
        assert!(!args.iter().any(|a| a == approve));
        cfg.allowed_tools = vec!["mcp__agentloft".into(), "mcp__other".into()];
        let args = build_args(&cfg);
        assert_eq!(args.iter().filter(|a| *a == approve).count(), 1);
        assert!(!args.iter().any(|a| a.contains("other")));
        // One tool allowed isn't all of them.
        cfg.allowed_tools = vec!["mcp__agentloft__list_threads".into()];
        assert!(!build_args(&cfg).iter().any(|a| a == approve));
        assert_eq!(translator_for(&cfg).standing_note, None);
        assert!(!translator_for(&cfg).left_mode);
        cfg.left_mode = true;
        assert!(translator_for(&cfg).left_mode);
        cfg.standing_note = Some("Be brief.".into());
        let note = translator_for(&cfg).standing_note;
        assert_eq!(note.as_deref(), Some("Be brief."));
    }

    /// Codex as the engine starts it, with our own tools allowed.
    #[cfg(unix)]
    #[tokio::test]
    async fn every_question_of_a_running_agent_reaches_the_person() {
        use serde_json::json;
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-codex-asks-{}", std::process::id()))
                .unwrap();
        let log = dir.join("answers.jsonl");
        let _ = std::fs::remove_file(&log);
        let mcp = json!({"id": 10, "method": "mcpServer/elicitation/request", "params": {
            "serverName": "agentloft", "mode": "form", "message": "Allow?",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "list_threads"}}});
        let shell = json!({"id": 11, "method": "item/commandExecution/requestApproval",
            "params": {"itemId": "i", "command": "touch x"}});
        let change = json!({"method": "item/started", "params": {"item": {"type": "fileChange",
            "id": "j", "changes": [{"path": "x", "kind": {"type": "add"}, "diff": "x"}]}}});
        let edit = json!({"id": 12, "method": "item/fileChange/requestApproval",
            "params": {"itemId": "j"}});
        let requests = [mcp.to_string(), shell.to_string(), edit.to_string()];
        let mut said = requests.to_vec();
        said.insert(2, change.to_string());
        let script = loft_harness::fake::stand_in(
            &[
                (r#""initialize""#, &[r#"{"id":1,"result":{}}"#.to_owned()]),
                (
                    r#""thread/start""#,
                    &[r#"{"id":2,"result":{"thread":{"id":"T"}}}"#.to_owned()],
                ),
                (r#""turn/start""#, &said),
            ],
            (r#""result""#, requests.len()),
            &log,
            r#"{"method":"turn/completed","params":{"turn":{"id":"U","status":"completed"}}}"#,
        );
        let binary = dir.join("codex");
        loft_config::write_program(&binary, script).unwrap();
        let mut c = cfg();
        c.cwd = dir.clone();
        c.binary = Some(binary);
        c.allowed_tools = vec!["mcp__agentloft".into()];
        let mut session = CodexHarness.open_session(c).unwrap();
        let asked = loft_harness::fake::deny_all(&mut session).await;
        assert_eq!(asked.len(), requests.len(), "{asked:?}");
        let answers = std::fs::read_to_string(&log).unwrap();
        let answers: Vec<serde_json::Value> = answers
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(answers.len(), requests.len(), "{answers:?}");
        assert_eq!(answers[0]["result"]["action"], "decline");
        assert_eq!(answers[1]["result"]["decision"], "decline");
        assert_eq!(answers[2]["result"]["decision"], "decline");
        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What it says, or that it couldn't: that is no plan with nothing used.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_agent_says_what_is_left_of_its_plan() {
        use serde_json::json;
        for (answer, expected) in [
            (
                r#""result":{"rateLimits":{}}"#,
                Ok(json!({"rateLimits": {}})),
            ),
            (
                r#""error":{"code":1,"message":"no network"}"#,
                Err("no network"),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let say = |id: u8, what: &str| [format!("{{\"id\":{id},{what}}}")];
            let script = loft_harness::fake::stand_in(
                &[
                    (r#""initialize""#, &say(1, r#""result":{}"#)),
                    (
                        r#""thread/start""#,
                        &say(2, r#""result":{"thread":{"id":"T"}}"#),
                    ),
                    ("account/rateLimits/read", &say(3, answer)),
                ],
                ("nothing like this", 1),
                &dir.path().join("log"),
                "",
            );
            let mut c = cfg();
            c.cwd = dir.path().to_owned();
            c.binary = Some(dir.path().join("codex"));
            loft_config::write_program(c.binary.as_ref().unwrap(), script).unwrap();
            let session = CodexHarness.open_session(c).unwrap();
            let (reply, said) = tokio::sync::oneshot::channel();
            let _ = session.commands.send(SessionCommand::Limits { reply });
            let said = said.await.unwrap().map(|v| v["rateLimits"].clone());
            assert_eq!(said, expected.map_err(str::to_owned));
            let _ = session.commands.send(SessionCommand::Shutdown);
        }
    }

    #[cfg(unix)]
    #[test]
    fn plan_limits_reads_account_and_rate_limits() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-codex-limits-{}",
            std::process::id()
        ))
        .unwrap();
        let fake = dir.join("codex");
        loft_config::write_program(
            &fake,
            r#"#!/bin/sh
[ "$1" = app-server ] || exit 1
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r req2
echo '{"id":2,"result":{"account":{"planType":"plus"}}}'
read -r req3
echo '{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":35,"windowDurationMins":300}}}}'
"#,
        )
        .unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let info = CodexHarness
            .plan_limits(&env, Some(fake))
            .unwrap()
            .expect("codex reports limits");
        assert_eq!(info["account"]["account"]["planType"], "plus");
        assert_eq!(
            info["rateLimits"]["rateLimits"]["primary"]["usedPercent"],
            35
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
