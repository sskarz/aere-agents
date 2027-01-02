// Changed for Aere Agents.
//! Windows and window groups (PLAN M5). Every window is a full workspace
//! with its own daemon connection and selection, so a native macOS tab
//! group can hold threads from any project side by side — groups aren't
//! tied to projects.

use crate::panel::device_tabs::DeviceTab;
use crate::settings::project_card;
use crate::store::AppStore;
use crate::workspace::WorkspaceView;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Global, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use loft_config::Paths;
use loft_protocol::ThreadId;

/// Process-wide context every window needs to start its store.
pub struct AppEnv {
    pub runtime: crate::host::Runtime,
    pub paths: Paths,
    /// Open workspace windows and their stores (for session restore).
    open: Vec<(AnyWindowHandle, gpui_kit::WeakEntity<AppStore>)>,
    /// A connection to this computer's daemon for Settings, when every
    /// window shows another computer.
    local: Option<gpui_kit::Entity<AppStore>>,
    /// The person has one of the app's windows in front of them. The engine
    /// is told whenever that changes.
    is_in_front: bool,
    /// Who waits until a window is open again.
    #[cfg(not(target_arch = "wasm32"))]
    waiting: Vec<tokio::sync::oneshot::Sender<()>>,
}
impl Global for AppEnv {}

pub fn init(runtime: crate::host::Runtime, paths: Paths, cx: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    crate::host::init(cx);
    cx.set_global(AppEnv {
        runtime,
        paths,
        open: Vec::new(),
        local: None,
        is_in_front: false,
        #[cfg(not(target_arch = "wasm32"))]
        waiting: Vec::new(),
    });
    crate::attention::init(cx);
    #[cfg(target_arch = "wasm32")]
    {
        let cx = cx.to_async();
        crate::attention::watch(move || cx.update(note_front));
    }
    #[cfg(not(target_arch = "wasm32"))]
    cx.observe_new::<gpui_kit::component::Root>(|_, window, cx| {
        if let Some(window) = window {
            cx.defer(opened);
            let hears = cx.observe_window_activation(window, |_, _, cx| {
                // From one window of ours to the next none is active for a
                // moment.
                cx.defer(note_front);
            });
            hears.detach();
        }
    })
    .detach();
    // Remember the windows and tab groups for next launch.
    cx.on_app_quit(|cx| {
        save_session(cx);
        async {}
    })
    .detach();
    #[cfg(not(target_arch = "wasm32"))]
    crate::keep_working::init(cx);
}

/// The person quits the app. Agents may go on without it.
pub(crate) fn quit(cx: &mut App) {
    #[cfg(target_arch = "wasm32")]
    cx.quit();
    #[cfg(not(target_arch = "wasm32"))]
    crate::keep_working::quit(cx);
}

/// A window is there.
#[cfg(not(target_arch = "wasm32"))]
fn opened(cx: &mut App) {
    for waits in std::mem::take(&mut cx.global_mut::<AppEnv>().waiting) {
        _ = waits.send(());
    }
    crate::keep_working::look(cx);
}

/// What is asked again and again for the windows' sake rests while there is none.
pub async fn until_open(cx: &gpui_kit::AsyncApp) {
    #[cfg(target_arch = "wasm32")]
    let _ = cx;
    #[cfg(not(target_arch = "wasm32"))]
    loop {
        let opens = cx.update(|cx| {
            if !cx.windows().is_empty() || !cx.has_global::<AppEnv>() {
                return None;
            }
            let (opened, opens) = tokio::sync::oneshot::channel();
            cx.global_mut::<AppEnv>().waiting.push(opened);
            Some(opens)
        });
        match opens {
            Some(opens) => _ = opens.await,
            None => return,
        }
    }
}

/// For tests: how many rest until then.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn resting(cx: &App) -> usize {
    cx.global::<AppEnv>().waiting.len()
}

/// The login item opened the app: no window is shown, but the engine starts
/// and, on a Mac, the mark stands in the menu bar.
pub fn starts_away(cx: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    crate::keep_working::comes_up_away(cx);
    #[cfg(target_arch = "wasm32")]
    let _ = cx;
}

/// The app is wanted again: with the windows it had last, unless one is open.
pub fn come_back(cx: &mut App) {
    #[cfg(not(target_arch = "wasm32"))]
    crate::keep_working::comes_back(cx);
    if workspaces(cx).is_empty() {
        restore(cx);
    }
    cx.activate(true);
}

/// The workspace windows that are open, with their stores. (A store can outlive its window.)
fn workspaces(cx: &App) -> Vec<(AnyWindowHandle, gpui_kit::Entity<AppStore>)> {
    let open = cx.try_global::<AppEnv>().map(|env| &env.open);
    let windows = cx.windows();
    (open.into_iter().flatten())
        .filter(|(window, _)| windows.contains(window))
        .filter_map(|(window, store)| Some((*window, store.upgrade()?)))
        .collect()
}

/// Of a window on this computer's engine.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn store_here(cx: &App) -> Option<gpui_kit::Entity<AppStore>> {
    let stores = workspaces(cx).into_iter().map(|(_, store)| store);
    { stores }.find(|store| store.read(cx).remote().is_none())
}

/// No window is left, so nobody needs Settings' own store either.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn all_closed(cx: &mut App) {
    if let Some(env) = cx.has_global::<AppEnv>().then(|| cx.global_mut::<AppEnv>()) {
        env.local = None;
        env.open.clear();
    }
    note_front(cx);
}

/// Whether `window` may close. The last one is remembered for the next time.
fn may_close(window: &mut gpui_kit::Window, cx: &mut App) -> bool {
    let may = project_card::may_go(window, cx);
    let this = window.window_handle();
    if may && workspaces(cx).iter().all(|(other, _)| *other == this) {
        save_session(cx);
        #[cfg(not(target_arch = "wasm32"))]
        crate::keep_working::goes(cx);
    }
    may
}

/// Closes `window` as its own button does: it asks first what the system asks.
pub(crate) fn close(window: &mut gpui_kit::Window, cx: &mut App) {
    if may_close(window, cx) {
        window.remove_window();
    }
}

/// The store of the workspace in `window`.
pub(crate) fn store_of(window: &gpui_kit::Window, cx: &App) -> Option<gpui_kit::Entity<AppStore>> {
    let handle = window.window_handle();
    cx.try_global::<AppEnv>()?
        .open
        .iter()
        .find(|(open, _)| *open == handle)
        .and_then(|(_, store)| store.upgrade())
}

/// A test's window shows the workspace of `store`.
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn has_store(
    window: &gpui_kit::Window,
    store: &gpui_kit::Entity<AppStore>,
    cx: &mut App,
) {
    let shown = (window.window_handle(), store.downgrade());
    cx.global_mut::<AppEnv>().open.push(shown);
}

/// Whether the person has one of the app's windows in front of them.
pub fn is_in_front(cx: &App) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = cx;
        crate::attention::is_in_front()
    }
    #[cfg(not(target_arch = "wasm32"))]
    cx.active_window().is_some()
}

/// The person may have come to the app, or gone: every engine it shows hears
/// of a change.
fn note_front(cx: &mut App) {
    let is = is_in_front(cx);
    let Some(env) = cx.try_global::<AppEnv>() else {
        return;
    };
    if env.is_in_front == is {
        return;
    }
    let open = env.open.iter().filter_map(|(_, store)| store.upgrade());
    let stores: Vec<_> = open.chain(env.local.clone()).collect();
    cx.global_mut::<AppEnv>().is_in_front = is;
    for store in stores {
        store.update(cx, |store, cx| store.note_front(is, cx));
    }
}

/// Every window hears all that its engine says: whether this store, on the
/// engine of `remote`, is the one that says it to the person.
pub(crate) fn speaks(store: gpui_kit::EntityId, remote: Option<&str>, cx: &App) -> bool {
    let open = cx.try_global::<AppEnv>().map(|env| &env.open);
    for (_, other) in open.into_iter().flatten() {
        if other.entity_id() == store {
            return true;
        }
        if (other.upgrade()).is_some_and(|other| other.read(cx).remote() == remote) {
            return false;
        }
    }
    // (Settings' own, when no window is there.)
    true
}

/// The window `store` is in, or when that is gone another on the same engine (`remote`: that of an SSH host), a new one if there is none.
/// What it shows.
pub(crate) fn bring_to_front(
    store: &gpui_kit::WeakEntity<AppStore>,
    remote: Option<String>,
    cx: &mut App,
) -> Option<gpui_kit::Entity<AppStore>> {
    match cx.windows().is_empty() {
        true => come_back(cx),
        false => cx.activate(true),
    }
    let find = |cx: &App| {
        let open = workspaces(cx);
        let its = |same: &gpui_kit::Entity<AppStore>| same.read(cx).remote() == remote.as_deref();
        (open.iter().find(|(_, open)| *open == *store))
            .or_else(|| open.iter().find(|(_, open)| its(open)))
            .cloned()
    };
    if let Some((window, shows)) = find(cx)
        && (window.update(cx, |_, window, _| window.activate_window())).is_ok()
    {
        return Some(shows);
    }
    match remote.clone() {
        Some(host) => open_remote(host, cx),
        None => open(None, Placement::Window, cx),
    }?;
    find(cx).map(|(_, shows)| shows)
}

/// Deletes from a window that isn't the workspace: the question and the line with Undo are in that one, so it comes to the front.
pub(crate) fn delete_in_front(
    store: &gpui_kit::Entity<AppStore>,
    what: Vec<loft_protocol::Doomed>,
    cx: &mut App,
) {
    // (In a browser tab, settings lie over the workspace.)
    let shows = if crate::settings::covers_the_window(cx) {
        local_store(cx)
    } else {
        let remote = store.read(cx).remote().map(str::to_owned);
        bring_to_front(&store.downgrade(), remote, cx)
    };
    if let Some(shows) = shows {
        shows.update(cx, |store, cx| store.delete(what, cx));
    }
}

/// Re-render every workspace window (e.g. a tab's title changed).
pub fn refresh_all(cx: &mut App) {
    let handles: Vec<AnyWindowHandle> = cx
        .try_global::<AppEnv>()
        .map(|env| env.open.iter().map(|(h, _)| *h).collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.update(cx, |_, window, _| window.refresh());
    }
}

/// One window in the saved session: its focused thread and its panes.
/// (`group` is from when windows were native tabs: a group's threads now
/// open as panes of one window.)
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedWindow {
    thread: Option<ThreadId>,
    #[serde(default)]
    group: usize,
    /// Before columns: the panes, one per column.
    #[serde(default)]
    panes: Vec<ThreadId>,
    /// Columns of stacked panes.
    #[serde(default)]
    layout: Vec<Vec<ThreadId>>,
    /// The SSH host whose Aere Agents the window shows (none: this
    /// computer's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<String>,
    /// Before Device tabs: the one device each thread's Device panel
    /// showed (ADR-0020). Read, and saved as `device_tabs` from then on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    devices: Vec<(ThreadId, loft_protocol::DeviceId)>,
    /// Each thread's Device tabs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    device_tabs: Vec<(ThreadId, Vec<DeviceTab>)>,
    /// How wide the person made the panel beside a project's page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_panel: Option<f32>,
    /// The projects whose artifacts the person folded away.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    folded_shelves: Vec<loft_protocol::ProjectId>,
}

/// Remember each window's threads and panes for next time. With none open,
/// those that were there last stay remembered.
pub fn save_session(cx: &mut App) {
    let open = workspaces(cx);
    let Some(env) = cx.try_global::<AppEnv>().filter(|_| !open.is_empty()) else {
        return;
    };
    let paths = env.paths.clone();
    let mut saved = Vec::new();
    for (ix, (_, store)) in open.into_iter().enumerate() {
        let store = store.read(cx);
        saved.push(SavedWindow {
            thread: store.selected.clone(),
            group: ix,
            panes: Vec::new(),
            layout: store.layout.clone(),
            remote: store.remote().map(str::to_owned),
            devices: Vec::new(),
            device_tabs: store
                .device_tabs
                .iter()
                .map(|(t, d)| (t.clone(), d.clone()))
                .collect(),
            project_panel: store.beside.width,
            folded_shelves: store.folded_shelves(),
        });
    }
    if let Ok(json) = serde_json::to_vec_pretty(&saved) {
        crate::host::save_session(&paths, &json);
    }
}

/// Reopen last session's windows and tabs; a single window if none.
pub fn restore(cx: &mut App) {
    // A dev run on another computer only: `AERE_AGENTS_DEV_REMOTE=<ssh host>`.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(host) =
        loft_config::env_string("DEV_REMOTE").filter(|h| loft_client::valid_destination(h))
    {
        open_on(None, Some(host), cx);
        return;
    }
    let saved: Vec<SavedWindow> = cx
        .try_global::<AppEnv>()
        .and_then(|env| crate::host::load_session(&env.paths))
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if saved.is_empty() {
        open(None, Placement::Window, cx);
        return;
    }
    // Windows that were tabs of one group come back as panes of one window.
    #[allow(clippy::type_complexity)]
    let mut windows: Vec<(
        usize,
        Option<ThreadId>,
        Vec<Vec<ThreadId>>,
        Option<String>,
        std::collections::HashMap<ThreadId, Vec<DeviceTab>>,
        (Option<f32>, Vec<loft_protocol::ProjectId>),
    )> = Vec::new();
    for w in saved {
        let devices = crate::panel::device_tabs::from_session(w.devices, w.device_tabs);
        let mut layout = w.layout;
        if layout.is_empty() {
            layout = w.panes.into_iter().map(|t| vec![t]).collect();
        }
        if layout.is_empty() {
            layout.extend(w.thread.clone().map(|t| vec![t]));
        }
        match windows.iter_mut().find(|(g, ..)| *g == w.group) {
            Some((_, _, existing, _, existing_devices, _)) => {
                for (thread, tabs) in devices {
                    existing_devices.entry(thread).or_insert(tabs);
                }
                for col in layout {
                    let col: Vec<ThreadId> = col
                        .into_iter()
                        .filter(|id| !existing.iter().flatten().any(|e| e == id))
                        .collect();
                    if !col.is_empty() {
                        existing.push(col);
                    }
                }
            }
            None => {
                let page = (w.project_panel, w.folded_shelves);
                windows.push((w.group, w.thread, layout, w.remote, devices, page));
            }
        }
    }
    for (_, thread, layout, remote, devices, (project_panel, folded_shelves)) in windows {
        if let Some(handle) = open_on(thread.clone(), remote, cx)
            && let Some(env) = cx.try_global::<AppEnv>()
            && let Some(store) = env
                .open
                .iter()
                .find(|(h, _)| *h == handle)
                .and_then(|(_, s)| s.upgrade())
        {
            store.update(cx, |s, cx| {
                for id in layout.iter().flatten() {
                    s.ensure_thread(id, cx);
                }
                s.layout = layout;
                s.device_tabs.extend(devices);
                s.beside.width = project_panel.filter(|width| width.is_finite());
                s.beside.folded_shelves = folded_shelves.into_iter().collect();
                if let Some(t) = &thread
                    && s.pane_at(t).is_none()
                {
                    s.layout.push(vec![t.clone()]);
                }
                cx.notify();
            });
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placement {
    /// A separate window.
    Window,
}

/// Open a workspace window, optionally showing `thread`.
pub fn open(
    thread: Option<ThreadId>,
    placement: Placement,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    let Placement::Window = placement;
    open_on(thread, None, cx)
}

/// A store connected to this computer's daemon: an open window's, else one
/// of its own.
pub fn local_store(cx: &mut App) -> Option<gpui_kit::Entity<AppStore>> {
    let env = cx.try_global::<AppEnv>()?;
    let open = env
        .open
        .iter()
        .filter_map(|(_, s)| s.upgrade())
        .find(|s| s.read(cx).remote().is_none());
    if let Some(store) = open.or_else(|| env.local.clone()) {
        return Some(store);
    }
    let (runtime, paths) = (env.runtime.clone(), env.paths.clone());
    let store = cx.new(|cx| AppStore::new(runtime, paths, None, cx));
    cx.global_mut::<AppEnv>().local = Some(store.clone());
    Some(store)
}

/// Whether a window is open on SSH host `host`'s Aere Agents.
pub fn is_open_on(host: &str, cx: &App) -> bool {
    cx.try_global::<AppEnv>().is_some_and(|env| {
        env.open.iter().any(|(_, store)| {
            store
                .upgrade()
                .is_some_and(|s| s.read(cx).remote() == Some(host))
        })
    })
}

/// Open a window on the Aere Agents of SSH host `remote`, or bring the one
/// already open on it to the front.
pub fn open_remote(remote: String, cx: &mut App) -> Option<AnyWindowHandle> {
    let existing = cx.try_global::<AppEnv>().and_then(|env| {
        env.open.iter().find_map(|(handle, store)| {
            let store = store.upgrade()?;
            (store.read(cx).remote() == Some(remote.as_str())).then_some(*handle)
        })
    });
    if let Some(handle) = existing {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
        return Some(handle);
    }
    crate::remote::remember(&remote, cx);
    open_on(None, Some(remote), cx)
}

/// Open a workspace window on this computer's Aere Agents or (`remote`) an
/// SSH host's, optionally showing `thread`.
fn open_on(
    thread: Option<ThreadId>,
    remote: Option<String>,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    let Some(env) = cx.try_global::<AppEnv>() else {
        tracing::error!("windows::init was not called");
        return None;
    };
    let (runtime, paths) = (env.runtime.clone(), env.paths.clone());
    let title: gpui_kit::SharedString = match &remote {
        Some(host) => format!("Aere Agents — {host}").into(),
        None => "Aere Agents".into(),
    };
    let store = cx.new(|cx| AppStore::new(runtime, paths, remote, cx));
    if let Some(thread) = thread {
        store.update(cx, |s, cx| s.select_thread(thread, cx));
    }
    let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
    let opened = gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(480.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title),
                appears_transparent: true,
                traffic_light_position: Some(crate::window_buttons::system_ones()),
            }),
            app_owns_titlebar_drag: crate::title_bar::OWNS_DRAG,
            ..Default::default()
        },
        cx,
        {
            let store = store.clone();
            move |window, cx| {
                window.on_window_should_close(cx, may_close);
                cx.new(|cx| WorkspaceView::new(store.clone(), window, cx))
            }
        },
    );
    match opened {
        Ok((handle, _)) => {
            let weak = store.downgrade();
            let env = cx.global_mut::<AppEnv>();
            env.open.retain(|(_, s)| s.upgrade().is_some());
            env.open.push((handle, weak));
            Some(handle)
        }
        Err(err) => {
            tracing::error!("open window: {err:#}");
            None
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
pub(crate) mod testing {
    use super::*;

    /// The window counts as one of the app's, which shows `store`.
    pub(crate) fn is_open(
        window: &gpui_kit::Window,
        store: gpui_kit::WeakEntity<AppStore>,
        cx: &mut App,
    ) {
        let open = (window.window_handle(), store);
        cx.global_mut::<AppEnv>().open.push(open);
    }
}
