// Changed for Aere Agents: new here.
//! What the window has for projects besides their pages: making one, its icon, those that were put away; and the line under the message box of a chat
//! outside projects, which says where it works.

use super::*;
use crate::folder_search::{FolderSearch, FolderSearchEvent};
use crate::project::icon_picker::{self, Pick};
use gpui_kit::component::Selectable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    Div, DragMoveEvent, ExternalPaths, InteractiveElement, Interactivity, Stateful,
    StyleRefinement, Styled,
};
use loft_protocol::{Doomed, Project, Request, Response, Thread, folder_name};
use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What the window keeps of it.
#[derive(Default)]
pub(super) struct Projects {
    /// Whose icon is being picked, under its page's name.
    picks_icon_of: Option<ProjectId>,
    /// The stamp picked there last. (The engine says so only later: a second pick goes by the first.)
    stamp_picked: Option<loft_protocol::Stamp>,
    /// That stood open: it goes with its page.
    has_shown_icons: Cell<bool>,
    search: Option<Entity<FolderSearch>>,
    /// Whose folder menu is open.
    folder_menu: Option<ThreadId>,
    /// "New Chat in Another Folder", asked for in this chat: the next new one opens its folder menu.
    opens_folder_menu: Option<ThreadId>,
    /// Whether these folders have saved versions, once the engine said so.
    is_git: HashMap<String, bool>,
    /// The folders it was asked about.
    asked: HashSet<String>,
    /// What is dragged over the sidebar.
    dragged: Option<Dragged>,
}

struct Dragged {
    paths: Vec<PathBuf>,
    /// What a drop makes of it, if it is a folder.
    drop: Option<FolderDrop>,
}

/// One folder dropped on the sidebar.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct FolderDrop {
    path: String,
    /// The project that works there already.
    known: Option<(ProjectId, String)>,
}

impl FolderDrop {
    fn title(&self) -> String {
        match &self.known {
            Some((_, project)) => format!("Drop to go to {project}"),
            None => "Drop to make a project".into(),
        }
    }

    fn note(&self) -> String {
        let name = folder_name(&self.path);
        match &self.known {
            Some((_, project)) => {
                format!("{name} is already the folder of the {project} project.")
            }
            None => {
                format!("A new project that works in {name}. Your tabs stay where they are.")
            }
        }
    }
}

/// An app and the like is a folder to the disk only.
fn is_package(path: &Path) -> bool {
    const PACKAGES: [&str; 8] = [
        "app",
        "bundle",
        "framework",
        "photoslibrary",
        "rtfd",
        "pages",
        "key",
        "numbers",
    ];
    let ending = path
        .extension()
        .map(|it| it.to_string_lossy().to_lowercase());
    cfg!(target_os = "macos") && ending.is_some_and(|it| PACKAGES.contains(&it.as_str()))
}

/// The one folder of this computer that these are, if they are that. (It asks the disk.)
pub(crate) fn one_folder(paths: &[PathBuf]) -> Option<String> {
    let [path] = paths else {
        return None;
    };
    if !path.is_dir() || is_package(path) {
        return None;
    }
    let path = loft_config::canonicalize(path).unwrap_or_else(|_| path.clone());
    Some(path.to_string_lossy().into_owned())
}

/// Something of ours that a menu opens from.
#[derive(IntoElement)]
struct Opens(Stateful<Div>);

impl Selectable for Opens {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl Styled for Opens {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl InteractiveElement for Opens {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl gpui_kit::RenderOnce for Opens {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.0
    }
}

impl DropdownMenu for Opens {}

/// Where a project works, in a few words: nothing for one without folders.
pub(crate) fn folders_of(project: &Project) -> String {
    match &project.folders[..] {
        [] => String::new(),
        [one] => tilde_path_str(&one.path),
        several => {
            let names: Vec<&str> = several.iter().map(|folder| folder.name()).collect();
            names.join(", ")
        }
    }
}

pub(crate) const SHOW_IN: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show Folder"
};

impl WorkspaceView {
    /// The New project sheet, with these folders in it. What was typed in the chat `from` goes along.
    pub(crate) fn new_project(
        &mut self,
        folders: Vec<String>,
        from: Option<ThreadId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.clone();
        // (The sheet reads the store, and this may come from the store's own window.)
        window.defer(cx, move |window, cx| {
            crate::project::sheet::new_project(&store, folders, from, window, cx);
        });
    }

    pub(crate) fn edit_project(
        &mut self,
        id: &ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.clone();
        let Some(project) = store.read(cx).project(id).cloned() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            crate::project::sheet::edit_project(&store, project, window, cx);
        });
    }

    /// "New Thread" while something of another machine is open: it isn't one in a project of this machine. `false`: nothing is.
    pub(super) fn begins_there(&mut self, cx: &mut Context<Self>) -> bool {
        use machines::What;
        let Some(place) = self.store.read(cx).other_machines.open().cloned() else {
            return false;
        };
        match place.what {
            What::Chat { .. } => {
                machines::new_chat(&self.store, &place.machine, cx);
                self.uncover(cx);
            }
            What::Project { .. } => self.store.update(cx, |s, cx| {
                s.fail(
                    "Its coordinator starts the threads there. Ask it in its chat.",
                    cx,
                )
            }),
        }
        true
    }

    /// What dropping this folder on the sidebar does.
    fn folder_drop(&self, path: String, cx: &App) -> FolderDrop {
        let store = self.store.read(cx);
        let works_in = |p: &&Project| p.folders.iter().any(|folder| folder.path == path);
        let mut open = store.workspace.projects.iter().filter(|p| !p.is_archived);
        let known = open.find(works_in).map(|p| (p.id.clone(), p.name.clone()));
        FolderDrop { path, known }
    }

    /// A folder dropped on the sidebar: if it has its project that opens, else the sheet for a new one with it.
    pub(crate) fn drop_folders(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects.dragged = None;
        cx.notify();
        if self.store.read(cx).is_elsewhere() {
            return;
        }
        let paths = paths.paths().to_vec();
        let look = cx.background_spawn(async move { one_folder(&paths) });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = look.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                let drop = this.folder_drop(path, cx);
                match drop.known {
                    Some((id, _)) => {
                        (this.store).update(cx, |store, cx| store.open_project(id, cx))
                    }
                    None => this.new_project(vec![drop.path], None, window, cx),
                }
            });
        })
        .detach();
    }

    /// Something is dragged from another program, over the sidebar or beside it.
    pub(super) fn drags_over(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.bounds.contains(&event.event.position) {
            if self.projects.dragged.take().is_some() {
                cx.notify();
            }
            return;
        }
        let paths = event.drag(cx).paths();
        if (self.projects.dragged.as_ref()).is_some_and(|dragged| dragged.paths == paths) {
            return;
        }
        // (Looked up once per drag: it asks the disk, which can take its time.)
        let paths = paths.to_vec();
        self.projects.dragged = Some(Dragged {
            paths: paths.clone(),
            drop: None,
        });
        cx.notify();
        if self.store.read(cx).is_elsewhere() {
            return;
        }
        let look = cx.background_spawn(async move { (one_folder(&paths), paths) });
        cx.spawn(async move |this, cx| {
            let (Some(path), paths) = look.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                let drop = this.folder_drop(path, cx);
                let dragged = this.projects.dragged.as_mut();
                if let Some(dragged) = dragged.filter(|dragged| dragged.paths == paths) {
                    dragged.drop = Some(drop);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Over the end of the sidebar's list while a folder is dragged there: what it would become.
    pub(super) fn drop_hint(&mut self, p: &Palette, cx: &App) -> Option<AnyElement> {
        if !cx.has_active_drag() {
            self.projects.dragged = None;
        }
        let drop = self.projects.dragged.as_ref()?.drop.as_ref()?;
        let hint = div();
        #[cfg(all(test, feature = "test-support"))]
        let hint = hint.debug_selector(|| "drop hint".into());
        let line = |size: f32| div().w_full().text_center().text_size(px(size));
        Some(
            hint.absolute()
                .left(px(4.))
                .right(px(4.))
                .bottom(px(8.))
                .h(px(92.))
                .child(
                    div()
                        .absolute()
                        .inset(px(2.))
                        .rounded(px(12.))
                        .bg(p.background)
                        .border_2()
                        .border_dashed()
                        .border_color(p.red),
                )
                .child(
                    v_flex()
                        .relative()
                        .size_full()
                        .pt(px(10.))
                        .px(px(12.))
                        .items_center()
                        .child(Icon::new(IconName::Folder).size(px(22.)).text_color(p.red))
                        .child(
                            line(13.)
                                .mt(px(6.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::BOLD)
                                .truncate()
                                .child(drop.title()),
                        )
                        .child(
                            line(11.5)
                                .mt(px(2.))
                                .line_height(px(15.))
                                .line_clamp(2)
                                .child(drop.note()),
                        ),
                )
                .into_any_element(),
        )
    }

    /// "Archived 2" under the projects: a menu that brings one back.
    pub(super) fn archived_row(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let away: Vec<(ProjectId, String)> = (self.store.read(cx).archived_projects().into_iter())
            .map(|project| (project.id.clone(), project.name.clone()))
            .collect();
        if away.is_empty() {
            return None;
        }
        let line = p.muted_foreground;
        let lid = div().h(px(4.)).border_b(px(1.2)).border_color(line);
        let picture = (div().w(px(14.)).h(px(12.)).rounded(px(3.)))
            .border(px(1.2))
            .border_color(line)
            .child(lid);
        let row = side_rows::SideRow {
            detail: Some(away.len().to_string().into()),
            is_faded: true,
            // (So it says nothing under the pointer: that stood over its own menu.)
            instead: Some("Archived".into_any_element()),
            ..side_rows::SideRow::new("archived-projects", picture, "Archived")
        };
        let row = side_rows::side_row(row, p);
        let store = self.store.clone();
        let menu = Opens(row).dropdown_menu(move |mut menu, _, _| {
            for (project, name) in &away {
                let (at, id) = (store.clone(), project.clone());
                let back = PopupMenuItem::new(format!("Bring back {name}"));
                menu = menu.item(back.on_click(move |_, _, cx| {
                    at.update(cx, |s, cx| s.bring_back_project(id.clone(), true, cx));
                }));
                let (store, id) = (store.clone(), project.clone());
                let delete = PopupMenuItem::new(format!("Delete {name}…"));
                menu = menu.item(delete.on_click(move |_, _, cx| {
                    let project_id = id.clone();
                    super::deleting::delete(&store, vec![Doomed::Project { project_id }], cx)
                }));
            }
            menu
        });
        let row = div().w_full().child(menu);
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(|| "archived projects".into());
        Some(row.into_any_element())
    }

    /// Under the header of a project that was put away: it can be read, and brought back.
    pub(super) fn archived_strip(
        &self,
        thread: &ThreadId,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let store = self.store.read(cx);
        if !store.is_put_away(thread) {
            return None;
        }
        let id = store.workspace.thread(thread)?.project_id.clone();
        let store = self.store.clone();
        let (red, faint) = (p.red, p.border);
        let back = div()
            .id("bring-project-back")
            .text_color(p.foreground)
            .cursor_pointer()
            .hover(move |d| d.text_color(red))
            .child("Unarchive")
            .claims_press()
            .on_click(move |_, _, cx| {
                store.update(cx, |s, cx| s.bring_back_project(id.clone(), false, cx));
            });
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "unarchive".into());
        Some(
            h_flex()
                .flex_none()
                .h(px(34.))
                .w_full()
                .gap(px(4.))
                .items_center()
                .justify_center()
                .bg(gpui_kit::checkerboard(faint, 3.))
                .border_b_1()
                .border_color(faint)
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted_foreground)
                .child("Archived ·")
                .child(back)
                .into_any_element(),
        )
    }

    /// "Change Icon…": the project's page, with what its icon is picked from under its name.
    pub(crate) fn change_icon(&mut self, id: ProjectId, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.open_project(id.clone(), cx));
        self.projects.picks_icon_of = Some(id);
        self.projects.stamp_picked = None;
        self.projects.has_shown_icons.set(false);
        cx.notify();
    }

    /// The project's icon over its page, with that.
    pub(crate) fn page_icon(
        &self,
        project: &Project,
        size: f32,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let icon = crate::project_icon::badge(project, size, p);
        let is_picking = self.projects.picks_icon_of.as_ref() == Some(&project.id);
        if is_picking {
            self.projects.has_shown_icons.set(true);
        }
        let picked = self.projects.stamp_picked.filter(|_| is_picking);
        let stamp = picked.unwrap_or(project.stamp);
        let has_picture = project.icon.is_some() && picked.is_none();
        let (view, id) = (cx.entity().downgrade(), project.id.clone());
        let pick: Pick = Rc::new(move |icon, _, cx| {
            let id = id.clone();
            _ = view.update(cx, |this, cx| {
                match &icon {
                    loft_protocol::NewIcon::Picture { .. } => this.projects.picks_icon_of = None,
                    loft_protocol::NewIcon::Stamp { stamp } => {
                        this.projects.stamp_picked = Some(*stamp);
                    }
                }
                (this.store).update(cx, |store, cx| store.change_project_icon(id, icon, cx));
                cx.notify();
            });
        });
        Popover::new("page-icon-popover")
            .anchor(gpui_kit::Anchor::TopLeft)
            .p_0()
            .open(is_picking)
            // (Only "Change Icon…" opens it.)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                if !open {
                    this.projects.picks_icon_of = None;
                }
                cx.notify();
            }))
            .trigger(Opens(div().id("page-icon").child(icon)))
            .content(move |_, _, cx| {
                icon_picker::picker(stamp, has_picture, pick.clone(), &Palette::of(cx))
            })
            .into_any_element()
    }

    /// Where a chat outside projects works, under its message box. One that has begun without a folder has no such line.
    pub(super) fn folder_line(
        &mut self,
        thread: &Thread,
        has_begun: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.goes_with(thread, has_begun);
        if !(self.store.read(cx).workspace.projects.iter())
            .any(|project| project.id == thread.project_id && self.store.read(cx).is_chats(project))
        {
            return None;
        }
        let line = h_flex().h(px(22.)).mt(px(6.)).gap(px(16.)).items_center();
        if has_begun {
            let folder = thread.folder.clone()?;
            return Some(
                line.child(self.begun_in(thread, folder, p, cx))
                    .into_any_element(),
            );
        }
        let folder = thread.folder.clone();
        let mode = folder.as_ref().and_then(|folder| {
            let has_versions = thread.workspace.is_apart() || self.has_versions(folder, cx)?;
            has_versions.then(|| self.folder_mode(thread, folder, p))
        });
        let picker = self.folder_menu(thread, p, window, cx);
        Some(line.child(picker).children(mode).into_any_element())
    }

    /// What was open for another chat or project isn't any more, once the person is at this one.
    fn goes_with(&mut self, thread: &Thread, has_begun: bool) {
        if !self.rendering_focused {
            return;
        }
        let open = &mut self.projects;
        open.folder_menu.take_if(|of| *of != thread.id || has_begun);
        (open.opens_folder_menu).take_if(|from| *from != thread.id && has_begun);
        if open.has_shown_icons.get() {
            (open.picks_icon_of).take_if(|project| *project != thread.project_id);
        }
    }

    /// What was asked for didn't work: nothing opens later because of it.
    pub(super) fn opens_nothing_more(&mut self) {
        self.projects.opens_folder_menu = None;
        self.projects.stamp_picked = None;
        if !self.projects.has_shown_icons.get() {
            self.projects.picks_icon_of = None;
        }
    }

    /// Whether the folder can be worked on in a copy, as far as it is known. It is asked once, and again after the connection was lost or when the
    /// folder's menu opens: never with every picture drawn, also when the answer is an error.
    fn has_versions(&mut self, folder: &str, cx: &mut Context<Self>) -> Option<bool> {
        if matches!(self.store.read(cx).conn, ConnState::Disconnected(_)) {
            self.projects.asked.clear();
        } else if self.projects.asked.insert(folder.to_owned()) {
            let path = folder.to_owned();
            let look = Request::LookAtFolder { path: path.clone() };
            let store = self.store.clone();
            crate::store::request_in(&store, look, cx, move |this: &mut Self, answer, cx| {
                if let Ok(Response::Folders { folders }) = answer {
                    let is_git = folders.first().is_some_and(|folder| folder.is_git);
                    this.projects.is_git.insert(path, is_git);
                    cx.notify();
                }
            });
        }
        self.projects.is_git.get(folder).copied()
    }

    fn begun_in(
        &self,
        thread: &Thread,
        folder: String,
        p: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = folder_name(&folder).to_owned();
        let detail = match &thread.workspace {
            ThreadWorkspace::Worktree { branch, .. } => format!("{name} · own copy · {branch}"),
            _ if thread.workspace.is_apart() => format!("{name} · own copy"),
            _ => format!("{name} · in this folder"),
        };
        let title = match thread.workspace.is_apart() {
            true => format!("{name} · own copy"),
            false => name,
        };
        let is_here = !self.store.read(cx).is_elsewhere();
        let cwd = std::path::PathBuf::from(&thread.cwd);
        let view = cx.entity().downgrade();
        let from = thread.id.clone();
        line_button("chat-folder", Some(IconName::Folder), title, true, p)
            .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            .map(Opens)
            .dropdown_menu_with_anchor(gpui_kit::Anchor::BottomLeft, move |mut menu, _, _| {
                if is_here {
                    let cwd = cwd.clone();
                    let show = PopupMenuItem::new(SHOW_IN);
                    menu = menu.item(show.on_click(move |_, _, cx| cx.open_with_system(&cwd)));
                }
                let (view, from) = (view.clone(), from.clone());
                let another = PopupMenuItem::new("New Chat in Another Folder");
                menu.item(another.on_click(move |_, _, cx| {
                    _ = view.update(cx, |this, cx| {
                        this.projects.opens_folder_menu = Some(from.clone());
                        this.store.update(cx, |store, cx| store.new_chat(None, cx));
                    });
                }))
            })
    }

    fn folder_mode(&self, thread: &Thread, folder: &str, p: &Palette) -> impl IntoElement + use<> {
        let own_copy = thread.workspace.is_apart();
        let title = if own_copy { "Own copy" } else { "Your files" };
        let (store, id, folder) = (self.store.clone(), thread.id.clone(), folder.to_owned());
        Opens(line_button("chat-folder-mode", None, title.into(), true, p)).dropdown_menu(
            move |mut menu, _, _| {
                for (title, detail, copies) in [
                    ("Own copy", "You merge it", true),
                    ("Your files", "Changes them", false),
                ] {
                    let (store, id, folder) = (store.clone(), id.clone(), folder.clone());
                    let item = PopupMenuItem::element(move |_, cx| {
                        let quiet = Palette::of(cx).muted_foreground;
                        h_flex()
                            .gap(px(10.))
                            .child(title)
                            .child(div().text_xs().text_color(quiet).child(detail))
                    });
                    let item = item.checked(own_copy == copies);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        let (id, folder) = (id.clone(), Some(folder.clone()));
                        store.update(cx, |s, cx| s.set_chat_folder(id, folder, Some(copies), cx));
                    }));
                }
                menu
            },
        )
    }

    fn folder_menu(
        &mut self,
        thread: &Thread,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let search = match &self.projects.search {
            Some(search) => search.clone(),
            None => {
                let store = self.store.clone();
                let search = cx.new(|cx| FolderSearch::new(store, window, cx));
                let picked = cx.subscribe_in(&search, window, Self::folder_picked);
                self._subs.push(picked);
                self.projects.search.insert(search).clone()
            }
        };
        let (id, now) = (thread.id.clone(), thread.folder.clone());
        if self.rendering_focused && self.projects.opens_folder_menu.take().is_some() {
            self.projects.folder_menu = Some(id.clone());
            let (search, now) = (search.clone(), now.clone());
            window.defer(cx, move |window, cx| {
                search.update(cx, |search, cx| search.opens(now, window, cx));
            });
        }
        let is_open =
            self.rendering_focused && self.projects.folder_menu.as_ref() == Some(&thread.id);
        if is_open {
            search.update(cx, |search, cx| search.works_in(now.clone(), cx));
        }
        let title = match &now {
            Some(folder) => folder_name(folder).to_owned(),
            None => "Add folder".to_owned(),
        };
        let button = line_button(
            "chat-folder",
            Some(IconName::Folder),
            title,
            now.is_some(),
            p,
        );
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "chat folder".into());
        // (Not over the list it opens.)
        let hint = now.as_deref().filter(|_| !is_open).map(tilde_path_str);
        let button = button.when_some(hint, |d, hint| {
            d.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
        });
        let focus = gpui_kit::Focusable::focus_handle(&search, cx);
        let content = search.clone();
        Popover::new("chat-folder-menu")
            .anchor(gpui_kit::Anchor::TopLeft)
            .p_0()
            .open(is_open)
            .track_focus(&focus)
            .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                this.projects.folder_menu = open.then(|| id.clone());
                if *open {
                    this.projects.asked.clear();
                    search.update(cx, |search, cx| search.opens(now.clone(), window, cx));
                }
                cx.notify();
            }))
            .trigger(Opens(button))
            .content(move |_, _, _| content.clone())
    }

    fn folder_picked(
        &mut self,
        _: &Entity<FolderSearch>,
        event: &FolderSearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.projects.folder_menu.take() else {
            return;
        };
        cx.notify();
        if let Some(composer) = self.composers.get(&thread) {
            composer.update(cx, |composer, cx| composer.focus(window, cx));
        }
        let store = self.store.clone();
        match event {
            FolderSearchEvent::Pick(folder) => {
                let folder = folder.clone();
                store.update(cx, |s, cx| s.set_chat_folder(thread, folder, None, cx));
            }
            FolderSearchEvent::Browse => {
                let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Work Here".into()),
                });
                cx.spawn_in(window, async move |_, cx| {
                    let paths = crate::folder_picker::chosen(chosen, cx).await;
                    if let Some(path) = paths.unwrap_or_default().into_iter().next() {
                        let folder = Some(path.to_string_lossy().into_owned());
                        store.update(cx, |s, cx| s.set_chat_folder(thread, folder, None, cx));
                    }
                })
                .detach();
            }
            FolderSearchEvent::Close => {}
        }
    }
}

/// Words in the line under the message box that open a menu.
fn line_button(
    id: &'static str,
    icon: Option<IconName>,
    title: String,
    is_inked: bool,
    p: &Palette,
) -> Stateful<Div> {
    let red = p.red;
    let color = if is_inked {
        p.foreground
    } else {
        p.muted_foreground
    };
    h_flex()
        .id(id)
        .h(px(22.))
        .min_w_0()
        .gap(px(5.))
        .items_center()
        .text_size(px(12.5))
        .text_color(color)
        .cursor_pointer()
        .hover(move |d| d.text_color(red))
        .children(icon.map(|icon| Icon::new(icon).size(px(14.))))
        .child(div().max_w(px(260.)).truncate().child(title))
        .child(Icon::new(IconName::ChevronDown).size(px(10.)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn where_a_project_works_is_said_in_a_few_words() {
        let project = |folders: &[&str]| -> Project {
            let folders: Vec<_> = folders.iter().map(|path| json!({"path": path})).collect();
            let project = json!({"id": "p", "name": "Trip", "root_path": "/made/by/aere", "created_at_ms": 0, "folders": folders});
            serde_json::from_value(project).unwrap()
        };
        assert_eq!(folders_of(&project(&[])), "");
        assert_eq!(folders_of(&project(&["/code/site"])), "/code/site");
        assert_eq!(
            folders_of(&project(&["/code/site", "/code/app/"])),
            "site, app"
        );
    }

    #[test]
    fn a_drop_says_what_it_would_do() {
        let mut drop = FolderDrop {
            path: "/code/site".into(),
            known: None,
        };
        assert_eq!(drop.title(), "Drop to make a project");
        assert_eq!(
            drop.note(),
            "A new project that works in site. Your tabs stay where they are."
        );
        drop.known = Some((ProjectId("g".into()), "Garden".into()));
        assert_eq!(drop.title(), "Drop to go to Garden");
        assert_eq!(
            drop.note(),
            "site is already the folder of the Garden project."
        );
    }
}
