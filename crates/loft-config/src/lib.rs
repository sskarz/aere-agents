// Changed for Aere Agents.
//! Paths under `~/.aere-agents`, the user's `config.toml`, and the login-shell
//! environment used to spawn agent CLIs (PLAN §1.7, §4.1, §4.5).

pub mod icons;
pub mod login;
mod logs;

pub use logs::LogFile;

use anyhow::{Context as _, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Environment variable that relocates the whole data home (tests, dev).
pub const HOME_ENV: &str = "AERE_AGENTS_HOME";

/// Names the thread an agent process works for, in its environment.
pub const THREAD_ENV: &str = "AERE_AGENTS_THREAD_ID";

/// The key an agent's own programs reach the daemon with, in its
/// environment: good for that agent's session only (`docs/who-may.md`). Not
/// called a key or a token here, because Codex leaves variables called that
/// out of what its commands get.
pub const SESSION_PASS_ENV: &str = "AERE_AGENTS_SESSION_PASS";

/// Reads `AERE_AGENTS_<suffix>`, or the old `AGENTLOFT_<suffix>` spelling so
/// scripts, tests and tools written before the rename keep working.
pub fn env_var(suffix: &str) -> Option<std::ffi::OsString> {
    [
        format!("AERE_AGENTS_{suffix}"),
        format!("AGENTLOFT_{suffix}"),
    ]
    .into_iter()
    .find_map(|name| std::env::var_os(name).filter(|v| !v.is_empty()))
}

/// [`env_var`] as text.
pub fn env_string(suffix: &str) -> Option<String> {
    env_var(suffix).and_then(|value| value.into_string().ok())
}

/// The file `cargo xtask bundle` puts in a dev bundle's `Resources`.
pub const DEV_MARKER: &str = "dev-build";

/// Whether this is a developer's build rather than the app someone
/// installed: a debug build, or a dev bundle (`cargo xtask bundle` without
/// `--stable`, marked by [`DEV_MARKER`] in its `Resources`). Dev builds get
/// their own data home and a blue icon.
pub fn is_dev_build() -> bool {
    cfg!(debug_assertions)
        || std::env::current_exe().is_ok_and(|exe| {
            // …/Contents/MacOS/<binary> → …/Contents/Resources/dev-build
            exe.parent()
                .and_then(Path::parent)
                .is_some_and(|contents| contents.join("Resources").join(DEV_MARKER).is_file())
        })
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// `$AERE_AGENTS_HOME` (or `$AGENTLOFT_HOME`), else `~/.aere-agents`
    /// (`~/.aere-agents-dev` for a dev build, see [`is_dev_build`]: it never
    /// opens the installed app's database or talks to its daemon).
    pub fn from_env() -> Result<Self> {
        if let Some(home) = env_var("HOME") {
            return Ok(Self::new(PathBuf::from(home)));
        }
        let user_home = std::env::home_dir().context("cannot determine home directory")?;
        Ok(Self::new(user_home.join(if is_dev_build() {
            ".aere-agents-dev"
        } else {
            ".aere-agents"
        })))
    }

    /// The person's settings, agents' API keys among them.
    pub fn config_file(&self) -> PathBuf {
        self.private_dir().join("config.toml")
    }
    /// What only the person and Aere's own programs use: the settings, the
    /// conversations, the app's key, the logs, the agents' browser. In one
    /// folder, because agents are told to keep out of it
    /// (`docs/who-may.md`), and not each of them can be told of single files.
    /// What an agent works with (worktrees, chats, attachments) isn't in it.
    pub fn private_dir(&self) -> PathBuf {
        self.home.join("private")
    }

    pub fn db_file(&self) -> PathBuf {
        self.private_dir().join("aere-agents.db")
    }
    pub fn run_dir(&self) -> PathBuf {
        self.home.join("run")
    }
    /// The daemon socket. Unix socket paths are limited to ~104 bytes on
    /// macOS, so deep data homes fall back to a short per-user directory
    /// (`/tmp/aere-agents-<user>/<hash>.sock`) keyed by the home path.
    ///
    /// On Windows it is a named pipe, `\\.\pipe\aere-agentsd-<hash>`, keyed
    /// by the home path the same way (`loft_client::local`).
    pub fn socket_file(&self) -> PathBuf {
        if cfg!(windows) {
            let home = self.home.to_string_lossy().to_lowercase();
            return PathBuf::from(format!(
                r"\\.\pipe\aere-agentsd-{:016x}",
                fnv1a(home.as_bytes())
            ));
        }
        let preferred = self.run_dir().join("aere-agentsd.sock");
        if preferred.as_os_str().len() < MAX_SOCKET_PATH {
            return preferred;
        }
        short_socket_dir().join(format!(
            "{:016x}.sock",
            fnv1a(self.home.as_os_str().as_encoded_bytes())
        ))
    }

    /// Directory holding the socket (created by [`Paths::ensure_dirs`]).
    pub fn socket_dir(&self) -> PathBuf {
        if cfg!(windows) {
            // A named pipe lives in no folder of ours.
            return self.run_dir();
        }
        self.socket_file()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.run_dir())
    }
    pub fn lock_file(&self) -> PathBuf {
        self.run_dir().join("aere-agentsd.lock")
    }
    /// The key the person's own programs show the daemon. New each time the
    /// daemon starts, readable by the person alone (`loft_client::key`).
    pub fn app_key_file(&self) -> PathBuf {
        self.private_dir().join("app.key")
    }
    /// The login shell's environment as it was read last, for a quick start.
    pub fn login_env_file(&self) -> PathBuf {
        self.private_dir().join("login-env.json")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.private_dir().join("logs")
    }
    /// Whose login item Aere recorded for start-at-login.
    pub fn login_item_file(&self) -> PathBuf {
        login::state_file(&self.private_dir())
    }
    /// Downloaded models (speech, transcript cleanup).
    pub fn models_dir(&self) -> PathBuf {
        self.home.join("models")
    }
    pub fn worktrees_dir(&self) -> PathBuf {
        self.home.join("worktrees")
    }

    /// Chats (threads without a project) live here, each in a folder of its
    /// own; the folder itself is the built-in "Chats" project.
    pub fn chats_dir(&self) -> PathBuf {
        self.home.join("chats")
    }

    /// Deleted threads' worktrees that had changes nobody committed.
    pub fn kept_dir(&self) -> PathBuf {
        self.home.join("kept")
    }

    /// Where projects without a folder work: one for each that Aere makes, and
    /// in it one for each of its threads.
    pub fn scratch_dir(&self) -> PathBuf {
        self.home.join("scratch")
    }

    /// New repositories (made from a name) live here, a folder each.
    pub fn projects_dir(&self) -> PathBuf {
        self.home.join("projects")
    }

    /// Images uploaded with messages.
    pub fn attachments_dir(&self) -> PathBuf {
        self.home.join("attachments")
    }

    /// The agents' own programs, those Aere downloaded: a folder for each.
    /// Agents may read it, or they couldn't run.
    pub fn agents_dir(&self) -> PathBuf {
        self.home.join("agents")
    }

    /// Colour themes the user (or an agent) added.
    pub fn themes_dir(&self) -> PathBuf {
        self.home.join("themes")
    }

    /// Web access: the browsers that are signed in, their secrets as hashes
    /// (private, 0700; see ADR-0016).
    pub fn web_dir(&self) -> PathBuf {
        self.private_dir().join("web")
    }

    /// What agents and the person write down for later chats (private;
    /// `crates/aere-notes`).
    pub fn notes_dir(&self) -> PathBuf {
        self.private_dir().join("notes")
    }

    /// What the person gave each project for its agents (private;
    /// `crates/aere-kit`).
    pub fn kits_dir(&self) -> PathBuf {
        self.private_dir().join("kits")
    }

    /// Copies of projects' skills and instructions. Agents read them.
    pub fn skills_dir(&self) -> PathBuf {
        self.home.join("skills")
    }

    /// What the programs of projects' plugins keep between their starts.
    pub fn plugin_data_dir(&self) -> PathBuf {
        self.home.join("plugin-data")
    }

    /// What agents made for the person, with their comments (private;
    /// `crates/aere-artifacts`).
    pub fn artifacts_file(&self) -> PathBuf {
        self.private_dir().join("artifacts.db")
    }

    /// Where agents' programs are asked something for no thread (private).
    pub fn asks_dir(&self) -> PathBuf {
        self.private_dir().join("ask")
    }

    /// Other machines and the person's iPhone: this machine's key and who was
    /// allowed in (private; `crates/aere-door`).
    pub fn door_dir(&self) -> PathBuf {
        self.private_dir().join("door")
    }

    /// What those machines sent with a message. Agents read it.
    pub fn received_dir(&self) -> PathBuf {
        self.home.join("received")
    }

    /// Ephemeral out-of-band secrets submitted by the user for local commands
    /// (private, 0700 on Unix; swept on daemon startup).
    pub fn secrets_dir(&self) -> PathBuf {
        self.run_dir().join("secrets")
    }

    /// The folders in here that the person can't have agents work in: Aere
    /// keeps, runs or cleans up what is in them. The others hold what is the
    /// person's own (`projects/`, `kept/`, `received/`). A new folder of
    /// Aere's goes in here too.
    pub fn own_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.private_dir(),
            self.run_dir(),
            self.models_dir(),
            self.worktrees_dir(),
            self.chats_dir(),
            self.scratch_dir(),
            self.attachments_dir(),
            self.agents_dir(),
            self.themes_dir(),
            self.skills_dir(),
            self.plugin_data_dir(),
            self.home.join("bin"),
            self.home.join("icons"),
        ]
    }

    /// Create the directory layout. `private/` and `run/` are the person's
    /// alone (0700).
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [&self.home, &self.logs_dir()] {
            std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        // The user's only: it holds every conversation, agents' API keys
        // (`config.toml`), logs and worktrees, and its files are made with
        // the usual modes (readable by the other accounts on the computer).
        // Best effort: a home someone set up elsewhere may not be ours to
        // change.
        let _ = set_mode(&self.home, 0o700);
        for dir in [self.private_dir(), self.run_dir(), self.socket_dir()] {
            std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
            set_mode(&dir, 0o700)?;
        }
        // A search over a folder above, and a project that holds the home,
        // leave out what is in it.
        for name in [".ignore", ".gitignore"] {
            let file = self.private_dir().join(name);
            if !file.exists() {
                std::fs::write(&file, "*\n")
                    .with_context(|| format!("write {}", file.display()))?;
            }
        }
        Ok(())
    }
}

/// A folder of the temporary directory for this user's files alone:
/// `<temp>/<name>`, made 0700, or, when it is already there, checked to be
/// a real folder of this user's (and made 0700). On Linux the temporary
/// directory is `/tmp`, shared by every account: another one could make the
/// folder first, or a symlink in its place, and read or replace what we
/// write there. Then this fails instead.
pub fn private_temp_dir(name: &str) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(name);
    private_dir(&dir)?;
    Ok(dir)
}

/// What the files begin with that an agent's program answers in.
pub const ANSWER_FILE: &str = "aere-agents-ask-";

static ASKS_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Where [`ask_dir`] is from now on: the daemon says it once, as it starts.
pub fn set_asks_dir(dir: PathBuf) {
    let _ = ASKS_DIR.set(dir);
}

/// The empty folder an agent's program is asked something in that belongs to
/// no thread (its models, a chat's title). The program takes project settings
/// from where it runs, and those can start others: so it is none that an
/// agent may write in without a question, as the temporary folder is
/// (Codex's sandbox leaves that open). Always the same one, because some
/// programs keep a list of the folders they ran in. (Tests, which never say
/// where it is, have one in the temporary folder.)
pub fn ask_dir() -> std::io::Result<PathBuf> {
    let dir = match ASKS_DIR.get() {
        Some(dir) => dir.clone(),
        None => std::env::temp_dir().join("aere-agents-ask"),
    };
    private_dir(&dir)?;
    empty_but_answers(&dir);
    Ok(dir)
}

/// Takes out all but the answers, which another question may wait for. What
/// can't go stays: another question's program may be writing it.
fn empty_but_answers(dir: &Path) {
    // An answer nobody came for.
    const OLD: std::time::Duration = std::time::Duration::from_secs(60 * 60);
    // (On Windows a link in its place may lead anywhere.)
    let Some(entries) = std::fs::symlink_metadata(dir)
        .ok()
        .filter(|meta| meta.is_dir())
        .and_then(|_| std::fs::read_dir(dir).ok())
    else {
        return;
    };
    for entry in entries.flatten() {
        let is_answer = entry.file_name().to_string_lossy().starts_with(ANSWER_FILE);
        let meta = entry.metadata().ok();
        let is_old = (meta.as_ref())
            .and_then(|meta| meta.modified().ok()?.elapsed().ok())
            .is_some_and(|age| age > OLD);
        if is_answer && !is_old {
            continue;
        }
        let path = entry.path();
        let gone = if meta.is_some_and(|meta| meta.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            // On Windows a link to a folder goes as a folder.
            std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path))
        };
        if gone.is_err() && std::fs::symlink_metadata(&path).is_ok() {
            tracing::warn!("{} stays in the folder to ask in", path.display());
        }
    }
}

/// Writes a program (a script, for the tests' stand-ins) that can be started
/// at once. `cat` writes it, not this process: while a file is open for
/// writing here, a child another thread starts inherits it for a moment, and
/// Linux then refuses to run the file ("Text file busy"). Not over a program
/// that runs: it is written in place.
#[cfg(unix)]
pub fn write_program(path: &Path, text: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut cat = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    // Taken, so that it is closed before the wait.
    let written = cat.stdin.take().map(|mut to| to.write_all(text.as_ref()));
    if !cat.wait()?.success() {
        return Err(std::io::Error::other("the program couldn't be written"));
    }
    written.unwrap_or(Ok(()))
}

/// Whether `dir` is there, a real folder and this user's.
#[cfg(unix)]
pub fn is_own_dir(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    // SAFETY: geteuid has no preconditions and can't fail.
    #[allow(unsafe_code)]
    let me = unsafe { libc::geteuid() };
    std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && meta.uid() == me)
}

/// Where files have no such owner, their folder's rights count.
#[cfg(not(unix))]
pub fn is_own_dir(dir: &Path) -> bool {
    dir.is_dir()
}

/// Opens a file that somebody else may have put there: only a real one. (A
/// pipe in its place would keep whoever opens it waiting.)
pub fn open_real_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut how = std::fs::OpenOptions::new();
    how.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        how.custom_flags(libc::O_NONBLOCK);
    }
    let file = how.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

/// [`private_temp_dir`] for any folder whose parent is safe.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = std::fs::symlink_metadata(dir)?;
        if !is_own_dir(dir) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{} belongs to someone else (or isn't a folder); remove it and try again",
                    dir.display()
                ),
            ));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// macOS `sun_path` is 104 bytes including the NUL; keep a margin.
const MAX_SOCKET_PATH: usize = 100;

fn short_socket_dir() -> PathBuf {
    let user = std::env::var("USER")
        .ok()
        .filter(|u| {
            !u.is_empty()
                && u.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .unwrap_or_else(|| "user".into());
    PathBuf::from("/tmp").join(format!("aere-agents-{user}"))
}

/// Stable, dependency-free 64-bit FNV-1a hash.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("chmod {}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

// ---------------------------------------------------------------------------
// config.toml
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub ui: UiConfig,
    pub harness: HarnessConfigs,
    pub worktrees: WorktreeConfig,
    pub projects: ProjectsConfig,
    pub web: WebConfig,
    pub browser: BrowserConfig,
    pub titles: TitlesConfig,
    pub threads: ThreadsConfig,
    pub voice: VoiceConfig,
    pub agents: AgentsConfig,
    pub updates: UpdatesConfig,
}

/// `[updates]` in config.toml: how Aere Agents looks for a newer release.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct UpdatesConfig {
    /// Check the signed update feed when the engine starts. Off unless asked
    /// for: nothing about updates leaves this computer until it is turned on.
    pub check_automatically: bool,
}

/// `[agents]` in config.toml: how installed agents are looked after.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentsConfig {
    /// Check installed agents and their models by themselves when Settings ▸ AI Agents is shown.
    pub connect_automatically: bool,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            connect_automatically: true,
        }
    }
}

/// `[voice]` in config.toml: dictation into the composer. Speech is turned
/// into text on the daemon's computer by a model downloaded there; nothing
/// is sent anywhere else unless `cleanup` names an agent.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceConfig {
    /// The composer shows a microphone button.
    pub enabled: bool,
    /// How the microphone button and the shortcut record: `toggle` (press
    /// to start, press again to finish) or `hold` (records while held).
    pub mode: String,
    /// One modifier key on its own as the dictation key, by side
    /// (`right_option`, `left_command`, `fn`, …); empty: the `dictate`
    /// shortcut of `[ui.keys]` instead.
    pub key: String,
    /// The speech model (an id from the daemon's catalog); empty = none
    /// chosen yet.
    pub model: String,
    /// What is spoken, as an ISO code (`en`, `de`, …); `auto` = the model
    /// works it out (or its only language).
    pub language: String,
    /// How long a model stays in memory after it was last used:
    /// `immediately`, `2m`, `5m`, `10m`, `15m`, `1h` or `never`.
    pub unload_after: String,
    /// What tidies a transcript before it lands in the composer: `off`,
    /// `local:<model>` (a small model on this computer), or an agent and
    /// model (`claude:haiku`, `codex:<model>`, `opencode:<model>`, …).
    pub cleanup: String,
    /// Added to the cleanup instructions.
    pub cleanup_instructions: String,
    /// Names and terms the speech model should spell right.
    pub words: Vec<String>,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: "toggle".into(),
            key: String::new(),
            model: String::new(),
            language: "auto".into(),
            unload_after: "5m".into(),
            cleanup: "off".into(),
            cleanup_instructions: String::new(),
            words: Vec::new(),
        }
    }
}

impl VoiceConfig {
    /// The picks for `unload_after`, with their labels.
    pub const UNLOAD_CHOICES: [(&'static str, &'static str); 7] = [
        ("immediately", "Right after each use"),
        ("2m", "After 2 minutes"),
        ("5m", "After 5 minutes"),
        ("10m", "After 10 minutes"),
        ("15m", "After 15 minutes"),
        ("1h", "After an hour"),
        ("never", "Keep it loaded"),
    ];

    /// Recording lasts only while the button or the shortcut is held.
    pub fn hold_to_talk(&self) -> bool {
        self.mode.trim() == "hold"
    }

    /// How long an unused model stays loaded; `None` = until the daemon
    /// stops. Anything unknown is the default, five minutes.
    pub fn unload_after(&self) -> Option<std::time::Duration> {
        let mins = |m: u64| Some(std::time::Duration::from_secs(m * 60));
        match self.unload_after.trim() {
            "immediately" => Some(std::time::Duration::ZERO),
            "2m" => mins(2),
            "10m" => mins(10),
            "15m" => mins(15),
            "1h" => mins(60),
            "never" => None,
            _ => mins(5),
        }
    }
}

/// `[threads]` in config.toml: housekeeping for threads.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThreadsConfig {
    /// The mode new threads start in, whichever agent works in them. As
    /// `default_permission_mode` of one agent, which goes before it.
    pub start_in: String,
    /// Delete an archived thread (its conversation, worktree, checkpoints
    /// and attachments) this many days after it was archived; 0 = never.
    pub delete_archived_after_days: u32,
    /// A message to a thread that has sat idle for `compact_idle_minutes`
    /// with at least `compact_min_tokens` in its context compacts the
    /// conversation first: the agent's prompt cache has expired by then, so
    /// the whole context would otherwise be read again at full price. Off
    /// unless asked for: the agent decides when it compacts.
    pub compact_when_idle: bool,
    pub compact_idle_minutes: u32,
    pub compact_min_tokens: u64,
    /// A thread its agent's usage limit stopped carries on by itself when
    /// the limit resets (each thread can also be told to, one at a time).
    pub resume_at_reset: bool,
    /// An agent is nearly out of its plan, or its limit stopped it: `ask`
    /// whether another goes on, or hand the thread over without a question,
    /// to the one with the most left (`most_left`) or to one agent (its
    /// id). The other agent's maker then gets the conversation.
    pub when_low: String,
    /// After each turn, offer the agent's guess at the next message in the
    /// empty composer (Tab takes it). The agent is asked once, the way
    /// thread titles are written. Off unless asked for: it is a request
    /// to the agent that nobody made.
    pub suggest_next: bool,
    /// The agents of chats outside projects share what the person wants
    /// remembered (`docs/agent-tools.md`).
    pub remember_chats: bool,
    /// Tell Codex, as a standing instruction, when to use Aere Agents' own
    /// tools: it keeps the notes they come with from its model. Off unless
    /// asked for. (The line about the person's other machines goes to it
    /// whatever this says, `docs/agents-on-other-machines.md`.)
    pub codex_note: bool,
    /// Quitting the app leaves the engine and its agents running. Off: the
    /// app takes them along.
    pub keep_working: bool,
    /// Prevent idle system sleep while remote devices may open this
    /// computer's projects. The screen may still dim and closing a laptop lid
    /// still sleeps. Off unless asked for.
    pub keep_awake: bool,
    /// Start the engine when the person logs in, while "Stay reachable" is on.
    pub start_at_login: bool,
}

impl Default for ThreadsConfig {
    fn default() -> Self {
        Self {
            start_in: "auto".into(),
            delete_archived_after_days: 0,
            compact_when_idle: false,
            compact_idle_minutes: 60,
            compact_min_tokens: 100_000,
            resume_at_reset: false,
            when_low: "ask".into(),
            suggest_next: false,
            remember_chats: true,
            codex_note: false,
            keep_working: true,
            keep_awake: false,
            start_at_login: false,
        }
    }
}

/// `[titles]` in config.toml: how a new thread gets its name.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct TitlesConfig {
    /// Ask an agent for a short title after the first message; off = the
    /// agent's own title, or the first line of the message. Off unless
    /// asked for: it is a request to the agent that nobody made.
    pub generate: bool,
    /// Which agent writes it: `thread` (the thread's own) or a harness id.
    pub agent: String,
    /// Its model; `auto` = the agent's default.
    pub model: String,
    /// Added to the prompt (style, language, …).
    pub instructions: String,
}

impl Default for TitlesConfig {
    fn default() -> Self {
        Self {
            generate: false,
            agent: "thread".into(),
            model: "auto".into(),
            instructions: String::new(),
        }
    }
}

/// `[browser]` in config.toml: the browser panel.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct BrowserConfig {
    /// What the address bar searches with when words are typed instead of
    /// an address: an engine by name ([`SEARCH_ENGINES`]: `duckduckgo`,
    /// `google`, …) or an address with `%s` where the words go. Unset:
    /// DuckDuckGo.
    pub search: Option<String>,
    /// What a new browser tab opens. Unset: a blank tab.
    pub home: Option<String>,
    /// The Chromium-family browser the daemon runs for the web client's
    /// browser tab (ADR-0017; `~` allowed). Unset: the first of Chrome,
    /// Chromium, Edge or Brave that is installed.
    pub executable: Option<String>,
    /// Agents' pointer and keys move like a person's (curved paths, paced
    /// typing, gliding scrolls): a little slower, and less likely to be
    /// taken for a bot. Unset: on.
    pub human_input: Option<bool>,
    /// The Chrome that was downloaded for agents' pages is kept up to date
    /// (looked up once a day while it is used). Unset: on.
    pub keep_updated: Option<bool>,
}

/// A search engine the address bar can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchEngine {
    /// Its name in `browser.search`.
    pub id: &'static str,
    pub name: &'static str,
    /// Its search address; `{}` stands for the words.
    pub template: &'static str,
}

/// The engines offered by name. The first is the default.
pub const SEARCH_ENGINES: &[SearchEngine] = &[
    SearchEngine {
        id: "duckduckgo",
        name: "DuckDuckGo",
        template: "https://duckduckgo.com/?q={}",
    },
    SearchEngine {
        id: "google",
        name: "Google",
        template: "https://www.google.com/search?q={}",
    },
    SearchEngine {
        id: "bing",
        name: "Bing",
        template: "https://www.bing.com/search?q={}",
    },
    SearchEngine {
        id: "brave",
        name: "Brave Search",
        template: "https://search.brave.com/search?q={}",
    },
    SearchEngine {
        id: "kagi",
        name: "Kagi",
        template: "https://kagi.com/search?q={}",
    },
    SearchEngine {
        id: "ecosia",
        name: "Ecosia",
        template: "https://www.ecosia.org/search?q={}",
    },
    SearchEngine {
        id: "startpage",
        name: "Startpage",
        template: "https://www.startpage.com/sp/search?query={}",
    },
];

/// A search address of the user's own, as a template with `{}` for the
/// words: an `http(s)` address with `%s` (or `{}`) in it. `None` if it
/// isn't one.
pub fn custom_search_template(text: &str) -> Option<String> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let web = lower.starts_with("https://") || lower.starts_with("http://");
    let template = if text.contains("%s") {
        text.replacen("%s", "{}", 1)
    } else {
        text.to_owned()
    };
    (web && !text.contains(char::is_whitespace) && template.contains("{}")).then_some(template)
}

impl BrowserConfig {
    /// The engine `search` names; unset names the default. `None` when it
    /// holds an address of the user's own (or nothing usable).
    pub fn search_engine(&self) -> Option<&'static SearchEngine> {
        match self.search.as_deref().map(str::trim) {
            None | Some("") => SEARCH_ENGINES.first(),
            Some(name) => SEARCH_ENGINES
                .iter()
                .find(|engine| engine.id.eq_ignore_ascii_case(name)),
        }
    }

    /// The address to search with; `{}` stands for the words. Something
    /// unusable in `search` falls back to the default engine.
    pub fn search_template(&self) -> String {
        if let Some(engine) = self.search_engine() {
            return engine.template.to_owned();
        }
        self.search
            .as_deref()
            .and_then(custom_search_template)
            .unwrap_or_else(|| SEARCH_ENGINES[0].template.to_owned())
    }

    /// Whether agents' input is human-like (`human_input`, on by default).
    pub fn human_input(&self) -> bool {
        self.human_input.unwrap_or(true)
    }

    /// Whether the downloaded Chrome is kept up to date (`keep_updated`,
    /// on by default).
    pub fn keep_updated(&self) -> bool {
        self.keep_updated.unwrap_or(true)
    }

    /// The address a new tab opens, if one is set.
    pub fn home(&self) -> Option<&str> {
        self.home
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
    }
}

/// `[web]` in config.toml: Aere Agents in a browser, served by the daemon
/// (ADR-0016). Off by default, and local-only unless told otherwise.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct WebConfig {
    pub enabled: bool,
    /// Network access: listen on every interface, plain HTTP allowed, and
    /// take connections only from private networks (the local network, a
    /// VPN on a private range, this computer). Overrides `bind`.
    pub network: bool,
    /// The address the pairing link uses (`127.0.0.1`, a local network
    /// address, a name from `allowed_hosts`). Unset: the local network's
    /// with network access, else the listener's.
    pub link_host: Option<String>,
    /// The address to listen on: an IP (`127.0.0.1`, `::1`, a local
    /// network address, `0.0.0.0`) or `localhost`.
    pub bind: String,
    /// `0` picks a free port.
    pub port: u16,
    /// PEM certificate chain and private key; both or neither (`~` allowed).
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
    /// Serve plain HTTP on a non-loopback address. Anyone on that network
    /// can read the traffic; meant only for a link that is already
    /// encrypted (a VPN interface).
    pub allow_insecure_remote: bool,
    /// Extra names browsers may reach the listener by (the `Host` header),
    /// e.g. a reverse proxy's hostname.
    pub allowed_hosts: Vec<String>,
    /// How long a paired browser stays signed in.
    pub session_days: u32,
    /// Let browser sessions open terminals (a shell on this machine).
    /// Unset: yes while only this machine can reach the listener (a
    /// loopback address and no extra host names), no once others can.
    pub allow_terminal: Option<bool>,
    /// Let browser sessions use the daemon's browser: pages loaded on this
    /// machine, with its network and the logins kept in that browser.
    /// Unset: as for terminals.
    pub allow_browser: Option<bool>,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            network: false,
            link_host: None,
            bind: "127.0.0.1".into(),
            port: WebConfig::DEFAULT_PORT,
            tls_cert: None,
            tls_key: None,
            allow_insecure_remote: false,
            allowed_hosts: Vec::new(),
            session_days: 30,
            allow_terminal: None,
            allow_browser: None,
        }
    }
}

/// A `[web]` section that passed the safety rules: where to listen and how.
#[derive(Debug, Clone, PartialEq)]
pub struct WebPlan {
    pub addr: std::net::SocketAddr,
    /// Certificate chain and key files when serving HTTPS.
    pub tls: Option<(PathBuf, PathBuf)>,
    /// Plain HTTP on a non-loopback address, explicitly allowed.
    pub insecure_remote: bool,
    pub allowed_hosts: Vec<String>,
    pub session_ttl: Duration,
    pub allow_terminal: bool,
    pub allow_browser: bool,
    /// Network access: connections from public addresses are dropped.
    pub private_peers_only: bool,
    /// The address the pairing link uses, if one was chosen.
    pub link_host: Option<String>,
}

impl WebPlan {
    /// Only this machine can reach the listener: a loopback address, and no
    /// proxy names in front of it.
    pub fn local_only(&self) -> bool {
        self.addr.ip().is_loopback() && self.allowed_hosts.is_empty()
    }
}

impl WebConfig {
    pub const DEFAULT_PORT: u16 = 4780;

    /// Check the section against the safety rules. A non-loopback address
    /// is refused unless TLS is configured or `allow_insecure_remote` is set.
    pub fn plan(&self) -> Result<WebPlan, String> {
        let bind = if self.network {
            "0.0.0.0"
        } else {
            self.bind.trim()
        };
        let ip: std::net::IpAddr = if bind.eq_ignore_ascii_case("localhost") {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            bind.trim_start_matches('[')
                .trim_end_matches(']')
                .parse()
                .map_err(|_| format!("`{bind}` isn't an IP address"))?
        };
        let file = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(expand_tilde)
        };
        let tls = match (file(&self.tls_cert), file(&self.tls_key)) {
            (Some(cert), Some(key)) => Some((cert, key)),
            (None, None) => None,
            _ => return Err("TLS needs both a certificate and a key".into()),
        };
        let insecure_remote = !ip.is_loopback() && tls.is_none();
        // Network access is plain HTTP on private networks: as private as
        // the network itself (a VPN is encrypted; a home network is only as
        // safe as who is on it).
        if insecure_remote && !self.allow_insecure_remote && !self.network {
            return Err(format!(
                "{ip} is reachable from other machines: add a TLS certificate, \
                 or set allow_insecure_remote"
            ));
        }
        let mut allowed_hosts = Vec::new();
        for host in &self.allowed_hosts {
            let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
            let valid = !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
            if !valid {
                return Err(format!("`{host}` isn't a host name"));
            }
            allowed_hosts.push(host);
        }
        let mut plan = WebPlan {
            addr: std::net::SocketAddr::new(ip, self.port),
            tls,
            insecure_remote,
            allowed_hosts,
            session_ttl: Duration::from_secs(u64::from(self.session_days.clamp(1, 365)) * 86_400),
            allow_terminal: false,
            allow_browser: false,
            private_peers_only: self.network,
            link_host: self
                .link_host
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_ascii_lowercase),
        };
        // A shell, or a browser on this machine, is as much as this
        // machine's own user can already do, so both come with a local-only
        // listener. Reachable from elsewhere, they have to be asked for.
        plan.allow_terminal = self.allow_terminal.unwrap_or(plan.local_only());
        plan.allow_browser = self.allow_browser.unwrap_or(plan.local_only());
        Ok(plan)
    }
}

/// An address on a private network: this computer, or the local network
/// (RFC 1918, IPv6 unique-local and link-local). What network access takes
/// connections from, and listens on.
pub fn is_private_address(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_address(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
    }
}

/// Where `path` really is (links followed), written as the rest of the
/// system writes it. On Windows `std`'s `canonicalize` puts `\\?\` before the
/// drive letter: people don't write paths that way, and many programs refuse
/// them. Use this for any path that is stored, shown or handed on.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain_path)
}

/// `path` without Windows' `\\?\` before a drive letter. Other such paths
/// (network shares) and other systems' are left as they are.
pub fn plain_path(path: PathBuf) -> PathBuf {
    if cfg!(windows)
        && let Some(rest) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    path
}

/// `~` and `~/…` (on Windows also `~\…`) resolved against the user's home
/// folder.
pub fn expand_tilde(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => std::env::home_dir().unwrap_or_else(|| PathBuf::from(path)),
        Some(rest) if rest.starts_with(std::path::is_separator) => std::env::home_dir()
            .map(|home| home.join(rest.trim_start_matches(std::path::is_separator)))
            .unwrap_or_else(|| PathBuf::from(path)),
        _ => PathBuf::from(path),
    }
}

/// `[projects]` in config.toml.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectsConfig {
    /// Where Add Project starts browsing and where clones go (`~`
    /// allowed); unset = the home folder.
    pub base_dir: Option<String>,
    /// Where new projects (made from a name) go; unset =
    /// `~/.aere-agents/projects`.
    pub new_dir: Option<String>,
    /// A project's coordinator may answer another project's without asking
    /// the person first.
    pub answer_others: bool,
}

/// `[worktrees]` in config.toml (PLAN §5.2).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorktreeConfig {
    /// New threads: `ask` (pick per thread, local preselected) | `local` |
    /// `worktree`.
    pub mode: String,
    /// Branch prefix for worktree branches.
    pub branch_prefix: String,
    /// A worktree whose work is already in its base branch: `off` (it
    /// stays until the thread is archived) | `offer` (the thread offers to
    /// clean it up) | `auto` (cleaned up once the thread is idle).
    pub cleanup: String,
    /// Cleaning up also deletes the thread's local branch (its last commit
    /// is kept on the thread, to restore it).
    pub delete_branch: bool,
    /// …and the branch on the remote, once its pull request is merged and
    /// the remote branch is where the thread pushed it. Only when the user
    /// cleans up by hand: nothing remote is deleted automatically.
    pub delete_remote_branch: bool,
    /// Archive the thread after cleaning up (otherwise it stays, and its
    /// next message gets a new worktree).
    pub archive_after_cleanup: bool,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            mode: "ask".into(),
            branch_prefix: "aere".into(),
            cleanup: "offer".into(),
            delete_branch: true,
            delete_remote_branch: false,
            archive_after_cleanup: false,
        }
    }
}

impl WorktreeConfig {
    /// `cleanup = "auto"`.
    pub fn cleans_up_automatically(&self) -> bool {
        self.cleanup == "auto"
    }

    /// Anything but `cleanup = "off"`.
    pub fn cleans_up(&self) -> bool {
        self.cleanup != "off"
    }
}

/// Appearance settings (`[ui]` in config.toml). Reloaded live by the app.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiConfig {
    /// `system` | `light` | `dark`
    pub theme: String,
    /// Colour theme: a built-in id (`paper`, `loft`, …) or `custom:<file>`
    /// for one in `~/.aere-agents/themes/`.
    pub palette: String,
    /// `soft` | `normal` | `high`: how strongly borders and secondary text
    /// stand out.
    pub contrast: String,
    /// Accent color as `#rrggbb`; `None` = theme default.
    pub accent: Option<String>,
    /// UI font family; `None` = the app's own, Inter.
    pub font_family: Option<String>,
    /// Monospace font family for code and tool output; `None` = the app's
    /// own, JetBrains Mono.
    pub mono_font_family: Option<String>,
    /// Base UI font size in px.
    pub font_size: f32,
    /// Monospace font size in px.
    pub mono_font_size: f32,
    /// `comfortable` | `compact`
    pub density: String,
    /// Max width of the conversation column in px.
    pub content_width: f32,
    /// How large the chats are drawn, from 0.75 to 2 (⌘+ and ⌘−).
    pub chat_zoom: f32,
    /// What this app has beyond the Mac's Aere Agents: the panel's tabs beside a chat, the buttons under an answer, worktrees and pull
    /// requests, pins, the microphone, and their commands and shortcuts.
    pub extras: bool,
    /// Calm down transitions, pulses and looping motion.
    pub reduce_motion: bool,
    /// Shortcuts changed from their defaults: shortcut id → keys
    /// (`"cmd-shift-t"`; `""` turns it off).
    pub keys: std::collections::BTreeMap<String, String>,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            palette: "paper".into(),
            contrast: "normal".into(),
            accent: None,
            font_family: None,
            mono_font_family: None,
            font_size: 14.0,
            mono_font_size: 12.5,
            density: "comfortable".into(),
            content_width: 780.0,
            chat_zoom: 1.0,
            extras: false,
            reduce_motion: false,
            keys: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct HarnessConfigs {
    pub claude: HarnessConfig,
    pub codex: HarnessConfig,
    pub opencode: HarnessConfig,
    pub antigravity: HarnessConfig,
    pub kiro: HarnessConfig,
    pub copilot: HarnessConfig,
    /// User-defined ACP agents (`[[harness.acp]]` in `config.toml`).
    #[serde(default)]
    pub acp: Vec<CustomAcpConfig>,
}

/// A custom ACP-compatible agent configured under `[[harness.acp]]`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct CustomAcpConfig {
    /// Unique harness id (e.g. `"goose"`, `"aider-acp"`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Executable name on PATH or absolute path.
    pub command: String,
    /// Arguments that launch the ACP stdio server.
    pub args: Vec<String>,
    /// Extra environment variables passed to this agent.
    pub env: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(from = "RawHarnessConfig")]
pub struct HarnessConfig {
    /// `"auto"` = resolve from the login-shell `PATH`.
    pub path: String,
    /// `"auto"` = the harness's own default model.
    pub default_model: String,
    /// One of the canonical modes: `"auto"` is the agent's own mode for
    /// working by itself, or what it has by itself if it lists none.
    /// `"harness-default"` = always what it has by itself. `None`: as
    /// `threads.start_in` says for all of them.
    pub default_permission_mode: Option<String>,
    /// Reasoning effort for new threads; `"auto"` = the model's default.
    pub default_effort: String,
    /// Global default model for project coordinators (`None` = automatic / agent default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_model: Option<String>,
    /// Global default live effort for project coordinators (`None` = model default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_effort: Option<String>,
    /// Global default model for project threads (`None` = automatic / agent default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_model: Option<String>,
    /// Global default live effort for project threads (`None` = model default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_effort: Option<String>,
    /// The agent's process is ended once its thread has had nothing to do
    /// for this long, and started again, with the same conversation, by the
    /// next message; 0 = never.
    pub idle_timeout_minutes: u64,
    /// Whether `idle_timeout_minutes` was explicitly set in config (even to
    /// the default value of 10), so automatic post-report resting for project
    /// threads does not override an explicit user setting.
    pub idle_timeout_explicit: bool,
    pub extra_args: Vec<String>,
    /// Off: the agent is hidden from pickers (its threads keep working).
    pub enabled: bool,
    /// Extra environment variables for the agent's processes.
    pub env: std::collections::BTreeMap<String, String>,
    /// Models left out of the pickers.
    pub hidden_models: Vec<String>,
}

impl HarnessConfig {
    /// Default idle timeout in minutes when `idle_timeout_minutes` is omitted.
    pub const DEFAULT_IDLE_TIMEOUT_MINUTES: u64 = 10;
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            path: "auto".into(),
            default_model: "auto".into(),
            default_permission_mode: None,
            default_effort: "auto".into(),
            coordinator_model: None,
            coordinator_effort: None,
            threads_model: None,
            threads_effort: None,
            idle_timeout_minutes: Self::DEFAULT_IDLE_TIMEOUT_MINUTES,
            idle_timeout_explicit: false,
            extra_args: Vec::new(),
            enabled: true,
            env: Default::default(),
            hidden_models: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct RawHarnessConfig {
    path: String,
    default_model: String,
    default_permission_mode: Option<String>,
    default_effort: String,
    coordinator_model: Option<String>,
    coordinator_effort: Option<String>,
    threads_model: Option<String>,
    threads_effort: Option<String>,
    idle_timeout_minutes: Option<u64>,
    extra_args: Vec<String>,
    enabled: bool,
    env: std::collections::BTreeMap<String, String>,
    hidden_models: Vec<String>,
}

impl Default for RawHarnessConfig {
    fn default() -> Self {
        let d = HarnessConfig::default();
        Self {
            path: d.path,
            default_model: d.default_model,
            default_permission_mode: d.default_permission_mode,
            default_effort: d.default_effort,
            coordinator_model: d.coordinator_model,
            coordinator_effort: d.coordinator_effort,
            threads_model: d.threads_model,
            threads_effort: d.threads_effort,
            idle_timeout_minutes: None,
            extra_args: d.extra_args,
            enabled: d.enabled,
            env: d.env,
            hidden_models: d.hidden_models,
        }
    }
}

impl From<RawHarnessConfig> for HarnessConfig {
    fn from(raw: RawHarnessConfig) -> Self {
        Self {
            path: raw.path,
            default_model: raw.default_model,
            default_permission_mode: raw.default_permission_mode,
            default_effort: raw.default_effort,
            coordinator_model: raw.coordinator_model,
            coordinator_effort: raw.coordinator_effort,
            threads_model: raw.threads_model,
            threads_effort: raw.threads_effort,
            idle_timeout_minutes: raw
                .idle_timeout_minutes
                .unwrap_or(Self::DEFAULT_IDLE_TIMEOUT_MINUTES),
            idle_timeout_explicit: raw.idle_timeout_minutes.is_some(),
            extra_args: raw.extra_args,
            enabled: raw.enabled,
            env: raw.env,
            hidden_models: raw.hidden_models,
        }
    }
}

impl Config {
    /// Load `config.toml`; a missing file yields defaults.
    pub fn load(paths: &Paths) -> Result<Self> {
        Self::load_file(&paths.config_file())
    }

    /// Load a config file; a missing file yields defaults.
    pub fn load_file(file: &Path) -> Result<Self> {
        match std::fs::read_to_string(file) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("parse {}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", file.display())),
        }
    }
}

/// Per-project settings in `<repo>/.aere-agents/config.toml` (PLAN §5.2),
/// meant to be committed so the whole team gets them.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectConfig {
    pub worktree: ProjectWorktreeConfig,
    /// Commands the project runs often (`[[actions]]`), in the order
    /// written: buttons on a thread and command-palette entries.
    pub actions: Vec<ProjectAction>,
    /// Verification gates (`[[verify]]`) run against a thread's working tree
    /// (e.g. `cargo clippy`, `npm test`), with pass/fail reporting and 1-click
    /// fix prompts.
    #[serde(default)]
    pub verify: Vec<VerifyCheck>,
}

/// One `[[verify]]` verification gate in `.aere-agents/config.toml`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct VerifyCheck {
    pub name: String,
    pub command: String,
}

/// One `[[actions]]` entry: a command run in a terminal tab in the
/// thread's folder. An entry without a name or a command is left out
/// ([`ProjectConfig::parse`]) rather than spoiling the rest of the file.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectAction {
    /// What the button and the terminal tab say ("Dev"). Actions are told
    /// apart by it.
    pub name: String,
    /// Typed into the login shell (`npm run dev`).
    pub command: String,
    /// A Lucide icon name (`play`, `flask-conical`); the UI picks one
    /// when it is missing or not one it has.
    pub icon: Option<String>,
    /// Shown in the browser panel once the command has started
    /// (`http://localhost:3000`).
    pub preview_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectWorktreeConfig {
    /// Shell command run in a new worktree before the agent starts
    /// (e.g. `npm install`).
    pub setup: Option<String>,
    /// Untracked files to copy into new worktrees: paths relative to the
    /// repo, `*`/`?` wildcards in the last component (`.env*`,
    /// `config/*.local.json`).
    pub copy: Vec<String>,
}

impl Default for ProjectWorktreeConfig {
    fn default() -> Self {
        Self {
            setup: None,
            copy: vec![".env*".into()],
        }
    }
}

impl ProjectConfig {
    /// `<root>/.aere-agents/config.toml`; missing or invalid → defaults.
    pub fn load(root: &Path) -> Self {
        let file = root.join(".aere-agents").join("config.toml");
        match std::fs::read_to_string(&file) {
            Ok(text) => Self::parse(&text).unwrap_or_else(|err| {
                tracing::warn!(file = %file.display(), %err, "invalid project config");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// The config a file's text holds, its actions tidied: names, commands
    /// and optional values trimmed, entries without a name or a command
    /// dropped, and of two with the same name (whatever the case) the
    /// first kept.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let mut cfg: Self = toml::from_str(text)?;
        let mut seen = std::collections::HashSet::new();
        let filled = |v: Option<String>| v.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        cfg.actions = cfg
            .actions
            .into_iter()
            .filter_map(|a| {
                // Typed into a live shell, where a tab or another control
                // character is a key: a tab is typed as a space, and a
                // command with any other but a line's end is left out.
                let (name, command) = (a.name.trim(), a.command.trim().replace('\t', " "));
                let keep = !name.is_empty()
                    && !command.is_empty()
                    && !command.chars().any(|c| c.is_control() && c != '\n')
                    && seen.insert(name.to_lowercase());
                keep.then(|| ProjectAction {
                    name: name.to_owned(),
                    command,
                    icon: filled(a.icon),
                    preview_url: filled(a.preview_url),
                })
            })
            .collect();
        let mut seen_verify = std::collections::HashSet::new();
        cfg.verify = cfg
            .verify
            .into_iter()
            .filter_map(|v| {
                let (name, command) = (v.name.trim(), v.command.trim());
                let keep = !name.is_empty()
                    && !command.is_empty()
                    && seen_verify.insert(name.to_lowercase());
                keep.then(|| VerifyCheck {
                    name: name.to_owned(),
                    command: command.to_owned(),
                })
            })
            .collect();
        Ok(cfg)
    }
}

/// A value written by the settings UI.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    Str(String),
    Float(f64),
    /// A whole number (a port).
    Int(i64),
    Bool(bool),
    List(Vec<String>),
    /// A table of strings (e.g. environment variables).
    Map(Vec<(String, String)>),
    /// Remove the key (back to the default).
    Unset,
}

/// A new file that only this user can read, from its first moment.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    // Left by a process of the same number that was killed.
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// Replace `path` with a file only this user can read, whole or not at all.
/// One writer at a time: the caller holds a lock.
pub fn replace_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let written = write_private(&tmp, bytes).and_then(|()| rename_over(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// `rename`. On Windows a virus scanner, an indexer or another reader may hold
/// the file that is there for a moment: it is tried again for a few seconds,
/// with a short back-off, and a transient access denial counts as held.
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    /// Access denied, sharing violation, lock violation.
    const HELD: [i32; 3] = [5, 32, 33];
    const TRIES: u32 = 400;
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(err)
                if cfg!(windows)
                    && tries < TRIES
                    && (err.kind() == std::io::ErrorKind::PermissionDenied
                        || err.raw_os_error().is_some_and(|code| HELD.contains(&code))) =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(u64::from(tries.min(10))));
            }
            done => return done,
        }
    }
}

/// Has what was just written to `file` on the disk, also after a power cut, as
/// far as this system can.
pub fn settle(file: &Path) {
    let on_disk = |file: std::io::Result<std::fs::File>| {
        if let Err(err) = file.and_then(|file| file.sync_all())
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::debug!(%err, "a file isn't on the disk yet");
        }
    };
    on_disk(std::fs::File::options().write(true).open(file));
    // (Its name is in the folder.)
    #[cfg(unix)]
    if let Some(folder) = file.parent() {
        on_disk(std::fs::File::open(folder));
    }
}

/// Set one key in `config.toml` (e.g. `["ui", "theme"]`), keeping the rest
/// of the file — comments and formatting included — as the user wrote it.
pub fn write_setting(paths: &Paths, key: &[&str], value: SettingValue) -> Result<()> {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let file = paths.config_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("read {}", file.display())),
    };
    let edited =
        edit_setting(&text, key, value).with_context(|| format!("edit {}", file.display()))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    Ok(replace_keeping_mode(&file, edited.as_bytes())?)
}

/// Write-then-rename so a crash never leaves a truncated file: a temporary
/// file of this write's own, keeping the file's mode (one made private stays
/// so, and a new one is).
pub fn replace_keeping_mode(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".{}-{n}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let written = write_private(&tmp, bytes)
        .and_then(|()| match std::fs::metadata(file) {
            Ok(meta) => std::fs::set_permissions(&tmp, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| rename_over(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// One settings change at a time in this process: each reads the file,
/// edits it and writes it back, so two at once would lose one of them
/// (agents' tool calls run side by side).
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`write_setting`] on the text of a config file: the text with one key
/// set, the rest as it was.
pub fn edit_setting(text: &str, key: &[&str], value: SettingValue) -> Result<String> {
    use toml_edit::{DocumentMut, Item, Table, value as v};
    let mut doc: DocumentMut = text.parse().context("parse the config")?;
    let (last, tables) = key.split_last().context("empty key")?;
    let mut table = doc.as_table_mut();
    for name in tables {
        let entry = table.entry(name).or_insert(Item::Table(Table::new()));
        table = entry
            .as_table_mut()
            .with_context(|| format!("`{name}` is not a table"))?;
    }
    match value {
        SettingValue::Str(s) => {
            table.insert(last, v(s));
        }
        SettingValue::Float(f) => {
            // Whole numbers stay floats (`14.0`) so serde reads them as f32.
            table.insert(last, v(f));
        }
        SettingValue::Int(n) => {
            table.insert(last, v(n));
        }
        SettingValue::Bool(b) => {
            table.insert(last, v(b));
        }
        SettingValue::List(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(item);
            }
            table.insert(last, v(array));
        }
        SettingValue::Map(pairs) => {
            let mut inline = toml_edit::InlineTable::new();
            for (k, val) in pairs {
                inline.insert(&k, val.into());
            }
            table.insert(last, v(inline));
        }
        SettingValue::Unset => {
            table.remove(last);
        }
    }
    Ok(doc.to_string())
}

// ---------------------------------------------------------------------------
// Login-shell environment (macOS GUI apps don't inherit the shell PATH)
// ---------------------------------------------------------------------------

/// Captures `$SHELL -l -i -c 'env -0'` with a timeout, falling back to the
/// current environment plus well-known binary directories.
///
/// On Windows there is no login shell to ask: programs see the user's PATH
/// whoever starts them, so this process's environment is the one.
pub fn capture_login_env(timeout: Duration) -> HashMap<String, String> {
    let mut env = process_env();
    if cfg!(windows) {
        // Windows' variable names aren't case-sensitive: one `PATH` key,
        // whatever its spelling here (`Path` is usual).
        if let Some(key) = env.keys().find(|k| k.eq_ignore_ascii_case("PATH")).cloned() {
            let path = env.remove(&key).unwrap_or_default();
            env.insert("PATH".into(), with_fallback_dirs(&path));
        }
        return env;
    }
    match run_login_shell_env(timeout) {
        Ok(mut captured) if captured.contains_key("PATH") => {
            forget_session(&mut captured);
            env.extend(captured);
        }
        Ok(_) => tracing::warn!("login shell env had no PATH; using fallback"),
        Err(err) => tracing::warn!(%err, "login shell env capture failed; using fallback"),
    }
    let path = env.get("PATH").cloned().unwrap_or_default();
    env.insert("PATH".into(), with_fallback_dirs(&stable_path_var(&path)));
    env
}

/// This process's environment, for the processes it starts in folders of
/// their own: without `PWD` and `OLDPWD`, nor the thread and the key of an
/// agent this process may have been started by.
pub fn process_env() -> HashMap<String, String> {
    let mut env = std::env::vars().collect();
    forget_session(&mut env);
    env
}

/// What belongs to the shell or the agent an environment was taken from, not
/// to the programs it is passed on to.
fn forget_session(env: &mut HashMap<String, String>) {
    forget_working_dir(env);
    for name in [
        THREAD_ENV,
        SESSION_PASS_ENV,
        "AGENTLOFT_THREAD_ID",
        "AGENTLOFT_SESSION_PASS",
    ] {
        env.remove(name);
    }
}

/// `PWD` and `OLDPWD` name the folder of the shell they were captured from.
/// Passed on, they contradict a child's real working directory, and some
/// CLIs believe them over it: OpenCode's `opencode run` asks its background
/// service for `$PWD`, which fails (`UnexpectedStatus: 500`) when that
/// folder can't be read. Shells set both again when they start.
fn forget_working_dir(env: &mut HashMap<String, String>) {
    env.remove("PWD");
    env.remove("OLDPWD");
}

/// `PATH` with fnm's per-session directories resolved (see [`stable_path`]),
/// so Node-based CLIs keep finding `node` after that shell is gone.
fn stable_path_var(path: &str) -> String {
    path.split(PATH_SEPARATOR)
        .map(|dir| {
            if dir.contains("fnm_multishells") {
                canonicalize(dir)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| dir.to_owned())
            } else {
                dir.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(&PATH_SEPARATOR.to_string())
}

fn run_login_shell_env(timeout: Duration) -> Result<HashMap<String, String>> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut cmd = std::process::Command::new(&shell);
    cmd.args(["-l", "-i", "-c", "env -0"]);
    printed_env(&mut cmd, timeout).with_context(|| format!("run {shell}"))
}

/// The environment that `cmd` prints (as `env -0` does).
// Runs a shell: never in a browser, so std's clock is fine here.
#[allow(clippy::disallowed_methods)]
fn printed_env(
    cmd: &mut std::process::Command,
    timeout: Duration,
) -> Result<HashMap<String, String>> {
    use std::io::Read;
    use std::process::Stdio;

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let mut stdout = child.stdout.take().context("no stdout")?;
    let (read, reading) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut part = [0; 8192];
        while let Ok(n @ 1..) = stdout.read(&mut part) {
            if read.send(part[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let deadline = std::time::Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("login shell timed out after {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // To the end, but a program that the shell's own files started can hold
    // the output open for as long as it runs. All of it was written by now.
    let mut buf = Vec::new();
    while let Ok(part) = reading.recv_timeout(Duration::from_secs(1)) {
        buf.extend(part);
    }
    Ok(parse_env_nul(&buf))
}

fn parse_env_nul(buf: &[u8]) -> HashMap<String, String> {
    buf.split(|b| *b == 0)
        .filter_map(|entry| {
            let entry = std::str::from_utf8(entry).ok()?;
            let (k, v) = entry.split_once('=')?;
            (!k.is_empty() && !k.contains(char::is_whitespace))
                .then(|| (k.to_owned(), v.to_owned()))
        })
        .collect()
}

/// What separates `PATH`'s entries here.
pub const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

fn with_fallback_dirs(path: &str) -> String {
    let mut parts: Vec<String> = path
        .split(PATH_SEPARATOR)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    let home = std::env::home_dir().unwrap_or_default();
    let extras = if cfg!(windows) {
        // Where the agents' installers put them (Claude Code's native
        // installer, npm's global folder, bun, cargo, scoop).
        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        vec![
            Some(home.join(".local").join("bin")),
            appdata.map(|d| d.join("npm")),
            local_appdata.map(|d| d.join("agy").join("bin")),
            Some(home.join(".bun").join("bin")),
            Some(home.join(".cargo").join("bin")),
            Some(home.join("scoop").join("shims")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
    } else {
        vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            home.join(".local/bin"),
            home.join(".bun/bin"),
            home.join(".cargo/bin"),
            home.join(".volta/bin"),
        ]
    };
    for extra in extras {
        let s = extra.to_string_lossy().into_owned();
        if !parts.contains(&s) {
            parts.push(s);
        }
    }
    parts.join(&PATH_SEPARATOR.to_string())
}

/// Resolve a binary name against a `PATH` string (`which`). On Windows a
/// bare name also matches the extensions in `PATHEXT` (`claude.exe`,
/// `codex.cmd`, …).
pub fn which(bin: &str, path: &str) -> Option<PathBuf> {
    if bin.contains('/') || (cfg!(windows) && bin.contains('\\')) {
        let p = PathBuf::from(bin);
        return p.is_file().then_some(p);
    }
    let names = executable_names(bin);
    path.split(PATH_SEPARATOR)
        .filter(|dir| !dir.is_empty())
        .flat_map(|dir| names.iter().map(move |name| Path::new(dir).join(name)))
        .find(|candidate| is_executable(candidate))
        .map(|found| stable_path(&found))
}

/// The file names `bin` may have on disk.
fn executable_names(bin: &str) -> Vec<String> {
    if !cfg!(windows) || Path::new(bin).extension().is_some() {
        return vec![bin.to_owned()];
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    exts.split(';')
        .filter(|e| !e.is_empty())
        .map(|ext| format!("{bin}{}", ext.to_ascii_lowercase()))
        .collect()
}

/// fnm puts each shell session's Node on a temporary `fnm_multishells/<id>`
/// symlink farm that disappears with that shell; resolve through it so a
/// path captured once keeps working. (Other shims — Volta, asdf — must stay
/// as found: they dispatch on the name they were invoked by.)
fn stable_path(found: &Path) -> PathBuf {
    if found
        .components()
        .any(|c| c.as_os_str() == "fnm_multishells")
        && let Ok(real) = canonicalize(found)
    {
        return real;
    }
    found.to_path_buf()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {

    #[test]
    fn what_was_put_into_the_folder_to_ask_in_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::create_dir(at(".claude")).unwrap();
        std::fs::write(at(".claude/settings.json"), "{}").unwrap();
        std::fs::write(at(".mcp.json"), "{}").unwrap();
        let answer = at(&format!("{ANSWER_FILE}1.txt"));
        std::fs::write(&answer, "yes").unwrap();
        // A link goes, not what it leads to.
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("kept"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(elsewhere.path(), at(".opencode")).unwrap();
        empty_but_answers(dir.path());
        let left: Vec<_> = (std::fs::read_dir(dir.path()).unwrap())
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(left, [answer]);
        assert!(elsewhere.path().join("kept").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_folder_is_never_one_planted_for_us() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        // Made private, or made so.
        let fresh = dir.path().join("fresh");
        private_dir(&fresh).unwrap();
        assert_eq!(mode(&fresh), 0o700);
        let open = dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        private_dir(&open).unwrap();
        assert_eq!(mode(&open), 0o700);
        // A symlink in its place (to somewhere the planter reads) or a file.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        assert!(private_dir(&link).is_err());
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(private_dir(&file).is_err());
    }

    #[test]
    fn settings_written_at_once_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        std::thread::scope(|scope| {
            for n in 0..20 {
                let paths = &paths;
                scope.spawn(move || {
                    let key = format!("k{n}");
                    write_setting(paths, &["ui", &key], SettingValue::Int(n)).unwrap();
                });
            }
        });
        let text = std::fs::read_to_string(paths.config_file()).unwrap();
        let doc: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(doc["ui"].as_table().unwrap().len(), 20, "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn the_home_and_a_private_config_stay_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let paths = Paths::new(&home);
        paths.ensure_dirs().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&home), 0o700);
        write_setting(&paths, &["ui", "theme"], SettingValue::Str("dark".into())).unwrap();
        assert_eq!(mode(&paths.config_file()), 0o600, "a new one");
        // One the person opened to others stays as they made it.
        std::fs::set_permissions(paths.config_file(), std::fs::Permissions::from_mode(0o640))
            .unwrap();
        write_setting(&paths, &["ui", "theme"], SettingValue::Str("dark".into())).unwrap();
        assert_eq!(mode(&paths.config_file()), 0o640);
    }

    /// A shell's own files can start a program that never ends and has the
    /// output open.
    #[cfg(unix)]
    #[test]
    fn the_login_environment_does_not_wait_for_what_the_shell_started() {
        let mut shell = std::process::Command::new("/bin/sh");
        shell.args(["-c", "sleep 60 & printf 'A=1\\0'"]);
        let begun = std::time::Instant::now();
        let env = printed_env(&mut shell, Duration::from_secs(40)).unwrap();
        assert!(begun.elapsed() < Duration::from_secs(50));
        assert_eq!(env, [("A".to_owned(), "1".to_owned())].into());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_replaces_one_left_behind() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new");
        std::fs::write(&file, "left by another, and longer").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&file, b"mine").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"mine");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn web_is_off_and_local_by_default() {
        let web = WebConfig::default();
        assert!(!web.enabled);
        let plan = web.plan().unwrap();
        assert!(plan.addr.ip().is_loopback());
        assert_eq!(plan.addr.port(), WebConfig::DEFAULT_PORT);
        assert!(plan.tls.is_none() && !plan.insecure_remote);
    }

    #[test]
    fn web_refuses_a_remote_bind_without_tls() {
        let remote = |bind: &str| WebConfig {
            bind: bind.into(),
            ..WebConfig::default()
        };
        for bind in ["0.0.0.0", "192.168.1.20", "10.0.0.7", "::", "fd12::1"] {
            let err = remote(bind).plan().unwrap_err();
            assert!(err.contains("TLS"), "{bind}: {err}");
        }
        for bind in ["127.0.0.1", "localhost", "::1", "[::1]", "127.0.0.2"] {
            assert!(remote(bind).plan().is_ok(), "{bind}");
        }
        assert!(
            remote("example.com").plan().is_err(),
            "names other than localhost"
        );

        // TLS, or the explicit override, allows it.
        let tls = WebConfig {
            tls_cert: Some("/etc/tls/cert.pem".into()),
            tls_key: Some("/etc/tls/key.pem".into()),
            ..remote("0.0.0.0")
        };
        let plan = tls.plan().unwrap();
        assert!(plan.tls.is_some() && !plan.insecure_remote);
        let insecure = WebConfig {
            allow_insecure_remote: true,
            ..remote("0.0.0.0")
        };
        assert!(insecure.plan().unwrap().insecure_remote);
        // The override doesn't mark a loopback listener as insecure.
        let local = WebConfig {
            allow_insecure_remote: true,
            ..WebConfig::default()
        };
        assert!(!local.plan().unwrap().insecure_remote);
    }

    #[test]
    fn network_access_listens_everywhere_for_private_networks_only() {
        let network = WebConfig {
            enabled: true,
            network: true,
            link_host: Some(" 192.168.1.20 ".into()),
            ..WebConfig::default()
        };
        let plan = network.plan().unwrap();
        assert!(plan.addr.ip().is_unspecified());
        assert!(plan.insecure_remote && plan.private_peers_only);
        assert_eq!(plan.link_host.as_deref(), Some("192.168.1.20"));
        // Others can reach it: no shell unless asked for.
        assert!(!plan.allow_terminal && !plan.allow_browser);
        assert!(!WebConfig::default().plan().unwrap().private_peers_only);

        let private = |ip: &str| is_private_address(ip.parse().unwrap());
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.209",
            "169.254.1.1",
            "::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(private(ip), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            // Carrier-grade NAT: not a network of the user's own.
            "100.64.0.1",
            "100.128.0.1",
            "172.32.0.1",
            "2001:db8::1",
            "::ffff:1.1.1.1",
        ] {
            assert!(!private(ip), "{ip}");
        }
    }

    #[test]
    fn web_tls_needs_both_files_and_clean_host_names() {
        let half = WebConfig {
            tls_cert: Some("cert.pem".into()),
            ..WebConfig::default()
        };
        assert!(half.plan().is_err());
        let hosts = WebConfig {
            allowed_hosts: vec![" Desk.VPN.example. ".into()],
            ..WebConfig::default()
        };
        assert_eq!(hosts.plan().unwrap().allowed_hosts, ["desk.vpn.example"]);
        let bad = WebConfig {
            allowed_hosts: vec!["evil.example/path".into()],
            ..WebConfig::default()
        };
        assert!(bad.plan().is_err());
    }

    #[test]
    fn web_terminals_follow_who_can_reach_the_listener() {
        // Only this machine: a shell is nothing its user doesn't have.
        let local = WebConfig::default();
        assert!(local.plan().unwrap().local_only());
        assert!(local.plan().unwrap().allow_terminal);
        // Reachable from elsewhere (another address, or a proxy in
        // front of a loopback one): not unless asked for.
        let lan = WebConfig {
            bind: "0.0.0.0".into(),
            allow_insecure_remote: true,
            ..WebConfig::default()
        };
        let proxied = WebConfig {
            allowed_hosts: vec!["desk.example".into()],
            ..WebConfig::default()
        };
        for remote in [&lan, &proxied] {
            let plan = remote.plan().unwrap();
            assert!(!plan.local_only());
            assert!(!plan.allow_terminal);
        }
        // Said outright, either way, it is as said.
        let asked = WebConfig {
            allow_terminal: Some(true),
            ..lan
        };
        assert!(asked.plan().unwrap().allow_terminal);
        let refused = WebConfig {
            allow_terminal: Some(false),
            ..WebConfig::default()
        };
        assert!(!refused.plan().unwrap().allow_terminal);
        let cfg: Config = toml::from_str("[web]\nallow_terminal = false\n").unwrap();
        assert_eq!(cfg.web.allow_terminal, Some(false));

        // The daemon's browser follows the same rule, on its own switch.
        assert!(local.plan().unwrap().allow_browser);
        assert!(!proxied.plan().unwrap().allow_browser);
        let no_browser = WebConfig {
            allow_browser: Some(false),
            ..WebConfig::default()
        };
        let plan = no_browser.plan().unwrap();
        assert!(plan.allow_terminal && !plan.allow_browser);
    }

    #[test]
    fn browser_search_engines_and_addresses() {
        let with = |search: &str| BrowserConfig {
            search: Some(search.into()),
            ..BrowserConfig::default()
        };
        // Nothing set: the first engine.
        let unset = BrowserConfig::default();
        assert_eq!(unset.search_engine().unwrap().id, "duckduckgo");
        assert_eq!(unset.search_template(), "https://duckduckgo.com/?q={}");
        // By name, however it is cased.
        assert_eq!(
            with("Google").search_template(),
            "https://www.google.com/search?q={}"
        );
        // An address of one's own, with %s (or {}) for the words.
        let own = with("https://search.example/?q=%s&lang=en");
        assert!(own.search_engine().is_none());
        assert_eq!(
            own.search_template(),
            "https://search.example/?q={}&lang=en"
        );
        assert_eq!(
            with("http://localhost:8080/find/{}").search_template(),
            "http://localhost:8080/find/{}"
        );
        // Not an engine and not a usable address: the default, not a dead
        // address bar.
        for bad in [
            "altavista",
            "https://search.example/",
            "search.example/?q=%s",
            "javascript:alert(%s)",
            "https://search.example/?q=%s and more",
        ] {
            assert!(custom_search_template(bad).is_none(), "{bad}");
            assert_eq!(
                with(bad).search_template(),
                unset.search_template(),
                "{bad}"
            );
        }
        // Every listed engine is a web address with a place for the words.
        for engine in SEARCH_ENGINES {
            assert_eq!(
                custom_search_template(engine.template).as_deref(),
                Some(engine.template),
                "{}",
                engine.id
            );
        }

        let cfg: Config =
            toml::from_str("[browser]\nsearch = \"kagi\"\nhome = \" https://example.com \"\n")
                .unwrap();
        assert_eq!(cfg.browser.search_engine().unwrap().name, "Kagi");
        assert_eq!(cfg.browser.home(), Some("https://example.com"));
        assert_eq!(BrowserConfig::default().home(), None);
    }

    #[test]
    fn removed_settings_are_ignored_in_an_older_config() {
        // Aere Agents', for opening this computer from the internet.
        let cfg: Config = toml::from_str(
            "[web]\nenabled = true\ntunnel = \"quick\"\nwebsite = \"https://example.com\"\nfunnel = true\n",
        )
        .unwrap();
        assert!(cfg.web.enabled);
        assert!(cfg.web.plan().unwrap().local_only());
    }

    #[test]
    fn web_section_parses() {
        let cfg: Config =
            toml::from_str("[web]\nenabled = true\nport = 0\nallowed_hosts = [\"desk.example\"]\n")
                .unwrap();
        assert!(cfg.web.enabled);
        assert_eq!(cfg.web.port, 0);
        assert_eq!(cfg.web.bind, "127.0.0.1");
        assert_eq!(cfg.web.session_days, 30);
    }

    #[test]
    fn project_config_defaults_and_overrides() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            ProjectConfig::load(dir.path()).worktree.copy,
            vec![".env*".to_owned()]
        );
        std::fs::create_dir_all(dir.path().join(".aere-agents")).unwrap();
        std::fs::write(
            dir.path().join(".aere-agents/config.toml"),
            "[worktree]\nsetup = \"npm ci\"\ncopy = [\".env*\", \"config/*.local.json\"]\n",
        )
        .unwrap();
        let c = ProjectConfig::load(dir.path());
        assert_eq!(c.worktree.setup.as_deref(), Some("npm ci"));
        assert_eq!(c.worktree.copy.len(), 2);
        assert!(c.actions.is_empty());
    }

    #[test]
    fn project_actions_are_read_in_order() {
        let c = ProjectConfig::parse(
            r#"
[worktree]
setup = "npm ci"

[[actions]]
name = "Dev"
command = "npm run dev"
icon = "play"
preview_url = "http://localhost:3000"

[[actions]]
name = "Test"
command = "npm test"
"#,
        )
        .unwrap();
        assert_eq!(c.worktree.setup.as_deref(), Some("npm ci"));
        assert_eq!(
            c.actions,
            vec![
                ProjectAction {
                    name: "Dev".into(),
                    command: "npm run dev".into(),
                    icon: Some("play".into()),
                    preview_url: Some("http://localhost:3000".into()),
                },
                ProjectAction {
                    name: "Test".into(),
                    command: "npm test".into(),
                    icon: None,
                    preview_url: None,
                },
            ]
        );
    }

    #[test]
    fn project_actions_are_tidied() {
        let c = ProjectConfig::parse(
            r#"
[[actions]]
name = "  Dev "
command = " npm run dev\n"
icon = " "
preview_url = ""

[[actions]]
name = "dev"
command = "a second one by the same name"

[[actions]]
name = ""
command = "nameless"

[[actions]]
name = "Empty"
command = "   "

[[actions]]
name = "No command"
"#,
        )
        .unwrap();
        assert_eq!(
            c.actions,
            vec![ProjectAction {
                name: "Dev".into(),
                command: "npm run dev".into(),
                icon: None,
                preview_url: None,
            }]
        );
    }

    #[test]
    fn an_actions_command_holds_no_keys() {
        let c = ProjectConfig::parse(
            "[[actions]]\nname = 'Tab'\ncommand = \"ls\\tsrc\"\n\
             [[actions]]\nname = 'Escape'\ncommand = \"ls\\u001b[A\"\n\
             [[actions]]\nname = 'Lines'\ncommand = \"one\\ntwo\"\n",
        )
        .unwrap();
        let commands: Vec<_> = c.actions.iter().map(|a| a.command.as_str()).collect();
        assert_eq!(commands, ["ls src", "one\ntwo"]);
    }

    #[test]
    fn project_actions_come_from_the_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".aere-agents")).unwrap();
        let file = dir.path().join(".aere-agents/config.toml");
        // An incomplete action costs only itself: the setup script stays.
        std::fs::write(
            &file,
            "[worktree]\nsetup = \"npm ci\"\n\n[[actions]]\nname = \"Dev\"\n\n\
             [[actions]]\nname = \"Lint\"\ncommand = \"npm run lint\"\n",
        )
        .unwrap();
        let c = ProjectConfig::load(dir.path());
        assert_eq!(c.worktree.setup.as_deref(), Some("npm ci"));
        assert_eq!(c.actions.len(), 1);
        assert_eq!(c.actions[0].name, "Lint");
        // A file that doesn't parse: the defaults.
        std::fs::write(&file, "[[actions]]\nname = 3\n").unwrap();
        assert_eq!(ProjectConfig::load(dir.path()), ProjectConfig::default());
    }

    #[cfg(unix)]
    #[test]
    fn which_resolves_fnm_session_links_only() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("node-v24/bin");
        std::fs::create_dir_all(&real).unwrap();
        let tool = real.join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let session = dir.path().join("fnm_multishells/123_456/bin");
        std::fs::create_dir_all(&session).unwrap();
        std::os::unix::fs::symlink(&tool, session.join("tool")).unwrap();
        let shim = dir.path().join("shims");
        std::fs::create_dir_all(&shim).unwrap();
        std::os::unix::fs::symlink(&tool, shim.join("tool")).unwrap();

        let found = which("tool", &session.to_string_lossy()).unwrap();
        assert_eq!(found, canonicalize(&tool).unwrap());
        let found = which("tool", &shim.to_string_lossy()).unwrap();
        assert_eq!(found, shim.join("tool"), "other shims keep their name");
    }

    #[test]
    fn reduce_motion_and_agent_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_path_buf());
        let defaults = Config::default();
        assert!(!defaults.ui.reduce_motion);
        assert!(defaults.agents.connect_automatically);

        write_setting(&paths, &["ui", "reduce_motion"], SettingValue::Bool(true)).unwrap();
        write_setting(
            &paths,
            &["agents", "connect_automatically"],
            SettingValue::Bool(false),
        )
        .unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert!(cfg.ui.reduce_motion);
        assert!(!cfg.agents.connect_automatically);

        write_setting(&paths, &["ui", "reduce_motion"], SettingValue::Unset).unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert!(!cfg.ui.reduce_motion);
    }

    #[test]
    fn write_setting_keeps_comments_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_path_buf());
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        std::fs::write(
            paths.config_file(),
            "# my settings\n[ui]\ntheme = \"dark\" # night owl\n",
        )
        .unwrap();
        write_setting(&paths, &["ui", "font_size"], SettingValue::Float(15.0)).unwrap();
        write_setting(
            &paths,
            &["ui", "accent"],
            SettingValue::Str("#3b82f6".into()),
        )
        .unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "default_model"],
            SettingValue::Str("gpt-5".into()),
        )
        .unwrap();
        let text = std::fs::read_to_string(paths.config_file()).unwrap();
        assert!(
            text.contains("# my settings") && text.contains("# night owl"),
            "{text}"
        );
        write_setting(
            &paths,
            &["harness", "codex", "coordinator_model"],
            SettingValue::Str("m-coord".into()),
        )
        .unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "coordinator_effort"],
            SettingValue::Str("high".into()),
        )
        .unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "threads_model"],
            SettingValue::Str("m-thread".into()),
        )
        .unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "threads_effort"],
            SettingValue::Str("low".into()),
        )
        .unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.ui.theme, "dark");
        assert_eq!(cfg.ui.font_size, 15.0);
        assert_eq!(cfg.ui.accent.as_deref(), Some("#3b82f6"));
        assert_eq!(cfg.harness.codex.default_model, "gpt-5");
        assert_eq!(
            cfg.harness.codex.coordinator_model.as_deref(),
            Some("m-coord")
        );
        assert_eq!(
            cfg.harness.codex.coordinator_effort.as_deref(),
            Some("high")
        );
        assert_eq!(cfg.harness.codex.threads_model.as_deref(), Some("m-thread"));
        assert_eq!(cfg.harness.codex.threads_effort.as_deref(), Some("low"));
        // At first look the app has only what today's has.
        assert!(!cfg.ui.extras);
        write_setting(&paths, &["ui", "extras"], SettingValue::Bool(true)).unwrap();
        assert!(Config::load(&paths).unwrap().ui.extras);
        write_setting(&paths, &["ui", "accent"], SettingValue::Unset).unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "enabled"],
            SettingValue::Bool(false),
        )
        .unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "extra_args"],
            SettingValue::List(vec!["--foo".into(), "bar".into()]),
        )
        .unwrap();
        write_setting(
            &paths,
            &["harness", "codex", "env"],
            SettingValue::Map(vec![("OPENAI_BASE_URL".into(), "http://x".into())]),
        )
        .unwrap();
        let c = Config::load(&paths).unwrap();
        assert!(!c.harness.codex.enabled);
        assert_eq!(c.harness.codex.extra_args, ["--foo", "bar"]);
        assert_eq!(c.harness.codex.env["OPENAI_BASE_URL"], "http://x");
        assert_eq!(Config::load(&paths).unwrap().ui.accent, None);
    }

    use super::*;

    #[test]
    fn parses_nul_separated_env() {
        let env = parse_env_nul(b"PATH=/a:/b\0HOME=/h\0junk\0MULTI=a=b\0");
        assert_eq!(env["PATH"], "/a:/b");
        assert_eq!(env["MULTI"], "a=b");
        assert!(!env.contains_key("junk"));
    }

    #[test]
    fn agents_env_has_no_working_dir() {
        let mut env = parse_env_nul(b"PATH=/a\0PWD=/somewhere\0OLDPWD=/before\0AERE_AGENTS_THREAD_ID=t\0AERE_AGENTS_SESSION_PASS=x\0AGENTLOFT_THREAD_ID=t\0AGENTLOFT_SESSION_PASS=x\0");
        forget_session(&mut env);
        assert_eq!(env.keys().collect::<Vec<_>>(), vec!["PATH"]);
        let env = process_env();
        assert!(!env.contains_key("PWD") && !env.contains_key("OLDPWD"));
    }

    #[test]
    fn fallback_dirs_are_appended_once() {
        let p = with_fallback_dirs("/usr/bin:/opt/homebrew/bin");
        assert_eq!(p.matches("/opt/homebrew/bin").count(), 1);
        assert!(p.starts_with("/usr/bin:"));
    }

    #[cfg(windows)]
    #[test]
    fn real_paths_are_written_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let real = canonicalize(dir.path()).unwrap();
        assert!(!real.to_string_lossy().starts_with(r"\\?\"), "{real:?}");
        assert!(real.is_dir());
        let share = PathBuf::from(r"\\?\UNC\server\share");
        assert_eq!(plain_path(share.clone()), share);
    }

    #[cfg(windows)]
    #[test]
    fn the_socket_is_a_named_pipe_per_home() {
        let a = Paths::new(r"C:\Users\me\.aere-agents").socket_file();
        assert!(
            a.to_string_lossy().starts_with(r"\\.\pipe\aere-agentsd-"),
            "{}",
            a.display()
        );
        // The same home however it is spelled, another home elsewhere.
        assert_eq!(a, Paths::new(r"c:\users\ME\.aere-agents").socket_file());
        assert_ne!(a, Paths::new(r"C:\Users\me\.aere-agents-dev").socket_file());
    }

    // Unix socket paths have a length limit; Windows uses a named pipe.
    #[cfg(unix)]
    #[test]
    fn long_homes_get_a_short_socket_path() {
        let short = Paths::new("/tmp/h");
        assert_eq!(
            short.socket_file(),
            PathBuf::from("/tmp/h/run/aere-agentsd.sock")
        );
        let long = Paths::new(format!("/tmp/{}", "x".repeat(120)));
        let sock = long.socket_file();
        assert!(
            sock.as_os_str().len() < MAX_SOCKET_PATH,
            "{}",
            sock.display()
        );
        assert!(sock.to_string_lossy().starts_with("/tmp/aere-agents-"));
        // Stable per home, different across homes.
        assert_eq!(sock, long.socket_file());
        assert_ne!(
            sock,
            Paths::new(format!("/tmp/{}", "y".repeat(120))).socket_file()
        );
    }

    #[test]
    fn missing_config_is_default() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load(&Paths::new(dir.path())).unwrap();
        assert_eq!(cfg.harness.claude.path, "auto");
    }

    #[test]
    fn ui_config_defaults_and_overrides() {
        let cfg: Config = toml::from_str("[ui]\ntheme = \"dark\"\naccent = \"#7c5cff\"\n").unwrap();
        assert_eq!(cfg.ui.theme, "dark");
        assert_eq!(cfg.ui.accent.as_deref(), Some("#7c5cff"));
        assert_eq!(cfg.ui.font_size, 14.0);
    }

    #[test]
    fn config_parses_partial() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        std::fs::write(
            paths.config_file(),
            "[harness.claude]\npath = \"/x/claude\"\n",
        )
        .unwrap();
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.harness.claude.path, "/x/claude");
        assert_eq!(cfg.harness.claude.idle_timeout_minutes, 10);
        assert!(!cfg.harness.claude.idle_timeout_explicit);
        let explicit: Config = toml::from_str(
            "[harness.claude]\nidle_timeout_minutes = 10\n[harness.codex]\nidle_timeout_minutes = 3\n",
        )
        .unwrap();
        assert_eq!(explicit.harness.claude.idle_timeout_minutes, 10);
        assert!(explicit.harness.claude.idle_timeout_explicit);
        assert_eq!(explicit.harness.codex.idle_timeout_minutes, 3);
        assert!(explicit.harness.codex.idle_timeout_explicit);
        // What asks or tells an agent something is off until turned on.
        assert!(!cfg.threads.compact_when_idle);
        assert!(!cfg.threads.suggest_next);
        assert!(!cfg.threads.codex_note);
        assert!(!cfg.threads.keep_awake);
        assert!(!cfg.titles.generate);
        assert!(!cfg.updates.check_automatically);
    }

    #[test]
    fn keep_awake_is_off_unless_set_and_round_trips() {
        let cfg: Config = toml::from_str("[threads]\nkeep_awake = true\n").unwrap();
        assert!(cfg.threads.keep_awake);
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path());
        std::fs::create_dir_all(paths.private_dir()).unwrap();
        assert!(!Config::load(&paths).unwrap().threads.keep_awake);
        write_setting(&paths, &["threads", "keep_awake"], SettingValue::Bool(true)).unwrap();
        assert!(Config::load(&paths).unwrap().threads.keep_awake);
        write_setting(
            &paths,
            &["threads", "keep_awake"],
            SettingValue::Bool(false),
        )
        .unwrap();
        assert!(!Config::load(&paths).unwrap().threads.keep_awake);
    }

    #[test]
    fn custom_acp_and_verify_checks_parse() {
        let cfg: Config = toml::from_str(
            r#"
[[harness.acp]]
id = "my-agent"
name = "My Custom Agent"
command = "my-agent-cli"
args = ["--acp"]
env = { MY_KEY = "secret" }
"#,
        )
        .unwrap();
        assert_eq!(cfg.harness.acp.len(), 1);
        assert_eq!(cfg.harness.acp[0].id, "my-agent");
        assert_eq!(cfg.harness.acp[0].name, "My Custom Agent");
        assert_eq!(cfg.harness.acp[0].command, "my-agent-cli");
        assert_eq!(cfg.harness.acp[0].args, ["--acp"]);
        assert_eq!(
            cfg.harness.acp[0].env.get("MY_KEY").map(String::as_str),
            Some("secret")
        );

        let proj = ProjectConfig::parse(
            r#"
[[verify]]
name = "  Tests  "
command = "cargo test"

[[verify]]
name = "Tests"
command = "duplicate ignored"

[[verify]]
name = "Lint"
command = "cargo clippy"
"#,
        )
        .unwrap();
        assert_eq!(proj.verify.len(), 2);
        assert_eq!(proj.verify[0].name, "Tests");
        assert_eq!(proj.verify[0].command, "cargo test");
        assert_eq!(proj.verify[1].name, "Lint");
    }
}
