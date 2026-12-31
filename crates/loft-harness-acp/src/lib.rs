// Changed for Aere Agents.
//! ACP harnesses (PLAN §2.6, M6): agents that speak the Agent Client Protocol
//! (JSON-RPC 2.0 over newline-delimited stdio) — OpenCode (`opencode acp`),
//! Antigravity (`agy acp`), Kiro (`kiro-cli acp`) and GitHub Copilot
//! (`copilot --acp --stdio`).
//! One agent process per active thread, with the Agentloft MCP server attached
//! through the session's `mcpServers`.
//!
//! The client advertises no `fs/*` or `terminal/*` capabilities, so agents use
//! their own file and shell tools; Agentloft only renders and approves them.

mod earlier;
mod given;
mod own;
mod own_key;
mod pay;
mod plugins;
mod project_files;
mod subagents;
pub mod translate;

use anyhow::{Context as _, Result};
use loft_harness::events::Input;
use loft_harness::given::{SkillsIn, Words};
use loft_harness::process::{
    Asked, Lines, MAX_LINE, StderrTail, answers, configure_group, stop_child,
};
use loft_harness::{
    Brought, Capabilities, Harness, HarnessEvent, Offered, ProjectFiles, SaysPlan, SessionCommand,
    SessionConfig, SessionEnds, SessionHandle, Takes,
};
use loft_protocol::{HarnessId, PermissionMode};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::process::{ChildStdin, Command};
use translate::{Out, Translator};

/// One ACP agent preset: which binary to run with which arguments.
#[derive(Debug)]
pub struct AcpHarness {
    /// Harness id (`opencode`, `antigravity`, `kiro`, …).
    pub id: String,
    /// Human name for messages ("OpenCode").
    pub display: String,
    /// Executable looked up on `PATH` unless the config overrides it.
    pub binary_name: String,
    /// Arguments that start the agent's ACP server on stdio.
    pub args: Vec<String>,
    /// Used instead of `args` when `<binary> --help` doesn't mention
    /// `args[0]` (older CLIs that only know an experimental flag).
    pub legacy_args: Option<Vec<String>>,
    auth_hint: Option<&'static str>,
    resolved_args: OnceLock<Vec<String>>,
}

impl AcpHarness {
    pub fn new(
        id: impl Into<String>,
        display: impl Into<String>,
        binary_name: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            display: display.into(),
            binary_name: binary_name.into(),
            args,
            legacy_args: None,
            auth_hint: None,
            resolved_args: OnceLock::new(),
        }
    }

    /// OpenCode: `opencode acp` (verified against 2.3.0).
    pub fn opencode() -> Self {
        Self::new(
            HarnessId::OPENCODE,
            "OpenCode",
            "opencode",
            vec!["acp".into()],
        )
    }

    /// Google Antigravity CLI 1.5 and newer.
    pub fn antigravity() -> Self {
        Self {
            auth_hint: Some("Run `agy acp --login` in a terminal on the machine running Agentloft"),
            ..Self::new(
                HarnessId::ANTIGRAVITY,
                "Antigravity",
                "agy",
                vec!["acp".into()],
            )
        }
    }

    /// Kiro CLI runs its configured agent engine.
    pub fn kiro() -> Self {
        Self {
            auth_hint: Some("Run `kiro-cli login` in a terminal on the machine running Agentloft"),
            ..Self::new(HarnessId::KIRO, "Kiro", "kiro-cli", vec!["acp".into()])
        }
    }

    /// GitHub Copilot CLI (checked against 1.0.129).
    pub fn copilot() -> Self {
        Self {
            auth_hint: Some("Run `copilot login` in a terminal on the machine running Agentloft"),
            ..Self::new(
                HarnessId::COPILOT,
                "GitHub Copilot",
                "copilot",
                vec!["--acp".into(), "--stdio".into()],
            )
        }
    }

    fn resolve_binary(&self, cfg: &SessionConfig) -> Result<PathBuf> {
        match &cfg.binary {
            Some(bin) => Ok(bin.clone()),
            None => self.which(&cfg.env),
        }
    }

    fn which(&self, env: &HashMap<String, String>) -> Result<PathBuf> {
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        loft_config::which(&self.binary_name, path).with_context(|| {
            format!(
                "{} isn't on this computer. Settings ▸ AI Agents can add it.",
                self.display
            )
        })
    }

    /// `args`, or `legacy_args` when the installed CLI predates `args[0]`.
    /// Probed once per daemon run.
    fn agent_args(&self, binary: &Path, env: &HashMap<String, String>) -> Vec<String> {
        let Some(legacy) = &self.legacy_args else {
            return self.args.clone();
        };
        self.resolved_args
            .get_or_init(|| {
                let flag = self.args.first().cloned().unwrap_or_default();
                match help_text(binary, env) {
                    Some(help) if mentions_flag(&help, &flag) => self.args.clone(),
                    Some(_) => legacy.clone(),
                    // Can't tell: use the current spelling.
                    None => self.args.clone(),
                }
            })
            .clone()
    }

    /// The environment of an agent that is to do `files` with its project's
    /// files.
    fn session_env<'a>(
        &self,
        env: &'a HashMap<String, String>,
        files: ProjectFiles,
    ) -> Cow<'a, HashMap<String, String>> {
        let mut env = Cow::Borrowed(env);
        if files == ProjectFiles::LeftOut && self.id == HarnessId::OPENCODE {
            let (name, value) = project_files::OPENCODE_WITHOUT;
            env.to_mut().insert(name.into(), value.into());
        }
        env
    }

    pub fn build_args(&self, binary: &Path, cfg: &SessionConfig) -> Vec<String> {
        let mut args = self.agent_args(binary, &cfg.env);
        args.extend(cfg.extra_args.iter().cloned());
        if self.id == HarnessId::ANTIGRAVITY
            && cfg.permission_mode == Some(PermissionMode::FullAccess)
        {
            args.push("--dangerously-skip-permissions".into());
        }
        args
    }

    /// What the person gave the project, and which folders are open and
    /// closed to it, for the environment of OpenCode, which reads that there.
    /// `None`: another agent, or their own settings there can't be added to.
    fn give(&self, cfg: &SessionConfig) -> Option<(&'static str, String)> {
        if self.id != HarnessId::OPENCODE {
            return None;
        }
        let name = given::OPENCODE_CONFIG;
        let theirs = cfg.env.get(name).map(String::as_str);
        let rules = |theirs: &str| {
            let private = cfg.private_dir.as_deref();
            opencode_permission(private, &cfg.given.folders, &cfg.cwd, theirs)
        };
        Some((name, given::opencode_config(&cfg.given, rules, theirs)?))
    }

    /// What keeps the agent out of Aere's private folder, and lets it into
    /// those the person gave the project, for its environment. Only OpenCode
    /// has a setting for it.
    fn keep_out(&self, cfg: &SessionConfig) -> Option<(&'static str, String)> {
        let private = cfg.private_dir.as_deref();
        let folders = &cfg.given.folders;
        if self.id != HarnessId::OPENCODE || (private.is_none() && folders.is_empty()) {
            return None;
        }
        let theirs = cfg.env.get(OPENCODE_PERMISSION);
        Some((
            OPENCODE_PERMISSION,
            opencode_permission(private, folders, &cfg.cwd, theirs.map_or("", |t| t.trim())),
        ))
    }
}

/// Permissions as JSON, which OpenCode adds to those of its settings files.
/// Its version 2 has no such variable, and gets the same rules in
/// [`given::OPENCODE_CONFIG`].
const OPENCODE_PERMISSION: &str = "OPENCODE_PERMISSION";

/// The rules that let OpenCode into `folders` and keep it out of `private`.
/// The last rule that fits is the one that counts, so what the person has in
/// that variable themselves stands between the two.
/// OpenCode asks about a folder outside the project as `external_directory`;
/// the `*`s keep these rules beside theirs of that name, not in its place.
///
/// Where the project holds the private one (a person's home folder can be one),
/// OpenCode asks about each file instead, by its path from the project's top
/// or from the disk's.
fn opencode_permission(
    private: Option<&Path>,
    folders: &[PathBuf],
    cwd: &Path,
    theirs: &str,
) -> String {
    let deny = |paths: Vec<String>| -> serde_json::Value {
        paths
            .into_iter()
            .map(|p| (p, serde_json::json!("deny")))
            .collect()
    };
    let all = |path: &Path| path.join("*").to_string_lossy().into_owned();
    let both = |path: &Path| vec![path.to_string_lossy().into_owned(), all(path)];
    let folders = folders.iter().filter(|folder| given::is_plain(folder));
    let opens: serde_json::Map<_, _> = folders
        .flat_map(|folder| both(folder))
        .map(|path| (path, serde_json::json!("allow")))
        .collect();
    let mut rule = serde_json::json!({});
    if let Some(private) = private {
        rule["external_directory*"] = deny(both(private));
        // Version 2 doesn't look for folders in a command.
        let named = deny(vec![format!("*{}*", private.to_string_lossy())]);
        rule["shell*"] = named;
    }
    let cwd = loft_config::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let project = cwd.ancestors().find(|top| top.join(".git").exists());
    if let Some(folder) = private.filter(|p| p.starts_with(project.unwrap_or(&cwd))) {
        let inside: Vec<String> = cwd
            .ancestors()
            .filter_map(|top| Some(all(folder.strip_prefix(top).ok()?)))
            .collect();
        rule["read*"] = deny(inside.clone());
        rule["edit*"] = deny(inside);
    }
    let inside = |rules: &str| {
        let rules = rules.trim();
        let rules = rules.strip_prefix('{').unwrap_or(rules);
        rules.strip_suffix('}').unwrap_or(rules).trim().to_owned()
    };
    let opens = match opens.is_empty() {
        true => String::new(),
        false => inside(&serde_json::json!({ "external_director*": opens }).to_string()),
    };
    let theirs = match serde_json::from_str(theirs) {
        // Not read and written again: the order of its rules counts too.
        Ok(serde_json::Value::Object(_)) => inside(theirs),
        Ok(serde_json::Value::String(all)) => {
            format!("\"*\":{}", serde_json::Value::from(all))
        }
        _ => String::new(),
    };
    let parts = [opens, theirs, inside(&rule.to_string())];
    let parts = parts.into_iter().filter(|part| !part.is_empty());
    format!("{{{}}}", parts.collect::<Vec<_>>().join(","))
}

/// The most a CLI may print when it is asked for its help or its usage.
const MAX_REPORT: u64 = 1024 * 1024;

/// `<binary> --help` output (stdout + stderr), bounded by a timeout.
#[allow(clippy::disallowed_methods)]
fn help_text(binary: &Path, env: &HashMap<String, String>) -> Option<String> {
    let mut cmd = std::process::Command::new(binary);
    cmd.arg("--help")
        .current_dir(loft_config::ask_dir().ok()?)
        .env_clear()
        .envs(own_key::left_out(env))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = Asked::spawn(&mut cmd).ok()?;
    let read = |from: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut said = Vec::new();
            if let Some(from) = from {
                let _ = from.take(MAX_REPORT).read_to_end(&mut said);
            }
            let _ = tx.send(said);
        });
        rx
    };
    let stdout = read(child.stdout.take().map(|out| Box::new(out) as _));
    let stderr = read(child.stderr.take().map(|err| Box::new(err) as _));
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut text = String::new();
    for said in [stdout, stderr] {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        text.push_str(&String::from_utf8_lossy(&said.recv_timeout(left).ok()?));
    }
    Some(text)
}

/// Short-lived ACP child process used by `list_models` and `list_commands`.
// Runs a CLI: never in a browser, so std's clock is fine here.
#[allow(clippy::disallowed_methods)]
struct AcpProbe<'a> {
    child: Asked,
    stdin: Option<std::process::ChildStdin>,
    rx: std::sync::mpsc::Receiver<serde_json::Value>,
    auth_hint: Option<&'a str>,
    /// Taken over once it runs (`own_key.rs`).
    key: Option<loft_protocol::SecretString>,
}

#[allow(clippy::disallowed_methods)]
impl<'a> AcpProbe<'a> {
    fn spawn(
        binary: &Path,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: &Path,
        auth_hint: Option<&'a str>,
    ) -> Result<Self> {
        let mut cmd = std::process::Command::new(binary);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(own_key::left_out(env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child =
            Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", binary.display()))?;
        let stdin = child.stdin.take().context("ACP agent stdin")?;
        let stdout = child.stdout.take().context("ACP agent stdout")?;
        // Read on a thread so a stuck agent can't hang us past the deadline.
        let rx = answers(stdout);
        Ok(Self {
            child,
            stdin: Some(stdin),
            rx,
            auth_hint,
            key: own_key::of(env),
        })
    }

    /// The first of what is said: what it can, and the person's own key, if
    /// there is one for it.
    fn hello(&mut self) -> Result<serde_json::Value> {
        // (Every other call has a number of its own.)
        const HANDED_OVER: u64 = u32::MAX as u64;
        let init = self.call(0, "initialize", translate::initialize_params(), |_| {})?;
        if let Some(key) = self.key.clone() {
            let agent = "The agent";
            let Some(params) = own_key::hands_over(&init, &key) else {
                anyhow::bail!(own_key::takes_none("the agent"));
            };
            if let Err(err) = self.call(HANDED_OVER, "authenticate", params, |_| {}) {
                // (`says_nothing` is asked of it.)
                if says_nothing(&err) {
                    return Err(err);
                }
                anyhow::bail!(own_key::refused(agent, &err.to_string(), &key));
            }
        }
        Ok(init)
    }

    /// The next message, if one comes before `deadline`: one that never stops
    /// talking is cut off too.
    fn next(&self, deadline: std::time::Instant) -> Option<serde_json::Value> {
        let left = deadline.checked_duration_since(std::time::Instant::now())?;
        self.rx.recv_timeout(left).ok()
    }

    /// Say something that has no answer.
    fn tell(&mut self, method: &str, params: serde_json::Value) -> Result<()> {
        use std::io::Write as _;
        let msg = serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let stdin = self.stdin.as_mut().context("ACP agent stdin closed")?;
        writeln!(stdin, "{msg}")?;
        Ok(stdin.flush()?)
    }

    fn call(
        &mut self,
        id: u64,
        method: &str,
        params: serde_json::Value,
        on_other: impl FnMut(&serde_json::Value),
    ) -> Result<serde_json::Value> {
        self.call_for(Duration::from_secs(20), id, method, params, on_other)
    }

    /// [`Self::call`], answered within `limit`.
    fn call_for(
        &mut self,
        limit: Duration,
        id: u64,
        method: &str,
        params: serde_json::Value,
        mut on_other: impl FnMut(&serde_json::Value),
    ) -> Result<serde_json::Value> {
        use std::io::Write as _;
        let deadline = std::time::Instant::now() + limit;
        let msg =
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let stdin = self.stdin.as_mut().context("ACP agent stdin closed")?;
        writeln!(stdin, "{msg}")?;
        stdin.flush()?;
        loop {
            let Some(v) = self.next(deadline) else {
                use std::sync::mpsc::RecvTimeoutError::{Disconnected, Timeout};
                let is_late = std::time::Instant::now() >= deadline;
                let why = if is_late { Timeout } else { Disconnected };
                let why = anyhow::Error::new(why);
                return Err(why.context(format!("the agent didn't answer `{method}`")));
            };
            if v.get("id") == Some(&serde_json::json!(id)) && v.get("method").is_none() {
                if let Some(err) = v.get("error") {
                    if err.get("code").and_then(serde_json::Value::as_i64) == Some(-32000)
                        && let Some(hint) = self.auth_hint
                    {
                        let msg = err
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("Authentication required");
                        anyhow::bail!("{msg} — {hint}");
                    }
                    let mut said = err.to_string();
                    if let Some(key) = self.key.as_ref().filter(|_| method != "authenticate") {
                        // (It may be the first that looks whether it works.)
                        said = loft_harness::hidden::without_key(said, key);
                    }
                    anyhow::bail!("{method}: {said}");
                }
                return Ok(v.get("result").cloned().unwrap_or_default());
            }
            on_other(&v);
        }
    }

    fn close_session(&mut self, id: u64, init: &serde_json::Value, session_id: &serde_json::Value) {
        if init
            .pointer("/agentCapabilities/sessionCapabilities/delete")
            .is_some()
        {
            let _ = self.call(
                id,
                "session/delete",
                serde_json::json!({ "sessionId": session_id }),
                |_| {},
            );
        } else if init
            .pointer("/agentCapabilities/sessionCapabilities/close")
            .is_some()
        {
            let _ = self.call(
                id,
                "session/close",
                serde_json::json!({ "sessionId": session_id }),
                |_| {},
            );
        }
    }
}

/// Whether a call got no answer, not even that it failed: the agent is stuck,
/// or gone.
fn says_nothing(err: &anyhow::Error) -> bool {
    err.is::<std::sync::mpsc::RecvTimeoutError>() || err.is::<std::io::Error>()
}

impl Drop for AcpProbe<'_> {
    fn drop(&mut self) {
        // The agent exits when its input ends, and may leave a service of its
        // own running (OpenCode does). If it doesn't, all of it is ended.
        self.stdin.take();
        for _ in 0..20 {
            if self.child.try_wait().ok().flatten().is_some() {
                self.child.leave();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The models a short-lived session offers, each with its effort levels
/// (read by switching the session to each model in turn). The session is
/// deleted again if the agent can (`sessionCapabilities.delete`), so it
/// doesn't show in the agent's own history.
// Runs a CLI: never in a browser, so std's clock is fine here.
#[allow(clippy::disallowed_methods)]
fn probe_session(
    binary: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    auth_hint: Option<&str>,
    wait_for_models: bool,
    agent: &str,
) -> Result<Offered> {
    // An empty folder of the user's own, not the shared `/tmp` (on Linux)
    // whose project settings anyone could have planted.
    let cwd = loft_config::ask_dir()?;
    let mut probe = AcpProbe::spawn(binary, args, env, &cwd, auth_hint)?;
    let has_key = probe.key.is_some();
    let init = probe.hello()?;
    let mut initial_models = None;
    let mut session = probe.call(
        1,
        "session/new",
        serde_json::json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] }),
        |v| {
            if wait_for_models && model_update(v).is_some() {
                initial_models = Some(v.clone());
            }
        },
    )?;
    let id = session.get("sessionId").cloned().unwrap_or_default();
    if wait_for_models && translate::offered_models(&session).is_empty() {
        let deadline = std::time::Instant::now() + MODEL_OPTIONS_WAIT;
        let mut update = initial_models.take();
        loop {
            if let Some(message) = update
                && message.pointer("/params/sessionId") == Some(&id)
                && let Some(options) = model_update(&message)
            {
                session["configOptions"] = options.clone();
                break;
            }
            let Ok(message) = probe
                .rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            else {
                break;
            };
            update = Some(message);
        }
    }
    let mut models = translate::offered_models(&session);
    let pays = match has_key {
        true => Some(own_key::pays()),
        false => pay::antigravity(&session).filter(|_| agent == HarnessId::ANTIGRAVITY),
    };
    if let Some(pay) = pays {
        for model in &mut models {
            model.pay = Some(pay.clone());
        }
    }
    let modes = translate::offered_modes(&session, agent);
    let mut next = 2;
    // Kiro publishes each model's efforts and default in its model list,
    // even if the current model (e.g. Auto) has no effort selector.
    if models.iter().all(|m| m.efforts.is_empty()) && translate::offered_efforts(&session).is_some()
    {
        let current = models.iter().position(|m| m.is_default);
        for m in &mut models {
            let reply = probe.call(
                next,
                "session/set_config_option",
                serde_json::json!({ "sessionId": id, "configId": "model", "value": m.id }),
                |_| {},
            );
            next += 1;
            if let Some(efforts) = reply.ok().as_ref().and_then(translate::offered_efforts) {
                m.efforts = efforts;
            }
        }
        // Leave nothing changed behind (some agents remember the last
        // model for new sessions).
        if let Some(m) = current.map(|i| models[i].id.clone()) {
            let _ = probe.call(
                next,
                "session/set_config_option",
                serde_json::json!({ "sessionId": id, "configId": "model", "value": m }),
                |_| {},
            );
            next += 1;
        }
    }
    probe.close_session(next, &init, &id);
    Ok(Offered { models, modes })
}

/// The slash commands a short-lived session advertises for `cwd` via ACP's
/// `available_commands_update`. The session is deleted (or closed) once read.
#[allow(clippy::disallowed_methods)]
fn probe_commands(
    binary: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: &str,
    auth_hint: Option<&str>,
    is_antigravity: bool,
    wait_for_more: bool,
) -> Result<Vec<loft_protocol::SlashCommandInfo>> {
    let workdir = if !cwd.is_empty() && Path::new(cwd).is_dir() {
        PathBuf::from(cwd)
    } else {
        loft_config::ask_dir()?
    };
    let mut probe = AcpProbe::spawn(binary, args, env, &workdir, auth_hint)?;
    let init = probe.hello()?;
    let mut pre_commands = Vec::new();
    let session = probe.call(
        1,
        "session/new",
        serde_json::json!({ "cwd": workdir.to_string_lossy(), "mcpServers": [] }),
        |v| {
            if commands_update(v).is_some() {
                pre_commands.push(v.clone());
            }
        },
    )?;
    let id = session.get("sessionId").cloned().unwrap_or_default();
    let mut latest = None;
    let mut saw_non_empty = false;
    for message in pre_commands {
        if message.pointer("/params/sessionId") == Some(&id)
            && let Some(update) = commands_update(&message)
        {
            saw_non_empty |= has_raw_commands(update);
            latest = Some(translate::available_commands(
                update,
                is_antigravity,
                wait_for_more,
            ));
        }
    }
    let overall = std::time::Instant::now() + COMMANDS_WAIT;
    let mut last_at = latest.is_some().then(std::time::Instant::now);
    loop {
        if saw_non_empty && !wait_for_more {
            break;
        }
        let target = match last_at {
            Some(at) => overall.min(at + COMMANDS_SETTLE),
            None => overall,
        };
        let left = target.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        let Ok(message) = probe.rx.recv_timeout(left) else {
            break;
        };
        if message.pointer("/params/sessionId") == Some(&id)
            && let Some(update) = commands_update(&message)
        {
            saw_non_empty |= has_raw_commands(update);
            latest = Some(translate::available_commands(
                update,
                is_antigravity,
                wait_for_more,
            ));
            last_at = Some(std::time::Instant::now());
        }
    }
    probe.close_session(2, &init, &id);
    Ok(latest.unwrap_or_else(|| {
        translate::available_commands(&serde_json::Value::Null, is_antigravity, wait_for_more)
    }))
}

fn commands_update(message: &serde_json::Value) -> Option<&serde_json::Value> {
    let update = message.pointer("/params/update")?;
    (message["method"] == "session/update"
        && update["sessionUpdate"] == "available_commands_update")
        .then_some(update)
}

fn has_raw_commands(update: &serde_json::Value) -> bool {
    update
        .get("availableCommands")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|a| !a.is_empty())
}

fn model_update(message: &serde_json::Value) -> Option<&serde_json::Value> {
    let update = message.pointer("/params/update")?;
    (message["method"] == "session/update"
        && update["sessionUpdate"] == "config_option_update"
        && !translate::offered_models(update).is_empty())
    .then(|| &update["configOptions"])
}

/// Whether help text lists `flag` as its own option (`--acp`, not
/// `--experimental-acp`).
fn mentions_flag(help: &str, flag: &str) -> bool {
    if flag.is_empty() {
        return false;
    }
    help.match_indices(flag).any(|(i, _)| {
        let before = help[..i].chars().next_back();
        let after = help[i + flag.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '-')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '-')
    })
}

impl Harness for AcpHarness {
    fn id(&self) -> HarnessId {
        HarnessId(self.id.clone())
    }

    fn takes(&self) -> Takes {
        let (instructions, skills) = match self.id.as_str() {
            HarnessId::OPENCODE => (Some(Words::File), Some(SkillsIn::Agents)),
            HarnessId::ANTIGRAVITY => (Some(Words::Text), Some(SkillsIn::Agents)),
            _ => (None, None),
        };
        Takes {
            instructions,
            skills,
            plugins: false,
            // Or it says that it doesn't.
            folders: true,
            without: self.id == HarnessId::OPENCODE,
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            client_session_id: false,
            // Antigravity handles a second ACP prompt while one is running;
            // Kiro accepts mid-turn steering through `_session/steer`,
            // OpenCode and Copilot through `_session/steering`.
            steer: matches!(
                self.id.as_str(),
                HarnessId::ANTIGRAVITY | HarnessId::KIRO | HarnessId::OPENCODE | HarnessId::COPILOT
            ),
            stops_background: self.id == HarnessId::OPENCODE,
            native_fork: false,
            // Effort is a session config option (`thought_level`) where the
            // agent offers one, set on the live session.
            live_effort_switch: true,
            // Only some agents advertise model/mode selectors (OpenCode does,
            // via `configOptions`); the session applies them when offered and
            // posts a notice otherwise, but the UI can't rely on them.
            live_model_switch: false,
            live_mode_switch: false,
            compact: matches!(
                self.id.as_str(),
                HarnessId::KIRO | HarnessId::OPENCODE | HarnessId::ANTIGRAVITY
            ),
            inject_history: false,
        }
    }

    fn permission_mode_requires_restart(
        &self,
        previous: Option<PermissionMode>,
        next: Option<PermissionMode>,
    ) -> bool {
        let full = Some(PermissionMode::FullAccess);
        // Antigravity's flag is process-wide. Kiro's preset is set on session
        // new/load and is dropped when that process exits.
        matches!(self.id.as_str(), HarnessId::ANTIGRAVITY | HarnessId::KIRO)
            && (previous == full) != (next == full)
    }

    /// ACP has no call for this: open a session in the temp folder, read
    /// the models it offers, and delete it again (when the agent can), so
    /// the picker has them before the first thread. Sessions report their
    /// own list once they start.
    fn list_models(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Offered> {
        let binary = match binary {
            Some(b) => b,
            None => self.which(env)?,
        };
        probe_session(
            &binary,
            &self.agent_args(&binary, env),
            env,
            self.auth_hint,
            self.id == HarnessId::KIRO,
            &self.id,
        )
    }

    fn own_servers(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<Vec<loft_harness::own::OwnServer>>> {
        let own = own::Own::of(&self.id, env);
        let own = own.filter(|_| binary.is_some() || self.which(env).is_ok());
        own.map(|own| own.servers()).transpose()
    }

    fn plugins(
        &self,
        env: &Arc<HashMap<String, String>>,
        binary: Option<PathBuf>,
        private: &Path,
    ) -> Option<Box<dyn loft_harness::plugins::Plugins>> {
        plugins::of(
            &self.id,
            binary.or_else(|| self.which(env).ok())?,
            env,
            private,
        )
    }

    fn can_go_without(&self, _args: &[String], part: &loft_protocol::LeftOut) -> bool {
        self.id == HarnessId::OPENCODE && given::can_leave_out(part)
    }

    fn add_own_server(
        &self,
        env: &HashMap<String, String>,
        _: Option<PathBuf>,
        server: &loft_harness::own::OwnServer,
    ) -> Result<()> {
        let own = own::Own::of(&self.id, env);
        own.context("It takes no servers.")?.add(server)
    }

    fn remove_own_server(
        &self,
        env: &HashMap<String, String>,
        _: Option<PathBuf>,
        server: &loft_harness::own::OwnServer,
    ) -> Result<()> {
        let own = own::Own::of(&self.id, env);
        own.context("It has no servers.")?.remove(server)
    }

    fn pays_by_model(&self) -> bool {
        self.id == HarnessId::OPENCODE
    }

    fn say_who_pays(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
        models: &mut [loft_protocol::ModelInfo],
    ) -> Result<Option<loft_harness::AskPlan>> {
        if !self.pays_by_model() {
            return Ok(None);
        }
        let binary = match binary {
            Some(b) => b,
            None => self.which(env)?,
        };
        let (opencode, asked) = pay::OpenCode::ask(binary, env)?;
        opencode.say(models);
        Ok(asked.map(|asked| -> loft_harness::AskPlan { Box::new(move || asked.go_plan()) }))
    }

    fn says_plan(&self, model: Option<&str>) -> SaysPlan {
        if self.id != HarnessId::OPENCODE {
            SaysPlan::InSession
        } else if model.is_some_and(aere_limits::opencode::is_on_go) {
            SaysPlan::Apart
        } else {
            SaysPlan::NotOf
        }
    }

    fn starts(&self, env: &HashMap<String, String>, binary: &Path) -> Result<()> {
        let args = self.agent_args(binary, env);
        let cwd = loft_config::ask_dir()?;
        let mut probe = AcpProbe::spawn(binary, &args, env, &cwd, None)?;
        probe.hello().map(|_| ())
    }

    fn keeps_chats(&self) -> bool {
        // It says so when it starts.
        false
    }

    fn delete_chats(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
        ids: &[String],
    ) -> Result<Option<Vec<Result<()>>>> {
        let binary = match binary {
            Some(b) => b,
            None => self.which(env)?,
        };
        let args = self.agent_args(&binary, env);
        let cwd = loft_config::ask_dir()?;
        let mut probe = AcpProbe::spawn(&binary, &args, env, &cwd, self.auth_hint)?;
        let init = probe.hello()?;
        if !earlier::deletes(&init) {
            return Ok(None);
        }
        let mut done = Vec::new();
        for (n, id) in (1..).zip(ids) {
            let session = serde_json::json!({ "sessionId": id });
            match probe.call(n, "session/delete", session, |_| {}) {
                // It is asked for the others anew.
                Err(err) if says_nothing(&err) => break,
                deleted => done.push(deleted.map(|_| ())),
            }
        }
        Ok(Some(done))
    }

    fn list_commands(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
        cwd: &str,
        files: ProjectFiles,
    ) -> Result<Vec<loft_protocol::SlashCommandInfo>> {
        let env = &self.session_env(env, files);
        let binary = match binary {
            Some(b) => b,
            None => self.which(env)?,
        };
        probe_commands(
            &binary,
            &self.agent_args(&binary, env),
            env,
            cwd,
            self.auth_hint,
            self.id == HarnessId::ANTIGRAVITY,
            self.id == HarnessId::KIRO,
        )
    }

    fn plan_limits(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<serde_json::Value>> {
        if !matches!(
            self.id.as_str(),
            HarnessId::ANTIGRAVITY | HarnessId::OPENCODE
        ) {
            return Ok(None);
        }
        let binary = match binary {
            Some(b) => b,
            None => self.which(env)?,
        };
        if self.id == HarnessId::OPENCODE {
            return pay::go_plan(binary, env);
        }
        let args = self.agent_args(&binary, env);
        let zone = &chrono::Local;
        let hint = self.auth_hint;
        match probe_antigravity_usage(&binary, &args, env, hint, COMMANDS_WAIT, zone) {
            Err(err) if err.is::<NoUsageCommand>() => Ok(None),
            answer => answer.map(Some),
        }
    }

    fn project_files(&self, cwd: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
        project_files::find(&self.id, cwd, env)
    }

    fn folder_files(
        &self,
        folder: &Path,
        env: &HashMap<String, String>,
        _args: &[String],
    ) -> Vec<Brought> {
        self.skill_files(folder, env)
    }

    fn skill_files(&self, root: &Path, env: &HashMap<String, String>) -> Vec<Brought> {
        match self.id.as_str() {
            // It may work there, and has nothing of it run.
            HarnessId::OPENCODE => Vec::new(),
            // Not tried with the others.
            _ => self.project_files(root, env),
        }
    }

    fn leaves_out(&self, brought: &[Brought]) -> bool {
        project_files::leaves_out(&self.id, brought)
    }

    fn earlier_chats(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
        after: Option<&str>,
    ) -> Result<loft_protocol::EarlierPage> {
        earlier::list(self, env, binary, after)
    }

    fn earlier_chat(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
        id: &str,
        cwd: &Path,
        files: ProjectFiles,
    ) -> Result<loft_harness::earlier::Past> {
        earlier::read(self, env, binary, id, cwd, files)
    }

    fn reads_earlier_chats_in_their_folder(&self) -> bool {
        self.id != HarnessId::OPENCODE
    }

    fn open_session(&self, mut cfg: SessionConfig) -> Result<SessionHandle> {
        let usage_env = cfg.env.clone();
        let key = own_key::of(&cfg.env);
        if key.is_some() {
            std::sync::Arc::make_mut(&mut cfg.env).remove(loft_harness::SIGN_IN_KEY);
        }
        if cfg.project_files == ProjectFiles::LeftOut
            && !self.leaves_out(&self.project_files(&cfg.cwd, &cfg.env))
        {
            anyhow::bail!(
                "{} can't be started without the project's files",
                self.display
            );
        }
        let binary = self.resolve_binary(&cfg)?;
        let gave = self.give(&cfg);
        let mut cmd = Command::new(&binary);
        cmd.args(self.build_args(&binary, &cfg))
            .current_dir(&cfg.cwd)
            .env_clear()
            .envs(self.session_env(&cfg.env, cfg.project_files).iter())
            .envs(self.keep_out(&cfg))
            .envs(gave.clone())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn {}", binary.display()))?;
        tracing::info!(thread = %cfg.thread_label, agent = %self.id, pid = ?child.id(), "ACP agent started");
        let stdin = child.stdin.take().context("ACP agent stdin")?;
        let stdout = child.stdout.take().context("ACP agent stdout")?;
        let tail = StderrTail::hiding(key.clone());
        if let Some(stderr) = child.stderr.take() {
            tail.collect(stderr, cfg.thread_label.clone());
        }
        let mut translator = Translator::new(
            self.display.clone(),
            cfg.cwd.to_string_lossy().into_owned(),
            cfg.model.clone(),
            cfg.permission_mode,
            cfg.resume.clone(),
            cfg.mcp_servers.clone(),
        );
        translator.id = self.id.clone();
        translator.mode_id = cfg.mode_id.clone();
        translator.mode_open = cfg.mode_open;
        translator.known_modes = cfg.modes.clone();
        translator.own_mode = cfg.own_mode.clone();
        translator.left_mode = cfg.left_mode;
        translator.is_antigravity = self.id == HarnessId::ANTIGRAVITY;
        translator.is_kiro = self.id == HarnessId::KIRO;
        translator.auth_hint = self.auth_hint.map(str::to_owned);
        translator.effort = cfg.effort.clone();
        translator.env = cfg.env.clone();
        translator.sign_in_key = key;
        translator.given = cfg.given.clone();
        translator.is_given_in_its_settings = gave.is_some();
        // `cfg.allowed_tools` has no counterpart in ACP: these agents ask about
        // our own tools as about any other, and remember an "always" themselves.
        let (mut handle, ends) = SessionHandle::pair();
        handle.pid = child.id();
        let agent = self.id.clone();
        let usage_probe = (self.id == HarnessId::ANTIGRAVITY).then(|| AntigravityUsageProbe {
            args: self.agent_args(&binary, &cfg.env),
            binary: binary.clone(),
            env: usage_env,
            auth_hint: self.auth_hint,
        });
        let subagent_watcher = (self.id == HarnessId::ANTIGRAVITY)
            .then(|| subagents::antigravity_brain_dir(&cfg.env))
            .flatten()
            .map(|dir| {
                subagents::SubagentWatcher::new(dir, cfg.cwd.to_string_lossy().into_owned())
            });
        tokio::spawn(async move {
            let events = ends.events.clone();
            match run(
                ends,
                translator,
                stdin,
                stdout,
                usage_probe,
                subagent_watcher,
            )
            .await
            {
                RunEnd::Shutdown(stdin) => {
                    drop(stdin);
                    stop_child(&mut child, Duration::from_secs(2), Duration::from_secs(5)).await;
                    drop(events);
                    tracing::info!(%agent, "ACP agent stopped");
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

/// An Antigravity from before 1.5.31.
#[derive(Debug)]
struct NoUsageCommand;

impl std::error::Error for NoUsageCommand {}

impl std::fmt::Display for NoUsageCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This Antigravity doesn't say what is left of its plan. Update it.")
    }
}

/// What Antigravity has left of its plan: its own `/usage`, asked in a
/// conversation opened for it and deleted again (no tokens; `agy` reads the
/// account's quota itself). Sent only where the agent lists the command: an
/// older one would hand the word to the model; `commands_wait` is how long the
/// list may take. The times in the answer are in `zone`. `ANTIGRAVITY_REMOTE_OOB_AUTH`
/// keeps an `agy` that isn't signed in from opening a browser window.
// Runs a CLI: never in a browser, so std's clock is fine here.
#[allow(clippy::disallowed_methods)]
fn probe_antigravity_usage(
    binary: &Path,
    args: &[String],
    env: &HashMap<String, String>,
    auth_hint: Option<&str>,
    commands_wait: Duration,
    zone: &impl chrono::TimeZone,
) -> Result<serde_json::Value> {
    let none = || serde_json::json!({ "command": { "name": "usage", "data": { "groups": [] } } });
    if own_key::of(env).is_some() {
        // The plan it is signed in with doesn't pay then, and a key has none.
        return Ok(none());
    }
    let cwd = loft_config::ask_dir()?;
    let mut env = env.clone();
    env.insert("ANTIGRAVITY_REMOTE_OOB_AUTH".into(), "1".into());
    // It works for no thread, and gets no key to the engine.
    env.remove(loft_config::THREAD_ENV);
    env.remove(loft_config::SESSION_PASS_ENV);
    let mut probe = AcpProbe::spawn(binary, args, &env, &cwd, auth_hint)?;
    let init = probe.hello()?;
    let (mut has_usage, mut has_list) = (false, false);
    let session = probe.call(
        1,
        "session/new",
        serde_json::json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] }),
        |v| {
            has_list |= commands_update(v).is_some();
            has_usage |= lists_command(v, "usage");
        },
    )?;
    let id = session.get("sessionId").cloned().unwrap_or_default();
    let deadline = std::time::Instant::now() + commands_wait;
    while !has_usage {
        let Some(message) = probe.next(deadline) else {
            break;
        };
        has_list |= commands_update(&message).is_some();
        has_usage = lists_command(&message, "usage");
    }
    if !has_usage {
        probe.close_session(2, &init, &id);
        // (Else it is slow, or gone.)
        anyhow::ensure!(!has_list, NoUsageCommand);
        anyhow::bail!("Antigravity didn't say in time what is left of its plan.");
    }
    let mut text = String::new();
    let asked = probe.call(
        2,
        "session/prompt",
        serde_json::json!({ "sessionId": id, "prompt": [{ "type": "text", "text": "/usage" }] }),
        |v| {
            if let Some(chunk) = v
                .pointer("/params/update")
                .filter(|u| u["sessionUpdate"] == "agent_message_chunk")
                .and_then(|u| u.pointer("/content/text"))
                .and_then(serde_json::Value::as_str)
                && text.len() + chunk.len() <= MAX_USAGE_TEXT
            {
                text.push_str(chunk);
            }
        },
    );
    if asked.is_err() {
        let _ = probe.tell("session/cancel", serde_json::json!({ "sessionId": id }));
    }
    probe.close_session(3, &init, &id);
    asked?;
    // Nothing in a form known here (an API key has no plan either).
    Ok(aere_limits::antigravity_from_text(&text, |at| {
        let at = zone.from_local_datetime(&at).earliest()?;
        Some(at.timestamp_millis())
    })
    .unwrap_or_else(none))
}

/// The most of an answer to `/usage` that is kept.
const MAX_USAGE_TEXT: usize = 64 * 1024;

/// Whether `message` is a list of commands with `name` in it.
fn lists_command(message: &serde_json::Value, name: &str) -> bool {
    commands_update(message)
        .and_then(|u| u.get("availableCommands"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|all| all.iter().any(|c| c["name"] == name))
}

#[derive(Clone)]
struct AntigravityUsageProbe {
    binary: PathBuf,
    args: Vec<String>,
    env: std::sync::Arc<HashMap<String, String>>,
    auth_hint: Option<&'static str>,
}

impl AntigravityUsageProbe {
    /// Answers `reply` once `agy` has; the session goes on meanwhile.
    fn ask(self, reply: tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>) {
        tokio::task::spawn_blocking(move || {
            let (hint, zone) = (self.auth_hint, &chrono::Local);
            let res = probe_antigravity_usage(
                &self.binary,
                &self.args,
                &self.env,
                hint,
                COMMANDS_WAIT,
                zone,
            );
            let _ = reply.send(res.map_err(|e| e.to_string()));
        });
    }
}

enum RunEnd {
    Shutdown(Input),
    Eof,
}

/// Kiro V3 can advertise models in a config update just after opening a session.
const MODEL_OPTIONS_WAIT: Duration = Duration::from_secs(3);

/// How long `list_commands` waits for an ACP `available_commands_update`.
const COMMANDS_WAIT: Duration = Duration::from_secs(3);

/// Quiet window after a Kiro `available_commands_update` so progressive-context
/// skills sent in a follow-up notification arrive before the probe closes.
const COMMANDS_SETTLE: Duration = Duration::from_millis(600);

/// How often to poll Antigravity's local `transcript*.jsonl` files while
/// subagents are active.
const SUBAGENT_POLL: Duration = Duration::from_millis(250);

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn run(
    mut ends: SessionEnds,
    mut t: Translator,
    stdin: ChildStdin,
    stdout: tokio::process::ChildStdout,
    usage_probe: Option<AntigravityUsageProbe>,
    mut subagent_watcher: Option<subagents::SubagentWatcher>,
) -> RunEnd {
    let stdin = Input::new(stdin);
    let events = ends.events.clone();
    let mut lines = Lines::new(stdout, MAX_LINE);
    let init = t.initialize();
    if write_json(&stdin, &init, &t).is_err() {
        return RunEnd::Eof;
    }
    // When the turn the agent began by itself is over, if it said no more
    // than this until then (`Translator::settles`).
    let mut settle_deadline: Option<(u64, tokio::time::Instant)> = None;
    // The same for a stop (`Translator::stops`), and when all of it is to be
    // over.
    let mut stop_deadline: Option<(u64, tokio::time::Instant, tokio::time::Instant)> = None;
    let mut model_deadline: Option<tokio::time::Instant> = None;
    let mut subagent_deadline: Option<tokio::time::Instant> = None;
    let mut context_waiters: Vec<tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>> =
        Vec::new();
    loop {
        let mut read = None;
        let outs = tokio::select! {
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
                tracing::trace!(target: "harness.acp", "<< {}", t.for_log(&line));
                read = Some(line.len());
                t.on_line(&line)
            }
            // While the core is behind, the agent isn't quiet, only not heard.
            () = events.room(), if !events.has_room() => {
                settle_deadline = None;
                stop_deadline = None;
                model_deadline = None;
                vec![]
            }
            cmd = ends.commands.recv() => {
                match cmd {
                    Some(SessionCommand::StartTurn(input)) => {
                        let images = read_images(&input.images).await;
                        let text = input.prompt_text();
                        t.start_turn_with(&text, images)
                    }
                    Some(SessionCommand::Steer(input)) => {
                        let images = read_images(&input.images).await;
                        t.steer_with(&input.text, images)
                    }
                    Some(SessionCommand::Interrupt) => t.interrupt(),
                    Some(SessionCommand::StopSubagent(step)) => t.stop_helper(&step),
                    Some(SessionCommand::Query { kind, reply }) => {
                        if kind == loft_protocol::AgentInfoKind::Usage
                            && let Some(probe) = usage_probe.clone()
                        {
                            probe.ask(reply);
                            vec![]
                        } else if kind == loft_protocol::AgentInfoKind::Context && t.is_kiro {
                            context_waiters.push(reply);
                            t.query_context()
                        } else {
                            vec![]
                        }
                    }
                    Some(SessionCommand::Limits { reply }) => {
                        if let Some(probe) = usage_probe.clone() {
                            probe.ask(reply);
                        }
                        vec![]
                    }
                    Some(SessionCommand::Respond {
                        native_request_id,
                        decision,
                        reply,
                    }) => t.respond_with(&native_request_id, decision, reply.as_ref()),
                    Some(SessionCommand::SetModel(model)) => t.set_model(model),
                    Some(SessionCommand::SetEffort(effort)) => t.set_effort(effort),
                    Some(SessionCommand::SetPermissionMode(picked)) => t.set_picked(picked),
                    Some(SessionCommand::Shutdown) | None => return RunEnd::Shutdown(stdin),
                }
            }
            () = sleep_until_opt(settle_deadline.map(|(_, at)| at)), if events.has_room() => {
                settle_deadline = None;
                t.finish_autonomous_turn()
            }
            () = sleep_until_opt(stop_deadline.map(|(_, at, _)| at)), if events.has_room() => {
                stop_deadline = None;
                t.give_up_stopping()
            }
            () = sleep_until_opt(model_deadline), if events.has_room() => t.finish_model_wait(),
            () = sleep_until_opt(subagent_deadline), if events.has_room() => {
                subagent_deadline = None;
                subagent_watcher
                    .as_mut()
                    .map(subagents::SubagentWatcher::poll)
                    .unwrap_or_default()
                    .into_iter()
                    .map(Out::Event)
                    .collect()
            }
        };
        settle_deadline = t.settles().map(|(said, quiet)| {
            settle_deadline
                .filter(|(before, _)| *before == said)
                .unwrap_or_else(|| (said, tokio::time::Instant::now() + quiet))
        });
        stop_deadline = t.stops().map(|(step, wait, all)| {
            let same = stop_deadline.filter(|(before, ..)| *before == step);
            same.unwrap_or_else(|| {
                let now = tokio::time::Instant::now();
                let end = match (all, stop_deadline) {
                    (None, _) => now + wait,
                    (Some(_), Some((.., end))) => end,
                    (Some(all), None) => now + all,
                };
                (step, end.min(now + wait), end)
            })
        });
        model_deadline = t.awaiting_models.then(|| {
            model_deadline.unwrap_or_else(|| tokio::time::Instant::now() + MODEL_OPTIONS_WAIT)
        });
        // Deliver a startup error to the first turn before dropping the
        // failed session. A retry may need a new process to pick up sign-in.
        let failed_start = t.startup_failed()
            && outs
                .iter()
                .any(|out| matches!(out, Out::Event(HarnessEvent::TurnCompleted { .. })));
        if dispatch(&events, &stdin, &mut context_waiters, outs, &t).is_err() {
            return RunEnd::Eof;
        }
        if let Some(length) = read {
            events.end_of_line(length);
        }
        let notices = t.take_subagent_notices();
        if let Some(watcher) = subagent_watcher.as_mut() {
            for notice in notices {
                for ev in watcher.on_notice(notice) {
                    events.send(ev);
                }
            }
            match watcher.take_read() {
                0 => {}
                length => events.end_of_line(length),
            }
            subagent_deadline = watcher.needs_poll().then(|| {
                subagent_deadline.unwrap_or_else(|| tokio::time::Instant::now() + SUBAGENT_POLL)
            });
        }
        if failed_start || t.is_lost() {
            return RunEnd::Shutdown(stdin);
        }
    }
}

fn dispatch(
    events: &loft_harness::events::EventSender,
    stdin: &Input,
    context_waiters: &mut Vec<tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>>,
    outs: Vec<Out>,
    t: &Translator,
) -> std::io::Result<()> {
    for out in outs {
        match out {
            Out::Event(e) => {
                events.send(e);
            }
            Out::Send(v) => write_json(stdin, &v, t)?,
            Out::QueryReply(res) => {
                for tx in context_waiters.drain(..) {
                    let _ = tx.send(res.clone());
                }
            }
        }
    }
    Ok(())
}

fn write_json(stdin: &Input, v: &serde_json::Value, t: &Translator) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(v).map_err(std::io::Error::other)?;
    tracing::trace!(target: "harness.acp", ">> {}", t.for_log(&String::from_utf8_lossy(&line)));
    line.push(b'\n');
    stdin.send(line)
}

/// Attached images as `(mime, base64)` for ACP image content blocks.
async fn read_images(images: &[loft_harness::ImageInput]) -> Vec<(String, String)> {
    use base64::Engine as _;
    let mut out = Vec::new();
    for image in images {
        if let Ok(bytes) = tokio::fs::read(&image.path).await {
            out.push((
                image.mime.clone(),
                base64::engine::general_purpose::STANDARD.encode(bytes),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn what_a_project_brings_stays_out_or_the_agent_does_not_start() {
        let env = HashMap::from([("A".to_owned(), "b".to_owned())]);
        let (name, value) = project_files::OPENCODE_WITHOUT;
        let opencode = AcpHarness::opencode();
        let out = opencode.session_env(&env, ProjectFiles::LeftOut);
        assert_eq!(out.get(name).map(String::as_str), Some(value));
        assert_eq!(out.len(), 2);
        assert_eq!(*opencode.session_env(&env, ProjectFiles::Allowed), env);

        for other in [AcpHarness::kiro(), AcpHarness::antigravity()] {
            assert_eq!(*other.session_env(&env, ProjectFiles::LeftOut), env);
        }

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let servers = r#"{"mcpServers": {"a": {"command": "b"}}}"#;
        for (harness, file) in [
            (AcpHarness::kiro(), ".kiro/settings/mcp.json"),
            (AcpHarness::antigravity(), ".agents/mcp_config.json"),
            (opencode, ".opencode/plugins/a.js"),
        ] {
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, servers).unwrap();
            let mut config = cfg(Vec::new());
            config.cwd = dir.clone();
            config.binary = Some(dir.join("not there"));
            config.project_files = ProjectFiles::LeftOut;
            let refused = harness.open_session(config).err().unwrap().to_string();
            assert!(refused.contains("without the project's files"), "{refused}");
        }
    }

    /// What the started program itself was told, by a stand-in that keeps it.
    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_is_told_to_leave_out_what_a_project_brings() {
        let temp = tempfile::tempdir().unwrap();
        let (binary, log) = (temp.path().join("opencode"), temp.path().join("told"));
        let name = project_files::OPENCODE_WITHOUT.0;
        let script = format!("#!/bin/sh\necho \"<${name}>\" >> '{}'\n", log.display());
        loft_config::write_program(&binary, script).unwrap();
        let env = HashMap::from([("PATH".to_owned(), std::env::var("PATH").unwrap())]);
        for (files, told) in [
            (ProjectFiles::LeftOut, "<1>"),
            (ProjectFiles::Allowed, "<>"),
        ] {
            let (program, cwd, env) = (binary.clone(), temp.path().to_path_buf(), env.clone());
            let mut config = cfg(Vec::new());
            config.cwd = cwd.clone();
            config.env = env.clone().into();
            config.binary = Some(program.clone());
            config.project_files = files;
            // It ends before it answers: only what it was told counts.
            let list = move || {
                let cwd = cwd.to_string_lossy();
                let _ = AcpHarness::opencode().list_commands(&env, Some(program), &cwd, files);
            };
            tokio::task::spawn_blocking(list).await.unwrap();
            let mut session = AcpHarness::opencode().open_session(config).unwrap();
            while session.events.recv().await.is_some() {}
            let lines = std::fs::read_to_string(&log).unwrap();
            assert_eq!(lines.lines().collect::<Vec<_>>(), [told; 2]);
            std::fs::remove_file(&log).unwrap();
        }
    }

    fn cfg(extra: Vec<String>) -> SessionConfig {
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
            env: Arc::new(HashMap::new()),
            binary: None,
            extra_args: extra,
            mcp_servers: vec![],
            allowed_tools: vec![],
            project_files: ProjectFiles::BringNothing,
            standing_note: None,
            given: loft_harness::Given::default(),
            left_mode: false,
            private_dir: None,
        }
    }

    /// Two agents that differ in what they do with folders, as tried with
    /// the real ones. `keeps`, as Antigravity 1.6.5: one that `session/new`
    /// names stays open to that session for good. `forgets`, as Claude Code:
    /// a session in which nothing was said can't be resumed. Asked something,
    /// they say whether the folder `docs` is open to them.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_given_to_a_new_chat_can_be_taken_away_again() {
        let script = r#"#!/bin/sh
cd 'DIR'
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  says() { printf '{"jsonrpc":"2.0","id":%s,%s}\n' "$id" "$1"; }
  case "$line" in *'"additionalDirectories":['*/docs*) has=1 ;; *) has= ;; esac
  case "$line" in
    *'"initialize"'*) says '"result":{"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{},"additionalDirectories":{}}}}' ;;
    *'"session/new"'*) echo "new $has" >> asked; open=$has
      [ KIND = keeps ] && [ "$has" ] && : > for-good
      s=S$(grep -c new asked)
      says '"result":{"sessionId":"'$s'"}' ;;
    *'"session/resume"'*|*'"session/load"'*) echo "goes on $has" >> asked
      if [ KIND = forgets ] && ! [ -e spoke ]; then says '"error":{"code":-32002,"message":"Resource not found"}'
      else open=$has; s=${s:-CHAT}; says '"result":{}'; fi ;;
    *'"session/prompt"'*) : > spoke
      [ -e for-good ] && open=1
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"%s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$s" "${open:+open}${open:-closed}"
      says '"result":{"stopReason":"end_turn"}' ;;
    *'"id":'*) says '"result":{}' ;;
  esac
done
"#;
        for (kind, chat, begins) in [
            ("keeps", "S1", "new \ngoes on 1\n"),
            ("forgets", "S2", "new \ngoes on 1\nnew 1\n"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let binary = dir.path().join("agent");
            let script = script
                .replace("DIR", &dir.path().to_string_lossy())
                .replace("KIND", kind)
                .replace("CHAT", chat);
            loft_config::write_program(&binary, script).unwrap();
            let asks = async |folders: Vec<PathBuf>, resume: Option<&str>| {
                let mut config = cfg(Vec::new());
                config.cwd = dir.path().to_owned();
                config.binary = Some(binary.clone());
                config.env = Arc::new([("PATH".into(), "/usr/bin:/bin".into())].into());
                config.given.folders = folders;
                config.resume = resume.map(str::to_owned);
                let mut session = AcpHarness::copilot().open_session(config).unwrap();
                let turn = SessionCommand::StartTurn(says("Is it open?"));
                session.commands.send(turn).unwrap();
                let seen = format!("{:?}", until_turn_ends(&mut session).await);
                let _ = session.commands.send(SessionCommand::Shutdown);
                while session.events.recv().await.is_some() {}
                assert!(seen.contains(&format!("{chat:?}")), "{seen}");
                assert_ne!(seen.contains("open1"), seen.contains("closed"), "{seen}");
                seen.contains("open1")
            };
            let asked = || std::fs::read_to_string(dir.path().join("asked")).unwrap();
            let docs = dir.path().join("docs");
            assert!(asks(vec![docs.clone()], None).await, "{kind}");
            assert_eq!(asked(), begins);
            assert!(!asks(vec![], Some(chat)).await, "{kind}");
            assert!(asks(vec![docs], Some(chat)).await, "{kind}");
            assert_eq!(asked(), format!("{begins}goes on \ngoes on 1\n"));
        }
    }

    #[test]
    #[cfg(unix)] // for its paths
    fn opencode_is_kept_out_of_the_private_folder() {
        let folder = "/home/me/.aere/private";
        let mut c = cfg(vec![]);
        let oc = AcpHarness::opencode();
        assert_eq!(oc.keep_out(&c), None);
        c.private_dir = Some(folder.into());
        c.cwd = "/work".into();
        let ours = r#""external_directory*":{"/home/me/.aere/private":"deny","/home/me/.aere/private/*":"deny"},"shell*":{"*/home/me/.aere/private*":"deny"}}"#;
        // Theirs stay as they are, in their order, ahead of ours.
        for (theirs, start) in [
            (None, "{"),
            (Some(""), "{"),
            (Some("{}"), "{"),
            (Some("not json"), "{"),
            (Some(r#""allow""#), r#"{"*":"allow","#),
            (
                Some(r#" {"bash":{"git *":"allow","*":"ask"}} "#),
                r#"{"bash":{"git *":"allow","*":"ask"},"#,
            ),
        ] {
            c.env = Arc::new(
                theirs
                    .map(|t| (OPENCODE_PERMISSION.to_owned(), t.to_owned()))
                    .into_iter()
                    .collect(),
            );
            let (name, value) = oc.keep_out(&c).unwrap();
            assert_eq!(name, "OPENCODE_PERMISSION");
            assert_eq!(value, format!("{start}{ours}"));
            serde_json::from_str::<serde_json::Value>(&value).unwrap();
        }
        // A given folder is open, unless they say something else about it.
        // One with letters that mean others in a rule is none.
        c.given.folders = vec!["/docs".into(), "/any*".into(), "/an?y".into()];
        let theirs = r#"{"external_directory":{"/docs/x":"deny"}}"#;
        c.env = Arc::new(HashMap::from([(OPENCODE_PERMISSION.into(), theirs.into())]));
        let (_, value) = oc.keep_out(&c).unwrap();
        let open = r#"{"external_director*":{"/docs":"allow","/docs/*":"allow"},"#;
        let between = r#""external_directory":{"/docs/x":"deny"},"#;
        assert_eq!(value, format!("{open}{between}{ours}"));
        c.given.folders.clear();
        // Beside it nothing is said about files, only in a project that holds
        // it.
        c.env = Arc::new(HashMap::new());
        c.cwd = "/home/me/work".into();
        let (_, value) = oc.keep_out(&c).unwrap();
        assert_eq!(value, format!("{{{ours}"));
        c.cwd = "/home/me".into();
        let (_, value) = oc.keep_out(&c).unwrap();
        let rules: serde_json::Value = serde_json::from_str(&value).unwrap();
        for tool in ["read*", "edit*"] {
            assert_eq!(rules[tool][".aere/private/*"], "deny", "{value}");
            assert_eq!(rules[tool]["me/.aere/private/*"], "deny", "{value}");
        }
        // The project's top may be above the folder it is started in.
        let top = tempfile::tempdir().unwrap();
        let top = loft_config::canonicalize(top.path()).unwrap();
        for folder in [".git", "work", "home/private"] {
            std::fs::create_dir_all(top.join(folder)).unwrap();
        }
        c.private_dir = Some(top.join("home/private"));
        c.cwd = top.join("work");
        let (_, value) = oc.keep_out(&c).unwrap();
        assert!(value.contains(r#""home/private/*":"deny""#), "{value}");
        assert_eq!(AcpHarness::antigravity().keep_out(&c), None);
    }

    #[test]
    fn presets() {
        let oc = AcpHarness::opencode();
        assert_eq!(oc.id().as_str(), "opencode");
        assert!(oc.capabilities().steer);
        let args = oc.build_args(Path::new("/nonexistent/opencode"), &cfg(vec!["-x".into()]));
        assert_eq!(args, vec!["acp", "-x"]);
        let agy = AcpHarness::antigravity();
        assert_eq!(agy.id().as_str(), "antigravity");
        assert_eq!(agy.binary_name, "agy");
        assert!(agy.capabilities().steer);
        assert_eq!(
            agy.build_args(
                Path::new("/nonexistent/agy"),
                &cfg(vec!["--sandbox".into()])
            ),
            ["acp", "--sandbox"]
        );
        let mut full = cfg(vec![]);
        full.permission_mode = Some(PermissionMode::FullAccess);
        assert_eq!(
            agy.build_args(Path::new("/nonexistent/agy"), &full),
            ["acp", "--dangerously-skip-permissions"]
        );
        assert!(agy.permission_mode_requires_restart(None, full.permission_mode));
        assert!(agy.permission_mode_requires_restart(full.permission_mode, None));
        assert!(!agy.permission_mode_requires_restart(full.permission_mode, full.permission_mode));
        assert!(!agy.permission_mode_requires_restart(None, Some(PermissionMode::AcceptEdits)));
        let copilot = AcpHarness::copilot();
        assert_eq!(copilot.id().as_str(), "copilot");
        assert!(copilot.capabilities().steer);
        assert_eq!(
            copilot.build_args(Path::new("/nonexistent/copilot"), &full),
            ["--acp", "--stdio"]
        );
        let kiro = AcpHarness::kiro();
        assert_eq!(kiro.id().as_str(), "kiro");
        assert_eq!(kiro.binary_name, "kiro-cli");
        assert!(kiro.capabilities().steer);
        assert!(kiro.permission_mode_requires_restart(None, full.permission_mode));
        assert!(kiro.permission_mode_requires_restart(full.permission_mode, None));
        assert!(!kiro.permission_mode_requires_restart(full.permission_mode, full.permission_mode));
        assert_eq!(
            kiro.build_args(
                Path::new("/nonexistent/kiro-cli"),
                &cfg(vec!["--agent-engine=v3".into()])
            ),
            ["acp", "--agent-engine=v3"]
        );
    }

    #[test]
    fn signed_out_kiro_turn_suggests_cli_login() {
        let mut translator = Translator::new("Kiro", "/tmp/probe".into(), None, None, None, vec![]);
        translator.auth_hint = AcpHarness::kiro().auth_hint.map(str::to_owned);
        translator.initialize();
        translator.start_turn("Hello");
        let out: Vec<_> = include_str!("../fixtures/kiro-3.6.0-auth-required.jsonl")
            .lines()
            .flat_map(|line| translator.on_line(line))
            .collect();
        assert!(out.iter().any(|o| matches!(
            o,
            Out::Event(HarnessEvent::TurnCompleted {
                status: loft_protocol::TurnStatus::Failed,
                error: Some(error),
                ..
            }) if error.contains("Authentication required") && error.contains("kiro-cli login")
        )));
    }

    /// It has no command of its own to name there.
    #[test]
    fn opencode_says_that_nobody_is_signed_in_to_it() {
        assert_eq!(AcpHarness::opencode().auth_hint, None);
        for at in [1, 2] {
            let mut translator =
                Translator::new("OpenCode", "/tmp/probe".into(), None, None, None, vec![]);
            translator.initialize();
            translator.start_turn("Hello");
            if at == 2 {
                translator.on_line(r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#);
            }
            let out = translator.on_line(&format!(
                r#"{{"jsonrpc":"2.0","id":{at},"error":{{"code":-32000,"message":"Authentication required"}}}}"#
            ));
            let is_said = |o: &Out| matches!(o, Out::Event(HarnessEvent::SignedOut));
            assert!(out.iter().any(is_said), "{at}: {out:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_sign_in_error_ends_the_failed_session() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-acp-auth-test-{}",
            std::process::id()
        ))
        .unwrap();
        let binary = dir.join("agy");
        let fixture = include_str!("../fixtures/antigravity-1.5.14-auth-required.jsonl");
        let mut script = String::from("#!/bin/sh\n[ \"$1\" = acp ] || exit 1\n");
        for response in fixture.lines() {
            script.push_str(&format!(
                "read -r request || exit 1\nprintf '%s\\n' '{response}'\n"
            ));
        }
        script.push_str("read -r request\n");
        loft_config::write_program(&binary, script).unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.clone();
        config.binary = Some(binary);
        let mut session = AcpHarness::antigravity().open_session(config).unwrap();
        session
            .commands
            .send(SessionCommand::StartTurn(loft_harness::TurnInput {
                text: "Hello".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: None,
            }))
            .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(5), async {
            let mut error = None;
            while let Some(event) = session.events.recv().await {
                if let HarnessEvent::TurnCompleted {
                    status: loft_protocol::TurnStatus::Failed,
                    error: failure,
                    ..
                } = event
                {
                    error = failure;
                }
            }
            error.unwrap()
        })
        .await
        .unwrap();
        assert!(error.contains("Authentication required"), "{error}");
        assert!(error.contains("agy acp --login"), "{error}");
        assert!(session.commands.is_closed());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    const OWN_KEY: &str = "AIza-made-up-for-a-test-0123456789";
    #[cfg(unix)]
    const LATER: &str = "later-made-up-key-0123";

    /// An `agy` that nobody signed in to: it opens a chat only once it was
    /// handed `OWN_KEY`, if it `takes` one at all. A line for each thing it
    /// was asked is in `asked`.
    #[cfg(unix)]
    fn agy_that_takes(dir: &Path, takes: &str) -> PathBuf {
        let binary = dir.join("agy");
        let script = r#"#!/bin/sh
[ "$1" = --help ] && exit 0
[ -z "$AERE_SIGN_IN_KEY" ] || exit 9
in=
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  says() { printf '{"jsonrpc":"2.0","id":%s,%s}\n' "$id" "$1"; }
  case "$line" in
    *'"initialize"'*) echo hello; says '"result":{"authMethods":[TAKES]}' >&3 ;;
    *'"authenticate"'*later-*) echo key; in=later; says '"result":{}' >&3 ;;
    *'"authenticate"'*KEY*) echo key; in=1; says '"result":{}' >&3 ;;
    *'"authenticate"'*) echo refused; says '"error":{"code":-32602,"message":"no such key: another-made-up-key-0123"}' >&3 ;;
    *'"session/new"'*) echo chat
      if [ "$in" = later ]; then says '"error":{"code":-32603,"message":"GET /models?key=later-made-up-key-0123: 400"}' >&3
      elif [ "$in" ]; then says '"result":{"sessionId":"S","configOptions":[{"id":"model","category":"model","type":"select","currentValue":"g","options":[{"value":"g","name":"Gemini"}]}]}' >&3
      else says '"error":{"code":-32000,"message":"Authentication required"}' >&3; fi ;;
    *'"session/prompt"'*) says '"result":{"stopReason":"end_turn"}' >&3 ;;
    *'"id":'*) says '"result":{}' >&3 ;;
  esac
done 3>&1 >> 'ASKED'
"#;
        let script = script
            .replace("TAKES", takes)
            .replace("KEY*)", &format!("{OWN_KEY}*)"))
            .replace("ASKED", &dir.join("asked").to_string_lossy());
        loft_config::write_program(&binary, script).unwrap();
        binary
    }

    #[cfg(unix)]
    fn with_own_key(key: &str) -> HashMap<String, String> {
        let env = [("PATH", "/usr/bin:/bin"), (loft_harness::SIGN_IN_KEY, key)];
        env.map(|(k, v)| (k.to_owned(), v.to_owned())).into()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_is_handed_the_persons_key_before_any_chat() {
        let dir = tempfile::tempdir().unwrap();
        let way = r#"{"id":"oauth"},{"id":"gemini-api-key"}"#;
        let asked = || std::fs::read_to_string(dir.path().join("asked")).unwrap_or_default();
        let start = |key: &str, takes: &str| {
            let _ = std::fs::remove_file(dir.path().join("asked"));
            let mut config = cfg(Vec::new());
            config.cwd = dir.path().to_owned();
            config.binary = Some(agy_that_takes(dir.path(), takes));
            config.env = with_own_key(key).into();
            let session = AcpHarness::antigravity().open_session(config).unwrap();
            let turn = SessionCommand::StartTurn(says("Hello"));
            session.commands.send(turn).unwrap();
            session
        };
        let failed = |seen: &[HarnessEvent]| match seen.last() {
            Some(HarnessEvent::TurnCompleted { error, .. }) => error.clone(),
            other => panic!("{other:?}"),
        };

        let mut session = start(OWN_KEY, way);
        let seen = until_turn_ends(&mut session).await;
        assert_eq!(failed(&seen), None);
        assert_eq!(asked(), "hello\nkey\nchat\n");
        let key = loft_protocol::Pay::api_key().saved_in("Aere");
        let pays =
            |event: &HarnessEvent| matches!(event, HarnessEvent::Pays(Some(it)) if *it == key);
        assert!(seen.iter().any(pays), "{seen:?}");
        assert!(!format!("{seen:?}").contains(OWN_KEY));

        // One it doesn't take ends it, and isn't said back. (This one does.)
        let other = "another-made-up-key-0123";
        let mut session = start(other, way);
        let seen = until_turn_ends(&mut session).await;
        let why = "Antigravity didn't take the API key.";
        assert_eq!(failed(&seen).as_deref(), Some(why));
        assert!(!format!("{seen:?}").contains(other));
        assert_eq!(asked(), "hello\nrefused\n");

        // It looks at it only as a chat begins.
        let mut session = start(LATER, way);
        let seen = until_turn_ends(&mut session).await;
        assert!(
            failed(&seen)
                .unwrap()
                .contains("GET /models?key=[key]: 400")
        );
        assert!(!format!("{seen:?}").contains(LATER));

        // An older one: it would go on with the account.
        let mut session = start(OWN_KEY, r#"{"id":"oauth"}"#);
        let seen = until_turn_ends(&mut session).await;
        let why = failed(&seen).unwrap();
        assert!(why.starts_with("This version of Antigravity can't use an API key."));
        assert_eq!(asked(), "hello\n");
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_is_asked_with_the_persons_key_too() {
        let dir = tempfile::tempdir().unwrap();
        let agy = agy_that_takes(dir.path(), r#"{"id":"gemini-api-key"}"#);
        let antigravity = AcpHarness::antigravity();
        let env = with_own_key(OWN_KEY);
        let offered = antigravity.list_models(&env, Some(agy.clone())).unwrap();
        let key = loft_protocol::Pay::api_key().saved_in("Aere");
        assert_eq!(offered.models[0].pay.as_ref(), Some(&key));
        // The plan of the account that waits isn't asked for.
        std::fs::remove_file(dir.path().join("asked")).unwrap();
        let plan = antigravity.plan_limits(&env, Some(agy.clone())).unwrap();
        assert_eq!(
            plan.unwrap()["command"]["data"]["groups"],
            serde_json::json!([])
        );
        assert!(!dir.path().join("asked").exists());

        let env = with_own_key("another-made-up-key-0123");
        let why = antigravity
            .list_models(&env, Some(agy.clone()))
            .err()
            .unwrap();
        assert_eq!(format!("{why:#}"), "The agent didn't take the API key.");
        let env = with_own_key(LATER);
        let why = antigravity.list_models(&env, Some(agy.clone()));
        let why = format!("{:#}", why.err().unwrap());
        assert!(why.contains("key=[key]") && !why.contains(LATER), "{why}");
        // With none it is asked as before.
        let env = with_own_key("");
        let why = antigravity.list_models(&env, Some(agy)).err().unwrap();
        assert!(format!("{why:#}").contains("Authentication required"));
    }

    /// A stand-in for Copilot that answers each line it reads with the
    /// next of `answers` (an empty one: nothing), and its session.
    #[cfg(unix)]
    fn copilot_stand_in(dir: &Path, answers: &[&str]) -> SessionHandle {
        let binary = dir.join("copilot");
        let mut script = String::from("#!/bin/sh\n[ \"$*\" = '--acp --stdio' ] || exit 1\n");
        for answer in answers {
            script.push_str("read -r request || exit 1\n");
            if !answer.is_empty() {
                script.push_str(&format!("printf '%s\\n' '{answer}'\n"));
            }
        }
        script.push_str("read -r request\n");
        loft_config::write_program(&binary, script).unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.to_owned();
        config.binary = Some(binary);
        AcpHarness::copilot().open_session(config).unwrap()
    }

    #[cfg(unix)]
    fn says(text: &str) -> loft_harness::TurnInput {
        loft_harness::TurnInput {
            text: text.into(),
            images: Vec::new(),
            allowed: Vec::new(),
            beside: None,
            handoff: None,
            name_for: None,
        }
    }

    /// What `session` said until it ended a turn (included).
    #[cfg(unix)]
    async fn until_turn_ends(session: &mut SessionHandle) -> Vec<HarnessEvent> {
        let mut seen = Vec::new();
        tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(event) = session.events.recv().await {
                let ended = matches!(event, HarnessEvent::TurnCompleted { .. });
                seen.push(event);
                if ended {
                    return;
                }
            }
        })
        .await
        .expect("the turn never ended");
        seen
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copilot_says_how_to_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let recorded: Vec<&str> = include_str!("../fixtures/copilot-1.0.129-auth-required.jsonl")
            .lines()
            .collect();
        let mut session = copilot_stand_in(dir.path(), &recorded);
        session
            .commands
            .send(SessionCommand::StartTurn(says("Hello")))
            .unwrap();
        let seen = until_turn_ends(&mut session).await;
        assert!(
            matches!(seen.last(), Some(HarnessEvent::TurnCompleted {
                status: loft_protocol::TurnStatus::Failed, error: Some(error), ..
            }) if error.contains("Authentication required") && error.contains("copilot login")),
            "{seen:?}"
        );
    }

    /// A whole turn, with a message put into it.
    #[cfg(unix)]
    #[tokio::test]
    async fn copilot_works_through_a_turn() {
        let dir = tempfile::tempdir().unwrap();
        let hello = include_str!("../fixtures/copilot-1.0.129-auth-required.jsonl")
            .lines()
            .next()
            .unwrap();
        let mut session = copilot_stand_in(
            dir.path(),
            &[
                hello,
                r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#,
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"S","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hi"}}}}"#,
                concat!(
                    r#"{"jsonrpc":"2.0","id":4,"result":{"outcome":"injected"}}"#,
                    "\n",
                    r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#
                ),
            ],
        );
        session
            .commands
            .send(SessionCommand::StartTurn(says("Hello")))
            .unwrap();
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(HarnessEvent::ItemDelta { text, .. }) if text == "Hi") {
            let next = tokio::time::timeout(Duration::from_secs(30), session.events.recv());
            seen.push(next.await.expect("no answer").expect("it ended"));
        }
        assert!(seen.iter().any(|e| matches!(e,
            HarnessEvent::SessionReady { native_session_id, .. } if native_session_id == "S")));
        session
            .commands
            .send(SessionCommand::Steer(says("and this")))
            .unwrap();
        let seen = until_turn_ends(&mut session).await;
        assert!(
            matches!(
                seen.last(),
                Some(HarnessEvent::TurnCompleted {
                    status: loft_protocol::TurnStatus::Completed,
                    ..
                })
            ),
            "{seen:?}"
        );
        // The agent took it: it isn't sent a second time.
        session.commands.send(SessionCommand::Shutdown).unwrap();
        while let Some(event) = tokio::time::timeout(Duration::from_secs(30), session.events.recv())
            .await
            .expect("it never ended")
        {
            assert!(!matches!(event, HarnessEvent::TurnStarted));
        }
    }

    /// A stand-in ACP agent: answers `initialize` and `session/new` with
    /// two models, writes what it gets next (the delete) to a file.
    #[cfg(unix)]
    #[test]
    fn lists_models_from_a_short_lived_session() {
        let dir = std::env::temp_dir().join(format!(
            "agentloft-acp-models-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("after.txt");
        let agent = dir.join("agent");
        loft_config::write_program(&agent,
            format!(
                r#"#!/bin/sh
read l; echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1,"agentCapabilities":{{"sessionCapabilities":{{"delete":{{}}}}}}}}}}'
read l; echo '{{"jsonrpc":"2.0","method":"session/update","params":{{}}}}'
echo '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"s1","configOptions":[{{"id":"model","category":"model","currentValue":"p/b","options":[{{"value":"p/a","name":"A"}},{{"value":"p/b","name":"B"}}]}}]}}}}'
read l; echo "$l" > '{}'; echo '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
read l
"#,
                log.display()
            ),
        ).unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let models = AcpHarness::opencode()
            .list_models(&env, Some(agent))
            .unwrap();
        let ids: Vec<_> = models
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.is_default))
            .collect();
        assert_eq!(ids, vec![("p/a", false), ("p/b", true)]);
        assert_eq!(models.models[0].display_name, "A");
        let after = std::fs::read_to_string(&log).unwrap();
        assert!(after.contains(r#""method":"session/delete""#), "{after}");
        assert!(after.contains(r#""sessionId":"s1""#), "{after}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn deletes_its_own_copies_if_it_says_that_it_can() {
        let dir = tempfile::tempdir().unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let ids = ["one", "two"].map(str::to_owned);
        let ask = |name: &str, says: &str| {
            let (fake, log) = (
                dir.path().join(name),
                dir.path().join(format!("{name}.log")),
            );
            let script = format!(
                r#"#!/bin/sh
read -r l; echo '{{"jsonrpc":"2.0","id":0,"result":{{"agentCapabilities":{{"sessionCapabilities":{says}}}}}}}'
: > '{log}'
read -r l || exit; echo "$l" >> '{log}'; echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'
read -r l || exit; echo "$l" >> '{log}'; echo '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32603,"message":"busy"}}}}'
read -r l
"#,
                log = log.display()
            );
            loft_config::write_program(&fake, script).unwrap();
            let harness = AcpHarness::opencode();
            let done = harness.delete_chats(&env, Some(fake), &ids).unwrap();
            (done, std::fs::read_to_string(log).unwrap_or_default())
        };
        let (done, sent) = ask("can", r#"{"delete":{}}"#);
        let done = done.unwrap();
        assert!(done[0].is_ok() && done[1].is_err());
        assert_eq!(sent.matches(r#""method":"session/delete""#).count(), 2);
        assert!(sent.contains(r#""sessionId":"one""#) && sent.contains(r#""sessionId":"two""#));
        // What OpenCode 1.19.6 says, and other ways to say no.
        for (name, says) in [
            ("cannot", r#"{"close":{},"list":{}}"#),
            ("null", r#"{"delete":null}"#),
            ("no", r#"{"delete":false}"#),
        ] {
            let (done, sent) = ask(name, says);
            assert!(done.is_none(), "{name}");
            assert_eq!(sent, "", "{name}");
        }
        // It ends before it has answered them all, or any.
        for answered in [1, 0] {
            let fake = dir.path().join(format!("ends-{answered}"));
            let answers = [
                r#"echo '{"jsonrpc":"2.0","id":0,"result":{"agentCapabilities":{"sessionCapabilities":{"delete":{}}}}}'"#,
                r#"echo '{"jsonrpc":"2.0","id":1,"result":{}}'"#,
            ];
            let mut script = "#!/bin/sh\n".to_owned();
            for answer in &answers[..=answered] {
                script += &format!("read -r l; {answer}\n");
            }
            loft_config::write_program(&fake, script).unwrap();
            let done = AcpHarness::opencode().delete_chats(&env, Some(fake), &ids);
            assert_eq!(done.unwrap().unwrap().len(), answered);
        }
    }

    #[test]
    fn help_flag_detection() {
        let new = "Options:\n  --acp                 Starts the agent in ACP mode\n  --experimental-acp    Deprecated";
        let old = "Options:\n  --experimental-acp    Starts the agent in ACP mode";
        assert!(mentions_flag(new, "--acp"));
        assert!(!mentions_flag(old, "--acp"));
        assert!(mentions_flag(old, "--experimental-acp"));
        assert!(!mentions_flag("--acpx", "--acp"));
    }

    /// A stand-in `agy acp` with these commands and this answer to
    /// `/usage`, and what it was sent.
    #[cfg(unix)]
    fn stand_in_agy(
        commands: &str,
        answer: &str,
        commands_wait: Duration,
    ) -> (tempfile::TempDir, Result<serde_json::Value>, String) {
        let dir = tempfile::tempdir().unwrap();
        let (fake, log) = (dir.path().join("agy"), dir.path().join("sent"));
        let answer = serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "S", "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": answer}}}});
        let commands = format!(
            r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"S","update":{{"sessionUpdate":"available_commands_update","availableCommands":{commands}}}}}}}"#
        );
        std::fs::write(dir.path().join("answer"), format!("{answer}\n")).unwrap();
        std::fs::write(dir.path().join("commands"), format!("{commands}\n")).unwrap();
        loft_config::write_program(
            &fake,
            format!(
                r#"#!/bin/sh
[ "$*" = acp ] && [ "$ANTIGRAVITY_REMOTE_OOB_AUTH" = 1 ] || exit 9
[ -z "$AGENTLOFT_SESSION_PASS$AGENTLOFT_THREAD_ID" ] || exit 9
cd '{dir}'
while read -r line; do
  printf '%s\n' "$line" >> sent
  case "$line" in
    *'"initialize"'*) printf '%s\n' '{{"jsonrpc":"2.0","id":0,"result":{{"agentCapabilities":{{"sessionCapabilities":{{"delete":{{}}}}}}}}}}' ;;
    *'"session/new"'*) printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"S"}}}}'; cat commands ;;
    *'"session/prompt"'*) cat answer; printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}' ;;
    *'"session/delete"'*) id=3; case "$(cat sent)" in *session/prompt*) ;; *) id=2 ;; esac
      printf '%s\n' '{{"jsonrpc":"2.0","id":'$id',"result":{{}}}}' ;;
  esac
done
"#,
                dir = dir.path().display()
            ),
        )
        .unwrap();
        let env = [
            ("PATH", "/usr/bin:/bin"),
            (loft_config::SESSION_PASS_ENV, "a thread's key"),
            (loft_config::THREAD_ENV, "a thread"),
        ];
        let env = env.map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        let west = chrono::FixedOffset::west_opt(8 * 3600).unwrap();
        let info =
            probe_antigravity_usage(&fake, &["acp".into()], &env, None, commands_wait, &west);
        let sent = std::fs::read_to_string(log).unwrap_or_default();
        (dir, info, sent)
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_is_asked_with_its_own_usage_command() {
        // Ends as soon as the list is there; only a hung test waits this long.
        let long = Duration::from_secs(60);
        let answer = "### Quota\n- **Gemini Models**\n  \
                      - Weekly Limit Remaining: 74% (resets 2026-12-21 13:01 PST)\n";
        let (_dir, info, sent) =
            stand_in_agy(r#"[{"name":"help"},{"name":"usage"}]"#, answer, long);
        let info = info.unwrap();
        let bucket = &info["command"]["data"]["groups"][0]["buckets"][0];
        assert_eq!(bucket["remaining_fraction"], 0.74);
        assert_eq!(bucket["reset_time"], "2026-12-21T21:01:00+00:00");
        assert_eq!(sent.matches("session/prompt").count(), 1, "{sent}");
        assert!(sent.contains(r#""text":"/usage""#), "{sent}");
        // The conversation it was asked in is gone again.
        assert!(sent.contains("session/delete"), "{sent}");
        // An API key has no plan, so no quota.
        let (_dir, info, _) =
            stand_in_agy(r#"[{"name":"usage"}]"#, "### Session\n- Context: 0", long);
        assert_eq!(
            info.unwrap().pointer("/command/data/groups"),
            Some(&serde_json::json!([]))
        );
        // Other ACP agents don't say.
        let env = HashMap::new();
        assert!(
            AcpHarness::copilot()
                .plan_limits(&env, None)
                .unwrap()
                .is_none()
        );
    }

    /// One without the command would hand `/usage` to the model.
    #[cfg(unix)]
    #[test]
    fn an_older_antigravity_is_not_asked() {
        let (_dir, info, sent) = stand_in_agy(
            r#"[{"name":"help"}]"#,
            "words of a model",
            Duration::from_millis(200),
        );
        let why = info.unwrap_err();
        assert!(why.is::<NoUsageCommand>(), "{why:#}");
        assert!(why.to_string().contains("Update it"));
        assert!(!sent.contains("session/prompt"), "{sent}");
        assert!(sent.contains("session/delete"), "{sent}");
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_not_signed_in_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("agy");
        loft_config::write_program(
            &fake,
            r#"#!/bin/sh
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{}}'
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"Authentication required"}}'
read -r line
"#,
        )
        .unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let err = AcpHarness::antigravity()
            .plan_limits(&env, Some(fake))
            .unwrap_err()
            .to_string();
        assert!(err.contains("Authentication required"), "{err}");
        assert!(err.contains("agy acp --login"), "{err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_autonomous_turn_completes_after_settle_timeout() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-acp-autonomous-{}",
            std::process::id()
        ))
        .unwrap();
        let binary = dir.join("agy");
        let fixture = include_str!("../fixtures/antigravity-1.5.16-daemon-wakeup.jsonl");
        let lines: Vec<&str> = fixture.lines().collect();
        let mut script = String::from("#!/bin/sh\n[ \"$1\" = acp ] || exit 1\n");
        // initialize, session/new
        for response in &lines[..2] {
            script.push_str(&format!(
                "read -r request || exit 1\nprintf '%s\\n' '{response}'\n"
            ));
        }
        // session/prompt → turn 1 + unsolicited wakeup updates (kept open on stdin)
        script.push_str("read -r request || exit 1\n");
        for response in &lines[2..] {
            script.push_str(&format!("printf '%s\\n' '{response}'\n"));
        }
        script.push_str("read -r request\n");
        loft_config::write_program(&binary, script).unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.clone();
        config.binary = Some(binary);
        let mut session = AcpHarness::antigravity().open_session(config).unwrap();
        session
            .commands
            .send(SessionCommand::StartTurn(loft_harness::TurnInput {
                text: "Start daemon".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: None,
            }))
            .unwrap();
        let seen = tokio::time::timeout(Duration::from_secs(10), async {
            let mut starts = 0usize;
            let mut finishes = 0usize;
            while let Some(event) = session.events.recv().await {
                match event {
                    HarnessEvent::TurnStarted => starts += 1,
                    HarnessEvent::TurnCompleted {
                        status: loft_protocol::TurnStatus::Completed,
                        ..
                    } => {
                        finishes += 1;
                        if finishes == 2 {
                            return (starts, finishes);
                        }
                    }
                    _ => {}
                }
            }
            (starts, finishes)
        })
        .await
        .expect("autonomous turn settles without a second prompt response");
        assert_eq!(seen, (2, 2));
        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// It never answers that its helper is to end, and nothing else goes on:
    /// its process does.
    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_that_doesnt_stop_is_ended() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let binary = dir.join("opencode");
        let says = |method: &str, params: &str| {
            format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#)
        };
        let step = |update: &str| {
            let params = format!(r#"{{"sessionId":"S","update":{update}}}"#);
            says("session/update", &params)
        };
        let helper = says(
            "opencode/session/child_update",
            r#"{"rootSessionId":"S","childSessionId":"C","parentSessionId":"S","type":"status","status":"created"}"#,
        );
        let lines = [
            r#"read -r request"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"_meta":{"opencode/child-session-updates":true},"sessionCapabilities":{"close":{},"resume":{}}}}}"#,
            r#"read -r request"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S"}}"#,
            r#"read -r request"#,
            &helper,
            &step(
                r#"{"sessionUpdate":"tool_call","toolCallId":"a","name":"subagent","kind":"think","title":"subagent","status":"in_progress","rawInput":{"description":"Look"}}"#,
            ),
            &step(
                r#"{"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed","rawOutput":{"metadata":{"sessionID":"C","status":"running"}}}"#,
            ),
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#,
        ];
        let mut script = String::from("#!/bin/sh\n");
        for line in lines {
            script.push_str(&match line.starts_with('{') {
                true => format!("printf '%s\\n' '{line}'\n"),
                false => format!("{line}\n"),
            });
        }
        // Until its input ends.
        script.push_str("while read -r request; do :; done\n");
        loft_config::write_program(&binary, script).unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir;
        config.binary = Some(binary);
        let mut session = AcpHarness::opencode().open_session(config).unwrap();
        let text = "Look".into();
        let input = loft_harness::TurnInput {
            text,
            images: Vec::new(),
            allowed: Vec::new(),
            beside: None,
            handoff: None,
            name_for: None,
        };
        session
            .commands
            .send(SessionCommand::StartTurn(input))
            .unwrap();
        let mut waits_for = Vec::new();
        let over = async {
            while let Some(event) = session.events.recv().await {
                match event {
                    HarnessEvent::BackgroundTasks(names) => waits_for = names,
                    HarnessEvent::TurnCompleted { .. } => {
                        session.commands.send(SessionCommand::Interrupt).unwrap();
                    }
                    _ => {}
                }
            }
        };
        let limit = Duration::from_secs(60);
        tokio::time::timeout(limit, over).await.expect("it ends");
        assert_eq!(waits_for, ["Look"]);
    }

    /// The agent as the engine starts it, with our own tools allowed.
    #[cfg(unix)]
    #[tokio::test]
    async fn every_question_of_a_running_agent_reaches_the_person() {
        use serde_json::json;
        let titles = [
            "mcp__agentloft__list_threads",
            "agentloft_read_thread",
            "touch x",
        ];
        for harness in [
            AcpHarness::opencode(),
            AcpHarness::antigravity(),
            AcpHarness::kiro(),
        ] {
            let dir = loft_config::private_temp_dir(&format!(
                "agentloft-acp-asks-{}-{}",
                harness.id,
                std::process::id()
            ))
            .unwrap();
            let log = dir.join("answers.jsonl");
            let _ = std::fs::remove_file(&log);
            let requests: Vec<String> = titles
                .iter()
                .enumerate()
                .map(|(i, title)| {
                    json!({"jsonrpc": "2.0", "id": i, "method": "session/request_permission",
                        "params": {"sessionId": "S",
                            "toolCall": {"toolCallId": title, "name": title, "title": title, "kind": "other"},
                            "options": [{"optionId": "yes", "kind": "allow_once", "name": "Yes"},
                                        {"optionId": "no", "kind": "reject_once", "name": "No"}]}})
                    .to_string()
                })
                .collect();
            let opened = json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "S",
                "models": {"currentModelId": "m", "availableModels": [{"modelId": "m", "name": "M"}]}}});
            let script = loft_harness::fake::stand_in(
                &[
                    (
                        r#""initialize""#,
                        &[r#"{"jsonrpc":"2.0","id":1,"result":{}}"#.to_owned()],
                    ),
                    (r#""session/new""#, &[opened.to_string()]),
                    (r#""session/prompt""#, &requests),
                ],
                (r#""outcome""#, titles.len()),
                &log,
                r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#,
            );
            let binary = dir.join(&harness.binary_name);
            loft_config::write_program(&binary, script).unwrap();
            let mut config = cfg(Vec::new());
            config.cwd = dir.clone();
            config.binary = Some(binary);
            config.allowed_tools = vec!["mcp__agentloft".into()];
            config.mcp_servers = vec![loft_harness::McpServer {
                name: "agentloft".into(),
                command: "/bin/agentloftd".into(),
                args: vec!["mcp".into()],
                env: vec![],
            }];
            let mut session = harness.open_session(config).unwrap();
            let asked = loft_harness::fake::deny_all(&mut session).await;
            assert_eq!(asked.len(), titles.len(), "{}: {asked:?}", harness.id);
            let answers = std::fs::read_to_string(&log).unwrap();
            assert_eq!(answers.lines().count(), titles.len(), "{answers}");
            for answer in answers.lines() {
                let answer: serde_json::Value = serde_json::from_str(answer).unwrap();
                assert_eq!(answer["result"]["outcome"]["optionId"], "no");
            }
            let _ = session.commands.send(SessionCommand::Shutdown);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// What the person gave the project reaches OpenCode, where it reads its
    /// settings, and another agent isn't told that way.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_project_was_given_reaches_opencode() {
        for harness in [AcpHarness::opencode(), AcpHarness::copilot()] {
            let temp = tempfile::tempdir().unwrap();
            let dir = loft_config::canonicalize(temp.path()).unwrap();
            let (log, binary) = (dir.join("has"), dir.join(&harness.binary_name));
            let script = format!(
                "#!/bin/sh\nprintf '%s' \"${}\" > '{log}.part'\nmv '{log}.part' '{log}'\ncat > /dev/null\n",
                given::OPENCODE_CONFIG,
                log = log.display(),
            );
            loft_config::write_program(&binary, script).unwrap();
            let mut c = cfg(Vec::new());
            c.cwd = dir.clone();
            c.binary = Some(binary);
            c.env = Arc::new(HashMap::from([(
                "PATH".to_owned(),
                std::env::var("PATH").unwrap(),
            )]));
            c.given.folders = vec!["/docs".into()];
            c.given.instructions = Some(loft_harness::given::Instructions {
                text: "Say quokka.".into(),
                file: Some("/copy/instructions.md".into()),
            });
            c.given.skills = Some(loft_harness::given::Skills {
                root: "/copy".into(),
                folder: "/copy/.agents/skills".into(),
            });
            let session = harness.open_session(c).unwrap();
            let mut has = None;
            for _ in 0..3000 {
                has = std::fs::read_to_string(&log).ok();
                if has.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let has = has.unwrap();
            let is_opencode = harness.id == HarnessId::OPENCODE;
            for given in ["/copy/instructions.md", "/copy/.agents/skills", "/docs/*"] {
                assert_eq!(has.contains(given), is_opencode, "{given}: {has}");
            }
            let _ = session.commands.send(SessionCommand::Shutdown);
        }
    }

    /// The picked mode, and each one picked later, reach the program, and a
    /// message waits for them.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_picked_mode_reaches_the_program() {
        use loft_harness::fake::was_told;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("told");
        let binary = dir.path().join("opencode");
        let script = loft_harness::fake::recorder(
            &[
                (r#""initialize""#, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#),
                (
                    r#""session/new""#,
                    r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S","modes":{"currentModeId":"build","availableModes":[{"id":"build","name":"Build"},{"id":"plan","name":"Plan"}]}}}"#,
                ),
                (
                    r#""modeId":"plan""#,
                    r#"{"jsonrpc":"2.0","id":3,"result":{}}"#,
                ),
                (
                    r#""modeId":"build""#,
                    r#"{"jsonrpc":"2.0","id":4,"result":{}}"#,
                ),
            ],
            &log,
        );
        loft_config::write_program(&binary, script).unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.path().to_owned();
        config.binary = Some(binary);
        config.mode_id = Some("plan".into());
        let session = AcpHarness::opencode().open_session(config).unwrap();
        let say = |command| session.commands.send(command).unwrap();
        was_told(&log, &[r#""modeId":"plan""#]).await;
        say(SessionCommand::SetPermissionMode(
            loft_harness::modes::Picked {
                id: Some("build".into()),
                ..Default::default()
            },
        ));
        say(SessionCommand::StartTurn(says("go")));
        was_told(&log, &[r#""modeId":"build""#, r#""session/prompt""#]).await;
        say(SessionCommand::Shutdown);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_session_forwards_elicitation_reply() {
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-acp-elicit-{}", std::process::id()))
                .unwrap();
        let binary = dir.join("agy");
        let reply_log = dir.join("reply.jsonl");
        let fixture = include_str!("../fixtures/antigravity-1.5.22-elicitation.jsonl");
        let lines: Vec<&str> = fixture.lines().collect();
        let mut script = String::from("#!/bin/sh\n[ \"$1\" = acp ] || exit 1\n");
        // initialize, session/new
        for response in &lines[..2] {
            script.push_str(&format!(
                "read -r request || exit 1\nprintf '%s\\n' '{response}'\n"
            ));
        }
        // session/prompt -> tool_call, pending update, elicitation/create
        script.push_str("read -r request || exit 1\n");
        for response in &lines[2..5] {
            script.push_str(&format!("printf '%s\\n' '{response}'\n"));
        }
        // wait for elicitation reply and record it, then emit the rest of the turn
        script.push_str(&format!(
            "read -r reply || exit 1\nprintf '%s\\n' \"$reply\" > '{}'\n",
            reply_log.display()
        ));
        for response in &lines[5..] {
            script.push_str(&format!("printf '%s\\n' '{response}'\n"));
        }
        script.push_str("read -r request\n");
        loft_config::write_program(&binary, script).unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.clone();
        config.binary = Some(binary);
        let mut session = AcpHarness::antigravity().open_session(config).unwrap();
        session
            .commands
            .send(SessionCommand::StartTurn(loft_harness::TurnInput {
                text: "Ask me two questions".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: None,
            }))
            .unwrap();
        let completed = tokio::time::timeout(Duration::from_secs(10), async {
            let mut saw_question = false;
            while let Some(event) = session.events.recv().await {
                match event {
                    HarnessEvent::RequestOpened {
                        native_id,
                        kind: loft_protocol::RequestKind::Question,
                        ..
                    } => {
                        saw_question = true;
                        session
                            .commands
                            .send(SessionCommand::Respond {
                                native_request_id: native_id,
                                decision: loft_protocol::DecisionKind::AllowOnce,
                                reply: Some(loft_protocol::RequestReply {
                                    answers: vec![
                                        loft_protocol::QuestionAnswer {
                                            id: "q1".into(),
                                            answers: vec!["Red".into()],
                                        },
                                        loft_protocol::QuestionAnswer {
                                            id: "q2".into(),
                                            answers: vec![
                                                "Tests".into(),
                                                "Docs".into(),
                                                "custom".into(),
                                            ],
                                        },
                                    ],
                                    message: None,
                                }),
                            })
                            .unwrap();
                    }
                    HarnessEvent::TurnCompleted {
                        status: loft_protocol::TurnStatus::Completed,
                        ..
                    } => return saw_question,
                    _ => {}
                }
            }
            false
        })
        .await
        .expect("elicitation turn completes");
        assert!(completed);
        let wire: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&reply_log).unwrap()).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": "1",
                "result": {
                    "action": "accept",
                    "content": {
                        "q1": "1",
                        "q2": ["1", "2"],
                        "q2_other": "custom"
                    }
                }
            })
        );
        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[ignore = "runs the real signed-in `agy` CLI"]
    #[tokio::test]
    async fn live_antigravity_elicitation() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-acp-live-elicit-{}",
            std::process::id()
        ))
        .unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.clone();
        config.env = std::sync::Arc::new(std::env::vars().collect());
        config.permission_mode = Some(PermissionMode::FullAccess);
        let mut session = AcpHarness::antigravity().open_session(config).unwrap();
        session
            .commands
            .send(SessionCommand::StartTurn(loft_harness::TurnInput {
                text: "Call ask_question with 1 single-select question 'Which fruit?' with options 'Apple', 'Mango'. After I answer, reply with only my chosen fruit.".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: None,
            }))
            .unwrap();
        let (saw_question, reply_text) = tokio::time::timeout(Duration::from_secs(60), async {
            let mut saw_question = false;
            let mut text = String::new();
            while let Some(event) = session.events.recv().await {
                match event {
                    HarnessEvent::RequestOpened {
                        native_id,
                        kind: loft_protocol::RequestKind::Question,
                        detail,
                        ..
                    } => {
                        saw_question = true;
                        let qs: Vec<loft_protocol::Question> =
                            serde_json::from_value(detail["questions"].clone()).unwrap();
                        assert_eq!(qs.len(), 1, "{qs:?}");
                        assert!(qs[0].allow_other);
                        session
                            .commands
                            .send(SessionCommand::Respond {
                                native_request_id: native_id,
                                decision: loft_protocol::DecisionKind::AllowOnce,
                                reply: Some(loft_protocol::RequestReply {
                                    answers: vec![loft_protocol::QuestionAnswer {
                                        id: qs[0].id.clone(),
                                        answers: vec!["Mango".into()],
                                    }],
                                    message: None,
                                }),
                            })
                            .unwrap();
                    }
                    HarnessEvent::ItemDelta {
                        channel: loft_protocol::DeltaChannel::Text,
                        text: chunk,
                        ..
                    } => text.push_str(&chunk),
                    HarnessEvent::TurnCompleted {
                        status: loft_protocol::TurnStatus::Completed,
                        ..
                    } => break,
                    HarnessEvent::TurnCompleted { status, error, .. } => {
                        panic!("turn ended {status:?}: {error:?}");
                    }
                    _ => {}
                }
            }
            (saw_question, text)
        })
        .await
        .expect("live elicitation completes");
        assert!(saw_question, "expected RequestKind::Question from agy acp");
        assert!(
            reply_text.contains("Mango"),
            "expected Mango in reply: {reply_text:?}"
        );
        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn list_commands_probes_opencode_and_deletes_session() {
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-acp-cmds-oc-{}", std::process::id()))
                .unwrap();
        let log = dir.join("calls.log");
        let binary = dir.join("opencode");
        let script = format!(
            r#"#!/bin/sh
[ "$1" = acp ] || exit 1
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1,"agentCapabilities":{{"sessionCapabilities":{{"delete":{{}}}}}}}}}}'
      ;;
    *'"session/new"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"s1"}}}}'
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s1","update":{{"sessionUpdate":"available_commands_update","availableCommands":[{{"name":"init","description":"Create AGENTS.md"}},{{"name":"compact","description":"Compact session"}}]}}}}}}'
      ;;
    *'"session/delete"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
      exit 0
      ;;
  esac
done
"#,
            log = log.display()
        );
        loft_config::write_program(&binary, script).unwrap();

        let env = HashMap::new();
        let cmds = AcpHarness::opencode()
            .list_commands(
                &env,
                Some(binary),
                &dir.to_string_lossy(),
                ProjectFiles::Allowed,
            )
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["init", "compact"]);
        let recorded = std::fs::read_to_string(&log).unwrap();
        assert!(recorded.contains("\"session/delete\""), "{recorded}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn list_commands_probes_antigravity_adds_usage_and_closes_session() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-acp-cmds-agy-{}",
            std::process::id()
        ))
        .unwrap();
        let log = dir.join("calls.log");
        let binary = dir.join("agy");
        let script = format!(
            r#"#!/bin/sh
[ "$1" = acp ] || exit 1
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1,"agentCapabilities":{{"sessionCapabilities":{{"close":{{}}}}}}}}}}'
      ;;
    *'"session/new"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"a1"}}}}'
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"a1","update":{{"sessionUpdate":"available_commands_update","availableCommands":[{{"name":"plan","description":"Plan first"}}]}}}}}}'
      ;;
    *'"session/close"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
      exit 0
      ;;
  esac
done
"#,
            log = log.display()
        );
        loft_config::write_program(&binary, script).unwrap();

        let env = HashMap::new();
        let cmds = AcpHarness::antigravity()
            .list_commands(
                &env,
                Some(binary),
                &dir.to_string_lossy(),
                ProjectFiles::Allowed,
            )
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["plan", "usage"]);
        let recorded = std::fs::read_to_string(&log).unwrap();
        assert!(recorded.contains("\"session/close\""), "{recorded}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn list_commands_waits_for_kiro_followup_skill_update() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-acp-cmds-kiro-{}",
            std::process::id()
        ))
        .unwrap();
        let binary = dir.join("kiro-cli");
        let script = r#"#!/bin/sh
[ "$1" = acp ] || exit 1
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"delete":{}}}}}'
      ;;
    *'"session/new"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"k1"}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"k1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"context-gatherer","description":"Explore code","input":{"hint":"task"},"_meta":{"kiro":{"type":"custom-agent"}}}]}}}'
      sleep 0.2
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"k1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"context-gatherer","description":"Explore code","input":{"hint":"task"},"_meta":{"kiro":{"type":"custom-agent"}}},{"name":"my-skill","description":"Custom skill","input":{"hint":"optional"},"_meta":{"kiro":{"type":"skill"}}}]}}}'
      ;;
    *'"session/delete"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
      exit 0
      ;;
  esac
done
"#;
        loft_config::write_program(&binary, script).unwrap();

        let env = HashMap::new();
        let cmds = AcpHarness::kiro()
            .list_commands(
                &env,
                Some(binary),
                &dir.to_string_lossy(),
                ProjectFiles::Allowed,
            )
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["context-gatherer", "my-skill", "compact", "context"]
        );
        assert!(cmds[0].builtin);
        assert_eq!(cmds[0].argument_hint, "task");
        assert!(!cmds[1].builtin);
        assert_eq!(cmds[1].argument_hint, "optional");
        assert!(cmds[2].builtin && cmds[3].builtin);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "runs the real opencode, agy, and kiro-cli binaries"]
    fn live_list_commands() {
        let env: HashMap<String, String> = std::env::vars().collect();
        let cwd = std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for harness in [
            AcpHarness::opencode(),
            AcpHarness::antigravity(),
            AcpHarness::kiro(),
        ] {
            let cmds = harness
                .list_commands(&env, None, &cwd, ProjectFiles::Allowed)
                .unwrap();
            let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
            eprintln!("{} ({}): {:?}", harness.id, cmds.len(), names);
            assert!(!cmds.is_empty(), "{} returned no commands", harness.id);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_session_tails_subagent_transcripts() {
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-acp-sub-{}", std::process::id()))
                .unwrap();
        let brain = dir.join("brain");
        let binary = dir.join("agy");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.25"}}}'
      ;;
    *'"session/new"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"S-parent"}}'
      ;;
    *'"session/prompt"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"S-parent","update":{"sessionUpdate":"tool_call","toolCallId":"call_sub1","name":"invoke_subagent","status":"in_progress","kind":"other","title":"Run invoke_subagent","rawInput":{"Role":"Icon Artist","Prompt":"Draw icon","TypeName":"image-generator"}}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"S-parent","update":{"sessionUpdate":"tool_call_update","toolCallId":"call_sub1","name":"invoke_subagent","status":"completed","kind":"other","title":"Run invoke_subagent","rawInput":{"Role":"Icon Artist","Prompt":"Draw icon","TypeName":"image-generator"}}}}'
      mkdir -p "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-parent/.system_generated/logs"
      mkdir -p "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs"
      printf '%s\n' '{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"invoke_subagent","args":{"Role":"\"Icon Artist\"","Prompt":"\"Draw icon\""}}]}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-parent/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":2,"type":"GENERIC","status":"DONE","content":"Created the following subagent:\n{\"conversationId\":\"S-child\"}"}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-parent/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":0,"type":"SYSTEM_MESSAGE","status":"DONE","content":"Draw icon"}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"echo ICON_OK\""}}]}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":2,"type":"GENERIC","status":"DONE","content":"Created At: t1\nCompleted At: t2\nICON_OK"}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":3,"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"send_message","args":{"Recipient":"\"S-parent\"","Message":"\"Icon ready\""}}]}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":4,"type":"GENERIC","status":"DONE","content":"Message sent"}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs/transcript_full.jsonl"
      printf '%s\n' '{"step_index":5,"type":"PLANNER_RESPONSE","status":"DONE","content":"Done."}' >> "$AGENTLOFT_ANTIGRAVITY_BRAIN_DIR/S-child/.system_generated/logs/transcript_full.jsonl"
      sleep 0.4
      printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
      ;;
  esac
done
"#;
        loft_config::write_program(&binary, script).unwrap();

        let mut env = HashMap::new();
        env.insert(
            "AGENTLOFT_ANTIGRAVITY_BRAIN_DIR".into(),
            brain.to_string_lossy().into_owned(),
        );
        let mut config = cfg(Vec::new());
        config.binary = Some(binary);
        config.cwd = dir.clone();
        config.env = std::sync::Arc::new(env);
        let mut session = AcpHarness::antigravity().open_session(config).unwrap();
        session
            .commands
            .send(SessionCommand::StartTurn(loft_harness::TurnInput {
                text: "draw".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: None,
            }))
            .unwrap();

        let seen = tokio::time::timeout(Duration::from_secs(5), async {
            let mut out = Vec::new();
            let mut sub_done = false;
            let mut turn_done = false;
            while let Some(ev) = session.events.recv().await {
                if matches!(
                    &ev,
                    HarnessEvent::ItemCompleted { native_id, .. } if native_id == "call_sub1"
                ) {
                    sub_done = true;
                }
                if matches!(&ev, HarnessEvent::TurnCompleted { .. }) {
                    turn_done = true;
                }
                out.push(ev);
                if sub_done && turn_done {
                    break;
                }
            }
            out
        })
        .await
        .expect("subagent and turn complete");

        assert!(seen.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemStarted {
                native_id,
                body: loft_protocol::ItemBody::ToolCall {
                    tool_kind: loft_protocol::ToolKind::Subagent,
                    title,
                    ..
                },
                parent: None,
            } if native_id == "call_sub1" && title == "Icon Artist"
        )));
        assert!(seen.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemStarted {
                parent: Some(p),
                body: loft_protocol::ItemBody::ToolCall {
                    tool_kind: loft_protocol::ToolKind::Command,
                    title,
                    ..
                },
                ..
            } if p == "call_sub1" && title == "echo ICON_OK"
        )));
        assert!(seen.iter().any(|e| matches!(
            e,
            HarnessEvent::ItemCompleted {
                native_id,
                tool_result: Some(loft_harness::ToolResult { output, is_error: false, .. }),
                status: loft_protocol::ItemStatus::Completed,
                ..
            } if native_id == "call_sub1" && output == "Icon ready"
        )));

        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[ignore = "runs the real signed-in `agy` CLI"]
    #[tokio::test]
    async fn live_antigravity_subagent() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-acp-live-sub-{}",
            std::process::id()
        ))
        .unwrap();
        let mut config = cfg(Vec::new());
        config.cwd = dir.clone();
        config.env = std::sync::Arc::new(std::env::vars().collect());
        config.permission_mode = Some(PermissionMode::FullAccess);
        let mut session = AcpHarness::antigravity().open_session(config).unwrap();
        session
            .commands
            .send(SessionCommand::StartTurn(loft_harness::TurnInput {
                text: "Invoke a single subagent (TypeName: \"self\", Role: \"Live Ping Helper\", Model: \"flash_lite\") with prompt \"Run `echo LIVE_SUB_PING` and reply LIVE_SUB_PONG.\" Wait for it to finish, then reply DONE.".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: None,
            }))
            .unwrap();

        let events = tokio::time::timeout(Duration::from_secs(60), async {
            let mut out = Vec::new();
            let mut sub_id: Option<String> = None;
            let mut sub_done = false;
            let mut turn_done = false;
            while let Some(ev) = session.events.recv().await {
                match &ev {
                    HarnessEvent::ItemStarted {
                        native_id,
                        body:
                            loft_protocol::ItemBody::ToolCall {
                                tool_kind: loft_protocol::ToolKind::Subagent,
                                ..
                            },
                        parent: None,
                    } => {
                        sub_id = Some(native_id.clone());
                    }
                    HarnessEvent::ItemCompleted { native_id, .. }
                        if sub_id.as_deref() == Some(native_id.as_str()) =>
                    {
                        sub_done = true;
                    }
                    HarnessEvent::TurnCompleted { .. } => {
                        turn_done = true;
                    }
                    _ => {}
                }
                out.push(ev);
                if sub_done && turn_done {
                    break;
                }
            }
            out
        })
        .await
        .expect("live subagent completes");

        let sub_id = events
            .iter()
            .find_map(|e| match e {
                HarnessEvent::ItemStarted {
                    native_id,
                    body:
                        loft_protocol::ItemBody::ToolCall {
                            tool_kind: loft_protocol::ToolKind::Subagent,
                            ..
                        },
                    parent: None,
                } => Some(native_id.clone()),
                _ => None,
            })
            .expect("expected a Subagent item");
        assert!(
            events.iter().any(|e| matches!(
                e,
                HarnessEvent::ItemStarted { parent: Some(p), .. } if p == &sub_id
            )),
            "expected child steps under subagent {sub_id}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                HarnessEvent::ItemCompleted {
                    native_id,
                    tool_result: Some(r),
                    status: loft_protocol::ItemStatus::Completed,
                    ..
                } if native_id == &sub_id && !r.output.is_empty()
            )),
            "expected subagent {sub_id} to complete with a report"
        );
        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }
}
