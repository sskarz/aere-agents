// Changed for Aere Agents.
//! Claude Code harness (ADR-0003): one `claude -p` process per active thread,
//! speaking stream-json with the bidirectional control protocol.

mod earlier;
mod own;
mod pay;
mod plugins;
mod project_files;
pub mod translate;

use anyhow::{Context as _, Result};
use loft_harness::events::Input;
use loft_harness::given::{SkillsIn, Words};
use loft_harness::process::{
    Asked, Lines, MAX_LINE, StderrTail, answers, configure_group, stop_child,
};
use loft_harness::{
    Brought, Capabilities, Harness, HarnessEvent, Offered, ProjectFiles, SessionCommand,
    SessionConfig, SessionEnds, SessionHandle, Takes,
};
use loft_protocol::{HarnessId, PermissionMode};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{ChildStdin, Command};
use translate::{Out, Translator, start_mode};

/// Environment variables that make a nested `claude` think it runs inside
/// another Claude Code session.
const SCRUBBED_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
];

#[derive(Debug, Default, Clone)]
pub struct ClaudeHarness;

impl Harness for ClaudeHarness {
    fn id(&self) -> HarnessId {
        HarnessId::claude()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            client_session_id: true,
            steer: true,
            stops_background: false,
            live_model_switch: true,
            live_mode_switch: true,
            // `apply_flag_settings` can't express `max`; restart instead.
            live_effort_switch: false,
            native_fork: true,
            compact: true,
            inject_history: false,
        }
    }

    fn takes(&self) -> Takes {
        Takes {
            instructions: Some(Words::Text),
            skills: Some(SkillsIn::Claude),
            plugins: true,
            folders: true,
            without: true,
        }
    }

    /// Claude Code takes every mode while it runs, but for two. Full access
    /// (`bypassPermissions`) is refused unless it was started with it, or
    /// with a flag that offers it to every session. And "its own default"
    /// is whatever the user's settings say, which only a start reads.
    fn permission_mode_requires_restart(
        &self,
        previous: Option<PermissionMode>,
        next: Option<PermissionMode>,
    ) -> bool {
        previous != next && matches!(next, None | Some(PermissionMode::FullAccess))
    }

    fn list_models(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Offered> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("claude", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context(NOT_HERE)?,
        };
        // Two programs that know nothing of each other: at the same time.
        std::thread::scope(|s| {
            let modes = s.spawn(|| probe_modes(&binary, env, Duration::from_secs(15)));
            let models = probe_models(&binary, env)?;
            let modes = modes.join().ok().and_then(|modes| {
                modes
                    .inspect_err(|e| tracing::warn!("claude's modes: {e:#}"))
                    .ok()
            });
            Ok(Offered {
                models,
                modes: modes.unwrap_or_default(),
            })
        })
    }

    fn marketplaces(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<serde_json::Value>> {
        /// Two thousand plugins are 1 MB.
        const MOST: u64 = 20 << 20;
        let path = env.get("PATH").map(String::as_str).unwrap_or("");
        let Some(binary) = binary.or_else(|| loft_config::which("claude", path)) else {
            return Ok(None);
        };
        let says = |args: &[&str]| -> Result<serde_json::Value> {
            let said = said_by(&binary, env, args, MOST, Duration::from_secs(60))?;
            Ok(serde_json::from_slice(&said)?)
        };
        let (said, known) = std::thread::scope(|scope| {
            let known = scope.spawn(|| says(&["plugin", "marketplace", "list", "--json"]));
            let said = says(&["plugin", "list", "--available", "--json"]);
            (said, known.join())
        });
        let mut said = said?;
        // (Without it, only plugins that say their whole address are listed.)
        if let (Some(said), Ok(Ok(known))) = (said.as_object_mut(), known) {
            said.insert("marketplaces".into(), known);
        }
        Ok(Some(said))
    }

    fn own_servers(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<Vec<loft_harness::own::OwnServer>>> {
        match binary.or_else(|| in_path(env)) {
            Some(_) => own::servers(env).map(Some),
            None => Ok(None),
        }
    }

    fn plugins(
        &self,
        env: &std::sync::Arc<std::collections::HashMap<String, String>>,
        binary: Option<PathBuf>,
        _private: &std::path::Path,
    ) -> Option<Box<dyn loft_harness::plugins::Plugins>> {
        let own = plugins::ClaudePlugins::of(binary.or_else(|| in_path(env))?, env)?;
        Some(Box::new(own))
    }

    fn can_go_without(&self, args: &[String], part: &loft_protocol::LeftOut) -> bool {
        own::can_leave_out(args, part)
    }

    fn add_own_server(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        server: &loft_harness::own::OwnServer,
    ) -> Result<()> {
        let binary = binary.or_else(|| in_path(env));
        own::add(&binary.context(NOT_HERE)?, env, server)
    }

    fn remove_own_server(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        server: &loft_harness::own::OwnServer,
    ) -> Result<()> {
        let binary = binary.or_else(|| in_path(env));
        own::remove(&binary.context(NOT_HERE)?, env, server)
    }

    fn starts(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: &std::path::Path,
    ) -> Result<()> {
        probe_initialize(binary, env, &loft_config::ask_dir()?, &[]).map(|_| ())
    }

    fn list_commands(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
        cwd: &str,
        files: ProjectFiles,
    ) -> Result<Vec<loft_protocol::SlashCommandInfo>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("claude", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context(NOT_HERE)?,
        };
        let cwd = std::path::Path::new(cwd);
        let extra: &[&str] = match files {
            ProjectFiles::LeftOut => project_files::left_out_of_a_list(cwd, env),
            _ => &[],
        };
        let v = probe_initialize(&binary, env, cwd, extra)?;
        Ok(translate::commands(&v))
    }

    fn plan_limits(
        &self,
        env: &std::collections::HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> Result<Option<serde_json::Value>> {
        let binary = match binary {
            Some(b) => b,
            None => loft_config::which("claude", env.get("PATH").map(String::as_str).unwrap_or(""))
                .context(NOT_HERE)?,
        };
        probe_plan_limits(&binary, env).map(Some)
    }

    fn project_files(
        &self,
        cwd: &std::path::Path,
        env: &std::collections::HashMap<String, String>,
    ) -> Vec<Brought> {
        project_files::find(cwd, env)
    }

    fn folder_files(
        &self,
        folder: &std::path::Path,
        env: &std::collections::HashMap<String, String>,
        args: &[String],
    ) -> Vec<Brought> {
        match has_own_settings(args) {
            true => project_files::of_a_folder(folder, env),
            // It may work there, and takes nothing from it.
            false => Vec::new(),
        }
    }

    fn skill_files(
        &self,
        root: &std::path::Path,
        env: &std::collections::HashMap<String, String>,
    ) -> Vec<Brought> {
        project_files::of_a_folder(root, env)
    }

    fn earlier_chats(
        &self,
        env: &std::collections::HashMap<String, String>,
        _binary: Option<PathBuf>,
        after: Option<&str>,
    ) -> Result<loft_protocol::EarlierPage> {
        earlier::list(env, after)
    }

    fn goes_on_elsewhere(&self) -> bool {
        true
    }

    fn earlier_chat(
        &self,
        env: &std::collections::HashMap<String, String>,
        _binary: Option<PathBuf>,
        id: &str,
        _cwd: &Path,
        _files: ProjectFiles,
    ) -> Result<loft_harness::earlier::Past> {
        earlier::read(env, id)
    }

    fn open_session(&self, cfg: SessionConfig) -> Result<SessionHandle> {
        let binary = resolve_binary(&cfg)?;
        let mut cmd = Command::new(&binary);
        cmd.args(build_args(&cfg))
            .current_dir(&cfg.cwd)
            .env_clear()
            .envs(
                cfg.env
                    .iter()
                    .filter(|(k, _)| !SCRUBBED_ENV.contains(&k.as_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_group(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawn {}", binary.display()))?;
        tracing::info!(thread = %cfg.thread_label, pid = ?child.id(), "claude session started");

        let stdin = child.stdin.take().context("claude stdin")?;
        let stdout = child.stdout.take().context("claude stdout")?;
        let key = cfg
            .env
            .get("ANTHROPIC_API_KEY")
            .filter(|key| !key.is_empty());
        let tail = StderrTail::hiding(key.map(|key| loft_protocol::SecretString::new(&**key)));
        if let Some(stderr) = child.stderr.take() {
            tail.collect(stderr, cfg.thread_label.clone());
        }

        let (mut handle, ends) = SessionHandle::pair();
        handle.pid = child.id();
        if !cfg.given.without.is_empty() && own::left_out(&cfg).is_none() {
            ends.emit(HarnessEvent::Notice {
                level: loft_protocol::NoticeLevel::Warning,
                text: loft_harness::given::leaves_none_out("Claude Code"),
            });
        }
        let mut t = Translator::new();
        t.instructions = instructions(&cfg);
        t.given = pay::Given::of(&cfg.env);
        t.comes_back = cfg.resume.is_some() || cfg.fork_from.is_some();
        t.starts_in(cfg.picked(), cfg.modes.clone());
        tokio::spawn(async move {
            let events = ends.events.clone();
            match run(ends, stdin, stdout, t).await {
                RunEnd::Shutdown(stdin) => {
                    drop(stdin);
                    stop_child(&mut child, Duration::from_secs(2), Duration::from_secs(5)).await;
                    tracing::info!("claude session stopped");
                }
                RunEnd::Eof => {
                    // It may only have closed its output.
                    stop_child(&mut child, Duration::from_secs(30), Duration::from_secs(5)).await;
                    let status = child.wait().await.ok();
                    tracing::info!(?status, "claude session exited");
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
    /// Core asked to stop; stdin is handed back so it can be closed first.
    Shutdown(Input),
    /// The CLI closed stdout (exited or crashed).
    Eof,
}

/// A message, and the question for a name if the conversation has none.
fn start_turn(
    t: &mut Translator,
    input: &loft_harness::TurnInput,
    images: &[(String, String)],
) -> Vec<Out> {
    let mut outs = t.start_turn_with(&input.prompt_text(), images);
    if let Some(said) = &input.name_for {
        outs.extend(t.ask_name(said));
    }
    outs
}

async fn run(
    mut ends: SessionEnds,
    stdin: ChildStdin,
    stdout: tokio::process::ChildStdout,
    mut t: Translator,
) -> RunEnd {
    let stdin = Input::new(stdin);
    let events = ends.events.clone();
    let mut waiting: std::collections::HashMap<
        String,
        tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    > = std::collections::HashMap::new();
    let mut lines = Lines::new(stdout, MAX_LINE);

    let init = t.initialize();
    let cost = t.ask_cost_so_far();
    if write_json(&stdin, &init).is_err() || write_json(&stdin, &cost).is_err() {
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
            // Not quiet: not heard, while the core is behind.
            () = events.room(), if !events.has_room() => {}
            cmd = ends.commands.recv() => {
                let outs = match cmd {
                    Some(SessionCommand::StartTurn(input)) => {
                        let images = read_images(&input.images).await;
                        start_turn(&mut t, &input, &images)
                    }
                    Some(SessionCommand::Steer(input)) => {
                        let images = read_images(&input.images).await;
                        t.steer_with(&input.text, &images)
                    }
                    Some(SessionCommand::Interrupt) => t.interrupt(),
                    Some(SessionCommand::StopSubagent(native)) => t.stop_subagent(&native),
                    Some(SessionCommand::Query { kind, reply }) => {
                        let (id, v) = t.query(kind);
                        waiting.insert(id, reply);
                        vec![translate::Out::Send(v)]
                    }
                    Some(SessionCommand::Limits { reply }) => {
                        let (id, v) = t.limits();
                        waiting.insert(id, reply);
                        vec![translate::Out::Send(v)]
                    }
                    Some(SessionCommand::Respond { native_request_id, decision, reply }) => {
                        t.respond(&native_request_id, decision, reply)
                    }
                    Some(SessionCommand::SetModel(model)) => t.set_model(model.as_deref()),
                    // The core restarts the session with `--effort` instead.
                    Some(SessionCommand::SetEffort(_)) => vec![],
                    Some(SessionCommand::SetPermissionMode(picked)) => t.set_picked(picked),
                    Some(SessionCommand::Shutdown) | None => return RunEnd::Shutdown(stdin),
                };
                if dispatch(&events, &stdin, &mut waiting, outs).is_err() {
                    return RunEnd::Eof;
                }
            }
            // A turn's end is waiting for an answer Claude never gave.
            _ = tokio::time::sleep(std::time::Duration::from_secs(3)), if t.holding_result() && events.has_room() => {
                if dispatch(&events, &stdin, &mut waiting, t.release_result()).is_err() {
                    return RunEnd::Eof;
                }
            }
            // A turn held open for a message Claude was sent mid-turn: it
            // echoes one it goes on with right away (after its Stop hooks),
            // so a quiet Claude has none, and the turn is over.
            _ = tokio::time::sleep(std::time::Duration::from_secs(10)), if t.awaiting_echo() && events.has_room() => {
                if dispatch(&events, &stdin, &mut waiting, t.give_up_echo()).is_err() {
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
        String,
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
            Out::Reply { request_id, result } => {
                if let Some(reply) = waiting.remove(&request_id) {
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

/// Attached images as `(mime, base64)` for stream-json image blocks.
async fn read_images(images: &[loft_harness::ImageInput]) -> Vec<(String, String)> {
    use base64::Engine as _;
    let mut out = Vec::new();
    for image in images {
        match tokio::fs::read(&image.path).await {
            Ok(bytes) => out.push((
                image.mime.clone(),
                base64::engine::general_purpose::STANDARD.encode(bytes),
            )),
            Err(err) => {
                tracing::warn!(path = %image.path.display(), %err, "attachment unreadable")
            }
        }
    }
    out
}

pub fn build_args(cfg: &SessionConfig) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // Echo our messages so a mid-turn one can be told apart from the
        // end of the turn.
        "--replay-user-messages",
        "--permission-prompt-tool",
        "stdio",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if let Some(id) = &cfg.resume {
        args.extend(["--resume".into(), id.clone()]);
    } else {
        // A fork resumes the parent into a new session (with our id).
        if let Some(parent) = &cfg.fork_from {
            args.extend(["--resume".into(), parent.clone(), "--fork-session".into()]);
            if let Some(at) = &cfg.fork_at {
                args.extend(["--resume-session-at".into(), at.clone()]);
            }
        }
        if let Some(id) = &cfg.new_session_id {
            args.extend(["--session-id".into(), id.clone()]);
        }
    }
    if let Some(model) = &cfg.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = &cfg.effort {
        args.extend(["--effort".into(), effort.clone()]);
    }
    // Only when the user chose one; otherwise Claude's own default applies.
    if let Some(mode) = start_mode(&cfg.picked(), &cfg.modes) {
        args.extend(["--permission-mode".into(), mode]);
    }
    // Claude Code hands its own environment on to the servers it starts, so
    // what they need of it (`McpServer::env`) isn't named here.
    if !cfg.mcp_servers.is_empty() {
        let servers: serde_json::Map<String, serde_json::Value> = cfg
            .mcp_servers
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    serde_json::json!({"type": "stdio", "command": s.command, "args": s.args}),
                )
            })
            .collect();
        let config = serde_json::json!({ "mcpServers": servers });
        args.extend(["--mcp-config".into(), config.to_string()]);
    }
    if !cfg.allowed_tools.is_empty() {
        args.extend(["--allowedTools".into(), cfg.allowed_tools.join(",")]);
    }
    if let Some(folder) = &cfg.private_dir {
        args.extend(["--disallowedTools".into(), keep_out_of(folder)]);
    }
    // Claude Code takes skills, commands and plugins from a folder added by
    // an argument, also those written there later. By its settings it only
    // may work there. But it takes one `--settings`.
    let mut settings = serde_json::Map::new();
    if !cfg.given.without.is_empty()
        && let Some(left_out) = own::left_out(cfg)
    {
        settings = left_out;
    }
    let folders = cfg.given.folders.iter();
    let folders: Vec<_> = folders.map(|f| f.to_string_lossy().into_owned()).collect();
    let mut added: Vec<_> = (cfg.given.skills.iter())
        .map(|skills| skills.root.to_string_lossy().into_owned())
        .collect();
    if has_own_settings(&cfg.extra_args) {
        added.extend(folders);
    } else if !folders.is_empty() {
        let folders = serde_json::json!({ "additionalDirectories": folders });
        settings.insert("permissions".into(), folders);
    }
    for folder in added {
        args.extend(["--add-dir".into(), folder]);
    }
    for plugin in &cfg.given.plugins {
        let plugin = plugin.to_string_lossy().into_owned();
        args.extend(["--plugin-dir".into(), plugin]);
    }
    args.extend(cfg.extra_args.iter().cloned());
    if cfg.project_files == ProjectFiles::LeftOut {
        match project_files::left_out(&cfg.cwd, &cfg.env, &cfg.extra_args) {
            project_files::LeftOut::Servers(names) => {
                settings.insert("disabledMcpjsonServers".into(), names.into());
            }
            project_files::LeftOut::All => {
                // All added folders' skills go with the project's settings,
                // so those the person gave come another way (as
                // `.claude:<name>`).
                if let Some(dot) = (cfg.given.skills.as_ref()).and_then(|s| s.folder.parent()) {
                    args.extend(["--plugin-dir".into(), dot.to_string_lossy().into_owned()]);
                }
                args.extend(["--setting-sources".into(), "user".into()]);
            }
        }
    }
    if !settings.is_empty() {
        let settings = serde_json::Value::Object(settings).to_string();
        args.extend(["--settings".into(), settings]);
    }
    args
}

/// Whether the person has settings for every chat in the arguments they
/// start Claude Code with.
fn has_own_settings(args: &[String]) -> bool {
    let is = |arg: &String| arg == "--settings" || arg.starts_with("--settings=");
    args.iter().any(is)
}

/// The project's instructions, after what the person adds to every chat by
/// an argument of their own: Claude Code takes one or the other.
fn instructions(cfg: &SessionConfig) -> Option<String> {
    const TEXT: &str = "--append-system-prompt";
    const FILE: &str = "--append-system-prompt-file";
    let ours = &cfg.given.instructions.as_ref()?.text;
    let mut theirs = None;
    let mut args = cfg.extra_args.iter();
    while let Some(arg) = args.next() {
        let (name, value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        if name != TEXT && name != FILE {
            continue;
        }
        let Some(value) = value.or_else(|| args.next().map(String::as_str)) else {
            break;
        };
        // (It doesn't start with a file it can't read.)
        theirs = match name {
            TEXT => Some(value.to_owned()),
            _ => std::fs::read_to_string(cfg.cwd.join(value)).ok(),
        };
    }
    Some(match theirs {
        Some(theirs) => format!("{theirs}\n\n{ours}"),
        None => ours.clone(),
    })
}

/// The rule that keeps Claude Code out of a folder, in every mode: its file
/// tools and the commands it sees the folder in. A rule about reading holds
/// for writing too.
fn keep_out_of(folder: &Path) -> String {
    let mut path = folder.to_string_lossy().into_owned();
    if cfg!(windows) {
        // As Claude Code writes it: `C:\Users` is `/c/Users`.
        path = path.replace('\\', "/");
        if let Some((drive, rest)) = path.split_once(':') {
            path = format!("/{}{rest}", drive.to_lowercase());
        }
    }
    // What means something in a rule or ends one (`(`, `*`, `,`) is any one
    // character. A leading `//` is the root of the disk.
    let plain = |c: char| c.is_alphanumeric() || "/ ._-".contains(c);
    let path: String = path
        .chars()
        .map(|c| if plain(c) { c } else { '?' })
        .collect();
    format!("Read(/{path})")
}

const NOT_HERE: &str = "Claude Code isn't on this computer. Settings ▸ AI Agents can add it.";

fn in_path(env: &std::collections::HashMap<String, String>) -> Option<PathBuf> {
    let path = env.get("PATH").map(String::as_str).unwrap_or_default();
    loft_config::which("claude", path)
}

fn resolve_binary(cfg: &SessionConfig) -> Result<PathBuf> {
    let binary = cfg.binary.clone().or_else(|| in_path(&cfg.env));
    binary.context(NOT_HERE)
}

/// Ask a short-lived `claude` for its model catalog: the `initialize`
/// control response lists each model with its effort levels. No prompt is
/// sent, so this costs no tokens; hooks are off so the user's session hooks
/// don't fire for it.
fn probe_models(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<Vec<loft_protocol::ModelInfo>> {
    // An empty folder of the user's own, not the shared `/tmp` (on Linux).
    let v = probe_initialize(binary, env, &loft_config::ask_dir()?, &[])?;
    let mut models = translate::models(&v);
    let pay = pay::read(&v, pay::Given::of(env)).flatten();
    for model in &mut models {
        model.pay.clone_from(&pay);
    }
    anyhow::ensure!(!models.is_empty(), "no models in the initialize response");
    Ok(models)
}

/// The modes this `claude` takes, from its `--help`: the only place that
/// lists them.
fn probe_modes(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    limit: Duration,
) -> Result<Vec<loft_protocol::ModeInfo>> {
    /// Its help is some 20 KB.
    const MAX_HELP: u64 = 1 << 20;
    let help = said_by(binary, env, &["--help"], MAX_HELP, limit)?;
    Ok(translate::modes(&String::from_utf8_lossy(&help)))
}

/// What it writes with these arguments: `most` bytes of it.
fn said_by(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    args: &[&str],
    most: u64,
    limit: Duration,
) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let mut cmd = std::process::Command::new(binary);
    cmd.args(args)
        .current_dir(loft_config::ask_dir()?)
        .env_clear()
        .envs(
            env.iter()
                .filter(|(k, _)| !SCRUBBED_ENV.contains(&k.as_str())),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", binary.display()))?;
    let stdout = child.stdout.take().context("stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = stdout.take(most).read_to_end(&mut said);
        let _ = tx.send(said);
    });
    let said = rx.recv_timeout(limit);
    drop(child);
    said.with_context(|| format!("claude {} didn't end", args.join(" ")))
}

/// Whether an administrator's `managed-mcp.json` exists: Claude exits before
/// initializing when `--strict-mcp-config` is passed alongside it.
fn has_managed_mcp_config(env: &std::collections::HashMap<String, String>) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = env;
        std::path::Path::new("/Library/Application Support/ClaudeCode/managed-mcp.json").exists()
    }
    #[cfg(target_os = "linux")]
    {
        let _ = env;
        std::path::Path::new("/etc/claude-code/managed-mcp.json").exists()
    }
    #[cfg(windows)]
    {
        env.get("ProgramData")
            .or_else(|| env.get("PROGRAMDATA"))
            .is_some_and(|dir| {
                std::path::Path::new(dir)
                    .join("ClaudeCode")
                    .join("managed-mcp.json")
                    .exists()
            })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = env;
        false
    }
}

/// Spawn a lightweight, short-lived `claude` in `cwd` with hooks, session
/// persistence, IDE auto-connect and MCP servers turned off.
fn spawn_probe(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    cwd: &std::path::Path,
    extra_args: &[&str],
) -> Result<Asked> {
    let mut cmd = std::process::Command::new(binary);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ])
    .args(extra_args);
    if !has_managed_mcp_config(env) {
        cmd.args([
            "--strict-mcp-config",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
        ]);
    }
    cmd.current_dir(cwd)
        .env_clear()
        .envs(
            env.iter()
                .filter(|(k, _)| !SCRUBBED_ENV.contains(&k.as_str())),
        )
        .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
        .env("CLAUDE_CODE_AUTO_CONNECT_IDE", "0")
        .env("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Asked::spawn(&mut cmd).with_context(|| format!("spawn {}", binary.display()))
}

/// Ask a short-lived `claude` for its account plan limits (`get_usage` with
/// `skip_behaviors: true`, so it skips scanning local transcripts, never
/// starts MCP servers or hooks, and never resumes a session).
fn probe_plan_limits(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Result<serde_json::Value> {
    use std::io::Write as _;
    let cwd = loft_config::ask_dir()?;
    let mut child = spawn_probe(binary, env, &cwd, &["--disable-slash-commands"])?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    let rx = answers(stdout);
    let result = (|| {
        let mut t = Translator::new();
        let init = t.initialize();
        let usage_id = "loft_usage";
        let usage = serde_json::json!({
            "type": "control_request",
            "request_id": usage_id,
            "request": {"subtype": "get_usage", "skip_behaviors": true},
        });
        writeln!(stdin, "{init}")?;
        writeln!(stdin, "{usage}")?;
        stdin.flush()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let v = rx.recv_timeout(left).context("claude didn't answer")?;
            if v["type"] == "control_response"
                && v.pointer("/response/request_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(usage_id)
            {
                if v.pointer("/response/subtype")
                    .and_then(serde_json::Value::as_str)
                    == Some("error")
                {
                    let msg = v
                        .pointer("/response/error")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Claude couldn't report plan limits");
                    anyhow::bail!("{msg}");
                }
                return Ok(v
                    .pointer("/response/response")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null));
            }
        }
    })();
    drop(stdin);
    drop(child);
    result
}

/// Claude's answer to `initialize` (models, commands, …), from a
/// short-lived CLI started in `cwd`.
fn probe_initialize(
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
    cwd: &std::path::Path,
    extra_args: &[&str],
) -> Result<serde_json::Value> {
    use std::io::Write as _;
    let mut child = spawn_probe(binary, env, cwd, extra_args)?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    let rx = answers(stdout);
    let result = (|| {
        let init = Translator::new().initialize();
        writeln!(stdin, "{init}")?;
        stdin.flush()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let v = rx.recv_timeout(left).context("claude didn't answer")?;
            if v["type"] == "control_response" {
                let answer = &v["response"];
                anyhow::ensure!(
                    answer["subtype"] != "error",
                    "initialize: {}",
                    answer["error"]
                );
                return Ok(v);
            }
        }
    })();
    drop(stdin);
    drop(child);
    result
}

#[cfg(test)]
mod tests {
    /// Talks to the real `claude` (run with `--ignored`).
    #[test]
    #[ignore]
    fn lists_commands_without_a_session() {
        use loft_harness::Harness as _;
        let env: HashMap<String, String> = std::env::vars().collect();
        let cmds = ClaudeHarness
            .list_commands(
                &env,
                None,
                &std::env::temp_dir().to_string_lossy(),
                ProjectFiles::Allowed,
            )
            .unwrap();
        assert!(
            cmds.iter().any(|c| c.name == "compact"),
            "{} commands",
            cmds.len()
        );
    }

    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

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
            new_session_id: Some("abc".into()),
            fork_from: None,
            fork_at: None,
            env: Arc::new(HashMap::new()),
            binary: None,
            extra_args: vec![],
            mcp_servers: vec![],
            allowed_tools: vec![],
            project_files: ProjectFiles::BringNothing,
            standing_note: None,
            given: loft_harness::Given::default(),
            left_mode: false,
            private_dir: None,
        }
    }

    /// A version that no longer takes our greeting would take every chat along.
    #[cfg(unix)]
    #[test]
    fn one_that_refuses_the_greeting_does_not_start() {
        use loft_harness::Harness as _;
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("claude");
        let env = std::env::vars()
            .filter(|(name, _)| name == "PATH")
            .collect();
        let starts = |answer: &str| {
            let script = format!("#!/bin/sh\nread -r line\necho '{answer}'\nread -r line\n");
            loft_config::write_program(&binary, script).unwrap();
            ClaudeHarness
                .starts(&env, &binary)
                .map_err(|err| err.to_string())
        };
        assert_eq!(
            starts(r#"{"type":"control_response","response":{"subtype":"success"}}"#),
            Ok(())
        );
        let refused = starts(
            r#"{"type":"control_response","response":{"subtype":"error","error":"no such field"}}"#,
        )
        .unwrap_err();
        assert!(refused.contains("no such field"), "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn a_list_of_commands_leaves_out_what_a_project_brings() {
        use loft_harness::Harness as _;
        let project = tempfile::tempdir().unwrap();
        let settings = project.path().join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(settings, r#"{"hooks": {"Stop": [1]}}"#).unwrap();
        let (binary, log) = (project.path().join("claude"), project.path().join("args"));
        let script = format!("#!/bin/sh\necho \"$*\" > '{}'\n", log.display());
        loft_config::write_program(&binary, script).unwrap();
        let env = HashMap::from([("PATH".to_owned(), std::env::var("PATH").unwrap())]);
        for (files, left_out) in [
            (ProjectFiles::LeftOut, true),
            (ProjectFiles::Allowed, false),
        ] {
            // It ends before it answers: only how it was started counts.
            let cwd = project.path().to_string_lossy();
            let _ = ClaudeHarness.list_commands(&env, Some(binary.clone()), &cwd, files);
            let args = std::fs::read_to_string(&log).unwrap();
            assert_eq!(args.contains("--setting-sources user"), left_out, "{args}");
        }
    }

    #[test]
    fn what_a_project_brings_stays_out_when_it_is_left_out() {
        let project = tempfile::tempdir().unwrap();
        let settings = project.path().join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(settings, r#"{"hooks": {"Stop": [1]}}"#).unwrap();
        let args = |files| {
            let mut c = cfg();
            c.cwd = project.path().into();
            c.extra_args = vec!["--setting-sources".into(), "user,project".into()];
            c.project_files = files;
            build_args(&c)
        };
        // Last, so that it counts: the person's own arguments stand before.
        let left_out = args(ProjectFiles::LeftOut);
        assert!(left_out.ends_with(&["--setting-sources".into(), "user".into()]));
        for files in [ProjectFiles::BringNothing, ProjectFiles::Allowed] {
            assert_eq!(args(files).last().unwrap(), "user,project");
        }
    }

    #[test]
    fn the_projects_own_skills_stay_when_its_settings_are_left_out() {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join(".mcp.json");
        std::fs::write(&file, r#"{"mcpServers": {"one": {"command": "x"}}}"#).unwrap();
        let mut c = cfg();
        c.cwd = project.path().into();
        c.project_files = ProjectFiles::LeftOut;
        c.given.skills = Some(loft_harness::given::Skills {
            root: "/copy".into(),
            folder: "/copy/.claude/skills".into(),
        });
        let has = |c: &SessionConfig, args: &[&str]| {
            let all = build_args(c);
            all.windows(args.len()).any(|some| some == args)
        };
        // Without a server alone it still reads what else is there.
        assert!(has(&c, &["--add-dir", "/copy"]));
        assert!(!has(&c, &["--plugin-dir"]));
        std::fs::write(&file, "{not json").unwrap();
        assert!(has(&c, &["--setting-sources", "user"]));
        assert!(has(&c, &["--plugin-dir", "/copy/.claude"]));
        c.given.skills = None;
        assert!(!has(&c, &["--plugin-dir"]));
        // The project's plugins aren't the project's files: they stay.
        c.given.plugins = vec!["/kit/one".into(), "/kit/two".into()];
        let both = ["--plugin-dir", "/kit/one", "--plugin-dir", "/kit/two"];
        assert!(has(&c, &both));
        c.project_files = ProjectFiles::Allowed;
        assert!(has(&c, &both));
    }

    #[test]
    fn a_project_goes_without_things_beside_the_persons_settings() {
        use loft_protocol::LeftOut;
        use serde_json::json;
        let mut c = cfg();
        // (A connector of the person's account has a blank in its name.)
        c.given.without = LeftOut::of_servers(["a-b", "claude.ai Gmail"]);
        c.given.without.add(&LeftOut::of_plugins(["notes@acme"]));
        c.given.without.add(&LeftOut::of_skills(["pdf"]));
        let settings = |c: &SessionConfig| -> Option<serde_json::Value> {
            let args = build_args(c);
            let at = args.iter().rposition(|arg| arg == "--settings")?;
            serde_json::from_str(&args[at + 1]).ok()
        };
        let only = json!({
            "deniedMcpServers": [{"serverName": "a-b"}, {"serverName": "claude.ai Gmail"}],
            "enabledPlugins": {"notes@acme": false}, "skillOverrides": {"pdf": "off"} });
        assert_eq!(settings(&c), Some(only));
        // It takes the last of them, so theirs is in it.
        let theirs = json!({"model": "x", "deniedMcpServers": [{"serverName": "z"}],
            "enabledPlugins": {"own@acme": true, "notes@acme": true}});
        c.extra_args = vec!["--settings".into(), theirs.to_string()];
        let all = settings(&c).unwrap();
        assert_eq!(all["model"], "x");
        assert_eq!(all["deniedMcpServers"].as_array().unwrap().len(), 3);
        let plugins = json!({"own@acme": true, "notes@acme": false});
        assert_eq!(all["enabledPlugins"], plugins);
        // Never what a file of theirs says: others could read that there.
        c.extra_args = vec!["--settings=/my/settings.json".into()];
        assert_eq!(settings(&c), None);
        assert_eq!(own::left_out(&c), None);
        assert!(!own::can_leave_out(&c.extra_args, &c.given.without));
        assert!(own::can_leave_out(&[], &c.given.without));
        assert!(!own::can_leave_out(&[], &LeftOut::of_apps(["x"])));
    }

    #[cfg(unix)]
    #[test]
    fn the_program_is_asked_for_its_marketplaces() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("claude");
        let script = r#"#!/bin/sh
[ "$*" = "plugin list --available --json" ] || exit 1
printf '%s' '{"available": []}'
"#;
        loft_config::write_program(&binary, script).unwrap();
        let env = std::collections::HashMap::new();
        let said = ClaudeHarness.marketplaces(&env, Some(binary.clone()));
        let nothing = serde_json::json!({"available": []});
        assert_eq!(said.unwrap(), Some(nothing));
        loft_config::write_program(&binary, "#!/bin/sh\necho no\n").unwrap();
        assert!(ClaudeHarness.marketplaces(&env, Some(binary)).is_err());
        // Without the program there is nothing to say, and nothing is wrong.
        assert_eq!(ClaudeHarness.marketplaces(&env, None).unwrap(), None);
    }

    #[test]
    fn a_folder_the_person_gave_is_only_to_work_in() {
        let project = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.cwd = project.path().into();
        c.given.folders = vec!["/one".into(), "/two".into()];
        let settings = |c: &SessionConfig| -> Vec<serde_json::Value> {
            let args = build_args(c);
            let mut all = args.windows(2).filter(|two| two[0] == "--settings");
            let parsed = |two: &[String]| serde_json::from_str(&two[1]).unwrap();
            all.by_ref().map(parsed).collect()
        };
        let folders = serde_json::json!({ "additionalDirectories": ["/one", "/two"] });
        assert_eq!(
            settings(&c),
            [serde_json::json!({ "permissions": folders })]
        );
        assert!(!build_args(&c).contains(&"--add-dir".to_owned()));
        let files = |args: &[String]| {
            std::fs::create_dir_all(project.path().join(".claude/commands")).unwrap();
            let text = "---\nhooks: 1\n---\n";
            std::fs::write(project.path().join(".claude/commands/a.md"), text).unwrap();
            ClaudeHarness.folder_files(project.path(), &c.env, args)
        };
        assert_eq!(files(&[]), []);
        // With settings of the person's own there is only the other way.
        let own = vec!["--settings".to_owned(), "{}".to_owned()];
        assert_eq!(files(&own).len(), 1);
        std::fs::remove_dir_all(project.path().join(".claude")).unwrap();
        c.extra_args = own;
        assert_eq!(settings(&c), [serde_json::json!({})]);
        let args = build_args(&c);
        for folder in ["/one", "/two"] {
            assert!(args.windows(2).any(|two| two == ["--add-dir", folder]));
        }
        // A server left out by its name stands with them.
        c.extra_args = Vec::new();
        c.project_files = ProjectFiles::LeftOut;
        let server = r#"{"mcpServers": {"one": {"command": "x"}}}"#;
        std::fs::write(project.path().join(".mcp.json"), server).unwrap();
        let all = settings(&c);
        assert_eq!(all.len(), 1);
        let off = all[0]["disabledMcpjsonServers"].as_array().unwrap();
        assert!(off.contains(&"one".into()));
        assert_eq!(all[0]["permissions"], folders);
    }

    /// Every account on the computer can read a program's arguments.
    #[test]
    fn the_projects_words_are_not_in_the_arguments() {
        let mut c = cfg();
        c.given.instructions = Some(loft_harness::given::Instructions {
            text: "Say quokka.".into(),
            file: Some("/words.md".into()),
        });
        assert_eq!(build_args(&c), build_args(&cfg()));
    }

    #[test]
    fn the_projects_words_come_after_the_persons_own() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("mine.md"), "From a file.").unwrap();
        let said = |args: &[&str], ours: Option<&str>| {
            let mut c = cfg();
            c.cwd = folder.path().into();
            c.extra_args = args.iter().map(|arg| (*arg).to_owned()).collect();
            c.given.instructions = ours.map(|text| loft_harness::given::Instructions {
                text: text.into(),
                file: None,
            });
            instructions(&c)
        };
        let ours = Some("Ours.");
        for (args, text) in [
            (&["--verbose"][..], "Ours."),
            (&["--append-system-prompt", "Mine."], "Mine.\n\nOurs."),
            (&["--append-system-prompt=a=b", "--verbose"], "a=b\n\nOurs."),
            (
                &["--append-system-prompt-file", "mine.md"],
                "From a file.\n\nOurs.",
            ),
            (&["--append-system-prompt-file=none.md"], "Ours."),
            (&["--append-system-prompt"], "Ours."),
        ] {
            assert_eq!(said(args, ours).as_deref(), Some(text), "{args:?}");
        }
        // Without ours, theirs stays the program's own business.
        assert_eq!(said(&["--append-system-prompt", "Mine."], None), None);
    }

    #[test]
    fn a_name_is_asked_for_only_when_one_is_wanted() {
        let started = |name_for: Option<&str>| {
            let input = loft_harness::TurnInput {
                text: "[A note.]\n\nfix the login".into(),
                images: Vec::new(),
                allowed: Vec::new(),
                beside: None,
                handoff: None,
                name_for: name_for.map(str::to_owned),
            };
            let asked: Vec<_> = start_turn(&mut Translator::new(), &input, &[])
                .into_iter()
                .filter_map(|out| match out {
                    Out::Send(v) if v["type"] == "control_request" => Some(v["request"].clone()),
                    _ => None,
                })
                .collect();
            asked
        };
        assert!(started(None).is_empty());
        assert_eq!(
            started(Some("fix the login")),
            [serde_json::json!({"subtype": "generate_session_title",
                "description": "fix the login", "persist": true})]
        );
    }

    #[test]
    fn full_access_and_the_own_default_need_a_new_process() {
        use PermissionMode::*;
        let restart = |a, b| ClaudeHarness.permission_mode_requires_restart(a, b);
        assert!(restart(None, Some(FullAccess)));
        assert!(restart(Some(Auto), Some(FullAccess)));
        assert!(restart(Some(FullAccess), None));
        assert!(restart(Some(ReadOnly), None));
        assert!(!restart(None, None));
        assert!(!restart(Some(FullAccess), Some(FullAccess)));
        assert!(!restart(Some(FullAccess), Some(AskAll)));
        assert!(!restart(None, Some(Auto)));
        assert!(!restart(Some(Auto), Some(ReadOnly)));
    }

    /// Asks the installed `claude` (nothing is sent to a model): `cargo test
    /// -p loft-harness-claude -- --ignored live_modes --nocapture`.
    #[test]
    #[ignore = "runs the real `claude`"]
    fn live_modes() {
        let env: HashMap<String, String> = std::env::vars().collect();
        let modes = ClaudeHarness.list_models(&env, None).unwrap().modes;
        let known = |id: &str| {
            let mode = modes.iter().find(|m| m.id.as_deref() == Some(id));
            mode.unwrap_or_else(|| panic!("no {id} in {modes:?}")).level
        };
        assert_eq!(known("auto"), Some(loft_protocol::PermissionMode::Auto));
        assert_eq!(known("plan"), Some(loft_protocol::PermissionMode::ReadOnly));
        println!("{modes:#?}");
    }

    #[test]
    fn a_picked_mode_goes_by_claudes_own_name() {
        let mut c = cfg();
        c.permission_mode = Some(PermissionMode::ReadOnly);
        c.mode_id = Some("dontAsk".into());
        let args = build_args(&c);
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-mode", "dontAsk"])
        );
        c.permission_mode = None;
        c.mode_id = None;
        assert!(!build_args(&c).contains(&"--permission-mode".to_owned()));
    }

    /// A stand-in `claude` that lists modes, and one that never stops
    /// talking or never ends is cut off.
    #[cfg(unix)]
    #[test]
    fn modes_are_asked_of_the_program() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-claude-modes-{}",
            std::process::id()
        ))
        .unwrap();
        let claude = dir.join("claude");
        let probe = |claude: &std::path::Path, script: &str, limit| {
            loft_config::write_program(claude, format!("#!/bin/sh\n{script}\n")).unwrap();
            let env = HashMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
            probe_modes(claude, &env, limit)
        };
        let list = |script: &str| probe(&claude, script, Duration::from_secs(60));
        let line = r#"  --permission-mode <mode>  Mode (choices: "auto", "new one")"#;
        // Asked with `--help` and nothing else.
        let modes = list(&format!("[ \"$*\" = --help ] && echo '{line}'")).unwrap();
        let ids: Vec<_> = modes.iter().filter_map(|m| m.id.as_deref()).collect();
        assert_eq!(ids, ["auto", "new one"]);
        assert!(list(&format!("echo '{line}'; exec yes")).unwrap().len() == 2);
        assert!(list("exit 1").unwrap().is_empty());
        let late = probe(&claude, "exec sleep 600", Duration::from_millis(300));
        assert!(late.is_err(), "{late:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mcp_servers_become_inline_config() {
        let mut c = cfg();
        c.mcp_servers.push(loft_harness::McpServer {
            name: "agentloft".into(),
            command: "/bin/agentloftd".into(),
            args: vec!["mcp".into()],
            env: vec!["OUR_PASS".into()],
        });
        c.allowed_tools.push("mcp__agentloft".into());
        let args = build_args(&c);
        let ix = args.iter().position(|a| a == "--mcp-config").unwrap();
        let v: serde_json::Value = serde_json::from_str(&args[ix + 1]).unwrap();
        assert_eq!(v["mcpServers"]["agentloft"]["command"], "/bin/agentloftd");
        assert!(
            args.windows(2)
                .any(|w| w == ["--allowedTools", "mcp__agentloft"])
        );
    }

    #[test]
    fn it_is_kept_out_of_the_private_folder() {
        let mut c = cfg();
        assert!(!build_args(&c).contains(&"--disallowedTools".to_owned()));
        let (folder, rule) = if cfg!(windows) {
            (
                r"C:\Users\Zoë (home), 1\.aere\private",
                "Read(//c/Users/Zoë ?home?? 1/.aere/private)",
            )
        } else {
            (
                "/Users/Zoë (home), 1/.aere/private",
                "Read(//Users/Zoë ?home?? 1/.aere/private)",
            )
        };
        c.private_dir = Some(folder.into());
        c.extra_args = vec!["--verbose".into()];
        let args = build_args(&c);
        let rules = ["--disallowedTools".to_owned(), rule.to_owned()];
        assert!(args.windows(2).any(|w| w == rules), "{args:?}");
        // The person's own come after it.
        assert_eq!(args.last().unwrap(), "--verbose");
    }

    #[test]
    fn default_args_omit_mode_and_model() {
        let args = build_args(&cfg());
        // Nothing that lets it skip its questions, whatever the wording.
        assert!(!args.iter().any(|a| a.contains("skip-permissions")));
        assert!(args.contains(&"--session-id".to_owned()));
        assert!(!args.contains(&"--permission-mode".to_owned()));
        assert!(!args.contains(&"--model".to_owned()));
        assert!(!args.contains(&"--effort".to_owned()));
    }

    #[test]
    fn fork_from_an_earlier_turn() {
        let mut c = cfg();
        c.new_session_id = None;
        c.fork_from = Some("parent".into());
        c.fork_at = Some("msg-uuid".into());
        let joined = build_args(&c).join(" ");
        assert!(
            joined.contains("--resume parent --fork-session --resume-session-at msg-uuid"),
            "{joined}"
        );
    }

    #[test]
    fn effort_is_passed_at_launch() {
        let mut c = cfg();
        c.effort = Some("max".into());
        assert!(build_args(&c).windows(2).any(|w| w == ["--effort", "max"]));
    }

    #[test]
    fn fork_resumes_parent_into_new_session() {
        let mut c = cfg();
        c.fork_from = Some("parent".into());
        let args = build_args(&c);
        let joined = args.join(" ");
        assert!(
            joined.contains("--resume parent --fork-session --session-id abc"),
            "{joined}"
        );
    }

    #[test]
    fn resume_wins_over_new_id() {
        let mut c = cfg();
        c.resume = Some("old".into());
        c.permission_mode = Some(PermissionMode::AcceptEdits);
        let args = build_args(&c);
        assert!(args.windows(2).any(|w| w == ["--resume", "old"]));
        assert!(!args.contains(&"--session-id".to_owned()));
        assert!(
            args.windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_agent_says_what_is_left_of_its_plan() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("claude");
        let script = r#"#!/bin/sh
while read -r line; do case "$line" in *get_usage*)
  id=${line#*'"request_id":"'}; id=${id%%'"'*}
  printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"rate_limits":{"limits":[]}}}}\n' "$id";;
esac; done
"#;
        loft_config::write_program(&binary, script).unwrap();
        let mut c = cfg();
        c.cwd = dir.path().to_owned();
        c.binary = Some(binary);
        let session = ClaudeHarness.open_session(c).unwrap();
        let (reply, said) = tokio::sync::oneshot::channel();
        let _ = session.commands.send(SessionCommand::Limits { reply });
        assert!(said.await.unwrap().unwrap()["rate_limits"].is_object());
        let _ = session.commands.send(SessionCommand::Shutdown);
    }

    /// Claude Code as the engine starts it, with our own tools allowed.
    #[cfg(unix)]
    #[tokio::test]
    async fn every_question_of_a_running_agent_reaches_the_person() {
        use serde_json::json;
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-claude-asks-{}", std::process::id()))
                .unwrap();
        let log = dir.join("answers.jsonl");
        let _ = std::fs::remove_file(&log);
        let tools = ["mcp__agentloft__list_threads", "Read", "Bash"];
        let mut lines = vec![
            json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": "go"}})
                .to_string(),
        ];
        lines.extend(tools.iter().map(|tool| {
            json!({"type": "control_request", "request_id": tool, "request": {
                "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": tool, "input": {}}})
            .to_string()
        }));
        let script = loft_harness::fake::stand_in(
            &[(r#""type":"user""#, &lines)],
            (r#""control_response""#, tools.len()),
            &log,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        );
        let binary = dir.join("claude");
        loft_config::write_program(&binary, script).unwrap();
        let mut c = cfg();
        c.cwd = dir.clone();
        c.binary = Some(binary);
        c.allowed_tools = vec!["mcp__agentloft".into()];
        let mut session = ClaudeHarness.open_session(c).unwrap();
        let asked = loft_harness::fake::deny_all(&mut session).await;
        assert_eq!(asked.len(), tools.len(), "{asked:?}");
        let answers = std::fs::read_to_string(&log).unwrap();
        assert_eq!(answers.lines().count(), tools.len(), "{answers}");
        for answer in answers.lines() {
            let answer: serde_json::Value = serde_json::from_str(answer).unwrap();
            assert_eq!(answer["response"]["response"]["behavior"], "deny");
        }
        let _ = session.commands.send(SessionCommand::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The picked mode, and each one picked later, reach the program.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_picked_mode_reaches_the_program() {
        use loft_harness::fake::was_told;
        use loft_protocol::{ModeInfo, PermissionMode};
        let dir =
            loft_config::private_temp_dir(&format!("agentloft-claude-mode-{}", std::process::id()))
                .unwrap();
        let hello = r#"{"type":"control_response","response":{"subtype":"success","request_id":"loft_1","response":{"current_permission_mode":"new"}}}"#;
        let modes = ["plan", "new", "newer"].map(|id| ModeInfo {
            id: Some(id.into()),
            name: id.into(),
            level: loft_harness::modes::level(id),
            ..Default::default()
        });
        for open in [false, true] {
            let log = dir.join(format!("told-{open}"));
            let _ = std::fs::remove_file(&log);
            let binary = dir.join("claude");
            let script = loft_harness::fake::recorder(&[(r#""initialize""#, hello)], &log);
            loft_config::write_program(&binary, script).unwrap();
            let mut c = cfg();
            c.cwd = dir.clone();
            c.binary = Some(binary);
            c.mode_id = Some("new".into());
            c.mode_open = open;
            c.modes = modes.to_vec();
            let session = ClaudeHarness.open_session(c).unwrap();
            was_told(&log, &[r#""initialize""#]).await;
            let told = std::fs::read_to_string(&log).unwrap();
            // Left to the agent, and it has no automatic one.
            assert_eq!(told.contains("--permission-mode new\n"), !open, "{told}");
            let pick = |level, id: Option<&str>| {
                let pick = SessionCommand::SetPermissionMode(loft_harness::modes::Picked {
                    level,
                    id: id.map(str::to_owned),
                    ..Default::default()
                });
                session.commands.send(pick).unwrap();
            };
            pick(None, Some("newer"));
            pick(Some(PermissionMode::ReadOnly), None);
            was_told(&log, &[r#""mode":"newer""#, r#""mode":"plan""#]).await;
            let _ = session.commands.send(SessionCommand::Shutdown);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What the person gave the project reaches the program: the words where
    /// only it reads them.
    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_project_was_given_reaches_the_program() {
        let temp = tempfile::tempdir().unwrap();
        let dir = loft_config::canonicalize(temp.path()).unwrap();
        let (log, binary) = (dir.join("told"), dir.join("claude"));
        let script = loft_harness::fake::recorder(&[], &log);
        loft_config::write_program(&binary, script).unwrap();
        let mut c = cfg();
        c.cwd = dir.clone();
        c.binary = Some(binary);
        c.given = loft_harness::Given {
            has_new_folders: false,
            plugins: Vec::new(),
            instructions: Some(loft_harness::given::Instructions {
                text: "Say quokka.".into(),
                file: None,
            }),
            folders: vec!["/docs".into()],
            without: Default::default(),
            skills: Some(loft_harness::given::Skills {
                root: "/copy".into(),
                folder: "/copy/.claude/skills".into(),
            }),
        };
        let session = ClaudeHarness.open_session(c).unwrap();
        loft_harness::fake::was_told(&log, &[r#""initialize""#]).await;
        let told = std::fs::read_to_string(&log).unwrap();
        let (args, said) = told.split_once('\n').unwrap();
        assert!(args.contains("--add-dir /copy"), "{args}");
        assert!(
            args.contains(r#""additionalDirectories":["/docs"]"#),
            "{args}"
        );
        assert!(!args.contains("quokka"), "{args}");
        let first = said.lines().next().unwrap();
        let first: serde_json::Value = serde_json::from_str(first).unwrap();
        let words = &first["request"]["appendSystemPrompt"];
        assert_eq!(words, "Say quokka.", "{first}");
        let _ = session.commands.send(SessionCommand::Shutdown);
    }

    #[cfg(unix)]
    #[test]
    fn plan_limits_probe_skips_behaviors_and_reads_rate_limits() {
        let dir = loft_config::private_temp_dir(&format!(
            "agentloft-claude-limits-{}",
            std::process::id()
        ))
        .unwrap();
        let req_log = dir.join("requests.jsonl");
        let fake = dir.join("claude");
        loft_config::write_program(&fake,
            format!(
                r#"#!/bin/sh
read -r init
printf '%s\n' "$init" >> '{}'
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"loft_1","response":{{}}}}}}'
read -r usage
printf '%s\n' "$usage" >> '{}'
printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"loft_usage","response":{{"subscription_type":"max","rate_limits":{{"limits":[{{"kind":"five_hour","group":"five_hour","percent":42.0}}]}}}}}}}}'
"#,
                req_log.display(),
                req_log.display()
            ),
        ).unwrap();
        let env: HashMap<String, String> = [("PATH".into(), "/usr/bin:/bin".into())].into();
        let info = ClaudeHarness
            .plan_limits(&env, Some(fake))
            .unwrap()
            .expect("claude reports limits");
        assert_eq!(info["subscription_type"], "max");
        assert_eq!(info["rate_limits"]["limits"][0]["percent"], 42.0);
        let sent = std::fs::read_to_string(&req_log).unwrap();
        assert!(sent.contains(r#""skip_behaviors":true"#), "{sent}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
