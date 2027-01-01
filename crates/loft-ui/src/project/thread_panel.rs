// Changed for Aere Agents: new here.
//! A project's thread, open in the panel beside its coordinator's chat: its bar, and under it the chat as any other is drawn. The list is one
//! press away.

use super::naming::{NameField, Named};
use crate::buttons::{self, Tip as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent, ThreadState};
use crate::theme::Palette;
use crate::workspace::WorkspaceView;
use crate::workspace::thread_safety;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, px,
};
use loft_protocol::{ProjectId, ThreadId};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

/// The bar over the thread.
pub(crate) const BAR_HEIGHT: f32 = 52.;
/// Its name has at most so much room while another is typed.
const NAME_WIDTH: f32 = 420.;

/// Which thread each project's page has open in its panel.
#[derive(Default)]
pub(crate) struct Beside {
    open: HashMap<ProjectId, ThreadId>,
    /// The person's hands are on it, not on the coordinator's chat.
    is_active: bool,
    /// It was on the screen when the window was last drawn.
    pub(crate) is_drawn: Cell<bool>,
    /// The panel stood where the coordinator's chat has its place.
    covers_chat: Cell<bool>,
    /// The panel is as wide as the person dragged it.
    pub(crate) width: Option<f32>,
    /// Projects whose artifacts the person folded away.
    pub(crate) folded_shelves: HashSet<ProjectId>,
}

const ENDED: &str = "That thread has ended.";

impl AppStore {
    /// `thread` in the panel of its project's page, if that is the page that shows; else on a page of its own.
    pub(crate) fn open_beside(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        // (One on another machine has a page of its own.)
        if thread.is_there().is_some() {
            return self.select_thread(thread, cx);
        }
        let Some(found) = self.workspace.thread(&thread) else {
            let message = ENDED.to_owned();
            let error = false;
            return cx.emit(StoreEvent::Notify { message, error });
        };
        let project = found.project_id.clone();
        let has_place = self.project_shown() == Some(&project) && !found.is_coordinator();
        if !has_place || self.pane_at(&thread).is_some() {
            self.select_thread(thread, cx);
            return;
        }
        self.ensure_thread(&thread, cx);
        self.see(vec![thread.clone()], cx);
        self.beside.open.insert(project, thread);
        self.beside.is_active = true;
        cx.emit(StoreEvent::OpenedBeside);
        cx.notify();
    }

    /// What a line names was pressed: the chat, or why there is none. `elsewhere`: what one outside the project went by, which is the
    /// project's name for its coordinator, and "Site, Fix it" for a thread of it.
    pub(crate) fn open_named(
        &mut self,
        thread: Option<ThreadId>,
        elsewhere: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread) = thread.filter(|thread| self.known(thread).is_some()) {
            return self.open_beside(thread, cx);
        }
        let mut projects = self.workspace.projects.iter().map(|p| p.name.as_str());
        let of = |name: &str, project: &str| {
            (name.strip_prefix(project)).is_some_and(|rest| rest.starts_with(", "))
        };
        let message = match elsewhere {
            Some(name) if projects.clone().any(|project| project == name) => {
                format!("That chat has ended. Open \u{201c}{name}\u{201d} to see its new one.")
            }
            Some(name) if !projects.any(|project| of(name, project)) => {
                format!("\u{201c}{name}\u{201d} isn\u{2019}t there any more.")
            }
            _ => ENDED.to_owned(),
        };
        let error = false;
        cx.emit(StoreEvent::Notify { message, error });
    }

    /// The panel shows the list again.
    pub(crate) fn leave_beside(&mut self, cx: &mut Context<Self>) {
        let project = self.project_shown().cloned();
        if project.is_some_and(|project| self.beside.open.remove(&project).is_some()) {
            self.beside.is_active = false;
            self.beside.is_drawn.set(false);
            cx.notify();
        }
    }

    /// The thread open beside the coordinator's chat that shows.
    pub(crate) fn thread_beside(&self) -> Option<&ThreadId> {
        let id = self.beside.open.get(self.project_shown()?)?;
        let is_there = self.workspace.thread(id).is_some();
        // (A page of its own has the one message box it can have.)
        (is_there && self.pane_at(id).is_none()).then_some(id)
    }

    /// The panel lies over `thread`'s chat, or has its whole place.
    pub(crate) fn is_covered(&self, thread: &ThreadId) -> bool {
        self.beside.covers_chat.get()
            && self.selected.as_ref() == Some(thread)
            && self.project_shown().is_some()
    }

    /// The window is drawn with these on the screen. True: something is there again that wasn't.
    pub(crate) fn note_beside(&self, is_drawn: bool, covers_chat: bool) -> bool {
        let was_drawn = self.beside.is_drawn.replace(is_drawn);
        let did_cover = self.beside.covers_chat.replace(covers_chat);
        (is_drawn && !was_drawn) || (did_cover && !covers_chat)
    }

    /// Another chat has the window: whoever comes back to a page is in its coordinator's chat.
    pub(crate) fn beside_was_left(&mut self) {
        self.beside.is_active = false;
    }

    /// Whether the person sees what happens in `thread`.
    pub(crate) fn is_seen(&self, thread: &ThreadId) -> bool {
        self.selected.as_ref() == Some(thread) && !self.is_covered(thread)
            || self.beside.is_drawn.get() && self.thread_beside() == Some(thread)
    }

    pub(crate) fn has_folded_shelf(&self, project: &ProjectId) -> bool {
        self.beside.folded_shelves.contains(project)
    }

    pub(crate) fn fold_shelf(&mut self, project: ProjectId, is_folded: bool) {
        match is_folded {
            true => self.beside.folded_shelves.insert(project),
            false => self.beside.folded_shelves.remove(&project),
        };
    }

    /// Those of projects there are, to be kept for the next start.
    pub(crate) fn folded_shelves(&self) -> Vec<ProjectId> {
        let projects = self.workspace.projects.iter().map(|p| &p.id);
        let folded = projects.filter(|id| self.has_folded_shelf(id));
        folded.cloned().collect()
    }

    /// The person works in the thread beside, or in the chat again.
    pub(crate) fn set_beside_active(&mut self, is_active: bool, cx: &mut Context<Self>) {
        if self.beside.is_active != is_active {
            self.beside.is_active = is_active;
            cx.notify();
        }
    }

    /// The chat that keys and menus are for: the one open beside a project's coordinator while the person is in it, else the one selected.
    pub(crate) fn active_thread(&self) -> Option<&ThreadId> {
        let beside = self.thread_beside();
        let is_there = self.beside.is_active && self.beside.is_drawn.get();
        beside.filter(|_| is_there).or(self.selected.as_ref())
    }
}

/// A thread's own menu: the ways to open it, then what can be done with it anywhere.
pub(crate) fn menu(
    thread: &loft_protocol::Thread,
    store: &Entity<AppStore>,
    is_beside: bool,
    rename: impl Fn(ThreadId, &mut Window, &mut App) + Clone + 'static,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let rest = crate::workspace::thread_menu_items(thread, store, rename);
    let (store, id) = (store.clone(), thread.id.clone());
    let label = thread_label(thread);
    let conflicts = conflicts_of(thread, &store);
    move |mut menu, window, cx| {
        let item = |words: &str, open: fn(&mut AppStore, ThreadId, &mut Context<AppStore>)| {
            let (store, id) = (store.clone(), id.clone());
            PopupMenuItem::new(words.to_owned()).on_click(move |_, _, cx| {
                let id = id.clone();
                store.update(cx, |s, cx| open(s, id, cx));
            })
        };
        if !is_beside {
            menu = menu.item(item("Open", AppStore::open_beside));
        }
        menu = menu.item(item("Open in a Tab", AppStore::select_thread));
        if let Some((base, files)) = &conflicts {
            menu = menu.item(ask_fix_item(
                &label,
                id.clone(),
                &store,
                base.clone(),
                files.clone(),
            ));
        }
        rest(menu.separator(), window, cx)
    }
}

fn thread_label(thread: &loft_protocol::Thread) -> String {
    match thread.number() {
        Some(number) => format!("t{number}"),
        None => "the thread".to_owned(),
    }
}

fn conflicts_of(
    thread: &loft_protocol::Thread,
    store: &Entity<AppStore>,
) -> Option<(String, Vec<String>)> {
    let thread_safety::Check::Conflicts { base, files } =
        thread_safety::check_of(store, &thread.id)?
    else {
        return None;
    };
    thread_safety::fix_request_for(thread, &base, &files).map(|_| (base, files))
}

fn ask_fix_item(
    label: &str,
    thread_id: ThreadId,
    store: &Entity<AppStore>,
    base: String,
    files: Vec<String>,
) -> PopupMenuItem {
    let store = store.clone();
    PopupMenuItem::new(format!("Ask {label} to Fix Conflicts"))
        .icon(IconName::CircleAlert)
        .on_click(move |_, _, cx| {
            let (store, thread_id) = (store.clone(), thread_id.clone());
            let (base, files) = (base.clone(), files.clone());
            store.update(cx, |store, cx| {
                let Some(thread) = store.workspace.thread(&thread_id).cloned() else {
                    return;
                };
                if let Some(text) = thread_safety::fix_request_for(&thread, &base, &files) {
                    thread_safety::ask_to_fix(store, &thread_id, text, cx);
                }
            });
        })
}

/// The focused `a10` thread menu: live tasks, Pin, Copy ID, Rename, Show Its Folder, Resolve,
/// then the few lifecycle actions.
fn focused_menu(
    thread: &loft_protocol::Thread,
    store: &Entity<AppStore>,
    view: gpui_kit::WeakEntity<WorkspaceView>,
    rename: impl Fn(ThreadId, &mut Window, &mut App) + Clone + 'static,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    use gpui_kit::ClipboardItem;
    use loft_protocol::{ThreadStatus, ThreadWorkspace};

    let (store, id) = (store.clone(), thread.id.clone());
    let label = thread_label(thread);
    let conflicts = conflicts_of(thread, &store);
    move |mut menu, _window, cx| {
        let info = {
            let now = store.read(cx);
            let Some(thread) = now.workspace.thread(&id) else {
                return menu;
            };
            let tasks = now
                .threads
                .get(&id)
                .and_then(|state| state.read(cx).model.as_ref())
                .and_then(crate::project::tasks::Tasks::of);
            let is_done = thread.is_resolved() || thread.status == ThreadStatus::Archived;
            let has_work = match &thread.workspace {
                ThreadWorkspace::Worktree { .. } => thread.glance.has_work && !thread.landed,
                _ => false,
            };
            let running = matches!(
                thread.status,
                ThreadStatus::Running | ThreadStatus::WaitingApproval
            );
            let pinned = now.pinned_threads.contains(&id);
            let beside = now.thread_beside() == Some(&id);
            let elsewhere = now.is_elsewhere();
            let folder = std::path::PathBuf::from(&thread.cwd);
            let show_folder = !elsewhere && folder.is_dir();
            let delete = crate::workspace::deleting::title(thread);
            (
                tasks,
                is_done,
                has_work,
                running,
                pinned,
                beside,
                show_folder,
                folder,
                delete,
            )
        };
        let (tasks, is_done, has_work, running, pinned, beside, show_folder, folder, delete) = info;
        if let Some(tasks) = tasks {
            let (view, id) = (view.clone(), id.clone());
            let item = PopupMenuItem::new(format!("Tasks · {}/{}", tasks.done, tasks.total))
                .icon(IconName::ListChecks)
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    _ = view.update(cx, |view, cx| view.toggle_tasks(id, cx));
                });
            menu = menu.item(item).separator();
        }
        let (s, t) = (store.clone(), id.clone());
        menu = menu.item(
            PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" })
                .icon(if pinned {
                    IconName::PinOff
                } else {
                    IconName::Pin
                })
                .on_click(move |_, _, cx| {
                    s.update(cx, |s, cx| {
                        s.set_threads_pinned(std::slice::from_ref(&t), !pinned, cx)
                    });
                }),
        );
        let copied = id.clone();
        menu = menu.item(PopupMenuItem::new("Copy ID").icon(IconName::Hash).on_click(
            move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.0.clone()));
            },
        ));
        let (rename, i1) = (rename.clone(), id.clone());
        menu = menu.item(
            PopupMenuItem::new("Rename thread")
                .icon(IconName::SquarePen)
                .on_click(move |_, window, cx| {
                    let (rename, id) = (rename.clone(), i1.clone());
                    window.defer(cx, move |window, cx| rename(id, window, cx));
                }),
        );
        if show_folder {
            const SHOW_FOLDER: &str = if cfg!(target_os = "macos") {
                "Show Its Folder in Finder"
            } else {
                "Show Its Folder"
            };
            menu = menu.item(
                PopupMenuItem::new(SHOW_FOLDER)
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, cx| cx.reveal_path(&folder)),
            );
        }
        let (s, t) = (store.clone(), id.clone());
        menu = menu
            .item(
                PopupMenuItem::new(if is_done {
                    "Reopen thread"
                } else {
                    "Resolve thread"
                })
                .icon(IconName::CircleCheck)
                .on_click(move |_, _, cx| {
                    s.update(cx, |s, cx| s.set_done(t.clone(), !is_done, cx));
                }),
            )
            .separator();
        if has_work {
            let (s, t) = (store.clone(), id.clone());
            menu = menu.item(PopupMenuItem::new("Bring In…").disabled(running).on_click(
                move |_, window, cx| {
                    crate::workspace::bring_in::ask(t.clone(), &s, window, cx);
                },
            ));
            if let Some((base, files)) = &conflicts {
                menu = menu.item(ask_fix_item(
                    &label,
                    id.clone(),
                    &store,
                    base.clone(),
                    files.clone(),
                ));
            }
        }
        if beside {
            let s = store.clone();
            menu = menu.item(
                PopupMenuItem::new("Close Thread").on_click(move |_, _, cx| {
                    s.update(cx, |s, cx| s.leave_beside(cx));
                }),
            );
        }
        let (s, t) = (store.clone(), id.clone());
        menu = menu
            .separator()
            .item(PopupMenuItem::new(delete).on_click(move |_, _, cx| {
                crate::workspace::deleting::delete_threads(&s, vec![t.clone()], cx);
            }));
        menu
    }
}

/// What the workspace keeps of it.
#[derive(Default)]
pub(crate) struct ThreadPanel {
    renaming: Option<(ThreadId, String, Entity<NameField>, Subscription)>,
    /// The thread whose live tasks drawer is open beside it.
    pub(crate) tasks_open: Option<ThreadId>,
}

impl WorkspaceView {
    /// The thread whose chat stands in the panel now, over the list.
    pub(crate) fn beside(&self, cx: &App) -> Option<Entity<ThreadState>> {
        let store = self.store.read(cx);
        let id = store.thread_beside()?;
        let shows_threads = self.panel.read(cx).active_tab(cx) == Some(crate::panel::Tab::Threads);
        store.threads.get(id).filter(|_| shows_threads).cloned()
    }

    /// A thread was opened there: the panel comes out with it, and the keyboard goes to its message box.
    pub(crate) fn show_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(crate::panel::Tab::Threads, window, cx);
        self.type_beside(window, cx);
        // (After the keys have left it: it would send them to the coordinator.)
        self.panel
            .update(cx, |panel, cx| panel.close_new_thread(window, cx));
    }

    /// The person works in the thread beside now.
    pub(crate) fn type_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let thread = store.thread_beside().and_then(|id| store.threads.get(id));
        if let Some(thread) = thread.cloned()
            && !window.last_input_was_touch()
        {
            let composer = self.composer_for(&thread, window, cx);
            composer.update(cx, |c, cx| c.focus(window, cx));
            self.keys_moved(cx);
        }
        self.store.update(cx, |s, cx| s.set_beside_active(true, cx));
    }

    /// The keyboard went to a message box by itself: a Return that was meant for what had it before sends nothing there.
    pub(crate) fn keys_moved(&self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let just_came = self.store.read(cx).requests_just_came.clone();
        let mut just_came = just_came.borrow_mut();
        if just_came.is_typing(now) {
            just_came.keys_moved(now);
        }
    }

    /// The panel has the whole page, or stands beside the chat again. Nobody types into a chat that is out of sight.
    pub(crate) fn panel_was_maximized(
        &mut self,
        is_whole: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_whole && self.beside(cx).is_some() {
            self.type_beside(window, cx);
        }
        cx.notify();
    }

    /// What had the keyboard is gone from a project's page. Whether its chat has it now.
    pub(crate) fn chat_takes_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use gpui_kit::component::WindowExt as _;
        let store = self.store.read(cx);
        let is_there = store.project_shown().is_some() && !store.has_page();
        let is_seen = store.selected.as_ref().is_some_and(|id| store.is_seen(id));
        // (What lies over the page keeps them.)
        let is_under = window.has_active_dialog(cx);
        if !is_there || !is_seen || is_under || window.last_input_was_touch() {
            return false;
        }
        self.focus_chat(window, cx);
        true
    }

    /// A thread gets another name where it is read: over its chat, in the panel.
    pub(crate) fn rename_beside(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = id.clone();
        self.store.update(cx, |s, cx| s.open_beside(open, cx));
        // (Once it has come: its message box takes the keyboard.)
        cx.defer_in(window, move |this, window, cx| {
            if this.store.read(cx).thread_beside() == Some(&id) {
                this.start_rename_beside(id, window, cx);
            }
        });
    }

    /// Esc on a project's page, from what lies on top to what lies under it. False: there was nothing to leave.
    pub(crate) fn escapes_on_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let store = self.store.read(cx);
        // (A page like the inbox stands over it.)
        if store.project_shown().is_none() || store.has_page() {
            return false;
        }
        if self.stops_renaming_project(cx) || self.stops_renaming_beside(cx) {
            return true;
        }
        if !self.sides.is_out() {
            return false;
        }
        if self.panel.update(cx, |panel, cx| {
            panel.close_new_thread(window, cx) || panel.close_artifact(window, cx)
        }) {
            return true;
        }
        if let Some(thread) = self.beside(cx)
            && self.beside.tasks_open.as_ref() == Some(&thread.read(cx).id)
        {
            self.beside.tasks_open = None;
            cx.notify();
            return true;
        }
        if self.beside(cx).is_some() {
            self.leave_beside(window, cx);
            return true;
        }
        let is_whole = self.panel.read(cx).maximized;
        if is_whole {
            self.panel
                .update(cx, |panel, cx| panel.set_maximized(false, cx));
        }
        is_whole
    }

    /// The search over the project's threads, with the panel out and the list in it.
    pub(crate) fn search_threads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_beside(window, cx);
        self.open_tab(crate::panel::Tab::Threads, window, cx);
        let list = self
            .panel
            .update(cx, |panel, cx| panel.threads_list(window, cx));
        if let Some(list) = list {
            list.update(cx, |list, cx| list.focus_search(window, cx));
        }
    }

    /// Back to the list, with the panel beside the chat again. Whoever typed there types to the coordinator.
    pub(crate) fn leave_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.store.read(cx).thread_beside().cloned() else {
            return;
        };
        let had_keys = self.types_in(&id, window, cx);
        self.panel
            .update(cx, |panel, cx| panel.set_maximized(false, cx));
        self.beside.renaming = None;
        self.beside.tasks_open = None;
        self.store.update(cx, |s, cx| s.leave_beside(cx));
        if had_keys {
            self.focus_chat(window, cx);
        }
        cx.notify();
    }

    fn start_rename_beside(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.store.read(cx).workspace.thread(&id);
        let Some(title) = title.map(|t| t.title.clone()) else {
            return;
        };
        let field = cx.new(|cx| NameField::new(title.clone(), 15., window, cx));
        let watch = cx.subscribe(&field, |this, _, Named(name), cx| {
            if let Some((id, ..)) = this.beside.renaming.take()
                && let Some(name) = name.clone()
            {
                this.store.update(cx, |s, cx| s.rename_thread(id, name, cx));
            }
            cx.notify();
        });
        self.beside.renaming = Some((id, title, field, watch));
        cx.notify();
    }

    /// Esc while the thread's name is typed over: the name stays.
    pub(crate) fn stops_renaming_beside(&mut self, cx: &mut Context<Self>) -> bool {
        let field = self.beside.renaming.as_ref().map(|r| r.2.clone());
        field.is_some_and(|field| {
            field.update(cx, |field, cx| field.end(false, cx));
            true
        })
    }

    fn beside_bar(
        &mut self,
        thread: &loft_protocol::Thread,
        tasks: Option<&crate::project::tasks::Tasks>,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = thread.id.clone();
        // Another thread, or another name meanwhile: what was typed isn't for it.
        let same = |r: &(ThreadId, String, _, _)| r.0 == id && r.1 == thread.title;
        if !self.beside.renaming.as_ref().is_none_or(same) {
            self.beside.renaming = None;
        }
        let icon = |name: &'static str, icon: IconName| {
            let button = buttons::glyph(name);
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(move || name.into());
            button
                .size(px(28.))
                .p_0()
                .flex_none()
                .child(Icon::new(icon).size(px(16.)).text_color(p.foreground))
        };
        let back = icon("back-to-the-threads", IconName::ChevronLeft)
            .tip("Back to the threads (Esc)")
            .on_click(cx.listener(|this, _, window, cx| this.leave_beside(window, cx)));
        let view = cx.weak_entity();
        let rename = move |id, window: &mut Window, cx: &mut App| {
            _ = view.update(cx, |view, cx| view.start_rename_beside(id, window, cx));
        };
        let old_menu = menu(thread, &self.store, true, rename.clone());
        let focused = focused_menu(thread, &self.store, cx.weak_entity(), rename);
        let dropdown = move |popup: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            if crate::theme::extras(cx) {
                old_menu(popup, window, cx)
            } else {
                focused(popup, window, cx)
            }
        };
        let more = icon("thread-beside-menu", IconName::Ellipsis)
            .tip("Tasks, pin, copy ID, rename, resolve or delete")
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, dropdown);
        let title_id = id.clone();
        let name = match &self.beside.renaming {
            Some((.., field, _)) => div()
                .flex_1()
                .min_w_0()
                .max_w(px(NAME_WIDTH))
                .child(field.clone())
                .into_any_element(),
            None => {
                let tip = match thread.number() {
                    Some(number) => {
                        format!("t{number} · {}", super::thread_row::one_line(&thread.title))
                    }
                    None => super::thread_row::one_line(&thread.title),
                };
                let place = div().id("thread-beside-title");
                #[cfg(all(test, feature = "test-support"))]
                let place = place.debug_selector(|| "thread beside".into());
                place
                    .flex_initial()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .heads(super::thread_row::one_line(&thread.title), 1)
                    .child(super::thread_row::one_line(&thread.title))
                    .tooltip(super::thread_row::tip(tip))
                    .claims_press()
                    .on_click(
                        cx.listener(move |this, e: &gpui_kit::ClickEvent, window, cx| {
                            if e.click_count() == 2 {
                                this.start_rename_beside(title_id.clone(), window, cx);
                            }
                        }),
                    )
                    .into_any_element()
            }
        };
        div()
            .h(px(BAR_HEIGHT))
            .flex_none()
            .pl(px(12.))
            .pr(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(p.border)
            .child(back)
            .child(crate::brand::agent_logo(
                thread.harness.as_str(),
                px(18.),
                p,
            ))
            .child(name)
            .child(div().flex_1())
            .children(tasks.and_then(|tasks| self.tasks_pill(&id, tasks, p, cx)))
            .children(self.usage_ring(thread, p, window, cx))
            .child(more)
            .into_any_element()
    }

    /// The thread in the panel, from under the panel's tabs on.
    pub(crate) fn render_beside(
        &mut self,
        thread: Entity<ThreadState>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = thread.read(cx).id.clone();
        let tasks = thread
            .read(cx)
            .model
            .as_ref()
            .and_then(crate::project::tasks::Tasks::of);
        let shown = self.store.read(cx).workspace.thread(&id).cloned();
        let bar = shown.map(|thread| self.beside_bar(&thread, tasks.as_ref(), p, window, cx));
        let chat = self.render_thread_beside(thread, p, window, cx);
        let open_tasks = self.beside.tasks_open.as_ref() == Some(&id);
        let drawer = if open_tasks {
            tasks.as_ref().map(|tasks| self.tasks_drawer(tasks, p, cx))
        } else {
            None
        };
        let store = self.store.clone();
        let place = div().id(gpui_kit::SharedString::from(format!("beside-{}", id.0)));
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "chat beside".into());
        place
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background)
            // A press anywhere in it means it.
            .capture_any_mouse_down(move |_, _, cx| {
                store.update(cx, |s, cx| s.set_beside_active(true, cx));
            })
            .children(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(div().size_full().flex().flex_col().child(chat))
                    .children(drawer.map(|drawer| {
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .occlude()
                            .child(drawer)
                    })),
            )
            .into_any_element()
    }
}
