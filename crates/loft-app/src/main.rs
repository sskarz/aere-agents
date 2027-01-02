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
    init_tracing(&paths);
    let starts_in_background =
        std::env::args().any(|arg| arg == loft_config::login::BACKGROUND_ARG);

    // Client I/O runs on a small dedicated tokio runtime (ADR-0010).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("aere-agents-io")
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();

    // Started at login (or with --background): the engine starts quietly, no
    // window and no Dock icon, and this process ends as soon as it is up.
    if starts_in_background {
        if loft_config::env_string("DEV_REMOTE").is_none() {
            let started = runtime.block_on(loft_ui::host::connect(
                handle.clone(),
                paths.clone(),
                None,
                env!("CARGO_PKG_VERSION"),
                Some(loft_ui::host::Behind::Again),
            ));
            if let Err(err) = started {
                tracing::warn!(%err, "starting the engine in the background");
            }
        }
        return Ok(());
    }

    // Warm up / start `aere-agentsd` at `t0` in parallel with AppKit/GPUI
    // startup through `loft-client`'s shared per-socket spawn guard so the
    // first window never races to spawn a second daemon.
    if loft_config::env_string("DEV_REMOTE").is_none() {
        let pre_handle = handle.clone();
        let pre_paths = paths.clone();
        handle.spawn(async move {
            let _ = loft_ui::host::connect(
                pre_handle,
                pre_paths,
                None,
                env!("CARGO_PKG_VERSION"),
                Some(loft_ui::host::Behind::Again),
            )
            .await;
        });
    }

    let app = gpui_kit::application().with_assets(loft_ui::assets::Assets);
    // Clicking the Dock icon with every window closed, or opening the app
    // while only its mark is in the menu bar, brings them back.
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            windows::come_back(cx);
        }
    });
    app.run(move |cx| {
        // Asked before anything else: the launch Apple event is only current now.
        let came_up_at_login = loft_config::login::launched_at_login();
        gpui_kit::init(cx);
        theme::init(paths.clone(), cx);
        loft_ui::bind_keys(cx);
        loft_ui::follow_login_item(&paths);

        windows::init(handle.clone(), paths.clone(), cx);
        if came_up_at_login {
            // macOS opened this app as Aere's own login item: no window.
            windows::starts_away(cx);
        } else {
            dock_icon::set();
            windows::restore(cx);
            cx.activate(true);
        }
    });
    drop(runtime);
    Ok(())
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
