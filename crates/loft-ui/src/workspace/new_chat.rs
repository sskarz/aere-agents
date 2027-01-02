// Changed for Aere Agents: new here.
//! A chat that hasn't begun: the words over its box, and the last chats under it. And the four choices in the box of any chat.

use super::header::{self, Renames};
use super::*;
use crate::buttons;
use crate::model_picker::{self, BETWEEN, CHEVRON, Choice, LOGO, Menu, Room, Wide};
use gpui_kit::component::popover::Popover;
use gpui_kit::{FocusHandle, Task};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use web_time::Duration;

/// How wide the box of a new chat is, at the most.
pub(super) const BOX: f32 = 640.;
/// Of the room that is left, this much goes over it all.
pub(super) const OVER: f32 = 0.38;
const RECENT: usize = 5;
const ROW: f32 = 40.;
/// What the last chats have over them besides their rows: some air and the word "Recent".
const CAPTION: f32 = 48.;
/// The words over the box with Cue's room, and what stays free at the edges.
const REST: f32 = 173.;
/// The box and where it works, before they were drawn once.
const BOX_HIGH: f32 = 170.;

/// What a new chat's page keeps.
#[derive(Default)]
pub(crate) struct NewChat {
    /// The last chats take the keys: ↓ from the empty box.
    pub(super) keys: Option<FocusHandle>,
    /// The one they are on. (By its name in the engine: another one may come before it.)
    at: Option<ThreadId>,
    /// How high the box is that has the focus, with what stands on and under it.
    high: Rc<Cell<f32>>,
    /// A chat at work says for how long. Drawn once more when the next minute/hour is full.
    minute: Option<Task<()>>,
    /// Measured bar widths per thread, kept here so `ModelPicker` is only
    /// allocated when the user actually opens a choice popover.
    pub(super) rooms: HashMap<ThreadId, Rc<Cell<Room>>>,
}

/// A line under the box.
struct Recent {
    thread: loft_protocol::Thread,
    title: String,
    state: String,
    /// So long it is at work, if that is known here.
    working_ms: Option<i64>,
}

/// "Working · 4 min", "Ready to review ✓", "Yesterday".
pub(crate) fn recent_state(
    thread: &loft_protocol::Thread,
    is_unread: bool,
    working_ms: Option<i64>,
    now: chrono::DateTime<chrono::Local>,
) -> String {
    match thread.status {
        _ if thread.needs_person() => "Needs you".into(),
        ThreadStatus::Running => match working_ms.map(|ms| ms / 60_000) {
            Some(minutes @ 1..60) => format!("Working · {minutes} min"),
            Some(minutes @ 60..) => format!("Working · {} h", minutes / 60),
            _ => "Working".into(),
        },
        _ if thread.is_waiting() => "Working".into(),
        ThreadStatus::Error => "Stopped with an error".into(),
        _ if is_unread => "Ready to review ✓".into(),
        _ => day(thread.updated_at_ms, now),
    }
}

/// "Today", "Yesterday", "3 days ago", "Dec 12".
fn day(at_ms: i64, now: chrono::DateTime<chrono::Local>) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(at_ms)
        // (Another computer's clock may say anything; at the end of all days there is no local time.)
        .filter(|_| (1..253_000_000_000_000).contains(&at_ms))
    else {
        return "Earlier".into();
    };
    let at = at.with_timezone(&now.timezone()).date_naive();
    match (now.date_naive() - at).num_days() {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        days @ 2..=6 => format!("{days} days ago"),
        _ => at.format("%b %-d").to_string(),
    }
}

/// The last chats beside `new`: of its project, or those outside every project. The one used last comes first.
fn last_chats<'a>(
    threads: &'a [loft_protocol::Thread],
    new: &loft_protocol::Thread,
    is_beside: impl Fn(&ProjectId) -> bool,
) -> Vec<&'a loft_protocol::Thread> {
    let mut last: Vec<_> = (threads.iter())
        .filter(|t| t.id != new.id && t.is_started() && !t.is_coordinator())
        .filter(|t| t.status != ThreadStatus::Archived && is_beside(&t.project_id))
        // One that an agent started stands under the chat that it works for.
        .filter(|t| {
            let parent = t.parent.as_ref();
            !parent.is_some_and(|p| p.kind == loft_protocol::ForkKind::Spawned && !p.detached)
        })
        .collect();
    last.sort_by_key(|t| std::cmp::Reverse(t.updated_at_ms));
    last.truncate(RECENT);
    last
}

/// The words over an empty chat are this large where there is room.
const HERO: f32 = 28.;

/// How wide they are then.
pub(super) fn hero_width(words: &str, window: &Window) -> f32 {
    let family = Some(aere_ink::TITLE_FONT);
    header::text_width(words, HERO, FontWeight::BOLD, family, window)
}

pub(super) fn hero(
    words: impl Into<SharedString>,
    roomy: bool,
    zoom: f32,
    p: &Palette,
) -> AnyElement {
    div()
        .relative()
        .child(ink::title(if roomy { HERO } else { 22. } * zoom).child(crate::reader::title(words)))
        .child(ink::underline(p))
        .into_any_element()
}

/// It takes so much of the room that is left.
pub(super) fn grows(mut element: gpui_kit::Div, part: f32) -> gpui_kit::Div {
    let style = element.style();
    style.flex_grow = Some(part);
    style.flex_basis = Some(gpui_kit::Length::Auto);
    element
}

impl WorkspaceView {
    /// The name of the project it is in; none for a chat outside them.
    pub(super) fn project_of(&self, thread: &loft_protocol::Thread, cx: &App) -> Option<String> {
        let store = self.store.read(cx);
        let mut projects = store.workspace.projects.iter();
        let project = projects.find(|p| p.id == thread.project_id && !store.is_chats(p));
        project.map(|p| p.name.clone())
    }

    fn recent(&self, new: &ThreadId, cx: &App) -> (Vec<Recent>, Option<String>) {
        let store = self.store.read(cx);
        let Some(new) = store.workspace.thread(new) else {
            return Default::default();
        };
        // On a project's page its threads stand beside it.
        if new.is_coordinator() || new.is_started() {
            return Default::default();
        }
        let chats: Vec<&ProjectId> = (store.workspace.projects.iter())
            .filter(|p| store.is_chats(p))
            .map(|p| &p.id)
            .collect();
        let is_chat = chats.contains(&&new.project_id);
        let last = last_chats(&store.workspace.threads, new, |project| match is_chat {
            true => chats.contains(&project),
            false => *project == new.project_id,
        });
        let now = chrono::Local::now();
        let rows = last.into_iter().map(|thread| {
            let turn = (store.threads.get(&thread.id))
                .and_then(|t| t.read(cx).model.as_ref()?.running_turn())
                .map(|turn| turn.started_at_ms);
            let working = turn.map(|since| now.timestamp_millis().saturating_sub(since));
            Recent {
                working_ms: working.filter(|_| thread.status == ThreadStatus::Running),
                title: store.title_of(thread),
                state: recent_state(thread, store.unread.contains(&thread.id), working, now),
                thread: thread.without_commands(),
            }
        });
        let rows = rows.collect();
        let mut projects = store.workspace.projects.iter();
        let project = projects.find(|p| !is_chat && p.id == new.project_id);
        (rows, project.map(|p| p.name.clone()))
    }

    /// How many of the last chats there is room for.
    fn recent_room(&self, new: &ThreadId, cx: &App) -> usize {
        let store = self.store.read(cx);
        let column = store.layout.iter().find(|column| column.contains(new));
        let panes = column.map_or(1, |column| column.len().max(1));
        let high = self.pane_room.get().1 / panes as f32;
        // (Not measured yet.)
        if high <= 0. {
            return RECENT;
        }
        let box_high = match self.new_chat.high.get() {
            0. => BOX_HIGH,
            measured => measured,
        };
        let zoom = crate::chat_zoom::of(cx);
        (((high - REST - box_high - CAPTION * zoom) / (ROW * zoom))
            .floor()
            .max(0.) as usize)
            .min(RECENT)
    }

    /// "Recent" under the box: the last five chats, each with how it stands.
    pub(super) fn recent_list(
        &mut self,
        new: &ThreadId,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (mut rows, project) = self.recent(new, cx);
        rows.truncate(self.recent_room(new, cx));
        let is_focused = self.rendering_focused;
        if is_focused {
            self.wakes_with_the_minute(&rows, window, cx);
        }
        if rows.is_empty() {
            return None;
        }
        let keys = self.new_chat.keys.get_or_insert_with(|| cx.focus_handle());
        let has_keys = keys.is_focused(window);
        let keys = keys.clone();
        let caption = project.map_or_else(|| "Recent".into(), |name| format!("Recent in {name}"));
        let at = self.recent_at(&rows).filter(|_| has_keys && is_focused);
        let size = |size: f32| px(size * crate::chat_zoom::of(cx));
        let list = v_flex()
            .w_full()
            .min_w_0()
            .pt(size(22.))
            .child(
                div()
                    .h(size(26.))
                    .pl(px(10.))
                    .truncate()
                    .text_size(size(13.))
                    .text_color(p.muted_foreground)
                    .child(caption),
            )
            .when(is_focused, |d| d.track_focus(&keys))
            .on_key_down(cx.listener({
                let new = new.clone();
                move |this, e: &gpui_kit::KeyDownEvent, window, cx| {
                    this.recent_key(&new, e, window, cx)
                }
            }))
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(n, row)| self.recent_row(row, at == Some(n), p, cx)),
            );
        Some(list.into_any_element())
    }

    /// Which row the keys are on.
    fn recent_at(&self, rows: &[Recent]) -> Option<usize> {
        let at = self.new_chat.at.as_ref();
        let at = at.and_then(|at| rows.iter().position(|row| row.thread.id == *at));
        at.or_else(|| (!rows.is_empty()).then_some(0))
    }

    /// Goes into what holds the box, to measure it. `rows`: that many of the last chats stand in it too.
    pub(super) fn measures_the_box(
        &self,
        has_recent: bool,
        new: &ThreadId,
        cx: &App,
    ) -> AnyElement {
        let high = self.new_chat.high.clone();
        let rows = match has_recent {
            true => self.recent(new, cx).0.len().min(self.recent_room(new, cx)),
            false => 0,
        };
        let below = if rows > 0 {
            (CAPTION + rows as f32 * ROW) * crate::chat_zoom::of(cx)
        } else {
            0.
        };
        gpui_kit::canvas(
            move |bounds, window, _| {
                // (With the air that `gap_1` puts over them.)
                let gap = if below > 0. {
                    f32::from(window.rem_size()) / 4.
                } else {
                    0.
                };
                let now = f32::from(bounds.size.height) - below - gap;
                if (high.get() - now).abs() > 0.5 {
                    high.set(now);
                    header::draws_again(window);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    fn recent_row(
        &self,
        row: Recent,
        has_keys: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Recent {
            thread,
            title,
            state,
            working_ms: _,
        } = row;
        let id = thread.id.clone();
        let field = self.header.field_of(&id, Renames::Recent);
        let is_renaming = field.is_some();
        let line = h_flex().id(SharedString::from(format!("recent-{}", id.as_str())));
        #[cfg(all(test, feature = "test-support"))]
        let line = line.debug_selector({
            let line = format!("recent {title}: {state}");
            move || line
        });
        let whole = SharedString::from(title.clone());
        let said = format!("{title}, {state}");
        let view = cx.weak_entity();
        let rename = move |id: ThreadId, window: &mut Window, cx: &mut App| {
            _ = view.update(cx, |view, cx| {
                view.rename_in(id, Renames::Recent, window, cx)
            });
        };
        let zoom = crate::chat_zoom::of(cx);
        line.relative()
            .h(px(ROW * zoom))
            .px(px(12.))
            .gap(px(12.))
            .items_center()
            .rounded(px(10.))
            .hover(|d| d.bg(p.hover))
            .when(has_keys, |d| {
                d.child(ink::outline(aere_ink::Corners::Row, p.foreground))
            })
            .child(mark_of(&thread, self.store.read(cx), 18. * zoom, p))
            .child(match field {
                Some(field) => header::rename_field(&field, 14. * zoom, p, cx),
                None => div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14. * zoom))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title)
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_none()
                    .max_w(gpui_kit::relative(0.45))
                    .truncate()
                    .text_size(px(13. * zoom))
                    .text_color(p.muted_foreground)
                    .child(state),
            )
            .when(!is_renaming, |d| {
                d.cursor_pointer()
                    .says(said.clone())
                    .aria_selected(has_keys)
                    .has_mark(has_keys, said)
                    .claims_press()
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.store.update(cx, |s, cx| s.select_thread(id, cx));
                    }))
            })
            .context_menu(thread_menu_items(&thread, &self.store, rename))
            .into_any_element()
    }

    /// ↓ in the empty box of a new chat goes on into the last ones.
    pub(super) fn goes_to_recent(
        &mut self,
        new: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_empty = self.composers.get(new).is_some_and(|composer| {
            let composer = composer.read(cx);
            composer.value().is_empty()
                && gpui_kit::Focusable::focus_handle(composer, cx).is_focused(window)
        });
        if !is_empty || self.recent_room(new, cx) == 0 || self.recent(new, cx).0.is_empty() {
            return false;
        }
        let Some(keys) = self.new_chat.keys.clone() else {
            return false;
        };
        self.new_chat.at = None;
        keys.focus(window, cx);
        cx.notify();
        true
    }

    /// The keys go on where they were in the list, if it is there.
    pub(super) fn takes_recent_keys(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let new = self.store.read(cx).selected.clone();
        let has_list = new.is_some_and(|new| {
            self.recent_room(&new, cx) > 0 && !self.recent(&new, cx).0.is_empty()
        });
        let keys = self.new_chat.keys.clone().filter(|_| has_list);
        if let Some(keys) = &keys {
            keys.focus(window, cx);
        }
        keys.is_some()
    }

    /// As in the sidebar: ↑ and ↓ go along, Space or ⌘↓ opens, Return renames, ⌫ deletes (and asks first).
    fn recent_key(
        &mut self,
        new: &ThreadId,
        e: &gpui_kit::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (A name that is being typed has its own keys.)
        if !self
            .new_chat
            .keys
            .as_ref()
            .is_some_and(|k| k.is_focused(window))
        {
            return;
        }
        let (mut rows, _) = self.recent(new, cx);
        rows.truncate(self.recent_room(new, cx));
        let Some(at) = self.recent_at(&rows) else {
            return;
        };
        let row = &rows[at];
        let mut goes_to = |at: usize| self.new_chat.at = Some(rows[at].thread.id.clone());
        let id = row.thread.id.clone();
        let is_command = e.keystroke.modifiers.secondary(cx);
        let to_box = |this: &Self, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(composer) = this.composers.get(new) {
                composer.update(cx, |c, cx| c.focus(window, cx));
            }
        };
        match e.keystroke.key.as_str() {
            "down" if is_command => self.store.update(cx, |s, cx| s.select_thread(id, cx)),
            "space" => self.store.update(cx, |s, cx| s.select_thread(id, cx)),
            "down" => goes_to((at + 1).min(rows.len() - 1)),
            "up" if at == 0 => to_box(self, window, cx),
            "up" => goes_to(at - 1),
            "escape" => to_box(self, window, cx),
            "enter" => self.rename_in(id, Renames::Recent, window, cx),
            "backspace" | "delete" => {
                super::deleting::delete_threads(&self.store, vec![id], cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// One look when the next minute (or hour once >= 60m) of a chat at work is
    /// full, and only while such a chat shows in an active window.
    fn wakes_with_the_minute(&mut self, rows: &[Recent], window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            self.new_chat.minute = None;
            return;
        }
        let Some(next) = next_working_tick_ms(rows.iter().filter_map(|row| row.working_ms)) else {
            self.new_chat.minute = None;
            return;
        };
        if self.new_chat.minute.is_none() {
            self.new_chat.minute = Some(cx.spawn(async move |this, cx| {
                let next = Duration::from_millis(next);
                cx.background_executor().timer(next).await;
                _ = this.update(cx, |this, cx| {
                    this.new_chat.minute = None;
                    cx.notify();
                });
            }));
        }
    }

    // -- the four choices ---------------------------------------------------

    /// `menu` of the chat opens, as with a press on its word.
    pub(super) fn opens_choice(
        &mut self,
        thread_id: &ThreadId,
        menu: Menu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picker = self.model_picker_for(thread_id, window, cx);
        picker.update(cx, |picker, cx| picker.opens(menu, window, cx));
        self.picker_open = Some((thread_id.clone(), menu));
        cx.notify();
    }

    /// The agent, its model, what it may do and how hard it thinks, in as many words as there is room for: one line of them or two.
    pub(super) fn choices(
        &mut self,
        thread: &loft_protocol::Thread,
        room: f32,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Choices {
        let kept = self
            .new_chat
            .rooms
            .entry(thread.id.clone())
            .or_default()
            .clone();
        let store = self.store.read(cx);
        let agents = store.available_harnesses_all();
        let agent = (agents.iter())
            .find(|(id, _)| id == thread.harness.as_str())
            .map_or(harness_name(&thread.harness), |(_, name)| name);
        let models = store.models.get(&thread.harness);
        let models = models.map_or(&[][..], |models| models.as_slice());
        let pay = store.pay_of(thread);
        let all = model_picker::choices(thread, agent, models, store.modes_of(thread), pay);
        let wide: Vec<Wide> = all
            .iter()
            .map(|choice| Wide {
                menu: choice.menu,
                long: words_width(&choice.long, WORDS, window),
                short: words_width(&choice.short, WORDS, window),
                tag: choice.pay.as_ref().map_or(0., |pay| {
                    let (size, weight) = (crate::pay::WORDS, FontWeight::SEMIBOLD);
                    let words = header::text_width(&pay.name, size, weight, None, window);
                    crate::pay::width(pay, words)
                }),
            })
            .collect();
        let measured = kept.get();
        let room = if measured.last > 0. {
            measured
        } else {
            Room {
                last: room,
                first: room,
            }
        };
        let plan = model_picker::plan(&wide, room);
        let open = self.picker_open.as_ref();
        let open = open.filter(|(id, _)| self.rendering_focused && *id == thread.id);
        let open = open.map(|(_, menu)| *menu);
        let focus = open.and_then(|_| {
            self.model_pickers
                .get(&thread.id)
                .map(|(picker, _)| picker.read(cx).list_focus(cx))
        });
        let lines = (plan.lines.iter())
            .map(|line| {
                let line = line.iter().filter_map(|(menu, width)| {
                    let choice = all.iter().find(|choice| choice.menu == *menu)?;
                    let words = match plan.short.contains(menu) {
                        true => &choice.short,
                        false => &choice.long,
                    };
                    let word = Word {
                        choice,
                        words,
                        width: *width,
                        is_tight: plan.is_tight,
                        is_open: open == Some(*menu),
                    };
                    let menu_focus = focus.as_ref().filter(|_| word.is_open);
                    Some(choice_word(&thread.id, menu_focus, word, p, cx))
                });
                h_flex()
                    .gap(px(BETWEEN))
                    .items_center()
                    .children(line)
                    .into_any_element()
            })
            .collect();
        Choices { lines, room: kept }
    }
}

/// The four choices as they stand in the bar: one line of them or two.
pub(super) struct Choices {
    lines: Vec<AnyElement>,
    room: Rc<Cell<Room>>,
}

impl Choices {
    /// The bar under the message: + (`add`, a square of [`ADD`]) and the choices, and what stands `beside` the last line of them.
    pub(super) fn bar(mut self, add: AnyElement, beside: AnyElement) -> AnyElement {
        const AFTER_ADD: f32 = 4.;
        let measures = |takes: fn(&mut Room, f32)| {
            let room = self.room.clone();
            let measure = move |bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
                                window: &mut Window,
                                _: &mut App| {
                let mut now = room.get();
                takes(&mut now, f32::from(bounds.size.width));
                if now.is_other(room.get()) {
                    room.set(now);
                    header::draws_again(window);
                }
            };
            gpui_kit::canvas(measure, |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full()
        };
        let whole = measures(|room, wide| room.first = wide - ADD - AFTER_ADD);
        let left = measures(|room, wide| room.last = wide);
        let last = self.lines.pop();
        let row = || h_flex().gap(px(AFTER_ADD)).items_center();
        // In a narrow column the model's name gives way, never the send button.
        let choices = |line: Option<AnyElement>| {
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .children(line)
        };
        let (first, before_last) = match self.lines.pop() {
            Some(first) => (
                Some(row().child(add).child(choices(Some(first)))),
                div().flex_none().size(px(ADD)).into_any_element(),
            ),
            None => (None, add),
        };
        v_flex()
            .relative()
            .gap(px(2.))
            .children(first)
            .child(
                row()
                    .child(before_last)
                    .child(choices(last).child(left))
                    .child(div().flex_none().ml(px(4.)).child(beside)),
            )
            .child(whole)
            .into_any_element()
    }
}

/// How wide and high the + is.
pub(super) const ADD: f32 = 32.;
/// How big the words of a choice are.
const WORDS: f32 = 13.5;

/// As they are drawn in a weight of 500.
fn words_width(words: &str, size: f32, window: &Window) -> f32 {
    if words.is_empty() {
        return 0.;
    }
    header::text_width(words, size, FontWeight::MEDIUM, None, window)
}

struct Word<'a> {
    choice: &'a Choice,
    words: &'a str,
    width: f32,
    is_tight: bool,
    is_open: bool,
}

/// Milliseconds until the next visible boundary (`"Working · X min"` -> next
/// minute; `"Working · X h"` -> next hour) across active working durations.
fn next_working_tick_ms(working: impl IntoIterator<Item = i64>) -> Option<u64> {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    working
        .into_iter()
        .map(|ms| {
            let step = if ms >= HOUR { HOUR } else { MINUTE };
            (step - ms.rem_euclid(step)) as u64
        })
        .min()
}

/// A plain word with a soft face under the pointer. It opens its list lazily.
fn choice_word(
    thread_id: &ThreadId,
    focus: Option<&FocusHandle>,
    word: Word<'_>,
    p: &Palette,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let menu = word.choice.menu;
    let id = &thread_id.0;
    let (side, gap) = model_picker::spacing(word.is_tight);
    let trigger = buttons::bare(menu.id())
        .h(px(32.))
        .w(px(word.width))
        .px(px(side))
        .rounded(px(9.))
        .tooltip(word.choice.tip.clone())
        .accessibility_label(word.choice.said());
    #[cfg(all(test, feature = "test-support"))]
    let trigger = trigger.debug_selector(move || menu.id().into());
    let trigger = trigger.child(
        h_flex()
            .w(px(word.width - 2. * side))
            .gap(px(gap))
            .items_center()
            .text_size(px(WORDS))
            .font_weight(FontWeight::MEDIUM)
            .children(
                (word.choice.logo.as_ref())
                    .map(|agent| crate::brand::agent_logo(agent, px(LOGO), p)),
            )
            .when(!word.words.is_empty(), |d| {
                let color = if word.choice.warns {
                    p.warning
                } else {
                    p.foreground
                };
                let words = div().flex_1().min_w_0().truncate().text_color(color);
                d.child(words.child(word.words.to_owned()))
            })
            .children(
                (word.choice.pay.as_ref())
                    .map(|pay| crate::pay::tag(&format!("chat {id}"), pay, p)),
            )
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(CHEVRON + 4.))
                    .mx(px(-2.))
                    .flex_none()
                    .text_color(p.muted_foreground),
            ),
    );
    let tid_open = thread_id.clone();
    let tid_content = thread_id.clone();
    let view_content = cx.entity().downgrade();
    let mut popover = Popover::new(SharedString::from(format!("{}-list", menu.id())))
        .anchor(gpui_kit::Anchor::BottomLeft)
        .offset(px(8.))
        .appearance(false)
        .open(word.is_open)
        .on_open_change(cx.listener(move |this, is_open: &bool, window, cx| {
            let id = tid_open.clone();
            if *is_open {
                this.opens_choice(&id, menu, window, cx);
            } else if this.picker_open.as_ref() == Some(&(id.clone(), menu)) {
                this.picker_open = None;
                this.store.update(cx, |s, cx| s.agent_chosen(id, cx));
                cx.notify();
            }
        }))
        .trigger(trigger)
        .content(move |_, window, cx| {
            let picker = view_content
                .update(cx, |this, cx| {
                    this.model_picker_for(&tid_content, window, cx)
                })
                .ok();
            div().children(picker)
        });
    if let Some(focus) = focus {
        popover = popover.track_focus(focus);
    }
    popover.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn thread(status: ThreadStatus) -> loft_protocol::Thread {
        crate::board::tests::thread(status)
    }

    #[test]
    fn a_chat_says_how_it_stands() {
        use ThreadStatus::*;
        // (By the clock of whoever runs this, in the middle of a day.)
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 29, 12, 0, 0)
            .unwrap();
        let state =
            |thread: &loft_protocol::Thread, unread, ms| recent_state(thread, unread, ms, now);
        let running = thread(Running);
        assert_eq!(state(&running, true, None), "Working");
        assert_eq!(state(&running, false, Some(59_000)), "Working");
        assert_eq!(state(&running, false, Some(4 * 60_000)), "Working · 4 min");
        assert_eq!(state(&running, false, Some(130 * 60_000)), "Working · 2 h");
        assert_eq!(state(&thread(WaitingApproval), true, None), "Needs you");
        assert_eq!(state(&thread(Error), true, None), "Stopped with an error");
        let mut idle = thread(Idle);
        assert_eq!(state(&idle, true, None), "Ready to review ✓");
        for (days, said) in [
            (0, "Today"),
            (1, "Yesterday"),
            (2, "2 days ago"),
            (6, "6 days ago"),
            (7, "Dec 22"),
        ] {
            idle.updated_at_ms = (now - chrono::Duration::days(days)).timestamp_millis();
            assert_eq!(state(&idle, false, None), said);
        }
        // (A clock that ran ahead.)
        idle.updated_at_ms = now.timestamp_millis() + 100_000_000;
        assert_eq!(state(&idle, false, None), "Today");
        idle.updated_at_ms = 0;
        assert_eq!(state(&idle, false, None), "Earlier");
    }

    #[test]
    fn the_last_chats_are_those_that_were_used_last() {
        let one = |id: &str, project: &str, at: i64| {
            let mut one = thread(ThreadStatus::Idle);
            one.id = ThreadId(id.into());
            one.project_id = ProjectId(project.into());
            (one.started_at_ms, one.updated_at_ms) = (Some(1), at);
            one
        };
        let mut new = one("new", "chats", 100);
        new.started_at_ms = None;
        let mut blank = one("blank", "chats", 99);
        blank.started_at_ms = None;
        blank.native_session_id = None;
        let mut gone = one("gone", "chats", 98);
        gone.status = ThreadStatus::Archived;
        let mut helper = one("helper", "chats", 97);
        helper.parent = Some(loft_protocol::ThreadParent {
            thread_id: ThreadId("a".into()),
            kind: loft_protocol::ForkKind::Spawned,
            ..serde_json::from_value(serde_json::json!({
                "thread_id": "a", "kind": "spawned", "last_turn_id": null, "detached": false,
            }))
            .unwrap()
        });
        let mut all = vec![new.clone(), blank, gone, helper, one("elsewhere", "p", 96)];
        all.extend((1..=7).map(|n| one(&format!("c{n}"), "chats", n)));
        let last = last_chats(&all, &new, |project| project.as_str() == "chats");
        let last: Vec<_> = last.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(last, ["c7", "c6", "c5", "c4", "c3"]);
    }

    #[test]
    fn next_working_tick_aligns_to_minute_and_hour_boundaries() {
        assert_eq!(next_working_tick_ms([]), None);
        assert_eq!(next_working_tick_ms([30_000]), Some(30_000));
        assert_eq!(next_working_tick_ms([60_000]), Some(60_000));
        assert_eq!(next_working_tick_ms([65 * 60_000]), Some(55 * 60_000));
        assert_eq!(next_working_tick_ms([90 * 60_000, 15_000]), Some(45_000));
    }
}
