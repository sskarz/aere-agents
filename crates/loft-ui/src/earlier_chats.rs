// Added for Aere Agents.
//! The clock over the chat: the agent's own earlier chats, also those from its terminal, newest first. Typing searches them, one
//! picked goes on here, a right-click renames one or takes it off the list.

use crate::press::ClaimsPress as _;
use crate::store::{AppStore, request_in};
use crate::theme::{self, Palette};
use crate::workspace::{WorkspaceView, confirm_delete, harness_name, tilde_path_str};
use crate::{ink, items};
use aere_ink::Corners;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    Icon, Sizable as _, VirtualListScrollHandle, WindowExt as _, h_flex, v_flex, v_virtual_list,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, ScrollStrategy,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, size,
};
use loft_protocol::{
    EarlierChat, EarlierPage, ErrorBody, ErrorCode, HarnessId, Request, Response, ThreadId,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

const LEAST_WIDTH: f32 = 200.;
const LEAST_WIDTH_SEARCHING: f32 = 264.;
const MOST_WIDTH: f32 = 320.;
const MOST_HEIGHT: f32 = 380.;
/// Over the first row and under the last.
const MARGIN: f32 = 5.;
/// Under the list, for the sheet's own line.
const LINES: f32 = 3.;
/// The room the search field takes.
const SEARCH: f32 = 40.;
const TITLE: f32 = 12.5;
const DETAIL: f32 = 10.5;
const NOTE_LINE: f32 = 14.;
/// How long a title is in the list, and in what is said about it.
const TITLE_CHARS: usize = 60;
const SAID_CHARS: usize = 32;
/// While searching, pages are asked for by themselves until so many are found, but no more than this many for one search.
const ENOUGH_FOUND: usize = 9;
const PAGES_A_SEARCH: usize = 20;
/// How long a deleted chat can be brought back.
const UNDO: Duration = Duration::from_secs(8);

/// The toast of a deleted chat.
struct DeletedToast;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    More,
    Again,
}

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Margin,
    Heading,
    /// Which of `chats`.
    Chat(usize),
    Note(SharedString),
    Press(Press),
}

pub(crate) struct EarlierChats {
    store: Entity<AppStore>,
    /// The person's words in it search the list. It has the keys while the list is open, but shows only once something is typed.
    search: Entity<InputState>,
    is_open: bool,
    /// The agent whose chats these are, and the chat it was asked from.
    harness: HarnessId,
    from: Option<ThreadId>,
    chats: Vec<EarlierChat>,
    next: Option<String>,
    /// The first page came.
    is_listed: bool,
    loading: bool,
    error: Option<SharedString>,
    /// What didn't come is what follows, not the first page.
    more_failed: bool,
    /// Counts what is asked, so that an answer to an older question is dropped.
    asked: usize,
    /// Pages asked for by this search.
    searched: usize,
    /// The one that is being opened.
    opening: Option<String>,
    /// Agents that can't say what they keep.
    list_none: HashSet<HarnessId>,
    /// Which row the arrow keys are on.
    keyed: Option<usize>,
    rows: Vec<Row>,
    sizes: Rc<Vec<Size<Pixels>>>,
    width: Pixels,
    /// The rows no longer say what there is.
    is_stale: bool,
    /// How wide each chat's words are.
    widths: HashMap<String, f32>,
    scroll: VirtualListScrollHandle,
    /// The menu of a row, while it is open.
    row_menu: Option<Subscription>,
    _subs: Vec<Subscription>,
}

impl EarlierChats {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subs = vec![
            cx.subscribe_in(&search, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.keyed = None;
                    this.searched = 0;
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    this.changed(cx);
                    this.searches_on(cx);
                }
            }),
            // Another chat is open now, or another one is ticked.
            cx.observe(&store, |this, store, cx| {
                if this.is_open && store.read(cx).selected != this.from {
                    this.closes(cx);
                } else if this.is_open {
                    cx.notify();
                }
            }),
        ];
        EarlierChats {
            store,
            search,
            is_open: false,
            harness: HarnessId(String::new()),
            from: None,
            chats: Vec::new(),
            next: None,
            is_listed: false,
            loading: false,
            error: None,
            more_failed: false,
            asked: 0,
            searched: 0,
            opening: None,
            list_none: HashSet::new(),
            keyed: None,
            rows: Vec::new(),
            sizes: Rc::default(),
            width: px(LEAST_WIDTH),
            is_stale: true,
            widths: HashMap::new(),
            scroll: VirtualListScrollHandle::new(),
            row_menu: None,
            _subs: subs,
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.is_stale = true;
        cx.notify();
    }

    fn opens(
        &mut self,
        harness: HarnessId,
        from: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.harness != harness {
            self.harness = harness;
            self.chats.clear();
            self.widths.clear();
            self.is_listed = false;
        }
        self.from = Some(from);
        self.is_open = true;
        self.opening = None;
        self.keyed = None;
        self.row_menu = None;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        // What it said last time stays until it said what there is now.
        self.load(false, cx);
    }

    fn closes(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        self.row_menu = None;
        // What is still asked is for nobody.
        self.asked += 1;
        self.loading = false;
        cx.notify();
    }

    fn load(&mut self, more: bool, cx: &mut Context<Self>) {
        let after = self.next.clone().filter(|_| more);
        if more && (self.loading || after.is_none()) {
            return;
        }
        self.loading = true;
        self.error = None;
        self.more_failed = false;
        self.asked += 1;
        let asked = self.asked;
        let body = Request::EarlierChats {
            harness: self.harness.clone(),
            after,
        };
        request_in(&self.store, body, cx, move |this, answer, cx| {
            if this.asked == asked {
                this.loading = false;
                this.hears(more, answer, cx);
            }
        });
        self.changed(cx);
    }

    fn hears(&mut self, more: bool, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::EarlierChats { page }) => {
                let EarlierPage { chats, next } = page;
                if !more {
                    self.chats.clear();
                    self.widths.clear();
                }
                let known: HashSet<String> = self.chats.iter().map(|c| c.id.clone()).collect();
                let new = chats.into_iter().filter(|chat| !known.contains(&chat.id));
                self.chats.extend(new);
                // (The ones without a day last, in the agent's order.)
                self.chats
                    .sort_by_key(|chat| std::cmp::Reverse(chat.updated_at_ms));
                self.next = next;
                self.is_listed = true;
                // The rows moved under it.
                self.keyed = None;
            }
            Ok(_) => {}
            Err(err) => {
                if err.code == ErrorCode::Unsupported {
                    // (Its clock goes, and the list with it.)
                    self.list_none.insert(self.harness.clone());
                    self.closes(cx);
                    let store = self.store.clone();
                    store.update(cx, |store, cx| store.toast_error(err.message, cx));
                    return;
                }
                self.more_failed = more;
                self.error = Some(err.message.into());
            }
        }
        self.changed(cx);
        self.searches_on(cx);
    }

    /// Goes on asking while a search found little and there is more.
    fn searches_on(&mut self, cx: &mut Context<Self>) {
        let goes_on = !self.typed(cx).is_empty()
            && self.error.is_none()
            && !self.loading
            && self.next.is_some()
            && self.searched < PAGES_A_SEARCH
            && self.found(cx).len() < ENOUGH_FOUND;
        if goes_on {
            self.searched += 1;
            self.load(true, cx);
        }
    }

    fn typed(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_lowercase()
    }

    fn found(&self, cx: &App) -> Vec<usize> {
        let typed = self.typed(cx);
        let has = |words: &str| words.to_lowercase().contains(&typed);
        let is_found = |chat: &EarlierChat| {
            typed.is_empty()
                || has(&chat.title)
                || place(chat).is_some_and(|place| has(&place))
                || (chat.folder.as_deref()).is_some_and(|folder| !chat.own_folder && has(folder))
        };
        let found = self.chats.iter().enumerate();
        found
            .filter(|(_, c)| is_found(c))
            .map(|(ix, _)| ix)
            .collect()
    }

    fn rows_now(&self, cx: &App) -> Vec<Row> {
        let agent = harness_name(&self.harness);
        let mut rows = vec![Row::Margin, Row::Heading];
        let error = (self.error.iter())
            .flat_map(|error| [Row::Note(error.clone()), Row::Press(Press::Again)]);
        if self.error.is_some() && !self.more_failed {
            rows.extend(error);
        } else if !self.is_listed {
            rows.push(Row::Note(format!("Asking {agent} for its chats…").into()));
        } else {
            let found = self.found(cx);
            if found.is_empty() && self.next.is_none() {
                let none = if self.typed(cx).is_empty() {
                    "No earlier chats yet."
                } else {
                    "No match"
                };
                rows.push(Row::Note(none.into()));
            }
            rows.extend(found.into_iter().map(Row::Chat));
            if self.error.is_some() {
                rows.extend(error);
            } else if self.next.is_some() {
                rows.push(Row::Press(Press::More));
            }
        }
        rows.push(Row::Margin);
        rows
    }

    /// Makes the rows, and the list as wide as its widest one.
    fn lays_out(&mut self, window: &Window, cx: &App) {
        if !std::mem::take(&mut self.is_stale) {
            return;
        }
        self.rows = self.rows_now(cx);
        let now = now_ms();
        let wide = |words: &str, size: f32, weight: FontWeight| {
            let mut font = window.text_style().font();
            font.weight = weight;
            let run = gpui_kit::TextRun {
                len: words.len(),
                font,
                color: gpui_kit::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let text = window.text_system();
            f32::from(
                text.shape_line(words.to_owned().into(), px(size), &[run], None)
                    .width,
            )
        };
        let mut widest = if self.typed(cx).is_empty() {
            LEAST_WIDTH
        } else {
            LEAST_WIDTH_SEARCHING
        };
        for row in &self.rows {
            if widest >= MOST_WIDTH {
                break;
            }
            let words = match row {
                Row::Chat(ix) => {
                    let chat = &self.chats[*ix];
                    *self.widths.entry(chat.id.clone()).or_insert_with(|| {
                        let title = wide(&title(chat), TITLE, FontWeight::MEDIUM);
                        let detail = detail(chat, now);
                        let detail = detail.map(|d| wide(&d, DETAIL, FontWeight::NORMAL));
                        title.max(detail.unwrap_or(0.))
                    })
                }
                Row::Note(note) => wide(note, DETAIL, FontWeight::NORMAL),
                _ => continue,
            };
            widest = widest.max((words + 44.).ceil());
        }
        self.width = theme::popover_width(window, widest.min(MOST_WIDTH));
        let room = f32::from(self.width) - 20.;
        let heights = self.rows.iter().map(|row| match row {
            Row::Margin => MARGIN,
            Row::Heading => 24.,
            Row::Chat(ix) if detail(&self.chats[*ix], now).is_some() => 40.,
            Row::Chat(_) | Row::Press(_) => 28.,
            Row::Note(note) => {
                // (Its lines break at words, so they aren't quite full.)
                let lines = (wide(note, DETAIL, FontWeight::NORMAL) * 1.08 / room).ceil();
                lines.max(1.) * NOTE_LINE + 10.
            }
        });
        self.sizes = Rc::new(heights.map(|height| size(self.width, px(height))).collect());
    }

    fn can_be_picked(&self, row: usize, cx: &App) -> bool {
        match self.rows.get(row) {
            Some(Row::Chat(ix)) => !self.is_shown(&self.chats[*ix], cx),
            Some(Row::Press(_)) => true,
            _ => false,
        }
    }

    /// It is the chat on the screen.
    fn is_shown(&self, chat: &EarlierChat, cx: &App) -> bool {
        chat.thread.is_some() && chat.thread == self.store.read(cx).selected
    }

    fn moves(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows: Vec<usize> = (0..self.rows.len())
            .filter(|row| self.can_be_picked(*row, cx))
            .collect();
        let Some(last) = rows.len().checked_sub(1) else {
            return;
        };
        let at = (self.keyed).and_then(|keyed| rows.iter().position(|row| *row == keyed));
        let to = match at {
            Some(at) => at.saturating_add_signed(by).min(last),
            None if by > 0 => 0,
            None => last,
        };
        self.keyed = Some(rows[to]);
        self.scroll
            .scroll_to_item(rows[to], ScrollStrategy::Nearest);
        cx.notify();
    }

    fn enters(&mut self, cx: &mut Context<Self>) {
        // (The first one found, once something was typed.)
        let first = || {
            let mut rows = 0..self.rows.len();
            let is_typed = !self.typed(cx).is_empty();
            rows.find(|row| is_typed && self.can_be_picked(*row, cx))
        };
        if let Some(row) = self.keyed.or_else(first) {
            self.picks(row, cx);
        }
    }

    fn picks(&mut self, row: usize, cx: &mut Context<Self>) {
        match self.rows.get(row) {
            Some(Row::Chat(ix)) => self.reopens(self.chats[*ix].clone(), cx),
            Some(Row::Press(press)) => self.presses(*press, cx),
            _ => {}
        }
    }

    fn presses(&mut self, press: Press, cx: &mut Context<Self>) {
        let more = press == Press::More || self.more_failed;
        self.is_listed &= more;
        self.load(more, cx);
    }

    /// It goes on here: the chat it is already, or a new one with what was said in it.
    fn reopens(&mut self, chat: EarlierChat, cx: &mut Context<Self>) {
        if self.opening.is_some() || self.is_shown(&chat, cx) {
            return;
        }
        self.opening = Some(chat.id.clone());
        cx.notify();
        let body = Request::OpenEarlierChat {
            harness: self.harness.clone(),
            id: chat.id.clone(),
        };
        let from = self.store.read(cx).selected.clone();
        request_in(&self.store, body, cx, move |this, answer, cx| {
            // Another list, or the person closed it.
            let is_waited_for = this.opening.as_ref() == Some(&chat.id) && this.is_open;
            this.opening.take_if(|opening| *opening == chat.id);
            cx.notify();
            match answer {
                Ok(Response::Thread { thread }) => {
                    if is_waited_for && this.store.read(cx).selected == from {
                        this.closes(cx);
                        this.store
                            .update(cx, |store, cx| store.select_thread(thread.id, cx));
                    }
                }
                Ok(_) => {}
                Err(err) => this
                    .store
                    .update(cx, |store, cx| store.toast_error(err.message, cx)),
            }
        });
    }

    fn renames(&mut self, chat: &EarlierChat, name: String, cx: &mut Context<Self>) {
        let body = Request::RenameEarlierChat {
            harness: self.harness.clone(),
            id: chat.id.clone(),
            title: name,
        };
        request_in(&self.store, body, cx, |this, answer, cx| {
            if let Err(err) = answer {
                this.store
                    .update(cx, |store, cx| store.toast_error(err.message, cx));
            }
        });
    }

    /// Takes a chat off the list, or back onto it.
    fn hides(
        &mut self,
        chat: EarlierChat,
        hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let harness = self.harness.clone();
        let body = Request::HideEarlierChat {
            harness: harness.clone(),
            id: chat.id.clone(),
            hidden,
        };
        if hidden {
            self.chats.retain(|other| other.id != chat.id);
            self.keyed = None;
            self.changed(cx);
        }
        let window = window.window_handle();
        request_in(&self.store, body, cx, move |this, answer, cx| {
            if let Err(err) = &answer {
                let why = err.message.clone();
                this.store
                    .update(cx, |store, cx| store.toast_error(why, cx));
            }
            if hidden && answer.is_ok() {
                let list = cx.entity();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        says_deleted(list, harness, chat, window, cx);
                    });
                });
                return;
            }
            // It is there again, or still.
            if hidden != answer.is_ok()
                && this.harness == harness
                && !this.chats.iter().any(|other| other.id == chat.id)
            {
                this.chats.push(chat);
                this.chats
                    .sort_by_key(|chat| std::cmp::Reverse(chat.updated_at_ms));
                this.keyed = None;
                this.changed(cx);
            }
        });
    }

    /// A row's menu, as of a chat in the sidebar. A project's chat can only be opened from here.
    fn row_menu(
        list: &Entity<Self>,
        chat: &EarlierChat,
        mut menu: PopupMenu,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let this_menu = cx.entity();
        let (thread, is_projects) = list.update(cx, |this, cx| {
            // A press in the menu is none beside the list.
            this.row_menu = Some(cx.subscribe(&this_menu, |this, _, _: &DismissEvent, cx| {
                this.row_menu = None;
                cx.notify();
            }));
            cx.notify();
            let store = this.store.read(cx);
            let thread = chat.thread.as_ref();
            let thread = thread.and_then(|id| store.workspace.thread(id)).cloned();
            let is_projects = (thread.as_ref())
                .is_some_and(|thread| thread.number().is_some() || thread.is_coordinator());
            (thread, is_projects)
        });
        let (this, that) = (list.clone(), chat.clone());
        menu = menu.item(PopupMenuItem::new("Open Chat").on_click(move |_, _, cx| {
            this.update(cx, |this, cx| this.reopens(that.clone(), cx));
        }));
        if is_projects {
            return menu;
        }
        let (this, that) = (list.clone(), chat.clone());
        menu = menu.item(
            PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
                let (this, that) = (this.clone(), that.clone());
                // After the menu gave the keys back.
                window.defer(cx, move |window, cx| asks_name(this, that, window, cx));
            }),
        );
        // Only one that is among the chats can leave them.
        let listed = thread.clone().filter(|thread| {
            thread.status != loft_protocol::ThreadStatus::Archived && !thread.is_resolved()
        });
        if let Some(thread) = listed {
            let this = list.clone();
            menu = menu.item(PopupMenuItem::new("Close").on_click(move |_, _, cx| {
                let store = this.read(cx).store.clone();
                store.update(cx, |store, cx| store.set_done(thread.id.clone(), true, cx));
            }));
        }
        let (this, that) = (list.clone(), chat.clone());
        menu.separator()
            .item(PopupMenuItem::new("Delete").on_click(move |_, window, cx| {
                let Some(thread) = &thread else {
                    this.update(cx, |this, cx| this.hides(that.clone(), true, window, cx));
                    return;
                };
                let store = this.read(cx).store.clone();
                this.update(cx, |this, cx| this.closes(cx));
                let (id, title) = (thread.id.clone(), thread.title.clone());
                window.defer(cx, move |window, cx| {
                    confirm_delete(store, id, title, window, cx);
                });
            }))
    }

    fn row(&self, row: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_keyed = self.keyed == Some(row);
        // (3 and 1 points within the row.)
        let line = |id: String| {
            div()
                .id(SharedString::from(id))
                .relative()
                .size_full()
                .child(
                    div()
                        .id("pressed")
                        .absolute()
                        .left(px(3.))
                        .right(px(3.))
                        .top(px(1.))
                        .bottom(px(1.))
                        .rounded(px(6.))
                        .when(is_keyed, |d| d.bg(p.hover)),
                )
        };
        let words = |size: f32| {
            div()
                .absolute()
                .right(px(10.))
                .truncate()
                .text_size(px(size))
                .line_height(px((size * 1.3).round()))
        };
        match &self.rows[row] {
            Row::Margin => div().into_any_element(),
            Row::Heading => {
                let agent = harness_name(&self.harness);
                words(10.)
                    .left(px(10.))
                    .top(px(8.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.muted_foreground)
                    .child(format!("{agent} chats").to_uppercase())
                    .into_any_element()
            }
            Row::Note(note) => {
                let note_line = div()
                    .px(px(10.))
                    .pt(px(4.))
                    .text_size(px(DETAIL))
                    .line_height(px(NOTE_LINE))
                    .text_color(p.muted_foreground)
                    .child(note.clone());
                #[cfg(all(test, feature = "test-support"))]
                let note_line = note_line.debug_selector(|| note.to_string());
                note_line.into_any_element()
            }
            Row::Press(press) => {
                let press = *press;
                let said = match press {
                    Press::More if self.loading => "Loading…",
                    Press::More => "Show more",
                    Press::Again => "Try again",
                };
                let line = line(said.into());
                #[cfg(all(test, feature = "test-support"))]
                let line = line.debug_selector(|| said.to_owned());
                line.cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .rounded(px(6.))
                    .child(
                        words(TITLE)
                            .left(px(10.))
                            .top(px(6.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.foreground)
                            .child(said),
                    )
                    .claims_press()
                    .on_click(cx.listener(move |this, _, _, cx| this.presses(press, cx)))
                    .into_any_element()
            }
            Row::Chat(ix) => {
                let chat = &self.chats[*ix];
                let (is_on, title) = (self.is_shown(chat, cx), title(chat));
                let is_opening = self.opening.as_ref() == Some(&chat.id);
                let detail = if is_opening {
                    Some("Opening…".to_owned())
                } else {
                    detail(chat, now_ms())
                };
                let line = line(format!("chat {}", chat.id));
                #[cfg(all(test, feature = "test-support"))]
                let line = line.debug_selector(|| title.clone());
                let line = line
                    .when(is_on, |d| {
                        let tick = Icon::new(IconName::Check).size(px(12.));
                        d.child(
                            div()
                                .absolute()
                                .left(px(10.))
                                .top(px(8.))
                                .text_color(p.accent)
                                .child(tick),
                        )
                    })
                    .child(
                        words(TITLE)
                            .left(px(30.))
                            .top(px(6.))
                            .font_weight(if is_on {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(p.foreground)
                            .child(title),
                    )
                    .children(detail.map(|detail| {
                        words(DETAIL)
                            .left(px(30.))
                            .top(px(22.))
                            .text_color(p.muted_foreground)
                            .child(detail)
                    }))
                    .when(!is_on, |d| {
                        // (Not by its row: a click is of the list that was drawn.)
                        let chat = chat.clone();
                        d.cursor_pointer()
                            .hover(|d| d.bg(p.hover))
                            .rounded(px(6.))
                            .claims_press()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reopens(chat.clone(), cx);
                            }))
                    });
                let (list, chat) = (cx.entity(), chat.clone());
                line.context_menu(move |menu, _, cx| Self::row_menu(&list, &chat, menu, cx))
                    .into_any_element()
            }
        }
    }
}

impl Render for EarlierChats {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        self.lays_out(window, cx);
        let is_typed = !self.search.read(cx).value().is_empty();
        let height: f32 = self.sizes.iter().map(|size| f32::from(size.height)).sum();
        let height = height.min(MOST_HEIGHT);
        // (Without words it is there for the keys alone.)
        let search = div()
            .relative()
            .mx(px(8.))
            .when(!is_typed, |d| d.h_0().overflow_hidden())
            .when(is_typed, |d| {
                d.mt(px(8.))
                    .mb(px(SEARCH - 38.))
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .child(ink::outline(Corners::Row, p.foreground))
            })
            .child(Input::new(&self.search).appearance(false).small());
        let list = v_virtual_list(
            cx.entity(),
            "earlier-chats",
            self.sizes.clone(),
            |this, range: Range<usize>, _, cx| {
                let p = Palette::of(cx);
                range
                    .filter(|row| *row < this.rows.len())
                    .map(|row| this.row(row, &p, cx))
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&self.scroll)
        .size_full();
        v_flex()
            .relative()
            .w(self.width)
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.moves(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.moves(1, cx);
            }))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                this.enters(cx);
            }))
            .child(ink::sheet(p.foreground, &p))
            .child(search)
            // (Within the sheet's lines.)
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(height - LINES))
                    .mb(px(LINES))
                    .overflow_hidden()
                    .child(list),
            )
    }
}

/// "Rename Chat", with its name in a field.
fn asks_name(list: Entity<EarlierChats>, chat: EarlierChat, window: &mut Window, cx: &mut App) {
    list.update(cx, |list, cx| list.closes(cx));
    let named = chat.title.clone();
    let field = cx.new(|cx| {
        let mut field = InputState::new(window, cx).placeholder("Name");
        field.set_value(named.clone(), window, cx);
        field
    });
    let saves = {
        let field = field.clone();
        // Nothing typed keeps its name.
        move |cx: &mut App| {
            let name = field.read(cx).value().trim().to_owned();
            if !name.is_empty() && name != chat.title {
                list.update(cx, |list, cx| list.renames(&chat, name, cx));
            }
        }
    };
    let shown = field.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let (on_ok, on_save) = (saves.clone(), saves.clone());
        let save = Button::new("save-name").primary().label("Save");
        #[cfg(all(test, feature = "test-support"))]
        let save = save.debug_selector(|| "Save".into());
        dialog
            .centered()
            .w(theme::dialog_width(window, 320.))
            .title("Rename Chat")
            .on_ok(move |_, _, cx| {
                on_ok(cx);
                true
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&shown)))
                    .child(save.cursor_pointer().on_click(move |_, window, cx| {
                        on_save(cx);
                        window.close_dialog(cx);
                    })),
            )
    });
    field.update(cx, |field, cx| {
        field.focus(window, cx);
        field.set_selected_range(0..named.len(), cx);
    });
}

/// "Deleted “Fix the build”. Codex keeps its own copy.", with Undo for a while.
fn says_deleted(
    list: Entity<EarlierChats>,
    harness: HarnessId,
    chat: EarlierChat,
    window: &mut Window,
    cx: &mut App,
) {
    use gpui_kit::component::notification::Notification;
    let agent = harness_name(&harness);
    let shown = items::single_line(&chat.title, SAID_CHARS);
    let first = if shown.is_empty() {
        "Deleted the chat".to_owned()
    } else {
        format!("Deleted “{shown}”")
    };
    let key = SharedString::from(chat.id.clone());
    let note = Notification::new()
        .id1::<DeletedToast>(key.clone())
        .message(format!("{first}. {agent} keeps its own copy."))
        // (Not over the list, which is still open.)
        .placement(gpui_kit::Anchor::BottomRight)
        .action(move |_, _, cx| {
            let (list, harness, chat) = (list.clone(), harness.clone(), chat.clone());
            let note = cx.entity().downgrade();
            let undo = Button::new("undo-delete").small().ghost().label("Undo");
            #[cfg(all(test, feature = "test-support"))]
            let undo = undo.debug_selector(|| "Undo".into());
            undo.cursor_pointer().on_click(move |_, window, cx| {
                let store = list.read(cx).store.clone();
                let is_same = list.read(cx).harness == harness;
                if is_same {
                    list.update(cx, |list, cx| list.hides(chat.clone(), false, window, cx));
                } else {
                    let body = Request::HideEarlierChat {
                        harness: harness.clone(),
                        id: chat.id.clone(),
                        hidden: false,
                    };
                    store.update(cx, |store, cx| store.request(body, cx, |_, _, _| {}));
                }
                let _ = note.update(cx, |note, cx| note.dismiss(window, cx));
            })
        });
    window.push_notification(note, cx);
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(UNDO).await;
            let _ = cx.update(|window, cx| {
                window.remove_notification1::<DeletedToast>(key, cx);
            });
        })
        .detach();
}

impl WorkspaceView {
    /// The clock that opens the earlier chats of the agent in `thread`.
    pub(crate) fn earlier_chats_button(
        &self,
        thread: &loft_protocol::Thread,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // (What an agent keeps on its computer isn't for a browser elsewhere.)
        let earlier = self.earlier_chats.read(cx);
        if crate::host::IS_WEB
            || thread.is_coordinator()
            || earlier.list_none.contains(&thread.harness)
        {
            return None;
        }
        let trigger = Button::new("earlier-chats")
            .cursor_pointer()
            .ghost()
            .size(px(28.))
            .tooltip("Earlier chats")
            .icon(
                Icon::new(IconName::Clock)
                    .size(px(16.))
                    .text_color(p.foreground),
            );
        #[cfg(all(test, feature = "test-support"))]
        let trigger = trigger.debug_selector(|| "earlier chats".into());
        let keys = gpui_kit::Focusable::focus_handle(earlier.search.read(cx), cx);
        let (is_open, has_row_menu) = (earlier.is_open, earlier.row_menu.is_some());
        let list = self.earlier_chats.clone();
        Some(
            Popover::new("earlier-chats-popover")
                .anchor(gpui_kit::Anchor::TopRight)
                .appearance(false)
                .open(is_open)
                .overlay_closable(!has_row_menu)
                .track_focus(&keys)
                .on_open_change(cx.listener(|this, is_open: &bool, window, cx| {
                    if *is_open {
                        this.open_earlier_chats(window, cx);
                    } else {
                        this.earlier_chats.update(cx, |list, cx| list.closes(cx));
                    }
                }))
                .trigger(trigger)
                .content(move |_, _, _| list.clone())
                .into_any_element(),
        )
    }

    /// Opens the earlier chats of the agent in the chat that is open.
    pub(crate) fn open_earlier_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let open = store.selected.as_ref();
        let Some(thread) = open.and_then(|id| store.workspace.thread(id)) else {
            return;
        };
        let (id, harness) = (thread.id.clone(), thread.harness.clone());
        let earlier = &self.earlier_chats;
        earlier.update(cx, |list, cx| {
            // (`/resume`: a newer version of it may list them.)
            list.list_none.remove(&harness);
            list.opens(harness, id, window, cx);
        });
        cx.notify();
    }

    /// `/resume`, as typed in this chat.
    pub(crate) fn resume_command(
        &mut self,
        thread: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread = self.store.read(cx).workspace.thread(thread);
        let is_projects = thread.is_some_and(|t| t.number().is_some() || t.is_coordinator());
        if is_projects {
            use gpui_kit::component::notification::Notification;
            let note = "This project's chats are in its Threads list.";
            window.push_notification(Notification::new().message(note), cx);
        } else {
            self.open_earlier_chats(window, cx);
        }
    }
}

/// Whether `typed` is what this agent's terminal calls opening an earlier
/// chat, whatever follows. A command the agent has itself, among `own`, is
/// its own, and so are the other names for that one.
pub(crate) fn is_resume_command(harness: &str, typed: &str, own: &[String]) -> bool {
    let word = typed.split_whitespace().next();
    let Some(word) = word.and_then(|word| word.strip_prefix('/')) else {
        return false;
    };
    let names = names(harness);
    let is_own = |name: &str| own.iter().any(|own| own.eq_ignore_ascii_case(name));
    !crate::host::IS_WEB
        && names.iter().any(|name| word.eq_ignore_ascii_case(name))
        && !is_own(word)
        && !is_own(names[0])
}

/// What the agent's own terminal calls it, the one that is shown first.
fn names(harness: &str) -> &'static [&'static str] {
    match harness {
        HarnessId::CLAUDE => &["resume", "continue"],
        HarnessId::CODEX => &["resume"],
        HarnessId::OPENCODE => &["sessions", "resume", "continue"],
        HarnessId::ANTIGRAVITY => &["resume", "switch", "conversation"],
        _ => &[],
    }
}

/// The command as the message box offers it.
pub(crate) fn resume_command_info(harness: &str) -> Option<loft_protocol::SlashCommandInfo> {
    let name = names(harness).first().filter(|_| !crate::host::IS_WEB)?;
    Some(loft_protocol::SlashCommandInfo {
        name: (*name).into(),
        description: "Open an earlier chat".into(),
        argument_hint: String::new(),
        builtin: true,
        insert: String::new(),
    })
}

fn title(chat: &EarlierChat) -> String {
    let title = items::single_line(&chat.title, TITLE_CHARS);
    if title.is_empty() {
        "Untitled chat".into()
    } else {
        title
    }
}

/// The folder it ran in, unless that one was only made for the chat.
fn place(chat: &EarlierChat) -> Option<String> {
    let folder = chat.folder.as_deref().filter(|_| !chat.own_folder)?;
    Some(tilde_path_str(folder))
}

/// "2 hr. ago · ~/code/site"
fn detail(chat: &EarlierChat, now_ms: i64) -> Option<String> {
    let when = chat.updated_at_ms.map(|at| ago(at, now_ms));
    let parts: Vec<String> = when.into_iter().chain(place(chat)).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn now_ms() -> i64 {
    let since = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}

/// As a Mac says it, shortly.
fn ago(at_ms: i64, now_ms: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let past = (now_ms.saturating_sub(at_ms)) / 1000;
    let (count, one, many) = match past.saturating_abs() {
        s if s < MINUTE => (s, "sec.", "sec."),
        s if s < HOUR => (s / MINUTE, "min.", "min."),
        s if s < DAY => (s / HOUR, "hr.", "hr."),
        s if s < 7 * DAY => (s / DAY, "day", "days"),
        s if s < 30 * DAY => (s / (7 * DAY), "wk.", "wk."),
        s if s < 365 * DAY => ((s / (30 * DAY)).min(11), "mo.", "mo."),
        s => (s / (365 * DAY), "yr.", "yr."),
    };
    let unit = if count == 1 { one } else { many };
    if past < 0 && count > 0 {
        format!("in {count} {unit}")
    } else {
        format!("{count} {unit} ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_long_ago_is_said_as_a_mac_does() {
        const MINUTE: i64 = 60_000;
        const DAY: i64 = 24 * 60 * MINUTE;
        for (past, said) in [
            (0, "0 sec. ago"),
            (59_999, "59 sec. ago"),
            (MINUTE, "1 min. ago"),
            (119 * MINUTE, "1 hr. ago"),
            (DAY, "1 day ago"),
            (6 * DAY, "6 days ago"),
            (13 * DAY, "1 wk. ago"),
            (60 * DAY, "2 mo. ago"),
            (364 * DAY, "11 mo. ago"),
            (800 * DAY, "2 yr. ago"),
            // Another computer's clock.
            (-500, "0 sec. ago"),
            (-5 * MINUTE, "in 5 min."),
        ] {
            assert_eq!(ago(DAY * 1000 - past, DAY * 1000), said);
        }
        // Whatever an agent says.
        assert!(ago(i64::MIN, i64::MAX).ends_with("ago"));
        assert!(ago(i64::MAX, i64::MIN).starts_with("in "));
    }

    #[test]
    fn a_folder_made_for_the_chat_alone_isnt_said() {
        let mut chat = EarlierChat {
            folder: Some("/srv/site".into()),
            updated_at_ms: Some(0),
            ..Default::default()
        };
        assert_eq!(title(&chat), "Untitled chat");
        assert_eq!(detail(&chat, 0).unwrap(), "0 sec. ago · /srv/site");
        chat.own_folder = true;
        assert_eq!(detail(&chat, 0).unwrap(), "0 sec. ago");
        chat.updated_at_ms = None;
        assert_eq!(detail(&chat, 0), None);
    }

    #[test]
    fn each_agents_own_command_opens_them() {
        for (agent, typed) in [
            ("claude", "/resume"),
            ("claude", "/continue"),
            ("codex", "/resume"),
            ("opencode", "/sessions"),
            ("antigravity", "/switch"),
            ("codex", "/Resume yesterday's"),
        ] {
            assert!(is_resume_command(agent, typed, &[]), "{agent} {typed}");
        }
        for (agent, typed) in [
            ("codex", "/continue"),
            ("codex", "/resumes"),
            ("codex", "resume"),
            ("codex", ""),
            ("copilot", "/resume"),
        ] {
            assert!(!is_resume_command(agent, typed, &[]), "{agent} {typed}");
        }
        // The agent has one of that name itself.
        let own = ["compact".into(), "resume".into()];
        assert!(!is_resume_command("claude", "/resume", &own));
        assert!(!is_resume_command("claude", "/continue", &own));
        assert!(is_resume_command("opencode", "/sessions", &own));
        assert!(!is_resume_command("opencode", "/resume", &own));
        assert_eq!(resume_command_info("opencode").unwrap().name, "sessions");
        assert!(resume_command_info("copilot").is_none());
    }
}
