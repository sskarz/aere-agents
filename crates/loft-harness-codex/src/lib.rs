// Changed for Aere Agents.
//! Codex harness (ADR-0004): one `codex app-server` child per active thread,
//! JSON-RPC over stdio. The Agentloft MCP server is attached through
//! `-c mcp_servers.agentloft.*` overrides.

mod asked;
mod earlier;
mod held;
mod own;
mod pay;
mod plugins;
mod project_files;
pub mod translate;

use anyhow::{Context as _, Result};
use loft_harness::events::Input;
use loft_harness::given::{SkillsIn, Words};
use loft_harness::modes::Picked;
use loft_harness::process::{
    Asked, Lines, MAX_LINE, StderrTail, answers, configure_group, stop_child,
};
use loft_harness::{
    Brought, Capabilities, Harness, HarnessEvent, Offered, ProjectFiles, SessionCommand,
    SessionConfig, SessionEnds, SessionHandle, Takes,
};
use loft_protocol::{DayTokens, HarnessId, PermissionMode};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{ChildStdin, Command};
use translate::{Out, Translator};

#[derive(Debug, Default, Clone)]
pub struct CodexHarness;

impl Harness for CodexHarness {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::CODEX.into())
    }

    fn answers(&self, native_id: &str, given: &[(usize, String, String)]) -> Option<String> {
        Some(asked::answers(native_id, given))
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            client_session_id: false,
            steer: true,
            stops_background: false,
            live_model_switch: true,
            live_mode_switch: true,
            live_effort_switch: true,
            native_fork: true,
            compact: true,
            inject_history: true,
        }
    }

    fn takes(&self) -> Takes {
        Takes {
            instructions: Some(Words::Text),
            skills: Some(SkillsIn::Agents),
            plugins: false,
            folders: true,
            without: true,
        }
    }

    fn list_models(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Offered> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("codex", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context("`codex` not found on PATH")?,
        };
        probe_models(&binary, env)
    }

    fn starts(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: &std::path::Path,
    ) -> Result<()> {
        app_server_calls(binary, env, &[]).map(|_| ())
    }

    fn list_commands(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        cwd: &str,
        // Asking for skills starts none of a project's servers or hooks.
        _files: ProjectFiles,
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

    fn marketplaces(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<serde_json::Value>> {
        let path = env.get("PATH").map(String::as_str).unwrap_or("");
        let Some(binary) = binary.or_else(|| loft_config::which("codex", path)) else {
            return Ok(None);
        };
        // (Else it asks OpenAI's server too, slowly.)
        let calls = [(
            "plugin/list",
            serde_json::json!({"marketplaceKinds": ["local"]}),
        )];
        let mut answers = app_server_calls_within(&binary, env, &calls, MARKETS_WAIT)?.into_iter();
        answers.next().context("no answer")?.map(Some)
    }

    fn own_servers(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<Vec<loft_harness::own::OwnServer>>> {
        let binary = binary.or_else(|| in_path(env));
        binary.map(|it| own::servers(&it, env)).transpose()
    }

    fn plugins(
        &self,
        env: &Arc<HashMap<String, String>>,
        binary: Option<PathBuf>,
        _private: &std::path::Path,
    ) -> Option<Box<dyn loft_harness::plugins::Plugins>> {
        let own = plugins::CodexPlugins::of(binary.or_else(|| in_path(env))?, env)?;
        Some(Box::new(own))
    }

    fn add_own_server(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        server: &loft_harness::own::OwnServer,
    ) -> Result<()> {
        let binary = binary.or_else(|| in_path(env));
        own::change(&binary.context(NOT_HERE)?, env, server, true)
    }

    fn remove_own_server(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        server: &loft_harness::own::OwnServer,
    ) -> Result<()> {
        let binary = binary.or_else(|| in_path(env));
        own::change(&binary.context(NOT_HERE)?, env, server, false)
    }

    fn keeps_chats(&self) -> bool {
        false
    }

    fn deletes_chats(&self) -> bool {
        // (What one from long ago says instead is remembered.)
        true
    }

    fn delete_chats(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        ids: &[String],
    ) -> Result<Option<Vec<Result<()>>>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("codex", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context("`codex` not found on PATH")?,
        };
        // (However many there are.)
        let limit = Limit::Each(CALLS_WAIT);
        let answers = with_app_server(&binary, env, limit, |server| {
            let mut answers = Vec::new();
            for id in ids {
                match server("thread/delete", serde_json::json!({ "threadId": id })) {
                    Ok(answer) => answers.push(answer),
                    // It is asked for the others anew.
                    Err(_) => break,
                }
            }
            Ok(answers)
        })?;
        let said = |answer: &Result<_>, what: &str| {
            let why = answer.as_ref().err();
            why.is_some_and(|err| format!("{err}").contains(what))
        };
        // One from before Codex could.
        if answers.iter().any(|a| said(a, "unknown variant")) {
            return Ok(None);
        }
        let done = answers.into_iter().map(|answer| {
            if said(&answer, NO_CHAT) {
                return Ok(());
            }
            answer.map(|_| ())
        });
        Ok(Some(done.collect()))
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

    fn accounts(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<Vec<loft_protocol::AgentAccount>>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("codex", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context("`codex` not found on PATH")?,
        };
        let calls = [("account/read", serde_json::json!({}))];
        let mut answers = app_server_calls(&binary, env, &calls)?.into_iter();
        let answer = answers.next().context("no answer")??;
        Ok(Some(vec![account(&answer)]))
    }

    fn take_key(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        key: Option<&loft_protocol::SecretString>,
    ) -> Result<()> {
        // Where a service of the person's own answers, Codex names no account,
        // whatever it keeps. Such a key would never be used, so it gets none;
        // one from before is looked for as if Codex's own service answered.
        let args: &[&str] = match key {
            Some(_) => &[],
            None => &["-c", "model_provider=openai"],
        };
        with_app_server_and(&program(env, binary)?, args, env, KEY_WAIT, |server| {
            if let Some(key) = key {
                let now = server("account/read", serde_json::json!({}))??;
                let uses_one = now["requiresOpenaiAuth"] != false;
                anyhow::ensure!(uses_one, "another service answers");
                // As `codex login --with-api-key` does. It keeps the key where
                // it keeps its sign-in, and signs out of ChatGPT.
                let params = serde_json::json!({ "type": "apiKey", "apiKey": key.expose() });
                server("account/login/start", params)??;
            }
            let account = |server: &mut Call| -> Result<serde_json::Value> {
                let mut said = server("account/read", serde_json::json!({}))??;
                Ok(said["account"]["type"].take())
            };
            let has_one = account(server)? == "apiKey";
            if key.is_some() {
                anyhow::ensure!(has_one, "it has another account");
            } else if has_one {
                // (An account that somebody signed in with meanwhile stays.)
                server("account/logout", serde_json::Value::Null)??;
                anyhow::ensure!(account(server)? != "apiKey", "it still has the key");
            }
            Ok(())
        })
    }

    fn project_files(
        &self,
        cwd: &std::path::Path,
        env: &std::collections::HashMap<String, String>,
    ) -> Vec<Brought> {
        project_files::find(cwd, env)
    }

    /// It reads `.codex` only in the folder it was started in.
    fn folder_files(
        &self,
        _: &std::path::Path,
        _: &std::collections::HashMap<String, String>,
        _: &[String],
    ) -> Vec<Brought> {
        Vec::new()
    }

    fn skill_files(
        &self,
        root: &std::path::Path,
        _: &std::collections::HashMap<String, String>,
    ) -> Vec<Brought> {
        project_files::of_skills(root)
    }

    fn earlier_chats(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        after: Option<&str>,
    ) -> Result<loft_protocol::EarlierPage> {
        earlier::list(&program(env, binary)?, env, after)
    }

    fn goes_on_elsewhere(&self) -> bool {
        true
    }

    fn earlier_chat(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        id: &str,
        _cwd: &std::path::Path,
        _files: ProjectFiles,
    ) -> Result<loft_harness::earlier::Past> {
        earlier::read(&program(env, binary)?, env, id)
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
        let (asked, now) = (cfg.picked(), starts_in(&cfg));
        if now != asked {
            ends.emit(HarnessEvent::InMode { asked, now });
        }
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

/// Codex says so of a chat it has no file of (any more).
const NO_CHAT: &str = "no rollout found";

enum RunEnd {
    Shutdown(Input),
    Eof,
}

/// The mode a session starts in. Codex has an automatic one, unless an
/// administrator took it away: then what it has by itself.
fn starts_in(cfg: &SessionConfig) -> Picked {
    let picked = cfg.picked();
    if !picked.open {
        return picked;
    }
    let has = cfg.modes.is_empty()
        || (cfg.modes.iter()).any(|m| m.level == Some(PermissionMode::Auto) && !m.at_least);
    Picked {
        level: has.then_some(PermissionMode::Auto),
        open: true,
        ..Default::default()
    }
}

/// What `cfg` says, in Codex's words.
fn translator_for(cfg: &SessionConfig) -> Translator {
    let picked = starts_in(cfg);
    let mut translator = Translator::new(
        cfg.cwd.to_string_lossy().into_owned(),
        cfg.model.clone(),
        picked.level,
        cfg.resume.clone(),
    );
    translator.effort = cfg.effort.clone();
    translator.left_mode = cfg.left_mode;
    translator.mode_id = picked.id;
    translator.fork_from = cfg.fork_from.clone();
    translator.fork_at = cfg.fork_at.clone();
    translator.standing_note = cfg.standing_note.clone();
    translator.given = cfg.given.clone();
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
    let mut look_at: Option<tokio::time::Instant> = None;
    loop {
        look_at = t.next_look().map(|wait| {
            let next = tokio::time::Instant::now() + wait;
            look_at.map_or(next, |at| at.min(next))
        });
        tokio::select! {
            () = async {
                match look_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                look_at = None;
                if dispatch(&events, &stdin, &mut waiting, t.look()).is_err() {
                    return RunEnd::Eof;
                }
            }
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
                    Some(SessionCommand::StartTurn(mut input)) => {
                        let handoff = input.handoff.take();
                        t.start_turn_with_handoff(message(input), handoff)
                    }
                    Some(SessionCommand::Steer(input)) => t.steer(message(input)),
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
                    Some(SessionCommand::SetPermissionMode(p)) => t.set_mode(p.level, p.id),
                    Some(SessionCommand::Shutdown) | None => return RunEnd::Shutdown(stdin),
                };
                if dispatch(&events, &stdin, &mut waiting, outs).is_err() {
                    return RunEnd::Eof;
                }
            }
        }
    }
}

fn message(input: loft_harness::TurnInput) -> translate::Message {
    let path = |image: loft_harness::ImageInput| image.path.to_string_lossy().into_owned();
    translate::Message {
        text: input.text,
        images: input.images.into_iter().map(path).collect(),
        allowed: input.allowed,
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

/// Who is signed in to Codex, from its `account/read`.
fn account(answer: &serde_json::Value) -> loft_protocol::AgentAccount {
    use loft_protocol::AccountState;
    let account = &answer["account"];
    let state = match account["type"].as_str() {
        Some("chatgpt") => AccountState::SignedIn,
        Some("apiKey") => AccountState::Key,
        // A service of the person's own answers.
        None if answer["requiresOpenaiAuth"] == false => AccountState::Other,
        None if account.is_null() => AccountState::SignedOut,
        _ => AccountState::Other,
    };
    let email = account["email"].as_str().unwrap_or_default();
    let label = loft_harness::modes::line(email, 120);
    loft_protocol::AgentAccount {
        id: "chatgpt".into(),
        name: "ChatGPT plan".into(),
        label: (state == AccountState::SignedIn && !email.is_empty()).then_some(label),
        state,
    }
}

fn program(
    env: &std::collections::HashMap<String, String>,
    binary: Option<PathBuf>,
) -> Result<PathBuf> {
    binary.map_or_else(
        || {
            loft_config::which("codex", env.get("PATH").map_or("", String::as_str))
                .context("`codex` not found on PATH")
        },
        Ok,
    )
}

/// Ask a short-lived `codex app-server` for its models and its modes.
fn probe_models(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<Offered> {
    let mut answers = app_server_calls(
        binary,
        env,
        &[
            ("model/list", serde_json::json!({})),
            ("permissionProfile/list", serde_json::json!({})),
            ("account/read", serde_json::json!({})),
        ],
    )?
    .into_iter();
    let mut models = translate::models(&answers.next().context("no answer")??);
    // One too old to list them is told of the usual ones another way.
    let modes = match answers.next() {
        Some(Ok(list)) => translate::modes(&list),
        _ => translate::usual_modes(),
    };
    if let Some(Ok(account)) = answers.next() {
        let pay = pay::read(&account, None);
        for model in &mut models {
            model.pay.clone_from(&pay);
        }
    }
    Ok(Offered { models, modes })
}

/// One request to a short-lived `codex app-server`: its `result`.
fn app_server_call(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let mut answers = app_server_calls(binary, env, &[(method, params)])?;
    answers.pop().context("no answer")?
}

/// Requests to a short-lived `codex app-server`, one after the other: the
/// `result` of each.
fn app_server_calls(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    calls: &[(&str, serde_json::Value)],
) -> Result<Vec<Result<serde_json::Value>>> {
    app_server_calls_within(binary, env, calls, CALLS_WAIT)
}

/// How long its answers may take.
const CALLS_WAIT: Duration = Duration::from_secs(15);

/// How long it has to take a key, or to give it up.
const KEY_WAIT: Limit = Limit::All(Duration::from_secs(30));

/// How long the list of its plugins may take: it reads each one's files.
const MARKETS_WAIT: Duration = Duration::from_secs(30);

fn app_server_calls_within(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    calls: &[(&str, serde_json::Value)],
    within: Duration,
) -> Result<Vec<Result<serde_json::Value>>> {
    with_app_server(binary, env, Limit::All(within), |server| {
        let mut answers = Vec::new();
        for (method, params) in calls {
            match server(method, params.clone()) {
                Ok(answer) => answers.push(answer),
                // What it did say counts.
                Err(_) if !answers.is_empty() => break,
                Err(err) => return Err(err),
            }
        }
        Ok(answers)
    })
}

/// A request to a running `codex app-server` and its `result`. The outer
/// error is the program's own: it said nothing in time, or is gone.
type Call<'a> = dyn FnMut(&str, serde_json::Value) -> Result<Result<serde_json::Value>> + 'a;

/// It answered that it won't.
#[derive(Debug, thiserror::Error)]
#[error("{method}: {error}")]
struct Refused {
    method: String,
    error: serde_json::Value,
}

impl Refused {
    fn message(&self) -> &str {
        self.error["message"].as_str().unwrap_or("it said no")
    }
}

/// How long a `codex app-server` may take.
#[derive(Clone, Copy)]
enum Limit {
    /// For all that it is asked.
    All(Duration),
    /// For each answer.
    Each(Duration),
}

/// Talk to a short-lived `codex app-server`, for `limit` at most.
fn with_app_server<T>(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    limit: Limit,
    talk: impl FnOnce(&mut Call) -> Result<T>,
) -> Result<T> {
    with_app_server_and(binary, &[], env, limit, talk)
}

/// The same, with `args` for this one question.
fn with_app_server_and<T>(
    binary: &std::path::Path,
    args: &[&str],
    env: &std::collections::HashMap<String, String>,
    limit: Limit,
    talk: impl FnOnce(&mut Call) -> Result<T>,
) -> Result<T> {
    use std::io::Write as _;
    let mut cmd = std::process::Command::new(binary);
    cmd.arg("app-server")
        .args(args)
        .current_dir(loft_config::ask_dir()?)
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
    let (Limit::All(within) | Limit::Each(within)) = limit;
    let in_all = std::time::Instant::now() + within;
    let wait_for = |id: u64| -> Result<serde_json::Value> {
        let deadline = match limit {
            Limit::All(_) => in_all,
            Limit::Each(within) => std::time::Instant::now() + within,
        };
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
        let hello = wait_for(1)?;
        if let Some(err) = hello.get("error") {
            anyhow::bail!("initialize: {err}");
        }
        send(serde_json::json!({"method": "initialized"}))?;
        let mut id = 1;
        talk(&mut |method, params| {
            id += 1;
            send(serde_json::json!({"id": id, "method": method, "params": params}))?;
            let mut reply = wait_for(id)?;
            Ok(match reply.get("error") {
                Some(err) => Err(anyhow::Error::new(Refused {
                    method: method.to_owned(),
                    error: err.clone(),
                })),
                None => Ok(reply["result"].take()),
            })
        })
    })();
    drop(child);
    result
}

/// So many days of an account are shown.
const DAYS: usize = 14;
/// How long the plan's limits wait for them.
const DAYS_WAIT: Duration = Duration::from_secs(4);

/// The last days in the answer to `account/usage/read`, the oldest first.
/// Empty: it says none, or nothing was used on them.
fn days(answer: &serde_json::Value) -> Vec<DayTokens> {
    let buckets = answer["dailyUsageBuckets"].as_array();
    let is_date = |text: &str| {
        let shape = text
            .bytes()
            .map(|b| if b.is_ascii_digit() { b'0' } else { b });
        shape.eq(*b"0000-00-00")
    };
    let mut days: Vec<_> = (buckets.into_iter().flatten())
        .filter_map(|bucket| {
            let date = bucket["startDate"].as_str().filter(|date| is_date(date))?;
            Some(DayTokens {
                date: date.to_owned(),
                tokens: bucket["tokens"]
                    .as_u64()
                    .filter(|n| *n < loft_harness::counts::MOST)?,
            })
        })
        .collect();
    days.sort_by(|a, b| a.date.cmp(&b.date));
    days.dedup_by(|a, b| a.date == b.date);
    days.drain(..days.len().saturating_sub(DAYS));
    if days.iter().all(|day| day.tokens == 0) {
        days.clear();
    }
    days
}

/// Ask a short-lived `codex app-server` for account and plan rate limits, and
/// what a ChatGPT account used on its last days, without opening a thread
/// session.
fn probe_plan_limits(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<serde_json::Value> {
    use std::io::Write as _;
    let mut cmd = std::process::Command::new(binary);
    cmd.arg("app-server")
        .current_dir(loft_config::ask_dir()?)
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
    let recv_until = |deadline: std::time::Instant| -> Result<serde_json::Value> {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        rx.recv_timeout(left)
            .context("codex app-server didn't answer")
    };
    let recv = || recv_until(deadline);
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
        let mut used = None;
        let mut extra_until = None;
        while account.is_none() || rate_limits.is_none() || used.is_none() {
            let mut v = if account.is_some() && rate_limits.is_some() {
                // The days are only an extra: nobody waits long for them.
                let until = extra_until
                    .get_or_insert_with(|| deadline.min(std::time::Instant::now() + DAYS_WAIT));
                match recv_until(*until) {
                    Ok(v) => v,
                    Err(_) => break,
                }
            } else {
                recv()?
            };
            let answer = v.get_mut("result").map(serde_json::Value::take);
            let answer = answer.unwrap_or_default();
            match v["id"].as_u64() {
                Some(2) => {
                    // Any other account has no such count.
                    if answer["account"]["type"] == "chatgpt" {
                        let ask = serde_json::json!({"id": 4, "method": "account/usage/read", "params": {}});
                        if send(ask).is_err() {
                            used = Some(Vec::new());
                        }
                    } else {
                        used = Some(Vec::new());
                    }
                    account = Some(answer);
                }
                Some(3) => rate_limits = Some(answer),
                // (An older Codex doesn't know the question.)
                Some(4) => used = Some(days(&answer)),
                _ => {}
            }
        }
        let rate_limits = rate_limits.filter(|limits| !limits.is_null());
        let mut report = serde_json::json!({
            "account": account.unwrap_or_default(),
            "rateLimits": rate_limits.context("codex didn't say what is left of the plan")?,
        });
        if let Some(used) = used.filter(|days| !days.is_empty()) {
            report["days"] = serde_json::to_value(used)?;
        }
        Ok(report)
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
    if let Some(trust) = project_files::trust(cfg) {
        args.extend(["-c".into(), trust]);
    }
    args
}

const NOT_HERE: &str = "`codex` not found on PATH";

fn in_path(env: &std::collections::HashMap<String, String>) -> Option<PathBuf> {
    let path = env.get("PATH").map(String::as_str).unwrap_or_default();
    loft_config::which("codex", path)
}

fn resolve_binary(cfg: &SessionConfig) -> Result<PathBuf> {
    if let Some(bin) = &cfg.binary {
        return Ok(bin.clone());
    }
    in_path(&cfg.env)
        .with_context(|| format!("{NOT_HERE} — install the Codex CLI or set harness.codex.path"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// Asks the installed `codex` (nothing is sent to a model): `cargo test
    /// -p loft-harness-codex -- --ignored live_modes --nocapture`.
    #[test]
    #[ignore = "runs the real `codex`"]
    fn live_modes() {
        let env: HashMap<String, String> = std::env::vars().collect();
        let modes = CodexHarness.list_models(&env, None).unwrap().modes;
        let known = |id: &str| {
            let mode = modes.iter().find(|m| m.id.as_deref() == Some(id));
            mode.unwrap_or_else(|| panic!("no {id} in {modes:?}")).level
        };
        assert_eq!(
            known(":workspace"),
            Some(loft_protocol::PermissionMode::Auto)
        );
        assert_eq!(
            known(":read-only"),
            Some(loft_protocol::PermissionMode::ReadOnly)
        );
        println!("{modes:#?}");
    }

    pub(crate) fn cfg() -> SessionConfig {
        SessionConfig {
            thread_label: "t".into(),
            cwd: ".".into(),
            model: None,
            permission_mode: None,
            mode_id: None,
            mode_open: false,
            modes: Vec::new(),
            own_mode: None,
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
            project_files: ProjectFiles::BringNothing,
            standing_note: None,
            given: loft_harness::Given::default(),
            left_mode: false,
            private_dir: None,
        }
    }

    #[test]
    fn a_folder_is_trusted_for_the_session_only_as_the_person_said() {
        let trust = |files, mode| {
            let mut c = cfg();
            c.cwd = "/no such/\"folder\"".into();
            c.permission_mode = mode;
            c.project_files = files;
            let args = build_args(&c);
            args.into_iter().rfind(|a| a.starts_with("projects="))
        };
        let level = |level| {
            let folder = r#"projects={"/no such/\"folder\""={trust_level=""#;
            Some(format!("{folder}{level}\"}}}}"))
        };
        let mode = Some(loft_protocol::PermissionMode::AskAll);
        assert_eq!(trust(ProjectFiles::LeftOut, mode), level("untrusted"));
        assert_eq!(trust(ProjectFiles::LeftOut, None), level("untrusted"));
        assert_eq!(trust(ProjectFiles::Allowed, mode), level("trusted"));
        assert_eq!(trust(ProjectFiles::BringNothing, mode), level("trusted"));
        assert_eq!(trust(ProjectFiles::BringNothing, None), None);
    }

    /// Every account on the computer can read a program's arguments.
    #[test]
    fn the_projects_words_are_not_in_the_arguments() {
        let mut c = cfg();
        c.given.instructions = Some(loft_harness::given::Instructions {
            text: "Say quokka.".into(),
            file: Some("/words.md".into()),
        });
        assert!(!build_args(&c).iter().any(|a| a.contains("quokka")));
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

    /// With none picked it is Codex's Auto, unless it is known to have none.
    #[test]
    fn a_mode_nobody_picked_is_codexs_own_automatic_one() {
        let auto = Some(PermissionMode::Auto);
        let mut cfg = cfg();
        cfg.permission_mode = auto;
        cfg.mode_open = true;
        assert_eq!(starts_in(&cfg).level, auto);
        cfg.modes = loft_harness::modes::tidy([loft_protocol::ModeInfo {
            id: Some("mine".into()),
            ..Default::default()
        }]);
        assert_eq!(starts_in(&cfg).level, None, "as it works by itself");
        assert!(starts_in(&cfg).open);
        assert_eq!(translator_for(&cfg).mode, None);
        cfg.mode_open = false;
        assert_eq!(starts_in(&cfg).level, auto, "picked");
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
                    r#""config/read""#,
                    &[r#"{"id":2,"result":{"config":{}}}"#.to_owned()],
                ),
                (
                    r#""thread/start""#,
                    &[r#"{"id":3,"result":{"thread":{"id":"T"}}}"#.to_owned()],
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

    #[cfg(unix)]
    #[test]
    fn the_program_is_asked_for_its_marketplaces() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("codex");
        let script = loft_harness::fake::stand_in(
            &[
                (r#""initialize""#, &[r#"{"id":1,"result":{}}"#.to_owned()]),
                (
                    r#""marketplaceKinds":["local"]"#,
                    &[r#"{"id":2,"result":{"marketplaces":[]}}"#.to_owned()],
                ),
            ],
            ("never", 1),
            &dir.path().join("log"),
            "",
        );
        loft_config::write_program(&binary, script).unwrap();
        let env = HashMap::new();
        let said = CodexHarness.marketplaces(&env, Some(binary)).unwrap();
        assert_eq!(said, Some(serde_json::json!({"marketplaces": []})));
        assert_eq!(CodexHarness.marketplaces(&env, None).unwrap(), None);
    }

    /// The picked mode, and each one picked later, reach the program.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_picked_mode_reaches_the_program() {
        use loft_harness::fake::was_told;
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-codex-mode-{}", std::process::id()))
                .unwrap();
        let log = dir.join("told");
        let _ = std::fs::remove_file(&log);
        let binary = dir.join("codex");
        let script = loft_harness::fake::recorder(
            &[
                (r#""initialize""#, r#"{"id":1,"result":{}}"#),
                (r#""config/read""#, r#"{"id":2,"result":{"config":{}}}"#),
                (
                    r#""thread/start""#,
                    r#"{"id":3,"result":{"thread":{"id":"T"}}}"#,
                ),
            ],
            &log,
        );
        loft_config::write_program(&binary, script).unwrap();
        let mut c = cfg();
        c.cwd = dir.clone();
        c.binary = Some(binary);
        c.permission_mode = Some(PermissionMode::ReadOnly);
        c.mode_id = Some("mine".into());
        let session = CodexHarness.open_session(c).unwrap();
        was_told(&log, &[r#""thread/start""#]).await;
        let opened = std::fs::read_to_string(&log).unwrap();
        assert!(opened.contains(r#""permissions":"mine""#), "{opened}");
        let pick = |id: &str| {
            let level = Some(PermissionMode::ReadOnly);
            let pick = SessionCommand::SetPermissionMode(Picked {
                level,
                id: Some(id.into()),
                ..Default::default()
            });
            session.commands.send(pick).unwrap();
        };
        pick("another");
        let start = SessionCommand::StartTurn(loft_harness::TurnInput {
            text: "go".into(),
            images: Vec::new(),
            allowed: Vec::new(),
            handoff: None,
            name_for: None,
        });
        session.commands.send(start).unwrap();
        was_told(&log, &[r#""permissions":"another""#]).await;
        // What the person allowed goes ahead of the message that follows.
        let yes = serde_json::json!({ "threadId": "T", "event": { "id": "R" } });
        let start = SessionCommand::StartTurn(loft_harness::TurnInput {
            text: "go ahead".into(),
            images: Vec::new(),
            allowed: vec![yes],
            handoff: None,
            name_for: None,
        });
        session.commands.send(start).unwrap();
        let order = [r#""thread/approveGuardianDeniedAction""#, r#""go ahead""#];
        was_told(&log, &order).await;
        let _ = session.commands.send(SessionCommand::Shutdown);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A command that Codex has passed, and no longer runs, ends for us too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_no_longer_runs_ends() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.cwd = dir.path().to_owned();
        c.binary = Some(dir.path().join("codex"));
        let script = r#"#!/bin/sh
started() { printf '{"method":"item/started","params":{"threadId":"T","item":%s}}\n' "$1"; }
while read -r line; do
id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
case "$line" in
*'"initialize"'*|*'"config/read"'*) echo "{\"id\":$id,\"result\":{}}";;
*'"thread/start"'*) echo "{\"id\":$id,\"result\":{\"thread\":{\"id\":\"T\"}}}";;
*'"turn/start"'*)
started '{"type":"commandExecution","id":"c","command":"x","processId":"1"}'
started '{"type":"agentMessage","id":"m"}';;
*backgroundTerminals*) echo "{\"id\":$id,\"result\":{\"data\":[],\"nextCursor\":null}}";;
esac
done
"#;
        loft_config::write_program(c.binary.as_ref().unwrap(), script).unwrap();
        let mut session = CodexHarness.open_session(c).unwrap();
        let start = SessionCommand::StartTurn(loft_harness::TurnInput {
            text: "go".into(),
            images: Vec::new(),
            allowed: Vec::new(),
            handoff: None,
            name_for: None,
        });
        session.commands.send(start).unwrap();
        let ended = async {
            while let Some(event) = session.events.recv().await {
                if let HarnessEvent::ItemCompleted { native_id, .. } = event {
                    return native_id;
                }
            }
            panic!("the agent is gone")
        };
        let ended = tokio::time::timeout(Duration::from_secs(20), ended).await;
        assert_eq!(ended.unwrap(), "c");
        let _ = session.commands.send(SessionCommand::Shutdown);
    }

    /// A version that no longer takes our greeting would take every chat along.
    #[cfg(unix)]
    #[test]
    fn one_that_refuses_the_greeting_does_not_start() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("codex");
        let env = std::env::vars()
            .filter(|(name, _)| name == "PATH")
            .collect();
        let starts = |answer: &str| {
            let script = format!("#!/bin/sh\nread -r line\necho '{answer}'\nread -r line\n");
            loft_config::write_program(&binary, script).unwrap();
            CodexHarness
                .starts(&env, &binary)
                .map_err(|err| err.to_string())
        };
        assert_eq!(starts(r#"{"id":1,"result":{}}"#), Ok(()));
        let refused =
            starts(r#"{"id":1,"error":{"code":-32600,"message":"no such field"}}"#).unwrap_err();
        assert!(refused.contains("no such field"), "{refused}");
    }

    /// What the person gave the project reaches the program, and none of it
    /// as an argument.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_project_was_given_reaches_the_program() {
        use loft_harness::given::{Instructions, Skills};
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let (log, binary) = (dir.join("told"), dir.join("codex"));
        let answers = [
            (r#""initialize""#, r#"{"id":1,"result":{}}"#),
            (r#""skills/extraRoots/set""#, r#"{"id":2,"result":{}}"#),
            (r#""config/read""#, r#"{"id":3,"result":{"config":{}}}"#),
            (
                r#""thread/start""#,
                r#"{"id":4,"result":{"thread":{"id":"T"}}}"#,
            ),
        ];
        let script = loft_harness::fake::recorder(&answers, &log);
        loft_config::write_program(&binary, script).unwrap();
        let mut c = cfg();
        c.cwd = dir.clone();
        c.binary = Some(binary);
        c.given.instructions = Some(Instructions {
            text: "Say quokka.".into(),
            file: None,
        });
        c.given.skills = Some(Skills {
            root: "/copy".into(),
            folder: "/copy/.agents/skills".into(),
        });
        let session = CodexHarness.open_session(c).unwrap();
        let parts = [r#""thread/start""#, "Say quokka."];
        loft_harness::fake::was_told(&log, &parts).await;
        let told = std::fs::read_to_string(&log).unwrap();
        let (args, said) = told.split_once('\n').unwrap();
        assert!(!args.contains("quokka"), "{args}");
        assert!(said.contains("/copy/.agents/skills"), "{said}");
        let _ = session.commands.send(SessionCommand::Shutdown);
    }

    /// One too old to list its profiles still gives its models, and what
    /// every Codex can do.
    #[cfg(unix)]
    #[test]
    fn an_old_codex_gives_its_models() {
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-codex-old-{}", std::process::id()))
                .unwrap();
        let binary = dir.join("codex");
        let script = loft_harness::fake::recorder(
            &[
                (r#""initialize""#, r#"{"id":1,"result":{}}"#),
                (
                    r#""model/list""#,
                    r#"{"id":2,"result":{"data":[{"id":"m"}]}}"#,
                ),
                (
                    r#""permissionProfile/list""#,
                    r#"{"id":3,"error":{"code":-32600,"message":"unknown"}}"#,
                ),
                (
                    r#""account/read""#,
                    r#"{"id":4,"error":{"code":-32600,"message":"unknown"}}"#,
                ),
            ],
            &dir.join("told"),
        );
        loft_config::write_program(&binary, script).unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let offered = CodexHarness.list_models(&env, Some(binary)).unwrap();
        assert_eq!(offered.models[0].id, "m");
        assert_eq!(offered.modes, translate::usual_modes());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What pays stands on its models. One that ends before it says so still
    /// gives them.
    #[cfg(unix)]
    #[test]
    fn its_models_say_what_pays() {
        use loft_protocol::Pay;
        let account = |account: &str| {
            format!(
                r#"echo '{{"id":4,"result":{{"account":{account},"requiresOpenaiAuth":true}}}}'"#
            )
        };
        for (answer, pay) in [
            (
                account(r#"{"type":"chatgpt","planType":"plus"}"#),
                Pay::plan("plus"),
            ),
            (
                account(r#"{"type":"apiKey"}"#),
                Some(Pay::api_key().saved_in("Codex")),
            ),
            (account("null"), None),
            ("exit 1".to_owned(), None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let binary = dir.path().join("codex");
            let script = format!(
                r#"#!/bin/sh
while read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"model/list"'*) echo '{{"id":2,"result":{{"data":[{{"id":"m"}},{{"id":"n"}}]}}}}' ;;
    *'"permissionProfile/list"'*) echo '{{"id":3,"result":{{"data":[]}}}}' ;;
    *'"account/read"'*) {answer} ;;
  esac
done
"#
            );
            loft_config::write_program(&binary, script).unwrap();
            let env = [("PATH".into(), "/usr/bin:/bin".into())].into();
            let offered = CodexHarness.list_models(&env, Some(binary)).unwrap();
            let pays: Vec<_> = offered.models.into_iter().map(|m| m.pay).collect();
            assert_eq!(pays, [pay.clone(), pay]);
        }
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

    #[test]
    fn it_says_who_is_signed_in() {
        use loft_protocol::AccountState;
        use serde_json::json;
        for (answer, label, state) in [
            (json!({"account": null}), None, AccountState::SignedOut),
            (
                json!({"account": null, "requiresOpenaiAuth": true}),
                None,
                AccountState::SignedOut,
            ),
            (
                json!({"account": null, "requiresOpenaiAuth": false}),
                None,
                AccountState::Other,
            ),
            (
                json!({"account": {"type": "chatgpt", "email": "ada@example.com"}}),
                Some("ada@example.com"),
                AccountState::SignedIn,
            ),
            (
                json!({"account": {"type": "chatgpt", "email": null}}),
                None,
                AccountState::SignedIn,
            ),
            (
                json!({"account": {"type": "apiKey"}}),
                None,
                AccountState::Key,
            ),
            (
                json!({"account": {"type": "new"}}),
                None,
                AccountState::Other,
            ),
        ] {
            let account = account(&answer);
            assert_eq!((account.label.as_deref(), account.state), (label, state));
        }
    }

    /// A Codex that is on `account`, and what it was asked for.
    #[cfg(unix)]
    fn takes_key(account: &str, key: Option<&str>, takes: bool) -> (Result<()>, String) {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("codex");
        let (log, on) = (dir.path().join("log"), dir.path().join("account"));
        std::fs::write(&on, account).unwrap();
        let does = if takes {
            "printf apiKey > account"
        } else {
            ":"
        };
        let script = format!(
            r#"#!/bin/sh
case "$*" in app-server|"app-server -c model_provider=openai") ;; *) exit 1 ;; esac
cd '{}'
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"initialize"'*) echo '{{"id":1,"result":{{}}}}'; continue ;;
    *'"initialized"'*) continue ;;
    *account/login/start*made-up*) echo key >> log; {does} ;;
    *account/logout*) echo out >> log; printf none > account ;;
  esac
  printf '{{"id":%s,"result":{{"account":{{"type":"%s"}}}}}}\n' "$id" "$(cat account)"
done
"#,
            dir.path().display()
        );
        loft_config::write_program(&fake, script).unwrap();
        let env = HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
        let key = key.map(loft_protocol::SecretString::new);
        let done = CodexHarness.take_key(&env, Some(fake), key.as_ref());
        (done, std::fs::read_to_string(log).unwrap_or_default())
    }

    #[cfg(unix)]
    #[test]
    fn codex_keeps_a_key_itself_and_gives_up_only_that() {
        let (done, log) = takes_key("chatgpt", Some("sk-made-up"), true);
        assert!(done.is_ok(), "{done:?}");
        assert_eq!(log, "key\n");
        // One that says yes and stays where it was didn't take it.
        let (done, _) = takes_key("chatgpt", Some("sk-made-up"), false);
        assert!(done.is_err());

        let (done, log) = takes_key("apiKey", None, true);
        assert!(done.is_ok(), "{done:?}");
        assert_eq!(log, "out\n");
        // Somebody signed in with an account since: it stays.
        let (done, log) = takes_key("chatgpt", None, true);
        assert!(done.is_ok(), "{done:?}");
        assert_eq!(log, "");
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
        // Not signed in with ChatGPT: the days aren't even asked for.
        assert_eq!(info.get("days"), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_chatgpt_account_says_its_days() {
        let dir = loft_config::private_temp_dir(&format!("aere-codex-days-{}", std::process::id()));
        let dir = dir.unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let used = r#""result":{"summary":{},"dailyUsageBuckets":[
            {"startDate":"2026-12-26","tokens":20},{"startDate":"2026-12-25","tokens":10}]}"#;
        let used = used.replace('\n', "");
        let known = r#"[{"date":"2026-12-25","tokens":10},{"date":"2026-12-26","tokens":20}]"#;
        let known: serde_json::Value = serde_json::from_str(known).unwrap();
        let unknown = r#""error":{"code":-32600,"message":"unknown variant"}"#;
        let new = format!(r#"echo '{{"id":4,{used}}}'"#);
        let old = format!(r#"echo '{{"id":4,{unknown}}}'"#);
        for (name, answer, days) in [
            ("new", &*new, Some(&known)),
            ("old", &old, None),
            ("gone", "exit", None),
        ] {
            let fake = dir.join(name);
            let script = format!(
                r#"#!/bin/sh
read -r init
echo '{{"id":1,"result":{{}}}}'
read -r initialized
read -r account
read -r limits
printf '%s\n' 42 '[]' '"no answer"' '{{"id":7}}'
echo '{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":35}}}}}}}}'
echo '{{"id":2,"result":{{"account":{{"type":"chatgpt","planType":"plus"}}}}}}'
read -r usage
case "$usage" in *account/usage/read*) {answer};; esac
"#
            );
            loft_config::write_program(&fake, &script).unwrap();
            let info = CodexHarness.plan_limits(&env, Some(fake)).unwrap().unwrap();
            assert_eq!(info.get("days"), days, "{name}");
            let used = &info["rateLimits"]["rateLimits"]["primary"]["usedPercent"];
            assert_eq!(used, 35, "{name}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What 0.180.0 answers, and one that doesn't know the request.
    #[cfg(unix)]
    #[test]
    fn codex_deletes_its_own_copies() {
        let dir = tempfile::tempdir().unwrap();
        let env = [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into();
        let ids = ["one", "gone", "locked"].map(str::to_owned);
        let ask = |name: &str, answers: [&str; 3]| {
            let (fake, log) = (
                dir.path().join(name),
                dir.path().join(format!("{name}.log")),
            );
            let [a, b, c] = answers;
            let script = format!(
                r#"#!/bin/sh
read -r init
echo '{{"id":1,"result":{{}}}}'
read -r initialized
read -r l; echo "$l" >> '{log}'; echo '{{"id":2,{a}}}'
read -r l; echo "$l" >> '{log}'; echo '{{"id":3,{b}}}'
read -r l; echo "$l" >> '{log}'; echo '{{"id":4,{c}}}'
read -r l
"#,
                log = log.display()
            );
            loft_config::write_program(&fake, script).unwrap();
            let done = CodexHarness.delete_chats(&env, Some(fake), &ids).unwrap();
            (done, std::fs::read_to_string(log).unwrap())
        };
        let gone = r#""error":{"code":-32600,"message":"no rollout found for thread id gone"}"#;
        let fails = r#""error":{"code":-32603,"message":"it is locked"}"#;
        let (done, sent) = ask("new", [r#""result":{}"#, gone, fails]);
        let done = done.unwrap();
        assert!(done[0].is_ok() && done[1].is_ok());
        let why = done[2].as_ref().unwrap_err().to_string();
        assert!(why.contains("it is locked"), "{why}");
        assert_eq!(sent.lines().count(), ids.len());
        for (line, id) in sent.lines().zip(&ids) {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(line["method"], "thread/delete");
            assert_eq!(line["params"], serde_json::json!({ "threadId": id }));
        }
        let old = r#""error":{"code":-32600,"message":"Invalid request: unknown variant `thread/delete`"}"#;
        assert!(ask("old", [old; 3]).0.is_none());
        // It ends before it has answered them all, or any.
        let ends = r#""result":{}}'; exit; echo '{"#;
        let (some, sent) = ask("some", [r#""result":{}"#, ends, fails]);
        assert_eq!((some.unwrap().len(), sent.lines().count()), (2, 2));
        let fake = dir.path().join("none");
        let script =
            "#!/bin/sh\nread -r l; echo '{\"id\":1,\"result\":{}}'; read -r l; read -r l\n";
        loft_config::write_program(&fake, script).unwrap();
        let none = CodexHarness.delete_chats(&env, Some(fake), &ids).unwrap();
        assert!(none.unwrap().is_empty());
        // Without a hello it hasn't started.
        let fake = dir.path().join("broken");
        loft_config::write_program(&fake, "#!/bin/sh\n").unwrap();
        assert!(CodexHarness.delete_chats(&env, Some(fake), &ids).is_err());
    }

    #[test]
    fn only_days_that_can_be_shown_are_kept() {
        let bucket = |date: &str, tokens: serde_json::Value| serde_json::json!({ "startDate": date, "tokens": tokens });
        let days = |buckets: Vec<serde_json::Value>| {
            let days = days(&serde_json::json!({ "dailyUsageBuckets": buckets }));
            days.into_iter()
                .map(|day| (day.date, day.tokens))
                .collect::<Vec<_>>()
        };
        let odd = vec![
            bucket("2026-12-02", 20.into()),
            bucket("2026-12-01", 10.into()),
            bucket("2026-12-02", 7.into()),
            bucket("soon", 5.into()),
            bucket("2026-12-0é", 5.into()),
            bucket("2026-12-03", "x".into()),
            bucket("2026-12-04", (-1).into()),
            bucket("2026-12-05", 0.into()),
        ];
        let kept = [("2026-12-01", 10), ("2026-12-02", 20), ("2026-12-05", 0)];
        assert_eq!(days(odd), kept.map(|(date, n)| (date.to_owned(), n)));
        let many = (10..=30).map(|n| bucket(&format!("2026-11-{n}"), n.into()));
        let many = days(many.collect());
        assert_eq!((many.len(), many[0].1, many[13].1), (14, 17, 30));
        assert_eq!(days(vec![bucket("2026-12-01", 0.into())]), []);
        assert_eq!(days(vec![]), []);
    }
}
