// Changed for Aere Agents: new here.
//! Picking a folder by its name: a field, under it the folders worked in last, and with words typed every folder with them in its name. The menu of
//! a new chat's folder line; and in the New project sheet the way to a folder that is on another computer.

use crate::press::ClaimsPress as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{FoundFolder, Request, Response, folder_name};
use std::collections::HashSet;
use std::time::Duration;

/// So many folders stand in the list at most.
const MOST: usize = 6;
/// The person is still typing.
const PAUSE: Duration = Duration::from_millis(120);
/// One letter is in too many names.
const FEWEST: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum FolderSearchEvent {
    /// This one, or none.
    Pick(Option<String>),
    /// The system's own panel is to show.
    Browse,
    Close,
}

pub struct FolderSearch {
    store: Entity<AppStore>,
    field: Entity<InputState>,
    /// The one the chat works in now: `Some(None)`, in none. Without it there is no "No folder" and nothing recent.
    now: Option<Option<String>>,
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
    asking: Option<Task<()>>,
    looking: Option<Task<()>>,
    _typed: Subscription,
}

#[derive(Clone, PartialEq, Debug)]
enum Row {
    None,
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
            InputEvent::PressEnter { .. } => this.pick(this.at, cx),
            _ => {}
        });
        Self {
            store,
            field,
            now: None,
            recent: vec![],
            known: vec![],
            found: vec![],
            problem: None,
            found_for: String::new(),
            at: 0,
            asking: None,
            looking: None,
            _typed: typed,
        }
    }

    /// The list opens, for a chat that works in `now`.
    pub fn opens(&mut self, now: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        (self.recent, self.known) = (store.recent_folders(), store.projects_folders());
        let is_here = !store.is_elsewhere();
        self.now = Some(now);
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

    /// The chat works in `now` meanwhile.
    pub fn works_in(&mut self, now: Option<String>, cx: &mut Context<Self>) {
        if self.now.as_ref() != Some(&now) {
            self.now = Some(now);
            cx.notify();
        }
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
        rows(
            self.now.is_some(),
            &self.recent,
            &self.known,
            &self.found,
            &self.words(cx),
            !self.store.read(cx).is_elsewhere(),
        )
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        cx.emit(match self.rows(cx).into_iter().nth(at) {
            Some(Row::None) => FolderSearchEvent::Pick(None),
            Some(Row::Folder(path)) => FolderSearchEvent::Pick(Some(path)),
            Some(Row::Browse) => FolderSearchEvent::Browse,
            None => return,
        });
    }

    fn row(
        &self,
        ix: usize,
        row: &Row,
        is_alone: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (title, detail, icon) = match row {
            Row::None => ("No folder".into(), None, None),
            Row::Folder(path) if is_path(&self.words(cx)) => {
                (path.clone(), None, Some(IconName::Folder))
            }
            Row::Folder(path) => (
                folder_name(path).to_owned(),
                (!is_alone).then(|| crate::workspace::tilde_path_str(path)),
                Some(IconName::Folder),
            ),
            Row::Browse => ("Open a Folder…".into(), None, None),
        };
        let is_on = match (row, &self.now) {
            (Row::None, Some(now)) => now.is_none(),
            (Row::Folder(path), Some(Some(now))) => path == now,
            _ => false,
        };
        let hint: Option<SharedString> = match row {
            Row::Folder(path) if is_alone => Some(crate::workspace::tilde_path_str(path).into()),
            _ => None,
        };
        h_flex()
            .id(("folder-row", ix))
            .w_full()
            .h(px(30.))
            .px(px(8.))
            .gap(px(8.))
            .items_center()
            .rounded(px(7.))
            .cursor_pointer()
            .when(ix == self.at, |d| d.bg(p.hover))
            // The pointer and the arrow keys move the same mark.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.at != ix {
                    this.at = ix;
                    cx.notify();
                }
            }))
            .child(div().w(px(14.)).flex_none().when(is_on, |d| {
                d.child(Icon::new(IconName::Check).xsmall().text_color(p.red))
            }))
            .children(icon.map(|icon| Icon::new(icon).xsmall().text_color(p.muted_foreground)))
            .child(
                div()
                    .flex_none()
                    .max_w(px(210.))
                    .truncate()
                    .text_sm()
                    .when(is_on, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(title),
            )
            .children(detail.map(|path| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(p.muted_foreground)
                    .child(path)
            }))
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

fn rows(
    is_menu: bool,
    recent: &[String],
    known: &[String],
    found: &[String],
    words: &str,
    can_browse: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    if words.is_empty() {
        if is_menu {
            rows.push(Row::None);
            rows.extend(recent.iter().cloned().map(Row::Folder));
        }
    } else {
        let small = plain(words);
        let known = (recent.iter().chain(known))
            .filter(|path| is_menu && plain(folder_name(path)).contains(&small));
        for path in known.chain(found) {
            let row = Row::Folder(path.clone());
            if rows.len() < MOST && !rows.contains(&row) {
                rows.push(row);
            }
        }
    }
    if is_menu && can_browse {
        rows.push(Row::Browse);
    }
    rows
}

impl Render for FolderSearch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let rows = self.rows(cx);
        self.at = self.at.min(rows.len().saturating_sub(1));
        let words = self.words(cx);
        let folders = rows.iter().filter_map(|row| match row {
            Row::Folder(path) => Some(folder_name(path)),
            _ => None,
        });
        let names: Vec<&str> = folders.collect();
        let is_nothing =
            names.is_empty() && self.found_for == words && words.chars().count() >= FEWEST;
        let nothing = is_nothing.then(|| match &self.problem {
            Some(problem) => problem.clone(),
            None => "No folders found".into(),
        });
        let last = rows.len().saturating_sub(1);
        let mut list = v_flex().p(px(5.));
        for (ix, row) in rows.iter().enumerate() {
            let is_alone = match row {
                Row::Folder(path) => {
                    let name = folder_name(path);
                    names.iter().filter(|it| **it == name).count() == 1
                }
                _ => true,
            };
            if *row == Row::Browse && last > 0 {
                list = list.child(div().h(px(1.)).mx(px(8.)).my(px(4.)).bg(p.border));
            }
            list = list.child(self.row(ix, row, is_alone, &p, cx));
        }
        let is_menu = self.now.is_some();
        v_flex()
            .map(|d| if is_menu { d.w(px(300.)) } else { d.w_full() })
            .capture_key_down(
                cx.listener(move |this, event: &gpui_kit::KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "down" => this.at = (this.at + 1).min(last),
                        "up" => this.at = this.at.saturating_sub(1),
                        "escape" => cx.emit(FolderSearchEvent::Close),
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(Input::new(&self.field).small().appearance(false)),
            )
            .when_some(nothing, |d, nothing| {
                d.child(
                    div()
                        .px(px(14.))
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

    #[test]
    fn a_new_chats_menu_has_no_folder_the_last_ones_and_the_panel() {
        let recent = all(&["/h/site", "/h/app"]);
        // The projects' folders aren't in the way: they are found by name.
        let known = all(&["/h/papers"]);
        let shown = rows(true, &recent, &known, &[], "", true);
        assert_eq!(
            shown,
            [Row::None, folder("/h/site"), folder("/h/app"), Row::Browse]
        );
        // On another computer there is no panel to open.
        assert_eq!(rows(true, &[], &[], &[], "", false), [Row::None]);
    }

    #[test]
    fn words_find_what_was_used_first_and_each_once() {
        let recent = all(&["/h/Site", "/h/app"]);
        let found = all(&["/h/old/site", "/h/Site", "/h/website"]);
        let known = all(&["/h/Site", "/h/new/SITE"]);
        let shown = rows(true, &recent, &known, &found, "site", true);
        let folders = [
            folder("/h/Site"),
            folder("/h/new/SITE"),
            folder("/h/old/site"),
            folder("/h/website"),
        ];
        assert_eq!(shown[..4], folders);
        assert_eq!(shown[4..], [Row::Browse]);
        let many: Vec<String> = (0..20).map(|n| format!("/h/{n}/site")).collect();
        assert_eq!(
            rows(true, &recent, &[], &many, "site", true).len(),
            MOST + 1
        );
        let cafe = all(&["/h/Café"]);
        let shown = rows(true, &cafe, &[], &[], "cafe", false);
        assert_eq!(shown, [folder("/h/Café")]);
    }

    #[test]
    fn outside_of_a_menu_there_is_only_what_is_found() {
        let recent = all(&["/h/site"]);
        assert!(rows(false, &recent, &[], &[], "", true).is_empty());
        let found = all(&["/there/site"]);
        assert_eq!(
            rows(false, &recent, &recent, &found, "site", true),
            [folder("/there/site")]
        );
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
