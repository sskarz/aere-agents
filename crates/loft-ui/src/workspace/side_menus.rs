// Changed for Aere Agents: new here.
//! The menus of the rows on the window's left side: a chat's and a project's. The words and their order are those of the Mac app; what only
//! this app has is under "More", which `ui.extras` shows. Without it that isn't offered.

use super::deleting::{self, delete, delete_threads};
use super::*;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{Entity, WeakEntity};
use loft_protocol::Doomed;
use std::path::{Path, PathBuf};

type MenuCx<'a> = Context<'a, PopupMenu>;

/// What a chat outside projects made, when it is on this computer and there is any.
fn files_of(thread: &loft_protocol::Thread, store: &AppStore) -> Option<PathBuf> {
    let folder = PathBuf::from(&thread.cwd);
    let is_its_own = folder.file_name().is_some_and(|n| n == thread.id.as_str());
    if store.is_elsewhere() || !is_its_own {
        return None;
    }
    // A disk that takes its time doesn't hold the menu: it comes without that.
    let (says, hears) = std::sync::mpsc::channel();
    std::thread::spawn(move || says.send(has_files(&folder).then_some(folder)));
    hears.recv_timeout(SOON).ok().flatten()
}

fn has_files(folder: &Path) -> bool {
    let is_seen = |entry: std::fs::DirEntry| !entry.file_name().to_string_lossy().starts_with('.');
    is_a_folder(folder)
        && std::fs::read_dir(folder).is_ok_and(|files| files.flatten().take(LOOKED_AT).any(is_seen))
}

/// A folder itself, not something an agent put in its place that leads elsewhere.
fn is_a_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|it| it.is_dir())
}

/// So many things in a folder are looked at before the menu comes.
const LOOKED_AT: usize = 1_000;
/// And waited for so long.
const SOON: std::time::Duration = std::time::Duration::from_millis(100);

const SHOW_FILES: &str = if cfg!(target_os = "macos") {
    "Show Files in Finder"
} else {
    "Show Files"
};

/// A chat outside projects.
pub(super) fn chat_menu(
    thread: &loft_protocol::Thread,
    store: &Entity<AppStore>,
    view: WeakEntity<WorkspaceView>,
) -> impl Fn(PopupMenu, &mut Window, &mut MenuCx) -> PopupMenu + 'static {
    let (store, id) = (store.clone(), thread.id.clone());
    move |menu, window, cx| {
        let now = store.read(cx);
        let Some(thread) = now.workspace.thread(&id) else {
            return menu;
        };
        let is_closed = thread.status == ThreadStatus::Archived;
        let harness = thread.harness.clone();
        let delete = deleting::title(thread);
        // (It looks at the disk: only now that the menu is asked for.)
        let files = files_of(thread, now);
        let to = |act: fn(&mut AppStore, ThreadId, &mut Context<AppStore>)| {
            let (store, id) = (store.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                store.update(cx, |s, cx| act(s, id.clone(), cx))
            }
        };
        let open = if is_closed {
            AppStore::unarchive_thread
        } else {
            AppStore::select_thread
        };
        let mut menu = menu
            .item(PopupMenuItem::new("Open Chat").on_click(to(open)))
            .separator();
        if let Some(folder) = files {
            let show = PopupMenuItem::new(SHOW_FILES);
            menu = menu.item(show.on_click(move |_, _, cx| {
                let at = folder.clone();
                let look = cx.background_spawn(async move { is_a_folder(&at) });
                let folder = folder.clone();
                cx.spawn(async move |cx| {
                    if look.await {
                        cx.update(|cx| cx.open_with_system(&folder));
                    }
                })
                .detach();
            }));
        }
        if !is_closed {
            let (view, id) = (view.clone(), id.clone());
            let rename = PopupMenuItem::new("Rename Chat…").on_click(move |_, window, cx| {
                let (view, id) = (view.clone(), id.clone());
                // After the menu closes, so the field keeps the focus.
                window.defer(cx, move |window, cx| {
                    _ = view.update(cx, |view, cx| view.start_rename(id, window, cx));
                });
            });
            menu = menu.item(rename);
        }
        let more = {
            let (store, id) = (store.clone(), id.clone());
            move |menu, window: &mut Window, cx: &mut MenuCx| {
                let menu = pin_pane_and_id(menu, &store, &id, cx);
                fork_submenu(menu.separator(), &store, &id, &harness, window, cx)
            }
        };
        if !is_closed {
            if theme::extras(cx) {
                menu = menu.submenu("More", window, cx, more);
            }
            menu = menu.separator();
            let close = to(|s, id, cx| s.close_chat(id, false, cx));
            menu = menu.item(PopupMenuItem::new("Close Chat").on_click(close));
        }
        let (store, id) = (store.clone(), id.clone());
        menu.item(
            PopupMenuItem::new(delete)
                .on_click(move |_, _, cx| delete_threads(&store, vec![id.clone()], cx)),
        )
    }
}

/// "Hand to ▸" of a project's thread, as in today's app: another agent goes on with the work, in a thread of its own.
pub(super) fn hand_to(
    menu: PopupMenu,
    store: &Entity<AppStore>,
    id: &ThreadId,
    current: &HarnessId,
    window: &mut Window,
    cx: &mut MenuCx,
) -> PopupMenu {
    let agents = store.read(cx).available_harnesses();
    let (store, id, current) = (store.clone(), id.clone(), current.clone());
    menu.submenu("Hand to", window, cx, move |mut sub, _, _| {
        for &(agent, name) in &agents {
            let (store, id) = (store.clone(), id.clone());
            if agent != current.as_str() {
                sub = sub.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                    let agent = HarnessId(agent.into());
                    store.update(cx, |s, cx| s.fork_thread(id.clone(), agent, None, cx));
                }));
            }
        }
        sub
    })
}

/// Up to the top of the list, beside the open chat, and its id to point an agent at it.
pub(super) fn pin_pane_and_id(
    menu: PopupMenu,
    store: &Entity<AppStore>,
    id: &ThreadId,
    cx: &App,
) -> PopupMenu {
    let pinned = store.read(cx).pinned_threads.contains(id);
    let (s, t) = (store.clone(), id.clone());
    let pin = PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" })
        .icon(if pinned {
            IconName::PinOff
        } else {
            IconName::Pin
        })
        .on_click(move |_, _, cx| {
            s.update(cx, |s, cx| {
                s.set_threads_pinned(std::slice::from_ref(&t), !pinned, cx)
            });
        });
    let (s, t) = (store.clone(), id.clone());
    let pane = PopupMenuItem::new("Open in New Pane")
        .icon(IconName::Columns2)
        .on_click(move |_, _, cx| s.update(cx, |s, cx| s.open_pane(t.clone(), cx)));
    let t = id.clone();
    let copy = PopupMenuItem::new("Copy Thread ID")
        .icon(IconName::Hash)
        .on_click(move |_, window, cx| copy_id(&t, window, cx));
    menu.item(pin).item(pane).item(copy)
}

pub(crate) fn copy_id(id: &ThreadId, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(id.0.clone()));
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::notification::{Notification, NotificationType};
    crate::reader::notes("Thread ID copied");
    window.push_notification(
        Notification::new()
            .message("Thread ID copied")
            .with_type(NotificationType::Success),
        cx,
    );
}

/// A project: its ··· button's, a right-click's, and the one behind the name over its page. `rename` is for where the name stands.
pub(crate) fn project_menu(
    project: &loft_protocol::Project,
    is_open: bool,
    store: &Entity<AppStore>,
    view: WeakEntity<WorkspaceView>,
    rename: fn(&mut WorkspaceView, ProjectId, &mut Window, &mut Context<WorkspaceView>),
) -> impl Fn(PopupMenu, &mut Window, &mut MenuCx) -> PopupMenu + 'static {
    let (store, id) = (store.clone(), project.id.clone());
    move |menu, window, cx| {
        let open = {
            let (store, id) = (store.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                store.update(cx, |s, cx| s.open_project(id.clone(), cx))
            }
        };
        let settings = {
            let (store, id) = (store.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                crate::settings::open_project(store.clone(), id.clone(), cx)
            }
        };
        let rename = {
            let (view, id) = (view.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                let (view, id) = (view.clone(), id.clone());
                window.defer(cx, move |window, cx| {
                    _ = view.update(cx, |view, cx| rename(view, id, window, cx));
                });
            }
        };
        let more = {
            let (store, id, view) = (store.clone(), id.clone(), view.clone());
            move |menu: PopupMenu, _: &mut Window, cx: &mut MenuCx| {
                let pinned = store.read(cx).pinned_projects.contains(&id);
                let (s, i) = (store.clone(), id.clone());
                let pin = PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" })
                    .icon(if pinned {
                        IconName::PinOff
                    } else {
                        IconName::Pin
                    })
                    .on_click(move |_, _, cx| {
                        s.update(cx, |s, cx| s.toggle_pinned(i.clone(), cx));
                    });
                let (view, i) = (view.clone(), id.clone());
                let thread = PopupMenuItem::new("New Thread")
                    .icon(IconName::Plus)
                    .disabled((store.read(cx).project(&id)).is_some_and(|p| p.is_archived))
                    .on_click(move |_, _, cx| {
                        _ = view.update(cx, |view, cx| view.new_thread(Some(i.clone()), None, cx));
                    });
                menu.item(pin).item(thread)
            }
        };
        let coordinator = {
            let store = store.read(cx);
            let mut threads = store.workspace.threads.iter();
            threads
                .find(|t| t.project_id == id && t.is_coordinator())
                .cloned()
        };
        let talked_in = coordinator.filter(|chat| chat.is_started());
        // It asks only where something would be lost, as every delete does.
        let asks = talked_in.as_ref().is_some_and(asks_before);
        let new_chat = PopupMenuItem::new(if asks {
            "Start a New Coordinator Chat…"
        } else {
            "Start a New Coordinator Chat"
        })
        .disabled(talked_in.is_none())
        .on_click({
            let (store, id) = (store.clone(), id.clone());
            move |_, _, cx| {
                let project_id = id.clone();
                delete(&store, vec![Doomed::Coordinator { project_id }], cx)
            }
        });
        let is_muted = store.read(cx).is_muted(&id);
        let mutes = PopupMenuItem::new("Mute Notifications").checked(is_muted);
        let mutes = mutes.on_click({
            let (store, id) = (store.clone(), id.clone());
            move |_, _, cx| store.update(cx, |s, cx| s.mute_project(id.clone(), !is_muted, cx))
        });
        let is_away = (store.read(cx).project(&id)).is_some_and(|project| project.is_archived);
        let icon = {
            let (view, id) = (view.clone(), id.clone());
            PopupMenuItem::new("Change Icon…").on_click(move |_, _, cx| {
                _ = view.update(cx, |view, cx| view.change_icon(id.clone(), cx));
            })
        };
        let folders = {
            let (store, id) = (store.clone(), id.clone());
            PopupMenuItem::new("Folders…").on_click(move |_, _, cx| {
                crate::settings::open_project_folders(store.clone(), id.clone(), cx)
            })
        };
        let away = {
            let (store, id) = (store.clone(), id.clone());
            let title = if is_away { "Unarchive" } else { "Archive" };
            PopupMenuItem::new(title).on_click(move |_, _, cx| {
                store.update(cx, |s, cx| match is_away {
                    true => s.bring_back_project(id.clone(), false, cx),
                    false => s.archive_project(id.clone(), cx),
                })
            })
        };
        let mut menu = menu
            .item(PopupMenuItem::new("Open Project").on_click(open))
            .separator()
            // (What was put away begins nothing.)
            .when(!is_away, |menu| menu.item(new_chat))
            .item(PopupMenuItem::new("Project Settings…").on_click(settings))
            .item(icon)
            .item(folders)
            .item(mutes)
            .item(away)
            .item(PopupMenuItem::new("Rename…").on_click(rename));
        if theme::extras(cx) {
            menu = menu.submenu("More", window, cx, more);
        }
        menu = menu.separator();
        if is_open {
            let view = view.clone();
            let close = PopupMenuItem::new("Close Project").on_click(move |_, _, cx| {
                _ = view.update(cx, |view, cx| view.leave_project(cx));
            });
            menu = menu.item(close);
        }
        let (store, id) = (store.clone(), id.clone());
        menu.item(
            PopupMenuItem::new("Delete Project…").on_click(move |_, _, cx| {
                let project_id = id.clone();
                delete(&store, vec![Doomed::Project { project_id }], cx)
            }),
        )
    }
}
