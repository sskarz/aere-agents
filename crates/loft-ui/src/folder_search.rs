// Changed for Aere Agents: new here.
//! Picking a folder by its name: a field, under it the folders worked in last, and with words typed every folder with them in its name. Behind the +
//! of the message box, with the chat's own folders on top; and in the New project sheet the way to a folder that is on another computer.

use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{FoundFolder, Request, Response, folder_name};
use std::collections::HashSet;
use std::time::Duration;

/// So many folders stand in the list at most.
const MOST: usize = 6;
/// How high a menu's rows are.
pub(crate) const ROW: f32 = 34.;
/// How wide a menu of folders is.
pub(crate) const WIDE: f32 = 300.;
/// One that joined comes in.
const COMES_IN: Duration = Duration::from_millis(240);
/// The person is still typing.
const PAUSE: Duration = Duration::from_millis(120);
/// One letter is in too many names.
const FEWEST: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum FolderSearchEvent {
    Pick(String),
    /// One of the chat's own: what can be done with it.
    Open(String),
    /// To what was there before the list.
    Back,
    /// The system's own panel is to show.
    Browse,
    Close,
}

/// A folder that the chat has.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Own {
    pub path: String,
    /// How it is worked on, where there is a choice.
    pub detail: Option<&'static str>,
    /// It joins, or goes, once the agent is done.
    pub waits: bool,
    /// It was taken out, and the agent has it still: a press keeps it.
    pub leaves: bool,
}

pub struct FolderSearch {
    store: Entity<AppStore>,
    field: Entity<InputState>,
    /// It is a menu: without words it has what was used last, and the way to the system's panel.
    is_menu: bool,
    /// The chat's, and those of its project, which are no news to it.
    own: Vec<Own>,
    its_projects: Vec<String>,
    /// The chat's when the list opened: one that joined since comes in.
    had: HashSet<String>,
    recent: Vec<String>,
    /// The projects' folders: offered once their name is typed.
    known: Vec<String>,
    found: Vec<String>,
    /// Why nothing could be looked for.
    problem: Option<SharedString>,
    /// The words `found` is for.
    found_for: String,
    /// Which row the arrow keys are on.
    at: usize,
    /// Return takes that one.
    is_marked: bool,
    asking: Option<Task<()>>,
    looking: Option<Task<()>>,
    _typed: Subscription,
}

#[derive(Clone, PartialEq, Debug)]
enum Row {
    Own(String),
    Folder(String),
    Browse,
}

impl EventEmitter<FolderSearchEvent> for FolderSearch {}

impl Focusable for FolderSearch {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }
}

impl FolderSearch {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Search folders"));
        let typed = cx.subscribe_in(&field, window, |this, _, event, _, cx| match event {
            InputEvent::Change => this.typed(cx),
            InputEvent::PressEnter { .. } if this.is_marked => this.pick(this.at, cx),
            _ => {}
        });
        Self {
            store,
            field,
            is_menu: false,
            own: vec![],
            its_projects: vec![],
            had: HashSet::new(),
            recent: vec![],
            known: vec![],
            found: vec![],
            problem: None,
            found_for: String::new(),
            at: 0,
            is_marked: true,
            asking: None,
            looking: None,
            _typed: typed,
        }
    }

    /// The list opens as a menu, for a chat that has these.
    pub(crate) fn opens(&mut self, own: Vec<Own>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        (self.recent, self.known) = (store.recent_folders(), store.projects_folders());
        let is_here = !store.is_elsewhere();
        (self.is_menu, self.is_marked) = (true, true);
        self.had = own.iter().map(|folder| folder.path.clone()).collect();
        self.own = own;
        self.clear(window, cx);
        if is_here {
            self.leaves_out_what_is_gone(cx);
        }
    }

    /// (A disk that sleeps takes its time: not while the list opens.)
    fn leaves_out_what_is_gone(&mut self, cx: &mut Context<Self>) {
        let folders: Vec<String> = self.recent.iter().chain(&self.known).cloned().collect();
        let look = cx.background_spawn(async move {
            let gone = folders
                .into_iter()
                .filter(|f| !std::path::Path::new(f).is_dir());
            gone.collect::<HashSet<String>>()
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let gone = look.await;
            if gone.is_empty() {
                return;
            }
            _ = this.update(cx, |this, cx| {
                let on = this.rows(cx).get(this.at).cloned();
                this.recent.retain(|folder| !gone.contains(folder));
                this.known.retain(|folder| !gone.contains(folder));
                this.stays_on(on, cx);
            });
        }));
    }

    /// What the chat has meanwhile, and what its project has.
    pub(crate) fn has(&mut self, own: Vec<Own>, its_projects: Vec<String>, cx: &mut Context<Self>) {
        if self.own != own || self.its_projects != its_projects {
            let on = self.rows(cx).get(self.at).cloned();
            (self.own, self.its_projects) = (own, its_projects);
            self.stays_on(on, cx);
        }
    }

    /// The list stays, for one more. Return takes none before there is a word
    /// or a move: it may only be pressed twice.
    pub(crate) fn was_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(window, cx);
        self.is_marked = false;
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = None;
        self.problem = None;
        self.found.clear();
        self.found_for.clear();
        self.at = 0;
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.focus(window, cx);
        });
        cx.notify();
    }

    fn words(&self, cx: &App) -> String {
        self.field.read(cx).value().trim().to_owned()
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        self.at = 0;
        self.problem = None;
        let words = self.words(cx);
        self.is_marked |= !words.is_empty();
        cx.notify();
        if is_path(&words) {
            // It is looked at when it is picked.
            self.found = vec![words.clone()];
            self.found_for = words;
            self.asking = None;
            return;
        }
        if words.chars().count() < FEWEST {
            self.found.clear();
            self.found_for = words;
            self.asking = None;
            return;
        }
        // (Until the answer is there, what was found before and still fits: Return takes the first row.)
        let small = plain(&words);
        (self.found).retain(|path| plain(folder_name(path)).contains(&small));
        self.asking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            _ = this.update(cx, |this, cx| {
                let ask = Request::FindFolders {
                    name: words.clone(),
                };
                let store = this.store.clone();
                request_in(&store, ask, cx, move |this: &mut Self, answer, cx| {
                    if this.words(cx) != words {
                        return;
                    }
                    let found = match answer {
                        Ok(Response::Folders { folders }) => folders,
                        Ok(_) => vec![],
                        Err(err) => {
                            // (A browser may not look through a computer's folders, only name one.)
                            this.problem = Some(match crate::host::IS_WEB {
                                true => "Type the folder's full path".into(),
                                false => err.message.into(),
                            });
                            vec![]
                        }
                    };
                    this.has_found(words, found, cx);
                });
            });
        }));
    }

    fn has_found(&mut self, words: String, found: Vec<FoundFolder>, cx: &mut Context<Self>) {
        // (The one the arrow keys went to stays. Else Return takes the first.)
        let kept = (self.at > 0)
            .then(|| self.rows(cx).get(self.at).cloned())
            .flatten();
        self.found = found.into_iter().map(|folder| folder.path).collect();
        self.found_for = words;
        self.stays_on(kept, cx);
    }

    fn stays_on(&mut self, row: Option<Row>, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let there = row.and_then(|row| rows.iter().position(|it| *it == row));
        self.at = there.unwrap_or(0);
        cx.notify();
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        Offers {
            is_menu: self.is_menu,
            own: self.own.iter().map(|folder| &folder.path).collect(),
            its_projects: &self.its_projects,
            recent: &self.recent,
            known: &self.known,
            found: &self.found,
            can_browse: !self.store.read(cx).is_elsewhere(),
        }
        .rows(&self.words(cx))
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        cx.emit(match self.rows(cx).into_iter().nth(at) {
            Some(Row::Own(path)) => FolderSearchEvent::Open(path),
            Some(Row::Folder(path)) => FolderSearchEvent::Pick(path),
            Some(Row::Browse) => FolderSearchEvent::Browse,
            None => return,
        });
    }

    fn row(
        &self,
        ix: usize,
        row: &Row,
        is_alone: bool,
        is_path_words: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let own = match row {
            Row::Own(path) => self.own.iter().find(|folder| folder.path == *path),
            _ => None,
        };
        let waits = own.is_some_and(|folder| folder.waits);
        let full = |path: &str| crate::workspace::tilde_path_str(path);
        let (title, detail, icon) = match row {
            Row::Own(path) => {
                let detail = own.and_then(|own| own.detail).map(str::to_owned);
                let icon = match waits {
                    true => IconName::Folder,
                    false => IconName::Check,
                };
                (folder_name(path).to_owned(), detail, icon)
            }
            Row::Folder(path) if is_path_words => (path.clone(), None, IconName::Folder),
            // Where it is; all of that where the name alone could be another's.
            Row::Folder(path) => {
                let above = std::path::Path::new(path).parent();
                let above = above.map(|above| above.to_string_lossy().into_owned());
                let above = above.map(|above| match is_alone && self.is_menu {
                    true => folder_name(&above).to_owned(),
                    false => full(&above),
                });
                let above = above.filter(|_| !is_alone || self.is_menu);
                (folder_name(path).to_owned(), above, IconName::Folder)
            }
            Row::Browse => ("Open a Folder…".into(), None, IconName::FolderOpen),
        };
        let hint: Option<SharedString> = match row {
            Row::Own(path) | Row::Folder(path) => Some(full(path).into()),
            Row::Browse => None,
        };
        let name = title.clone();
        let is_in = own.is_some() && !waits;
        let ink = match waits {
            true => p.muted_foreground,
            false => p.foreground,
        };
        h_flex()
            .id(("folder-row", ix))
            .debug_selector(move || format!("folder row {name}"))
            .role(gpui_kit::Role::MenuItem)
            .aria_label(title.clone())
            .w_full()
            .h(px(if self.is_menu { ROW } else { 30. }))
            .px(px(if self.is_menu { 10. } else { 8. }))
            .gap(px(if self.is_menu { 11. } else { 8. }))
            .items_center()
            .rounded(px(9.))
            .border(px(1.4))
            .border_color(gpui_kit::transparent_black())
            // (It isn't in yet.)
            .when(waits, |d| {
                d.border_dashed().border_color(p.muted_foreground)
            })
            .text_color(ink)
            .cursor_pointer()
            .when(ix == self.at && self.is_marked, |d| d.bg(p.hover))
            .has_mark(ix == self.at && self.is_marked, title.clone())
            // The pointer and the arrow keys move the same mark.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.at != ix || !this.is_marked {
                    (this.at, this.is_marked) = (ix, true);
                    cx.notify();
                }
            }))
            .child(Icon::new(icon).size(px(16.)).text_color(match is_in {
                true => p.red,
                false if self.is_menu => ink,
                false => p.muted_foreground,
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .map(|d| match self.is_menu {
                        true => d.text_size(px(13.5)).font_weight(FontWeight::MEDIUM),
                        false => d.text_sm(),
                    })
                    .child(title),
            )
            .children(detail.map(|said| {
                div()
                    .flex_none()
                    .max_w(px(150.))
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(p.muted_foreground)
                    .child(said)
            }))
            .when(own.is_some_and(|own| !own.leaves), |d| {
                d.child(Icon::new(IconName::ChevronRight).size(px(12.)))
            })
            .when_some(hint, |d, hint| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
                })
            })
            .claims_press()
            .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
    }
}

/// Without capitals and accents, as the engine compares names.
fn plain(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    use unicode_normalization::{UnicodeNormalization as _, char::is_combining_mark};
    (text.nfd().filter(|c| !is_combining_mark(*c)))
        .flat_map(char::to_lowercase)
        .collect()
}

/// A path typed or pasted stands for itself.
fn is_path(words: &str) -> bool {
    let has_drive =
        matches!(words.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic());
    words.starts_with(['/', '~']) || words.starts_with(r"\\") || has_drive
}

/// The arrow at the head of a menu's page.
pub(crate) fn back_button(p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover = p.hover;
    h_flex()
        .id("back")
        .debug_selector(|| "menu back".into())
        .role(gpui_kit::Role::Button)
        .aria_label("Back")
        .flex_none()
        .size(px(32.))
        .justify_center()
        .items_center()
        .rounded(px(9.))
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .claims_press()
        .child(Icon::new(IconName::ChevronLeft).size(px(16.)))
}

/// What the list is made of.
struct Offers<'a> {
    is_menu: bool,
    own: Vec<&'a String>,
    its_projects: &'a [String],
    recent: &'a [String],
    known: &'a [String],
    found: &'a [String],
    can_browse: bool,
}

impl Offers<'_> {
    /// The chat's own folders, the others, and the system's panel.
    fn rows(&self, words: &str) -> Vec<Row> {
        let small = plain(words);
        let fits = |path: &str| plain(folder_name(path)).contains(&small);
        let own = self.own.iter().filter(|path| fits(path));
        let mut rows: Vec<Row> = own.map(|path| Row::Own((*path).clone())).collect();
        let most = rows.len() + MOST;
        let (recent, known): (&[String], &[String]) = match (self.is_menu, words) {
            (false, _) => (&[], &[]),
            // (The projects' folders aren't in the way: they are found by name.)
            (true, "") => (self.recent, &[]),
            (true, _) => (self.recent, self.known),
        };
        let known = recent.iter().chain(known).filter(|path| fits(path));
        let found: &[String] = if words.is_empty() { &[] } else { self.found };
        let mut seen: HashSet<&str> = HashSet::with_capacity(MOST);
        for path in known.chain(found) {
            if rows.len() >= most {
                break;
            }
            let has = self.own.contains(&path) || self.its_projects.contains(path);
            if !has && seen.insert(path.as_str()) {
                rows.push(Row::Folder(path.clone()));
            }
        }
        if self.is_menu && self.can_browse {
            rows.push(Row::Browse);
        }
        rows
    }
}

impl Render for FolderSearch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let rows = self.rows(cx);
        self.at = self.at.min(rows.len().saturating_sub(1));
        let words = self.words(cx);
        let is_path_words = is_path(&words);
        let folders = rows.iter().filter_map(|row| match row {
            Row::Folder(path) => Some(folder_name(path)),
            _ => None,
        });
        let names: Vec<&str> = folders.collect();
        let has_none = !rows.iter().any(|row| *row != Row::Browse);
        let is_nothing = has_none && self.found_for == words && words.chars().count() >= FEWEST;
        let nothing = is_nothing.then(|| match &self.problem {
            Some(problem) => problem.clone(),
            None => "No folders found".into(),
        });
        let last = rows.len().saturating_sub(1);
        let mut list = v_flex().p(px(if self.is_menu { 6. } else { 5. }));
        let own = rows.iter().filter(|row| matches!(row, Row::Own(_))).count();
        for (ix, row) in rows.iter().enumerate() {
            let is_alone = match row {
                Row::Folder(path) => {
                    let name = folder_name(path);
                    names.iter().filter(|it| **it == name).count() == 1
                }
                _ => true,
            };
            // (After the chat's own, and before the panel.)
            if (*row == Row::Browse && last > 0) || (own > 0 && ix == own && ix < last) {
                list = list.child(div().h(px(1.)).mx(px(10.)).my(px(5.)).bg(p.border));
            }
            let shown = self.row(ix, row, is_alone, is_path_words, &p, cx);
            list = list.child(match row {
                Row::Own(path) if !self.had.contains(path) => shown
                    .with_animation(
                        SharedString::from(format!("joins {path}")),
                        Animation::new(COMES_IN),
                        |d, along| d.opacity(along),
                    )
                    .into_any_element(),
                _ => shown.into_any_element(),
            });
        }
        let is_menu = self.is_menu;
        let field = Input::new(&self.field).small().appearance(false);
        v_flex()
            .map(|d| if is_menu { d.w(px(WIDE)) } else { d.w_full() })
            .capture_key_down(
                cx.listener(move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "down" | "up" if !this.is_marked => this.is_marked = true,
                        "down" => this.at = (this.at + 1).min(last),
                        "up" => this.at = this.at.saturating_sub(1),
                        "escape" => cx.emit(FolderSearchEvent::Close),
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(div().border_b_1().border_color(p.border).map(|d| {
                match is_menu {
                    true => d.mx(px(6.)).pt(px(5.)).pb(px(1.)).child(
                        h_flex()
                            .child(back_button(&p).on_click(
                                cx.listener(|_, _, _, cx| cx.emit(FolderSearchEvent::Back)),
                            ))
                            .child(div().flex_1().min_w_0().child(field)),
                    ),
                    false => d.px(px(8.)).py(px(6.)).child(field),
                }
            }))
            .when_some(nothing, |d, nothing| {
                d.child(
                    div()
                        .px(px(if is_menu { 16. } else { 14. }))
                        .pt(px(10.))
                        .pb(px(4.))
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(nothing),
                )
            })
            .when(!rows.is_empty(), |d| d.child(list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    fn folder(path: &str) -> Row {
        Row::Folder(path.to_owned())
    }

    fn own(path: &str) -> Row {
        Row::Own(path.to_owned())
    }

    const NONE: Offers = Offers {
        is_menu: true,
        own: vec![],
        its_projects: &[],
        recent: &[],
        known: &[],
        found: &[],
        can_browse: true,
    };

    #[test]
    fn a_chats_menu_has_its_own_the_last_ones_and_the_panel() {
        let recent = all(&["/h/site", "/h/app", "/h/Kettles", "/h/mails"]);
        // The projects' folders aren't in the way: they are found by name.
        let known = all(&["/h/papers"]);
        let (has, its_projects) = (all(&["/h/mails", "/h/old"]), all(&["/h/Kettles"]));
        let menu = Offers {
            own: has.iter().collect(),
            its_projects: &its_projects,
            recent: &recent,
            known: &known,
            ..NONE
        };
        let site = [folder("/h/site"), folder("/h/app"), Row::Browse];
        let shown = [vec![own("/h/mails"), own("/h/old")], site.to_vec()];
        assert_eq!(menu.rows(""), shown.concat());
        // Typed words are looked for among its own too.
        assert_eq!(menu.rows("OLD"), [own("/h/old"), Row::Browse]);
        assert_eq!(menu.rows("kett"), [Row::Browse], "the project has it");
        assert_eq!(menu.rows("pap"), [folder("/h/papers"), Row::Browse]);
        // On another computer there is no panel to open.
        let there = Offers {
            can_browse: false,
            ..NONE
        };
        assert_eq!(there.rows(""), []);
    }

    #[test]
    fn words_find_what_was_used_first_and_each_once() {
        let recent = all(&["/h/Site", "/h/app"]);
        let found = all(&["/h/old/site", "/h/Site", "/h/website"]);
        let known = all(&["/h/Site", "/h/new/SITE"]);
        let menu = Offers {
            recent: &recent,
            known: &known,
            found: &found,
            ..NONE
        };
        let folders = [
            folder("/h/Site"),
            folder("/h/new/SITE"),
            folder("/h/old/site"),
            folder("/h/website"),
            Row::Browse,
        ];
        assert_eq!(menu.rows("site"), folders);
        let many: Vec<String> = (0..20).map(|n| format!("/h/{n}/site")).collect();
        let menu = Offers {
            recent: &recent,
            found: &many,
            ..NONE
        };
        assert_eq!(menu.rows("site").len(), MOST + 1);
        let cafe = all(&["/h/Café"]);
        let menu = Offers {
            recent: &cafe,
            ..NONE
        };
        assert_eq!(menu.rows("cafe")[0], folder("/h/Café"));
    }

    #[test]
    fn outside_of_a_menu_there_is_only_what_is_found() {
        let (recent, found) = (all(&["/h/site"]), all(&["/there/site"]));
        let sheet = Offers {
            is_menu: false,
            recent: &recent,
            known: &recent,
            found: &found,
            ..NONE
        };
        assert_eq!(sheet.rows(""), []);
        assert_eq!(sheet.rows("site"), [folder("/there/site")]);
    }

    #[test]
    fn a_path_is_told_from_a_name() {
        for path in ["/a", "~/code", r"C:\code", "d:/code", r"\\nas\code"] {
            assert!(is_path(path), "{path}");
        }
        for name in ["", "site", "c:", "a/b", "ab:/c"] {
            assert!(!is_path(name), "{name}");
        }
    }
}
