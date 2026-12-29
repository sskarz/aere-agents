// Changed for Aere Agents: new here.
//! The Threads tab of a project's page: what its threads want, what they do, and those that are done.
//!
//! A project may have hundreds of them. Only the rows on the screen are built; the list is made again when a thread or a card changes, not while
//! an agent writes, and is drawn again only when it reads otherwise.

use super::cards::{Asks, Wants};
use crate::press::ClaimsPress as _;
use crate::store::{AppStore, ThreadState};
use crate::theme::Palette;
use crate::workspace::DraggedThread;
use aere_wire::CardKind;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex, v_virtual_list};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, EntityId, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px, size,
};
use loft_protocol::{ItemBody, ProjectId, PullRequest, Thread, ThreadId, ThreadStatus};
use serde::Deserialize as _;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const HEADING_HEIGHT: f32 = 42.;
const THREAD_HEIGHT: f32 = 54.;
const DONE_HEIGHT: f32 = 42.;
/// A title and a status, at the longest.
const TITLE_CHARACTERS: usize = 200;
const STATUS_CHARACTERS: usize = 300;

/// In the order they stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    NeedsYou,
    Ready,
    Working,
    Idle,
    /// Behind a line that says how many.
    Done,
}

impl Group {
    const SHOWN: [Self; 4] = [Self::NeedsYou, Self::Ready, Self::Working, Self::Idle];

    fn of(thread: &Thread, unread: bool, word: Option<&Word>) -> Self {
        let has_open_pull_request = (thread.pull_request.as_ref()).is_some_and(|pr| pr.is_open());
        match thread.status {
            ThreadStatus::Archived => Self::Done,
            _ if thread.needs_person() => Self::NeedsYou,
            // A tool of its agent asks, which goes on meanwhile.
            _ if word.is_some_and(|word| word.wants.is_some()) => Self::NeedsYou,
            ThreadStatus::Running => Self::Working,
            _ if thread.is_waiting() => Self::Working,
            // It goes on by itself.
            _ if thread.limit.is_some_and(|limit| limit.resume) => Self::Working,
            _ if thread.is_resolved() => Self::Done,
            ThreadStatus::Error => Self::NeedsYou,
            _ if unread || has_open_pull_request => Self::Ready,
            _ => Self::Idle,
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Ready => "Ready for you",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Done => "Done",
        }
    }
}

/// What the cards in the coordinator's chat say of a thread.
#[derive(Clone, Default, PartialEq)]
struct Word {
    /// What it waits for.
    wants: Option<&'static str>,
    /// The first line of its latest report, or how it ended.
    said: Option<String>,
}

/// A thread's row.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    id: ThreadId,
    title: String,
    harness: String,
    group: Group,
    status: String,
    /// Nobody sent it yet: there is nothing to be done with.
    is_draft: bool,
    failed: bool,
    unread: bool,
    /// What its button does: reopen it, or resolve it. Under the pointer it goes on doing what it did.
    reopens: bool,
    pull_request: Option<PullRequest>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Heading(Group),
    Thread(Box<Line>),
    /// So many are done. Press it for them.
    Done(usize),
    /// A thread stood here that is gone, and the pointer is still over the list.
    Gone,
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Heading(_) => HEADING_HEIGHT,
            Self::Thread(_) | Self::Gone => THREAD_HEIGHT,
            Self::Done(_) => DONE_HEIGHT,
        }
    }
}

fn first_line(text: &str) -> Option<String> {
    let line = crate::items::first_line(text)?;
    Some(crate::command_text::words_on_a_line(
        &line,
        STATUS_CHARACTERS,
    ))
}

/// The second line of a row.
fn status(thread: &Thread, group: Group, word: Option<&Word>) -> String {
    let said = || word.and_then(|word| word.said.clone());
    match (group, thread.status) {
        (Group::NeedsYou, ThreadStatus::Error) if thread.limit.is_some() => {
            "Stopped at its usage limit".into()
        }
        (Group::NeedsYou, ThreadStatus::Error) => "Stopped with an error".into(),
        (Group::NeedsYou, _) => match (&thread.handover, word.and_then(|word| word.wants)) {
            (Some(what), _) => {
                let what = crate::command_text::words_on_a_line(what, STATUS_CHARACTERS);
                format!("Needs you in the browser: {what}")
            }
            (None, Some(wants)) => wants.into(),
            (None, None) if thread.status == ThreadStatus::WaitingApproval => {
                "Waits for your answer".into()
            }
            (None, None) => "Waits for you".into(),
        },
        (Group::Working, ThreadStatus::Running) => (thread.doing.as_ref())
            .and_then(|doing| first_line(&doing.text))
            .unwrap_or_else(|| "Working".into()),
        (Group::Working, _) if thread.limit.is_some() => "Goes on when its limit resets".into(),
        (Group::Working, _) => match thread.waiting_on.first() {
            Some(what) => {
                let what = crate::command_text::words_on_a_line(what, STATUS_CHARACTERS);
                format!("Waiting for {what}")
            }
            None => "Working".into(),
        },
        (Group::Idle, _) if !thread.is_started() => "Draft".into(),
        (Group::Ready, _) => said().unwrap_or_else(|| "Ready for you to look at".into()),
        _ => said().unwrap_or_default(),
    }
}

/// What the list is made from.
struct Read<'a> {
    threads: Vec<(Group, &'a Thread)>,
    unread: &'a HashSet<ThreadId>,
    words: &'a HashMap<ThreadId, Word>,
    shows_done: bool,
}

impl<'a> Read<'a> {
    fn new(
        threads: impl Iterator<Item = &'a Thread>,
        unread: &'a HashSet<ThreadId>,
        words: &'a HashMap<ThreadId, Word>,
        shows_done: bool,
    ) -> Self {
        let mut threads: Vec<(Group, &Thread)> = threads
            .filter(|t| !t.is_coordinator())
            // One that nobody ever wrote to or in is no thread yet.
            .filter(|t| t.is_started() || t.parent.is_some() || t.draft_text().is_some())
            .map(|t| {
                let group = Group::of(t, unread.contains(&t.id), words.get(&t.id));
                (group, t)
            })
            .collect();
        // The newest first, and among the idle ones what was only begun.
        threads.sort_by_key(|(group, t)| {
            let newest = std::cmp::Reverse(t.updated_at_ms);
            (*group, t.is_started(), newest)
        });
        Self {
            threads,
            unread,
            words,
            shows_done,
        }
    }

    fn done(&self) -> usize {
        let done = self
            .threads
            .iter()
            .filter(|(group, _)| *group == Group::Done);
        done.count()
    }

    fn line(&self, group: Group, thread: &Thread) -> Line {
        // An unsent draft names a new thread until it has a real title.
        let title = match thread.draft_text() {
            Some(draft) if !thread.is_started() && thread.title == "New thread" => {
                draft.lines().next().unwrap_or(draft)
            }
            _ => thread.title.as_str(),
        };
        Line {
            id: thread.id.clone(),
            title: crate::command_text::words_on_a_line(title.trim(), TITLE_CHARACTERS),
            harness: thread.harness.as_str().to_owned(),
            group,
            reopens: group == Group::Done,
            status: status(thread, group, self.words.get(&thread.id)),
            is_draft: group == Group::Idle && !thread.is_started(),
            failed: thread.status == ThreadStatus::Error,
            unread: self.unread.contains(&thread.id),
            pull_request: thread.pull_request.clone(),
        }
    }

    fn rows(&self) -> Vec<Row> {
        self.under_headings(&self.threads)
    }

    fn under_headings(&self, threads: &[(Group, &Thread)]) -> Vec<Row> {
        let is_done = |group: Group| group == Group::Done;
        let done = threads.iter().filter(|(group, _)| is_done(*group)).count();
        // Alone, they aren't kept behind a line.
        let shows_done = self.shows_done || done == threads.len();
        let mut rows = Vec::with_capacity(threads.len() + Group::SHOWN.len());
        let mut last = None;
        for (group, thread) in threads {
            if last != Some(*group) {
                last = Some(*group);
                rows.push(match is_done(*group) {
                    true => Row::Done(done),
                    false => Row::Heading(*group),
                });
            }
            if is_done(*group) && !shows_done {
                break;
            }
            rows.push(Row::Thread(Box::new(self.line(*group, thread))));
        }
        rows
    }

    /// While the pointer is over the list, all of `before` stays where it stands, or a press would get the wrong thread: only words and marks
    /// change. What is new comes below.
    fn held(&self, before: &[Row]) -> Vec<Row> {
        let mut left: HashMap<&ThreadId, (Group, &Thread)> = self
            .threads
            .iter()
            .map(|(g, t)| (&t.id, (*g, *t)))
            .collect();
        let mut rows = Vec::with_capacity(before.len());
        for row in before {
            rows.push(match row {
                Row::Thread(line) => match left.remove(&line.id) {
                    Some((group, thread)) => Row::Thread(Box::new(Line {
                        reopens: line.reopens,
                        ..self.line(group, thread)
                    })),
                    None => Row::Gone,
                },
                Row::Done(_) => Row::Done(self.done()),
                Row::Heading(_) | Row::Gone => row.clone(),
            });
        }
        let new: Vec<_> = (self.threads.iter())
            .filter(|(group, t)| *group != Group::Done && left.contains_key(&t.id))
            .copied()
            .collect();
        // Below, nothing has to keep its place.
        while matches!(rows.last(), Some(Row::Gone | Row::Heading(_))) {
            rows.pop();
        }
        let last = rows.iter().rev().find(|row| !matches!(row, Row::Thread(_)));
        let mut new = self.under_headings(&new);
        if last.is_some() && last == new.first() {
            new.remove(0);
        }
        rows.extend(new);
        rows
    }
}

/// The cards in the coordinator's chat, the latest of each thread counting.
fn words(state: &ThreadState) -> HashMap<ThreadId, Word> {
    let mut words: HashMap<ThreadId, Word> = HashMap::new();
    let Some(model) = state.model.as_ref() else {
        return words;
    };
    for item in &model.items {
        let ItemBody::Card { card, .. } = &item.body else {
            continue;
        };
        if let Some(asks) = Asks::read(card) {
            let word = words.entry(asks.thread).or_default();
            if asks.answer.is_none() {
                word.wants = Some(Wants::words(&asks.wants));
            }
            continue;
        }
        let (thread, said) = match CardKind::deserialize(&card["kind"]) {
            Ok(CardKind::Report {
                thread: Some(thread),
                text,
                ..
            }) => (thread, first_line(&text)),
            Ok(CardKind::Ended {
                thread: Some(thread),
                text,
                how,
                ..
            }) => (thread, first_line(&text).or_else(|| first_line(&how))),
            _ => continue,
        };
        let thread = ThreadId(uuid::Uuid::from(thread).to_string());
        words.entry(thread).or_default().said = said;
    }
    words
}

pub(crate) struct ThreadsView {
    store: Entity<AppStore>,
    project: ProjectId,
    rows: Vec<Row>,
    sizes: Rc<Vec<Size<Pixels>>>,
    words: HashMap<ThreadId, Word>,
    /// The coordinator's chat, how often its cards had changed when `words` were read, and the watch on it.
    chat: Option<(EntityId, usize, Subscription)>,
    shows_done: bool,
    /// Whether the pointer is over the list. It is there while the list is drawn: gone from the screen, the list hears nothing of the pointer.
    pointer: WeakEntity<bool>,
    /// The thread that gets another name, and its field.
    renaming: Option<(ThreadId, Entity<InputState>, Subscription)>,
    /// The one whose ··· menu is open.
    menu: Option<ThreadId>,
    _store: Subscription,
}

impl ThreadsView {
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let watch = cx.observe(&store, |this, _, cx| this.read_again(cx));
        let mut this = Self {
            store,
            project,
            rows: Vec::new(),
            sizes: Rc::default(),
            words: HashMap::new(),
            chat: None,
            shows_done: false,
            pointer: WeakEntity::new_invalid(),
            renaming: None,
            menu: None,
            _store: watch,
        };
        this.read_again(cx);
        this
    }

    fn read_again(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let chat = (store.coordinator(&self.project)).and_then(|t| store.threads.get(&t.id));
        match chat.cloned() {
            Some(chat) => {
                let changes = chat.read(cx).card_changes;
                let watched = self.chat.take().filter(|(id, ..)| *id == chat.entity_id());
                if watched.as_ref().is_none_or(|(_, read, _)| *read != changes) {
                    self.words = words(chat.read(cx));
                }
                let watch = match watched {
                    Some((.., watch)) => watch,
                    None => cx.observe(&chat, |this, chat, cx| {
                        let changes = chat.read(cx).card_changes;
                        // Most of what happens there is an agent writing.
                        if this
                            .chat
                            .as_ref()
                            .is_some_and(|(_, read, _)| *read != changes)
                        {
                            this.read_again(cx);
                        }
                    }),
                };
                self.chat = Some((chat.entity_id(), changes, watch));
            }
            None => {
                self.chat = None;
                self.words.clear();
            }
        }
        self.list(cx);
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        // A menu lies over the list, and hangs on its row.
        let is_busy = self.menu.is_some() || self.renaming.is_some();
        let pointer = self.pointer.upgrade();
        let is_held = pointer.is_some_and(|p| is_busy || *p.read(cx));
        self.list_again(is_held && !self.rows.is_empty(), cx);
    }

    fn list_again(&mut self, is_held: bool, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let threads = (store.workspace.threads.iter()).filter(|t| t.project_id == self.project);
        let read = Read::new(threads, &store.unread, &self.words, self.shows_done);
        let rows = match is_held {
            true => read.held(&self.rows),
            false => read.rows(),
        };
        if rows != self.rows {
            self.sizes = Rc::new(rows.iter().map(|r| size(px(0.), px(r.height()))).collect());
            self.rows = rows;
            cx.notify();
        }
    }

    fn start_rename(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.store.read(cx).workspace.thread(&id);
        let title = title.map(|t| t.title.clone()).unwrap_or_default();
        let end = title.len();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(title, window, cx);
            input
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..end, cx);
        });
        let watch = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_rename(true, cx);
            }
        });
        self.renaming = Some((id, input, watch));
        cx.notify();
    }

    fn finish_rename(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.renaming.take() else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        self.store.update(cx, |s, cx| {
            let is_new = s.workspace.thread(&id).is_some_and(|t| t.title != title);
            if save && !title.is_empty() && is_new {
                s.rename_thread(id, title, cx);
            }
        });
        self.list(cx);
        cx.notify();
    }

    fn row(&self, ix: usize, touch: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        match &self.rows[ix] {
            Row::Gone => div().into_any_element(),
            Row::Heading(group) => h_flex()
                .size_full()
                .px(px(9.))
                .pt(px(8.))
                .items_center()
                .when(*group == Group::NeedsYou, |d| d.text_color(p.red))
                .child(crate::ink::title(17.).child(group.heading()))
                .into_any_element(),
            Row::Done(count) => {
                let is_open = matches!(self.rows.get(ix + 1), Some(Row::Thread(line)) if line.group == Group::Done);
                let line = h_flex()
                    .id("done")
                    .h(px(34.))
                    .mt(px(8.))
                    .px(px(9.))
                    .gap_1()
                    .items_center()
                    .rounded(px(aere_ink::Corners::Row.radius()))
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .child(format!("{count} done"))
                    .child(crate::items::chevron(is_open))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shows_done = !this.shows_done;
                        // Asked for, so everything may take its place.
                        this.list_again(false, cx);
                    }));
                #[cfg(all(test, feature = "test-support"))]
                let line = line.debug_selector(|| "done".into());
                line.into_any_element()
            }
            Row::Thread(line) => self.thread(line, touch, p, cx),
        }
    }

    fn thread(&self, line: &Line, touch: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&line.id, "line");
        let id = line.id.clone();
        let mark = match line.group {
            _ if line.failed => Some(crate::workspace::sidebar::failed(p)),
            Group::NeedsYou => Some(crate::ink::needs_you(p)),
            Group::Working => Some(crate::workspace::sidebar::working(p)),
            _ => line.unread.then(|| crate::workspace::sidebar::fresh(p)),
        };
        let field = (self.renaming.as_ref()).filter(|(of, ..)| *of == id);
        let field = field.map(|(_, input, _)| input.clone());
        let is_editing = field.is_some();
        let title = match field {
            Some(input) => div()
                .capture_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.finish_rename(false, cx);
                    }
                }))
                .id("rename")
                .claims_press()
                .on_click(|_, _, cx| cx.stop_propagation())
                .h(px(22.))
                .ml(px(-6.))
                .rounded(px(5.))
                .border_1()
                .border_color(p.accent.opacity(0.8))
                .bg(p.background)
                .child(Input::new(&input).appearance(false).small().text_sm())
                .into_any_element(),
            None => div()
                .truncate()
                .when(line.unread || line.group == Group::NeedsYou, |d| {
                    d.font_weight(FontWeight::SEMIBOLD)
                })
                .child(line.title.clone())
                .into_any_element(),
        };
        let asks = line.group == Group::NeedsYou;
        let status = (!line.status.is_empty()).then(|| {
            let status = div();
            #[cfg(all(test, feature = "test-support"))]
            let status = {
                let words = line.status.clone();
                status.debug_selector(move || format!("status {words}"))
            };
            status
                .truncate()
                .text_sm()
                .text_color(if asks { p.red } else { p.muted_foreground })
                .child(line.status.clone())
        });
        let store = self.store.read(cx);
        let menu = (store.workspace.thread(&id)).map(|thread| {
            let view = cx.weak_entity();
            crate::workspace::thread_menu_items(thread, &self.store, move |id, window, cx| {
                _ = view.update(cx, |view, cx| view.start_rename(id, window, cx));
            })
        });
        let pull_request = (line.pull_request.as_ref())
            .map(|pr| crate::pull_request::badge(pr, id.clone(), self.store.clone(), p));
        let row = h_flex()
            .id(SharedString::from(format!("project-thread-{id}")))
            .group("project-thread")
            .size_full()
            .px(px(9.))
            .gap(px(11.))
            .items_center()
            .rounded(px(aere_ink::Corners::Row.radius()))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover));
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let title = line.title.clone();
            row.debug_selector(move || format!("project thread {title}"))
        };
        let row = row
            .child(
                div()
                    .flex_none()
                    .child(crate::brand::agent_logo(&line.harness, px(18.), p)),
            )
            .child(v_flex().flex_1().min_w_0().child(title).children(status))
            .children(pull_request)
            .child(self.end(line, mark, touch, p, cx))
            .on_click({
                let id = id.clone();
                cx.listener(move |this, e: &gpui_kit::ClickEvent, _, cx| {
                    let id = id.clone();
                    let beside = e.modifiers().secondary(cx);
                    this.store.update(cx, |s, cx| {
                        if beside {
                            s.open_pane(id, cx);
                        } else {
                            s.select_thread(id, cx);
                        }
                    });
                })
            })
            .when(!is_editing, |d| {
                let dragged = DraggedThread {
                    id: line.id.clone(),
                    title: line.title.clone(),
                };
                d.on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()))
            });
        match menu {
            Some(menu) => row.context_menu(menu).into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// The row's end: how the thread stands, and under the pointer what can be done with it.
    fn end(
        &self,
        line: &Line,
        mark: Option<AnyElement>,
        touch: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = line.id.clone();
        let is_open = self.menu.as_ref() == Some(&id);
        let shown = is_open || touch;
        let thread = self.store.read(cx).workspace.thread(&id);
        let view = cx.weak_entity();
        let menu = thread.map(|thread| {
            let renames = view.clone();
            let items =
                crate::workspace::thread_menu_items(thread, &self.store, move |id, window, cx| {
                    _ = renames.update(cx, |view, cx| view.start_rename(id, window, cx));
                });
            Button::new(SharedString::from(format!("project-thread-menu-{id}")))
                .cursor_pointer()
                .icon(IconName::Ellipsis)
                .ghost()
                .xsmall()
                .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, items)
                .on_open_change(move |open, _, cx| {
                    let menu = open.then(|| id.clone());
                    _ = view.update(cx, |view, cx| {
                        view.menu = menu;
                        view.list(cx);
                        cx.notify();
                    });
                })
        });
        let id = line.id.clone();
        let is_done = line.reopens;
        let (icon, tip) = match is_done {
            true => (IconName::RotateCcw, "Reopen"),
            false => (IconName::Check, "Resolve"),
        };
        let resolve = Button::new(SharedString::from(format!("project-thread-done-{id}")))
            .cursor_pointer()
            .icon(Icon::new(icon))
            .ghost()
            .xsmall()
            .tooltip(tip)
            .on_click(cx.listener(move |this, e: &gpui_kit::ClickEvent, _, cx| {
                cx.stop_propagation();
                // The second press of a double-click would take it back.
                if e.click_count() > 1 {
                    return;
                }
                let id = id.clone();
                this.store.update(cx, |s, cx| s.set_done(id, !is_done, cx));
            }));
        #[cfg(all(test, feature = "test-support"))]
        let resolve = {
            let title = line.title.clone();
            resolve.debug_selector(move || format!("resolve {title}"))
        };
        // A draft is written, or thrown away; there is nothing to be done with.
        let can_resolve = is_done || !line.is_draft;
        div()
            .relative()
            .flex_none()
            .h(px(20.))
            .min_w(px(if touch { 70. } else { 18. }))
            .when(is_open, |d| d.min_w(px(46.)))
            .group_hover("project-thread", |d| d.min_w(px(46.)))
            .flex()
            .items_center()
            .when(!touch, |d| d.justify_end())
            .child(
                div()
                    .when(is_open, |d| d.invisible())
                    .when(!shown, |d| {
                        d.group_hover("project-thread", |d| d.invisible())
                    })
                    .children(mark),
            )
            .child(
                h_flex()
                    .id("tools")
                    .absolute()
                    .right_0()
                    .h_full()
                    .gap(px(2.))
                    .items_center()
                    .when(!shown, |d| {
                        d.invisible().group_hover("project-thread", |d| d.visible())
                    })
                    .claims_press()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .text_color(p.muted_foreground)
                    .when(can_resolve, |d| d.child(resolve))
                    .children(menu),
            )
            .into_any_element()
    }
}

impl Render for ThreadsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        // It lives as long as the list is drawn frame after frame.
        let pointer = window.use_keyed_state("pointer", cx, |_, _| false);
        if pointer.downgrade() != self.pointer {
            self.pointer = pointer.downgrade();
            self.menu = None;
            self.list_again(false, cx);
        }
        let list = div()
            .id("project-threads-list")
            .size_full()
            .px(px(11.))
            .bg(p.background)
            .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                _ = this.pointer.update(cx, |pointer, _| *pointer = *is_over);
                this.list(cx);
            }));
        if self.rows.is_empty() {
            return list;
        }
        list.child(
            v_virtual_list(
                cx.entity(),
                "project-threads",
                self.sizes.clone(),
                |this, range, window, cx| {
                    let p = Palette::of(cx);
                    let touch = window.last_input_was_touch();
                    range
                        .filter(|ix| *ix < this.rows.len())
                        .map(|ix| this.row(ix, touch, &p, cx))
                        .collect::<Vec<_>>()
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn thread(id: &str, more: serde_json::Value) -> Thread {
        let mut thread = json!({
            "id": id, "project_id": "p", "title": id, "harness": "fake", "model": null, "cwd": "/", "status": "idle",
            "created_at_ms": 0, "updated_at_ms": 0, "started_at_ms": 1,
            "role": {"kind": "thread", "number": 1, "started_by": "coordinator"},
        });
        for (key, value) in more.as_object().unwrap() {
            thread[key] = value.clone();
        }
        serde_json::from_value(thread).unwrap()
    }

    fn said(rows: &[Row]) -> Vec<String> {
        let words = rows.iter().map(|row| match row {
            Row::Heading(group) => format!("# {}", group.heading()),
            Row::Thread(line) => format!("{}: {}", line.id, line.status),
            Row::Done(count) => format!("{count} done"),
            Row::Gone => "gone".into(),
        });
        words.collect()
    }

    fn done() -> serde_json::Value {
        json!({"role": {"kind": "thread", "number": 1, "started_by": "person", "resolved": true}})
    }

    #[test]
    fn what_needs_the_person_comes_first_and_what_is_done_waits_behind_a_line() {
        let threads = [
            thread("idle", json!({})),
            thread("old", json!({"status": "running", "updated_at_ms": 1})),
            thread("new", json!({"status": "running", "updated_at_ms": 2})),
            thread("asks", json!({"status": "waiting_approval"})),
            thread("broke", json!({"status": "error", "updated_at_ms": 3})),
            thread("seen", json!({"updated_at_ms": 4})),
            thread("resolved", done()),
            thread("away", json!({"status": "archived"})),
            thread("chat", json!({"role": {"kind": "coordinator"}})),
            thread("blank", json!({"started_at_ms": null})),
        ];
        let unread = HashSet::from([ThreadId::from("seen".to_owned())]);
        let words = HashMap::from([(
            ThreadId::from("asks".to_owned()),
            Word {
                wants: Some("Has a question"),
                said: None,
            },
        )]);
        let list =
            |shows_done| said(&Read::new(threads.iter(), &unread, &words, shows_done).rows());
        let folded = [
            "# Needs you",
            "broke: Stopped with an error",
            "asks: Has a question",
            "# Ready for you",
            "seen: Ready for you to look at",
            "# Working",
            "new: Working",
            "old: Working",
            "# Idle",
            "idle: ",
            "2 done",
        ];
        assert_eq!(list(false), folded);
        assert_eq!(list(true)[..11], folded);
        assert_eq!(list(true).len(), 13);
    }

    #[test]
    fn done_threads_show_when_there_are_no_others() {
        let threads = [thread("a", done())];
        let (unread, words) = Default::default();
        let list = Read::new(threads.iter(), &unread, &words, false).rows();
        assert_eq!(said(&list), ["1 done", "a: "]);
    }

    #[test]
    fn a_thread_that_goes_on_by_itself_needs_nobody() {
        let of = |more| Group::of(&thread("a", more), false, None);
        let stopped = json!({"status": "error", "limit": {}});
        assert_eq!(of(stopped), Group::NeedsYou);
        let goes_on = json!({"status": "error", "limit": {"resume": true}});
        assert_eq!(of(goes_on), Group::Working);
        assert_eq!(of(json!({"waiting_on": ["tests"]})), Group::Working);
    }

    #[test]
    fn a_resolved_thread_that_asks_still_needs_the_person() {
        let mut asks = done();
        asks["status"] = json!("waiting_approval");
        assert_eq!(Group::of(&thread("a", asks), true, None), Group::NeedsYou);
    }

    #[test]
    fn a_thread_with_an_open_card_needs_the_person_while_it_works_and_when_it_is_done() {
        let asks = Word {
            wants: Some("Has a question"),
            said: None,
        };
        for more in [json!({"status": "running"}), done(), json!({})] {
            assert_eq!(
                Group::of(&thread("a", more), false, Some(&asks)),
                Group::NeedsYou
            );
        }
        let said = Word::default();
        let works = thread("a", json!({"status": "running"}));
        assert_eq!(Group::of(&works, false, Some(&said)), Group::Working);
    }

    #[test]
    fn a_done_thread_stays_where_the_pointer_is_and_unfolding_shows_the_others() {
        let (unread, words) = Default::default();
        let list = |threads: &[Thread], shows_done, before: Option<&[Row]>| {
            let read = Read::new(threads.iter(), &unread, &words, shows_done);
            before.map_or_else(|| read.rows(), |before| read.held(before))
        };
        let mut threads = [
            thread("a", json!({"updated_at_ms": 2})),
            thread("b", json!({"updated_at_ms": 1})),
            thread("z", done()),
        ];
        let before = list(&threads, false, None);
        assert_eq!(said(&before), ["# Idle", "a: ", "b: ", "1 done"]);
        threads[0] = thread("a", done());
        let held = list(&threads, false, Some(&before));
        assert_eq!(said(&held), ["# Idle", "a: ", "b: ", "2 done"]);
        let Row::Thread(line) = &held[1] else {
            panic!("a thread")
        };
        assert_eq!(line.group, Group::Done);
        let shown = list(&threads, true, None);
        assert_eq!(said(&shown), ["# Idle", "b: ", "2 done", "a: ", "z: "]);
        assert_eq!(list(&threads, true, Some(&shown)), shown);
    }

    #[test]
    fn a_thread_that_works_says_what_it_is_at() {
        let doing = json!({"text": "Runs the\u{202e} tests", "since_ms": 1});
        let line = |status: &str| {
            let thread = thread("a", json!({"status": status, "doing": doing}));
            status_of(&thread)
        };
        assert_eq!(line("running"), "Runs the\\u{202e} tests");
        // What it said while it worked is old then.
        assert_eq!(line("waiting_approval"), "Waits for your answer");
        assert_eq!(line("error"), "Stopped with an error");
        assert_eq!(line("idle"), "");
    }

    fn status_of(thread: &Thread) -> String {
        status(thread, Group::of(thread, false, None), None)
    }

    #[test]
    fn emoji_in_a_name_are_what_they_are() {
        let threads = [thread("a", json!({"title": "✔️ Check"}))];
        let (unread, words) = Default::default();
        let list = Read::new(threads.iter(), &unread, &words, false).rows();
        let Row::Thread(line) = &list[1] else {
            panic!("a thread")
        };
        assert_eq!(line.title, "✔️ Check");
    }

    #[test]
    fn an_agents_words_stay_on_their_line() {
        let more = json!({"title": "A\u{202e}\nb", "waiting_on": ["one\ntwo"]});
        let threads = [thread("a", more)];
        let (unread, words) = Default::default();
        let list = Read::new(threads.iter(), &unread, &words, false).rows();
        let Row::Thread(line) = &list[1] else {
            panic!("a thread");
        };
        assert_eq!(line.title, "A\\u{202e} b");
        assert_eq!(line.status, "Waiting for one two");
    }
}
