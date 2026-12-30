// Changed for Aere Agents: new here.
//! The menus of the rows on the window's left side: a chat's and a project's. The words and their order are those of the Mac app; what only
//! this app has is under "More", which `ui.extras` shows. Without it that isn't offered.

use super::deleting::{self, delete, delete_threads};
use super::*;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{Entity, WeakEntity};
use loft_protocol::Doomed;
use std::path::{Path, PathBuf};
use std::rc::Rc;

type MenuCx<'a> = Context<'a, PopupMenu>;

/// What a chat outside projects made, when it is on this computer and there is any.
fn files_of(thread: &loft_protocol::Thread, store: &AppStore) -> Option<PathBuf> {
    let folder = PathBuf::from(&thread.cwd);
    let is_its_own = folder.file_name().is_some_and(|n| n == thread.id.as_str());
    if store.is_elsewhere() || !is_its_own {
        return None;
    }
    soon(&folder, has_files).then_some(folder)
}

/// A disk that takes its time doesn't hold the menu: it comes without what is asked there.
fn soon(folder: &Path, is: fn(&Path) -> bool) -> bool {
    let (says, hears) = std::sync::mpsc::channel();
    let folder = folder.to_owned();
    std::thread::spawn(move || says.send(is(&folder)));
    hears.recv_timeout(SOON).unwrap_or_default()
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

/// A project's thread, wherever it is listed or open, after the ways to open it. The words and their order are today's; what only this app has
/// is under "More".
pub(super) struct OfThread {
    id: ThreadId,
    harness: HarnessId,
    is_done: bool,
    running: bool,
    /// Where it works.
    folder: PathBuf,
    /// It has work that could go into the project's folder.
    has_work: bool,
    copy: Option<Copied>,
    delete: String,
}

const SHOW_FOLDER: &str = if cfg!(target_os = "macos") {
    "Show Its Folder in Finder"
} else {
    "Show Its Folder"
};

impl OfThread {
    pub fn new(thread: &loft_protocol::Thread) -> Self {
        let has_work = match &thread.workspace {
            ThreadWorkspace::Worktree { .. } => thread.glance.has_work && !thread.landed,
            _ => false,
        };
        Self {
            id: thread.id.clone(),
            harness: thread.harness.clone(),
            is_done: thread.is_resolved() || thread.status == ThreadStatus::Archived,
            running: is_running(thread),
            folder: PathBuf::from(&thread.cwd),
            has_work,
            copy: Copied::of(thread),
            delete: deleting::title(thread),
        }
    }

    pub fn menu(
        &self,
        menu: PopupMenu,
        store: &Entity<AppStore>,
        rename: impl Fn(ThreadId, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut MenuCx,
    ) -> PopupMenu {
        let (s, id, is_done) = (store.clone(), self.id.clone(), self.is_done);
        let resolves = if is_done { "Reopen" } else { "Resolve" };
        let resolves = PopupMenuItem::new(resolves).on_click(move |_, _, cx| {
            s.update(cx, |s, cx| s.set_done(id.clone(), !is_done, cx));
        });
        let mut menu = menu.item(resolves);
        // (Another computer's isn't here to be shown.)
        if !store.read(cx).is_elsewhere() && soon(&self.folder, is_a_folder) {
            let folder = self.folder.clone();
            let show = PopupMenuItem::new(SHOW_FOLDER);
            menu = menu.item(show.on_click(move |_, _, cx| cx.reveal_path(&folder)));
        }
        if self.has_work {
            let (store, id) = (store.clone(), self.id.clone());
            let brings = PopupMenuItem::new("Bring In…").disabled(self.running);
            menu = menu.item(brings.on_click(move |_, window, cx| {
                bring_in::ask(id.clone(), &store, window, cx);
            }));
        }
        menu = hand_to(menu, store, &self.id, &self.harness, window, cx);
        let (rename, id) = (Rc::new(rename), self.id.clone());
        let renames = PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
            let (rename, id) = (rename.clone(), id.clone());
            // After the menu closes, so the field keeps the focus.
            window.defer(cx, move |window, cx| rename(id, window, cx));
        });
        menu = menu.item(renames);
        if store.read(cx).thread_beside() == Some(&self.id) {
            let store = store.clone();
            let close = PopupMenuItem::new("Close Thread")
                .on_click(move |_, _, cx| store.update(cx, |s, cx| s.leave_beside(cx)));
            menu = menu.item(close);
        }
        if theme::extras(cx) {
            let (store, id, harness) = (store.clone(), self.id.clone(), self.harness.clone());
            let copy = self.copy.clone();
            menu = menu.submenu("More", window, cx, move |menu, window, cx| {
                let menu = pin_pane_and_id(menu, &store, &id, cx);
                let menu = fork_submenu(menu.separator(), &store, &id, &harness, window, cx);
                of_a_copy(menu, copy.as_ref(), &store, cx)
            });
        }
        let (store, id) = (store.clone(), self.id.clone());
        menu.separator().item(
            PopupMenuItem::new(self.delete.clone())
                .on_click(move |_, _, cx| delete_threads(&store, vec![id.clone()], cx)),
        )
    }
}

fn is_running(thread: &loft_protocol::Thread) -> bool {
    matches!(
        thread.status,
        ThreadStatus::Running | ThreadStatus::WaitingApproval
    )
}

/// A thread's own copy of the project's files, or that it had one.
#[derive(Clone)]
pub(super) struct Copied {
    id: ThreadId,
    place: ThreadWorkspace,
    running: bool,
    landed: bool,
}

impl Copied {
    pub fn of(thread: &loft_protocol::Thread) -> Option<Self> {
        let is_one = matches!(
            thread.workspace,
            // (Cleaned up with its branch, which can come back.)
            ThreadWorkspace::Worktree { .. } | ThreadWorkspace::Released { tip: Some(_), .. }
        );
        is_one.then(|| Self {
            id: thread.id.clone(),
            place: thread.workspace.clone(),
            running: is_running(thread),
            landed: thread.landed,
        })
    }
}

/// Merging it. It asks first.
pub(super) fn merge(
    store: &Entity<AppStore>,
    id: &ThreadId,
    base: &str,
    running: bool,
) -> PopupMenuItem {
    let (store, id) = (store.clone(), id.clone());
    PopupMenuItem::new(format!("Merge into {base}"))
        .icon(IconName::GitMerge)
        .disabled(running)
        .on_click(move |_, window, cx| bring_in::ask(id.clone(), &store, window, cx))
}

/// What agentloft does with a copy, for `ui.extras`.
pub(super) fn of_a_copy(
    menu: PopupMenu,
    copy: Option<&Copied>,
    store: &Entity<AppStore>,
    cx: &App,
) -> PopupMenu {
    let Some(copy) = copy else {
        return menu;
    };
    let to = |act: fn(&mut AppStore, ThreadId, &mut Context<AppStore>)| {
        let (store, id) = (store.clone(), copy.id.clone());
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            store.update(cx, |s, cx| act(s, id.clone(), cx))
        }
    };
    let ThreadWorkspace::Worktree { path, branch, base } = &copy.place else {
        return menu.separator().item(
            PopupMenuItem::new("Restore branch")
                .icon(IconName::GitBranch)
                .on_click(to(AppStore::restore_branch)),
        );
    };
    let (path, branch) = (PathBuf::from(path), branch.clone());
    menu.separator()
        .item(merge(store, &copy.id, base, copy.running))
        .item(
            PopupMenuItem::new("Create pull request")
                .icon(IconName::GitPullRequest)
                .disabled(copy.running)
                .on_click(to(AppStore::create_pull_request)),
        )
        // (That computer's folders aren't here to be shown.)
        .when(!store.read(cx).is_elsewhere(), |menu| {
            menu.item(
                PopupMenuItem::new("Reveal worktree in Finder")
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
            )
        })
        .item(
            PopupMenuItem::new("Copy branch name")
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(branch.clone()));
                }),
        )
        .when(copy.landed && !copy.running, |menu| {
            menu.item(
                PopupMenuItem::new("Clean up worktree")
                    .icon(IconName::Trash)
                    .on_click(to(AppStore::clean_up_worktree)),
            )
        })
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
    let mut agents = store.read(cx).available_harnesses();
    agents.retain(|(agent, _)| *agent != current.as_str());
    let (store, id) = (store.clone(), id.clone());
    menu.submenu("Hand to", window, cx, move |mut sub, _, _| {
        if agents.is_empty() {
            return sub.item(PopupMenuItem::new(NO_AGENT).disabled(true));
        }
        for &(agent, name) in &agents {
            let (store, id) = (store.clone(), id.clone());
            sub = sub.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                let agent = HarnessId(agent.into());
                store.update(cx, |s, cx| s.fork_thread(id.clone(), agent, None, cx));
            }));
        }
        sub
    })
}

const NO_AGENT: &str = "No agent is ready yet. Add one in Settings ▸ AI Agents.";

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
