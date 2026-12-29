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
    Div, ExternalPaths, InteractiveElement, Interactivity, Stateful, StyleRefinement, Styled,
};
use loft_protocol::{Project, Request, Response, Thread, folder_name};
use std::rc::Rc;

/// What the window keeps of it.
#[derive(Default)]
pub(super) struct Projects {
    /// Whose icon is being picked, under its page's name.
    picks_icon_of: Option<ProjectId>,
    search: Option<Entity<FolderSearch>>,
    /// Whose folder menu is open.
    folder_menu: Option<ThreadId>,
    /// "New Chat in Another Folder": the next new chat opens its folder menu.
    opens_folder_menu: bool,
    /// Whether these folders have saved versions; unknown while they are looked at.
    is_git: HashMap<String, Option<bool>>,
}

/// Something of ours that a menu opens from.
#[derive(IntoElement)]
pub(crate) struct Opens(Stateful<Div>);

impl Opens {
    pub(crate) fn new(it: Stateful<Div>) -> Self {
        Self(it)
    }
}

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

const SHOW_IN: &str = if cfg!(target_os = "macos") {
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

    pub(super) fn edit_project(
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

    /// Folders dropped on the sidebar: the one that already has its project opens it, else the sheet for a new one with them.
    pub(crate) fn drop_folders(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).is_elsewhere() {
            return;
        }
        let folders = paths.paths().iter().filter(|path| path.is_dir());
        let folders: Vec<String> = folders
            .map(|path| loft_config::canonicalize(path).unwrap_or_else(|_| path.clone()))
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let known = match &folders[..] {
            [] => return,
            [one] => {
                let projects = &self.store.read(cx).workspace.projects;
                let works_in = |p: &&Project| p.folders.iter().any(|folder| folder.path == *one);
                let mut open = projects.iter().filter(|p| !p.is_archived);
                open.find(works_in).map(|p| (p.id.clone(), p.name.clone()))
            }
            _ => None,
        };
        let Some((id, name)) = known else {
            return self.new_project(folders, None, window, cx);
        };
        let words = format!("{name} already works in {}.", folder_name(&folders[0]));
        self.store.update(cx, |store, cx| {
            store.open_project(id, cx);
            store.tell(words, cx);
        });
    }

    /// Over the sidebar while folders are dragged there.
    pub(super) fn drop_hint(&self, p: &Palette) -> impl IntoElement + use<> {
        div()
            .absolute()
            .left(px(12.))
            .right(px(12.))
            .bottom(px(12.))
            .h(px(64.))
            .invisible()
            .group_drag_over::<ExternalPaths>("sidebar", |d| d.visible())
            .child(ink::sheet(p.red, p))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .child("Drop to make a project"),
            )
    }

    /// "Archived · 2" under the projects: a menu that brings one back.
    pub(super) fn archived_row(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let away: Vec<(ProjectId, String)> = (self.store.read(cx).archived_projects().into_iter())
            .map(|project| (project.id.clone(), project.name.clone()))
            .collect();
        if away.is_empty() {
            return None;
        }
        let title = format!("Archived · {}", away.len());
        let row = side_rows::more_row("archived-projects", title, false, 0, 0., p);
        let store = self.store.clone();
        let menu = Opens(row).dropdown_menu(move |mut menu, _, _| {
            for (id, name) in &away {
                let (store, id) = (store.clone(), id.clone());
                let back = PopupMenuItem::new(format!("Bring back {name}"));
                menu = menu.item(back.on_click(move |_, _, cx| {
                    store.update(cx, |s, cx| s.bring_back_project(id.clone(), true, cx));
                }));
            }
            menu = menu.separator();
            for (id, name) in &away {
                let (store, id, of) = (store.clone(), id.clone(), name.clone());
                let delete = PopupMenuItem::new(format!("Delete {name}…"));
                menu = menu.item(delete.on_click(move |_, window, cx| {
                    confirm_remove_project(store.clone(), id.clone(), of.clone(), window, cx)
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
        let red = p.red;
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
                .bg(p.muted)
                .border_b_1()
                .border_color(p.border)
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
        cx.notify();
    }

    /// The project's icon over its page, with that.
    pub(super) fn page_icon(
        &self,
        project: &Project,
        size: f32,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let icon = crate::project_icon::badge(project, size, p);
        if self.projects.picks_icon_of.as_ref() != Some(&project.id) {
            return icon;
        }
        let (stamp, has_picture) = (project.stamp, project.icon.is_some());
        let (view, id) = (cx.entity().downgrade(), project.id.clone());
        let pick: Pick = Rc::new(move |icon, _, cx| {
            let id = id.clone();
            _ = view.update(cx, |this, cx| {
                if matches!(icon, loft_protocol::NewIcon::Picture { .. }) {
                    this.projects.picks_icon_of = None;
                }
                (this.store).update(cx, |store, cx| store.change_project_icon(id, icon, cx));
                cx.notify();
            });
        });
        Popover::new("page-icon-popover")
            .anchor(gpui_kit::Anchor::TopLeft)
            .p_0()
            .open(true)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                if !open {
                    this.projects.picks_icon_of = None;
                    cx.notify();
                }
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

    /// Whether the folder can be worked on in a copy: asked once.
    fn has_versions(&mut self, folder: &str, cx: &mut Context<Self>) -> Option<bool> {
        if let Some(known) = self.projects.is_git.get(folder) {
            return *known;
        }
        let path = folder.to_owned();
        self.projects.is_git.insert(path.clone(), None);
        let look = Request::LookAtFolder { path: path.clone() };
        let store = self.store.clone();
        crate::store::request_in(&store, look, cx, move |this: &mut Self, answer, cx| {
            match answer {
                Ok(Response::Folders { folders }) => {
                    let is_git = folders.first().is_some_and(|folder| folder.is_git);
                    this.projects.is_git.insert(path, Some(is_git));
                }
                _ => drop(this.projects.is_git.remove(&path)),
            }
            cx.notify();
        });
        None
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
            _ => tilde_path_str(&folder),
        };
        let is_here = !self.store.read(cx).is_elsewhere();
        let cwd = std::path::PathBuf::from(&thread.cwd);
        let view = cx.entity().downgrade();
        line_button("chat-folder", Some(IconName::Folder), name, true, p)
            .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            .map(Opens)
            .dropdown_menu(move |mut menu, _, _| {
                if is_here {
                    let cwd = cwd.clone();
                    let show = PopupMenuItem::new(SHOW_IN);
                    menu = menu.item(show.on_click(move |_, _, cx| cx.open_with_system(&cwd)));
                }
                let view = view.clone();
                let another = PopupMenuItem::new("New Chat in Another Folder");
                menu.item(another.on_click(move |_, _, cx| {
                    _ = view.update(cx, |this, cx| {
                        this.projects.opens_folder_menu = true;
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
        if self.rendering_focused && std::mem::take(&mut self.projects.opens_folder_menu) {
            self.projects.folder_menu = Some(id.clone());
            let (search, now) = (search.clone(), now.clone());
            window.defer(cx, move |window, cx| {
                search.update(cx, |search, cx| search.opens(now, window, cx));
            });
        }
        let is_open = self.projects.folder_menu.as_ref() == Some(&thread.id);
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
        let hint = now.as_deref().map(tilde_path_str);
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
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(Some(paths))) = chosen.await
                        && let Some(path) = paths.into_iter().next()
                    {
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
}
