// Changed for Aere Agents.
//! The Aere Agents core (PLAN §1.5): handles client requests, runs one actor per
//! active thread that drives its harness session, persists domain events and
//! fans them out on a broadcast bus together with ephemeral streaming deltas.

mod agent_limits;
mod agent_plugins;
mod agent_role;
mod agent_setup;
mod agent_updates;
mod agent_versions;
mod allowed_commands;
mod allowed_here;
mod app_updates;
mod asks;
mod automations;
mod browser;
mod browser_app;
mod chat_folders;
mod chat_media;
mod cleanup;
mod cli_probe;
mod context;
mod deleting;
mod design_canvas;
mod device_role;
mod device_settings;
mod device_setup;
mod device_shelf;
mod device_shells;
pub mod devices;
mod earlier_chats;
mod fetches;
mod first_words;
mod folder_finder;
mod forks;
mod git_filters;
mod handoff;
mod item_pages;
mod keys;
mod limits;
mod machine_work;
mod named_projects;
mod named_pulls;
mod opencode_accounts;
mod pages;
mod plan_use;
mod ports;
mod project_artifacts;
mod project_changes;
mod project_context;
mod project_designs;
mod project_files;
mod project_market;
mod project_models;
mod project_notes;
mod project_servers;
mod project_shared;
pub use project_servers::OpenTool;
mod login_item;
mod project_tools;
mod projects;
mod prompts;
mod pull_requests;
mod remote;
mod scripts;
mod secrets;
mod settings;
mod shell_place;
mod sign_in;
mod sign_ins_afar;
mod sites;
mod suggestions;
mod terminals;
mod thread;
mod titles;
mod trash;
mod turns;
mod unsaved;
mod usage;
mod voice;
mod who_pays;
mod workbench;
mod workbenches;
mod worktrees;

pub use automations::{describe as describe_schedule, local_text, parse_local};

pub use agent_role::{AgentPass, MAX_UNREAD};
use anyhow::Result;
use loft_harness::{Harness, modes};
use loft_protocol::{
    Delta, Doomed, ErrorBody, ErrorCode, Event, EventEnvelope, HarnessId, Item, ItemId, ItemStatus,
    Project, ProjectId, Request, RequestId, RequestStatus, Response, Snapshot, Thread, ThreadId,
    ThreadStatus, Topic, TurnStatus,
};
use loft_store::{Store, now_ms};
pub use projects::{AppHere, ChatSeen};
pub use remote::RemotePolicy;
pub use settings::has_settings;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use thread::{Outgoing, ThreadCmd, ThreadHandle};
use tokio::sync::{broadcast, oneshot};
pub use usage::{ModelTotal, TokenTotals};

/// A directory's file list and when it was taken.
type FileIndex = (std::time::Instant, Arc<Vec<String>>);

/// Message on the core bus: a committed event or a streaming delta.
#[derive(Debug, Clone)]
pub enum BusMsg {
    /// Shared: the bus clones each message per subscriber.
    Event(Arc<EventEnvelope>),
    Delta(Delta),
    /// A terminal's output stream now ends at byte `end`. Carries no data:
    /// subscribers read what's new from the terminal's ring buffer, so a
    /// burst costs no memory beyond the ring and coalesces naturally.
    TerminalOutput {
        id: loft_protocol::TerminalId,
        end: u64,
    },
    TerminalExited {
        id: loft_protocol::TerminalId,
        code: Option<i32>,
    },
    /// Another device uses a terminal in a window of this size, or none does
    /// any more (`is_elsewhere: false`).
    TerminalSized {
        id: loft_protocol::TerminalId,
        cols: u16,
        rows: u16,
        is_elsewhere: bool,
    },
    /// There is another terminal, or one less.
    TerminalsChanged,
    /// A page of the daemon's browser has a new picture, numbered `seq`.
    /// Carries no data: a viewer takes the newest when it is ready.
    PageFrame {
        id: loft_protocol::PageId,
        seq: u64,
    },
    /// A page's address, title, loading state or size changed.
    PageState {
        id: loft_protocol::PageId,
    },
    PageClosed {
        id: loft_protocol::PageId,
        reason: String,
    },
    /// A view asked for something on a click. `to`: the connection that
    /// clicked, when it is known (else every viewer hears it).
    PageAction {
        id: loft_protocol::PageId,
        action: loft_protocol::PageAction,
        to: Option<u64>,
    },
    /// An agent is using the thread's page (said at most once a second per
    /// page), for whoever has the thread open.
    PageDriven {
        thread_id: ThreadId,
        page: loft_protocol::PageInfo,
    },
    /// A device's screen has a new picture, numbered `seq` (ADR-0020).
    DeviceFrame {
        id: loft_protocol::DeviceId,
        seq: u64,
    },
    /// A device's state, size or error changed.
    DeviceState {
        id: loft_protocol::DeviceId,
    },
    /// The list of devices changed.
    DevicesChanged,
    /// An agent of `thread_id` is using a device (at most once a second).
    DeviceDriven {
        thread_id: ThreadId,
        device: loft_protocol::DeviceInfo,
    },
    /// The thread's tabs changed (one opened or closed): all of them.
    PageTabs {
        thread_id: ThreadId,
        pages: Vec<loft_protocol::PageInfo>,
    },
    /// Its program or its account may be another one. (For the phones: a
    /// window here asks when it did something.)
    AgentChanged {
        agent: HarnessId,
    },
}

/// The longest title of a chat, in characters.
const NAME: usize = 200;
/// What agents know our own tools by.
pub(crate) const OUR_SERVER: &str = "agentloft";

/// How wide a view is laid out when it is loaded with nobody looking yet
/// (to see whether its script runs).
const UNWATCHED_VIEW_WIDTH: u32 = 760;
/// How long a view gets to load and run before `show_ui` answers.
const VIEW_CHECK: Duration = Duration::from_millis(2500);

/// How a message goes to a thread that may be at work.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// Not then.
    Send,
    /// Not then either, and nobody wrote it now: an automation's.
    Scheduled,
    /// Into the running turn.
    Steer,
    /// After the running turn.
    Queue,
}

/// How agent sessions reach the Aere Agents MCP server (`aere-agentsd mcp`).
#[derive(Debug, Clone)]
pub struct McpBridge {
    pub exe: PathBuf,
    pub home: PathBuf,
}

pub use loft_config::{SESSION_PASS_ENV, THREAD_ENV};

impl McpBridge {
    /// Where the commands agents run in their shells live (`agent-device`);
    /// first on their `PATH`.
    pub fn bin_dir(&self) -> PathBuf {
        self.home.join("bin")
    }

    /// Write `agent-device` into [`McpBridge::bin_dir`]: a script that runs
    /// `aere-agentsd device` on this home (ADR-0020). A shell script on Unix;
    /// on Windows a `.cmd` (PowerShell, cmd) and the shell script too (Git
    /// Bash, which runs Claude Code's commands there, doesn't run `.cmd`
    /// files by their bare name).
    pub fn install_cli(&self) -> std::io::Result<()> {
        let dir = self.bin_dir();
        std::fs::create_dir_all(&dir)?;
        let (exe, home) = (self.exe.to_string_lossy(), self.home.to_string_lossy());
        let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let sh = format!(
            "#!/bin/sh\n# Written by Aere Agents at each start: agents' device command line.\n\
             exec {} --home {} device \"$@\"\n",
            quote(&exe),
            quote(&home)
        );
        write_executable(&dir.join("agent-device"), &sh)?;
        if cfg!(windows) {
            let cmd = format!(
                "@echo off\r\nrem Written by Aere Agents at each start: agents' device command line.\r\n\
                 \"{}\" --home \"{}\" device %*\r\n",
                exe.replace('%', "%%"),
                home.replace('%', "%%")
            );
            write_executable(&dir.join("agent-device.cmd"), &cmd)?;
        }
        Ok(())
    }
}

/// Write a file whole (a script being run never sees half of it), runnable.
fn write_executable(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(text) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if std::fs::metadata(path)
                .ok()
                .is_some_and(|meta| meta.permissions().mode() & 0o111 != 0)
            {
                return Ok(());
            }
        }
        #[cfg(not(unix))]
        return Ok(());
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, path)
}

/// Slash commands per (harness, folder), with when they were asked.
type CommandCache =
    HashMap<(String, String, String), (std::time::Instant, Vec<loft_protocol::SlashCommandInfo>)>;

pub struct CoreOptions {
    /// Initial environment; callers inside `Core` must read [`Core::env`] or
    /// [`Core::env_async`] so background login-shell updates take effect.
    pub env: Arc<HashMap<String, String>>,
    pub config: loft_config::Config,
    /// Snapshot cadence for streaming items (ADR-0006: ≈250 ms).
    pub flush_interval: Duration,
    /// How long an agent gets to stop by itself before it is ended.
    pub stop_wait: Duration,
    /// How long git gets to say what nobody committed in a folder.
    pub git_wait: Duration,
    /// How long an agent that has to be started again gets to say what came of
    /// its background work, before it does so in a turn of its own.
    pub word_wait: Duration,
    /// How long an agent has for its last words when another one was picked
    /// while it works.
    pub last_words: Duration,
    /// How long an agent has had nothing to do before its chat moves to a new
    /// version of it: it may still have something to say.
    pub version_wait: Duration,
    /// Attach the Aere Agents MCP server to agent sessions.
    pub mcp_bridge: Option<McpBridge>,
    /// Where per-thread worktrees go (`~/.aere-agents/worktrees`).
    /// Where chats (threads without a project) work.
    pub chats_dir: PathBuf,
    /// Where projects without a folder work.
    pub scratch_dir: PathBuf,
    /// Where new projects (made from a name) go.
    pub projects_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    /// What agents and the person write down for later chats. `None`: there
    /// are no notes.
    pub notes_dir: Option<PathBuf>,
    /// The person's home folder, where their agents read skills. `None`: Aere
    /// puts none there.
    pub skills_home: Option<PathBuf>,
    /// The person's home folder, for what may be shown and allowed of the
    /// files in it. `None`: there is none.
    pub persons_home: Option<PathBuf>,
    /// What agents make for the person. `None`: nothing can be made.
    pub artifacts_file: Option<PathBuf>,
    /// How long a deleted one can be had back.
    pub artifact_undo: Duration,
    /// The same for a chat, a thread or a project.
    pub undo_wait: Duration,
    /// The home folder: its `config.toml` is re-read on
    /// `Request::ReloadConfig`, and agents are told to keep out of what is
    /// private in it. `None`: nothing is read or kept there (tests).
    pub paths: Option<loft_config::Paths>,
    /// Where uploaded attachments are stored (`~/.aere-agents/attachments`).
    pub attachments_dir: PathBuf,
    /// Where ephemeral out-of-band secrets are written (`~/.aere-agents/run/secrets`).
    pub secrets_dir: PathBuf,
    /// Asks the web for the agents' latest releases (`None`: never asks).
    pub fetch: Option<Fetcher>,
    /// The way to pictures on the web that agents name in their answers.
    /// `None`: none is loaded.
    pub pictures: Option<Arc<dyn PictureWeb>>,
    /// The browsers of this computer, and the way to one where there is none.
    pub browser: BrowserParts,
    /// The way to agents that aren't installed.
    pub agents: AgentParts,
    /// Asks services about the person's own keys, and OpenCode's service
    /// about its accounts. `None`: nobody is asked (tests).
    pub web: Option<Arc<dyn asks::Web>>,
    /// The way to the plugin marketplaces and what is in them. `None`:
    /// there is no marketplace.
    pub market_web: Option<Arc<dyn aere_market::Web>>,
    /// Simulators and emulators (ADR-0020): `devices::system_backends` in
    /// the daemon, none (or fakes) in tests.
    pub device_backends: Vec<Arc<dyn devices::Backend>>,
    /// Where downloaded models go (`~/.aere-agents/models`).
    pub models_dir: PathBuf,
    /// The program that runs voice models and its arguments
    /// (`aere-agentsd voice-engine`); `None`: no voice input (tests).
    pub voice_engine: Option<(PathBuf, Vec<String>)>,
    /// Signals when background login-shell env capture has populated `Core`'s
    /// live env (`None` when env is already ready at construction time).
    pub env_ready: Option<tokio::sync::watch::Receiver<bool>>,
    /// How many times faster than real the projects' inboxes let time pass
    /// (tests: they wait up to minutes).
    pub inbox_speed: u32,
    /// How long an agent may have nothing to do before its process is
    /// ended, in place of `[harness.*] idle_timeout_minutes` (tests).
    pub idle_timeout: Option<Duration>,
    /// What turns wait for.
    pub turns: TurnRules,
}

pub use agent_setup::AgentParts;
pub use agent_updates::Fetcher;
pub use asks::{Answer, Ask, LONGEST_ANSWER, NoAnswer, Web};
pub use browser_app::{BrowserParts, Stop, Trial, Unfit};
use chat_media::Said;
pub use chat_media::{NoPicture, PictureWeb, WebAnswer};
pub use device_settings::{DeviceKey, DeviceUsual};
pub use device_shells::{DeviceShell, NewDeviceShell, ShellBeginning, ShellRead};
pub use machine_work::{Line, MachineLines, MachineRun, MachineThere, NoWay, RunOver, WorksHere};
pub use pages::Installed;
pub use turns::TurnRules;

impl Default for CoreOptions {
    fn default() -> Self {
        Self {
            env: Arc::new(loft_config::process_env()),
            config: loft_config::Config::default(),
            flush_interval: Duration::from_millis(250),
            stop_wait: Duration::from_secs(8),
            git_wait: Duration::from_secs(10),
            // Its model has to answer first.
            word_wait: Duration::from_secs(30),
            last_words: Duration::from_secs(3),
            version_wait: Duration::from_secs(8),
            mcp_bridge: None,
            worktrees_dir: std::env::temp_dir().join("aere-agents-worktrees"),
            chats_dir: std::env::temp_dir().join("aere-agents-chats"),
            scratch_dir: std::env::temp_dir().join("aere-agents-scratch"),
            projects_dir: std::env::temp_dir().join("aere-agents-projects"),
            notes_dir: None,
            skills_home: None,
            persons_home: std::env::home_dir().filter(|home| home.is_absolute()),
            artifacts_file: None,
            artifact_undo: Duration::from_secs(30),
            undo_wait: Duration::from_secs(8),
            paths: None,
            attachments_dir: std::env::temp_dir().join("aere-agents-attachments"),
            secrets_dir: std::env::temp_dir().join("aere-agents-secrets"),
            fetch: None,
            pictures: None,
            browser: BrowserParts::default(),
            agents: AgentParts::default(),
            web: None,
            market_web: None,
            device_backends: Vec::new(),
            models_dir: std::env::temp_dir().join("aere-agents-models"),
            voice_engine: None,
            env_ready: None,
            inbox_speed: 1,
            idle_timeout: None,
            turns: TurnRules::default(),
        }
    }
}

pub struct Core {
    store: Mutex<Store>,
    projects: projects::Projects,
    /// Where the things are that the person gave each project.
    places: Option<project_context::Places>,
    /// The marketplace, once somebody opened it.
    shop: std::sync::OnceLock<project_market::Shop>,
    board: agent_plugins::Board,
    /// What is under way with projects' tools.
    servers: project_servers::Servers,
    changes: project_changes::Changes,
    /// Held while a project's thread is made with its number.
    starting_threads: Mutex<()>,
    /// `notify_person` timestamps per chat (hour window, 15 s cooldown).
    notify_times: Mutex<HashMap<String, Vec<i64>>>,
    /// Pending `notify_person` approval waiters by request id.
    notify_asks:
        Mutex<HashMap<RequestId, tokio::sync::oneshot::Sender<loft_protocol::DecisionKind>>>,
    /// Held while a folder's project is looked for and made, or two that ask
    /// at once would get two.
    finding_projects: Mutex<()>,
    /// Which turns may run now, and which wait.
    turns: Arc<turns::Turns>,
    /// Lists of threads look into this many copies at once, together.
    git_looks: Arc<tokio::sync::Semaphore>,
    bus: broadcast::Sender<BusMsg>,
    harnesses: HashMap<String, Arc<dyn Harness>>,
    threads: Mutex<HashMap<ThreadId, ThreadHandle>>,
    /// How often [`Self::forget_agent`] was called.
    forgotten: std::sync::atomic::AtomicU64,
    /// In-progress items being streamed, overlaid on snapshots.
    live: Mutex<HashMap<ItemId, Item>>,
    terminals: terminals::Terminals,
    /// Whoever holds it opens a terminal for a device.
    opens_shell: tokio::sync::Mutex<()>,
    /// The daemon's own browser and its pages (ADR-0017).
    pages: pages::Pages,
    /// What agents made for the person.
    /// What the person deleted and can still take back, or is going now.
    deleting: deleting::Deleting,
    shelf: project_artifacts::Shelf,
    /// Held while what was said before is read for an agent.
    earlier: tokio::sync::Mutex<()>,
    setup: Arc<browser_app::Setup>,
    /// Agents that are being set up or signed in to.
    setups: agent_setup::Setups,
    sign_ins_afar: sign_ins_afar::SignInsAfar,
    /// The person's own keys, for OpenCode.
    keys: Arc<keys::Keys>,
    /// The sites the person let agents use there (ADR-0017 §11).
    sites: sites::Sites,
    /// The person's other machines that agents work on.
    machine_work: machine_work::MachineWork,
    /// Simulators and emulators (ADR-0020).
    devices: Arc<devices::Devices>,
    /// Serializes worktree creation (two first messages racing).
    worktree_lock: tokio::sync::Mutex<()>,
    /// The chats that get their place now, each with its own turns.
    placing: Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>,
    /// Held while the copy of a folder that one chat was given is made. (Not
    /// `worktree_lock`: whoever holds that may wait for the chat itself.)
    added_copies: tokio::sync::Mutex<()>,
    /// Which threads' pull requests are followed, and when each is due.
    pull_requests: pull_requests::PullRequests,
    named_pulls: named_pulls::NamedPulls,
    media: chat_media::ChatMedia,
    /// Live config (starts as `opts.config`; replaced on reload).
    config: std::sync::RwLock<loft_config::Config>,
    /// What the last update check found (`app_updates.rs`).
    update_check: Mutex<Option<loft_protocol::UpdateCheck>>,
    /// One update check at a time, so automatic and manual ones share a result.
    update_gate: tokio::sync::Mutex<()>,
    /// Last signed feed date and version kept, so an older feed is refused.
    update_seen: Mutex<Option<app_updates::Seen>>,
    /// Automatic checks were on when the engine started (the only trigger
    /// besides the person pressing Check for Updates).
    update_auto_at_start: bool,
    /// Live login environment (starts as `opts.env`; refreshed asynchronously
    /// after cold daemon boot).
    env: std::sync::RwLock<Arc<HashMap<String, String>>>,
    /// `ProbeHarness` cache (short TTL validated against `ProbeKey`, cleared on
    /// config reload/update/env refresh) so multiple windows connecting at
    /// launch share one CLI probe.
    harness_status_cache:
        Mutex<HashMap<String, (std::time::Instant, loft_protocol::HarnessStatus)>>,
    /// Disk-cached CLI probe/model metadata and concurrency=1 probe gate.
    cli_probes: Arc<cli_probe::CliProbeCache>,
    /// `ListModels` answers per harness (probing Codex starts its CLI).
    models: Mutex<HashMap<String, Vec<loft_protocol::ModelInfo>>>,
    /// The modes each harness offers, from the same answers and from its
    /// sessions.
    modes: Mutex<HashMap<String, Vec<loft_protocol::ModeInfo>>>,
    /// Harnesses whose `list_models` answered (with effort levels, which a
    /// session's own list lacks).
    models_listed: Mutex<std::collections::HashSet<String>>,
    /// When a chat last had to wait for an agent's list (`project_models`).
    models_asked: Mutex<HashMap<String, std::time::Instant>>,
    who_pays: who_pays::WhoPays,
    /// Slash commands per (harness, folder), with when they were asked.
    commands: Mutex<CommandCache>,
    /// Recent plan-limits reports per harness (short TTL; `refresh: true`
    /// bypasses it).
    plan_limits: Mutex<HashMap<String, plan_use::Answer>>,
    /// What the agents have used of their plans (`plan_use.rs`).
    plan_use: plan_use::PlanUse,
    /// Controlled clock for idle-rest deadlines in tests.
    #[cfg(test)]
    pub(crate) rest_clock: Mutex<Option<Arc<crate::thread::RestClock>>>,
    /// The worktree setup command the user allowed per project (by id),
    /// kept in `<private>/setup-approved.json`: a project's own config names
    /// it, so a cloned repository (or an agent editing that file) must not
    /// get a command run outside any sandbox unasked.
    setup_approved: Mutex<HashMap<String, String>>,
    /// The checks' and actions' commands the user allowed per project, and
    /// what agents may take from its files, kept
    /// in `<private>/commands-allowed.json`.
    allowed_commands: Mutex<allowed_commands::AllowedCommands>,
    /// The filters that git may run (`git_filters.rs`).
    filters: Mutex<Vec<loft_git::Lets>>,
    allowed_here: Mutex<allowed_here::AllowedHere>,
    /// Of the threads whose agent did something since the start; `None` for
    /// one that isn't a project's. Comes after the store.
    shell_places: Mutex<HashMap<ThreadId, Option<shell_place::ShellPlace>>>,
    earlier_chats: Mutex<earlier_chats::EarlierChats>,
    /// Held while a chat of an agent's becomes a thread.
    opening_chats: Mutex<()>,
    /// For a thread whose worktree was just made again: a notice for the
    /// conversation and a note for the agent, with its next prompt.
    pending_notes: Mutex<HashMap<ThreadId, (String, String)>>,
    /// Folders that projects had since the start: they can be had back, also when their disk isn't there now.
    folders_taken_out: Mutex<HashMap<ProjectId, Vec<named_projects::TakenOut>>>,
    /// File lists per directory for `FindFiles`, briefly cached.
    file_index: Mutex<HashMap<PathBuf, FileIndex>>,
    /// Held while a directory is walked for `file_index`, so that the key
    /// presses that arrive meanwhile wait for that walk instead of each
    /// starting another.
    file_walk: tokio::sync::Mutex<()>,
    /// Bumped whenever the live config is replaced.
    config_rev: tokio::sync::watch::Sender<u64>,
    /// Wakes the automation scheduler when an automation changes.
    automation_wake: Arc<tokio::sync::Notify>,
    /// Threads to carry on when their usage limit resets, and when that is
    /// (`limits.rs`).
    limit_resumes: Mutex<HashMap<ThreadId, i64>>,
    /// The further folders of their projects that running agents were started with.
    agents_folders: Mutex<HashMap<ThreadId, project_context::StartedWith>>,
    limit_wake: Arc<tokio::sync::Notify>,
    /// The id the next queued message gets.
    queued_ids: std::sync::atomic::AtomicU64,
    /// The agents' latest releases, per channel (`agent_updates.rs`).
    latest_releases: agent_updates::Latest,
    /// Harnesses whose CLI is being updated now.
    updating: Mutex<std::collections::HashSet<String>>,
    /// How the agents' new versions did when they were tried
    /// (`agent_versions.rs`).
    tried_versions: agent_versions::TriedVersions,
    /// Voice input's models and the processes that run them.
    voice: loft_voice::Voice,
    /// The keys of the agents' sessions that run now (`agent_role.rs`).
    pub(crate) agent_keys: agent_role::AgentKeys,
    opts: CoreOptions,
    // Scripts (D)
    /// Agents' browser scripts: each tab's `state`, and how many run.
    scripts: scripts::Scripts,
}

pub type CoreResult<T> = std::result::Result<T, ErrorBody>;

/// The extension a stored file keeps: its own, if it is a plain one.
fn file_extension(name: &str) -> String {
    std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.len() <= 12 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map_or_else(|| "bin".to_owned(), str::to_ascii_lowercase)
}

/// What a message's attachments become for the agent: its text, with the
/// paths of the files that aren't pictures after it, and the pictures.
pub(crate) fn agent_input(
    mut text: String,
    attachments: Vec<loft_protocol::AttachmentRef>,
) -> (String, Vec<loft_harness::ImageInput>) {
    let (images, files): (Vec<_>, Vec<_>) = attachments.into_iter().partition(|a| a.is_image());
    if !files.is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str("Attached files (read them from these paths):");
        for f in &files {
            text.push_str(&format!("\n- {}: {}", f.name, f.path));
        }
    }
    let images = images
        .into_iter()
        .map(|a| loft_harness::ImageInput {
            path: a.path.into(),
            mime: a.mime,
        })
        .collect();
    (text, images)
}

#[cfg(test)]
mod attachment_tests {
    use loft_protocol::AttachmentRef;

    fn att(name: &str, mime: &str, path: &str) -> AttachmentRef {
        AttachmentRef {
            name: name.into(),
            mime: mime.into(),
            path: path.into(),
        }
    }

    #[test]
    fn files_go_to_the_agent_as_paths_and_pictures_as_images() {
        let (text, images) = super::agent_input(
            "Summarize".into(),
            vec![
                att("shot.png", "image/png", "/a/1.png"),
                att("Lab Report.pdf", "application/pdf", "/a/2.pdf"),
            ],
        );
        assert_eq!(
            text,
            "Summarize\n\nAttached files (read them from these paths):\n- Lab Report.pdf: /a/2.pdf"
        );
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime, "image/png");
    }

    #[test]
    fn stored_files_keep_a_plain_extension_only() {
        assert_eq!(super::file_extension("Report.PDF"), "pdf");
        assert_eq!(super::file_extension("notes"), "bin");
        assert_eq!(super::file_extension("x.p/../df"), "bin");
        assert_eq!(super::file_extension("a.tar.gz"), "gz");
    }

    #[tokio::test]
    async fn local_path_attachments_are_referenced_without_copying() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("demo.mp4");
        let file = std::fs::File::create(&video).unwrap();
        file.set_len(25 * 1024 * 1024).unwrap();
        drop(file);

        let store = loft_store::Store::open_in_memory().unwrap();
        let opts = crate::CoreOptions {
            attachments_dir: dir.path().join("attachments"),
            ..crate::CoreOptions::default()
        };
        let core = crate::Core::new(store, vec![], opts);
        let thread_id = loft_protocol::ThreadId::new();

        let stored = core
            .store_attachments(
                &thread_id,
                vec![loft_protocol::Attachment {
                    name: "demo.mp4".into(),
                    mime: "video/mp4".into(),
                    data: Default::default(),
                    path: Some(video.to_string_lossy().into_owned()),
                }],
            )
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].path, video.to_string_lossy());
        assert_eq!(stored[0].mime, "video/mp4");
        assert!(!dir.path().join("attachments").exists());

        // Relative paths and missing files are rejected.
        let rel = core
            .store_attachments(
                &thread_id,
                vec![loft_protocol::Attachment {
                    name: "demo.mp4".into(),
                    mime: "video/mp4".into(),
                    data: Default::default(),
                    path: Some("demo.mp4".into()),
                }],
            )
            .await;
        assert!(rel.is_err());

        let missing = core
            .store_attachments(
                &thread_id,
                vec![loft_protocol::Attachment {
                    name: "gone.mp4".into(),
                    mime: "video/mp4".into(),
                    data: Default::default(),
                    path: Some(dir.path().join("gone.mp4").to_string_lossy().into_owned()),
                }],
            )
            .await;
        assert!(missing.is_err());
    }
}

fn internal(e: impl std::fmt::Display) -> ErrorBody {
    ErrorBody::new(ErrorCode::Internal, e.to_string())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A turn of its runs, or it waits for the person.
fn is_at_work(thread: &Thread) -> bool {
    matches!(
        thread.status,
        ThreadStatus::Running | ThreadStatus::WaitingApproval
    )
}

impl Core {
    pub fn new(store: Store, harnesses: Vec<Arc<dyn Harness>>, opts: CoreOptions) -> Arc<Self> {
        let (bus, _) = broadcast::channel(4096);
        let terminals = terminals::Terminals::new(bus.clone());
        if let Some(bridge) = &opts.mcp_bridge
            && let Err(err) = bridge.install_cli()
        {
            tracing::warn!(%err, "couldn't write agents' agent-device command");
        }
        let devices = Arc::new(devices::Devices::new(
            opts.device_backends.clone(),
            bus.clone(),
        ));
        let voice = loft_voice::Voice::new(loft_voice::VoiceOptions {
            models_dir: opts.models_dir.clone(),
            engine: opts.voice_engine.clone(),
            fake: opts
                .env
                .get("AERE_AGENTS_FAKE_VOICE")
                .or_else(|| opts.env.get("AGENTLOFT_FAKE_VOICE"))
                .map(|v| v == "1")
                .unwrap_or_else(|| loft_config::env_string("FAKE_VOICE").is_some_and(|v| v == "1")),
        });
        let chrome = opts.paths.as_ref().map(|p| p.private_dir().join("chrome"));
        let setup = Arc::new(browser_app::Setup::new(&opts.browser, chrome));
        let agents = opts.paths.as_ref().map(|p| p.agents_dir());
        let setups = agent_setup::Setups::new(&opts.agents, agents, opts.env.clone());
        let file = opts
            .paths
            .as_ref()
            .map(|p| p.private_dir().join("keys.json"));
        let keys = Arc::new(keys::Keys::new(file, opts.web.clone()));
        let file = opts.paths.as_ref();
        let file = file.map(|p| p.private_dir().join("sign-ins.json"));
        let sign_ins_afar = sign_ins_afar::SignInsAfar::new(file);
        let cli_probes_file = (opts.env_ready.is_some() && !cli_probe::has_custom_shell(&opts.env))
            .then_some(opts.paths.as_ref())
            .flatten()
            .map(|p| p.private_dir().join("cli-probes.json"));
        let cli_probes = Arc::new(cli_probe::CliProbeCache::new(cli_probes_file));
        let update_seen = opts
            .paths
            .as_ref()
            .and_then(|paths| app_updates::read_seen(&paths.private_dir().join("update-seen")));
        let update_auto_at_start = opts.config.updates.check_automatically;
        let programs =
            pages::Programs::new(opts.browser.installed.clone(), setup.copies().cloned());
        let core = Arc::new(Self {
            projects: projects::Projects::open(&store, opts.inbox_speed),
            places: opts.paths.as_ref().map(project_context::Places::of),
            servers: Default::default(),
            changes: Default::default(),
            shop: Default::default(),
            board: Default::default(),
            starting_threads: Mutex::default(),
            notify_times: Mutex::default(),
            notify_asks: Mutex::default(),
            finding_projects: Mutex::default(),
            turns: Arc::new(turns::Turns::new(opts.turns.clone())),
            git_looks: Arc::new(tokio::sync::Semaphore::new(project_tools::LOOKS_AT_ONCE)),
            deleting: Default::default(),
            shelf: Default::default(),
            earlier: Default::default(),
            setup,
            agent_keys: Default::default(),
            devices,
            voice,
            store: Mutex::new(store),
            bus,
            harnesses: harnesses.into_iter().map(|h| (h.id().0, h)).collect(),
            threads: Mutex::new(HashMap::new()),
            forgotten: Default::default(),
            live: Mutex::new(HashMap::new()),
            terminals,
            opens_shell: Default::default(),
            pages: pages::Pages::new(programs),
            keys,
            sign_ins_afar,
            sites: sites::Sites::default(),
            machine_work: machine_work::MachineWork::default(),
            worktree_lock: tokio::sync::Mutex::new(()),
            placing: Mutex::default(),
            added_copies: tokio::sync::Mutex::new(()),
            pull_requests: Default::default(),
            named_pulls: Default::default(),
            media: Default::default(),
            config: std::sync::RwLock::new(opts.config.clone()),
            update_check: Mutex::new(None),
            update_gate: tokio::sync::Mutex::new(()),
            update_seen: Mutex::new(update_seen),
            update_auto_at_start,
            env: std::sync::RwLock::new(setups.with_own()),
            setups,
            harness_status_cache: Mutex::new(HashMap::new()),
            cli_probes,
            modes: Mutex::default(),
            models: Mutex::new(HashMap::new()),
            models_listed: Mutex::new(Default::default()),
            models_asked: Mutex::default(),
            who_pays: Default::default(),
            commands: Mutex::new(HashMap::new()),
            plan_limits: Mutex::new(HashMap::new()),
            plan_use: Default::default(),
            #[cfg(test)]
            rest_clock: Mutex::new(None),
            setup_approved: Mutex::new(HashMap::new()),
            allowed_commands: Default::default(),
            filters: Default::default(),
            allowed_here: Default::default(),
            shell_places: Default::default(),
            earlier_chats: Default::default(),
            opening_chats: Default::default(),
            pending_notes: Mutex::new(HashMap::new()),
            folders_taken_out: Mutex::new(HashMap::new()),
            file_index: Mutex::new(HashMap::new()),
            file_walk: tokio::sync::Mutex::new(()),
            config_rev: tokio::sync::watch::channel(0).0,
            automation_wake: Arc::new(tokio::sync::Notify::new()),
            agents_folders: Mutex::new(HashMap::new()),
            limit_resumes: Mutex::new(HashMap::new()),
            limit_wake: Arc::new(tokio::sync::Notify::new()),
            // From the clock, so ids from before a restart aren't given again.
            queued_ids: std::sync::atomic::AtomicU64::new(now_ms().max(0) as u64),
            latest_releases: Default::default(),
            updating: Mutex::new(Default::default()),
            tried_versions: Default::default(),
            opts,
            // Scripts (D)
            scripts: scripts::Scripts::default(),
        });
        core.remember_filters();
        core
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BusMsg> {
        self.bus.subscribe()
    }

    /// Simulators and emulators (ADR-0020).
    pub fn devices(&self) -> &Arc<devices::Devices> {
        &self.devices
    }

    /// A subscription's first message for [`Topic::Devices`] or
    /// [`Topic::Device`].
    pub async fn device_snapshot(&self, topic: &Topic) -> CoreResult<Snapshot> {
        match topic {
            Topic::Devices => {
                let (devices, support) = self.devices.list().await;
                Ok(Snapshot::Devices { devices, support })
            }
            Topic::Device(id) => {
                let (device, frame, seq) = self.devices.snapshot(id).await?;
                Ok(Snapshot::Device { seq, device, frame })
            }
            _ => Err(ErrorBody::new(ErrorCode::BadRequest, "not a device topic")),
        }
    }

    /// Append events, update projections and broadcast — atomically ordered.
    pub(crate) fn commit(&self, events: Vec<Event>) -> CoreResult<Vec<EventEnvelope>> {
        self.commit_step(events, None)
    }

    /// The person looked at these threads.
    fn mark_seen(&self, threads: &[ThreadId]) -> CoreResult<Response> {
        /// More than a window ever shows.
        const MOST: usize = 1_000;
        if threads.len() > MOST {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "too many threads"));
        }
        self.with_store(|store| {
            // Sent before anybody else writes, so that all is told in order.
            for envelope in store.mark_seen(threads)? {
                let _ = self.bus.send(BusMsg::Event(Arc::new(envelope)));
            }
            Ok(Response::Ok)
        })
    }

    /// There is something in this chat that the person hasn't seen, though no turn ended in it.
    pub(crate) fn mark_unseen(&self, thread: &ThreadId) -> CoreResult<()> {
        self.with_store(|store| {
            if let Some(envelope) = store.mark_unseen(thread)? {
                let _ = self.bus.send(BusMsg::Event(Arc::new(envelope)));
            }
            Ok(())
        })
    }

    pub(crate) fn publish_delta(&self, delta: Delta) {
        let _ = self.bus.send(BusMsg::Delta(delta));
    }

    pub(crate) fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> Result<T>) -> CoreResult<T> {
        let mut store = lock(&self.store);
        let _in_store = InStore::enter();
        f(&mut store).map_err(internal)
    }

    pub(crate) fn live(&self) -> MutexGuard<'_, HashMap<ItemId, Item>> {
        lock(&self.live)
    }

    fn setup_approvals_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("setup-approved.json"))
    }

    /// Whether the user allowed exactly `cmd` as the worktree setup of what a
    /// thread works on ([`Core::works_on`]).
    pub(crate) fn setup_approved(&self, works_on: &str, cmd: &str) -> bool {
        let mut approved = lock(&self.setup_approved);
        let approved = self.saved_setups(&mut approved);
        approved.get(works_on).is_some_and(|c| c == cmd)
    }

    /// `approved` with what was saved.
    fn saved_setups<'a>(
        &self,
        approved: &'a mut HashMap<String, String>,
    ) -> &'a mut HashMap<String, String> {
        if approved.is_empty()
            && let Some(file) = self.setup_approvals_file()
            && let Ok(text) = std::fs::read_to_string(file)
            && let Ok(saved) = serde_json::from_str::<HashMap<String, String>>(&text)
        {
            *approved = saved;
        }
        approved
    }

    fn save_setups(&self, approved: &HashMap<String, String>) {
        if let Some(file) = self.setup_approvals_file()
            && let Ok(json) = serde_json::to_vec_pretty(approved)
            && let Err(err) = loft_config::replace_private(&file, &json)
        {
            tracing::warn!(%err, "couldn't save the setup commands' approvals");
        }
    }

    /// Remember that the user allowed `cmd` as the setup there (until the
    /// project's config names another command).
    pub(crate) fn approve_setup(&self, works_on: &str, cmd: &str) {
        let mut approved = lock(&self.setup_approved);
        let approved = self.saved_setups(&mut approved);
        approved.insert(works_on.to_owned(), cmd.to_owned());
        self.save_setups(approved);
    }

    pub(crate) fn take_pending_note(&self, thread: &ThreadId) -> Option<(String, String)> {
        lock(&self.pending_notes).remove(thread)
    }

    /// Terminal output from stream offset `from` to its current end.
    /// `None` when `from` has already scrolled out of the ring (re-snapshot).
    pub fn terminal_read_since(
        &self,
        id: &loft_protocol::TerminalId,
        from: u64,
    ) -> CoreResult<Option<(Vec<u8>, u64)>> {
        self.terminals.read_since(id, from)
    }

    /// The current config (reloaded by the settings window).
    pub fn config(&self) -> loft_config::Config {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Changes whenever the config is reloaded (`borrow` is a counter).
    pub fn config_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.config_rev.subscribe()
    }

    /// What was asked in a turn, to ask it again: its messages (the prompt
    /// and any sent into it while it ran) and the images still on disk.
    fn turn_prompt(
        &self,
        thread_id: &ThreadId,
        turn_id: &loft_protocol::TurnId,
    ) -> CoreResult<Outgoing> {
        self.turn_prompt_without(thread_id, turn_id, &std::collections::HashSet::new())
    }

    /// The same, but for the messages `without`.
    fn turn_prompt_without(
        &self,
        thread_id: &ThreadId,
        turn_id: &loft_protocol::TurnId,
        without: &std::collections::HashSet<ItemId>,
    ) -> CoreResult<Outgoing> {
        let (items, requests) =
            self.with_store(|s| Ok((s.items(thread_id)?, s.requests(thread_id)?)))?;
        let is_untold = thread::held::is_untold(&requests, turn_id);
        let mut left_out = false;
        let mut by: Option<Option<loft_protocol::MessageFrom>> = None;
        let mut texts = Vec::new();
        let mut images = Vec::new();
        for item in items {
            let is_its = item.turn_id.as_ref() == Some(turn_id) && item.parent_id.is_none();
            if !is_its || without.contains(&item.id) {
                continue;
            }
            if let loft_protocol::ItemBody::UserMessage {
                text,
                attachments,
                from,
            } = item.body
            {
                if is_untold && from == Some(loft_protocol::MessageFrom::Allowed) {
                    left_out = true;
                    continue;
                }
                // All of it counts as the first one's. That is no more than
                // it is, but for what an agent wrote into the person's.
                let is_same = *by.get_or_insert_with(|| from.clone()) == from;
                if !text.trim().is_empty() {
                    texts.push(match from {
                        // (In words: a form of its own would be the whole message.)
                        Some(_) if !is_same => projects::delivered(from.as_ref(), &text),
                        _ => text,
                    });
                }
                images.extend(
                    attachments
                        .into_iter()
                        .filter(|a| std::path::Path::new(&a.path).is_file()),
                );
            }
        }
        if texts.is_empty() && images.is_empty() && left_out {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "the agent didn't hear what you allowed",
            ));
        }
        if texts.is_empty() && images.is_empty() {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                "that turn has no message to send again",
            ));
        }
        let mut from = by.flatten();
        if let Some(loft_protocol::MessageFrom::Answer { .. }) = &from
            && texts.len() > 1
        {
            // With what else they wrote it is to be seen.
            from = Some(loft_protocol::MessageFrom::answer());
        }
        Ok(Outgoing {
            text: texts.join("\n\n"),
            attachments: images,
            from,
            most: None,
            lifted: None,
            answers: None,
            is_typed: false,
            with_others: Vec::new(),
        })
    }

    /// Whether `text` answers the question `asked` of thread `id`: it still
    /// waits, nothing else does, and it is one question that takes words. A
    /// form with several has places for them.
    fn is_answer(&self, id: &ThreadId, asked: &RequestId, text: &str) -> CoreResult<bool> {
        if !loft_protocol::can_be_answer(text) {
            return Ok(false);
        }
        let (thread, requests) = self.with_store(|s| Ok((s.thread(id)?, s.requests(id)?)))?;
        // What a reviewer held back is only ever pressed.
        let is_open =
            |it: &&loft_protocol::RuntimeRequest| it.status == RequestStatus::Open && !it.is_held();
        let mut open = requests.iter().filter(is_open);
        let (Some(thread), Some(only), None) = (thread, open.next(), open.next()) else {
            return Ok(false);
        };
        let is_one = only.id == *asked && only.questions().len() == 1;
        Ok(is_one && only.takes_a_message(&thread.harness))
    }

    /// The person wrote a message. `answers`: the question they had before
    /// them as they typed it.
    pub(crate) async fn person_sends(
        self: &Arc<Self>,
        id: &ThreadId,
        text: String,
        attachments: Vec<loft_protocol::Attachment>,
        way: Way,
        answers: Option<RequestId>,
        reply: Option<loft_protocol::ReplyMeta>,
    ) -> CoreResult<Response> {
        if text.trim().is_empty() && attachments.is_empty() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "empty message"));
        }
        let attachments = self.store_attachments(id, attachments).await?;
        let answers = match answers {
            Some(asked) if self.is_answer(id, &asked, &text)? => Some(asked),
            _ => None,
        };
        if self.person_typed(id, &text, answers.as_ref()).await == projects::Heard::Answer {
            if attachments.is_empty() {
                return Ok(Response::Ok);
            }
            // An answer is words. Its files come right after it.
            let files = Outgoing::beside_an_answer(attachments);
            let now = self.send_in(id, files.clone(), Way::Steer).await;
            return match now {
                Ok(told) => Ok(told),
                Err(_) => self.send_in(id, files, Way::Queue).await,
            };
        }
        let mut message = Outgoing::typed(text, attachments);
        (message.answers, message.is_typed) = (answers, true);
        if let Some(reply) = reply {
            let strip = |s: &str, max: usize| -> String {
                let cleaned: String = s
                    .chars()
                    .filter(|c| {
                        let v = *c as u32;
                        !c.is_control()
                            && !(0x202A..=0x202E).contains(&v)
                            && !(0x2066..=0x2069).contains(&v)
                            && !matches!(v, 0x200E | 0x200F | 0x061C | 0xFEFF)
                    })
                    .take(max)
                    .collect();
                cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
            };
            let speaker = strip(&reply.speaker, 60);
            let excerpt = strip(&reply.excerpt, 160);
            if !speaker.is_empty() && !excerpt.is_empty() && !reply.target.0.is_empty() {
                message.from = Some(loft_protocol::MessageFrom::Reply {
                    target: reply.target,
                    speaker,
                    excerpt,
                });
            }
        }
        let mut sent = self.send_in(id, message.clone(), way).await;
        // Their coordinator, or a thread, wrote there a moment ago.
        if matches!(&sent, Err(err) if err.code == ErrorCode::Conflict)
            && way == Way::Send
            && self.is_at_work_for_others(id)
        {
            sent = self.send_in(id, message, Way::Queue).await;
        }
        if sent.is_err() {
            self.person_not_heard(id);
        }
        sent
    }

    /// Give thread `id` a message, as if the person had sent it there.
    pub(crate) async fn send_in(
        self: &Arc<Self>,
        id: &ThreadId,
        message: Outgoing,
        way: Way,
    ) -> CoreResult<Response> {
        self.check_thread_goes_on(id)?;
        let _ = self.env_async().await;
        Box::pin(self.ensure_workspace(id, &message.text)).await?;
        self.thread_call(id, |reply| match way {
            Way::Send | Way::Scheduled => ThreadCmd::SendMessage {
                message,
                by_person: way == Way::Send,
                reply,
            },
            Way::Steer => ThreadCmd::Steer { message, reply },
            Way::Queue => ThreadCmd::Enqueue { message, reply },
        })
        .await
    }

    /// A project keeps its coordinator.
    fn check_no_coordinator(&self, id: &ThreadId) -> CoreResult<()> {
        if self.is_coordinator(id) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "a project's coordinator goes only with the project",
            ));
        }
        Ok(())
    }

    /// Validate and store uploaded images and files; the agent gets paths.
    async fn store_attachments(
        &self,
        thread_id: &ThreadId,
        attachments: Vec<loft_protocol::Attachment>,
    ) -> CoreResult<Vec<loft_protocol::AttachmentRef>> {
        const MAX_COUNT: usize = 10;
        const MAX_BYTES: usize = 20 * 1024 * 1024;
        if attachments.len() > MAX_COUNT {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("at most {MAX_COUNT} attachments per message"),
            ));
        }
        let dir = self.opts.attachments_dir.join(thread_id.as_str());
        let mut stored = Vec::new();
        for mut a in attachments {
            if let Some(raw_path) = a.path {
                let path = PathBuf::from(&raw_path);
                if !path.is_absolute() {
                    return Err(ErrorBody::new(
                        ErrorCode::BadRequest,
                        format!("`{}` must be an absolute path", a.name),
                    ));
                }
                let check_path = path.clone();
                let is_file = tokio::task::spawn_blocking(move || {
                    std::fs::metadata(&check_path).map(|m| m.is_file())
                })
                .await
                .map_err(internal)?
                .unwrap_or(false);
                if !is_file {
                    return Err(ErrorBody::new(
                        ErrorCode::BadRequest,
                        format!("`{}` could not be read", a.name),
                    ));
                }
                // Path-referenced attachments always go to the agent as file
                // paths, never inline image blocks.
                if a.mime.starts_with("image/") || a.mime.is_empty() {
                    a.mime = "application/octet-stream".into();
                }
                stored.push(loft_protocol::AttachmentRef {
                    name: a.name,
                    mime: a.mime,
                    path: raw_path,
                });
                continue;
            }
            let ext = match a.mime.as_str() {
                "image/png" => "png".to_owned(),
                "image/jpeg" => "jpg".to_owned(),
                "image/gif" => "gif".to_owned(),
                "image/webp" => "webp".to_owned(),
                // Any other file keeps its own extension (so the agent's
                // tools know what it is); a picture of a type agents don't
                // take is a file too.
                mime => {
                    if mime.starts_with("image/") || mime.is_empty() {
                        a.mime = "application/octet-stream".into();
                    }
                    file_extension(&a.name)
                }
            };
            if a.data.0.len() > MAX_BYTES {
                return Err(ErrorBody::new(
                    ErrorCode::BadRequest,
                    format!("`{}` is larger than 20 MB", a.name),
                ));
            }
            let path = dir.join(format!("{}.{ext}", uuid::Uuid::now_v7()));
            let (d, p, bytes) = (dir.clone(), path.clone(), a.data.0);
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&d)?;
                std::fs::write(&p, bytes)
            })
            .await
            .map_err(internal)?
            .map_err(internal)?;
            stored.push(loft_protocol::AttachmentRef {
                name: a.name,
                mime: a.mime,
                path: path.to_string_lossy().into_owned(),
            });
        }
        Ok(stored)
    }

    /// Every file under `dir` (gitignore-aware, ≤100k), cached for 15 s so
    /// typing `@…` doesn't rewalk the tree on each keystroke.
    async fn file_index(&self, dir: PathBuf) -> CoreResult<Arc<Vec<String>>> {
        const FRESH: Duration = Duration::from_secs(15);
        let cached = |dir: &PathBuf| {
            lock(&self.file_index)
                .get(dir)
                .filter(|(at, _)| at.elapsed() < FRESH)
                .map(|(_, files)| files.clone())
        };
        if let Some(files) = cached(&dir) {
            return Ok(files);
        }
        let _walking = self.file_walk.lock().await;
        // Whoever held the lock may have walked this very directory.
        if let Some(files) = cached(&dir) {
            return Ok(files);
        }
        let d = dir.clone();
        let files = Arc::new(
            tokio::task::spawn_blocking(move || workbench::walk_files(&d))
                .await
                .map_err(internal)?,
        );
        let mut index = lock(&self.file_index);
        // Lists nobody will be given again (every worktree is a directory of
        // its own, and a list can be 100k paths) are let go.
        index.retain(|_, (at, _)| at.elapsed() < FRESH);
        index.insert(dir, (std::time::Instant::now(), files.clone()));
        Ok(files)
    }

    /// The harness's CLI: the configured path, or its name on the login
    /// shell's PATH. `Err` names the binary that wasn't found.
    fn harness_bin(&self, harness: &HarnessId) -> Result<PathBuf, String> {
        let cfg = self.config();
        let env = self.env();
        self.harness_bin_in(&cfg, &env, harness)
    }

    fn harness_bin_in(
        &self,
        cfg: &loft_config::Config,
        env: &HashMap<String, String>,
        harness: &HarnessId,
    ) -> Result<PathBuf, String> {
        let custom_cmd = cfg
            .harness
            .acp
            .iter()
            .find(|a| a.id == harness.as_str())
            .map(|a| a.command.clone())
            .filter(|c| !c.trim().is_empty());
        let bin = match custom_cmd.as_deref() {
            Some(cmd) => cmd,
            None => match harness.as_str() {
                HarnessId::ANTIGRAVITY => "agy",
                HarnessId::KIRO => "kiro-cli",
                other => other,
            },
        };
        let hcfg = harness_config(cfg, harness);
        let path = if hcfg.path != "auto" {
            let candidate = PathBuf::from(&hcfg.path);
            if candidate.exists() {
                Some(candidate)
            } else {
                loft_config::which(
                    &hcfg.path,
                    env.get("PATH").map(String::as_str).unwrap_or(""),
                )
            }
        } else {
            loft_config::which(bin, env.get("PATH").map(String::as_str).unwrap_or(""))
        };
        path.ok_or_else(|| bin.to_owned())
    }

    /// Compute the current [`cli_probe::ProbeKey`] for `harness` in `env`.
    pub(crate) fn probe_key_for(
        &self,
        harness: &HarnessId,
        env: &HashMap<String, String>,
    ) -> Option<cli_probe::ProbeKey> {
        let cfg = self.config();
        let hcfg = harness_config(&cfg, harness);
        let path = self.harness_bin_in(&cfg, env, harness).ok()?;
        let is_ours = self.setups.holds(&path);
        let has_key = self.keys.signs_in(harness, env);
        cli_probe::ProbeKey::compute(harness, &path, &hcfg, env, is_ours, has_key)
    }

    /// Resolve the harness's CLI (config path or login PATH), ask its
    /// version, and whether a newer release is out on the channel it was
    /// installed from.
    async fn probe_harness(&self, harness: &HarnessId) -> CoreResult<Response> {
        let base_env = self.env_async().await;
        const PROBE_TTL: Duration = Duration::from_secs(60);
        // Short TTL for signed-out or keychain-backed auth so external terminal
        // logins are observed quickly while concurrent launch windows share one probe.
        const SHORT_AUTH_TTL: Duration = Duration::from_secs(5);
        const VERSION_PROBE_TIMEOUT: Duration =
            Duration::from_secs(if cfg!(test) { 60 } else { 10 });

        let cached_fresh = |key: &Option<cli_probe::ProbeKey>| {
            let known = lock(&self.harness_status_cache);
            let (at, status) = known.get(harness.as_str())?;
            if status.installed && !self.cli_probes.status_key_matches(harness, key) {
                return None;
            }
            let signed_out = status.auth.as_ref().is_some_and(|a| !a.signed_in);
            let ttl = if signed_out || cli_probe::uses_keychain_auth(harness.as_str()) {
                SHORT_AUTH_TTL
            } else {
                PROBE_TTL
            };
            (at.elapsed() < ttl).then(|| status.clone())
        };

        let initial_key = {
            let cfg = self.config();
            let hcfg = harness_config(&cfg, harness);
            let env = agent_env(&base_env, &hcfg);
            let has_key = self.keys.signs_in(harness, &env);
            self.harness_bin_in(&cfg, &base_env, harness)
                .ok()
                .and_then(|p| {
                    let is_ours = self.setups.holds(&p);
                    cli_probe::ProbeKey::compute(harness, &p, &hcfg, &env, is_ours, has_key)
                })
        };
        if let Some(status) = cached_fresh(&initial_key) {
            return Ok(Response::HarnessStatus { status });
        }
        // Coalesce duplicate in-flight ProbeHarness calls for the same harness.
        let _probe_guard = self.cli_probes.probe_lock(harness).await;
        let cfg = self.config();
        let path = self.harness_bin_in(&cfg, &base_env, harness);
        let hcfg = harness_config(&cfg, harness);
        let env = agent_env(&base_env, &hcfg);
        let can_be_set_up = hcfg.path == "auto" && self.setups.can_set_up(harness);
        let has_key = self.keys.signs_in(harness, &env);
        let is_ours = path.as_ref().is_ok_and(|p| self.setups.holds(p));
        let probe_key = path
            .as_ref()
            .ok()
            .and_then(|p| cli_probe::ProbeKey::compute(harness, p, &hcfg, &env, is_ours, has_key));
        let version_key = path
            .as_ref()
            .ok()
            .and_then(|p| cli_probe::VersionKey::compute(harness, p, &hcfg, &env));
        if let Some(status) = cached_fresh(&probe_key) {
            return Ok(Response::HarnessStatus { status });
        }
        let forgotten = self.forgotten.load(Ordering::Relaxed);
        let mut status = match path {
            Err(bin) => loft_protocol::HarnessStatus {
                installed: false,
                path: None,
                version: None,
                error: Some(format!("`{bin}` was not found on your login shell's PATH")),
                update: None,
                auth: None,
                is_ours: false,
                can_be_set_up,
            },
            Ok(path) => {
                // Static `--version` output is cached on disk by (binary stamp, PATH, config).
                let (version, error) = if let Some(cached_version) = version_key
                    .as_ref()
                    .and_then(|key| self.cli_probes.get_version(harness, key))
                {
                    (cached_version, None)
                } else {
                    // Declare `permit` before `output_within`: on cancellation or timeout,
                    // `output_within`'s process-group guard kills the child before `permit` drops.
                    let permit = self.cli_probes.acquire().await;
                    let mut asks = tokio::process::Command::new(&path);
                    asks.arg("--version").env_clear().envs(env.iter());
                    in_no_project(asks.as_std_mut(), &env);
                    asks.stdin(std::process::Stdio::null());
                    let out =
                        loft_harness::process::output_within(&mut asks, VERSION_PROBE_TIMEOUT)
                            .await;
                    drop(permit);
                    let (version, error) = match out {
                        Ok(Some(o)) if o.status.success() => (
                            String::from_utf8_lossy(&o.stdout)
                                .lines()
                                .next()
                                .map(|l| l.trim().to_owned()),
                            None,
                        ),
                        Ok(Some(o)) => {
                            let said = sign_in::last_line(&String::from_utf8_lossy(&o.stderr));
                            let nothing = || "it ended without a word".to_owned();
                            (
                                None,
                                Some(Some(said).filter(|s| !s.is_empty()).unwrap_or_else(nothing)),
                            )
                        }
                        Ok(None) => (None, Some("timed out checking agent version".to_owned())),
                        Err(e) => (None, Some(e.to_string())),
                    };
                    if error.is_none()
                        && let Some(key) = version_key
                    {
                        self.cli_probes.put_version(harness, key, version.clone());
                    }
                    (version, error)
                };
                // Auth is never disk-cached so external sign-in/out is always
                // revalidated live. Only acquire the CLI semaphore for harnesses
                // whose auth check may spawn a subprocess; `probe_harness_auth`
                // uses `output_within` so timeout or cancellation kills the
                // process group before `auth_permit` drops.
                let auth_permit =
                    if matches!(harness.as_str(), HarnessId::OPENCODE | HarnessId::COPILOT) {
                        None
                    } else {
                        self.cli_probes.acquire().await
                    };
                let mut auth = probe_harness_auth(harness.as_str(), &path, &env).await;
                drop(auth_permit);
                // Upstream release check runs outside the CLI semaphore and consults
                // the 6-hour disk cache so warm starts make zero network requests.
                let update = if let (Some(installed), Some(fetch)) =
                    (version.clone(), self.opts.fetch.clone())
                {
                    let id = harness.as_str().to_owned();
                    let path_for_upd = path.clone();
                    let env_for_upd = env.clone();
                    let latest = self.latest_releases.clone();
                    let cli_probes = self.cli_probes.clone();
                    tokio::task::spawn_blocking(move || {
                        let install = match is_ours {
                            true => agent_updates::own(&id)?,
                            false => agent_updates::locate(&id, &path_for_upd, &env_for_upd)?,
                        };
                        let newest = latest.get_with_cache(&install.source, &fetch, &cli_probes)?;
                        // Ours are what npm has, also when that took one back.
                        let is_due = match is_ours {
                            true => agent_updates::is_another(&newest, &installed),
                            false => agent_updates::is_newer(&newest, &installed),
                        };
                        is_due.then(|| loft_protocol::HarnessUpdate {
                            version: newest,
                            command: install.command_line(),
                        })
                    })
                    .await
                    .map_err(internal)?
                } else {
                    None
                };
                if has_key {
                    // Whoever is signed in there waits until it is taken away.
                    let it = auth.get_or_insert_default();
                    (it.signed_in, it.hint) = (true, None);
                    it.account = Some("API key".into());
                }
                if let Some(auth) = &mut auth {
                    auth.in_app = harness.as_str() == HarnessId::OPENCODE
                        || sign_in::Way::of(harness, false).is_some();
                }
                loft_protocol::HarnessStatus {
                    installed: true,
                    path: Some(path.to_string_lossy().into_owned()),
                    version,
                    error,
                    update,
                    auth,
                    is_ours,
                    can_be_set_up: false,
                }
            }
        };
        // Said by one that was started for a conversation: more to the point.
        status.error = self.why_it_fails(harness).or(status.error);
        // What was found before the agent changed is no longer true.
        let mut known = lock(&self.harness_status_cache);
        if self.forgotten.load(Ordering::Relaxed) == forgotten {
            let now = std::time::Instant::now();
            known.insert(harness.as_str().to_owned(), (now, status.clone()));
            self.cli_probes.set_status_key(harness, probe_key);
        }
        let is_true = self.forgotten.load(Ordering::Relaxed) == forgotten;
        drop(known);
        if is_true && !has_key {
            self.sign_ins_afar.heard(harness, &status);
        }
        Ok(Response::HarnessStatus { status })
    }

    /// Install the harness CLI's latest release with the package manager it
    /// came from, then probe it again.
    async fn update_harness(self: &Arc<Self>, harness: &HarnessId) -> CoreResult<Response> {
        let failed = |msg: String| ErrorBody::new(ErrorCode::Internal, msg);
        let env = self.env_async().await;
        let path = self
            .harness_bin(harness)
            .map_err(|bin| failed(format!("`{bin}` isn't installed")))?;
        if self.setups.holds(&path) {
            let stop = self.download_agent(harness)?;
            return match self.agent_stood(harness, &stop).await? {
                true => {
                    self.take_new_version(harness).await;
                    self.probe_harness(harness).await
                }
                // The person took it back.
                false => Ok(Response::Ok),
            };
        }
        let install = agent_updates::locate(harness.as_str(), &path, &env).ok_or_else(|| {
            failed("Aere Agents can't tell how this agent was installed; update it the way you installed it.".into())
        })?;
        let (program, args) = install.command.clone().ok_or_else(|| {
            failed("Aere Agents can't run this agent's package manager; update it the way you installed it.".into())
        })?;
        {
            let mut updating = lock(&self.updating);
            if !updating.insert(harness.as_str().to_owned()) {
                return Err(failed("It's already being updated.".into()));
            }
        }
        struct Done<'a>(&'a Core, HarnessId);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                lock(&self.0.updating).remove(self.1.as_str());
                // Those that looked meanwhile, also if it failed.
                self.0.look_for_versions(&self.1);
            }
        }
        let done = Done(self, harness.clone());

        // The package manager's own folder first, so npm finds the Node
        // that owns the package.
        let mut path_var = env.get("PATH").cloned().unwrap_or_default();
        if let Some(dir) = program.parent() {
            path_var = format!(
                "{}{}{path_var}",
                dir.to_string_lossy(),
                loft_config::PATH_SEPARATOR
            );
        }
        tracing::info!(harness = %harness.as_str(), command = ?install.command_line(), "updating an agent");
        let child = tokio::process::Command::new(&program)
            .args(&args)
            .env_clear()
            .envs(env.iter())
            .env("PATH", path_var)
            // Homebrew and npm ask nothing, but nobody could answer.
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(Duration::from_secs(15 * 60), child)
            .await
            .map_err(|_| failed("The update took more than 15 minutes and was stopped.".into()))?
            .map_err(|e| failed(format!("Couldn't run `{}`: {e}", program.display())))?;
        if !out.status.success() {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(12)..].join("\n");
            return Err(failed(format!(
                "`{}` failed:\n{tail}",
                install.command_line().unwrap_or_default()
            )));
        }
        drop(done);
        self.forget_agent(harness);
        self.take_new_version(harness).await;
        self.probe_harness(harness).await
    }

    /// [`agent_env`], with the person's own keys for that agent.
    pub(crate) fn env_with_keys(
        &self,
        agent: &HarnessId,
        base: &HashMap<String, String>,
        hcfg: &loft_config::HarnessConfig,
    ) -> HashMap<String, String> {
        let mut env = agent_env(base, hcfg);
        self.add_keys(agent, &mut env);
        env
    }

    /// Those it isn't given anyway.
    pub(crate) fn add_keys(&self, agent: &HarnessId, env: &mut HashMap<String, String>) {
        let keys = self.keys.of_agent(agent, env);
        env.extend(keys);
    }

    /// Another account or key is behind `harness` now, or none. What is at work
    /// ends with what it began with.
    pub(crate) fn account_changed(&self, harness: &HarnessId) {
        self.plan_use.other_pays(harness);
        self.forget_agent(harness);
    }

    /// Its program or its account changed, and either may offer other models.
    pub(crate) fn forget_agent(&self, harness: &HarnessId) {
        self.cli_probes.forget(harness);
        self.forget_agent_in_memory(harness);
    }

    /// Clear in-memory caches for `harness` while keeping disk probe entries
    /// (which self-invalidate on any binary stamp or env-hash mismatch).
    fn forget_agent_in_memory(&self, harness: &HarnessId) {
        // (First: who asks it now sees by this that their answer is old.)
        self.who_pays.forget_agent(harness);
        self.forget_plan(harness);
        let had = lock(&self.models).remove(harness.as_str());
        lock(&self.models_listed).remove(harness.as_str());
        self.forget_status(harness);
        if had.is_some() {
            self.models_changed(harness);
        }
        let agent = harness.clone();
        let _ = self.bus.send(BusMsg::AgentChanged { agent });
    }

    /// The same, but for what may be known of its models.
    pub(crate) fn forget_status(&self, harness: &HarnessId) {
        let mut known = lock(&self.harness_status_cache);
        self.forgotten.fetch_add(1, Ordering::Relaxed);
        known.remove(harness.as_str());
        self.cli_probes.clear_status_key(harness);
    }

    /// Models a live session reported (ACP agents list theirs at start).
    /// A session's list has no effort levels (ACP reports them only for
    /// the current model): those `list_models` found are kept, and what
    /// pays, which it doesn't say either. The model it is on is its own, and
    /// not what a new chat starts with.
    pub(crate) fn set_models(
        self: &Arc<Self>,
        harness: &HarnessId,
        mut models: Vec<loft_protocol::ModelInfo>,
    ) {
        let changed = {
            let mut all = lock(&self.models);
            let known = all.get(harness.as_str()).map_or(&[][..], Vec::as_slice);
            let by_id: HashMap<&str, _> = known.iter().map(|k| (k.id.as_str(), k)).collect();
            for m in &mut models {
                let Some(k) = by_id.get(m.id.as_str()) else {
                    continue;
                };
                if m.efforts.is_empty() {
                    m.efforts.clone_from(&k.efforts);
                    m.default_effort = m.default_effort.take().or(k.default_effort.clone());
                }
                m.pay = m.pay.take().or(k.pay.clone());
            }
            let usual = known.iter().find(|k| k.is_default).map(|k| &k.id);
            if let Some(usual) = usual.filter(|_| lock(&self.models_listed).contains(&harness.0))
                && models.iter().any(|m| m.id == *usual)
            {
                for m in &mut models {
                    m.is_default = m.id == *usual;
                }
            }
            if self.harness(harness).is_some_and(|h| h.pays_by_model()) {
                self.who_pays.say(harness, &mut models);
            }
            let changed = who_pays::look_different(known, &models);
            all.insert(harness.as_str().to_owned(), models);
            changed
        };
        if changed {
            self.models_changed(harness);
        }
        self.ask_who_pays(harness, false);
    }

    pub(crate) fn set_modes(&self, harness: &HarnessId, modes: Vec<loft_protocol::ModeInfo>) {
        let modes = loft_harness::modes::tidy(modes);
        if !modes.is_empty() {
            lock(&self.modes).insert(harness.as_str().to_owned(), modes);
        }
    }

    /// The mode `id` of a thread's agent: of those it offers in this
    /// conversation, if it said so, else as it was last heard to.
    fn mode_of(&self, thread: &Thread, id: &str) -> Option<loft_protocol::ModeInfo> {
        let own = thread.harness_sessions.get(thread.harness.as_str());
        let modes = match own {
            Some(own) if !own.modes.is_empty() => own.modes.clone(),
            _ => self.modes(&thread.harness),
        };
        modes.into_iter().find(|m| m.id.as_deref() == Some(id))
    }

    /// The modes `harness` was last heard to offer.
    pub(crate) fn modes(&self, harness: &HarnessId) -> Vec<loft_protocol::ModeInfo> {
        lock(&self.modes)
            .get(harness.as_str())
            .cloned()
            .unwrap_or_default()
    }

    /// The mode `id` of a thread's agent, with how much it lets it do by the
    /// list the agent gives, and which agent that is. Refused if it has no
    /// such mode, or isn't the one it was picked for.
    async fn mode_by_id(
        self: &Arc<Self>,
        thread: &ThreadId,
        id: &str,
        picked_for: Option<&HarnessId>,
    ) -> CoreResult<(modes::Picked, HarnessId)> {
        let thread = self
            .with_store(|s| s.thread(thread))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
        if picked_for.is_some_and(|agent| *agent != thread.harness) {
            return Err(thread::another_agent());
        }
        if self.modes(&thread.harness).is_empty() {
            // After a restart nothing has asked the agent yet.
            self.list_models(&thread.harness, false).await?;
        }
        let mode = self.mode_of(&thread, id).ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::BadRequest,
                "the agent has no such mode (any more)",
            )
        })?;
        Ok((modes::Picked::by_id(&mode), thread.harness))
    }

    /// Slash commands a live session of `thread` reported.
    pub(crate) fn set_commands(
        &self,
        thread: &Thread,
        commands: Vec<loft_protocol::SlashCommandInfo>,
    ) {
        if !commands.is_empty() {
            let key = (
                thread.harness.as_str().to_owned(),
                thread.cwd.clone(),
                self.works_on(thread),
            );
            lock(&self.commands).insert(key, (std::time::Instant::now(), commands));
        }
    }

    /// Ask `harness` directly for its account plan limits (no thread session),
    /// with a brief cache so hovering the footer and opening Settings ▸ Usage
    /// share the same answer.
    async fn plan_limits(&self, harness: &HarnessId, refresh: bool) -> CoreResult<Response> {
        let came = std::time::Instant::now();
        let kept = || {
            let last = self.last_answer(harness, refresh, came)?;
            Some(last.told().map(|info| Response::AgentInfo { info }))
        };
        if let Some(kept) = kept() {
            return kept;
        }
        // (Nothing is kept of a name no agent has.)
        let h = self.harness(harness).ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            )
        })?;
        let turn = Arc::new(self.plan_use.start(harness).await);
        if let Some(kept) = kept() {
            return kept;
        }
        // Once more if somebody signed in or out meanwhile, or a reply failed.
        for _ in 0..3 {
            let began = std::time::Instant::now();
            let said = self
                .start_for_limits(harness, h.clone(), turn.clone())
                .await;
            if let Some(answer) = self.keep_answer(harness, said, began) {
                return answer.told().map(|info| Response::AgentInfo { info });
            }
        }
        Err(ErrorBody::new(
            ErrorCode::Conflict,
            "its account just changed",
        ))
    }

    async fn start_for_limits(
        &self,
        harness: &HarnessId,
        h: Arc<dyn Harness>,
        turn: impl Send + 'static,
    ) -> CoreResult<serde_json::Value> {
        let base_env = self.env_async().await;
        let hcfg = harness_config(&self.config(), harness);
        if !hcfg.enabled {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "this agent is turned off",
            ));
        }
        let binary = (hcfg.path != "auto").then(|| PathBuf::from(&hcfg.path));
        // (With a key the plan isn't what pays.)
        let env = self.env_with_keys(harness, &base_env, &hcfg);
        let permit = self.cli_probes.acquire().await;
        let program = move || {
            // Until it ends, also when nobody waits for it any more.
            let _permit = permit;
            let _turn = turn;
            h.plan_limits(&env, binary)
        };
        let got = tokio::task::spawn_blocking(program)
            .await
            .map_err(internal)?
            .map_err(|err| ErrorBody::new(ErrorCode::Harness, format!("{err:#}")))?;
        got.ok_or_else(|| {
            let why = match harness.as_str() {
                HarnessId::OPENCODE => "Update OpenCode to see its limits.",
                HarnessId::ANTIGRAVITY => "Update Antigravity to see its limits.",
                _ => "this agent doesn't report plan limits",
            };
            ErrorBody::new(ErrorCode::Unsupported, why)
        })
    }

    async fn list_models(
        self: &Arc<Self>,
        harness: &HarnessId,
        refresh: bool,
    ) -> CoreResult<Response> {
        let answer = |models| Response::Models {
            models,
            modes: self.modes(harness),
            chats: self.chats_pay(harness),
        };
        let known = || {
            let models = lock(&self.models).get(harness.as_str()).cloned();
            models.filter(|_| !refresh && lock(&self.models_listed).contains(harness.as_str()))
        };
        if let Some(models) = known() {
            return Ok(answer(models));
        }
        let h = self.harness(harness).ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            )
        })?;
        // Every window asks at once when an agent's account changed: one of
        // them asks the agent, and the others take what that one got.
        let came = std::time::Instant::now();
        let listing = self.who_pays.listing(harness);
        let mut last = listing.lock().await;
        if let Some(models) = known() {
            return Ok(answer(models));
        }
        if let Some(last) = &*last
            && came <= (if refresh { last.began } else { last.ended })
        {
            return match (&last.error, self.known_models(harness)) {
                (Some(err), models) if refresh || models.is_empty() => Err(err.clone()),
                (_, models) => Ok(answer(models)),
            };
        }
        let began = std::time::Instant::now();
        let listed = self.list_models_now(harness, h, refresh).await;
        *last = Some(who_pays::Listing {
            began,
            ended: std::time::Instant::now(),
            error: listed.as_ref().err().cloned(),
        });
        drop(last);
        let models = listed?;
        self.ask_who_pays(harness, refresh);
        Ok(answer(models))
    }

    async fn list_models_now(
        &self,
        harness: &HarnessId,
        h: Arc<dyn Harness>,
        refresh: bool,
    ) -> CoreResult<Vec<loft_protocol::ModelInfo>> {
        let cached = lock(&self.models).get(harness.as_str()).cloned();
        let pays_by_model = h.pays_by_model();
        // (Somebody may sign in or out meanwhile: then this is from before.)
        let mut is_again = false;
        let (asked, before, probe_key) = loop {
            let before = self.who_pays.changed(harness);
            let (env, binary) = self.asked_with(harness).await;
            let probe_key = self.probe_key_for(harness, &env);
            if !refresh
                && let Some(key) = &probe_key
                && let Some(disk) = self.cli_probes.get_models(harness, key)
            {
                if pays_by_model && !disk.by_model.is_empty() {
                    let pays_age = disk.pays_age();
                    self.who_pays
                        .restore_cached(harness, &disk.models, disk.by_model, pays_age);
                }
                break (
                    Ok(loft_harness::Offered {
                        models: disk.models,
                        modes: disk.modes,
                    }),
                    before,
                    None,
                );
            }
            // Move the permit into the blocking worker so cancelling the
            // waiting future never releases the gate while the CLI still runs.
            let permit = self.cli_probes.acquire().await;
            let h = h.clone();
            let asked = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                h.list_models(&env, binary)
            });
            let asked = asked.await.map_err(internal)?;
            if self.who_pays.changed(harness) == before || is_again {
                break (asked, before, probe_key);
            }
            is_again = true;
        };
        let mut models = match asked {
            Ok(offered) => {
                if !offered.models.is_empty()
                    && let Some(key) = probe_key
                {
                    self.cli_probes.put_models(
                        harness,
                        key,
                        offered.models.clone(),
                        offered.modes.clone(),
                    );
                }
                self.set_modes(harness, offered.modes);
                offered.models
            }
            // What a session reported is better than nothing when loading
            // passively; an explicit refresh surfaces the error.
            Err(_) if !refresh && cached.is_some() => {
                return Ok(cached.unwrap_or_default());
            }
            Err(e) => return Err(ErrorBody::new(ErrorCode::Harness, format!("{e:#}"))),
        };
        // An empty answer isn't kept: ACP agents report theirs once a
        // session starts.
        if models.is_empty() {
            return Ok(cached.unwrap_or_default());
        }
        if !pays_by_model {
            for m in &mut models {
                m.pay = (m.pay.take()).map(|pay| self.with_source(harness, pay));
            }
        }
        let (had, is_new) = {
            let mut all = lock(&self.models);
            if pays_by_model {
                // As it was said last, until it is asked again.
                self.who_pays.say(harness, &mut models);
            }
            let is_new = self.who_pays.changed(harness) == before;
            if is_new {
                lock(&self.models_listed).insert(harness.as_str().to_owned());
            }
            (
                all.insert(harness.as_str().to_owned(), models.clone()),
                is_new,
            )
        };
        if is_new {
            self.models_say_who_pays(harness);
        }
        if had.is_some_and(|had| who_pays::look_different(&had, &models)) {
            self.models_changed(harness);
        }
        Ok(models)
    }

    /// The commands `harness` offers in `cwd` to `thread`, if it works there
    /// (asked without a session; kept for a few minutes, as skills can change
    /// on disk).
    async fn list_commands(
        self: &Arc<Self>,
        harness: &HarnessId,
        cwd: String,
        thread: Option<ThreadId>,
    ) -> CoreResult<Response> {
        const FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(5 * 60);
        let thread = match thread {
            Some(id) => self.with_store(|s| s.thread(&id))?,
            None => None,
        };
        let thread = thread.filter(|thread| thread.cwd == cwd);
        let works_on = thread.map(|thread| self.works_on(&thread));
        let key = (
            harness.as_str().to_owned(),
            cwd.clone(),
            works_on.clone().unwrap_or_default(),
        );
        if let Some((at, commands)) = lock(&self.commands).get(&key)
            && at.elapsed() < FRESH_FOR
        {
            return Ok(Response::Commands {
                commands: commands.clone(),
            });
        }
        let h = self.harness(harness).ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            )
        })?;
        let base_env = self.env_async().await;
        // Nobody is asked for a list: what the person didn't allow stays out.
        let hcfg = harness_config(&self.config(), harness);
        let binary = (hcfg.path != "auto").then(|| PathBuf::from(&hcfg.path));
        let env = self.env_with_keys(harness, &base_env, &hcfg);
        let core = self.clone();
        let list = move || match core.project_files_unasked(&*h, cwd.as_ref(), works_on.as_deref())
        {
            Some(files) => h.list_commands(&env, binary, &cwd, files),
            None => Ok(Vec::new()),
        };
        let commands = tokio::task::spawn_blocking(list)
            .await
            .map_err(internal)?
            .map_err(|e| ErrorBody::new(ErrorCode::Harness, format!("{e:#}")))?;
        if !commands.is_empty() {
            lock(&self.commands).insert(key, (std::time::Instant::now(), commands.clone()));
        }
        Ok(Response::Commands { commands })
    }

    fn reload_config(&self) -> CoreResult<Response> {
        let Some(paths) = &self.opts.paths else {
            return Ok(Response::Ok);
        };
        let config = loft_config::Config::load(paths)
            .map_err(|e| ErrorBody::new(ErrorCode::BadRequest, format!("{e:#}")))?;
        self.voice.unload_after_changed(config.voice.unload_after());
        let before = std::mem::replace(
            &mut *self.config.write().unwrap_or_else(|e| e.into_inner()),
            config,
        );
        self.config_rev.send_modify(|rev| *rev += 1);
        lock(&self.commands).clear();
        {
            let mut known = lock(&self.harness_status_cache);
            self.forgotten.fetch_add(1, Ordering::Relaxed);
            known.clear();
            self.cli_probes.clear_all_status_keys();
        }
        // Another program, or another key.
        let config = self.config();
        let started_with = |config: &loft_config::Config, agent: &HarnessId| {
            let config = harness_config(config, agent);
            (config.path, config.env)
        };
        for agent in self.harnesses.keys() {
            let agent = HarnessId(agent.clone());
            if started_with(&before, &agent) != started_with(&config, &agent) {
                self.forget_agent(&agent);
            }
        }
        tracing::info!("config reloaded");
        Ok(Response::Ok)
    }

    /// The environment agents and tools run with (the login shell's).
    pub fn env(&self) -> Arc<HashMap<String, String>> {
        self.env.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Like [`Core::env`], waiting for first-run background login-shell capture
    /// if no cached login env was available at daemon boot.
    pub(crate) async fn env_async(&self) -> Arc<HashMap<String, String>> {
        if let Some(mut rx) = self.opts.env_ready.clone()
            && !*rx.borrow()
        {
            let _ = rx.wait_for(|ready| *ready).await;
        }
        self.env()
    }

    /// Atomically replace the live login environment (called when background
    /// login-shell capture finishes after instant daemon boot).
    pub fn update_env(&self, new_env: Arc<HashMap<String, String>>) {
        let new_env = self.setups.login(new_env);
        let (keys_changed, before, after) = {
            let mut guard = self.env.write().unwrap_or_else(|e| e.into_inner());
            let before = std::mem::replace(&mut *guard, new_env);
            let keys_of = |env: &HashMap<String, String>| -> std::collections::BTreeMap<_, _> {
                env.iter()
                    .filter(|(name, _)| name.as_str() != "PATH" && who_pays::decides(name))
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            };
            (keys_of(&before) != keys_of(&guard), before, guard.clone())
        };
        let cfg = self.config();
        let mut agents: std::collections::HashSet<String> =
            self.harnesses.keys().cloned().collect();
        agents.extend(lock(&self.harness_status_cache).keys().cloned());
        for agent in agents {
            let harness = HarnessId(agent);
            let bin_changed = self.harness_bin_in(&cfg, &before, &harness)
                != self.harness_bin_in(&cfg, &after, &harness);
            if keys_changed || bin_changed {
                self.forget_agent_in_memory(&harness);
            }
        }
    }

    pub(crate) fn opts(&self) -> &CoreOptions {
        &self.opts
    }

    /// An id for a message joining a thread's queue.
    pub(crate) fn next_queued_id(&self) -> u64 {
        self.queued_ids
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn harness(&self, id: &HarnessId) -> Option<Arc<dyn Harness>> {
        self.harnesses.get(id.as_str()).cloned()
    }

    // -- startup ------------------------------------------------------------

    /// Crash recovery (PLAN §5.6): turns left running become interrupted,
    /// open approvals expire, streaming items are closed, threads go idle.
    pub fn recover(&self) -> CoreResult<usize> {
        self.take_up_deletions()?;
        secrets::sweep_secrets_dir(&self.opts.secrets_dir);
        let (turns, requests, items, threads) = self.with_store(|s| {
            Ok((
                s.running_turns()?,
                s.open_requests()?,
                s.in_progress_items()?,
                s.threads_needing_recovery()?,
            ))
        })?;
        let now = now_ms();
        let mut events = Vec::new();
        for mut item in items {
            item.status = ItemStatus::Completed;
            projects::stop_making(&mut item, |card, item| self.was_saved(card, item))?;
            item.updated_at_ms = now;
            events.push(Event::ItemUpserted { item });
        }
        for mut request in requests {
            // It waits for the person, not for a program that is gone.
            if request.holds_no_turn() {
                continue;
            }
            request.status = RequestStatus::Expired;
            events.push(Event::RequestUpdated { request });
        }
        let recovered_turns = turns.len();
        let resumed = self.resume_projects(&turns)?;
        for mut turn in turns {
            let id = &turn.thread_id;
            let line = resumed.iter().find_map(|event| match event {
                Event::QueueUpdated { thread_id, queue } if thread_id == id => Some(queue.clone()),
                _ => None,
            });
            let (requests, before, thread) =
                self.with_store(|s| Ok((s.requests(id)?, s.queue(id)?, s.thread(id)?)))?;
            events.extend(thread::held::cut_off(
                &turn.id,
                requests,
                &line.unwrap_or(before),
            ));
            turn.status = TurnStatus::Interrupted;
            turn.ended_at_ms = Some(now);
            let is_stopped = thread.is_some_and(|thread| projects::was_stopped(&thread, &turn));
            turn.error = (!is_stopped).then(|| projects::RESTARTED.into());
            events.push(Event::TurnUpdated { turn });
        }
        for mut thread in threads {
            let busy = matches!(
                thread.status,
                ThreadStatus::Running | ThreadStatus::WaitingApproval
            );
            // Background work died with the agent's process.
            let waiting = !thread.waiting_on.is_empty() || thread.starts_again;
            // A tab handed to a person closed with the browser.
            let handed = thread.handover.is_some();
            // A folder waited for that agent.
            let folders = thread.added.iter().any(|folder| folder.waits);
            if busy {
                thread.status = ThreadStatus::Idle;
                thread.updated_at_ms = now;
                // Nobody knows whether it had one after all, and worked.
                let needs_mode = |left: &loft_protocol::LeftAgent| {
                    left.stage == loft_protocol::LeftStage::NeedsMode
                };
                if thread.left.as_deref().is_some_and(needs_mode) {
                    thread.left = None;
                }
            }
            // No yes to one outlives the engine.
            let machines = !thread.on_machines.is_empty();
            if busy || waiting || handed || folders || machines {
                thread.waiting_on.clear();
                thread.nothing_waits();
                thread.starts_again = false;
                thread.handover = None;
                thread.on_machines.clear();
                if thread.status != ThreadStatus::Archived {
                    thread.status = self.status_at_rest(&thread)?;
                }
                events.push(Event::ThreadUpdated { thread });
            }
        }
        events.extend(resumed);
        self.commit(events)?;
        self.number_old_threads()?;
        self.give_old_projects_folders()?;
        self.forget_placed_artifacts();
        Ok(recovered_turns)
    }

    /// [`thread::at_rest`] for a thread that has no actor.
    pub(crate) fn status_at_rest(&self, thread: &Thread) -> CoreResult<ThreadStatus> {
        let last = self.with_store(|s| s.last_turn(&thread.id))?;
        let has_failed = last.is_some_and(|turn| turn.status == TurnStatus::Failed);
        Ok(thread::at_rest(thread, has_failed))
    }

    // -- queries ------------------------------------------------------------

    /// More of a thread than its snapshot carried, as live as the snapshot.
    fn thread_items(
        &self,
        thread_id: &ThreadId,
        page: loft_protocol::ItemsPage,
    ) -> CoreResult<Response> {
        let (mut items, older) = match page {
            loft_protocol::ItemsPage::Steps { of } => {
                let steps = self.with_store(|s| {
                    s.thread(thread_id)?
                        .ok_or_else(|| anyhow::anyhow!("thread not found"))?;
                    s.subagent_items(thread_id, &of)
                })?;
                (steps, false)
            }
            loft_protocol::ItemsPage::Before { ordinal } => {
                let page = self.with_store(|s| {
                    s.thread(thread_id)?
                        .ok_or_else(|| anyhow::anyhow!("thread not found"))?;
                    load_item_page(s, thread_id, Some(ordinal))
                })?;
                (page.items, page.older)
            }
        };
        let live = self.live();
        for item in items.iter_mut() {
            if let Some(l) = live.get(&item.id) {
                *item = l.clone();
            }
        }
        Ok(Response::Items { items, older })
    }

    pub fn snapshot(&self, topic: &Topic) -> CoreResult<Snapshot> {
        if let Topic::Terminal(id) = topic {
            let (terminal, replay, end) = self.terminals.snapshot(id)?;
            return Ok(Snapshot::Terminal {
                seq: end,
                terminal,
                replay: replay.into(),
            });
        }
        if matches!(
            topic,
            Topic::Door
                | Topic::DoorPage
                | Topic::DoorAsks
                | Topic::Machines
                | Topic::TerminalThere(_)
        ) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "the door for other machines is the daemon's",
            ));
        }
        if let Topic::AgentSetup = topic {
            return Ok(Snapshot::AgentSetup {
                agents: self.agent_setups().borrow().clone(),
            });
        }
        if matches!(topic, Topic::Devices | Topic::Device(_)) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "devices are snapshotted with `device_snapshot`",
            ));
        }
        if let Topic::Page(id) = topic {
            let (page, frame, seq) = self.pages.snapshot(id)?;
            return Ok(Snapshot::Page { seq, page, frame });
        }
        // Read under the store lock so `seq` is consistent with the data.
        let snap = self.with_store(|s| {
            let seq = s.max_seq()?;
            Ok(match topic {
                Topic::Workspace => {
                    // Most threads carry identical ~20 KB slash command lists
                    // (often >95% of the workspace payload). Keep commands only
                    // on the newest thread per harness (fallback for new threads);
                    // subscribed threads receive their full list in `Topic::Thread`.
                    let mut seen_cmds = std::collections::HashSet::new();
                    let threads = s
                        .threads()?
                        .into_iter()
                        .map(|t| {
                            let has_cmds =
                                !t.slash_commands.is_empty() || !t.command_info.is_empty();
                            if has_cmds && seen_cmds.insert(t.harness.as_str().to_owned()) {
                                t
                            } else if has_cmds {
                                t.without_commands()
                            } else {
                                t
                            }
                        })
                        .collect();
                    Some(Snapshot::Workspace {
                        seq,
                        projects: s.projects()?,
                        threads,
                        automations: s.automations()?,
                    })
                }
                Topic::Terminal(_)
                | Topic::Page(_)
                | Topic::Devices
                | Topic::Device(_)
                | Topic::Door
                | Topic::DoorPage
                | Topic::DoorAsks
                | Topic::Machines
                | Topic::TerminalThere(_)
                | Topic::AgentSetup => None,
                Topic::Thread(id) => match s.thread(id)? {
                    None => None,
                    Some(thread) => {
                        let page = load_item_page(s, id, None)?;
                        Some(Snapshot::Thread {
                            seq,
                            queue: s.queue(id)?,
                            turns: s.turns(id)?,
                            items: page.items,
                            requests: s.requests(id)?,
                            thread,
                            older: page.older,
                            outline: page.outline,
                        })
                    }
                },
            })
        })?;
        let mut snap =
            snap.ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
        if let Snapshot::Thread { items, .. } = &mut snap {
            let live = self.live();
            for item in items.iter_mut() {
                if let Some(l) = live.get(&item.id) {
                    *item = l.clone();
                }
            }
        }
        Ok(snap)
    }

    // -- requests -----------------------------------------------------------

    /// Requests that must run in arrival order on the connection (keystrokes
    /// to a terminal). Returns `None` for everything else.
    pub fn handle_inline(&self, req: &Request) -> Option<CoreResult<Response>> {
        match req {
            Request::TerminalInput {
                id,
                data,
                is_answer,
            } => {
                let taken = self.terminals.input(id, &data.0, *is_answer);
                Some(taken.map(|_| Response::Ok))
            }
            Request::TerminalResize {
                id,
                cols,
                rows,
                is_taken,
            } => {
                let sized = self.terminals.resize(id, *cols, *rows, *is_taken);
                Some(sized.map(|_| Response::Ok))
            }
            // Keys and clicks for a page, likewise.
            Request::PageInput { id, input } => {
                Some(self.pages.input(id, input.clone()).map(|_| Response::Ok))
            }
            _ => None,
        }
    }

    /// The latest picture of a page, if newer than `seq`.
    pub fn page_frame_after(
        &self,
        id: &loft_protocol::PageId,
        seq: u64,
    ) -> Option<loft_protocol::PageFrame> {
        self.pages.frame_after(id, seq)
    }

    pub fn page_info(&self, id: &loft_protocol::PageId) -> Option<loft_protocol::PageInfo> {
        self.pages.info(id)
    }

    /// A viewer started or stopped watching a page.
    pub async fn page_watching(&self, id: &loft_protocol::PageId, joined: bool) {
        self.pages.watching(id, joined).await;
    }

    /// Connection `conn` just used the page: what a view asks for next
    /// (say this, copy that) is for whoever is on that connection. `hears`:
    /// it plays sound on this computer ([`loft_protocol::SOUND`]).
    pub fn page_touched(&self, id: &loft_protocol::PageId, conn: u64, hears: bool) {
        self.pages.touched(id, conn, hears);
    }

    /// Connection `conn`, which plays sound on this computer, started or
    /// stopped watching a page: the page may be heard while one does.
    pub async fn page_hearing(&self, id: &loft_protocol::PageId, conn: u64, on: bool) {
        self.pages.hearing(id, conn, on).await;
    }

    /// The agent wrote more of a view, or finished it: its page, if one is
    /// open, shows it.
    pub(crate) fn view_written(
        self: &Arc<Self>,
        thread: &ThreadId,
        item: &ItemId,
        html: String,
        done: bool,
    ) {
        let (core, thread, item) = (self.clone(), thread.clone(), item.clone());
        tokio::spawn(async move {
            core.pages.update_view(&thread, &item, html, done).await;
        });
    }

    /// Where the daemon's browser keeps the profile of `thread`'s project
    /// (what one project's pages are signed in to, no other's are), and
    /// which browser. A thread that isn't one of ours (a file looked at
    /// outside any) shares a profile with nothing in it.
    fn browser_setup(&self, thread: &ThreadId) -> CoreResult<(PathBuf, Option<String>)> {
        self.browser_with(self.browser_folder(thread)?)
    }

    fn browser_with(&self, profile: PathBuf) -> CoreResult<(PathBuf, Option<String>)> {
        self.update_browser();
        Ok((profile, self.config().browser.executable))
    }

    /// The folder of the browser profile the thread's pages have.
    fn browser_folder(&self, thread: &ThreadId) -> CoreResult<PathBuf> {
        let project = self.with_store(|s| s.thread(thread))?.map(|t| t.project_id);
        match &project {
            Some(project) => self.browser_profile(project),
            None => self.browser_home().map(|home| home.join("files")),
        }
        .ok_or_else(|| ErrorBody::new(ErrorCode::Unsupported, "The browser isn't available here."))
    }

    fn browser_home(&self) -> Option<PathBuf> {
        let paths = self.opts().paths.as_ref()?;
        Some(paths.private_dir().join("browser"))
    }

    /// The folder of a project's browser profile.
    fn browser_profile(&self, project: &ProjectId) -> Option<PathBuf> {
        let name = pages::folder_name(project.as_str());
        Some(self.browser_home()?.join("projects").join(name))
    }

    /// No page in the daemon's browser reaches this port or these names
    /// ([`pages::Pages::keep_from`]).
    pub async fn keep_pages_from(&self, port: u16, names: &[String]) {
        self.pages.keep_from(port, names).await;
    }

    /// Nor these ports, ever: the door's (`crates/aere-door`), which opens and
    /// closes while a browser runs.
    pub fn always_keep_pages_from(&self, ports: &[u16]) {
        self.pages.always_keep_from(ports);
    }

    /// That listener is gone.
    pub fn keep_pages_from_nothing(&self) {
        self.pages.keep_from_nothing();
    }

    /// How an agent's browser commands run for `thread`.
    async fn drive_options(self: &Arc<Self>, thread: Option<&Thread>) -> pages::DriveOptions {
        let config = self.config();
        let file_roots = match thread {
            Some(thread) => {
                let (core, thread) = (self.clone(), thread.clone());
                let look = tokio::task::spawn_blocking(move || core.page_folders(&thread));
                look.await.unwrap_or_default()
            }
            None => Vec::new(),
        };
        let any_local_file = thread.is_some_and(|t| {
            agent_limits::thread_level(t.permission_mode)
                == loft_protocol::PermissionMode::FullAccess
        });
        pages::DriveOptions {
            search_template: config.browser.search_template(),
            human_input: config.browser.human_input(),
            // Uploads come from the thread's own workspace (or the
            // temporary folder); local pages from the workspace.
            file_roots,
            any_local_file,
            gate: thread.map(|t| self.site_gate(&t.id)),
            private_dir: self.opts.paths.as_ref().map(|p| p.private_dir()),
        }
    }

    /// [`Core::handle`] for a client on this computer (the Unix socket),
    /// which may also show local files in the daemon's browser: what it
    /// opens is its own user's. A browser session never may (ADR-0017 §4).
    pub async fn handle_local(self: &Arc<Self>, req: Request) -> CoreResult<Response> {
        match req {
            Request::PageOpen {
                thread_id,
                url: Some(url),
                width,
                height,
                scale,
                tab,
                new_tab,
            } if pages::is_file_url(&url) => {
                let open = Request::PageOpen {
                    thread_id,
                    url: None,
                    width,
                    height,
                    scale,
                    tab,
                    new_tab,
                };
                let Response::Page { page } = self.handle(open).await? else {
                    return Err(ErrorBody::new(ErrorCode::Internal, "no page"));
                };
                self.pages.open_file(&page.id, &url).await?;
                let page = self.pages.info(&page.id).unwrap_or(page);
                Ok(Response::Page { page })
            }
            Request::PageNavigate {
                id,
                nav: loft_protocol::PageNav::Url { url },
            } if pages::is_file_url(&url) && !self.pages.is_closed_off(&id) => {
                self.pages.open_file(&id, &url).await?;
                Ok(Response::Ok)
            }
            other => self.handle(other).await,
        }
    }

    /// The page that draws the view in `item` (a `show_ui` call of
    /// `thread`), opened if it isn't.
    async fn open_view(
        self: &Arc<Self>,
        thread: &ThreadId,
        item: &ItemId,
        width: u32,
        scale: f32,
        theme: Option<loft_protocol::ViewTheme>,
    ) -> CoreResult<loft_protocol::PageInfo> {
        // As it is being written, if it still is; else as it was kept.
        let live = self.live().get(item).cloned();
        let found = match live {
            Some(found) => Some(found),
            None => self.with_store(|s| s.item(thread, item))?,
        };
        let not_a_view = || ErrorBody::new(ErrorCode::NotFound, "That isn't a view.");
        let found = found
            .filter(|i| &i.thread_id == thread)
            .ok_or_else(not_a_view)?;
        let loft_protocol::ItemBody::ToolCall { tool, input, .. } = &found.body else {
            return Err(not_a_view());
        };
        if !loft_view::is_tool(tool) {
            return Err(not_a_view());
        }
        let done = input[loft_view::PARTIAL] != true;
        let html = input["html"].as_str().unwrap_or_default().to_owned();
        let state = self
            .with_store(|s| s.view_state(thread, item))?
            .unwrap_or(serde_json::Value::Null);
        let keep: pages::StateKeeper = {
            let core = Arc::downgrade(self);
            Arc::new(move |thread, item, state| {
                if let Some(core) = core.upgrade()
                    && let Err(err) = core.with_store(|s| s.set_view_state(thread, item, state))
                {
                    tracing::warn!(err = %err.message, "keeping a view's state");
                }
            })
        };
        let (profile, executable) = self.browser_setup(thread)?;
        self.pages
            .open_view(
                pages::ViewRequest {
                    thread: thread.clone(),
                    item: item.clone(),
                    html,
                    done,
                    width,
                    scale,
                    theme,
                    state,
                    keep,
                },
                executable.as_deref(),
                &profile,
                self.bus.clone(),
            )
            .await
    }

    /// An agent's `show_ui` call: find (or make) its item, load the page
    /// once, and say what went wrong in it, if anything did.
    async fn show_view(
        self: &Arc<Self>,
        thread_id: ThreadId,
        title: Option<String>,
        html: String,
    ) -> CoreResult<Response> {
        let view = loft_view::parse(&serde_json::json!({ "title": title, "html": html }))
            .map_err(|problem| ErrorBody::new(ErrorCode::BadRequest, problem))?;
        // The harness reports the call on its own channel; give that a
        // moment to arrive before deciding it never will.
        let mut item_id = None;
        for attempt in 0..3 {
            let make = attempt == 2;
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            let (title, html) = (view.title.clone(), view.html.clone());
            let reply = self
                .thread_call(&thread_id, |reply| ThreadCmd::ShowView {
                    title,
                    html,
                    make,
                    reply,
                })
                .await?;
            if let Response::Json { value } = reply
                && let Some(id) = value["item_id"].as_str()
            {
                item_id = Some(ItemId(id.to_owned()));
                break;
            }
        }
        let item_id = item_id.ok_or_else(|| internal("the view has no item"))?;
        // Load it with nobody looking, to tell the agent whether it runs.
        let (problems, unchecked) = match self
            .open_view(&thread_id, &item_id, UNWATCHED_VIEW_WIDTH, 2.0, None)
            .await
        {
            Ok(_) => (
                self.pages
                    .view_problems(&thread_id, &item_id, VIEW_CHECK)
                    .await,
                None,
            ),
            Err(err) => (Vec::new(), Some(err.message)),
        };
        Ok(Response::Json {
            value: serde_json::json!({
                "item_id": item_id.0,
                "problems": problems,
                "unchecked": unchecked,
            }),
        })
    }

    /// A message goes its own way: some of the others end in one, and what
    /// answers all of them takes so much room on the stack (0.7 MB in a debug
    /// build) that it mustn't be there twice.
    pub async fn handle(self: &Arc<Self>, req: Request) -> CoreResult<Response> {
        self.check_goes_on(&req)?;
        match req {
            Request::SendMessage {
                thread_id,
                text,
                attachments,
            } => {
                self.person_sends(&thread_id, text, attachments, Way::Send, None, None)
                    .await
            }
            other => Box::pin(self.handle_other(other)).await,
        }
    }

    async fn handle_other(self: &Arc<Self>, req: Request) -> CoreResult<Response> {
        match req {
            Request::Ping => Ok(Response::Pong),
            Request::AddProject { path, name } => {
                self.make_room_at(&path).await;
                self.add_project(path, name)
            }
            Request::EarlierChats { harness, after } => {
                let page = self.earlier_chats(harness, after).await?;
                Ok(Response::EarlierChats { page })
            }
            Request::OpenEarlierChat { harness, id } => self.open_earlier_chat(harness, id).await,
            Request::RenameEarlierChat { harness, id, title } => {
                self.rename_earlier_chat(harness, id, &title).await
            }
            Request::HideEarlierChat {
                harness,
                id,
                hidden,
                at_agent,
            } => {
                self.hide_earlier_chat(harness, id, hidden, at_agent)?;
                Ok(Response::Ok)
            }
            // (Together, and boxed: each arm here takes room on the stack of
            // whoever asks for anything.)
            Request::NewProject { .. }
            | Request::EditProject { .. }
            | Request::ArchiveProject { .. }
            | Request::LookAtFolder { .. }
            | Request::FindFolders { .. }
            | Request::CreateChat { .. }
            | Request::SetChatFolder { .. }
            | Request::ChangeChatFolders { .. } => Box::pin(self.handle_named(req)).await,
            Request::CreateProject {
                parent,
                name,
                github,
            } => self.create_project(parent, name, github).await,
            Request::GitHubLogin => {
                let env = self.env_async().await;
                let login = worktrees::blocking(move || Ok(loft_git::github_login(&env)))
                    .await?
                    .unwrap_or_default();
                Ok(Response::Text { text: login })
            }
            Request::RenameProject { project_id, name } => {
                if name.trim().is_empty() {
                    return Err(ErrorBody::new(ErrorCode::BadRequest, "empty name"));
                }
                let name = loft_protocol::project_name(&name);
                let mut project = self
                    .with_store(|s| s.project(&project_id))?
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
                project.name = name;
                self.commit(vec![Event::ProjectUpdated {
                    project: project.clone(),
                }])?;
                Ok(Response::Project { project })
            }
            Request::MuteProject {
                project_id,
                is_muted,
            } => {
                let mut project = self
                    .with_store(|s| s.project(&project_id))?
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
                if project.is_muted != is_muted {
                    project.is_muted = is_muted;
                    self.commit(vec![Event::ProjectUpdated {
                        project: project.clone(),
                    }])?;
                }
                Ok(Response::Project { project })
            }
            Request::RemoveProject { project_id } => {
                self.delete_now(Doomed::Project { project_id }).await
            }
            Request::GetSettings => self.get_settings(),
            Request::UsageReport {
                utc_offset_min,
                from_day,
                to_day,
            } => self.usage_report(utc_offset_min, from_day, to_day),
            Request::ChangeSetting { key, value } => self.change_setting(&key, &value),
            Request::SaveTheme { toml, select, id } => {
                self.save_theme(&toml, select, id.as_deref())
            }
            Request::SetProjectIcon { project_id, icon } => {
                let mut project = self
                    .with_store(|s| s.project(&project_id))?
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
                let icon = icon.map(|i| i.trim().to_owned()).filter(|i| !i.is_empty());
                // An image from elsewhere (an agent's pick) is copied in,
                // so it stays put.
                let icon = match (icon, self.opts().paths.as_ref().map(|p| p.home.as_path())) {
                    (Some(src), Some(home))
                        if !already_an_icon(std::path::Path::new(&src), home) =>
                    {
                        let src = expand_tilde(&src);
                        if !src.is_file() {
                            return Err(ErrorBody::new(
                                ErrorCode::BadRequest,
                                format!("{} isn't a file", src.display()),
                            ));
                        }
                        // It becomes readable to browser sessions: an image,
                        // never any other file named as one.
                        if !loft_config::icons::drawable(&src) {
                            return Err(ErrorBody::new(
                                ErrorCode::BadRequest,
                                format!(
                                    "{} isn't an image (SVG, PNG, ICO, JPEG, WebP or GIF under 2 MB)",
                                    src.display()
                                ),
                            ));
                        }
                        let ext = src
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("png")
                            .to_ascii_lowercase();
                        let dir = home.join("icons");
                        let dest = dir.join(format!("{}-{}.{ext}", project_id.as_str(), now_ms()));
                        std::fs::create_dir_all(&dir)
                            .and_then(|_| std::fs::copy(&src, &dest))
                            .map_err(internal)?;
                        Some(dest.to_string_lossy().into_owned())
                    }
                    // By its real name, however it was written.
                    (icon, _) => icon.map(|icon| {
                        loft_config::canonicalize(&icon)
                            .map_or(icon, |real| real.to_string_lossy().into_owned())
                    }),
                };
                let before = std::mem::replace(&mut project.icon, icon);
                self.commit(vec![Event::ProjectUpdated {
                    project: project.clone(),
                }])?;
                self.drop_picture(before);
                Ok(Response::Project { project })
            }
            Request::SetProjectDefaults {
                project_id,
                defaults,
            } => self.set_project_defaults(&project_id, defaults).await,
            Request::CloneProject {
                parent,
                source,
                github,
            } => self.clone_project(parent, source, github).await,
            Request::CreateThread {
                project_id,
                harness,
                title,
            } => self.create_thread(project_id, harness, title),
            message @ Request::SendMessage { .. } => Box::pin(self.handle(message)).await,
            Request::Steer {
                thread_id,
                text,
                attachments,
                reply,
            } => {
                self.person_sends(&thread_id, text, attachments, Way::Steer, None, reply)
                    .await
            }
            Request::Enqueue {
                thread_id,
                text,
                attachments,
                answers,
                reply,
            } => {
                self.person_sends(&thread_id, text, attachments, Way::Queue, answers, reply)
                    .await
            }
            Request::OpenCoordinator {
                project_id,
                harness,
            } => self.open_coordinator(project_id, harness).await,
            Request::PressCard {
                project_id,
                thread_id,
                request_id,
                press,
            } => {
                self.press_card(&project_id, &thread_id, &request_id, &press, false)
                    .await
            }
            Request::ProjectContext { project_id } => self.project_context(&project_id).await,
            Request::ChangeProjectContext { project_id, change } => {
                self.change_project_context(&project_id, change).await
            }
            Request::AllowChange {
                thread_id,
                request_id,
                keys,
            } => self.allow_change(&thread_id, &request_id, keys).await,
            Request::SetChangeUndone {
                project_id,
                id,
                is_undone,
            } => self.set_change_undone(&project_id, &id, is_undone).await,
            Request::CheckToolDraft { project_id, draft } => {
                self.check_tool_draft(&project_id, draft).await
            }
            Request::AgentsTools { project_id } => self.agents_tools(&project_id).await,
            Request::MoveToolHere {
                project_id,
                name,
                agents,
                seen,
            } => self.move_tool_here(&project_id, name, agents, seen).await,
            Request::MoveToolBack {
                project_id,
                tool_id,
            } => self.move_tool_back(&project_id, &tool_id).await,
            Request::CheckProjectTool {
                project_id,
                tool_id,
            } => self.check_project_tool(&project_id, &tool_id).await,
            Request::StopToolCheck {
                project_id,
                tool_id,
            } => self.stop_tool_check(&project_id, &tool_id),
            Request::StartToolSignIn {
                project_id,
                tool_id,
            } => self.start_tool_sign_in(&project_id, &tool_id).await,
            Request::FinishToolSignIn { tool_id, .. } => self.finish_tool_sign_in(&tool_id).await,
            Request::StopToolSignIn {
                project_id,
                tool_id,
            } => self.stop_tool_sign_in(&project_id, &tool_id),
            Request::FindPlugins {
                project_id,
                search,
                opens,
            } => self.find_plugins(&project_id, search, opens).await,
            Request::LookAtPlugin {
                project_id,
                look,
                at,
            } => self.look_at_plugin(&project_id, look, at).await,
            Request::StopLookingAtPlugin { look } => Ok(self.stop_looking(&look)),
            Request::AddPlugin {
                project_id,
                look,
                keys,
            } => self.add_plugin(&project_id, look, keys).await,
            Request::PluginIcon { project_id, logo } => self.plugin_icon(&project_id, logo).await,
            Request::AddMarketplace { repo } => self.add_marketplace(repo).await,
            Request::RemoveMarketplace { repo } => self.remove_marketplace(repo).await,
            Request::RestoreMarketplace { repo } => self.restore_marketplace(repo).await,
            Request::StartPlanned {
                project_id,
                card,
                step,
            } => self.start_planned(&project_id, &card, step).await,
            Request::LookAtAgent { agent, read } => self.look_at_agent(agent, read).await,
            Request::ChangeAgent { agent, change } => self.change_agent(agent, change).await,
            Request::SignInForAgent { agent, item } => self.sign_in_for_agent(agent, item).await,
            Request::FindAgentPlugins {
                agent,
                typed,
                most,
                opens,
            } => self.find_agent_plugins(agent, (typed, most), opens).await,
            Request::OpenAgentPlugin { look, at } => self.open_agent_plugin(look, at).await,
            Request::AgentPluginPage { look } => self.agent_plugin_page(look).await,
            Request::CloseAgentPlugin { look } => Ok(self.close_agent_plugin(&look)),
            Request::FindAgentPackage { name } => self.find_agent_package(name).await,
            Request::AgentPluginIcon { logo } => self.agent_plugin_icon(logo).await,
            Request::ListNotes { project_id } => self.list_notes(&project_id).await,
            Request::ReadNote { project_id, file } => self.read_note(&project_id, file).await,
            Request::SaveNote {
                project_id,
                draft,
                over,
            } => self.save_note(&project_id, draft, over).await,
            Request::DeleteNote { project_id, file } => self.delete_note(&project_id, file).await,
            Request::RestoreNote {
                project_id,
                file,
                version,
            } => self.restore_note(&project_id, file, version).await,
            Request::ForgetNotes { project_id } => self.forget_all_notes(&project_id).await,
            Request::ListArtifacts { project_id } => self.list_artifacts(&project_id).await,
            Request::ListAllArtifacts => self.list_all_artifacts().await,
            Request::ReadArtifact { artifact_id } => self.read_artifact(&artifact_id).await,
            Request::RenameArtifact { artifact_id, title } => {
                self.rename_artifact(&artifact_id, title).await
            }
            Request::PinArtifact {
                artifact_id,
                pinned,
            } => self.pin_artifact(&artifact_id, pinned).await,
            Request::MakeArtifactLatest {
                artifact_id,
                version,
            } => self.make_artifact_latest(&artifact_id, version).await,
            Request::DuplicateArtifact {
                artifact_id,
                version,
            } => self.duplicate_artifact(&artifact_id, version).await,
            Request::DeleteArtifact { artifact_id } => self.delete_artifact(&artifact_id).await,
            Request::RestoreArtifact { artifact_id } => self.restore_artifact(&artifact_id).await,
            Request::AddArtifactComment {
                artifact_id,
                version,
                anchor,
                body,
            } => {
                self.add_artifact_comment(&artifact_id, version, anchor, body)
                    .await
            }
            Request::EditArtifactComment {
                artifact_id,
                comment_id,
                body,
            } => {
                self.edit_artifact_comment(&artifact_id, &comment_id, body)
                    .await
            }
            Request::RemoveArtifactComments {
                artifact_id,
                comment_ids,
            } => {
                self.remove_artifact_comments(&artifact_id, &comment_ids)
                    .await
            }
            Request::RestoreArtifactComments {
                artifact_id,
                comment_ids,
            } => {
                self.restore_artifact_comments(&artifact_id, &comment_ids)
                    .await
            }
            Request::SendArtifactComments {
                artifact_id,
                comment_ids,
                to,
            } => {
                self.send_artifact_comments(&artifact_id, &comment_ids, to.as_ref())
                    .await
            }
            Request::ArtifactOpen {
                artifact_id,
                version,
                play,
                width,
                height,
                scale,
                is_dark,
            } => {
                let size = (width, height, scale);
                self.open_artifact(&artifact_id, version, play.as_deref(), size, is_dark)
                    .await
            }
            Request::ArtifactCanvas { id, ask } => self.ask_canvas(&id, ask).await,
            Request::DesignFrames {
                artifact_id,
                version,
            } => self.design_frames(&artifact_id, version).await,
            Request::AskAboutArtifact {
                artifact_id,
                text,
                part,
                to,
            } => {
                self.ask_about_artifact(&artifact_id, text, part.as_ref(), to.as_ref())
                    .await
            }
            Request::DrawArtifact {
                artifact_id,
                change_id,
                design,
                files,
                gone,
                steps,
                base,
                on,
            } => {
                self.draw_device_artifact(
                    &artifact_id,
                    &change_id,
                    design,
                    files,
                    gone,
                    steps,
                    base,
                    on,
                )
                .await
            }
            Request::ArtifactPicture { artifact_id } => self.artifact_picture(&artifact_id).await,
            Request::CopyArtifact {
                artifact_id,
                version,
                frame,
            } => {
                self.copy_artifact(&artifact_id, version, frame.as_deref())
                    .await
            }
            Request::PlaceArtifact {
                artifact_id,
                version,
            } => self.place_artifact(&artifact_id, version).await,
            Request::SaveArtifact {
                artifact_id,
                version,
                format,
                frame,
                to,
            } => {
                let to = PathBuf::from(to);
                self.save_artifact(&artifact_id, version, format, frame.as_deref(), to)
                    .await
            }
            Request::ArtifactAt { id, x, y, to } => self.artifact_at(&id, (x, y), to).await,
            Request::ArtifactTakesPress { id, x, y } => {
                self.artifact_takes_press(&id, (x, y)).await
            }
            Request::ArtifactPins { id } => self.artifact_pins(&id).await,
            Request::AgentTools | Request::AgentToolCall { .. } => Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "only an agent has these tools",
            )),
            Request::SetThreadResolved {
                thread_id,
                resolved,
            } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::Resolve {
                    resolved,
                    stop: false,
                    by_agent: false,
                    step: None,
                    reply,
                })
                .await
            }
            Request::Dequeue { thread_id, id } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::Dequeue { id, reply })
                    .await
            }
            Request::MoveQueued { thread_id, id, to } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::MoveQueued { id, to, reply })
                    .await
            }
            Request::SendQueued { thread_id, id } => {
                let _ = self.env_async().await;
                self.ensure_workspace(&thread_id, "").await?;
                self.thread_call(&thread_id, |reply| ThreadCmd::SendQueued { id, reply })
                    .await
            }
            Request::HandOff { thread_id, to } => {
                if let Some(to) = &to {
                    let thread = self.load_thread(&thread_id)?;
                    if thread.status == ThreadStatus::Archived {
                        return Err(ErrorBody::new(
                            ErrorCode::Conflict,
                            "the thread is archived",
                        ));
                    }
                    // Picked by hand, and waits for the next message: nothing
                    // is made for it before that.
                    if *to == thread.harness && !self.was_cut_off(&thread)? {
                        return Ok(Response::Ok);
                    }
                    let _ = self.env_async().await;
                    self.ensure_workspace(&thread_id, "").await?;
                }
                self.thread_call(&thread_id, |reply| ThreadCmd::HandOff { to, reply })
                    .await
            }
            Request::SendQueueNow { thread_id, first } => {
                let _ = self.env_async().await;
                self.ensure_workspace(&thread_id, "").await?;
                let (stops, mut stopped) = oneshot::channel();
                let sent = self
                    .thread_call(&thread_id, |reply| ThreadCmd::SendQueueNow {
                        first,
                        stops,
                        reply,
                    })
                    .await?;
                // It was stopped for that, and its threads as with any stop.
                if stopped.try_recv().is_ok() {
                    self.stop_below(&thread_id, false).await?;
                }
                Ok(sent)
            }
            Request::ResumeAtReset { thread_id, on } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::ResumeAtReset { on, reply })
                    .await
            }
            Request::Interrupt { thread_id } => self.interrupt(&thread_id, false).await,
            Request::StopWork { thread_id } => self.interrupt(&thread_id, true).await,
            Request::AgentInfo { thread_id, kind } => {
                let _ = self.env_async().await;
                self.thread_call(&thread_id, |reply| ThreadCmd::AgentInfo { kind, reply })
                    .await
            }
            Request::PlanLimits { harness, refresh } => self.plan_limits(&harness, refresh).await,
            Request::StopSubagent { thread_id, item_id } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::StopSubagent {
                    item_id,
                    reply,
                })
                .await
            }
            Request::RespondRequest {
                thread_id,
                request_id,
                decision,
                reply: answer,
            } => {
                // First, so that who asks next how far it is hears it.
                let sets_up = decision == loft_protocol::DecisionKind::AllowOnce
                    && self.asks_for_a_browser(&thread_id, &request_id)?;
                if sets_up {
                    self.begin_browser();
                }
                let done = self
                    .respond(&thread_id, request_id, decision, answer, None, false)
                    .await;
                if sets_up {
                    self.answer_browser_cards().await;
                }
                done
            }
            Request::SetPermissionMode {
                thread_id,
                mode,
                id,
                agent,
            } => {
                // How much one of the agent's own modes allows is what the
                // agent's list says, never the caller.
                let (picked, agent) = match &id {
                    Some(id) => {
                        let by_id = self.mode_by_id(&thread_id, id, agent.as_ref());
                        let (picked, agent) = by_id.await?;
                        (picked, Some(agent))
                    }
                    None => {
                        let level = mode;
                        let picked = modes::Picked {
                            level,
                            ..Default::default()
                        };
                        (picked, agent)
                    }
                };
                self.thread_call(&thread_id, |reply| ThreadCmd::SetPermissionMode {
                    picked,
                    agent,
                    reply,
                })
                .await
            }
            Request::Shutdown { .. } => Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "shutdown is handled by the daemon",
            )),
            Request::WebStatus
            | Request::WebRotateToken
            | Request::WebRevokeSession { .. }
            | Request::WebRevokeAllSessions => Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "web access is handled by the daemon",
            )),
            Request::MachineWork => Ok(Response::MachineWork {
                work: self.machine_work(),
            }),
            Request::SetMachineWork { machine, may } => {
                self.set_machine_work(machine.as_deref(), may)
            }
            Request::StopMachineWork { thread_id, machine } => {
                self.stop_machine_work(&thread_id, &machine);
                Ok(Response::Ok)
            }
            Request::DoorShare { .. }
            | Request::DoorAnswer { .. }
            | Request::DoorRemove { .. }
            | Request::TerminalThere { .. }
            | Request::DoorGrant { .. }
            | Request::DoorWish { .. }
            | Request::DoorScreenGrant { .. }
            | Request::DoorScreenWish { .. }
            | Request::DoorStopScreen { .. }
            | Request::DoorConnect { .. }
            | Request::DoorConnectSsh { .. }
            | Request::DoorConfirm { .. }
            | Request::Machine { .. } => Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "the door for other machines is handled by the daemon",
            )),
            Request::UiFiles { known } => Ok(Response::UiFiles {
                files: self.ui_files(known.as_deref(), false)?.map(Box::new),
            }),
            Request::PutUiState { name, json } => self.put_ui_state(&name, &json),
            Request::DeleteTheme { id } => self.delete_theme(&id),
            Request::ProjectIcon { project_id } => {
                let core = self.clone();
                let file = tokio::task::spawn_blocking(move || core.project_icon(&project_id))
                    .await
                    .map_err(internal)??;
                Ok(Response::File { file })
            }
            Request::ProjectActions {
                project_id,
                thread_id,
            } => {
                let core = self.clone();
                let actions = tokio::task::spawn_blocking(move || {
                    core.project_actions(&project_id, thread_id.as_ref())
                })
                .await
                .map_err(internal)??;
                Ok(Response::Actions { actions })
            }
            Request::ReadPath {
                path,
                thread_id,
                offset,
            } => {
                let core = self.clone();
                let file = tokio::task::spawn_blocking(move || {
                    core.read_path(&path, thread_id.as_ref(), false, offset)
                })
                .await
                .map_err(internal)??;
                Ok(Response::File { file })
            }
            Request::FilesExist { paths, thread_id } => {
                let core = self.clone();
                let files = tokio::task::spawn_blocking(move || {
                    core.files_exist(&paths, thread_id.as_ref(), false)
                })
                .await
                .map_err(internal)?;
                Ok(Response::FilesExist { files })
            }
            Request::ListDir { root, rel_path } => {
                let core = self.clone();
                let entries = tokio::task::spawn_blocking(move || core.list_dir(&root, &rel_path))
                    .await
                    .map_err(internal)??;
                Ok(Response::DirListing { entries })
            }
            Request::ReadFile {
                root,
                rel_path,
                offset,
            } => {
                let core = self.clone();
                let file =
                    tokio::task::spawn_blocking(move || core.read_file(&root, &rel_path, offset))
                        .await
                        .map_err(internal)??;
                Ok(Response::File { file })
            }
            Request::GetDiff {
                thread_id,
                scope,
                from,
            } => {
                if let Some(from) = &from {
                    self.check_agent_reads(from, &thread_id)?;
                }
                Ok(Response::Diff {
                    diff: self.diff(&thread_id, scope).await?,
                })
            }
            Request::ThreadItems { thread_id, page } => self.thread_items(&thread_id, page),
            Request::TerminalOpen {
                root,
                cols,
                rows,
                key,
                command,
                folder,
            } => {
                let command = command.filter(|c| !c.trim().is_empty());
                if let Some(terminal) = key
                    .as_deref()
                    .and_then(|k| self.terminals.reattach(k, cols, rows))
                {
                    // Its shell is live: the command goes in only if what
                    // it ran before has ended.
                    if let Some(command) = &command {
                        self.terminals.run_if_idle(&terminal.id, command);
                    }
                    return Ok(Response::Terminal { terminal });
                }
                let dir = match folder {
                    Some(name) => self.entry_dir(&root, &name)?,
                    None => self.root_dir(&root)?,
                };
                let env = self.env_async().await;
                let terminal = self
                    .terminals
                    .open(&dir, (cols, rows), key, command, &env)?;
                Ok(Response::Terminal { terminal })
            }
            Request::TerminalInput {
                id,
                data,
                is_answer,
            } => {
                self.terminals.input(&id, &data.0, is_answer)?;
                Ok(Response::Ok)
            }
            Request::TerminalResize {
                id,
                cols,
                rows,
                is_taken,
            } => {
                self.terminals.resize(&id, cols, rows, is_taken)?;
                Ok(Response::Ok)
            }
            Request::ListTerminals { key_prefix } => Ok(Response::Terminals {
                terminals: self.terminals.list_prefix(&key_prefix),
            }),
            Request::TerminalClose { id } => {
                self.terminals.close(&id)?;
                Ok(Response::Ok)
            }
            Request::PageOpen {
                thread_id,
                url,
                width,
                height,
                scale,
                tab,
                new_tab,
            } => {
                // The thread has to be one of ours.
                self.with_store(|s| s.thread(&thread_id))?
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such thread"))?;
                let (profile, executable) = self.browser_setup(&thread_id)?;
                let page = self
                    .pages
                    .open(
                        thread_id,
                        pages::Which::asked(tab, new_tab),
                        url,
                        width,
                        height,
                        scale,
                        executable.as_deref(),
                        &profile,
                        self.bus.clone(),
                    )
                    .await?;
                Ok(Response::Page { page })
            }
            Request::PageOpenFile {
                root,
                rel_path,
                width,
                height,
                scale,
            } => {
                let page = self
                    .open_file_preview(root, rel_path, width, height, scale, false)
                    .await?;
                Ok(Response::Page { page })
            }
            Request::DeviceList => {
                let (devices, support) = self.devices.refresh().await;
                Ok(Response::Devices { devices, support })
            }
            Request::DeviceBoot {
                id,
                thread_id,
                wait: false,
            } => {
                self.devices.boot(&id, thread_id.as_ref()).await?;
                Ok(Response::Ok)
            }
            Request::DeviceBoot {
                id,
                thread_id,
                wait: true,
            } => Ok(Response::Device {
                device: self
                    .devices
                    .boot_and_wait(&id, thread_id.as_ref(), devices::BOOT_WAIT)
                    .await?,
            }),
            Request::DeviceShutdown { id } => {
                self.devices.shutdown(&id).await?;
                Ok(Response::Ok)
            }
            Request::DeviceInput {
                id,
                input,
                thread_id,
            } => {
                self.devices.input(&id, input, thread_id.as_ref()).await?;
                Ok(Response::Ok)
            }
            Request::DeviceCapture { id, thread_id } => Ok(Response::Picture {
                png: self.devices.capture(&id, thread_id.as_ref()).await?.into(),
            }),
            Request::DeviceApp { id, app, thread_id } => {
                self.devices.app(&id, app, thread_id.as_ref()).await?;
                Ok(Response::Ok)
            }
            Request::DeviceSet { id, setting } => {
                self.devices.set(&id, setting).await?;
                Ok(Response::Ok)
            }
            Request::DeviceSettings { id } => Ok(Response::DeviceSettings {
                settings: self.devices.settings(&id).await?,
            }),
            Request::PageList { thread_id } => Ok(Response::Pages {
                pages: self.pages.tabs(&thread_id),
            }),
            Request::PageNavigate { id, nav } => {
                // A view has nowhere to go.
                if self.pages.is_view(&id) {
                    return Err(ErrorBody::new(
                        ErrorCode::BadRequest,
                        "A view can't be sent to an address.",
                    ));
                }
                self.pages.navigate(&id, nav).await?;
                Ok(Response::Ok)
            }
            Request::ViewOpen {
                thread_id,
                item_id,
                width,
                scale,
                theme,
            } => {
                let page = self
                    .open_view(&thread_id, &item_id, width, scale, Some(*theme))
                    .await?;
                Ok(Response::Page { page })
            }
            Request::ViewTheme { id, theme } => {
                self.pages.theme_view(&id, &theme).await?;
                Ok(Response::Ok)
            }
            Request::ViewState { thread_id, item_id } => Ok(Response::Json {
                value: self
                    .with_store(|s| s.view_state(&thread_id, &item_id))?
                    .unwrap_or(serde_json::Value::Null),
            }),
            Request::ViewKeep {
                thread_id,
                item_id,
                state,
            } => {
                if state.to_string().len() > loft_view::MAX_STATE {
                    return Err(ErrorBody::new(
                        ErrorCode::BadRequest,
                        "That is more than a view may ask to have remembered.",
                    ));
                }
                self.with_store(|s| s.set_view_state(&thread_id, &item_id, &state))?;
                Ok(Response::Ok)
            }
            Request::ShowView {
                thread_id,
                title,
                html,
            } => self.show_view(thread_id, title, html).await,
            Request::PageInput { id, input } => {
                self.pages.input(&id, input)?;
                Ok(Response::Ok)
            }
            Request::PageResize {
                id,
                width,
                height,
                scale,
            } => {
                self.pages.resize(&id, width, height, scale).await?;
                Ok(Response::Ok)
            }
            Request::PageSelection { id } => Ok(Response::Text {
                text: self.pages.selection(&id).await?,
            }),
            Request::PageClose { id } => {
                if let Ok(shown) = self.pages.artifact_shown(&id) {
                    // (What was typed on it a moment ago is kept.)
                    self.settles_canvas(shown.artifact()).await;
                }
                self.pages.close(&id).await?;
                Ok(Response::Ok)
            }
            Request::PageZoom { id, zoom } => {
                self.pages.zoom(&id, zoom).await?;
                Ok(Response::Ok)
            }
            Request::PageEmulate { id, device } => {
                self.pages.emulate(&id, device).await?;
                Ok(Response::Ok)
            }
            Request::PageClearData { id, cookies, cache } => {
                self.pages.clear_data(&id, cookies, cache).await?;
                if cookies {
                    self.forget_sites();
                }
                Ok(Response::Ok)
            }
            Request::PageCapture { id } => Ok(Response::Picture {
                png: self.pages.capture(&id).await?.into(),
            }),
            Request::PageAnnotate { id, on } => {
                self.pages.annotate(&id, on).await?;
                Ok(Response::Ok)
            }
            Request::PageUnpin { id, n } => {
                self.pages.unpin(&id, n).await?;
                Ok(Response::Ok)
            }
            Request::PageHandoffDone { id } => {
                self.pages.handover_done(&id)?;
                Ok(Response::Ok)
            }
            Request::BrowserCall {
                thread_id,
                command,
                tab,
            } => self.browser_request(thread_id, command, tab).await,
            Request::SetModel {
                thread_id,
                model,
                agent,
            } => self.set_model(&thread_id, model, agent).await,
            Request::SetEffort {
                thread_id,
                effort,
                agent,
            } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::SetEffort {
                    effort,
                    agent,
                    reply,
                })
                .await
            }
            Request::SetThreadHarness {
                thread_id,
                harness,
                model,
                effort,
            } => {
                self.set_agent(&thread_id, harness, model, effort, false)
                    .await
            }
            Request::SetThreadWorkspace {
                thread_id,
                worktree,
                base,
            } => self.set_thread_workspace(&thread_id, worktree, base),
            Request::ListBranches { project_id } => self.list_branches(&project_id).await,
            Request::MergeThread { thread_id, message } => {
                self.merge_thread(&thread_id, message).await
            }
            Request::LookAtMerge { thread_id } => {
                let look = self.look_at_merge(&thread_id).await?;
                Ok(Response::Merge { look })
            }
            Request::ForkThread {
                thread_id,
                harness,
                share_workspace,
                at_turn,
            } => {
                let id = ThreadId::new();
                self.fork_thread(id, &thread_id, harness, share_workspace, at_turn)
                    .await
            }
            Request::ReloadConfig => self.reload_config(),
            Request::UpdateStatus => Ok(Response::UpdateCheck {
                check: self.update_status(),
            }),
            Request::CheckForUpdates { automatic } => Ok(Response::UpdateCheck {
                check: self.check_for_updates(automatic).await,
            }),
            Request::ListModels { harness, refresh } => self.list_models(&harness, refresh).await,
            Request::ListCommands {
                harness,
                cwd,
                thread_id,
            } => self.list_commands(&harness, cwd, thread_id).await,
            Request::ProbeHarness { harness } => self.probe_harness(&harness).await,
            Request::UpdateHarness { harness } => self.update_harness(&harness).await,
            Request::SetUpAgent { harness, action } => self.set_up_agent(&harness, action).await,
            Request::AgentAccounts { harness } => self.agent_accounts(&harness).await,
            Request::ServiceKeys => Ok(Response::ServiceKeys {
                keys: self.service_keys().await,
            }),
            Request::ChangeKeys { change } => self.change_keys(change).await,
            Request::FindFiles { root, query, limit } => {
                let dir = self.root_dir(&root)?;
                let files = self.file_index(dir).await?;
                Ok(Response::Paths {
                    paths: workbench::fuzzy_find(&files, &query, limit.min(100) as usize),
                })
            }
            Request::CreatePullRequest { thread_id } => self.create_pull_request(&thread_id).await,
            Request::RefreshPullRequest { thread_id } => {
                self.refresh_pull_request(&thread_id).await
            }
            Request::RevertTurn { thread_id, turn_id } => {
                self.revert_turn(&thread_id, &turn_id).await
            }
            Request::RetryTurn { thread_id, turn_id } => {
                let _ = self.env_async().await;
                self.retry_turn(&thread_id, &turn_id).await
            }
            Request::DeleteThread { thread_id } => {
                self.delete_now(Doomed::Thread { thread_id }).await
            }
            Request::LookAtDelete { what } => {
                let takes = self.look_at_delete(&what).await?;
                Ok(Response::Takes { takes })
            }
            Request::Delete {
                what,
                told,
                keep_copies,
            } => self.delete(what, told, keep_copies).await,
            Request::UndoDelete { id } => self.undo_delete(&id).await,
            Request::CleanUpWorktree { thread_id } => {
                self.clean_up_worktree(&thread_id, true).await
            }
            Request::RestoreBranch { thread_id } => self.restore_branch(&thread_id).await,
            Request::WorktreeLeftovers => self.worktree_leftovers().await,
            Request::RemoveWorktreeLeftovers { leftovers } => {
                self.remove_worktree_leftovers(leftovers).await
            }
            Request::AskOnce {
                prompt,
                harness,
                model,
            } => {
                self.ask_once(prompt, harness.unwrap_or_else(HarnessId::claude), model)
                    .await
            }
            Request::SetDraft { thread_id, text } => {
                let draft = (!text.trim().is_empty()).then_some(text);
                self.thread_call(&thread_id, |reply| ThreadCmd::SetDraft { draft, reply })
                    .await
            }
            Request::RenameThread { thread_id, title } => {
                self.rename_thread(&thread_id, &title).await
            }
            Request::MarkSeen { thread_ids } => self.mark_seen(&thread_ids),
            Request::UnarchiveThread { thread_id } => self.unarchive_thread(&thread_id).await,
            Request::ArchiveThread { thread_id, force } => {
                self.check_no_coordinator(&thread_id)?;
                self.archive_thread(&thread_id, force).await
            }
            Request::SpawnThread {
                from,
                prompt,
                title,
                harness,
                model,
                effort,
                permission_mode,
                worktree,
                top_level,
                chat,
            } => {
                self.spawn_thread(forks::SpawnSpec {
                    from,
                    prompt,
                    title,
                    harness,
                    model,
                    effort,
                    permission_mode,
                    worktree,
                    top_level,
                    chat,
                })
                .await
            }
            Request::ThreadOutcome { thread_id, from } => {
                if let Some(from) = &from {
                    self.check_agent_reads(from, &thread_id)?;
                }
                Ok(Response::Json {
                    value: self.thread_outcome(&thread_id)?,
                })
            }
            Request::SearchThreads { query, limit } => Ok(Response::SearchHits {
                hits: self.search_threads(&query, limit.min(500) as usize)?,
            }),
            Request::ListThreads {
                query,
                project_id,
                from,
            } => {
                let readable = match &from {
                    Some(from) => Some(self.agent_reads(from)?),
                    None => None,
                };
                Ok(Response::Json {
                    value: self.list_threads_json(
                        query.as_deref(),
                        project_id.as_ref(),
                        readable.as_ref(),
                    )?,
                })
            }
            Request::ReadThread {
                thread_id,
                detail,
                from,
            } => {
                if let Some(from) = &from {
                    self.check_agent_reads(from, &thread_id)?;
                }
                Ok(Response::Text {
                    text: self.read_thread_text(&thread_id, detail)?,
                })
            }
            Request::RequestSecret {
                thread_id,
                label,
                reason,
                target,
            } => {
                let thread = self.load_thread(&thread_id)?;
                let prompt = secrets::validate_and_resolve(
                    label,
                    reason,
                    target,
                    &thread.cwd,
                    &self.opts.secrets_dir,
                )?;
                let handle = self.thread_handle(&thread_id)?;
                let (tx, rx) = oneshot::channel();
                handle
                    .send(ThreadCmd::AskSecret {
                        prompt,
                        decided: tx,
                    })
                    .map_err(|_| internal("thread actor stopped"))?;
                match rx.await {
                    Ok(Ok(value)) => Ok(Response::Json { value }),
                    Ok(Err(err)) => Err(err),
                    Err(_) => Err(ErrorBody::new(
                        ErrorCode::Forbidden,
                        "The secret request expired before the user answered.",
                    )),
                }
            }
            Request::SubmitSecret {
                thread_id,
                request_id,
                value,
            } => {
                self.thread_call(&thread_id, |reply| ThreadCmd::SubmitSecret {
                    request_id,
                    value,
                    reply,
                })
                .await
            }
            Request::DeleteSecret { path } => {
                let secrets_dir = self.opts.secrets_dir.clone();
                tokio::task::spawn_blocking(move || secrets::delete_ephemeral(&secrets_dir, &path))
                    .await
                    .map_err(internal)??;
                Ok(Response::Ok)
            }
            Request::ListAutomations => Ok(Response::Json {
                value: self.automations_json(None)?,
            }),
            Request::SaveAutomation { id, spec, from } => self.save_automation(id, spec, from),
            Request::SetAutomationEnabled { id, enabled } => {
                self.set_automation_enabled(&id, enabled)
            }
            Request::DeleteAutomation { id } => self.delete_automation(&id),
            Request::RunAutomation { id } => self.run_automation_now(&id).await,
            Request::BrowserApp { action } => self.browser_app(action).await,
            Request::VoiceStatus => self.voice_status(),
            Request::VoiceDownload { model } => self.voice_download(&model),
            Request::VoiceCancelDownload { model } => self.voice_cancel_download(&model),
            Request::VoiceRemoveModel { model } => self.voice_remove(&model).await,
            Request::VoiceUnload => self.voice_unload().await,
            Request::VoiceTranscribe {
                audio,
                language,
                model,
            } => self.voice_transcribe(audio.0, language, model).await,
            Request::VoiceCleanup {
                transcript,
                before,
                after,
            } => self.voice_cleanup(transcript, before, after).await,
            Request::VoiceLiveStart { language } => self.voice_live_start(language).await,
            Request::VoiceLiveFeed { id, audio } => self.voice_live_feed(id, audio.0).await,
            Request::VoiceLiveFinish { id, audio } => self.voice_live_finish(id, audio.0).await,
            Request::VoiceLiveCancel { id } => self.voice_live_cancel(id).await,
            Request::GitFileAction {
                thread_id,
                path,
                action,
            } => {
                self.git_file_action(&thread_id, &path, action).await?;
                Ok(Response::Ok)
            }
            Request::LookUpPulls { thread_id, pulls } => {
                self.look_up_pulls(&thread_id, pulls, false).await
            }
            Request::FindMedia {
                thread_id,
                target,
                pressed,
                typed,
            } => Ok(Response::Media {
                found: self
                    .find_media(&thread_id, &target, Said { pressed, typed })
                    .await?,
            }),
            Request::PullRequestDetails { thread_id } => Ok(Response::PullRequestDetails {
                details: self.pull_request_details(&thread_id).await?,
            }),
            Request::ListIssues {
                project_id,
                query,
                limit,
            } => Ok(Response::Issues {
                issues: self
                    .list_issues(&project_id, query.as_deref(), limit)
                    .await?,
            }),
            Request::ListPorts { thread_id } => {
                let prefix = format!("thread:{}", thread_id.as_str());
                let pids = self.terminals.pids_prefix(&prefix);
                let ports = tokio::task::spawn_blocking(move || ports::discover_for_pids(&pids))
                    .await
                    .map_err(internal)?;
                Ok(Response::Ports { ports })
            }
            Request::ListPrompts { project_id } => {
                let core = self.clone();
                let prompts =
                    tokio::task::spawn_blocking(move || core.list_prompts(project_id.as_ref()))
                        .await
                        .map_err(internal)??;
                Ok(Response::Prompts { prompts })
            }
            Request::SavePrompt {
                project_id,
                scope,
                id,
                name,
                description,
                body,
            } => {
                let core = self.clone();
                let prompts = tokio::task::spawn_blocking(move || {
                    core.save_prompt(project_id.as_ref(), scope, &id, &name, &description, &body)
                })
                .await
                .map_err(internal)??;
                Ok(Response::Prompts { prompts })
            }
            Request::DeletePrompt {
                project_id,
                scope,
                id,
            } => {
                let core = self.clone();
                let prompts = tokio::task::spawn_blocking(move || {
                    core.delete_prompt(project_id.as_ref(), scope, &id)
                })
                .await
                .map_err(internal)??;
                Ok(Response::Prompts { prompts })
            }
            Request::WriteFile {
                root,
                rel_path,
                content,
            } => {
                let core = self.clone();
                tokio::task::spawn_blocking(move || core.write_file(&root, &rel_path, &content))
                    .await
                    .map_err(internal)??;
                Ok(Response::Ok)
            }
            Request::InspectWorkspaceContext { project_id } => {
                let core = self.clone();
                let context = tokio::task::spawn_blocking(move || {
                    core.inspect_workspace_context(project_id.as_ref())
                })
                .await
                .map_err(internal)??;
                Ok(Response::WorkspaceContext { context })
            }
            Request::GitApplyPatch {
                thread_id,
                patch,
                cached,
                reverse,
            } => {
                self.git_apply_patch(&thread_id, &patch, cached, reverse)
                    .await?;
                Ok(Response::Ok)
            }
            Request::ListVerifyChecks { project_id } => Ok(Response::VerifyChecks {
                checks: self.project_verify_checks(&project_id)?,
            }),
            Request::RunVerify { thread_id, check } => {
                self.run_verify(&thread_id, check.as_deref()).await
            }
            Request::AllowCommands {
                project_id,
                thread_id,
                commands,
            } => {
                self.allow_commands(&project_id, thread_id.as_ref(), commands)?;
                Ok(Response::Ok)
            }
            Request::ListAllowed { project_id } => {
                self.project(&project_id)?;
                Ok(Response::Allowed {
                    allowed: self.allowed_in(&project_id),
                })
            }
            Request::TakeBackAllowed {
                project_id,
                allowed,
            } => {
                self.project(&project_id)?;
                self.take_back_here(&project_id, &allowed)?;
                Ok(Response::Ok)
            }
            Request::PutBackAllowed {
                project_id,
                allowed,
                at,
            } => {
                self.allow_here(&project_id, allowed, Some(at))?;
                Ok(Response::Ok)
            }
        }
    }

    pub(crate) async fn rename_thread(
        self: &Arc<Self>,
        id: &ThreadId,
        title: &str,
    ) -> CoreResult<Response> {
        let title = agent_limits::one_line(title, NAME);
        if title.is_empty() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "empty title"));
        }
        self.thread_call(id, |reply| ThreadCmd::Rename { title, reply })
            .await
    }

    fn add_project(&self, path: String, name: Option<String>) -> CoreResult<Response> {
        let (project, _) = self.project_at(ProjectId::new(), path, name, false)?;
        Ok(Response::Project { project })
    }

    /// The project for a repository that was made or cloned for it: each of
    /// its threads gets a copy, unless the settings say otherwise.
    fn add_repository(&self, dir: &std::path::Path, name: Option<String>) -> CoreResult<Response> {
        let copies = self.config().worktrees.mode != "local";
        let path = dir.to_string_lossy().into_owned();
        let (project, _) = self.project_at(ProjectId::new(), path, name, copies)?;
        Ok(Response::Project { project })
    }

    /// The project of this folder that was deleted a moment ago makes room for
    /// a new one: it can't come back beside that.
    pub(crate) async fn make_room_at(&self, path: &str) {
        let Ok(path) = loft_config::canonicalize(expand_tilde(path)) else {
            return;
        };
        let path = path.to_string_lossy();
        let there = self.with_store(|s| match s.project_by_path(&path)? {
            Some(_) => Ok(None),
            None => s.project_by_path_even_aside(&path),
        });
        if let Ok(Some(project)) = there {
            self.finish_deletions(&project.id, None).await;
        }
    }

    /// The project with this folder, and whether it is a new one, which
    /// then has this id.
    fn project_at(
        &self,
        id: ProjectId,
        path: String,
        name: Option<String>,
        own_copy: bool,
    ) -> CoreResult<(Project, bool)> {
        let chats = loft_config::canonicalize(&self.opts().chats_dir).ok();
        let is_chats = chats.is_some_and(|chats| {
            loft_config::canonicalize(expand_tilde(&path)).is_ok_and(|path| path == chats)
        });
        let root_path = match is_chats {
            true => (loft_config::canonicalize(expand_tilde(&path)).map_err(internal)?)
                .to_string_lossy()
                .into_owned(),
            false => self.picked(&path)?,
        };
        let is_git = !is_chats && named_projects::is_git(&root_path);
        let _alone = lock(&self.finding_projects);
        // One that is put away stays so: the folder gets a new one.
        let there = self.with_store(|s| s.projects())?;
        let mut there = there
            .into_iter()
            .filter(|p| p.root_path == root_path && !p.is_archived);
        if let Some(project) = there.next() {
            return Ok((project, false));
        }
        let folder = loft_protocol::WorkFolder {
            path: root_path.clone(),
            own_copy: is_git && (own_copy || self.config().worktrees.mode == "worktree"),
            is_git,
        };
        let project = Project {
            name: name.map_or_else(
                || named_projects::named_after(&root_path),
                |name| loft_protocol::project_name(&name),
            ),
            root_path,
            created_at_ms: now_ms(),
            folders: if is_chats { Vec::new() } else { vec![folder] },
            stamp: named_projects::some_star(&id),
            is_archived: false,
            defaults: Default::default(),
            icon: None,
            is_muted: false,
            id,
        };
        self.commit(vec![Event::ProjectAdded {
            project: project.clone(),
        }])?;
        Ok((project, true))
    }

    /// A thread without a project: it lives in the built-in "Chats" project
    /// and works in an empty folder of its own.
    /// Delete every thread of the project (stopping them, removing their
    /// worktrees and checkpoints), then its entry. Files stay on disk.
    /// `copies`: what becomes of the worktrees.
    pub(crate) async fn remove_project_with(
        self: &Arc<Self>,
        id: &ProjectId,
        copies: &mut deleting::Copies,
    ) -> CoreResult<()> {
        let project = self
            .with_store(|s| s.project_even_aside(id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
        // Its automations first: they would start threads in it.
        let gone: Vec<Event> = self
            .with_store(|s| s.automations_and_aside())?
            .into_iter()
            .filter(|a| &a.spec.project_id == id)
            .map(|a| Event::AutomationDeleted {
                automation_id: a.id,
            })
            .collect();
        self.commit(gone)?;
        let threads = self.with_store(|s| s.threads_of_and_aside(id))?;
        for t in threads {
            match self.delete_thread_with(&t.id, copies).await {
                // The clean-up of old ones was faster.
                Err(err) if err.code == ErrorCode::NotFound => {}
                done => done?,
            }
        }
        self.forget_notes(&project).await?;
        self.forget_allowed_here(id)?;
        // (Its chats are gone already: this is no reason to keep it.)
        if let Err(err) = self.forget_artifacts(&project, false).await {
            tracing::warn!(project = %id, err = %err.message, "its artifacts stay");
        }
        if let Err(err) = self.forget_context(&project).await {
            tracing::warn!(project = %id, err = %err.message, "its context stays");
        }
        self.commit(vec![Event::ProjectRemoved {
            project_id: id.clone(),
        }])?;
        let own = format!("project:{}", id.as_str());
        self.terminals.close_prefix(&own);
        self.drop_picture(project.icon.clone());
        self.remove_made_folder(&project);
        lock(&self.folders_taken_out).remove(id);
        // Somebody may have saved one in between. Who does from here on sees
        // that the project is gone.
        if let Err(err) = self.forget_notes(&project).await {
            tracing::warn!(project = %id, err = %err.message, "some of its notes stay");
        }
        if let Err(err) = self.forget_context(&project).await {
            tracing::warn!(project = %id, err = %err.message, "some of its context stays");
        }
        if let Err(err) = self.forget_artifacts(&project, true).await {
            tracing::warn!(project = %id, err = %err.message, "some of its artifacts stay");
        }
        // And what its browser was signed in to.
        if let Some(profile) = self.browser_profile(id) {
            self.pages.remove_profile(&profile).await;
        }
        self.forget_allowed(id);
        Ok(())
    }

    async fn create_project(
        &self,
        parent: Option<String>,
        name: String,
        github: bool,
    ) -> CoreResult<Response> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "the project needs a name",
            ));
        }
        let parent = match parent {
            Some(p) => expand_tilde(&p),
            None => self.opts().projects_dir.clone(),
        };
        // "Pinball Stats" → pinball-stats (-2, -3… if taken).
        let slug = worktrees::slug_or(&name, "project");
        let mut dir = parent.join(&slug);
        let mut n = 2;
        while dir.exists() {
            dir = parent.join(format!("{slug}-{n}"));
            n += 1;
        }
        let (at, env, title) = (dir.clone(), self.env_async().await, name.clone());
        let committed = worktrees::blocking(move || {
            loft_git::init_repo(&at)?;
            loft_git::first_commit(&at, &title, &env)
        })
        .await?;
        let added = self.add_repository(&dir, Some(name))?;
        if github {
            let repo = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(slug);
            let (at, env) = (dir.clone(), self.env_async().await);
            if let Err(e) =
                worktrees::blocking(move || loft_git::publish_github(&at, &repo, committed, &env))
                    .await
            {
                return Err(ErrorBody::new(
                    ErrorCode::Conflict,
                    format!(
                        "The project was created, but publishing it to GitHub failed: {}",
                        e.message
                    ),
                ));
            }
        }
        Ok(added)
    }

    async fn clone_project(
        &self,
        parent: String,
        source: String,
        github: bool,
    ) -> CoreResult<Response> {
        let source = source.trim().to_owned();
        if source.is_empty() {
            return Err(ErrorBody::new(ErrorCode::BadRequest, "nothing to clone"));
        }
        let source = if github {
            let repo = source
                .trim_start_matches("https://github.com/")
                .trim_end_matches(".git")
                .trim_matches('/')
                .to_owned();
            // Never an option for `gh` or git (`--upload-pack=…`).
            if repo.split('/').count() != 2 || repo.starts_with('-') {
                return Err(ErrorBody::new(ErrorCode::BadRequest, "use owner/repo"));
            }
            loft_git::CloneSource::GitHub(repo)
        } else {
            loft_git::CloneSource::Url(source)
        };
        let dest = expand_tilde(&parent).join(source.name());
        let (at, env) = (dest.clone(), self.env_async().await);
        worktrees::blocking(move || loft_git::clone_repo(&source, &at, &env)).await?;
        self.add_repository(&dest, None)
    }

    /// The built-in "Chats" project (created on first use).
    pub(crate) fn chats_project(&self) -> CoreResult<Project> {
        let dir = self.opts().chats_dir.clone();
        std::fs::create_dir_all(&dir).map_err(internal)?;
        match self.add_project(dir.to_string_lossy().into_owned(), Some("Chats".into()))? {
            Response::Project { project } => Ok(project),
            _ => Err(ErrorBody::new(ErrorCode::Internal, "no chats project")),
        }
    }

    pub(crate) fn create_chat(
        &self,
        harness: HarnessId,
        folder: Option<&str>,
        own_copy: bool,
    ) -> CoreResult<Response> {
        let project = self.chats_project()?;
        let harness = self.projects_harness(&project, harness);
        self.new_chat(ThreadId::new(), project, harness, folder, own_copy)
            .map(|thread| Response::Thread { thread })
    }

    /// A chat, in `folder` or in one of its own.
    pub(crate) fn new_chat(
        &self,
        id: ThreadId,
        project: Project,
        harness: HarnessId,
        folder: Option<&str>,
        own_copy: bool,
    ) -> CoreResult<Thread> {
        let place = self.place_of_chat(&id, folder, own_copy)?;
        let thread = self.new_thread_at(place, id, &project, harness, None)?;
        self.commit(vec![Event::ThreadCreated {
            thread: thread.clone(),
        }])?;
        Ok(thread)
    }

    /// The project's own default agent comes first (Settings ▸ Projects).
    pub(crate) fn projects_harness(&self, project: &Project, otherwise: HarnessId) -> HarnessId {
        let own = project.defaults.agent.clone();
        own.filter(|a| self.harness(a).is_some())
            .unwrap_or(otherwise)
    }

    fn create_thread(
        &self,
        project_id: ProjectId,
        harness: HarnessId,
        title: Option<String>,
    ) -> CoreResult<Response> {
        let project = self.project(&project_id)?;
        let harness = match self.is_chats(&project) {
            true => self.projects_harness(&project, harness),
            false => self.threads_agent(&project, harness),
        };
        self.create_in(ThreadId::new(), &project, harness, title)
            .map(|thread| Response::Thread { thread })
    }

    /// The person starts a thread of `project`.
    fn create_in(
        &self,
        id: ThreadId,
        project: &Project,
        harness: HarnessId,
        title: Option<String>,
    ) -> CoreResult<Thread> {
        let mut thread = self.new_thread(id, project, harness, title)?;
        thread.role = self.role_in(project, loft_protocol::StartedBy::Person)?;
        self.seat_new(project, &mut thread);
        self.commit(vec![Event::ThreadCreated {
            thread: thread.clone(),
        }])?;
        Ok(thread)
    }

    pub(crate) fn project(&self, id: &ProjectId) -> CoreResult<Project> {
        self.with_store(|s| s.project(id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))
    }

    /// What a new thread of `project` is there. Chats outside projects have
    /// no coordinator, so they are nothing.
    pub(crate) fn role_in(
        &self,
        project: &Project,
        started_by: loft_protocol::StartedBy,
    ) -> CoreResult<Option<loft_protocol::ThreadRole>> {
        if self.is_chats(project) {
            return Ok(None);
        }
        Ok(Some(loft_protocol::ThreadRole::Thread {
            number: self.with_store(|s| s.new_thread_number(&project.id))?,
            started_by,
            resolved: false,
        }))
    }

    /// Threads from before projects had numbers for them get theirs, the
    /// oldest first.
    fn number_old_threads(&self) -> CoreResult<()> {
        let (projects, mut threads) = self.with_store(|s| Ok((s.projects()?, s.threads()?)))?;
        threads.retain(|t| t.role.is_none());
        threads.sort_by_key(|t| t.created_at_ms);
        for mut thread in threads {
            let Some(project) = projects.iter().find(|p| p.id == thread.project_id) else {
                continue;
            };
            thread.role = self.role_in(project, loft_protocol::StartedBy::Person)?;
            // From before a project had a say in it.
            thread.own_model = thread.model.is_some();
            if thread.role.is_some() {
                self.commit(vec![Event::ThreadUpdated { thread }])?;
            }
        }
        Ok(())
    }

    /// A thread as the project's defaults have it, not created yet.
    pub(crate) fn new_thread(
        &self,
        id: ThreadId,
        project: &Project,
        harness: HarnessId,
        title: Option<String>,
    ) -> CoreResult<Thread> {
        // (Before a folder is made for it.)
        self.check_not_archived(project)?;
        let place = self.place_in(project, &id, None)?;
        self.new_thread_at(place, id, project, harness, title)
    }

    pub(crate) fn new_thread_at(
        &self,
        place: named_projects::Place,
        id: ThreadId,
        project: &Project,
        harness: HarnessId,
        title: Option<String>,
    ) -> CoreResult<Thread> {
        let d = &project.defaults;
        if self.harness(&harness).is_none() {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            ));
        }
        self.check_not_archived(project)?;
        let now = now_ms();
        self.say_at_start(&id, place.notice);
        let (model, permission_mode, effort) = thread_defaults(&self.config(), &harness);
        // An effort set for the project's agent. (Its model comes with the
        // thread's part in the project: `seat_new`.)
        let own = d.agent.as_ref() == Some(&harness);
        let is_chat = own && self.is_chats(project);
        let model = d.model.clone().filter(|_| is_chat).or(model);
        let effort = d.effort.clone().filter(|_| own).or(effort);
        Ok(Thread {
            id,
            project_id: project.id.clone(),
            title: title.unwrap_or_else(|| "New thread".into()),
            harness,
            cwd: place.cwd,
            folder: place.folder,
            model,
            permission_mode,
            mode_id: None,
            mode_open: mode_open(permission_mode),
            mode_unsure: false,
            effort,
            native_session_id: None,
            status: ThreadStatus::Idle,
            created_at_ms: now,
            updated_at_ms: now,
            workspace: place.workspace,
            parent: None,
            slash_commands: Vec::new(),
            command_info: Vec::new(),
            started_at_ms: None,
            draft: None,
            waiting_on: Vec::new(),
            stopped_at_ms: None,
            on_machines: Vec::new(),
            limit: None,
            low: None,
            ran_low: false,
            left: None,
            starts_again: false,
            waits_for_person: false,
            used_at_ms: None,
            is_unread: false,
            automation_id: None,
            pull_request: None,
            landed: false,
            glance: Default::default(),
            suggestion: None,
            handover: None,
            harness_sessions: Default::default(),
            role: None,
            added: Vec::new(),
            doing: None,
            own_model: false,
            effort_inherited: false,
        })
    }

    /// Stop a thread's running turn, and the turns of the threads its agent
    /// started (and theirs): stopping an orchestrator stops its workers.
    /// Not the ones it started as threads of their own (`detached`).
    /// `background`: where no turn runs, what works on without one
    /// (`Request::StopWork`).
    pub(crate) async fn interrupt(
        self: &Arc<Self>,
        thread_id: &ThreadId,
        background: bool,
    ) -> CoreResult<Response> {
        let own = self
            .thread_call(thread_id, |reply| ThreadCmd::Interrupt {
                by_person: true,
                background,
                reply,
            })
            .await;
        // Nothing of its own to stop, but something it started was.
        if self.stop_below(thread_id, background).await? {
            Ok(Response::Ok)
        } else {
            own
        }
    }

    /// Stop the turns of the threads its agent started, and theirs. Whether any ran.
    async fn stop_below(
        self: &Arc<Self>,
        thread_id: &ThreadId,
        background: bool,
    ) -> CoreResult<bool> {
        let threads = self.with_store(|s| s.threads())?;
        let mut stopped = false;
        let mut parents = vec![thread_id.clone()];
        while let Some(parent) = parents.pop() {
            for child in threads.iter().filter(|t| {
                t.parent.as_ref().is_some_and(|p| {
                    p.thread_id == parent
                        && p.kind == loft_protocol::ForkKind::Spawned
                        && !p.detached
                })
            }) {
                parents.push(child.id.clone());
                let works_on = background && !child.waiting_on.is_empty();
                if is_at_work(child)
                    || works_on
                    || child.starts_again
                    || self.plan_use.is_changing(&child.id)
                {
                    stopped |= self
                        .thread_call(&child.id, |reply| ThreadCmd::Interrupt {
                            by_person: false,
                            background,
                            reply,
                        })
                        .await
                        .is_ok();
                }
            }
        }
        Ok(stopped)
    }

    async fn thread_call(
        self: &Arc<Self>,
        thread_id: &ThreadId,
        make: impl FnOnce(oneshot::Sender<CoreResult<Response>>) -> ThreadCmd,
    ) -> CoreResult<Response> {
        let handle = self.thread_handle(thread_id)?;
        let (tx, rx) = oneshot::channel();
        handle
            .send(make(tx))
            .map_err(|_| internal("thread actor stopped"))?;
        let mut answer = rx
            .await
            .map_err(|_| internal("thread actor dropped request"))??;
        // The store says that, and has just been written.
        if let Response::Thread { thread } = &mut answer {
            thread.waits_for_person = self.load_thread(&thread.id)?.waits_for_person;
        }
        Ok(answer)
    }

    pub(crate) fn thread_handle(
        self: &Arc<Self>,
        thread_id: &ThreadId,
    ) -> CoreResult<ThreadHandle> {
        let mut threads = lock(&self.threads);
        if let Some(h) = threads.get(thread_id).filter(|h| !h.is_closed()) {
            return Ok(h.clone());
        }
        let thread = self
            .with_store(|s| s.thread(thread_id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
        let handle = thread::spawn(self.clone(), thread);
        threads.insert(thread_id.clone(), handle.clone());
        Ok(handle)
    }

    /// Stop all harness sessions and terminals (daemon shutdown).
    pub async fn shutdown(&self) {
        self.hand_on_deletions();
        self.terminals.shutdown();
        self.setup.cancel();
        let mut signing_in = self.setups.shutdown();
        self.settles_canvases().await;
        self.saves_aside_at_last().await;
        self.pages.shutdown().await;
        self.settle_artifacts().await;
        secrets::sweep_secrets_dir(&self.opts.secrets_dir);
        let handles: Vec<ThreadHandle> = lock(&self.threads).drain().map(|(_, h)| h).collect();
        let mut waits = Vec::new();
        for h in handles {
            let (tx, rx) = oneshot::channel();
            if h.send(ThreadCmd::Shutdown { done: tx }).is_ok() {
                waits.push(rx);
            }
        }
        // One limit for all of them: they stop side by side. A little longer
        // than each gets, to end the ones that don't.
        let limit = self.opts.stop_wait.mul_f32(1.25);
        let _ = tokio::time::timeout(limit, async {
            for w in waits {
                let _ = w.await;
            }
            while signing_in.join_next().await.is_some() {}
        })
        .await;
    }

    /// Whether any agent is at work (upgrade gating): a thread has a
    /// running turn, or is waiting on work its agent left going in the
    /// background (subagents, shells), which would die with the daemon.
    pub fn is_busy(&self) -> bool {
        self.with_store(|s| {
            Ok(!s.running_turns()?.is_empty()
                || s.threads()?
                    .iter()
                    .any(|t| !t.waiting_on.is_empty() || t.starts_again)
                || self.plan_use.any_changing()
                || self.setups.is_busy()
                || self.board.is_changing()
                || self.is_worked_on())
        })
        .unwrap_or(true)
    }

    /// Something works, or a chat will by itself: also in days, once its plan's limit resets.
    pub fn has_work_left(&self) -> bool {
        let goes_on = |t: &Thread| loft_protocol::waits::goes_on(t) && !self.is_put_away(t);
        let threads = self.with_store(|s| s.threads());
        self.is_busy() || threads.map_or(true, |all| all.iter().any(goes_on))
    }

    pub(crate) fn record_process(&self, pid: u32, kind: &str, thread: &ThreadId) {
        let _ = self.with_store(|s| s.record_process(pid, kind, Some(thread)));
    }

    pub(crate) fn forget_process(&self, pid: u32) {
        let _ = self.with_store(|s| s.forget_process(pid));
    }

    /// The same, until what this gives back is dropped.
    pub(crate) fn recorded(
        self: &Arc<Self>,
        pid: u32,
        kind: &str,
        thread: &ThreadId,
    ) -> impl Drop + Send + use<> {
        struct Recorded(Arc<Core>, u32);
        impl Drop for Recorded {
            fn drop(&mut self) {
                self.0.forget_process(self.1);
            }
        }
        self.record_process(pid, kind, thread);
        Recorded(self.clone(), pid)
    }
}

/// This thread has the store, and takes no lock now that comes before it.
/// Two threads that took them the other way round would wait for ever, which
/// happens seldom: debug builds look each time.
pub(crate) struct InStore;

#[cfg(debug_assertions)]
thread_local! {
    static IN_STORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl InStore {
    fn enter() -> Self {
        #[cfg(debug_assertions)]
        IN_STORE.set(true);
        Self
    }

    pub(crate) fn is_not_entered() {
        #[cfg(debug_assertions)]
        assert!(!IN_STORE.get(), "this lock comes before the store's");
    }
}

impl Drop for InStore {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        IN_STORE.set(false);
    }
}

/// How a project's setup command is recorded: it can be any program.
pub const SETUP: &str = "setup";

/// `[harness.<id>]` settings for a harness (defaults when unknown).
impl Core {
    /// A one-off answer from an agent's CLI: no tools, no session, low
    /// effort (Claude `-p`, `codex exec`, `opencode run`, `agy --print`,
    /// `kiro-cli chat`).
    ///
    /// The prompt (the user's conversation) goes on the CLI's stdin when
    /// supported, never its command line: every account on the computer can
    /// read a process's arguments (`/proc/<pid>/cmdline` on Linux, `ps`).
    /// Each of these reads its prompt from stdin when given none as an
    /// argument and stdin isn't a terminal (checked against Claude Code 2.1,
    /// Codex 0.170 and OpenCode 2.3).
    pub(crate) async fn ask_once(
        &self,
        prompt: String,
        harness: HarnessId,
        model: Option<String>,
    ) -> CoreResult<Response> {
        self.ask_once_as(None, prompt, harness, model).await
    }

    /// [`Self::ask_once`] with a fixed role for the model (a constant, never
    /// the user's text: Claude takes it on its command line). Claude's own
    /// system prompt makes it a helpful assistant, which pulls a task like
    /// "write the user's next message" back into the assistant's voice, so
    /// for Claude it replaces that prompt (`--system-prompt`); the other
    /// CLIs have no such flag and get it ahead of the prompt.
    pub(crate) async fn ask_once_as(
        &self,
        system: Option<&'static str>,
        prompt: String,
        harness: HarnessId,
        model: Option<String>,
    ) -> CoreResult<Response> {
        let prompt = match system {
            Some(system) if harness.as_str() != HarnessId::CLAUDE => {
                format!("{system}\n\n{prompt}")
            }
            _ => prompt,
        };
        let base_env = self.env_async().await;
        let hcfg = harness_config(&self.config(), &harness);
        let mut env = agent_env(&base_env, &hcfg);
        let hides = self.keys.secrets_of(&harness, &env);
        self.add_keys(&harness, &mut env);
        if env.remove(loft_harness::SIGN_IN_KEY).is_some() {
            // It takes one only in a chat. Asked like this it would use the
            // account that the person's key stands in for.
            let why = format!(
                "{} can't answer one-off questions with an API key",
                forks::harness_display(&harness)
            );
            return Err(ErrorBody::new(ErrorCode::Unsupported, why));
        }
        let name = match harness.as_str() {
            HarnessId::CLAUDE => "claude",
            HarnessId::CODEX => "codex",
            HarnessId::OPENCODE => "opencode",
            HarnessId::ANTIGRAVITY => "agy",
            HarnessId::KIRO => "kiro-cli",
            other => {
                return Err(ErrorBody::new(
                    ErrorCode::BadRequest,
                    format!("`{other}` can't answer one-off questions"),
                ));
            }
        };
        let binary = match (hcfg.path != "auto").then(|| PathBuf::from(&hcfg.path)) {
            Some(b) => b,
            None => loft_config::which(name, env.get("PATH").map(String::as_str).unwrap_or(""))
                .ok_or_else(|| {
                    ErrorBody::new(ErrorCode::Harness, format!("`{name}` isn't installed"))
                })?,
        };
        let kind = harness.clone();
        let run = async move {
            use anyhow::Context as _;
            // An empty folder of the user's own: the CLI reads its project
            // settings (MCP servers, plugins, instructions) from where it
            // runs, and on Linux the temporary folder is shared with every
            // account on the computer.
            let dir = loft_config::ask_dir().context("a private folder to ask in")?;
            let answer_file = dir.join(format!(
                "{}{}.txt",
                loft_config::ANSWER_FILE,
                uuid::Uuid::new_v4()
            ));
            let mut cmd = tokio::process::Command::new(&binary);
            loft_harness::process::configure_group(&mut cmd);
            // Its `Group` ends it.
            cmd.kill_on_drop(false);
            match kind.as_str() {
                HarnessId::CLAUDE => {
                    cmd.args(["-p", "--output-format", "text"]);
                    if let Some(m) = &model {
                        cmd.args(["--model", m]);
                    }
                    // A user default of high effort would take minutes here.
                    // No session: these don't belong in `claude --resume`.
                    if let Some(system) = system {
                        cmd.args(["--system-prompt", system]);
                    }
                    cmd.args(["--effort", "low"]).args([
                        "--no-session-persistence",
                        "--tools",
                        "",
                        "--settings",
                        r#"{"disableAllHooks":true}"#,
                    ]);
                }
                HarnessId::CODEX => {
                    cmd.args(["exec", "--skip-git-repo-check", "--ephemeral"])
                        .args(["-s", "read-only", "-c", "model_reasoning_effort=low"])
                        // No tools wanted: leave out what would load them
                        // (and the user's hooks, which would run for it).
                        .args(CODEX_ASK_OFF.iter().flat_map(|key| ["-c", key]))
                        .arg("-o")
                        .arg(&answer_file);
                    if let Some(m) = &model {
                        cmd.args(["-m", m]);
                    }
                    // `-`: the prompt is on stdin.
                    cmd.arg("-");
                }
                HarnessId::OPENCODE => {
                    // No message: `opencode run` reads it from stdin.
                    cmd.arg("run");
                    if let Some(m) = &model {
                        cmd.args(["-m", m]);
                    }
                }
                HarnessId::ANTIGRAVITY => {
                    cmd.args([
                        "--output-format",
                        "text",
                        "--disable-slash-commands",
                        "--effort",
                        "low",
                    ]);
                    if let Some(m) = &model {
                        cmd.args(["--model", m]);
                    }
                    // `agy --print` takes the prompt as its flag value rather
                    // than reading plain text from stdin.
                    cmd.arg(format!("--print={prompt}"));
                }
                HarnessId::KIRO => {
                    cmd.args(["chat", "--no-interactive", "--trust-tools="]);
                    if let Some(m) = &model {
                        cmd.args(["--model", m]);
                    }
                }
                other => {
                    anyhow::bail!("`{other}` can't answer one-off questions");
                }
            }
            use std::process::Stdio;
            use tokio::io::AsyncWriteExt as _;
            let pass_on_stdin = kind.as_str() != HarnessId::ANTIGRAVITY;
            let mut child = cmd
                .current_dir(&dir)
                .env_clear()
                .envs(env.iter())
                .env("NO_COLOR", "1")
                .stdin(if pass_on_stdin {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .with_context(|| format!("run {}", binary.display()))?;
            // Given up on (too slow, or the engine ends), it goes with all it
            // started.
            let group = child.id().map(loft_harness::process::Group::of);
            let stdin = child.stdin.take();
            // Written beside reading its output: a long prompt fills the
            // pipe before the CLI has read it all. A CLI that stops reading
            // early (it failed) says why on stderr.
            let write = async move {
                if let Some(mut stdin) = stdin {
                    let _ = stdin.write_all(prompt.as_bytes()).await;
                }
            };
            let (out, ()) = tokio::join!(child.wait_with_output(), write);
            let out = out.with_context(|| format!("run {}", binary.display()))?;
            if let Some(group) = group {
                group.leave();
            }
            if !out.status.success() {
                let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let said = hides.iter().fold(said, |said, key| {
                    let lines = said.lines();
                    let lines = lines.map(|l| loft_harness::hidden::without_key(l.to_owned(), key));
                    lines.collect::<Vec<_>>().join("\n")
                });
                anyhow::bail!("{} failed: {said}", binary.display());
            }
            let text = match std::fs::read_to_string(&answer_file) {
                Ok(text) => {
                    let _ = std::fs::remove_file(&answer_file);
                    text
                }
                Err(_) => String::from_utf8_lossy(&out.stdout).into_owned(),
            };
            Ok(strip_ansi(&text))
        };
        let text = tokio::time::timeout(std::time::Duration::from_secs(240), run)
            .await
            .map_err(|_| ErrorBody::new(ErrorCode::Harness, "The agent took too long"))?
            .map_err(|e: anyhow::Error| ErrorBody::new(ErrorCode::Harness, format!("{e:#}")))?;
        Ok(Response::Text { text })
    }
}

/// `codex exec -c` overrides for a one-off answer: hooks, plugins, apps,
/// memories, subagents and web search off (checked against Codex 0.167;
/// unknown keys only draw a warning).
const CODEX_ASK_OFF: &[&str] = &[
    "features.hooks=false",
    "features.plugins=false",
    "features.apps=false",
    "features.memories=false",
    "features.multi_agent=false",
    "web_search=\"disabled\"",
];

/// Drop terminal colour codes from CLI output.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

pub(crate) fn harness_config(
    config: &loft_config::Config,
    harness: &HarnessId,
) -> loft_config::HarnessConfig {
    match harness.as_str() {
        HarnessId::CODEX => config.harness.codex.clone(),
        HarnessId::CLAUDE => config.harness.claude.clone(),
        HarnessId::OPENCODE => config.harness.opencode.clone(),
        HarnessId::ANTIGRAVITY => config.harness.antigravity.clone(),
        HarnessId::KIRO => config.harness.kiro.clone(),
        HarnessId::COPILOT => config.harness.copilot.clone(),
        other => {
            if let Some(custom) = config.harness.acp.iter().find(|a| a.id == other) {
                loft_config::HarnessConfig {
                    path: if custom.command.trim().is_empty() {
                        "auto".into()
                    } else {
                        custom.command.clone()
                    },
                    env: custom.env.clone(),
                    ..loft_config::HarnessConfig::default()
                }
            } else {
                loft_config::HarnessConfig::default()
            }
        }
    }
}

/// An agent that is only asked something runs in the person's home folder:
/// where it runs it reads a project's settings, and the engine may have been
/// started in a project.
pub(crate) fn in_no_project(
    cmd: &mut std::process::Command,
    env: &std::collections::HashMap<String, String>,
) {
    let home = env.get("HOME").or_else(|| env.get("USERPROFILE"));
    if let Some(home) = home.filter(|home| std::path::Path::new(home).is_dir()) {
        cmd.current_dir(home);
    }
}

/// Run a fast, non-interactive CLI status command with a bounded deadline
/// covering both child exit and stdout/stderr pipe drain, terminating the
/// entire process group on timeout or cancellation.
async fn quick_cli_output(
    binary: &std::path::Path,
    args: &[&str],
    env: &std::collections::HashMap<String, String>,
) -> Option<std::process::Output> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(args)
        .env_clear()
        .envs(env.iter())
        .stdin(std::process::Stdio::null());
    in_no_project(cmd.as_std_mut(), env);
    // (In a test the machine may be busy with all the others.)
    let within = Duration::from_secs(if cfg!(test) { 60 } else { 2 });
    loft_harness::process::output_within(&mut cmd, within)
        .await
        .ok()
        .flatten()
}

/// Best-effort, fast local authentication check for an installed agent CLI.
async fn probe_harness_auth(
    id: &str,
    binary: &std::path::Path,
    env: &std::collections::HashMap<String, String>,
) -> Option<loft_protocol::HarnessAuth> {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(std::env::home_dir);
    let has_env = |key: &str| env.get(key).is_some_and(|v| !v.trim().is_empty());

    match id {
        HarnessId::CLAUDE => {
            if has_env("ANTHROPIC_API_KEY") || has_env("CLAUDE_CODE_OAUTH_TOKEN") {
                return Some(loft_protocol::HarnessAuth {
                    signed_in: true,
                    account: Some("API key / token".into()),
                    login_command: Some("claude auth login".into()),
                    hint: None,
                    in_app: false,
                });
            }
            // Fast local check (~0.1ms) before spawning `claude auth status` (~400ms).
            let claude_json = home.as_ref().map(|h| h.join(".claude.json"));
            let email = claude_json
                .and_then(|p| std::fs::read_to_string(p).ok())
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|v| {
                    v.pointer("/oauthAccount/emailAddress")
                        .and_then(|s| s.as_str())
                        .map(str::to_owned)
                });
            let creds = home
                .as_ref()
                .is_some_and(|h| h.join(".claude").join(".credentials.json").is_file());
            if email.is_some() || creds {
                return Some(loft_protocol::HarnessAuth {
                    signed_in: true,
                    account: email,
                    login_command: Some("claude auth login".into()),
                    hint: None,
                    in_app: false,
                });
            }
            if let Some(out) = quick_cli_output(binary, &["auth", "status"], env).await
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                    let logged_in = v.get("loggedIn").and_then(|b| b.as_bool()).unwrap_or(false);
                    let account = v
                        .get("email")
                        .and_then(|s| s.as_str())
                        .or_else(|| v.get("authMethod").and_then(|s| s.as_str()))
                        .map(str::to_owned);
                    return Some(loft_protocol::HarnessAuth {
                        signed_in: logged_in,
                        account,
                        login_command: Some("claude auth login".into()),
                        hint: (!logged_in).then(|| "Run `claude auth login` to sign in.".into()),
                        in_app: false,
                    });
                }
            }
            Some(loft_protocol::HarnessAuth {
                signed_in: false,
                account: None,
                login_command: Some("claude auth login".into()),
                hint: Some("Run `claude auth login` to sign in.".into()),
                in_app: false,
            })
        }
        HarnessId::CODEX => {
            if has_env("OPENAI_API_KEY") {
                return Some(loft_protocol::HarnessAuth {
                    signed_in: true,
                    account: Some("OPENAI_API_KEY".into()),
                    login_command: Some("codex login".into()),
                    hint: None,
                    in_app: false,
                });
            }
            let codex_home = env
                .get("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".codex")));
            // With a provider of the person's own there is nothing to sign in to.
            let config = codex_home.as_ref().map(|d| d.join("config.toml"));
            let has_own = config
                .and_then(|p| std::fs::read_to_string(p).ok())
                .and_then(|t| t.parse::<toml::Table>().ok())
                .is_some_and(|t| {
                    let name = t.get("model_provider").and_then(|p| p.as_str());
                    let Some(name) = name.filter(|name| *name != "openai") else {
                        return false;
                    };
                    // (One in front of OpenAI takes OpenAI's sign-in.)
                    let its = |key| t.get("model_providers")?.get(name)?.get(key);
                    !its("requires_openai_auth").is_some_and(|b| b.as_bool() == Some(true))
                });
            if has_own {
                return None;
            }
            let auth_file = codex_home.map(|d| d.join("auth.json"));
            let signed_in = auth_file
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .is_some_and(|v| {
                    v.get("OPENAI_API_KEY")
                        .and_then(|s| s.as_str())
                        .is_some_and(|s| !s.is_empty())
                        || v.get("tokens").is_some_and(|t| !t.is_null())
                })
                // It may keep its sign-in in the system's keychain.
                || quick_cli_output(binary, &["login", "status"], env)
                    .await
                    .is_some_and(|out| {
                    let says = |text: &[u8]| String::from_utf8_lossy(text).contains("Logged in");
                    out.status.success() && (says(&out.stdout) || says(&out.stderr))
                });
            Some(loft_protocol::HarnessAuth {
                signed_in,
                account: signed_in.then(|| "ChatGPT / Codex account".into()),
                login_command: Some("codex login".into()),
                hint: (!signed_in).then(|| "Run `codex login` to sign in.".into()),
                in_app: false,
            })
        }
        HarnessId::KIRO => {
            if let Some(out) = quick_cli_output(binary, &["whoami"], env).await {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                let signed_in = out.status.success() && !text.is_empty();
                let account = signed_in
                    .then(|| text.lines().next().map(|l| l.trim().to_owned()))
                    .flatten();
                return Some(loft_protocol::HarnessAuth {
                    signed_in,
                    account,
                    login_command: Some("kiro-cli login".into()),
                    hint: (!signed_in).then(|| "Run `kiro-cli login` to sign in.".into()),
                    in_app: false,
                });
            }
            Some(loft_protocol::HarnessAuth {
                signed_in: false,
                account: None,
                login_command: Some("kiro-cli login".into()),
                hint: Some("Run `kiro-cli login` to sign in.".into()),
                in_app: false,
            })
        }
        HarnessId::ANTIGRAVITY => {
            // (Its folder is there as soon as it ran once.)
            let out = quick_cli_output(binary, &["login", "--status"], env).await?;
            let said = [&*out.stdout, &*out.stderr].map(String::from_utf8_lossy);
            let signed_in = out.status.success();
            if !signed_in
                && !said
                    .iter()
                    .any(|t| t.to_lowercase().contains("not signed in"))
            {
                // One too old to say.
                return None;
            }
            let account = said.iter().flat_map(|t| t.lines()).find_map(|line| {
                let (_, whose) = line.split_once("Signed in as")?;
                let whose = whose.trim_matches([':', '.', ' ']);
                (signed_in && !whose.is_empty()).then(|| loft_harness::modes::line(whose, 120))
            });
            Some(loft_protocol::HarnessAuth {
                signed_in,
                account,
                login_command: Some("agy login".into()),
                hint: (!signed_in).then(|| "Run `agy login` to sign in.".into()),
                in_app: false,
            })
        }
        // It works without an account. `Request::AgentAccounts` says which
        // there are.
        HarnessId::OPENCODE => Some(loft_protocol::HarnessAuth {
            signed_in: true,
            account: None,
            login_command: Some("opencode auth login".into()),
            hint: None,
            in_app: false,
        }),
        HarnessId::COPILOT => {
            // With a provider of the person's own there is nothing to sign in to.
            if has_env("COPILOT_PROVIDER_BASE_URL") {
                return None;
            }
            let has_token = ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"]
                .into_iter()
                .any(has_env);
            // Its token is in the system's keychain; whose it is stands here.
            let account = env
                .get("COPILOT_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".copilot")))
                .and_then(|d| std::fs::read_to_string(d.join("config.json")).ok())
                .and_then(|t| copilot_account(&t))
                // Without one of its own it takes the one of GitHub's `gh`.
                .or_else(|| {
                    let hosts = gh_folder(env, home.as_deref())?.join("hosts.yml");
                    gh_account(&std::fs::read_to_string(hosts).ok()?)
                });
            let signed_in = has_token || account.is_some();
            Some(loft_protocol::HarnessAuth {
                signed_in,
                account: account.or_else(|| has_token.then(|| "GitHub token".into())),
                login_command: Some("copilot login".into()),
                hint: (!signed_in).then(|| "Run `copilot login` to sign in.".into()),
                in_app: false,
            })
        }
        _ => None,
    }
}

/// Whose account Copilot's `config.json` says it uses. (`loggedInUsers` in
/// its `api.schema.json`; the file begins with comments.)
fn copilot_account(config: &str) -> Option<String> {
    let lines = config.lines();
    let json: String = lines
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let config: serde_json::Value = serde_json::from_str(&json).ok()?;
    let user = config.get("loggedInUsers")?.as_array()?.first()?;
    let login = user.get("login").and_then(|l| l.as_str());
    Some(login.unwrap_or("GitHub").to_owned())
}

/// Where GitHub's `gh` keeps its settings.
fn gh_folder(
    env: &std::collections::HashMap<String, String>,
    home: Option<&std::path::Path>,
) -> Option<PathBuf> {
    let set = |key| env.get(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    set("GH_CONFIG_DIR")
        .or_else(|| Some(set("XDG_CONFIG_HOME")?.join("gh")))
        .or_else(|| match cfg!(windows) {
            true => Some(
                set("AppData")
                    .or_else(|| set("APPDATA"))?
                    .join("GitHub CLI"),
            ),
            false => Some(home?.join(".config/gh")),
        })
}

/// Who is signed in to github.com, as the `hosts.yml` of `gh` says it.
fn gh_account(hosts: &str) -> Option<String> {
    let its = hosts.lines().skip_while(|line| *line != "github.com:");
    let user = its
        .skip(1)
        .take_while(|line| line.starts_with(char::is_whitespace))
        .find_map(|line| line.trim().strip_prefix("user:"))?;
    Some(user.trim().to_owned()).filter(|user| !user.is_empty())
}

/// Whether `icon` is already one Aere Agents keeps (in `<home>/icons`), so it
/// isn't copied again. Resolved first: `icons/../x` is not in there.
fn already_an_icon(icon: &std::path::Path, home: &std::path::Path) -> bool {
    match (icon.canonicalize(), home.join("icons").canonicalize()) {
        (Ok(icon), Ok(dir)) => icon.parent() == Some(dir.as_path()),
        _ => false,
    }
}

/// The user's per-harness defaults for a new thread: model and mode.
pub(crate) fn thread_defaults(
    config: &loft_config::Config,
    harness: &HarnessId,
) -> (
    Option<String>,
    Option<loft_protocol::PermissionMode>,
    Option<String>,
) {
    let h = harness_config(config, harness);
    let set = |v: &str| (v != "auto" && !v.is_empty()).then(|| v.to_owned());
    let mode = h.default_permission_mode.as_ref();
    let mode = mode.unwrap_or(&config.threads.start_in);
    let mode = serde_json::from_value(serde_json::json!(mode)).ok();
    (set(&h.default_model), mode, set(&h.default_effort))
}

/// Whether a new thread's mode, `default` from the settings, is left to the
/// agent: automatic, or as it works by itself if it has no such mode.
pub(crate) fn mode_open(default: Option<loft_protocol::PermissionMode>) -> bool {
    default == Some(loft_protocol::PermissionMode::Auto)
}

/// The login environment plus the agent's own `env` from its settings.
pub(crate) fn agent_env(
    base: &std::collections::HashMap<String, String>,
    hcfg: &loft_config::HarnessConfig,
) -> std::collections::HashMap<String, String> {
    let mut env = base.clone();
    env.extend(hcfg.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    env
}

/// What an agent's session runs with: [`agent_env`], plus the thread it
/// works for ([`THREAD_ENV`]), the session's key and, with the MCP bridge, the commands of
/// [`McpBridge::bin_dir`] first on its `PATH`.
pub(crate) fn session_env(
    base: &std::collections::HashMap<String, String>,
    hcfg: &loft_config::HarnessConfig,
    bridge: Option<&McpBridge>,
    thread: &ThreadId,
    key: Option<&agent_role::SessionKey>,
) -> std::collections::HashMap<String, String> {
    let mut env = agent_env(base, hcfg);
    if let Some(key) = key {
        env.insert(SESSION_PASS_ENV.into(), key.expose().to_owned());
    }
    env.insert(THREAD_ENV.into(), thread.to_string());
    if let Some(bridge) = bridge {
        // Windows' names aren't case-sensitive: one `PATH`, however spelt.
        let key = env
            .keys()
            .find(|k| k.eq_ignore_ascii_case("PATH"))
            .cloned()
            .unwrap_or_else(|| "PATH".into());
        let path = env.remove(&key).unwrap_or_default();
        let dir = bridge.bin_dir().to_string_lossy().into_owned();
        let path = if path.is_empty() {
            dir
        } else {
            format!("{dir}{}{path}", loft_config::PATH_SEPARATOR)
        };
        env.insert("PATH".into(), path);
    }
    env
}

/// Load a thread's item page without deserializing off-page subagent items.
fn load_item_page(
    s: &Store,
    id: &ThreadId,
    before: Option<u64>,
) -> anyhow::Result<item_pages::Page> {
    if before.is_none() && s.items_count(id)? <= item_pages::WHOLE_UP_TO {
        return Ok(item_pages::page(s.items(id)?, None));
    }
    let top = s.top_level_items(id)?;
    let mut page = item_pages::page_trimmed(top, before);
    let shown: std::collections::HashSet<ItemId> =
        page.items.iter().map(|i| i.id.clone()).collect();
    if !shown.is_empty() {
        let mut added = false;
        for parent in s.subagent_parents(id)? {
            if shown.contains(&parent) {
                let tail = item_pages::subagent_tail(s.subagent_items(id, &parent)?);
                if !tail.is_empty() {
                    page.items.extend(tail);
                    added = true;
                }
            }
        }
        if added {
            page.items.sort_by_key(|i| i.ordinal);
        }
    }
    Ok(page)
}

fn expand_tilde(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    }
}

#[cfg(all(test, unix))]
mod agent_setup_tests;
#[cfg(test)]
mod browser_app_tests;
#[cfg(test)]
mod go_plan_tests;
#[cfg(test)]
mod named_places_tests;
#[cfg(test)]
mod named_projects_tests;
#[cfg(test)]
mod project_tests;
#[cfg(all(test, unix))]
mod terminals_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod who_may_tests;
#[cfg(test)]
mod who_pays_tests;
