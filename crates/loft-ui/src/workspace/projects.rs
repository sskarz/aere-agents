// Changed for Aere Agents: new here.
//! What the window has for projects besides their pages: making one, its icon, those that were put away; and what the menu behind the + of a message
//! box asks for (`add_menu.rs`).

use super::add_menu::{AddEvent, AddMenu};
use super::*;
use crate::project::icon_picker::{self, Pick};
use crate::store::Step;
use gpui_kit::component::Selectable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::{
    Div, DragMoveEvent, ExternalPaths, InteractiveElement, Interactivity, Stateful,
    StyleRefinement, Styled,
};
use loft_protocol::{Doomed, Project, Thread, folder_name};
use std::cell::Cell;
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
    /// What is behind the + of the message boxes.
    add_menu: Option<Entity<AddMenu>>,
    /// "New Chat in Another Folder", asked for in this chat: the next new one opens its folders.
    opens_folder_menu: Option<ThreadId>,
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
            .says("Unarchive the project")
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

    /// What was open for another chat or project isn't any more, once the person is at this one.
    pub(super) fn goes_with(&mut self, thread: &Thread, has_begun: bool, cx: &mut Context<Self>) {
        if !self.rendering_focused {
            return;
        }
        let open = &mut self.projects;
        if let Some(menu) = &open.add_menu
            && menu.read(cx).chat().is_some_and(|of| *of != thread.id)
        {
            menu.update(cx, |menu, cx| menu.closes(cx));
        }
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

    /// What is behind the +, for whichever chat it is open.
    pub(super) fn add_menu(
        &mut self,
        thread: &ThreadId,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<AddMenu> {
        let menu = match &self.projects.add_menu {
            Some(menu) => menu.clone(),
            None => {
                let store = self.store.clone();
                let menu = cx.new(|cx| AddMenu::new(store, window, cx));
                let asked = cx.subscribe_in(&menu, window, Self::add_menu_asks);
                self._subs.push(asked);
                self.projects.add_menu.insert(menu).clone()
            }
        };
        let opens = &mut self.projects.opens_folder_menu;
        if self.rendering_focused && is_new && opens.take_if(|from| from != thread).is_some() {
            let (menu, id) = (menu.clone(), thread.clone());
            let has_room = self.room_for_files(thread) > 0;
            window.defer(cx, move |window, cx| {
                menu.update(cx, |menu, cx| menu.opens(id, has_room, true, window, cx));
            });
        }
        menu
    }

    fn add_menu_asks(
        &mut self,
        menu: &Entity<AddMenu>,
        event: &AddEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = menu.read(cx).chat().cloned() else {
            return;
        };
        cx.notify();
        // (Picked in the system's panel, a folder is seen in the menu.)
        if *event != AddEvent::Browse {
            menu.update(cx, |menu, cx| menu.closes(cx));
            if let Some(composer) = self.composers.get(&thread) {
                composer.update(cx, |composer, cx| composer.focus(window, cx));
            }
        }
        match event {
            AddEvent::Files => self.pick_files(thread, false, cx),
            AddEvent::Images => self.pick_files(thread, true, cx),
            AddEvent::Another => {
                self.projects.opens_folder_menu = Some(thread);
                self.store.update(cx, |store, cx| store.new_chat(None, cx));
            }
            AddEvent::Browse => {
                let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: true,
                    prompt: Some("Add".into()),
                });
                let store = self.store.clone();
                cx.spawn_in(window, async move |_, cx| {
                    let paths = crate::folder_picker::chosen(chosen, cx).await;
                    for path in paths.unwrap_or_default() {
                        let step = Step::Add(path.to_string_lossy().into_owned());
                        let thread = thread.clone();
                        store.update(cx, |s, cx| s.change_chat_folders(thread, step, cx));
                    }
                })
                .detach();
            }
            AddEvent::GetTools => gets_apples_tools(&self.store, cx),
            AddEvent::Close => {}
        }
    }
}

/// Opens Apple's own installer for its developer tools: git comes with them.
fn gets_apples_tools(store: &Entity<AppStore>, cx: &mut Context<WorkspaceView>) {
    let mut installer = std::process::Command::new("/usr/bin/xcode-select");
    installer
        .arg("--install")
        .stdin(std::process::Stdio::null());
    let asked = cx.background_executor().spawn(async move {
        let said = installer.output();
        // (That they are there already is fine too.)
        said.is_ok_and(|said| {
            said.status.success()
                || String::from_utf8_lossy(&said.stderr).contains("already installed")
        })
    });
    let store = store.downgrade();
    cx.spawn(async move |_, cx| {
        let opened = asked.await;
        let message = match opened {
            true => "Follow Apple's installer. When it's done, pick the folder again.",
            false => "Apple's installer couldn't be opened.",
        };
        let _ = store.update(cx, |_, cx| {
            cx.emit(crate::store::StoreEvent::Notify {
                message: message.into(),
                error: !opened,
            });
        });
    })
    .detach();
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
