// Changed for Aere Agents: new here.
//! A new project on another machine: where it lives, and which folder there it is about.

use super::super::*;
use super::said;
use super::*;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::{Div, WeakEntity};
use loft_protocol::{MachineFolder, MachineFolders};

/// Of the folders used there last.
const RECENT: usize = 4;
const FOLDER_ROW: f32 = 42.;
/// How long a project that was made there may take to come into the list.
const COMES_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The folder a path is in, as that machine writes it. `None`: it is the top.
pub(super) fn parent(path: &str) -> Option<String> {
    let path = path.trim_end_matches(['/', '\\']);
    let at = path.rfind(['/', '\\'])?;
    Some(match &path[..at] {
        "" => "/".into(),
        // "C:\"
        disk if disk.ends_with(':') => path[..=at].into(),
        parent => parent.into(),
    })
}

fn last_part(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn is_top(path: &str) -> bool {
    parent(path).is_none()
}

/// "~/code".
fn short(path: &str, home: Option<&str>) -> String {
    let rest = home.and_then(|home| path.strip_prefix(home));
    match rest {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.into(),
    }
}

/// The way there: "Home", "code", "app", each with its path.
fn way(to: &str, home: Option<&str>) -> Vec<(String, String)> {
    let mut parts = Vec::new();
    let mut at = to.to_owned();
    while Some(at.as_str()) != home
        && let Some(up) = parent(&at)
    {
        parts.insert(0, (last_part(&at).to_owned(), at));
        at = up;
    }
    let is_home = Some(at.as_str()) == home;
    let first = if is_home { "Home" } else { "Disk" };
    // A folder outside the home folder is found from the disk's top.
    let top = (is_home && at.starts_with('/') && at != "/").then(|| ("Disk".into(), "/".into()));
    parts.insert(0, (first.to_owned(), at));
    if parts.len() > 4 {
        parts.drain(1..parts.len() - 3);
    }
    top.into_iter().chain(parts).collect()
}

fn cut(name: &str, most: usize) -> String {
    let name = crate::command_text::line(name, 255);
    match name.chars().count() > most {
        true => name.chars().take(most - 1).chain(['\u{2026}']).collect(),
        false => name,
    }
}

/// What a list of folders asks that machine, and what it said.
struct Looker {
    machine: String,
    folders: Option<MachineFolders>,
    problem: Option<String>,
    is_looking: bool,
    /// That machine's home folder, once it is known.
    home: Option<String>,
    /// `None`: where to begin.
    path: Option<String>,
    asked: u64,
    /// The line was gone. What couldn't be read then can be once it is back.
    waits: bool,
}

/// A view with a list of folders.
trait Looks: Sized + 'static {
    fn looker(&mut self) -> &mut Looker;
    fn store(&self) -> Entity<AppStore>;
    /// Another list came.
    fn came(&mut self, _: &mut Context<Self>) {}

    fn look(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let looker = self.looker();
        looker.asked += 1;
        looker.path.clone_from(&path);
        looker.is_looking = true;
        looker.waits = false;
        let (mine, machine) = (looker.asked, looker.machine.clone());
        let view = cx.weak_entity();
        self.store().update(cx, |s, cx| {
            let act = MachineAct::Folders { path };
            s.act_there(&machine, act, cx, move |_, result, cx| {
                let folders = match result {
                    Ok(Response::MachineFolders { folders }) => Ok(folders),
                    Ok(_) => Err("That machine gave no answer.".to_owned()),
                    Err(why) => Err(why),
                };
                cx.defer(move |cx| {
                    _ = view.update(cx, |view, cx| view.looked(mine, folders, cx));
                });
            });
        });
        cx.notify();
    }

    fn looked(
        &mut self,
        mine: u64,
        folders: Result<MachineFolders, String>,
        cx: &mut Context<Self>,
    ) {
        let store = self.store();
        let looker = self.looker();
        // Only what was asked for last counts.
        if mine != looker.asked {
            return;
        }
        looker.is_looking = false;
        match folders {
            Ok(folders) => {
                if looker.path.is_none() {
                    looker.home.clone_from(&folders.path);
                }
                looker.problem.clone_from(&folders.problem);
                looker.folders = Some(folders);
            }
            Err(why) => {
                let is_on = (store.read(cx).other_machines.get(&looker.machine))
                    .is_some_and(Machine::is_on);
                looker.waits = !is_on;
                looker.problem = Some(why);
            }
        }
        self.came(cx);
        cx.notify();
    }

    /// The machines changed.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        let store = self.store();
        let looker = self.looker();
        let machine = store.read(cx).other_machines.get(&looker.machine);
        if looker.waits && machine.is_some_and(Machine::is_on) {
            let path = looker.path.clone();
            self.look(path, cx);
        }
    }
}

impl Looker {
    fn new(machine: String) -> Self {
        Self {
            machine,
            folders: None,
            problem: None,
            is_looking: false,
            home: None,
            path: None,
            asked: 0,
            waits: false,
        }
    }

    /// "~/code · Git".
    fn note(&self, folder: &MachineFolder, shows_place: bool) -> String {
        let place = parent(&folder.path).filter(|_| shows_place);
        let place = place.map(|place| short(&place, self.home.as_deref()));
        let git = folder.is_git.then(|| "Git".to_owned());
        let parts: Vec<_> = place.into_iter().chain(git).collect();
        parts.join(" \u{00B7} ")
    }
}

/// A folder's row. A press picks it; `opens`: there may be more in it to look at.
fn folder_row(
    id: SharedString,
    folder: &MachineFolder,
    note: String,
    is_chosen: bool,
    opens: Option<Box<dyn Fn(&mut Window, &mut App)>>,
    p: &Palette,
) -> gpui_kit::Stateful<Div> {
    let row = h_flex()
        .id(id)
        .relative()
        .flex_none()
        .w_full()
        .h(px(FOLDER_ROW))
        .pl(px(12.))
        .pr(px(if opens.is_some() { 4. } else { 10. }))
        .gap(px(9.))
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .border(px(1.5))
        .border_color(match is_chosen {
            true => p.foreground,
            false => gpui_kit::transparent_black(),
        })
        .when(is_chosen, |d| d.bg(p.selected))
        .hover(|d| d.bg(p.selected))
        .child(Icon::new(IconName::Folder).size(px(20.)).flex_none())
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(side_rows::words(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(crate::command_text::line(&folder.name, 255)),
                )
                .when(!note.is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(side_rows::words(11.5))
                            .text_color(p.muted_foreground)
                            .child(note),
                    )
                }),
        )
        .claims_press();
    #[cfg(all(test, feature = "test-support"))]
    let row = {
        let name = folder.name.clone();
        row.debug_selector(move || format!("folder {name}"))
    };
    row.children(opens.map(|open| {
        let arrow = div()
            .id("open")
            .flex_none()
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .text_color(p.muted_foreground)
            .hover(|d| d.text_color(p.foreground))
            .child(Icon::new(IconName::ChevronRight).small())
            .claims_press()
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                open(window, cx);
            });
        #[cfg(all(test, feature = "test-support"))]
        let arrow = {
            let name = folder.name.clone();
            arrow.debug_selector(move || format!("into {name}"))
        };
        arrow
    }))
}

// All folders, one level at a time

type Picked = Box<dyn Fn(MachineFolder, &mut Window, &mut App)>;

struct FolderSheet {
    store: Entity<AppStore>,
    looker: Looker,
    picked: Option<MachineFolder>,
    /// Picked once it is in the list: it was just made.
    wanted: Option<String>,
    /// Under the list, until the next thing that is done.
    said: Option<String>,
    then: Picked,
    _sub: Subscription,
}

impl Looks for FolderSheet {
    fn looker(&mut self) -> &mut Looker {
        &mut self.looker
    }

    fn store(&self) -> Entity<AppStore> {
        self.store.clone()
    }

    fn came(&mut self, _: &mut Context<Self>) {
        let folders = self.looker.folders.iter().flat_map(|f| &f.folders);
        let wanted = self.wanted.take();
        let made = wanted.and_then(|path| folders.into_iter().find(|f| f.path == path));
        self.picked = made.cloned();
    }
}

/// "Folders on Mac mini". `at`: where to begin, if not in its home folder, which is `home` once it is known.
pub(super) fn choose_folder(
    store: &Entity<AppStore>,
    machine: &str,
    at: Option<String>,
    home: Option<String>,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(MachineFolder, &mut Window, &mut App) + 'static,
) {
    let (store, machine) = (store.clone(), machine.to_owned());
    let sheet = cx.new(|cx| {
        let sub = cx.observe(&store, |this: &mut FolderSheet, _, cx| this.look_again(cx));
        let mut sheet = FolderSheet {
            store,
            looker: Looker {
                home,
                ..Looker::new(machine)
            },
            picked: None,
            wanted: None,
            said: None,
            then: Box::new(then),
            _sub: sub,
        };
        sheet.look(at, cx);
        sheet
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let entered = sheet.clone();
        dialog
            .centered()
            .w(px(520.))
            .close_button(false)
            .child(sheet.clone())
            // (Return is Use. That closes it by itself, and only when there is something to use.)
            .on_ok(move |_, window, cx| {
                let entered = entered.clone();
                window.defer(cx, move |window, cx| {
                    entered.update(cx, |sheet, cx| sheet.use_it(window, cx));
                });
                false
            })
    });
}

impl FolderSheet {
    /// Without one picked it is the folder that is open. Not the whole home folder or disk by accident.
    fn chosen(&self) -> Option<MachineFolder> {
        if self.picked.is_some() {
            return self.picked.clone();
        }
        let looker = &self.looker;
        let place = looker.folders.as_ref()?.path.clone()?;
        let is_whole = looker.home.as_ref() == Some(&place) || is_top(&place);
        let is_ready = looker.problem.is_none() && !looker.is_looking;
        (is_ready && !is_whole).then(|| MachineFolder {
            name: last_part(&place).to_owned(),
            path: place,
            is_git: false,
        })
    }

    fn open(&mut self, path: String, cx: &mut Context<Self>) {
        self.picked = None;
        self.said = None;
        self.look(Some(path), cx);
    }

    fn use_it(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.chosen() {
            window.close_dialog(cx);
            (self.then)(folder, window, cx);
        }
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.looker.folders.as_ref().and_then(|f| f.path.clone()) else {
            return;
        };
        let machine = self.store.read(cx).other_machines.get(&self.looker.machine);
        let title = format!(
            "New folder in {}",
            short(&place, self.looker.home.as_deref())
        );
        let note = format!("On {}.", machine.map_or("that machine", |m| &m.name));
        let sheet = cx.weak_entity();
        let then = move |name: String, cx: &mut App| {
            _ = sheet.update(cx, |sheet, cx| sheet.make_folder(&place, &name, cx));
        };
        dialogs::ask_name(
            title,
            note,
            "untitled folder".into(),
            "Create",
            window,
            cx,
            then,
        );
    }

    fn make_folder(&mut self, place: &str, name: &str, cx: &mut Context<Self>) {
        self.said = None;
        if name.is_empty() {
            return;
        }
        if name.contains(['/', '\\']) {
            self.said = Some("A folder\u{2019}s name can\u{2019}t have a / in it.".into());
            return cx.notify();
        }
        let sign = if place.contains('\\') { '\\' } else { '/' };
        let path = format!("{}{sign}{name}", place.trim_end_matches(sign));
        let (sheet, place) = (cx.weak_entity(), place.to_owned());
        let machine = self.looker.machine.clone();
        self.store.update(cx, |s, cx| {
            let act = MachineAct::MakeFolder { path: path.clone() };
            s.act_there(&machine, act, cx, move |_, result, cx| {
                cx.defer(move |cx| {
                    _ = sheet.update(cx, |sheet, cx| match result {
                        Ok(_) => {
                            sheet.wanted = Some(path);
                            sheet.look(Some(place), cx);
                        }
                        Err(why) => {
                            sheet.said = Some(why);
                            cx.notify();
                        }
                    });
                });
            });
        });
    }
}

impl Render for FolderSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let machine = self.store.read(cx).other_machines.get(&self.looker.machine);
        let (name, kind) = machine.map_or(("that machine", ""), |m| (&m.name, &m.kind));
        let picture = picture::picture(kind, name, 46., p.dark);
        let title = format!("Folders on {name}");
        let looker = &self.looker;
        let folders = match looker.problem {
            None => looker.folders.as_ref().map_or(&[][..], |f| &f.folders),
            Some(_) => &[],
        };
        let place = looker.folders.as_ref().and_then(|f| f.path.clone());
        let way = place.map(|place| way(&place, looker.home.as_deref()));
        let way = way.unwrap_or_default();
        let last = way.len().saturating_sub(1);
        let crumbs = way.into_iter().enumerate().flat_map(|(at, (name, path))| {
            let arrow = (at > 0).then(|| div().child("\u{203A}").into_any_element());
            let crumb = div()
                .id(("crumb", at))
                .cursor_pointer()
                .when(at < last, |d| d.text_color(p.muted_foreground))
                .hover(|d| d.text_color(p.foreground).underline())
                .child(cut(&name, 22))
                .claims_press()
                .on_click(cx.listener(move |this, _, _, cx| this.open(path.clone(), cx)));
            arrow.into_iter().chain([crumb.into_any_element()])
        });
        let crumbs: Vec<_> = crumbs.collect();
        let rows = folders.iter().enumerate().map(|(at, folder)| {
            let is_chosen = self.picked.as_ref().is_some_and(|f| f.path == folder.path);
            let (view, into) = (cx.weak_entity(), folder.path.clone());
            let open = move |_: &mut Window, cx: &mut App| {
                let into = into.clone();
                _ = view.update(cx, |this, cx| this.open(into, cx));
            };
            let (picked, id) = (folder.clone(), SharedString::from(format!("folder-{at}")));
            let note = looker.note(folder, false);
            folder_row(id, folder, note, is_chosen, Some(Box::new(open)), &p).on_click(cx.listener(
                move |this, e: &gpui_kit::ClickEvent, _, cx| {
                    if e.click_count() == 2 {
                        return this.open(picked.path.clone(), cx);
                    }
                    this.picked = Some(picked.clone());
                    cx.notify();
                },
            ))
        });
        let is_cut = looker.folders.as_ref().is_some_and(|f| f.is_cut);
        let rows: Vec<_> = rows.collect();
        let words = (self.said.clone())
            .or_else(|| looker.problem.clone())
            .or_else(|| {
                let is_empty = rows.is_empty() && !looker.is_looking && looker.folders.is_some();
                is_empty.then(|| "No folders in here.".to_owned())
            })
            .or_else(|| {
                (is_cut && !looker.is_looking)
                    .then(|| "There are more than can be listed here.".to_owned())
            });
        let mut words = words.map(|words| {
            div()
                .flex_none()
                .px(px(20.))
                .text_center()
                .text_size(side_rows::words(13.))
                .text_color(p.muted_foreground)
                .child(words)
        });
        let has_rows = !rows.is_empty();
        let may_make = !looker.is_looking && looker.problem.is_none() && looker.folders.is_some();
        let chosen = self.chosen();
        let use_words = chosen.as_ref().map_or_else(
            || "Use".to_owned(),
            |folder| format!("Use \u{201C}{}\u{201D}", cut(&folder.name, 28)),
        );
        let use_button = Button::new("use")
            .cursor_pointer()
            .primary()
            .label(use_words)
            .disabled(chosen.is_none())
            .on_click(cx.listener(|this, _, window, cx| this.use_it(window, cx)));
        #[cfg(all(test, feature = "test-support"))]
        let use_button = use_button.debug_selector(|| "use folder".into());
        v_flex()
            .h(px(440.))
            .gap(px(14.))
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_center()
                    .child(div().flex_none().w(px(46.)).child(picture))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(side_rows::words(19.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(title),
                            )
                            .child(
                                h_flex()
                                    .gap(px(5.))
                                    .overflow_hidden()
                                    .text_size(side_rows::words(12.5))
                                    .children(crumbs),
                            ),
                    )
                    .when(looker.is_looking, |d| {
                        d.child(Spinner::new().color(p.muted_foreground))
                    }),
            )
            .child(
                v_flex()
                    .id("folders")
                    .flex_1()
                    .min_h_0()
                    .p(px(5.))
                    .rounded(px(10.))
                    .border(px(1.3))
                    .border_color(p.border)
                    .overflow_y_scroll()
                    .when(looker.is_looking, |d| d.opacity(0.5))
                    .children(rows)
                    // In the middle while there is nothing else.
                    .when(!has_rows, |d| d.justify_center().children(words.take())),
            )
            .children(words)
            .child(
                h_flex()
                    .gap(px(10.))
                    .child(
                        Button::new("new-folder")
                            .cursor_pointer()
                            .label("New Folder\u{2026}")
                            .disabled(!may_make)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_folder(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel")
                            .cursor_pointer()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(use_button),
            )
    }
}

// Where it lives

type Pick = dyn Fn(Option<String>, &mut Window, &mut App);

/// A tile for this computer and one for each other machine. `None`: there is only this one, and nothing to pick. `picked` `None`: this one.
pub(crate) fn where_tiles(
    store: &Entity<AppStore>,
    picked: Option<&str>,
    p: &Palette,
    cx: &App,
    pick: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let there = &store.read(cx).other_machines;
    if there.all.is_empty() {
        return None;
    }
    let this = format!("This {}", said::THIS);
    let here = match there.here.is_empty() {
        true => this.clone(),
        false => there.here.to_string(),
    };
    let mut places = vec![(None, here, there.here_kind.clone(), this, true)];
    places.extend(there.all.iter().map(|machine| {
        let (note, problem) = said::as_a_place(machine, now_ms());
        let (id, name) = (Some(machine.id.clone()), machine.name.clone());
        (id, name, machine.kind.clone(), note, problem.is_none())
    }));
    // (Four look better in two rows of two.)
    let columns = if places.len() == 4 {
        2
    } else {
        places.len().min(3)
    };
    let pick: Rc<Pick> = Rc::new(pick);
    let tiles = places.into_iter().map(|(id, name, kind, note, may)| {
        let is_picked = id.as_deref() == picked;
        let pick = pick.clone();
        let key = id.clone().unwrap_or_else(|| HERE.into());
        let tile = h_flex()
            .id(SharedString::from(format!("where-{key}")))
            .relative()
            .h(px(52.))
            .px(px(9.))
            .gap(px(9.))
            .items_center()
            .rounded(px(10.))
            .border(px(1.5))
            .border_color(if is_picked { p.foreground } else { p.border })
            .when(is_picked, |d| d.bg(p.selected))
            .cursor_pointer()
            .hover(|d| d.bg(p.selected))
            .child(
                div()
                    .flex_none()
                    .w(px(34.))
                    .when(!may, |d| d.opacity(0.55))
                    .child(picture::picture(&kind, &name, 34., p.dark)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(side_rows::words(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(side_rows::words(11.))
                            .text_color(p.muted_foreground)
                            .child(note),
                    ),
            )
            .claims_press()
            .on_click(move |_, window, cx| pick(id.clone(), window, cx));
        #[cfg(all(test, feature = "test-support"))]
        let tile = tile.debug_selector(move || format!("where {name}"));
        tile
    });
    Some(
        div()
            .grid()
            .grid_cols(columns as u16)
            .gap(px(8.))
            .children(tiles)
            .into_any_element(),
    )
}

struct NewProject {
    store: Entity<AppStore>,
    view: WeakEntity<WorkspaceView>,
    name: Entity<InputState>,
    looker: Looker,
    folder: Option<MachineFolder>,
    /// One that was found by looking through all folders, in front.
    added: Option<MachineFolder>,
    is_making: bool,
    problem: Option<String>,
    _subs: Vec<Subscription>,
}

impl Looks for NewProject {
    fn looker(&mut self) -> &mut Looker {
        &mut self.looker
    }

    fn store(&self) -> Entity<AppStore> {
        self.store.clone()
    }
}

/// "New project" on another machine.
pub(crate) fn open(
    store: &Entity<AppStore>,
    machine: String,
    view: WeakEntity<WorkspaceView>,
    window: &mut Window,
    cx: &mut App,
) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
    name.update(cx, |name, cx| name.focus(window, cx));
    let sheet = cx.new(|cx| {
        let enter = |this: &mut NewProject,
                     _: &Entity<InputState>,
                     event: &InputEvent,
                     window: &mut Window,
                     cx: &mut Context<NewProject>| {
            match event {
                InputEvent::PressEnter { .. } => this.make(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        };
        let subs = vec![
            cx.subscribe_in(&name, window, enter),
            cx.observe(store, |this: &mut NewProject, _, cx| {
                this.look_again(cx);
                cx.notify();
            }),
        ];
        let mut sheet = NewProject {
            store: store.clone(),
            view,
            name,
            looker: Looker::new(String::new()),
            folder: None,
            added: None,
            is_making: false,
            problem: None,
            _subs: subs,
        };
        sheet.go_to(machine, cx);
        sheet
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let entered = sheet.clone();
        dialog
            .centered()
            .w(px(480.))
            .title("New project")
            .child(sheet.clone())
            // (Return creates it, wherever it is pressed. It closes once it is made.)
            .on_ok(move |_, window, cx| {
                let entered = entered.clone();
                window.defer(cx, move |window, cx| {
                    entered.update(cx, |sheet, cx| sheet.make(window, cx));
                });
                false
            })
    });
}

impl NewProject {
    fn go_to(&mut self, machine: String, cx: &mut Context<Self>) {
        if machine == self.looker.machine || self.is_making {
            return;
        }
        // (A folder of one machine means nothing on another.)
        self.looker = Looker::new(machine.clone());
        (self.folder, self.added, self.problem) = (None, None, None);
        self.look(None, cx);
        self.store
            .update(cx, |s, cx| s.look_for_agents(&machine, cx));
    }

    /// What it would be called.
    fn called(&self, cx: &App) -> String {
        let name = self.name.read(cx).value().trim().to_owned();
        match &self.folder {
            Some(folder) if name.is_empty() => crate::command_text::line(&folder.name, 200),
            _ => name,
        }
    }

    fn may_make(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let Some(machine) = store.other_machines.get(&self.looker.machine) else {
            return false;
        };
        !self.is_making
            && said::as_a_place(machine, now_ms()).1.is_none()
            && self.called(cx).chars().any(char::is_alphabetic)
            && (!machine.needs_folder || self.folder.is_some())
    }

    fn make(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.called(cx);
        let store = self.store.read(cx);
        let Some(machine) = store.other_machines.get(&self.looker.machine) else {
            self.problem = Some("That machine isn\u{2019}t in your list any more.".into());
            return cx.notify();
        };
        if !self.may_make(cx) {
            return;
        }
        let agents = machine.agents.iter().flatten();
        let usual = &store.default_harness;
        let agent =
            (agents.clone().find(|agent| agent.kind == *usual)).map(|agent| agent.kind.clone());
        let (id, key) = (
            uuid::Uuid::new_v4().to_string().to_uppercase(),
            machine.id.clone(),
        );
        let act = MachineAct::AddProject {
            folder: self
                .folder
                .as_ref()
                .map(|f| f.path.clone())
                .unwrap_or_default(),
            name,
            agent,
            icon: None,
            id: id.clone(),
        };
        self.is_making = true;
        self.problem = None;
        let (sheet, handle, view) = (cx.weak_entity(), window.window_handle(), self.view.clone());
        self.store.update(cx, |s, cx| {
            let revision = s.selection_revision;
            s.act_there(&key.clone(), act, cx, move |s, result, cx| {
                // Not once the person went on to something else: what they type there mustn't go to that machine.
                if result.is_ok() && sheet.upgrade().is_some() && s.selection_revision == revision
                {
                    let what = What::Project { id, thread: None };
                    s.open_when_there(Place { machine: key, what }, COMES_WITHIN, cx);
                }
                cx.defer(move |cx| {
                    _ = handle.update(cx, |_, window, cx| {
                        _ = sheet.update(cx, |sheet, cx| {
                            sheet.is_making = false;
                            match result {
                                // (Nothing else can stand over it: while it is made it opens nothing.)
                                Ok(_) => window.close_dialog(cx),
                                Err(why) => sheet.problem = Some(why),
                            }
                            cx.notify();
                        });
                        _ = view.update(cx, |view, cx| view.uncover(cx));
                    });
                });
            });
        });
        cx.notify();
    }

    fn folders(&self, p: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let looker = &self.looker;
        let recent = looker.folders.iter().flat_map(|f| &f.recent);
        let added = self.added.iter();
        let is_added = |f: &&MachineFolder| self.added.as_ref().is_some_and(|a| a.path == f.path);
        let shown: Vec<_> = added
            .chain(recent.filter(|f| !is_added(f)))
            .take(RECENT)
            .collect();
        let is_empty = shown.is_empty();
        let rows = shown.into_iter().enumerate().map(|(at, folder)| {
            let is_chosen = self.folder.as_ref().is_some_and(|f| f.path == folder.path);
            let picked = folder.clone();
            let id = SharedString::from(format!("recent-{at}"));
            folder_row(id, folder, looker.note(folder, true), is_chosen, None, p)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.is_making {
                        return;
                    }
                    // (A second press takes it back: a folder isn't needed.)
                    let is_it = this.folder.as_ref() == Some(&picked);
                    this.folder = (!is_it).then(|| picked.clone());
                    cx.notify();
                }))
                .into_any_element()
        });
        let mut rows: Vec<_> = rows.collect();
        let words = match &looker.problem {
            _ if looker.is_looking && is_empty => Some("Looking at its folders\u{2026}".to_owned()),
            problem => problem.clone(),
        };
        rows.extend(words.map(|words| {
            h_flex()
                .gap_2()
                .items_center()
                .text_size(side_rows::words(12.5))
                .text_color(p.muted_foreground)
                .when(looker.is_looking, |d| {
                    d.child(Spinner::new().small().color(p.muted_foreground))
                })
                .child(words)
                .into_any_element()
        }));
        let title = match is_empty {
            true => "Choose a Folder\u{2026}",
            false => "Choose Another Folder\u{2026}",
        };
        let other = Button::new("other-folder")
            .cursor_pointer()
            .small()
            .label(title)
            .disabled(self.is_making)
            .on_click(cx.listener(|this, _, window, cx| {
                let sheet = cx.weak_entity();
                let machine = this.looker.machine.clone();
                let home = this.looker.home.clone();
                let at = this.folder.as_ref().and_then(|folder| parent(&folder.path));
                let then = move |folder: MachineFolder, _: &mut Window, cx: &mut App| {
                    _ = sheet.update(cx, |sheet, cx| {
                        sheet.added = Some(folder.clone());
                        sheet.folder = Some(folder);
                        cx.notify();
                    });
                };
                choose_folder(&this.store, &machine, at, home, window, cx, then);
            }));
        #[cfg(all(test, feature = "test-support"))]
        let other = other.debug_selector(|| "other folder".into());
        rows.push(h_flex().pt(px(6.)).child(other).into_any_element());
        rows
    }
}

fn small_heading(words: String, p: &Palette) -> Div {
    div()
        .text_size(side_rows::words(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.muted_foreground)
        .child(words)
}

impl Render for NewProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let sheet = cx.weak_entity();
        let tiles = where_tiles(
            &self.store,
            Some(&self.looker.machine),
            &p,
            cx,
            move |machine, window, cx| {
                _ = sheet.update(cx, |sheet, cx| match machine {
                    Some(machine) => sheet.go_to(machine, cx),
                    None => {
                        window.close_dialog(cx);
                        let (view, store) = (sheet.view.clone(), sheet.store.clone());
                        window.defer(cx, move |window, cx| {
                            if let Some(view) = view.upgrade() {
                                crate::new_in::open_sources(view, &store, window, cx);
                            }
                        });
                    }
                });
            },
        );
        let machine = self.store.read(cx).other_machines.get(&self.looker.machine);
        let name = machine.map_or_else(String::new, |m| m.name.to_uppercase());
        let problem = machine.and_then(|m| said::as_a_place(m, now_ms()).1);
        let (may_be_there, needs_folder) = (
            machine.is_some() && problem.is_none(),
            machine.is_some_and(|m| m.needs_folder),
        );
        let about = match needs_folder {
            true => format!("FOLDER ON {name}"),
            false => format!("FOLDER ON {name} (OPTIONAL)"),
        };
        let may_make = self.may_make(cx);
        let create = Button::new("create")
            .cursor_pointer()
            .primary()
            .label(if self.is_making {
                "Creating\u{2026}"
            } else {
                "Create"
            })
            .disabled(!may_make)
            .on_click(cx.listener(|this, _, window, cx| this.make(window, cx)));
        #[cfg(all(test, feature = "test-support"))]
        let create = create.debug_selector(|| "create there".into());
        let folders = may_be_there.then(|| self.folders(&p, cx));
        v_flex()
            .gap(px(22.))
            .child(Input::new(&self.name))
            .children(tiles.map(|tiles| {
                v_flex()
                    .gap(px(8.))
                    .child(small_heading("WHERE IT LIVES".into(), &p))
                    .child(tiles)
            }))
            .children(folders.map(|folders| {
                v_flex()
                    .gap(px(4.))
                    .child(small_heading(about, &p).pb(px(4.)))
                    .children(folders)
            }))
            .children(self.problem.clone().or(problem).map(|why| {
                div()
                    .text_size(side_rows::words(12.5))
                    .text_color(p.red)
                    .child(why)
            }))
            .child(
                h_flex()
                    .gap(px(10.))
                    .justify_end()
                    .child(
                        Button::new("cancel")
                            .cursor_pointer()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(create),
            )
    }
}

#[cfg(test)]
mod paths {
    use super::*;

    #[test]
    fn a_way_is_told_from_the_home_folder_or_the_disk() {
        let names = |to, home| {
            let way = way(to, Some(home));
            way.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert_eq!(
            names("/Users/a/code/app", "/Users/a"),
            ["Disk", "Home", "code", "app"]
        );
        assert_eq!(names("/srv/www", "/Users/a"), ["Disk", "srv", "www"]);
        assert_eq!(names("/", "/Users/a"), ["Disk"]);
        assert_eq!(
            names("/Users/a/1/2/3/4/5", "/Users/a"),
            ["Disk", "Home", "3", "4", "5"]
        );
        assert_eq!(
            names("C:\\Users\\a\\code", "C:\\Users\\a"),
            ["Home", "code"]
        );
        assert_eq!(names("D:\\work", "C:\\Users\\a"), ["Disk", "work"]);
        // Whatever it is, it ends.
        assert_eq!(names("", "/Users/a"), ["Disk"]);
        assert_eq!(names("////", "/Users/a"), ["Disk"]);
    }

    #[test]
    fn a_path_is_shortened_only_within_the_home_folder() {
        assert_eq!(short("/Users/a/code", Some("/Users/a")), "~/code");
        assert_eq!(short("/Users/abc", Some("/Users/a")), "/Users/abc");
        assert_eq!(parent("/code"), Some("/".into()));
        assert_eq!(parent("C:\\code"), Some("C:\\".into()));
        assert_eq!((parent("/"), parent("C:\\")), (None, None));
    }
}
