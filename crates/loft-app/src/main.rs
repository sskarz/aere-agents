// Changed for Aere Agents.
// A release build on Windows is a GUI program: no console window behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! `aere-agents`: the GPUI client. Connects to (or starts) `aere-agentsd` and
//! renders its state.

use loft_config::Paths;
use loft_ui::{theme, windows};

/// With no limit, except in the process that reads a document.
#[global_allocator]
static MEMORY: aere_reader::Memory = aere_reader::Memory;

fn main() -> anyhow::Result<()> {
    // The app starts itself once more to read a document.
    if aere_reader::is_reader() {
        aere_reader::serve();
    }
    if let Err(err) = aere_reader::read_in_own_process() {
        eprintln!("documents are read in the app itself: {err}");
    }

    let paths = Paths::from_env()?;
    paths.ensure_dirs()?;
    // Start aere-agentsd immediately in parallel with AppKit/GPUI startup so
    // the local socket is already listening by the time the first window opens.
    pre_spawn_daemon(&paths);
    init_tracing(&paths);

    // Client I/O runs on a small dedicated tokio runtime (ADR-0010).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("aere-agents-io")
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();

    let app = gpui_kit::application().with_assets(loft_ui::assets::Assets);
    // Clicking the Dock icon with every window closed, or opening the app
    // while only its mark is in the menu bar, brings them back.
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            windows::come_back(cx);
        }
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        theme::init(paths.clone(), cx);
        loft_ui::bind_keys(cx);
        dock_icon::set();

        windows::init(handle.clone(), paths.clone(), cx);
        windows::restore(cx);
        cx.activate(true);
    });
    drop(runtime);
    Ok(())
}

/// Start `aere-agentsd` early at `t0` if no daemon holds this home's lock yet.
/// If a daemon (current or outdated) is already running, do nothing and let
/// `loft_client::connect_or_spawn` handle fast-connect or stale upgrade.
fn pre_spawn_daemon(paths: &Paths) {
    if loft_config::env_string("DEV_REMOTE").is_some() {
        return;
    }
    match std::fs::File::options().write(true).open(paths.lock_file()) {
        Ok(lock) => match lock.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return,
            Ok(()) | Err(_) => drop(lock),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return,
    }
    let daemon_bin = daemon_binary();
    if !daemon_bin.is_file() {
        return;
    }
    let mut cmd = std::process::Command::new(&daemon_bin);
    cmd.arg("--home")
        .arg(&paths.home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    detach_daemon(&mut cmd);
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn daemon_binary() -> std::path::PathBuf {
    if let Some(p) = loft_config::env_var("DAEMON_BIN") {
        return std::path::PathBuf::from(p);
    }
    const FILE: &str = if cfg!(windows) {
        "aere-agentsd.exe"
    } else {
        "aere-agentsd"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(FILE)))
        .unwrap_or_else(|| std::path::PathBuf::from(FILE))
}

fn detach_daemon(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}

/// In a bundle the Dock icon comes from Info.plist (`CFBundleIconFile`:
/// blue for a dev bundle, the real one for an installed app, see `cargo
/// xtask bundle`); a run without a bundle (`cargo run`) sets it at runtime,
/// blue for a dev build.
mod dock_icon {
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn set() {
        use objc2::AllocAnyThread as _;
        use objc2_app_kit::{NSApplication, NSImage};
        use objc2_foundation::{MainThreadMarker, NSData};

        const PNG: &[u8] = include_bytes!("../../../assets/icon/png/aere-agents-512.png");
        const DEV_PNG: &[u8] = include_bytes!("../../../assets/icon/dev/aere-agents-512.png");
        let bundled = std::env::current_exe()
            .is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"));
        if bundled {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let data = NSData::with_bytes(if loft_config::is_dev_build() {
            DEV_PNG
        } else {
            PNG
        });
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: called on the main thread with a valid, retained NSImage.
        unsafe { app.setApplicationIconImage(Some(&image)) };
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set() {}
}

fn init_tracing(paths: &Paths) {
    use tracing_subscriber::{EnvFilter, fmt};
    let filter = loft_config::env_string("LOG").map_or_else(
        || EnvFilter::new("info"),
        |filter| EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("info")),
    );
    let file = loft_config::LogFile::open(paths.logs_dir().join("aere-agents.log"));
    match file {
        Ok(file) => fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .init(),
        Err(_) => fmt().with_env_filter(filter).init(),
    }
}
