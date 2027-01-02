// Changed for Aere Agents.
//! `aere-agentsd`: owns the store, harness sessions and the Unix socket that
//! clients connect to (ADR-0001, PLAN §1.6).

mod apps;
mod asker;
pub mod attach;
pub mod bridge;
mod conn;
pub mod device_cli;
pub mod door;
mod downloads;
mod http;
mod inbox;
pub mod machine;
mod machine_lines;
pub mod mcp;
mod mcp_automations;
mod mcp_devices;
mod mcp_groups;
mod mcp_tabs;
pub mod open_files;
mod outbox;
mod pictures;
mod reaper;
mod small_pictures;
pub mod tool;
pub mod web;

use anyhow::{Context as _, Result};
use loft_client::local::Listener;
use loft_config::Paths;
use loft_core::{Core, CoreOptions};
use loft_harness::Harness;
use std::fs::File;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

pub const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("CARGO_PKG_NAME"));

/// Our executable's mtime at startup (see `Welcome::daemon_exe_mtime_ms`).
pub static EXE_MTIME: std::sync::LazyLock<Option<i64>> = std::sync::LazyLock::new(|| {
    std::env::current_exe()
        .ok()
        .and_then(|exe| loft_protocol::file_mtime_ms(&exe))
});

pub struct DaemonOptions {
    pub paths: Paths,
    pub harnesses: Vec<Arc<dyn Harness>>,
    pub capture_login_env: bool,
    /// Ask npm and Homebrew for the agents' latest releases, when an app
    /// shows them, Google for a browser when the person sets one up, and a
    /// service about a key of theirs (off in tests). Also puts Aere's skills into the agents' folders, if this is
    /// the installed app.
    pub check_agent_updates: bool,
    /// Attach `aere-agentsd mcp` to agent sessions (None in tests).
    pub mcp_bridge: Option<loft_core::McpBridge>,
    /// The web client's files, instead of the usual places (tests).
    pub web_bundle: Option<std::path::PathBuf>,
    /// Where the person's iPhone and other machines come in. `None`: nowhere
    /// (tests, but its own).
    pub door: Option<door::DoorOptions>,
    /// Simulators and emulators (ADR-0020). `None`: this computer's (or
    /// fakes with `AERE_AGENTS_FAKE_DEVICES=1`); tests give none or fakes.
    pub device_backends: Option<Vec<Arc<dyn loft_core::devices::Backend>>>,
}

/// This computer's browsers, and the way to Google for one where there is
/// none.
pub fn browser_parts() -> loft_core::BrowserParts {
    loft_core::BrowserParts {
        source: Some(Arc::new(downloads::Downloads::of_google())),
        ..Default::default()
    }
}

/// The way to agents that aren't installed.
pub fn agent_parts() -> loft_core::AgentParts {
    loft_core::AgentParts {
        source: Some(Arc::new(downloads::Programs::new())),
        ..Default::default()
    }
}

/// Whether the daemon with its files in `ours` is the one of the app that the
/// person installed. No other writes into their agents' folders.
fn is_installed(ours: &std::path::Path, home: &std::path::Path, is_dev: bool) -> bool {
    !is_dev && ours == home.join(".aere-agents")
}

#[test]
fn only_the_installed_app_puts_skills_there() {
    let home = std::path::Path::new("home");
    assert!(is_installed(&home.join(".aere-agents"), home, false));
    assert!(!is_installed(&home.join(".aere-agents"), home, true));
    assert!(!is_installed(&home.join(".aere-agents-dev"), home, false));
    assert!(!is_installed(std::path::Path::new("else"), home, false));
}

/// A running daemon. Dropping it does not stop it; call [`Daemon::shutdown`].
pub struct Daemon {
    pub core: Arc<Core>,
    /// Web access (ADR-0016); off unless `[web] enabled`.
    pub web: Arc<web::Web>,
    door: door::Doorway,
    awake: Arc<aere_door::awake::KeepAwake>,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    web_task: tokio::task::JoinHandle<()>,
    awake_task: tokio::task::JoinHandle<()>,
    /// Does what projects' coordinators are to be told, when it is time.
    projects_task: tokio::task::JoinHandle<()>,
    deletions_task: tokio::task::JoinHandle<()>,
    /// Deletes archived threads past `threads.delete_archived_after_days`.
    cleanup_task: tokio::task::JoinHandle<()>,
    /// Starts automations' runs when they are due.
    automations_task: tokio::task::JoinHandle<()>,
    limits_task: tokio::task::JoinHandle<()>,
    /// Keeps threads' open pull requests (state, checks, review) current.
    pull_requests_task: tokio::task::JoinHandle<()>,
    app_key_file: std::path::PathBuf,
    _lock: File,
}

impl Daemon {
    /// Acquire the single-instance lock, recover state and start listening.
    pub async fn start(opts: DaemonOptions) -> Result<Self> {
        let paths = opts.paths;
        paths.ensure_dirs()?;
        let lock = acquire_lock(&paths)?;

        let store = loft_store::Store::open(&paths.db_file())?;
        // Run before accepting requests so newly spawned processes can never
        // race with orphan reaping or `forget_process`. Returns immediately
        // without spawning `ps` when no rows are recorded.
        reaper::reap_orphans(&store);

        let env_cache = paths.login_env_file();
        let mut initial_env = loft_config::process_env();
        let (env_ready_tx, env_ready_rx) = if opts.capture_login_env {
            initial_env.extend(load_env_cache(&env_cache));
            let (tx, rx) = watch::channel(false);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let initial_env = Arc::new(initial_env);
        let config = loft_config::Config::load(&paths).unwrap_or_else(|err| {
            tracing::warn!(%err, "invalid config.toml; using defaults");
            loft_config::Config::default()
        });
        let device_backends = opts
            .device_backends
            .unwrap_or_else(|| device_backends(&initial_env));
        let core = Core::new(
            store,
            opts.harnesses,
            CoreOptions {
                env: initial_env,
                config,
                mcp_bridge: opts.mcp_bridge.clone(),
                worktrees_dir: paths.worktrees_dir(),
                chats_dir: paths.chats_dir(),
                scratch_dir: paths.scratch_dir(),
                projects_dir: paths.projects_dir(),
                notes_dir: Some(paths.notes_dir()),
                artifacts_file: Some(paths.artifacts_file()),
                skills_home: opts
                    .check_agent_updates
                    .then(std::env::home_dir)
                    .flatten()
                    .filter(|home| is_installed(&paths.home, home, loft_config::is_dev_build())),
                paths: Some(paths.clone()),
                attachments_dir: paths.attachments_dir(),
                secrets_dir: paths.secrets_dir(),
                device_backends,
                models_dir: paths.models_dir(),
                // The same program as the MCP bridge: this daemon's own.
                voice_engine: opts
                    .mcp_bridge
                    .as_ref()
                    .map(|b| (b.exe.clone(), vec!["voice-engine".to_owned()])),
                fetch: opts.check_agent_updates.then(|| {
                    std::sync::Arc::new(|url: &str| http::get_text(url, 1 << 20))
                        as loft_core::Fetcher
                }),
                pictures: opts.check_agent_updates.then(|| {
                    std::sync::Arc::new(pictures::Pictures::new())
                        as std::sync::Arc<dyn loft_core::PictureWeb>
                }),
                browser: if opts.check_agent_updates {
                    browser_parts()
                } else {
                    Default::default()
                },
                agents: if opts.check_agent_updates {
                    agent_parts()
                } else {
                    Default::default()
                },
                web: opts
                    .check_agent_updates
                    .then(|| Arc::new(asker::Asker::new()) as Arc<dyn loft_core::Web>),
                market_web: opts.check_agent_updates.then(|| {
                    Arc::new(downloads::Downloads::of_plugins()) as Arc<dyn aere_market::Web>
                }),
                env_ready: env_ready_rx,
                // (Tests don't depend on what else this computer does.)
                turns: if opts.check_agent_updates {
                    loft_core::TurnRules::of_this_computer()
                } else {
                    Default::default()
                },
                ..CoreOptions::default()
            },
        );
        let recovered = core.recover().map_err(|e| anyhow::anyhow!(e))?;
        if recovered > 0 {
            tracing::warn!(recovered, "marked turns interrupted after unclean shutdown");
        }
        core.let_go_of_folders();
        core.look_at_left_sign_ins();
        core.shrink_store_memory();
        // Off unless the person turned automatic update checks on.
        if core.config().updates.check_automatically {
            let updates = core.clone();
            tokio::spawn(async move {
                updates.check_for_updates(true).await;
            });
        }

        // New each time, and in place before anyone can connect.
        let app_key = web::auth::new_secret().context("make the app's key")?;
        let app_key = Arc::new(loft_protocol::SecretString::new(app_key));
        loft_client::key::write(&paths, &app_key)
            .with_context(|| format!("write {}", paths.app_key_file().display()))?;

        let socket = paths.socket_file();
        let listener = Listener::bind(&socket)
            .await
            .with_context(|| format!("bind {}", socket.display()))?;
        tracing::info!(socket = %socket.display(), pid = std::process::id(), "aere-agentsd listening");

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let web = web::Web::new(&paths, core.clone(), shutdown_tx.clone(), opts.web_bundle);
        let (door, door_slot) = door::pending();
        let hub = conn::Hub {
            core: core.clone(),
            shutdown: shutdown_tx.clone(),
            web: Some(web.clone()),
            door: door.clone(),
            apps: Default::default(),
        };
        // Accept local UI clients immediately so the window connects without
        // waiting on `scutil` / door setup, web access setup, or the
        // interactive login shell.
        let task = tokio::spawn(accept_loop(
            listener,
            hub,
            app_key,
            shutdown_rx,
            paths.clone(),
        ));
        if opts.capture_login_env {
            let core_env = core.clone();
            tokio::spawn(async move {
                if let Ok(fresh) = tokio::task::spawn_blocking(|| {
                    loft_config::capture_login_env(Duration::from_secs(5))
                })
                .await
                {
                    save_env_cache(&env_cache, &fresh);
                    core_env.update_env(Arc::new(fresh));
                }
                if let Some(tx) = env_ready_tx {
                    let _ = tx.send(true);
                }
            });
        }
        let door_res = door::open(opts.door, &paths, &core).await;
        door_slot.resolve(door_res);
        let awake = Arc::new(if opts.check_agent_updates {
            aere_door::awake::KeepAwake::system()
        } else {
            aere_door::awake::KeepAwake::noop()
        });
        let awake_core = core.clone();
        let awake_task = aere_door::awake::spawn_watcher(
            awake.clone(),
            move || awake_core.config().threads.keep_awake,
            core.config_changes(),
            door.get()
                .and_then(|res| res.as_ref().ok())
                .map(|door| door.status()),
            shutdown_tx.subscribe(),
        );
        // Up (or refused, with the reason recorded) before we return, so a
        // status asked at once is true; then it follows the config.
        web.follow().await;
        let web_task = web.follow_config();
        // A chat goes back to its agent before what waits in it is sent.
        let limits_task = core.spawn_limit_resumes();
        let projects_task = core.spawn_projects();
        let deletions_task = core.spawn_deletions();
        let cleanup_task = core.spawn_archive_cleanup();
        let automations_task = core.spawn_automations();
        let pull_requests_task = core.spawn_pull_requests();
        Ok(Self {
            core,
            web,
            door,
            awake,
            shutdown_tx,
            task,
            web_task,
            awake_task,
            projects_task,
            deletions_task,
            cleanup_task,
            automations_task,
            limits_task,
            pull_requests_task,
            app_key_file: paths.app_key_file(),
            _lock: lock,
        })
    }

    /// Resolves when a client requested shutdown.
    pub async fn wait_for_shutdown_request(&self) {
        let mut rx = self.shutdown_tx.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.projects_task.abort();
        self.deletions_task.abort();
        self.cleanup_task.abort();
        self.automations_task.abort();
        self.limits_task.abort();
        self.pull_requests_task.abort();
        let _ = self.web_task.await;
        let _ = self.awake_task.await;
        self.awake.release();
        if let Some(Ok(door)) = self.door.get() {
            door.close().await;
        }
        self.core.shutdown().await;
        let _ = self.task.await;
        // Good for nothing now, and an older daemon doesn't know of keys.
        let _ = std::fs::remove_file(&self.app_key_file);
        // Said outright: a program being started right now holds a copy of
        // the file for a moment, and with it the lock.
        let _ = self._lock.unlock();
        tracing::info!("aere-agentsd stopped");
    }
}

async fn accept_loop(
    mut listener: Listener,
    hub: conn::Hub,
    app_key: Arc<loft_protocol::SecretString>,
    mut shutdown_rx: watch::Receiver<bool>,
    paths: Paths,
) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    if !loft_client::local::peer_allowed(&stream, &paths.run_dir()) {
                        tracing::warn!("rejected connection from another user");
                        continue;
                    }
                    tokio::spawn(conn::serve_local(stream, hub.clone(), app_key.clone()));
                }
                Err(err) => {
                    tracing::error!(%err, "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
    loft_client::local::unbind(&paths.socket_file());
}

/// Wait up to `timeout` for another daemon on this home to release its
/// lock (an outdated daemon still stopping its agents during an update).
pub async fn wait_for_lock(paths: &Paths, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match acquire_lock(paths) {
            // Free: release it again; `Daemon::start` takes it for real.
            Ok(file) => {
                drop(file);
                return;
            }
            Err(_) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(_) => return,
        }
    }
}

fn acquire_lock(paths: &Paths) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.lock_file())
        .context("open lock file")?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            anyhow::bail!(
                "another aere-agentsd is already running for {}",
                paths.home.display()
            )
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e).context("lock file"),
    }
}

/// Simulators and emulators (ADR-0020): this computer's, or with
/// `AERE_AGENTS_FAKE_DEVICES=1` a fake iPhone, Android phone and foldable,
/// and two fake plugged-in phones (one unauthorized), that need neither
/// Xcode nor the Android SDK (for trying the panel).
fn device_backends(
    env: &std::collections::HashMap<String, String>,
) -> Vec<Arc<dyn loft_core::devices::Backend>> {
    use loft_core::devices::fake::FakeBackend;
    use loft_protocol::DevicePlatform;
    if loft_config::env_var("FAKE_DEVICES").is_some_and(|v| v == "1") {
        return vec![
            Arc::new(FakeBackend::new(
                DevicePlatform::Ios,
                Duration::from_secs(2),
            )),
            Arc::new(FakeBackend::new(
                DevicePlatform::Android,
                Duration::from_secs(3),
            )),
            Arc::new(FakeBackend::foldable(Duration::from_secs(3))),
            Arc::new(FakeBackend::phone("FAKE-USB", false)),
            Arc::new(FakeBackend::phone("FAKE-LOCKED", true)),
        ];
    }
    loft_core::devices::system_backends(env)
}

/// What is kept of the login environment between runs: where programs and
/// devices are, which is asked before the login shell has answered. Nothing
/// else: people keep keys in it. An agent starts once it is all here.
const KEPT_ENV: [&str; 9] = [
    "PATH",
    "DEVELOPER_DIR",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "ANDROID_USER_HOME",
    "ANDROID_AVD_HOME",
    "ANDROID_EMULATOR_HOME",
    "ANDROID_ADB_SERVER_PORT",
    "ADB_VENDOR_KEYS",
];

fn load_env_cache(path: &std::path::Path) -> std::collections::HashMap<String, String> {
    let kept: std::collections::HashMap<String, String> = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    only_kept(&kept)
}

fn only_kept(
    env: &std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, String> {
    KEPT_ENV
        .iter()
        .filter_map(|key| Some(((*key).to_owned(), env.get(*key)?.clone())))
        .collect()
}

fn save_env_cache(path: &std::path::Path, env: &std::collections::HashMap<String, String>) {
    let Ok(bytes) = serde_json::to_vec(&only_kept(env)) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    let mut opts = File::options();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(&tmp) {
        use std::io::Write as _;
        if f.write_all(&bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_where_programs_are_is_kept_of_the_login_environment() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("login-env.json");
        let env = [("PATH", "/login/bin"), ("SERVICE_TOKEN", "hunter2")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
        save_env_cache(&file, &env);
        assert!(!std::fs::read_to_string(&file).unwrap().contains("hunter2"));
        let kept = [("PATH".to_owned(), "/login/bin".to_owned())].into();
        assert_eq!(load_env_cache(&file), kept);

        // A file from before, with everything in it.
        std::fs::write(&file, serde_json::to_vec(&env).unwrap()).unwrap();
        assert_eq!(load_env_cache(&file), kept);
    }
}
