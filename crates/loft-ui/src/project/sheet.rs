// Changed for Aere Agents: new here.
//! The New project sheet: a name is all a project needs. Beside it its icon, and under it the folders its agents work in, if it has any. The same sheet
//! changes a project's folders.

use super::icon_picker::{self, Pick};
use crate::buttons::{self, Tip as _};
use crate::folder_search::{FolderSearch, FolderSearchEvent};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use crate::workspace::machines::{Elsewhere, PickedThere, where_tiles};
use crate::{ink, project_icon};
use aere_ink::Corners;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable as _, FontWeight, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    FoundFolder, MAX_PROJECT_FOLDERS, NewIcon, PickedFolder, Project, Request, Response, Stamp,
    ThreadId, WorkFolder, folder_name,
};
use std::rc::Rc;

const WIDTH: f32 = 480.;
const PAD: f32 = 24.;

/// What the sheet is for.
enum For {
    /// A new project. What was typed in this chat goes along to it.
    New(Option<ThreadId>),
    /// Changing this one, as it was when the sheet opened.
    Edit(Box<Project>),
}

struct Done;

pub(crate) struct ProjectSheet {
    store: Entity<AppStore>,
    what: For,
    name: Entity<InputState>,
    stamp: Stamp,
    /// A picture picked here.
    picture: Option<NewIcon>,
    has_new_icon: bool,
    folders: Vec<WorkFolder>,
    /// The folders just added that are still looked at, as they were added: what they are decides how they are worked in.
    looking: Vec<String>,
    /// Takes the keys for the folders; the one they are for has a mark.
    keys: FocusHandle,
    marked: usize,
    is_making: bool,
    problem: Option<SharedString>,
    picks_icon: bool,
    /// On another computer a folder is found by its name.
    search: Option<Entity<FolderSearch>>,
    /// It is made on another machine.
    elsewhere: Option<(Entity<Elsewhere>, Subscription)>,
    /// How often another place was picked: what belongs to it fades in.
    switched: usize,
    /// The name is that of the folder there that was picked: another folder brings its own.
    name_of_folder: Option<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<Done> for ProjectSheet {}

/// The sheet for a new project that works in `folders`. What was typed in the chat `from` goes along.
pub(crate) fn new_project(
    store: &Entity<AppStore>,
    folders: Vec<String>,
    from: Option<ThreadId>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ProjectSheet> {
    open(store, For::New(from), folders, window, cx)
}

/// The sheet for a new project on this machine of the person's, or on this one.
pub(crate) fn new_project_on(
    store: &Entity<AppStore>,
    machine: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = new_project(store, vec![], None, window, cx);
    if machine.is_some() {
        sheet.update(cx, |sheet, cx| {
            sheet.go_to(machine, window, cx);
            sheet.switched = 0;
        });
    }
}

/// The sheet with a project's name, icon and folders.
pub(crate) fn edit_project(
    store: &Entity<AppStore>,
    project: Project,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ProjectSheet> {
    open(store, For::Edit(Box::new(project)), vec![], window, cx)
}

fn open(
    store: &Entity<AppStore>,
    what: For,
    folders: Vec<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ProjectSheet> {
    let store = store.clone();
    let sheet = cx.new(|cx| ProjectSheet::new(store, what, folders, window, cx));
    let closes = |_, _: &Done, window: &mut Window, cx: &mut App| window.close_dialog(cx);
    window.subscribe(&sheet, cx, closes).detach();
    let content = sheet.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let entered = content.clone();
        dialog
            .centered()
            .w(crate::theme::dialog_width(window, WIDTH))
            .p_0()
            .close_button(false)
            // What was typed isn't lost to a click beside it.
            .overlay_closable(false)
            // Return makes it wherever it is pressed, if there is enough to make it.
            .on_ok(move |_, window, cx| {
                let entered = entered.clone();
                window.defer(cx, move |window, cx| {
                    entered.update(cx, |sheet, cx| {
                        // (In the search for a folder it picks the folder.)
                        let search = sheet.search.as_ref().map(|it| it.focus_handle(cx));
                        if !search.is_some_and(|it| it.contains_focused(window, cx)) {
                            sheet.create(cx);
                        }
                    });
                });
                false
            })
            .child(content.clone())
    });
    (sheet.read(cx).name.clone()).update(cx, |name, cx| name.focus(window, cx));
    sheet
}

/// Which star a new project gets: another each time, so that two don't look alike.
fn some_star() -> Stamp {
    let now = web_time::SystemTime::now();
    let since = now.duration_since(web_time::UNIX_EPOCH);
    Stamp::star(since.map_or(0, |it| it.subsec_micros() as usize))
}

impl ProjectSheet {
    fn new(
        store: Entity<AppStore>,
        what: For,
        folders: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (name, stamp, there) = match &what {
            For::New(_) => (String::new(), some_star(), vec![]),
            For::Edit(project) => (project.name.clone(), project.stamp, project.folders.clone()),
        };
        let name = cx.new(|cx| {
            let field = InputState::new(window, cx).placeholder("Project name");
            field.default_value(name)
        });
        let typed = cx.subscribe_in(&name, window, |this, _, event, _, cx| match event {
            InputEvent::PressEnter { .. } => this.create(cx),
            InputEvent::Change => {
                this.problem = None;
                cx.notify();
            }
            _ => {}
        });
        let mut subs = vec![typed];
        if matches!(what, For::New(_)) {
            subs.push(cx.observe(&store, |this, _, cx| {
                // The machine that was picked may be taken off the list meanwhile.
                if (this.elsewhere.as_ref()).is_some_and(|(there, _)| there.read(cx).is_gone(cx)) {
                    this.is_making = false;
                    (this.elsewhere, this.problem) = (None, None);
                }
                cx.notify();
            }));
        }
        let mut this = Self {
            store,
            what,
            name,
            stamp,
            picture: None,
            has_new_icon: false,
            folders: there.clone(),
            looking: vec![],
            keys: cx.focus_handle(),
            marked: 0,
            is_making: false,
            problem: None,
            picks_icon: false,
            search: None,
            elsewhere: None,
            switched: 0,
            name_of_folder: None,
            _subs: subs,
        };
        if this.store.read(cx).is_elsewhere() {
            this.searches(window, cx);
        }
        for path in folders {
            this.add_folder(path, window, cx);
        }
        for folder in there {
            this.looks_again(folder.path, cx);
        }
        this
    }

    fn typed_name(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    /// A name takes a letter. (And what a folder is has to be known, or its threads would work in it together.)
    fn can_create(&self, cx: &App) -> bool {
        let has_letter = self.typed_name(cx).chars().any(char::is_alphabetic);
        let may_be_there = match &self.elsewhere {
            Some((there, _)) => there.read(cx).may_make(cx),
            None => self.looking.is_empty(),
        };
        has_letter && may_be_there && !self.is_making
    }

    /// Where it is made: `None` is here.
    fn go_to(&mut self, machine: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.elsewhere.as_ref();
        if self.is_making || at.map(|(at, _)| at.read(cx).machine()) == machine.as_deref() {
            return;
        }
        self.problem = None;
        self.switched += 1;
        self.elsewhere = machine.map(|machine| {
            let store = self.store.clone();
            let there = cx.new(|cx| Elsewhere::new(&store, machine, cx));
            let picked = cx.subscribe_in(&there, window, |this, _, picked, window, cx| {
                this.took(picked, window, cx);
            });
            (there, picked)
        });
        cx.notify();
    }

    fn took(&mut self, picked: &PickedThere, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        let typed = self.typed_name(cx);
        if let PickedThere(Some(name)) = picked
            && (typed.is_empty() || Some(&typed) == self.name_of_folder.as_ref())
        {
            self.name_of_folder = Some(name.trim().to_owned());
            let name = name.clone();
            (self.name).update(cx, |field, cx| field.set_value(name, window, cx));
        }
        cx.notify();
    }

    fn create_there(&mut self, there: &Entity<Elsewhere>, cx: &mut Context<Self>) {
        let (name, icon, this) = (self.typed_name(cx), self.icon(), cx.weak_entity());
        there.update(cx, |there, cx| {
            there.make(name, &icon, cx, move |answer, cx| {
                _ = this.update(cx, |this, cx| {
                    this.is_making = false;
                    cx.notify();
                    match answer {
                        Ok(()) => cx.emit(Done),
                        Err(why) => this.problem = Some(why.into()),
                    }
                });
            });
        });
        self.is_making = true;
        self.problem = None;
        cx.notify();
    }

    /// One more folder, at its place in the list at once. What it is the engine says: it may be on its computer only.
    fn add_folder(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        cx.notify();
        if self.folders.iter().any(|folder| folder.path == path) {
            return;
        }
        if self.folders.len() == MAX_PROJECT_FOLDERS {
            let most = format!("A project has at most {MAX_PROJECT_FOLDERS} folders.");
            self.problem = Some(most.into());
            return;
        }
        self.folders.push(WorkFolder {
            path: path.clone(),
            is_git: false,
            own_copy: false,
        });
        self.looking.push(path.clone());
        let window = window.window_handle();
        self.looks_at(path, cx, move |this, path, found, cx| {
            this.looking.retain(|it| *it != path);
            let at = this.folders.iter().position(|folder| folder.path == path);
            // (Taken off the list meanwhile.)
            let Some(at) = at else {
                return;
            };
            let found = match found {
                Ok(found) => found,
                Err(problem) => {
                    this.folders.remove(at);
                    return this.problem = Some(problem);
                }
            };
            // (A link, or another way to write one that is there.)
            let mut others = this.folders.iter().enumerate();
            if others.any(|(ix, folder)| ix != at && folder.path == found.path) {
                this.folders.remove(at);
                return;
            }
            let name = folder_name(&found.path).to_owned();
            this.folders[at] = WorkFolder {
                own_copy: found.is_git && !found.needs_tools,
                is_git: found.is_git,
                path: found.path,
            };
            // The first that is known to be there names it.
            if this.typed_name(cx).is_empty() {
                let field = this.name.clone();
                // (The field takes its words from its window.)
                cx.defer(move |cx| {
                    _ = window.update(cx, |_, window, cx| {
                        field.update(cx, |field, cx| field.set_value(name, window, cx));
                    });
                });
            }
        });
    }

    /// A folder the project has already may have become a repository since: then its threads get copies of their own, as they would in a new one. What
    /// can't be looked at stays as it was.
    fn looks_again(&mut self, path: String, cx: &mut Context<Self>) {
        self.looks_at(path, cx, |this, path, found, _| {
            let folder = this.folders.iter_mut().find(|folder| folder.path == path);
            if let (Some(folder), Ok(found)) = (folder, found)
                && found.is_git
                && !folder.is_git
            {
                (folder.is_git, folder.own_copy) = (true, true);
            }
        });
    }

    fn looks_at(
        &mut self,
        path: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, String, Result<FoundFolder, SharedString>, &mut Context<Self>)
        + 'static,
    ) {
        let look = Request::LookAtFolder { path: path.clone() };
        let store = self.store.clone();
        request_in(&store, look, cx, move |this: &mut Self, answer, cx| {
            let found = match answer {
                Ok(Response::Folders { folders }) => folders.into_iter().next(),
                Ok(_) => None,
                Err(err) => return then(this, path, Err(err.message.into()), cx),
            };
            let found = found.ok_or_else(|| "Can't find this folder".into());
            then(this, path, found, cx);
            cx.notify();
        });
    }

    fn remove_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        self.folders.retain(|folder| folder.path != path);
        self.looking.retain(|it| it != path);
        self.marked = self.marked.min(self.folders.len().saturating_sub(1));
        self.problem = None;
        cx.notify();
    }

    fn sets_copies(&mut self, path: &str, own_copy: bool, cx: &mut Context<Self>) {
        if let Some(folder) = self.folders.iter_mut().find(|f| f.path == path) {
            folder.own_copy = own_copy && folder.is_git;
        }
        cx.notify();
    }

    /// The arrow keys go through the folders, ⌫ takes one off the list.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // (Not what was meant for a button or a field among them.)
        if !self.keys.is_focused(window) {
            return;
        }
        match event.keystroke.key.as_str() {
            // Held down it doesn't empty the list.
            "backspace" | "delete" if event.is_held => {}
            "down" => self.marked = (self.marked + 1).min(self.folders.len().saturating_sub(1)),
            "up" => self.marked = self.marked.saturating_sub(1),
            "backspace" | "delete" => {
                if let Some(folder) = self.folders.get(self.marked) {
                    let path = folder.path.clone();
                    self.remove_folder(&path, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A list to search for a folder in, where the system's file window can't
    /// show it.
    fn searches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (at, store) = (cx.entity().downgrade(), self.store.clone());
        let search = cx.new(|cx| FolderSearch::new(store, window, cx));
        let sub = window.subscribe(&search, cx, move |search, event, window, cx| {
            if let FolderSearchEvent::Pick(path) = event {
                search.update(cx, |search, cx| search.clear(window, cx));
                _ = at.update(cx, |this, cx| this.add_folder(path.clone(), window, cx));
            }
        });
        self._subs.push(sub);
        self.search = Some(search);
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = crate::folder_picker::chosen(chosen, cx).await;
            _ = this.update_in(cx, |this, window, cx| {
                if paths.is_none() && this.search.is_none() {
                    this.searches(window, cx);
                }
                for path in paths.unwrap_or_default() {
                    this.add_folder(path.to_string_lossy().into_owned(), window, cx);
                }
            });
        })
        .detach();
    }

    fn set_icon(&mut self, icon: NewIcon, cx: &mut Context<Self>) {
        match icon {
            NewIcon::Stamp { stamp } => (self.stamp, self.picture) = (stamp, None),
            picture => (self.picture, self.picks_icon) = (Some(picture), false),
        }
        self.has_new_icon = true;
        cx.notify();
    }

    fn icon(&self) -> NewIcon {
        let stamp = NewIcon::Stamp { stamp: self.stamp };
        self.picture.clone().unwrap_or(stamp)
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        if !self.can_create(cx) {
            return;
        }
        if let Some((there, _)) = &self.elsewhere {
            let there = there.clone();
            return self.create_there(&there, cx);
        }
        let name = self.typed_name(cx);
        let folders: Vec<PickedFolder> = (self.folders.iter())
            .map(|folder| PickedFolder {
                path: folder.path.clone(),
                own_copy: Some(folder.own_copy),
            })
            .collect();
        let request = match &self.what {
            For::New(_) => Request::NewProject {
                name,
                folders,
                icon: Some(self.icon()),
            },
            // Only what was changed here: another window may have changed the rest meanwhile.
            For::Edit(was) => Request::EditProject {
                project_id: was.id.clone(),
                name: (name != was.name).then_some(name),
                folders: (self.folders != was.folders).then_some(folders),
                over: None,
                icon: self.has_new_icon.then(|| self.icon()),
            },
        };
        self.is_making = true;
        self.problem = None;
        cx.notify();
        let store = self.store.clone();
        request_in(&store, request, cx, |this: &mut Self, answer, cx| {
            this.is_making = false;
            cx.notify();
            match answer {
                Ok(Response::Project { project }) => this.is_there(project, cx),
                Ok(_) => cx.emit(Done),
                Err(err) => this.problem = Some(err.message.into()),
            }
        });
    }

    fn is_there(&mut self, project: Project, cx: &mut Context<Self>) {
        cx.emit(Done);
        let For::New(from) = &mut self.what else {
            return;
        };
        let from = from.take();
        self.store.update(cx, |store, cx| match from {
            // What was typed there is for a thread of the project.
            Some(from) => store.new_thread(project.id, Some(from), cx),
            None => {
                let name = &project.name;
                let words = format!("{name} is ready. Start a thread to put an agent to work.");
                store.tell(words, cx);
                store.open_project(project.id, cx);
            }
        });
    }

    fn render_icon(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const SIZE: f32 = 26.;
        let chosen = match (&self.picture, &self.what) {
            (Some(NewIcon::Picture { data }), _) => picture_of(data),
            (None, For::Edit(was)) if !self.has_new_icon && was.icon.is_some() => {
                crate::host::project_icon(was)
            }
            _ => None,
        };
        let has_picture = chosen.is_some();
        let icon = match chosen {
            Some(picture) => project_icon::picture(picture, SIZE, p),
            None => project_icon::stamp(self.stamp, SIZE, p),
        };
        let at = cx.entity().downgrade();
        let pick: Pick = Rc::new(move |icon, _, cx| {
            _ = at.update(cx, |this, cx| this.set_icon(icon, cx));
        });
        let stamp = self.stamp;
        let trigger = buttons::glyph("project-icon")
            .p_0()
            // (With its shadow. A button cuts off what is outside of it.)
            .size(px(46.))
            .justify_start()
            .items_start()
            .tip("Change the icon")
            .child(
                div()
                    .relative()
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ink::card(Corners::Row, 2., p.foreground, p))
                    .child(icon),
            );
        Popover::new("project-icon-popover")
            .anchor(gpui_kit::Anchor::TopLeft)
            .p_0()
            .open(self.picks_icon)
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.picks_icon = *open;
                cx.notify();
            }))
            .trigger(trigger)
            .content(move |_, _, cx| {
                icon_picker::picker(stamp, has_picture, pick.clone(), &Palette::of(cx))
            })
    }

    fn render_folder(
        &self,
        ix: usize,
        folder: &WorkFolder,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let parent = folder.path.trim_end_matches(['/', '\\']);
        let parent = parent.strip_suffix(folder.name()).unwrap_or(parent);
        let parent = match parent.trim_end_matches(['/', '\\']) {
            "" => "/",
            parent => parent,
        };
        let mode = match folder.own_copy {
            true => "Own copy per thread",
            false => "Threads share this folder",
        };
        let is_marked = self.marked == ix && self.keys.is_focused(window);
        let small = |text: String| {
            div()
                .truncate()
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(p.muted_foreground)
                .child(text)
        };
        let at = cx.entity().downgrade();
        let (is_git, own_copy) = (folder.is_git, folder.own_copy);
        let path = folder.path.clone();
        let items = move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            if is_git {
                for (title, copies) in [("Own copy per thread", true), ("Work right in it", false)]
                {
                    let (at, path) = (at.clone(), path.clone());
                    let item = PopupMenuItem::new(title).checked(own_copy == copies);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        _ = at.update(cx, |this, cx| this.sets_copies(&path, copies, cx));
                    }));
                }
                menu = menu.separator();
            }
            let (at, path) = (at.clone(), path.clone());
            menu.item(PopupMenuItem::new("Remove").on_click(move |_, _, cx| {
                _ = at.update(cx, |this, cx| this.remove_folder(&path, cx));
            }))
        };
        let more = buttons::glyph(("folder-more", ix))
            .accessibility_label(format!("{}, its menu", folder_name(&folder.path)))
            .xsmall()
            .icon(IconName::ChevronDown)
            .dropdown_menu(items.clone());
        let full = folder.path.clone();
        let row = h_flex().id(("project-folder", ix));
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(|| format!("sheet folder {ix}"));
        row.relative()
            .mx(px(-6.))
            .h(px(58.))
            .pl(px(10.))
            .pr(px(6.))
            .items_start()
            .rounded(px(8.))
            .hover(|d| d.bg(p.hover))
            .when(is_marked, |d| {
                d.child(ink::outline(Corners::Row, p.foreground))
            })
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.marked = ix;
                    this.keys.focus(window, cx);
                    cx.notify();
                }),
            )
            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
            .child(
                div()
                    .pt(px(9.))
                    .w(px(26.))
                    .flex_none()
                    .child(Icon::new(IconName::Folder).size(px(18.))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .pt(px(6.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(cut(folder.name(), NAME)),
                    )
                    .child(small(cut(&crate::workspace::tilde_path_str(parent), PATH)))
                    .child(small(mode.to_owned())),
            )
            .child(div().pt(px(10.)).flex_none().child(more))
            .context_menu(items)
    }

    /// Everything about its folders.
    fn render_folders(&self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some((there, _)) = &self.elsewhere {
            let (its, heading) = (there.read(cx), there.read(cx).heading(cx));
            let can_look = its.problem(cx).is_none();
            return v_flex()
                .gap(px(8.))
                .child(small_caps(&heading, p).truncate())
                .when(can_look, |d| d.child(there.clone()))
                .into_any_element();
        }
        let rows: Vec<_> = (self.folders.iter().enumerate())
            .map(|(ix, folder)| {
                let row = self.render_folder(ix, folder, p, window, cx);
                row.into_any_element()
            })
            .collect();
        let has_some = !rows.is_empty();
        let add = match &self.search {
            Some(search) => div()
                .rounded(px(9.))
                .border_1()
                .border_color(p.border)
                .child(search.clone())
                .into_any_element(),
            None => self.drop_zone(has_some, p, cx),
        };
        // (All of it has the keys: the list goes with its last folder, and they went to the window behind.)
        v_flex()
            .id("project-folders")
            .track_focus(&self.keys.clone().tab_stop(has_some))
            .on_key_down(cx.listener(Self::on_key))
            .gap(px(4.))
            .child(small_caps("FOLDERS (OPTIONAL)", p).mb(px(4.)))
            .when(has_some, |d| d.child(v_flex().gap(px(4.)).children(rows)))
            .child(div().when(has_some, |d| d.mt(px(4.))).child(add))
            .into_any_element()
    }

    fn drop_zone(&self, has_some: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let red = p.red;
        let add = div().id("project-add-folder").says("Add folder");
        #[cfg(all(test, feature = "test-support"))]
        let add = add.debug_selector(|| "add folder".into());
        h_flex()
            .id("project-folders-drop")
            .h(px(if has_some { 44. } else { 64. }))
            .justify_center()
            .items_center()
            .gap(px(4.))
            .rounded(px(9.))
            .border_1()
            .border_dashed()
            .border_color(p.muted_foreground.opacity(0.5))
            .text_size(px(12.5))
            .text_color(p.muted_foreground)
            .child("Drop folders here or")
            .child(
                add.text_color(red)
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child("Add folder…")
                    .claims_press()
                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
            )
            .drag_over::<ExternalPaths>(move |d, _, _, _| d.border_color(red))
            .on_drop(cx.listener(|_, paths: &ExternalPaths, window, cx| {
                let mut paths = paths.paths().to_vec();
                let look = cx.background_spawn(async move {
                    paths.retain(|path| path.is_dir());
                    paths
                });
                cx.spawn_in(window, async move |this, cx| {
                    let folders = look.await;
                    _ = this.update_in(cx, |this, window, cx| {
                        for path in folders {
                            this.add_folder(path.to_string_lossy().into_owned(), window, cx);
                        }
                    });
                })
                .detach();
            }))
            .into_any_element()
    }

    /// On which of the person's machines it is made: nothing to ask while there is only this one.
    fn render_places(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(self.what, For::New(_)) {
            return None;
        }
        let picked = self.elsewhere.as_ref();
        let picked = picked.map(|(there, _)| there.read(cx).machine().to_owned());
        let this = cx.weak_entity();
        let tiles = where_tiles(
            &self.store,
            picked.as_deref(),
            p,
            cx,
            move |machine, window, cx| {
                _ = this.update(cx, |this, cx| this.go_to(machine, window, cx));
            },
        )?;
        let places = v_flex()
            .mb(px(22.))
            .gap(px(8.))
            .child(small_caps("WHERE IT LIVES", p))
            .child(tiles);
        Some(places.into_any_element())
    }
}

/// So many letters of a folder's name and of where it is have room.
const NAME: usize = 46;
const PATH: usize = 62;

/// What is too long loses its middle: a path's two ends say the most.
fn cut(text: &str, most: usize) -> String {
    let letters = text.chars().count();
    if letters <= most {
        return text.to_owned();
    }
    let end = (most - 1) / 2;
    let start: String = text.chars().take(most - 1 - end).collect();
    let end: String = text.chars().skip(letters - end).collect();
    format!("{start}…{end}")
}

/// The picture that was just picked, before the engine has it.
fn picture_of(data: &str) -> Option<gpui_kit::ImageSource> {
    use base64::Engine as _;
    let png = (base64::engine::general_purpose::STANDARD.decode(data)).ok()?;
    crate::pictures::SafeImage::small(gpui_kit::ImageFormat::Png, png).map(Into::into)
}

fn small_caps(text: &str, p: &Palette) -> gpui_kit::Div {
    div()
        .text_size(px(10.5))
        .line_height(px(14.))
        .font_weight(FontWeight::BOLD)
        .text_color(p.muted_foreground)
        .child(crate::workspace::spaced(text))
}

impl Render for ProjectSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let (title, button) = match (&self.what, self.is_making) {
            (For::New(_), false) => ("New project", "Create"),
            (For::New(_), true) => ("New project", "Creating…"),
            (For::Edit(_), _) => ("Edit project", "Save"),
        };
        let name = div()
            .relative()
            .flex_1()
            .h(px(44.))
            .flex()
            .items_center()
            .px(px(6.))
            .rounded(px(Corners::Row.radius()))
            .bg(p.page)
            .child(ink::outline(Corners::Row, p.foreground))
            .child(Input::new(&self.name).appearance(false).w_full());
        let folders = div().child(self.render_folders(&p, window, cx));
        let folders = match self.switched > 0 && !cx.reduce_motion() {
            true => folders
                .with_animation(
                    ("project-place", self.switched),
                    Animation::new(std::time::Duration::from_millis(200)),
                    |d, along| d.opacity(along),
                )
                .into_any_element(),
            false => folders.into_any_element(),
        };
        // What keeps it from being made there, else what came of the last try.
        let there = self.elsewhere.as_ref();
        let problem = there.and_then(|(there, _)| there.read(cx).problem(cx));
        let problem = problem.map(SharedString::from).or(self.problem.clone());
        let problem = problem.filter(|_| !self.is_making);
        let create = buttons::main("project-create")
            .label(button)
            .min_w(px(90.))
            .disabled(!self.can_create(cx))
            .on_click(cx.listener(|this, _, _, cx| this.create(cx)));
        #[cfg(all(test, feature = "test-support"))]
        let create = create.debug_selector(|| "create project".into());
        let sheet = v_flex().id("project-sheet");
        #[cfg(all(test, feature = "test-support"))]
        let sheet = sheet.debug_selector(|| "project sheet".into());
        sheet
            .p(px(PAD))
            .child(
                div()
                    .text_size(px(19.))
                    .line_height(px(26.))
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .child(
                h_flex()
                    .mt(px(14.))
                    .mb(px(22.))
                    .gap(px(10.))
                    .items_start()
                    .child(self.render_icon(&p, cx))
                    .child(name),
            )
            .children(self.render_places(&p, cx))
            .child(folders)
            .children(problem.map(|problem| {
                div()
                    .mt(px(16.))
                    .text_size(px(12.5))
                    .text_color(p.warning)
                    .child(problem)
            }))
            .child(
                h_flex()
                    .mt(px(24.))
                    .gap(px(12.))
                    .justify_end()
                    .child(
                        buttons::soft("project-cancel")
                            .label("Cancel")
                            .min_w(px(90.))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done))),
                    )
                    .child(create),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_path_loses_its_middle() {
        assert_eq!(cut("~/code/site", 11), "~/code/site");
        assert_eq!(cut("~/code/a/very/site", 11), "~/cod…/site");
        assert_eq!(cut("äöüäöüäöü", 5), "äö…öü");
        assert_eq!(cut("äöüäöüäöü", 5).chars().count(), 5);
    }
}
